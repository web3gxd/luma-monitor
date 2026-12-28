//! Swap-chain checks use a synthetic sink, never a camera or a visible application.
#[cfg(windows)]
pub use crate::hidden::Sink;
#[cfg(target_os = "android")]
pub use crate::reader::Sink;
use crate::{Result, Scene, Settings};
use luma_render::output::{Frame, Output, Viewport};
use wgpu::*;

pub fn connect<'w>(
    scene: &Scene<'_>,
    sink: &'w Sink,
    size: [u32; 2],
    verify: bool,
) -> Result<Output<'w>> {
    let lab = scene.lab;
    let surface = sink.surface(&lab.instance)?;
    let mut output = Output::new(
        surface,
        &lab.adapter,
        &scene.view,
        cfg!(target_os = "android"),
        verify,
    )?;
    output.resize(&lab.device, size);
    Ok(output)
}

pub fn acquire<'a>(out: &'a mut Output<'_>, device: &Device) -> Result<Frame<'a>> {
    // Every delivered frame is required in this controlled test. Never spin,
    // resubmit an operation or silently count an occluded surface as shown.
    out.acquire(device)
        .map_err(|why| format!("failed to acquire test surface: {why:?}"))?
        .ok_or_else(|| "test surface suspended".into())
}

fn compare(
    scene: &Scene<'_>,
    source: &[u8],
    pixels: &[u8],
    size: [u32; 2],
    panel: Option<Viewport>,
) -> Result<u8> {
    let [width, height] = size;
    let [w, h] = [scene.input.width(), scene.input.height()];
    let rect =
        Viewport::fit([w, h], size, cfg!(target_os = "android")).ok_or("invalid viewport")?;
    if pixels.len() != (width * height * 4) as usize {
        return Err("invalid length of presented frame".into());
    }
    let sample = |x: u32, y: u32, c: usize| {
        f32::from(source[((y.min(h - 1) * w + x.min(w - 1)) * 4) as usize + c])
    };
    let coord = |n, from, to| ((n as f32 + 0.5) * from as f32 / to as f32 - 0.5).max(0.0);
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let mut max = 0;
    for (i, p) in pixels.as_chunks::<4>().0.iter().enumerate() {
        if panel.is_some_and(|p| {
            (i as u32 % width).wrapping_sub(p.x) < p.width
                && (i as u32 / width).wrapping_sub(p.y) < p.height
        }) {
            continue;
        }
        let x = (i as u32 % width).wrapping_sub(rect.x);
        let y = (i as u32 / width).wrapping_sub(rect.y);
        if x >= rect.width || y >= rect.height {
            if *p != [0, 0, 0, 255] {
                return Err("letterbox not opaque black".into());
            }
            continue;
        }
        let u = coord(x, w, rect.width);
        let v = coord(y, h, rect.height);
        let (ix, iy) = (u as u32, v as u32);
        for (c, &value) in p.iter().enumerate() {
            let at = |j| mix(sample(ix, j, c), sample(ix + 1, j, c), u.fract());
            let expected = mix(at(iy), at(iy + 1), v.fract()).round() as u8;
            max = max.max(value.abs_diff(expected));
            if max
                > if [w, h] == [rect.width, rect.height] {
                    0
                } else {
                    2
                }
            {
                return Err(format!(
                    "surface at {x},{y} channel {c} got {value} expected {expected}"
                )
                .into());
            }
        }
    }
    Ok(max)
}

