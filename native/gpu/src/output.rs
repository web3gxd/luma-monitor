//! Shared SDR presentation. Decoding, peaking and scopes stay in camera coordinates.
use crate::{COLOR, Monitor};
use wgpu::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Viewport {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Viewport {
    pub fn fit(source: [u32; 2], window: [u32; 2], left: bool) -> Option<Self> {
        if source.contains(&0) || window.contains(&0) {
            return None;
        }
        let [w, h] = window;
        let [sx, sy] = source.map(f64::from);
        let scale = (f64::from(w) / sx).min(f64::from(h) / sy);
        let width = ((sx * scale).round() as u32).clamp(1, w);
        let height = ((sy * scale).round() as u32).clamp(1, h);
        Some(Self {
            x: if left { 0 } else { (w - width) / 2 },
            y: (h - height) / 2,
            width,
            height,
        })
    }
}

/// Drop this before destroying the native window. A replacement can keep the
/// same adapter, decoder, input textures, monitor, LUT and scope buffers.
pub struct Output<'w> {
    surface: Surface<'w>,
    config: SurfaceConfiguration,
    source: TextureView,
    left: bool,
    viewport: Option<Viewport>,
    fit: Option<Fit>,
    configure: bool,
}

impl<'w> Output<'w> {
    pub fn new(
        surface: Surface<'w>,
        adapter: &Adapter,
        source: &TextureView,
        left: bool,
        verify: bool,
    ) -> Result<Self, &'static str> {
        let caps = surface.get_capabilities(adapter);
        let mut config = surface
            .get_default_config(adapter, 1, 1)
            .ok_or("surface not supported by this adapter")?;
        // Never apply an implicit second sRGB transfer to the user's Resolve codes.
        config.format = [COLOR, TextureFormat::Bgra8Unorm]
            .into_iter()
            .find(|f| caps.formats.contains(f))
            .ok_or("no SDR unorm surface format")?;
        config.present_mode = PresentMode::Fifo;
        if verify && caps.usages.contains(TextureUsages::COPY_SRC) {
            config.usage |= TextureUsages::COPY_SRC;
        }
        if source.texture().format() != COLOR
            || !source
                .texture()
                .usage()
                .contains(TextureUsages::TEXTURE_BINDING)
        {
            return Err("intermediate frame must be a readable RGBA8 monitor texture");
        }
        Ok(Self {
            surface,
            config,
            source: source.clone(),
            left,
            viewport: None,
            fit: None,
            configure: true,
        })
    }

    pub fn resize(&mut self, device: &Device, size: [u32; 2]) {
        let input = self.source.texture();
        let image = [input.width(), input.height()];
        let viewport = Viewport::fit(image, size, self.left);
        if self.viewport == viewport && size == [self.config.width, self.config.height] {
            return;
        }
        self.viewport = viewport;
        self.configure = true;
        if viewport.is_none() {
            return;
        }
        [self.config.width, self.config.height] = size;
        if size == image && self.config.format == COLOR {
            self.fit = None;
        } else if self.fit.is_none() {
            self.fit = Some(Fit::new(device, self.config.format, &self.source));
        }
    }

    pub fn format(&self) -> TextureFormat {
        self.config.format
    }

    pub fn active(&self) -> bool {
        self.viewport.is_some()
    }

    pub fn is_direct(&self) -> bool {
        self.viewport.is_some() && self.fit.is_none()
    }

    pub fn can_copy(&self) -> bool {
        self.config.usage.contains(TextureUsages::COPY_SRC)
    }

    /// Acquire before requesting another camera frame. None pauses work on a
    /// zero-area surface. Return occlusion/timeout to the host without polling.
    /// On Lost the host must discard Output and bind the replacement window.
    pub fn acquire(&mut self, device: &Device) -> Result<Option<Frame<'_>>, CurrentSurfaceTexture> {
        let Some(viewport) = self.viewport else {
            return Ok(None);
        };
        if self.configure {
            self.surface.configure(device, &self.config);
            self.configure = false;
        }
        let swap = match self.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(t) => t,
            CurrentSurfaceTexture::Suboptimal(t) => {
                self.configure = true;
                t
            }
            CurrentSurfaceTexture::Outdated => {
                self.configure = true;
                return Err(CurrentSurfaceTexture::Outdated);
            }
            state => return Err(state),
        };
        Ok(Some(Frame {
            swap,
            source: &self.source,
            fit: self.fit.as_ref(),
            viewport,
        }))
    }
}

