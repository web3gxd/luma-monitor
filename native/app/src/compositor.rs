//! Native geometry compositor, using the same queue and render pass as the
//! viewfinder. Camera frames and charts are GPU textures, never UI bitmaps.
use crate::{
    config::{CLIP, Key, Preferences},
    paint::{Scene, THUMB, VIDEO},
    render::{texture, write},
};
use epaint::{ImageData, Primitive, TextureId, Vertex};
use std::collections::BTreeMap;
use wgpu::*;

struct Batch {
    clip: [u32; 4],
    id: u64,
    indices: std::ops::Range<u32>,
    offset: i32,
}
struct Geometry<T> {
    staging: Vec<T>,
    gpu: Buffer,
}
impl<T: bytemuck::Pod> Geometry<T> {
    fn new(device: &Device, usage: BufferUsages) -> Self {
        Self {
            staging: vec![],
            gpu: device.create_buffer(&BufferDescriptor {
                label: Some("interface geometry"),
                size: 4096,
                usage: usage | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
        }
    }
    fn upload(&mut self, device: &Device, queue: &Queue) {
        let data = bytemuck::cast_slice(&self.staging);
        if data.is_empty() {
            return;
        }
        if data.len() as u64 > self.gpu.size() {
            self.gpu = device.create_buffer(&BufferDescriptor {
                label: Some("interface geometry"),
                size: data.len().next_power_of_two() as u64,
                usage: self.gpu.usage(),
                mapped_at_creation: false,
            });
        }
        queue.write_buffer(&self.gpu, 0, data);
        self.staging.clear();
    }
}

pub struct Compositor {
    pipeline: RenderPipeline,
    solid: RenderPipeline,
    tiles: BTreeMap<u64, (Texture, BindGroup)>,
    fixed: BindGroup,
    sampler: Sampler,
    uniforms: Buffer,
    values: [f32; 8],
    vertices: Geometry<Vertex>,
    indices: Geometry<u32>,
    batches: Vec<Batch>,
}
impl Compositor {
    pub fn new(device: &Device, format: TextureFormat) -> Self {
        let shader = device.create_shader_module(include_wgsl!("interface.wgsl"));
        let attr = |format, offset, shader_location| VertexAttribute {
            format,
            offset: offset as u64,
            shader_location,
        };
        let group = |entries: &[BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: None,
                entries,
            })
        };
        let entry = |binding, visibility, ty| BindGroupLayoutEntry {
            binding,
            visibility,
            ty,
            count: None,
        };
        let image = |binding| {
            entry(
                binding,
                ShaderStages::FRAGMENT,
                BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
            )
        };
        let global = group(&[
            entry(
                0,
                ShaderStages::VERTEX_FRAGMENT,
                BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: BufferSize::new(32),
                },
            ),
            entry(
                1,
                ShaderStages::FRAGMENT,
                BindingType::Sampler(SamplerBindingType::Filtering),
            ),
            image(2),
        ]);
        let tile = group(&[image(0)]);
        let layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("monitor and interface"),
            bind_group_layouts: &[Some(&global), Some(&tile)],
            immediate_size: 0,
        });
        let create = |name, blend| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(name),
                layout: Some(&layout),
                vertex: VertexState {
                    module: &shader,
                    entry_point: Some("vertex"),
                    compilation_options: Default::default(),
                    buffers: &[Some(VertexBufferLayout {
                        array_stride: std::mem::size_of::<Vertex>() as u64,
                        step_mode: VertexStepMode::Vertex,
                        attributes: &[
                            attr(
                                VertexFormat::Float32x2,
                                std::mem::offset_of!(Vertex, pos),
                                0,
                            ),
                            attr(VertexFormat::Float32x2, std::mem::offset_of!(Vertex, uv), 1),
                            attr(
                                VertexFormat::Unorm8x4,
                                std::mem::offset_of!(Vertex, color),
                                2,
                            ),
                        ],
                    })],
                },
                fragment: Some(FragmentState {
                    module: &shader,
                    entry_point: Some(name),
                    compilation_options: Default::default(),
                    targets: &[Some(ColorTargetState {
                        format,
                        blend,
                        write_mask: ColorWrites::ALL,
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipeline = create("pixel", Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING));
        let solid = create("solid", None);
        let sampler = device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let uniforms = device.create_buffer(&BufferDescriptor {
            label: Some("display"),
            size: 32,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let fixed = Self::globals(device, &pipeline, &uniforms, &sampler, None);
        Self {
            pipeline,
            solid,
            tiles: BTreeMap::new(),
            fixed,
            sampler,
            uniforms,
            values: [0.; 8],
            vertices: Geometry::new(device, BufferUsages::VERTEX),
            indices: Geometry::new(device, BufferUsages::INDEX),
            batches: vec![],
        }
    }
    fn globals(
        device: &Device,
        pipeline: &RenderPipeline,
        uniforms: &Buffer,
        sampler: &Sampler,
        reference: Option<&Texture>,
    ) -> BindGroup {
        let fallback;
        let reference = match reference {
            Some(tex) => tex,
            None => {
                fallback = texture(device, [1, 1], TextureUsages::empty());
                &fallback
            }
        };
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("screen"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: uniforms.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(sampler),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(
                        &reference.create_view(&Default::default()),
                    ),
                },
            ],
        })
    }
    pub fn reference(&mut self, device: &Device, texture: Option<&Texture>) {
        self.fixed = Self::globals(
            device,
            &self.pipeline,
            &self.uniforms,
            &self.sampler,
            texture,
        );
        self.values[5] = u32::from(texture.is_some()) as f32;
        self.values[0] = 0.; // invalidate block
    }
    pub fn options(
        &mut self,
        queue: &Queue,
        extent: [f32; 2],
        p: &Preferences,
        photo: bool,
        clean: bool,
        blink: bool,
    ) {
        let key = !clean && !photo && p.on(Key::Chroma);
        let overlay = !clean && !photo && p.on(Key::Overlay) && self.values[5] > 0.;
        let clip = photo && !clean && blink && p.on(Key::PhotoClip);
        let values = [
            extent[0],
            extent[1],
            if clip {
                CLIP[p.index(Key::Limits)] as f32
            } else {
                -1.
            },
            if key {
                p.get(Key::KeyLevel) as f32 / 100.
            } else {
                -1.
            },
            if overlay {
                p.get(Key::Opacity) as f32 / 100.
            } else {
                0.
            },
            self.values[5],
            0.,
            0.,
        ];
        if values != self.values {
            queue.write_buffer(&self.uniforms, 0, bytemuck::cast_slice(&values));
            self.values = values;
        }
    }
    pub fn bind(&mut self, device: &Device, id: u64, tex: &Texture) {
        if self.tiles.get(&id).is_some_and(|(t, _)| t == tex) {
            return;
        }
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("UI texture"),
            layout: &self.pipeline.get_bind_group_layout(1),
            entries: &[BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(&tex.create_view(&Default::default())),
            }],
        });
        self.tiles.insert(id, (tex.clone(), group));
    }
    pub fn remove(&mut self, id: u64) {
        self.tiles.remove(&id);
    }
    pub fn retain_thumbs(&mut self, ids: &[u64]) {
        self.tiles.retain(|id, _| *id < THUMB || ids.contains(id));
    }
    pub fn scene(&mut self, device: &Device, queue: &Queue, px: [u32; 2], scene: Scene) {
        if let Some(delta) = scene.atlas {
            let ImageData::Color(img) = delta.image;
            let size = img.resolution().map(|d| d as u32);
            if delta.pos.is_none() {
                let t = texture(device, size, TextureUsages::COPY_DST);
                self.bind(device, 0, &t);
            }
            if let Some((atlas, _)) = self.tiles.get(&0) {
                write(
                    queue,
                    atlas,
                    delta.pos.unwrap_or([0, 0]).map(|d| d as u32),
                    size,
                    img.as_raw(),
                );
            }
        }
        self.batches.clear();
        let scale = scene.scale;
        for draw in scene.meshes {
            let Primitive::Mesh(mesh) = draw.primitive else {
                continue;
            };
            let r = draw.clip_rect;
            let x = (r.left() * scale).round().max(0.) as u32;
            let y = (r.top() * scale).round().max(0.) as u32;
            let w = ((r.right() * scale).round() as u32)
                .min(px[0])
                .saturating_sub(x);
            let h = ((r.bottom() * scale).round() as u32)
                .min(px[1])
                .saturating_sub(y);
            if w == 0 || h == 0 || mesh.indices.is_empty() {
                continue;
            }
            let offset = self.vertices.staging.len() as i32;
            let start = self.indices.staging.len() as u32;
            self.vertices.staging.extend_from_slice(&mesh.vertices);
            self.indices.staging.extend_from_slice(&mesh.indices);
            self.batches.push(Batch {
                clip: [x, y, w, h],
                id: match mesh.texture_id {
                    TextureId::User(id) => id,
                    _ => 0,
                },
                indices: start..self.indices.staging.len() as u32,
                offset,
            });
        }
        self.vertices.upload(device, queue);
        self.indices.upload(device, queue);
    }
    pub fn draw(&self, encoder: &mut CommandEncoder, screen: &TextureView) {
        let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("frame, graphs and controls"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: screen,
                resolve_target: None,
                depth_slice: None,
                ops: Operations {
                    load: LoadOp::Clear(Color {
                        r: 0.027,
                        g: 0.031,
                        b: 0.035,
                        a: 1.,
                    }),
                    store: StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        let plain = self.values[2] < 0. && self.values[3] < 0. && self.values[4] == 0.;
        let mut current = None;
        pass.set_bind_group(0, &self.fixed, &[]);
        pass.set_vertex_buffer(0, self.vertices.gpu.slice(..));
        pass.set_index_buffer(self.indices.gpu.slice(..), IndexFormat::Uint32);
        for b in &self.batches {
            let Some((_, tile)) = self.tiles.get(&b.id) else {
                continue;
            };
            let solid = plain && b.id == VIDEO;
            if current != Some(solid) {
                pass.set_pipeline(if solid { &self.solid } else { &self.pipeline });
                current = Some(solid);
            }
            let [x, y, w, h] = b.clip;
            pass.set_scissor_rect(x, y, w, h);
            pass.set_bind_group(1, tile, &[]);
            let feed = u32::from(b.id == VIDEO);
            pass.draw_indexed(b.indices.clone(), b.offset, feed..feed + 1);
        }
    }
}