pub fn check(scene: &Scene<'_>, settings: &Settings) -> Result<()> {
    let lab = scene.lab;
    let device = &lab.device;
    let mut verified = 0;
    for size in [
        [1024, 576],
        [1280, 576],
        [576, 1024],
        [1536, 1024],
        [2424, 1080],
    ] {
        let [w, h] = size;
        let sink = Sink::new(w, h)?;
        let mut out = connect(scene, &sink, size, cfg!(windows))?;
        let direct = out.is_direct();
        let copy = cfg!(windows) && out.can_copy();
        for flip in [0, 1] {
            if flip == 1 {
                // Detach between frames. Do not query or submit GPU work while minimized.
                out.resize(device, [0, h]);
                if !matches!(out.acquire(device), Ok(None)) {
                    return Err("zero-sized output acquired a frame".into());
                }
                out.resize(device, size);
            }
            let options = Settings { flip, ..*settings };
            scene.monitor.configure(&lab.queue, &options);
            let frame = acquire(&mut out, device)?;
            let format = frame.texture().format();
            if frame.texture().width() != w || frame.texture().height() != h {
                return Err("wrong size returned by swap chain".into());
            }
            let mut encoder = device.create_command_encoder(&Default::default());
            frame.draw(&mut encoder, &scene.monitor, 0);
            let before = if copy {
                let row = (4 * w).next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
                let stage = lab.buffer(
                    u64::from(row * h),
                    BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                );
                encoder.copy_texture_to_buffer(
                    frame.texture().as_image_copy(),
                    TexelCopyBufferInfo {
                        buffer: &stage,
                        layout: TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(row),
                            rows_per_image: None,
                        },
                    },
                    frame.texture().size(),
                );
                let data = lab.read(encoder, &stage)?;
                let mut rgba: Vec<u8> = data
                    .chunks_exact(row as usize)
                    .flat_map(|line| line[..(4 * w) as usize].iter().copied())
                    .collect();
                if format == TextureFormat::Bgra8Unorm {
                    for p in rgba.as_chunks_mut::<4>().0 {
                        p.swap(0, 2);
                    }
                }
                Some(rgba)
            } else {
                lab.queue.submit([encoder.finish()]);
                None
            };
            frame.present(&lab.queue);
            let after = sink.consume(true)?;
            let side = if after.is_some() {
                "consumer"
            } else {
                "before_flip"
            };
            let pixels = after
                .or(before)
                .ok_or("surface does not support verification")?;
            // Build the reference only after the actual surface submission. A missing
            // monitor pass must not be masked by a prefilled source for the fit pass.
            let source = scene.capture(&options)?;
            let error = compare(scene, &source, &pixels, size, None)?;
            println!(
                "surface={w}x{h} format={format:?} direct={direct} flip={flip} sample={side} max={error}"
            );
            verified += 1;
        }
        lab.wait()?;
        // Drop Output before its window. Rebinding should preserve LUT and source.
    }
    println!("PASS {verified} presented frames, resize, suspend, rebind, orientation and RGB");
    Ok(())
}

