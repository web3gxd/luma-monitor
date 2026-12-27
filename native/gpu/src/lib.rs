//! Image processing without a window or a JVM. A host may supply its own camera texture.
//! The monitor image is 1:1 with the source. Scaling to the screen happens after assists.
use reference::Settings;
use wgpu::{util::DeviceExt, *};

#[cfg(any(windows, target_os = "android"))]
pub mod live;
pub mod output;
pub mod reference;
pub mod scopes;

pub const COLOR: TextureFormat = TextureFormat::Rgba8Unorm;

// A view can be supplied by an existing GPU host. Integrated GPUs can also
// read one of two alternating, tightly packed RGBA8 decoder destinations.
enum Input<'a> {
    Texture(&'a TextureView),
    Mapped(&'a [Buffer; 2], u32, u32),
}

const PROGRAM: &str = concat!(
    include_str!("monitor.wgsl"),
    "\n",
    include_str!("scopes.wgsl")
);

fn shader_source(size: Option<(u32, u32)>) -> String {
    let source = if let Some((w, h)) = size {
        format!(
            "const SIZE = vec2u({w}u, {h}u);\n{}",
            include_str!("packed.wgsl")
        )
    } else {
        include_str!("texture.wgsl").to_owned()
    };
    source + "\n" + PROGRAM
}

impl Input<'_> {
    fn groups(&self, bind: impl Fn(BindingResource<'_>) -> BindGroup) -> [BindGroup; 2] {
        match self {
            Self::Texture(view) => {
                let one = bind(BindingResource::TextureView(view));
                [one.clone(), one]
            }
            Self::Mapped(slots, ..) => slots.each_ref().map(|b| bind(b.as_entire_binding())),
        }
    }
}

pub struct Monitor {
    pipeline: RenderPipeline,
    bindings: [BindGroup; 2],
    settings: Buffer,
    pub scopes: scopes::Scopes,
}

impl Monitor {
    /// All resources survive across frames. No queues, readbacks or per-frame allocation here.
    pub fn new(device: &Device, queue: &Queue, frame: &TextureView, rgb: &[u8]) -> Self {
        Self::build(device, queue, Input::Texture(frame), rgb)
    }

    /// The caller must unmap a slot before encoding commands which read it.
    /// No upload or intermediate camera texture is needed on this path.
    pub fn from_mapped(
        device: &Device,
        queue: &Queue,
        slots: &[Buffer; 2],
        width: u32,
        height: u32,
        rgb: &[u8],
    ) -> Result<Self, &'static str> {
        let pixels = width
            .checked_mul(height)
            .filter(|&n| n > 0)
            .ok_or("invalid camera size")?;
        let bytes = u64::from(pixels) * 4;
        if !device
            .features()
            .contains(Features::MAPPABLE_PRIMARY_BUFFERS)
            || bytes > device.limits().max_storage_buffer_binding_size
            || slots[0] == slots[1]
            || slots.iter().any(|b| {
                b.size() != bytes
                    || !b
                        .usage()
                        .contains(BufferUsages::STORAGE | BufferUsages::MAP_WRITE)
            })
        {
            return Err("unsupported or incorrectly sized RGBA8 camera buffers");
        }
        Ok(Self::build(
            device,
            queue,
            Input::Mapped(slots, width, height),
            rgb,
        ))
    }

    fn build(device: &Device, queue: &Queue, input: Input<'_>, rgb: &[u8]) -> Self {
        let table = reference::resolve_table(rgb);
        let lut = device
            .create_texture_with_data(
                queue,
                &TextureDescriptor {
                    label: Some("Resolve 33³"),
                    size: Extent3d {
                        width: 33,
                        height: 33,
                        depth_or_array_layers: 33,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D3,
                    format: TextureFormat::Rgba16Float,
                    usage: TextureUsages::TEXTURE_BINDING,
                    texture_binding_view_dimension: None,
                    view_formats: &[],
                },
                util::TextureDataOrder::LayerMajor,
                &table,
            )
            .create_view(&Default::default());
        let sampler = device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let settings = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("monitor options"),
            contents: bytemuck::bytes_of(&Settings::default()),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        let size = match input {
            Input::Texture(_) => None,
            Input::Mapped(_, w, h) => Some((w, h)),
        };
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("monitor and scopes"),
            source: ShaderSource::Wgsl(shader_source(size).into()),
        });
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("monitor"),
            layout: None,
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(COLOR.into())],
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let bindings = input.groups(|resource| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("camera and LUT"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource,
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(&lut),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(&sampler),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: settings.as_entire_binding(),
                    },
                ],
            })
        });
        let scopes = scopes::Scopes::new(device, &shader, &input, &lut, &sampler, &settings);
        Self {
            pipeline,
            bindings,
            settings,
            scopes,
        }
    }

    pub fn configure(&self, queue: &Queue, settings: &Settings) {
        queue.write_buffer(&self.settings, 0, bytemuck::bytes_of(settings));
    }

    pub fn draw(
        &self,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        timestamp_writes: Option<RenderPassTimestampWrites<'_>>,
    ) {
        self.draw_slot(encoder, target, 0, timestamp_writes);
    }

    pub fn draw_slot(
        &self,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        slot: usize,
        timestamp_writes: Option<RenderPassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("viewfinder"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
            })],
            timestamp_writes,
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bindings[slot], &[]);
        pass.draw(0..3, 0..1);
    }
}
