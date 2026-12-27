//! Native viewfinder shared by display hosts. The host owns the OS surface and
//! delivers the next compressed frame only when that surface is current.
use crate::{
    COLOR, Monitor,
    cube::Cube,
    live::{Decoder, Upload},
    output::{Output, Viewport},
    reference::Settings,
    waveform::Waveform,
};
use wgpu::*;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Presented,
    // Wait until the next display tick, without retrying this JPEG.
    Busy,
    Suspended,
    InvalidJpeg,
    Rebind,
}

pub struct Player {
    device: Device,
    queue: Queue,
    monitor: Monitor,
    settings: Settings,
    amount: Option<u8>,
    panel: Option<Waveform>,
    decoder: Decoder,
    upload: Upload,
    view: TextureView,
}

impl Player {
    /// Configure once per input format. The same decoder, LUT, peaking pass and
    /// staging buffers survive replacement or rotation of the output window.
    pub fn new(
        device: &Device,
        queue: &Queue,
        size: [u32; 2],
        rgb: &[u8],
        imported: Option<&Cube>,
    ) -> Result<Self> {
        let [width, height] = size;
        if rgb.len() != 33 * 33 * 33 * 3
            || size.contains(&0)
            || size
                .into_iter()
                .any(|d| d > device.limits().max_texture_dimension_2d)
            || !width.is_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT / 4)
            || u64::from(width) * u64::from(height) * 4 > device.limits().max_buffer_size
        {
            return Err("unsupported camera frame or calibration".into());
        }
        let texture = |usage| {
            device.create_texture(&TextureDescriptor {
                label: Some("live preview"),
                size: Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: COLOR,
                usage: TextureUsages::TEXTURE_BINDING | usage,
                texture_binding_view_dimension: None,
                view_formats: &[],
            })
        };
        let input = texture(TextureUsages::COPY_DST);
        let source = input.create_view(&Default::default());
        let monitor = match imported {
            None => Monitor::new(device, queue, &source, rgb),
            Some(cube) => Monitor::with_cube(device, queue, &source, rgb, cube),
        };
        Ok(Self {
            device: device.clone(),
            queue: queue.clone(),
            monitor,
            settings: Settings::default(),
            amount: imported.map(|_| 100),
            panel: None,
            decoder: Decoder::new()?,
            upload: Upload::new(device, &input)?,
            view: texture(TextureUsages::RENDER_ATTACHMENT).create_view(&Default::default()),
        })
    }

    fn invalidate_panel(&mut self) {
        if let Some(panel) = &mut self.panel {
            panel.invalidate();
        }
    }

    pub fn configure(&mut self, settings: &Settings) {
        if self.settings == *settings {
            return;
        }
        // Scopes always read the graded input before screen-space assists.
        if self.settings.profile != settings.profile {
            self.invalidate_panel();
        }
        self.monitor.configure(&self.queue, settings);
        self.settings = *settings;
    }

    pub fn set_amount(&mut self, percent: u8) -> Result<()> {
        let percent = percent.min(100);
        if self.amount == Some(percent) {
            return Ok(());
        }
        self.monitor.set_amount(&self.queue, percent)?;
        self.amount = Some(percent);
        self.invalidate_panel();
        Ok(())
    }

    /// The host supplies the same 520×210 RGBA8 grid it already uses for labels.
    /// No background timer. Zero removes both the graph and its cached resources.
    pub fn waveform(
        &mut self,
        output: &Output<'_>,
        area: Viewport,
        grid: &[u8],
        hz: u32,
    ) -> Result<()> {
        self.panel = if hz == 0 {
            None
        } else {
            Some(Waveform::new(
                &self.device,
                &self.queue,
                &self.monitor,
                output.format(),
                area,
                grid,
                hz,
            )?)
        };
        Ok(())
    }

    pub fn clear_waveform(&mut self) {
        self.panel = None;
    }

    pub fn waveform_updates(&self) -> u32 {
        self.panel.as_ref().map_or(0, |p| p.updates)
    }

    pub fn bind<'w>(
        &mut self,
        surface: Surface<'w>,
        adapter: &Adapter,
        size: [u32; 2],
        left: bool,
    ) -> Result<Output<'w>> {
        let mut output = Output::new(surface, adapter, &self.view, left, false)?;
        self.panel = None;
        self.resize(&mut output, size)?;
        Ok(output)
    }

    pub fn resize(&mut self, output: &mut Output<'_>, size: [u32; 2]) -> Result<()> {
        if size
            .into_iter()
            .any(|d| d > self.device.limits().max_texture_dimension_2d)
        {
            return Err("display exceeds texture limit".into());
        }
        self.invalidate_panel();
        output.resize(&self.device, size);
        Ok(())
    }

    /// The JPEG is only borrowed for decode. No previous frame is re-presented
    /// on a bad packet, a busy GPU, a hidden window or a replaced surface.
    pub fn present(&mut self, output: &mut Output<'_>, jpeg: &mut [u8]) -> Result<Status> {
        if !output.active() {
            return Ok(Status::Suspended);
        }
        let Some(slot) = self.upload.try_begin(&self.device)? else {
            return Ok(Status::Busy);
        };
        let Ok(frame) = slot.decode(&mut self.decoder, jpeg) else {
            return Ok(Status::InvalidJpeg);
        };
        let screen = match output.acquire(&self.device) {
            Ok(Some(screen)) => screen,
            Ok(None) => return Ok(Status::Suspended),
            Err(
                CurrentSurfaceTexture::Timeout
                | CurrentSurfaceTexture::Outdated
                | CurrentSurfaceTexture::Occluded,
            ) => return Ok(Status::Busy),
            Err(CurrentSurfaceTexture::Lost) => return Ok(Status::Rebind),
            Err(_) => return Err("native presentation failed".into()),
        };
        let encoder = self.device.create_command_encoder(&Default::default());
        frame.submit(&self.queue, encoder, |encoder| {
            if let Some(panel) = self.panel.as_mut().filter(|p| p.fits(screen.texture())) {
                panel.prepare(encoder, &self.monitor);
                screen.draw_with(encoder, &self.monitor, 0, |pass| panel.draw(pass));
            } else {
                screen.draw(encoder, &self.monitor, 0);
            }
        })?;
        screen.present(&self.queue);
        Ok(Status::Presented)
    }
}