/// Its borrow prevents a resize, reconfigure or window release while in flight.
pub struct Frame<'a> {
    swap: SurfaceTexture,
    source: &'a TextureView,
    fit: Option<&'a Fit>,
    viewport: Viewport,
}

impl Frame<'_> {
    pub fn draw(&self, encoder: &mut CommandEncoder, monitor: &Monitor, slot: usize) {
        self.draw_with(encoder, monitor, slot, |_| {});
    }

    pub(super) fn draw_with(
        &self,
        encoder: &mut CommandEncoder,
        monitor: &Monitor,
        slot: usize,
        overlay: impl FnOnce(&mut RenderPass<'_>),
    ) {
        let target = self.swap.texture.create_view(&Default::default());
        if let Some(fit) = self.fit {
            monitor.draw_slot(encoder, self.source, slot, None);
            fit.blit(encoder, &target, self.viewport, overlay);
        } else {
            monitor.draw_with(encoder, &target, slot, None, overlay);
        }
    }

    pub fn texture(&self) -> &Texture {
        &self.swap.texture
    }

    pub fn present(self, queue: &Queue) {
        queue.present(self.swap);
    }
}

pub(super) struct Fit {
    pipeline: RenderPipeline,
    group: BindGroup,
}

impl Fit {
    pub(super) fn new(device: &Device, format: TextureFormat, source: &TextureView) -> Self {
        let sampler = device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let shader = device.create_shader_module(include_wgsl!("fit.wgsl"));
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("fit image to surface"),
            layout: None,
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("pixel"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("processed image"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(source),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&sampler),
                },
            ],
        });
        Self { pipeline, group }
    }

    fn blit(
        &self,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        area: Viewport,
        overlay: impl FnOnce(&mut RenderPass<'_>),
    ) {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("letterbox"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        self.draw(&mut pass, area);
        overlay(&mut pass);
    }

    pub(super) fn draw(&self, pass: &mut RenderPass<'_>, area: Viewport) {
        pass.set_viewport(
            area.x as f32,
            area.y as f32,
            area.width as f32,
            area.height as f32,
            0.,
            1.,
        );
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_avoids_crop_and_stretch() {
        let fit = |target, left| Viewport::fit([1024, 576], target, left).unwrap();
        assert_eq!(
            fit([2424, 1080], true),
            Viewport {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080
            }
        );
        assert_eq!(
            fit([2424, 1080], false),
            Viewport {
                x: 252,
                y: 0,
                width: 1920,
                height: 1080
            }
        );
        assert_eq!(
            fit([2880, 1920], false),
            Viewport {
                x: 0,
                y: 150,
                width: 2880,
                height: 1620
            }
        );
        assert_eq!(
            fit([576, 1024], true),
            Viewport {
                x: 0,
                y: 350,
                width: 576,
                height: 324
            }
        );
        assert_eq!(
            fit([1, 1], true),
            Viewport {
                x: 0,
                y: 0,
                width: 1,
                height: 1
            }
        );
        assert_eq!(
            fit([721, 1280], false),
            Viewport {
                x: 0,
                y: 437,
                width: 721,
                height: 406
            }
        );
    }
    #[test]
    fn no_frame_at_zero_size() {
        for size in [[0, 0], [0, 900], [1600, 0]] {
            assert!(Viewport::fit([6000, 4000], size, false).is_none());
            assert!(Viewport::fit(size, [1280, 720], true).is_none());
        }
    }
    #[test]
    fn fit_shader_is_valid() {
        let module = naga::front::wgsl::parse_str(include_str!("fit.wgsl")).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }
}
