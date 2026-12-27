//! Standalone probe for the shared shaders. No camera, microphone, visible UI or JVM.
use luma_render::{
    COLOR, Monitor,
    reference::{self, Settings},
    scopes,
};
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use wgpu::*;

#[cfg(windows)]
mod hidden;
#[cfg(any(windows, target_os = "android"))]
mod presentation;
#[cfg(target_os = "android")]
mod reader;
#[cfg(any(windows, target_os = "android"))]
mod transfer;
#[cfg(any(windows, target_os = "android"))]
mod usb_fixture;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Copy, Clone)]
enum Work {
    Preview,
    PreviewWithWave,
    UploadWithWave,
    Histogram,
    Waveform,
}

struct Lab {
    instance: Instance,
    adapter: Adapter,
    device: Device,
    queue: Queue,
    timing: bool,
}

impl Lab {
    async fn init(backend: Backends, mapped: bool) -> Result<Self> {
        let instance = Instance::new(InstanceDescriptor {
            backends: backend,
            ..InstanceDescriptor::new_without_display_handle()
        });
        let adapter = instance
            .request_adapter(&RequestAdapterOptions {
                power_preference: PowerPreference::LowPower,
                ..Default::default()
            })
            .await?;
        let info = adapter.get_info();
        if info.device_type == DeviceType::Cpu {
            return Err("software adapter cannot be used for GPU measurements".into());
        }
        let mut features = adapter.features() & Features::TIMESTAMP_QUERY;
        if mapped {
            if info.device_type != DeviceType::IntegratedGpu
                || !adapter
                    .features()
                    .contains(Features::MAPPABLE_PRIMARY_BUFFERS)
            {
                return Err(
                    "Direct decoding requires an integrated GPU with mappable primary buffers"
                        .into(),
                );
            }
            features |= Features::MAPPABLE_PRIMARY_BUFFERS;
        }
        let (device, queue) = adapter
            .request_device(&DeviceDescriptor {
                required_features: features,
                ..Default::default()
            })
            .await?;
        println!(
            "adapter={:?} name={} timestamps={}",
            info.backend,
            info.name,
            features.contains(Features::TIMESTAMP_QUERY)
        );
        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            timing: features.contains(Features::TIMESTAMP_QUERY),
        })
    }

    fn wait(&self) -> Result<()> {
        self.device.poll(PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(30)),
        })?;
        Ok(())
    }

    fn buffer(&self, size: u64, usage: BufferUsages) -> Buffer {
        self.device.create_buffer(&BufferDescriptor {
            label: None,
            size,
            usage,
            mapped_at_creation: false,
        })
    }

    /// Synchronous readback is exclusive to verification and the end of a timing batch.
    fn read(&self, encoder: CommandEncoder, staging: &Buffer) -> Result<Vec<u8>> {
        self.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let slice = staging.slice(..);
        slice.map_async(MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.wait()?;
        rx.recv_timeout(Duration::from_secs(3))??;
        let bytes = slice.get_mapped_range()?.to_vec();
        staging.unmap();
        Ok(bytes)
    }
}

struct Scene<'a> {
    lab: &'a Lab,
    input: Texture,
    target: Texture,
    view: TextureView,
    monitor: Monitor,
    layout: TexelCopyBufferLayout,
    source: Vec<u8>,
}

