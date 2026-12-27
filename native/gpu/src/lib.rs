//! Image processing without a window or a JVM. A host may supply its own camera texture.
//! The monitor image is 1:1 with the source. Scaling to the screen happens after assists.
use reference::Settings;
use wgpu::{util::DeviceExt, *};

pub mod reference;
pub mod scopes;

pub const COLOR: TextureFormat = TextureFormat::Rgba8Unorm;

pub struct Monitor {
    pipeline: RenderPipeline,
    bindings: BindGroup,
    settings: Buffer,
    pub scopes: scopes::Scopes,
}

impl Monitor {
    /// All resources survive across frames. No queues, readbacks or per-frame allocation here.
    pub fn new(device: &Device, queue: &Queue, frame: &TextureView, rgb: &[u8]) -> Self {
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
        let shader = device.create_shader_module(include_wgsl!("monitor.wgsl"));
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
        let bindings = device.create_bind_group(&BindGroupDescriptor {
            label: Some("camera and LUT"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(frame),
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
        });
        let scopes = scopes::Scopes::new(device, frame, &lut, &sampler, &settings);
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
        pass.set_bind_group(0, &self.bindings, &[]);
        pass.draw(0..3, 0..1);
    }
}
