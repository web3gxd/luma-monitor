//! Single-queue native display. Static photos, labels and charts remain resident.
//! A Sony JPEG decodes straight into a reusable GPU upload slot.
use crate::{
    RESOLVE,
    charts::{Charts, Request},
    compositor::Compositor,
    config::Preferences,
    paint::{self, Scene},
    view::Screen,
};
use luma_render::{
    COLOR, Monitor,
    cube::Cube,
    live::{Decoder, Upload},
    reference::Settings,
};
use std::time::{Duration, Instant};
use wgpu::*;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub fn texture(device: &Device, [width, height]: [u32; 2], usage: TextureUsages) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some("LUMA RGBA8"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: COLOR,
        usage: usage | TextureUsages::TEXTURE_BINDING,
        texture_binding_view_dimension: None,
        view_formats: &[],
    })
}
pub fn write(
    queue: &Queue,
    texture: &Texture,
    [x, y]: [u32; 2],
    [width, height]: [u32; 2],
    data: &[u8],
) {
    queue.write_texture(
        TexelCopyTextureInfo {
            origin: Origin3d { x, y, z: 0 },
            ..texture.as_image_copy()
        },
        data,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: None,
        },
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}
/// Only reads SOF metadata. The platform decoder validates the whole JPEG.
pub fn jpeg_size(bytes: &[u8]) -> Option<[u32; 2]> {
    if !bytes.starts_with(&[255, 216]) {
        return None;
    }
    let mut at = 2;
    loop {
        if *bytes.get(at)? != 255 {
            return None;
        }
        while *bytes.get(at)? == 255 {
            at += 1;
        }
        let kind = bytes[at];
        at += 1;
        if matches!(kind, 0xd9 | 0xda) {
            return None;
        }
        if matches!(kind, 0xd0..=0xd8 | 1) {
            continue;
        }
        let n = usize::from(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
        if n < 2 {
            return None;
        }
        let seg = bytes.get(at..at + n)?;
        if matches!(kind,0xc0..=0xc3|0xc5..=0xc7|0xc9..=0xcb|0xcd..=0xcf) && n >= 8 {
            let h = u16::from_be_bytes([seg[3], seg[4]]) as u32;
            let w = u16::from_be_bytes([seg[5], seg[6]]) as u32;
            return (w > 0 && h > 0 && w <= 4096 && h <= 4096).then_some([w, h]);
        }
        at += n;
    }
}

pub struct Display {
    surface: Surface<'static>,
    config: SurfaceConfiguration,
    changed: bool,
}
impl Display {
    pub fn new(gpu: &Gpu, surface: Surface<'static>, px: [u32; 2]) -> Result<Self> {
        let mut config = surface
            .get_default_config(&gpu.adapter, px[0], px[1])
            .ok_or("Unsupported surface")?;
        if !surface
            .get_capabilities(&gpu.adapter)
            .formats
            .contains(&gpu.format)
        {
            return Err("SDR surface unavailable".into());
        }
        config.format = gpu.format;
        config.present_mode = PresentMode::Fifo;
        config.desired_maximum_frame_latency = 2;
        Ok(Self {
            surface,
            config,
            changed: true,
        })
    }
    #[cfg(windows)]
    pub(crate) fn invalidate(&mut self) {
        self.changed = true;
    }
    pub fn acquire(&mut self, device: &Device, px: [u32; 2]) -> Result<Option<SurfaceTexture>> {
        let max = device.limits().max_texture_dimension_2d;
        if px.iter().any(|&v| v == 0 || v > max) {
            return Ok(None);
        }
        if self.changed || [self.config.width, self.config.height] != px {
            [self.config.width, self.config.height] = px;
            self.surface.configure(device, &self.config);
            self.changed = false;
        }
        match self.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(s) => Ok(Some(s)),
            CurrentSurfaceTexture::Suboptimal(s) => {
                self.changed = true;
                Ok(Some(s))
            }
            CurrentSurfaceTexture::Outdated => {
                self.changed = true;
                Ok(None)
            }
            CurrentSurfaceTexture::Timeout | CurrentSurfaceTexture::Occluded => Ok(None),
            _ => Err("Поверхность экрана недоступна".into()),
        }
    }
}
pub fn instance() -> Instance {
    let backends = if cfg!(windows) {
        Backends::DX12 | Backends::VULKAN
    } else {
        Backends::VULKAN
    };
    #[cfg(all(feature = "qa", windows))]
    let backends = match std::env::var("LUMA_GPU").as_deref() {
        Ok("dx12") => Backends::DX12,
        Ok("vulkan") => Backends::VULKAN,
        _ => backends,
    };
    Instance::new(InstanceDescriptor {
        backends,
        ..InstanceDescriptor::new_without_display_handle()
    })
}
struct Source {
    size: [u32; 2],
    raw: Texture,
    stage: Option<Upload>,
    processed: Option<(Texture, TextureView)>,
    monitor: Monitor,
    last: Option<(Settings, u8, u8)>,
    fresh: bool,
}
impl Source {
    fn new(device: &Device, queue: &Queue, size: [u32; 2], cube: Option<&Cube>) -> Self {
        let raw = texture(
            device,
            size,
            TextureUsages::COPY_DST | TextureUsages::COPY_SRC,
        );
        let monitor = Self::monitor(device, queue, &raw, cube);
        Self {
            size,
            raw,
            stage: None,
            processed: None,
            monitor,
            last: None,
            fresh: true,
        }
    }
    fn monitor(device: &Device, queue: &Queue, raw: &Texture, cube: Option<&Cube>) -> Monitor {
        let source = raw.create_view(&Default::default());
        if let Some(cube) = cube {
            Monitor::with_cube(device, queue, &source, RESOLVE, cube)
        } else {
            Monitor::new(device, queue, &source, RESOLVE)
        }
    }
    fn resize(&mut self, device: &Device, size: [u32; 2]) -> Result<()> {
        if size != self.size {
            let raw = texture(
                device,
                size,
                TextureUsages::COPY_DST | TextureUsages::COPY_SRC,
            );
            self.monitor
                .rebind_texture(device, &raw.create_view(&Default::default()))?;
            self.raw = raw;
            self.size = size;
            self.stage = None;
            self.processed = None;
            self.fresh = true;
        }
        Ok(())
    }
    fn configure(
        &mut self,
        device: &Device,
        queue: &Queue,
        ui: &mut Compositor,
        settings: Settings,
        amount: u8,
        key: u8,
    ) -> Result<bool> {
        if self.last != Some((settings, amount, key)) {
            self.monitor.configure(queue, &settings);
            if amount != 255 {
                self.monitor.set_amount(queue, amount)?;
            }
            if self.last.map_or(0, |t| t.2) != key {
                self.monitor.chroma(queue, key);
            }
            self.last = Some((settings, amount, key));
            self.fresh = true;
        }
        let grade = key > 0
            || settings.profile != 0
            || (1..=100).contains(&amount)
            || settings.sensitivity != 0
            || settings.zebra <= 100
            || settings.false_color != 0
            || settings.white <= 100
            || settings.black <= 100;
        let feed = if grade {
            &self
                .processed
                .get_or_insert_with(|| {
                    let output = texture(
                        device,
                        self.size,
                        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
                    );
                    let view = output.create_view(&Default::default());
                    (output, view)
                })
                .0
        } else {
            &self.raw
        };
        ui.bind(device, paint::VIDEO, feed);
        Ok(grade)
    }
}
pub struct Gpu {
    pub device: Device,
    pub queue: Queue,
    pub adapter: Adapter,
    pub format: TextureFormat,
    ui: Compositor,
    video: Option<Source>,
    photo: Option<Source>,
    valid: bool,
    photo_scopes: Option<[u32; 2]>,
    cube: Option<Cube>,
    pub(crate) decoder: Decoder,
    pub charts: Option<Charts>,
}
#[derive(Default, Debug)]
pub struct Cost {
    pub decode: Duration,
    pub submit: Duration,
    pub charts: Duration,
    pub measured: bool,
    pub graph: bool,
}
pub struct Draw<'a> {
    pub screen: &'a Screen,
    pub prefs: &'a Preferences,
    pub photo: bool,
    pub review: bool,
    pub clean: bool,
    pub blink: bool,
    pub meter: Request,
    pub measure: bool,
    pub jpeg: Option<&'a mut [u8]>,
}
impl Gpu {
    pub fn new(instance: &Instance, surface: Option<&Surface<'_>>) -> Result<Self> {
        Self::request(instance, surface, Features::empty())
    }
    fn request(
        instance: &Instance,
        surface: Option<&Surface<'_>>,
        features: Features,
    ) -> Result<Self> {
        // Prefer an integrated device before any backend preference. On an
        // equivalent Windows GPU DX12 uses less engine time in live view.
        #[cfg(windows)]
        {
            let mut candidates =
                pollster::block_on(instance.enumerate_adapters(Backends::DX12 | Backends::VULKAN));
            candidates.sort_by_key(|a| {
                let info = a.get_info();
                let rank = match info.device_type {
                    DeviceType::IntegratedGpu => 0,
                    DeviceType::DiscreteGpu => 1,
                    DeviceType::Cpu => 3,
                    _ => 2,
                };
                (rank, info.backend != Backend::Dx12)
            });
            let mut last_error: Box<dyn std::error::Error> =
                "Требуется DirectX 12 или Vulkan".into();
            for adapter in candidates {
                if surface.is_some_and(|s| !adapter.is_surface_supported(s)) {
                    continue;
                }
                match Self::on_adapter(adapter, surface, features) {
                    Ok(gpu) => return Ok(gpu),
                    Err(error) => last_error = error,
                }
            }
            Err(last_error)
        }
        #[cfg(not(windows))]
        {
            let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
                compatible_surface: surface,
                power_preference: PowerPreference::LowPower,
                ..Default::default()
            }))?;
            Self::on_adapter(adapter, surface, features)
        }
    }

    fn on_adapter(
        adapter: Adapter,
        surface: Option<&Surface<'_>>,
        features: Features,
    ) -> Result<Self> {
        let limits = adapter.limits();
        let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
            required_features: features,
            required_limits: Limits {
                max_texture_dimension_2d: limits.max_texture_dimension_2d,
                ..Limits::default()
            },
            ..Default::default()
        }))?;
        let format = match surface {
            None => COLOR,
            Some(s) => [COLOR, TextureFormat::Bgra8Unorm]
                .into_iter()
                .find(|f| s.get_capabilities(&adapter).formats.contains(f))
                .ok_or("Требуется экран SDR")?,
        };
        let ui = Compositor::new(&device, format);
        Ok(Self {
            device,
            queue,
            adapter,
            format,
            ui,
            decoder: Decoder::new()?,
            video: None,
            photo: None,
            valid: false,
            photo_scopes: None,
            cube: None,
            charts: None,
        })
    }
    pub fn invalidate(&mut self) {
        self.valid = false;
        self.ui.remove(paint::VIDEO);
        if let Some(charts) = &mut self.charts {
            charts.discard();
        }
        self.ui.remove(paint::CHART1);
        self.ui.remove(paint::CHART2);
    }
    pub fn reset_upload(&mut self) {
        if let Some(source) = &mut self.video {
            source.stage = None;
            source.fresh = true;
        }
    }
    pub fn scene(&mut self, px: [u32; 2], scene: Scene) {
        self.ui.scene(&self.device, &self.queue, px, scene);
    }
    fn check(&self, size: [u32; 2], data: Option<&[u8]>) -> Result<()> {
        let pixels = u64::from(size[0]) * u64::from(size[1]);
        if pixels == 0
            || pixels > 64 * 1024 * 1024
            || size
                .iter()
                .any(|&v| v > self.device.limits().max_texture_dimension_2d)
            || data.is_some_and(|d| d.len() as u64 != pixels * 4)
        {
            return Err("Неподдерживаемый размер изображения".into());
        }
        Ok(())
    }
    pub fn image(&mut self, photo: bool, size: [u32; 2], rgba: &[u8]) -> Result<()> {
        self.check(size, Some(rgba))?;
        if photo {
            self.photo_scopes = None;
        } else {
            self.valid = true;
        }
        let target = if photo {
            &mut self.photo
        } else {
            &mut self.video
        };
        let source = target.get_or_insert_with(|| {
            Source::new(
                &self.device,
                &self.queue,
                size,
                if photo { None } else { self.cube.as_ref() },
            )
        });
        source.resize(&self.device, size)?;
        write(&self.queue, &source.raw, [0, 0], size, rgba);
        source.fresh = true;
        Ok(())
    }
    pub fn release_photo(&mut self) {
        self.photo = None;
    }
    pub fn cube(&mut self, cube: Cube) {
        self.cube = Some(cube);
        if let Some(src) = &mut self.video {
            src.monitor = Source::monitor(&self.device, &self.queue, &src.raw, self.cube.as_ref());
            src.last = None;
        }
    }
    pub fn reference(&mut self, size: [u32; 2], rgba: &[u8]) -> Result<()> {
        self.check(size, Some(rgba))?;
        let t = texture(&self.device, size, TextureUsages::COPY_DST);
        write(&self.queue, &t, [0, 0], size, rgba);
        self.ui.reference(&self.device, Some(&t));
        Ok(())
    }
    pub fn compare(&mut self, on: bool) -> Result<()> {
        if on && !self.valid {
            return Err("Нет кадра".into());
        }
        if !on {
            self.ui.remove(paint::ORIGINAL);
            return Ok(());
        }
        let live = self.video.as_ref().ok_or("Нет кадра")?;
        let t = texture(&self.device, live.size, TextureUsages::COPY_DST);
        let mut copy = self.device.create_command_encoder(&Default::default());
        copy.copy_texture_to_texture(live.raw.as_image_copy(), t.as_image_copy(), live.raw.size());
        self.queue
            .submit([copy.finish()])
            .ok_or("Не удалось сохранить кадр")?;
        self.ui.bind(&self.device, paint::ORIGINAL, &t);
        Ok(())
    }
    pub fn thumbnail(&mut self, id: u64, size: [u32; 2], rgba: &[u8]) -> Result<()> {
        self.check(size, Some(rgba))?;
        let t = texture(&self.device, size, TextureUsages::COPY_DST);
        write(&self.queue, &t, [0, 0], size, rgba);
        self.ui.bind(&self.device, id, &t);
        Ok(())
    }
    pub fn retain_thumbs(&mut self, ids: &[u64]) {
        self.ui.retain_thumbs(ids);
    }
    pub fn draw(&mut self, target: &TextureView, frame: Draw<'_>) -> Result<Option<Cost>> {
        let mut cost = Cost::default();
        let start = Instant::now();
        if let Some(jpeg) = frame.jpeg.as_deref() {
            let size = jpeg_size(jpeg).ok_or("Повреждён заголовок JPEG")?;
            self.check(size, None)?;
            let source = self.video.get_or_insert_with(|| {
                Source::new(&self.device, &self.queue, size, self.cube.as_ref())
            });
            source.resize(&self.device, size)?;
        }
        let device = &self.device;
        let queue = &self.queue;
        let showing = frame.review || self.valid || frame.jpeg.is_some();
        if frame.meter.active() && showing {
            let chart = self.charts.get_or_insert_with(|| Charts::new(device));
            self.ui.bind(device, paint::CHART1, &chart.texture);
            self.ui.bind(device, paint::CHART2, &chart.texture);
        }
        let src = if frame.review {
            self.photo.as_mut()
        } else {
            self.video.as_mut().filter(|_| showing)
        };
        let extent = frame.screen.bounds().size();
        self.ui.options(
            queue,
            [extent.x, extent.y],
            frame.prefs,
            frame.photo,
            frame.clean,
            frame.blink,
        );
        let mut encoder = device.create_command_encoder(&Default::default());
        if let Some(src) = src {
            let amount = if !frame.review && self.cube.is_some() {
                if frame.prefs.on(crate::config::Key::Lut) && !frame.photo {
                    frame.prefs.get(crate::config::Key::Amount)
                } else {
                    0
                }
            } else {
                255
            };
            let key = if !frame.photo && !frame.clean && frame.prefs.on(crate::config::Key::Chroma)
            {
                frame.prefs.get(crate::config::Key::KeyLevel)
            } else {
                0
            };
            let grade = src.configure(
                device,
                queue,
                &mut self.ui,
                frame.prefs.effects(frame.photo, frame.clean),
                amount,
                key,
            )?;
            let redraw = src.fresh || frame.jpeg.is_some();
            let encoded = if let Some(jpeg) = frame.jpeg {
                if src.stage.is_none() {
                    src.stage = Some(Upload::new(device, &src.raw)?);
                }
                let Some(slot) = src.stage.as_mut().unwrap().try_begin(device)? else {
                    return Ok(None);
                };
                Some(slot.decode(&mut self.decoder, jpeg)?)
            } else {
                None
            };
            cost.decode = start.elapsed();
            let submit = Instant::now();
            let mut draw = |encoder: &mut CommandEncoder| {
                if grade && redraw {
                    src.monitor
                        .draw(encoder, &src.processed.as_ref().unwrap().1, None);
                }
                if frame.meter.active()
                    && frame.measure
                    && (!frame.review || self.photo_scopes != Some(frame.meter.modes))
                {
                    self.photo_scopes = frame.review.then_some(frame.meter.modes);
                    let t = Instant::now();
                    self.charts.as_mut().unwrap().encode(
                        device,
                        queue,
                        encoder,
                        &src.monitor,
                        frame.meter,
                    );
                    cost.charts = t.elapsed();
                    cost.measured = true;
                    cost.graph = frame.meter.modes[0] != crate::charts::OFF;
                }
                self.ui.draw(encoder, target);
            };
            if let Some(slot) = encoded {
                slot.submit(queue, encoder, draw)?;
            } else {
                draw(&mut encoder);
                queue.submit([encoder.finish()]).ok_or("GPU submit")?;
            }
            cost.submit = submit.elapsed();
            src.fresh = false;
            if !frame.review {
                self.valid = true;
            }
        } else {
            self.ui.remove(paint::VIDEO);
            self.ui.draw(&mut encoder, target);
            queue.submit([encoder.finish()]).ok_or("GPU submit")?;
        }
        Ok(Some(cost))
    }
}
#[cfg(all(test, windows, feature = "qa"))]
#[path = "gpu_times.rs"]
mod gpu_times;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn headers() {
        assert_eq!(jpeg_size(crate::DEMO), Some([1280, 853]));
        for i in 0..100 {
            assert!(jpeg_size(&crate::DEMO[..i]).is_none());
        }
        for data in [
            &[255u8, 216, 255, 255, 255][..],
            &[255, 216, 255, 192, 0, 1],
            &[255, 216, 255, 218],
        ] {
            assert_eq!(jpeg_size(data), None);
        }
    }
    #[test]
    fn native_shaders_validate() {
        use wgpu::naga::{
            self,
            valid::{Capabilities, ValidationFlags, Validator},
        };
        for src in [include_str!("charts.wgsl"), include_str!("interface.wgsl")] {
            let module = naga::front::wgsl::parse_str(src)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
            Validator::new(ValidationFlags::all(), Capabilities::empty())
                .validate(&module)
                .unwrap();
        }
    }
}