impl<'a> Scene<'a> {
    fn new(lab: &'a Lab, width: u32, height: u32, source: Vec<u8>, rgb: &[u8]) -> Self {
        assert_eq!(source.len(), (width * height * 4) as usize);
        assert!(width.is_multiple_of(64));
        let texture = |usage| {
            lab.device.create_texture(&TextureDescriptor {
                label: None,
                size: Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: COLOR,
                usage,
                texture_binding_view_dimension: None,
                view_formats: &[],
            })
        };
        let input = texture(TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST);
        let target = texture(
            TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::COPY_SRC
                | TextureUsages::TEXTURE_BINDING,
        );
        let view = target.create_view(&Default::default());
        let layout = TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * width),
            rows_per_image: None,
        };
        let monitor = Monitor::new(
            &lab.device,
            &lab.queue,
            &input.create_view(&Default::default()),
            rgb,
        );
        let scene = Self {
            lab,
            input,
            target,
            view,
            monitor,
            layout,
            source,
        };
        scene.upload();
        scene
    }

    fn upload(&self) {
        self.lab.queue.write_texture(
            self.input.as_image_copy(),
            &self.source,
            self.layout,
            self.input.size(),
        );
    }

    fn capture(&self, s: &Settings) -> Result<Vec<u8>> {
        self.capture_slot(&self.monitor, 0, s)
    }
    fn capture_slot(&self, monitor: &Monitor, slot: usize, s: &Settings) -> Result<Vec<u8>> {
        let stage = self.lab.buffer(
            self.source.len() as u64,
            BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        );
        monitor.configure(&self.lab.queue, s);
        let mut encoder = self.lab.device.create_command_encoder(&Default::default());
        monitor.draw_slot(&mut encoder, &self.view, slot, None);
        encoder.copy_texture_to_buffer(
            self.target.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &stage,
                layout: self.layout,
            },
            self.target.size(),
        );
        self.lab.read(encoder, &stage)
    }
    fn check(&self, name: &str, options: &Settings, lut: &[u8]) -> Result<Vec<u8>> {
        let bytes = self.capture(options)?;
        let mut sum = 0u64;
        let mut max = 0;
        let mut changed = 0;
        for (i, p) in bytes.as_chunks::<4>().0.iter().enumerate() {
            let w = self.input.width();
            let rgb = reference::pixel(
                &self.source,
                w,
                self.input.height(),
                lut,
                options,
                i as u32 % w,
                i as u32 / w,
            );
            let mut delta = 0;
            for k in 0..3 {
                let d = p[k].abs_diff(rgb[k]);
                sum += u64::from(d);
                delta = delta.max(d);
            }
            max = max.max(delta);
            if delta > 2 || p[3] != 255 {
                changed += 1;
            }
        }
        let count = bytes.len() / 4;
        let mae = sum as f64 / (count * 3) as f64;
        println!("reference={name} count={count} mae={mae:.4} max={max} over2={changed}");
        // Threshold overlays may jump between two colours at a one-code boundary.
        // An unmodified input, including a flip, must round-trip exactly.
        if (options.profile == 0 && max != 0) || mae > 1.0 || changed * 100 > count {
            return Err(format!("colour mismatch for {name}").into());
        }
        Ok(bytes)
    }

    fn check_cube(&self, rgb: &[u8], table: &[u8]) -> Result<()> {
        use luma_render::cube::Cube;
        let cube = Cube::parse(
            r#"TITLE "LUMA test - second look"
DOMAIN_MIN 0.125 0 -0.25
DOMAIN_MAX 1 1 1.25
LUT_3D_SIZE 2
-0.125 0 0
0 0.125 1
0 0.875 0.125
0.125 1.25 1
0.875 0 -0.125
1 0 0.875
1.125 1 0
1 1 1
"#,
        )?;
        let lab = self.lab;
        let monitor = Monitor::with_cube(
            &lab.device,
            &lab.queue,
            &self.input.create_view(&Default::default()),
            rgb,
            &cube,
        );
        for (profile, amount) in [(0, 100), (1, 35), (2, 100), (3, 55), (3, 0)] {
            let settings = Settings {
                profile,
                ..Default::default()
            };
            monitor.set_amount(&lab.queue, amount)?;
            let view = self.capture_slot(&monitor, 0, &settings)?;
            if amount == 0 && view != self.capture(&settings)? {
                return Err("bypassed cube changed Resolve output".into());
            }
            let mut max = 0;
            let mut delta = 0u64;
            for (p, s) in view
                .as_chunks::<4>()
                .0
                .iter()
                .zip(self.source.as_chunks::<4>().0)
            {
                let base = reference::primary(s, table, profile);
                let expected = cube.apply(base, amount);
                for i in 0..3 {
                    let distance = p[i].abs_diff((expected[i] * 255.).round_ties_even() as u8);
                    max = max.max(distance);
                    delta += u64::from(distance);
                }
            }
            let mae = delta as f64 / (view.len() as f64 * 0.75);
            println!("user_cube profile={profile} amount={amount} mae={mae:.4} max={max}");
            if max > 3 || mae > 0.65 {
                return Err("unexpected user cube grade".into());
            }
            self.check_scope_slot(&monitor, 0, &view, false)?;
            self.check_scope_slot(&monitor, 0, &view, true)?;
            if profile == 3 && amount != 0 {
                // Assist on the graded input must give the same result as
                // displaying its RGBA8 output with no grade and that assist.
                let assist = Settings {
                    sensitivity: 61,
                    white: 98,
                    black: 2,
                    false_color: 1,
                    ..settings
                };
                let shown = self.capture_slot(&monitor, 0, &assist)?;
                lab.queue.write_texture(
                    self.input.as_image_copy(),
                    &view,
                    self.layout,
                    self.input.size(),
                );
                let expected = self.capture(&Settings {
                    profile: 0,
                    ..assist
                })?;
                self.upload();
                if shown != expected {
                    return Err("assists do not follow the combined grade".into());
                }
                println!("PASS cube, clipping, peaking and false color after Resolve");
            }
        }
        Ok(())
    }

    fn check_scope(&self, picture: &[u8], wave: bool) -> Result<()> {
        self.check_scope_slot(&self.monitor, 0, picture, wave)
    }
    fn check_scope_slot(
        &self,
        monitor: &Monitor,
        slot: usize,
        picture: &[u8],
        wave: bool,
    ) -> Result<()> {
        let expected = scopes::reference(
            picture,
            self.input.width(),
            self.input.height(),
            &[],
            &Settings::default(),
        );
        let words = if wave {
            scopes::WORDS
        } else {
            scopes::HIST_BINS
        };
        let stage = self.lab.buffer(
            (words * 4) as u64,
            BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        );
        let mut encoder = self.lab.device.create_command_encoder(&Default::default());
        monitor.scopes.encode_slot(&mut encoder, wave, slot, None);
        encoder.copy_buffer_to_buffer(monitor.scopes.buffer(), 0, &stage, 0, stage.size());
        let data = self.lab.read(encoder, &stage)?;
        let actual: Vec<u32> = data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| u32::from_ne_bytes(*p))
            .collect();
        let delta: u64 = actual
            .iter()
            .zip(&expected)
            .map(|(x, y)| u64::from(x.abs_diff(*y)))
            .sum();
        println!("scopes_wave={wave} words={words} difference={delta}");
        if delta != 0 {
            return Err("scopes differ from the displayed image".into());
        }
        Ok(())
    }

    fn timed(&self, name: &str, options: &Settings, iterations: u32, work: Work) -> Result<()> {
        let device = &self.lab.device;
        let queue = &self.lab.queue;
        self.monitor.configure(queue, options);
        let queries = self.lab.timing.then(|| {
            device.create_query_set(&QuerySetDescriptor {
                label: None,
                ty: QueryType::Timestamp,
                count: iterations * 2,
            })
        });
        let mut cpu = Vec::new();
        // Bound in-flight work to two frames. Each timestamp pair measures a single
        // render or compute pass. Wall time also includes clears, uploads and waits.
        let mut frame = |i: Option<u32>| {
            let start = Instant::now();
            if matches!(work, Work::UploadWithWave) {
                self.upload();
            }
            let mut encoder = device.create_command_encoder(&Default::default());
            let query = queries.as_ref().zip(i);
            if matches!(work, Work::Histogram | Work::Waveform) {
                let stamps = query.map(|(q, n)| ComputePassTimestampWrites {
                    query_set: q,
                    beginning_of_pass_write_index: Some(n * 2),
                    end_of_pass_write_index: Some(n * 2 + 1),
                });
                self.monitor.scopes.encode_timed(
                    &mut encoder,
                    matches!(work, Work::Waveform),
                    stamps,
                );
            } else {
                let stamps = query.map(|(q, n)| RenderPassTimestampWrites {
                    query_set: q,
                    beginning_of_pass_write_index: Some(n * 2),
                    end_of_pass_write_index: Some(n * 2 + 1),
                });
                self.monitor.draw(&mut encoder, &self.view, stamps);
                if !matches!(work, Work::Preview) && i.unwrap_or(0).is_multiple_of(6) {
                    self.monitor.scopes.encode(&mut encoder, true);
                }
            }
            queue.submit([encoder.finish()]);
            if i.is_some() {
                cpu.push(start.elapsed().as_secs_f64() * 1000.);
            }
        };
        for _ in 0..4 {
            frame(None);
        }
        self.lab.wait()?;
        let start = Instant::now();
        for i in 0..iterations {
            frame(Some(i));
            if i % 2 == 1 {
                self.lab.wait()?;
            }
        }
        self.lab.wait()?;
        let wall = start.elapsed().as_secs_f64() * 1000. / iterations as f64;
        cpu.sort_by(f64::total_cmp);
        let mut timing = String::new();
        if let Some(q) = queries {
            let size = u64::from(iterations) * 16;
            let resolved = self
                .lab
                .buffer(size, BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC);
            let stage = self
                .lab
                .buffer(size, BufferUsages::COPY_DST | BufferUsages::MAP_READ);
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.resolve_query_set(&q, 0..iterations * 2, &resolved, 0);
            encoder.copy_buffer_to_buffer(&resolved, 0, &stage, 0, size);
            let data = self.lab.read(encoder, &stage)?;
            let mut gpu: Vec<f64> = data
                .as_chunks::<16>()
                .0
                .iter()
                .map(|v| {
                    let a = u64::from_ne_bytes(v[..8].try_into().unwrap());
                    let b = u64::from_ne_bytes(v[8..].try_into().unwrap());
                    b.wrapping_sub(a) as f64 * f64::from(queue.get_timestamp_period()) / 1e6
                })
                .collect();
            gpu.sort_by(f64::total_cmp);
            timing = format!(
                " gpu_ms={:.4} gpu_p95_ms={:.4}",
                gpu[gpu.len() / 2],
                gpu[gpu.len() * 95 / 100]
            );
        }
        println!(
            "path={name} n={iterations} wall_ms={wall:.4} submit_ms={:.4} submit_p95_ms={:.4}{timing}",
            cpu[cpu.len() / 2],
            cpu[cpu.len() * 95 / 100]
        );
        Ok(())
    }
}
fn run(lab: &Lab, dir: &Path, n: u32, replay: Option<&str>) -> Result<()> {
    let rgb = fs::read(dir.join("resolve.rgb"))?;
    if rgb.len() != 33 * 33 * 33 * 3 {
        return Err("Expected RGB8 33^3 profile".into());
    }
    let lut = reference::resolve_table(&rgb);
    let source = Settings::default();
    let grade = Settings {
        profile: 3,
        ..source
    };
    let peak = Settings {
        sensitivity: 61,
        peak_color: 1,
        ..grade
    };
    #[cfg(any(windows, target_os = "android"))]
    if let Some(mode) = replay {
        let scene = Scene::new(lab, 1024, 576, fs::read(dir.join("frame.rgba"))?, &rgb);
        if mode == "surface" {
            presentation::check(&scene, &peak)?;
            return presentation::check_player(&scene, &rgb, &mut fs::read(dir.join("frame.jpg"))?);
        }
        let options = if matches!(mode, "clean" | "sync-clean" | "queued-clean") {
            &grade
        } else {
            &peak
        };
        return transfer::test(
            &scene,
            &rgb,
            &mut fs::read(dir.join("frame.jpg"))?,
            options,
            n,
            Some(mode),
        );
    }
    let chart = Scene::new(lab, 192, 23, fs::read(dir.join("chart.rgba"))?, &rgb);
    chart.check("source", &source, &lut)?;
    chart.check("flip", &Settings { flip: 1, ..source }, &lut)?;
    fs::write(
        dir.join("graded.rgba"),
        chart.check("resolve", &grade, &lut)?,
    )?;
    chart.check_cube(&rgb, &lut)?;
    drop(chart);
    let scene = Scene::new(lab, 1024, 576, fs::read(dir.join("frame.rgba"))?, &rgb);
    for s in [&source, &grade] {
        let displayed = scene.check(if s.profile == 0 { "photo" } else { "graded" }, s, &lut)?;
        scene.check_scope(&displayed, false)?;
        scene.check_scope(&displayed, true)?;
    }
    scene.check("peaking", &peak, &lut)?;
    scene.check(
        "exposure",
        &Settings {
            zebra: 95,
            black: 2,
            white: 98,
            ..grade
        },
        &lut,
    )?;
    scene.check(
        "false_color",
        &Settings {
            false_color: 1,
            ..grade
        },
        &lut,
    )?;
    if n > 0 {
        scene.timed("native", &source, n, Work::Preview)?;
        scene.timed("resolve", &grade, n, Work::Preview)?;
        scene.timed("peak", &peak, n, Work::Preview)?;
        scene.timed("histogram", &grade, n, Work::Histogram)?;
        scene.timed("histogram_wave", &grade, n, Work::Waveform)?;
        scene.timed("peak_wave", &peak, n, Work::PreviewWithWave)?;
        scene.timed("upload_peak_wave", &peak, n, Work::UploadWithWave)?;
        #[cfg(any(windows, target_os = "android"))]
        transfer::test(
            &scene,
            &rgb,
            &mut fs::read(dir.join("frame.jpg"))?,
            &peak,
            n,
            None,
        )?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let backend = match args.next().as_deref() {
        Some("dx12") => Backends::DX12,
        Some("vulkan") => Backends::VULKAN,
        _ => return Err("Usage: luma-render <dx12|vulkan> <fixtures> [0..1024 iterations] [clean|peak|wave|copy|direct|surface|present|fit|ptp:port|direct:port|present:port|fit:port|usb|usb-present|usb-fit]".into()),
    };
    let dir = PathBuf::from(args.next().ok_or("missing fixture directory")?);
    let n = args
        .next()
        .map(|s| s.parse::<u32>())
        .transpose()?
        .unwrap_or(60);
    if n > 1024 {
        return Err("too many iterations".into());
    }
    let replay = args.next();
    let mapped = replay
        .as_deref()
        .map(|s| s.strip_prefix("sync-").unwrap_or(s))
        .is_some_and(|m| m == "direct" || m.starts_with("direct:"));
    run(
        &pollster::block_on(Lab::init(backend, mapped))?,
        &dir,
        n,
        replay.as_deref(),
    )
}