/// Test the public decoder-to-window API independently of the CLI profiler.
pub fn check_player(scene: &Scene<'_>, rgb: &[u8], jpeg: &mut [u8]) -> Result<()> {
    use luma_render::player::{Player, Status};
    let lab = scene.lab;
    let size = [1024, 576];
    if Player::new(&lab.device, &lab.queue, size, &[], None).is_ok()
        || Player::new(&lab.device, &lab.queue, [641, 480], rgb, None).is_ok()
    {
        return Err("unsupported player parameters accepted".into());
    }
    let mut player = Player::new(&lab.device, &lab.queue, size, rgb, None)?;
    for destination in [size, [576, 1024], [2424, 1080], size] {
        let [w, h] = destination;
        let sink = Sink::new(w, h)?;
        let mut output = player.bind(
            sink.surface(&lab.instance)?,
            &lab.adapter,
            destination,
            cfg!(target_os = "android"),
        )?;
        player.resize(&mut output, [0, h])?;
        if player.present(&mut output, &mut [])? != Status::Suspended {
            return Err("decoder ran on suspended output".into());
        }
        player.resize(&mut output, destination)?;
        if player.present(&mut output, &mut [])? != Status::InvalidJpeg {
            return Err("invalid JPEG presented".into());
        }
        for flip in [0, 1, 0] {
            let settings = Settings {
                profile: 3,
                flip,
                ..Default::default()
            };
            player.configure(&settings);
            if player.present(&mut output, jpeg)? != Status::Presented {
                return Err("player did not present a fresh JPEG".into());
            }
            if let Some(pixels) = sink.consume(true)? {
                compare(
                    scene,
                    &scene.capture(&settings)?,
                    &pixels,
                    destination,
                    None,
                )?;
            }
            let mut sample = vec![0; 256 * 144 * 4];
            if player.meter(true, &mut sample)? {
                return Err("received stale graded pixels".into());
            }
            lab.wait()?;
            if !player.meter(false, &mut sample)? {
                return Err("graded readback unavailable".into());
            }
            let graded = scene.capture(&Settings {
                flip: 0,
                ..settings
            })?;
            for (p, pixel) in sample.as_chunks::<4>().0.iter().enumerate() {
                let offset = ((p / 256 * 4 + 2) * 1024 + (p % 256 * 4 + 2)) * 4;
                if pixel != &graded[offset..offset + 4] {
                    return Err("meter differs from calibrated source".into());
                }
            }
        }
        let area = Viewport {
            x: 12,
            y: 14,
            width: 520,
            height: 210,
        };
        let grid = [12u8, 14, 15, 255].repeat(520 * 210);
        player.waveform(&output, area, &grid, 1)?;
        let started = std::time::Instant::now();
        for active in [true, false] {
            if !active {
                player.waveform(&output, area, &[], 0)?;
            }
            let settings = Settings {
                profile: 3,
                sensitivity: 61,
                ..Default::default()
            };
            player.configure(&settings);
            if player.present(&mut output, jpeg)? != Status::Presented
                || player.waveform_updates() != u32::from(active)
            {
                return Err("waveform activation failed".into());
            }
            if let Some(pixels) = sink.consume(true)? {
                if active {
                    let source = scene.capture(&Settings {
                        profile: 3,
                        ..Default::default()
                    })?;
                    verify_wave(&source, &pixels, w, area)?;
                }
                compare(
                    scene,
                    &scene.capture(&settings)?,
                    &pixels,
                    destination,
                    active.then_some(area),
                )?;
            }
            lab.wait()?;
            if active {
                // Screen assists and mirror must not force another graph sample.
                let visible = Settings {
                    flip: 1,
                    peak_color: 2,
                    ..settings
                };
                player.configure(&visible);
                player.configure(&visible);
                if player.present(&mut output, jpeg)? != Status::Presented {
                    return Err("assist change blocked preview".into());
                }
                sink.consume(false)?;
                lab.wait()?;
                if started.elapsed().as_millis() < 1000 && player.waveform_updates() != 1 {
                    return Err("display-only change triggered extra metering".into());
                }
            }
        }
    }
    println!(
        "PASS native player JPEG, invalid input, suspend, 4 surfaces and 24 frames including waveform"
    );
    Ok(())
}
fn verify_wave(source: &[u8], pixels: &[u8], width: u32, area: Viewport) -> Result<()> {
    use luma_render::scopes::{HEIGHT, HIST_BINS, WIDTH, reference};
    let bins = reference(source, 1024, 576, &[], &Settings::default());
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let bin = HIST_BINS + y * WIDTH + x;
            let density = if x < 480 && (7..205).contains(&y) {
                bins[bin].min(255) + bins[bin - WIDTH].min(255)
            } else {
                0
            };
            let index = ((y + area.y as usize) * width as usize + x + area.x as usize) * 4;
            for (i, (base, tint)) in [(12., 28.), (14., 48.), (15., 41.), (255., 0.)]
                .into_iter()
                .enumerate()
            {
                let expected = (base + tint * density as f32 / 32.).round_ties_even() as u8;
                if pixels[index + i].abs_diff(expected) > 1 {
                    return Err(format!(
                        "waveform mismatch at {x},{y},{i}: {} vs {expected}",
                        pixels[index + i]
                    )
                    .into());
                }
            }
        }
    }
    Ok(())
}
