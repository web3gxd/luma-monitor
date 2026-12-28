//! Image processing without a window or a JVM. A host may supply its own camera texture.
//! The monitor image is 1:1 with the source. Scaling to the screen happens after assists.
use reference::Settings;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable, Default)]
struct Uniforms {
    settings: Settings,
    crop: [u32; 4],
    composite: [u32; 4],
}
use wgpu::{util::DeviceExt, *};

pub mod cube;
#[cfg(any(windows, target_os = "android"))]
pub mod live;
pub mod output;
#[cfg(any(windows, target_os = "android"))]
pub mod player;
pub mod reference;
pub mod scopes;
#[cfg(any(windows, target_os = "android"))]
mod waveform;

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

fn shader_source(size: Option<(u32, u32)>, imported: bool) -> String {
    let source = if let Some((w, h)) = size {
        format!(
            "const SIZE = vec2u({w}u, {h}u);\n{}",
            include_str!("packed.wgsl")
        )
    } else {
        include_str!("texture.wgsl").to_owned()
    };
    let grade = if imported {
        include_str!("cube.wgsl")
    } else {
        "fn grade(p: vec2u) -> vec3f { return primary(p); }"
    };
    source + "\n" + PROGRAM + "\n" + grade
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

struct TextureResources {
    lut:TextureView,
    sampler:Sampler,
}

pub struct Monitor {
    textures:Option<TextureResources>,
    pipeline: RenderPipeline,
    bindings: [BindGroup; 2],
    settings: Buffer,
    custom: Option<(Buffer, BindGroup)>,
    pub scopes: scopes::Scopes,
}

impl Monitor {
    /// All resources survive across frames. No queues, readbacks or per-frame allocation here.
    pub fn new(device: &Device, queue: &Queue, frame: &TextureView, rgb: &[u8]) -> Self {
        Self::build(device, queue, Input::Texture(frame), rgb, None)
    }

    /// Build the optional second grade only when a file is selected.
    pub fn with_cube(
        device: &Device,
        queue: &Queue,
        frame: &TextureView,
        rgb: &[u8],
        cube: &cube::Cube,
    ) -> Self {
        Self::build(device, queue, Input::Texture(frame), rgb, Some(cube))
    }

    /// Change strength without changing bindings, uploading a new LUT or
    /// compiling a new shader. Default at import is 100 percent.
    pub fn set_amount(&self, queue: &Queue, percent: u8) -> Result<(), &'static str> {
        let (params, _) = self.custom.as_ref().ok_or("no user cube loaded")?;
        let amount = f32::from(percent.min(100)) / 100.;
        queue.write_buffer(params, 12, &amount.to_le_bytes());
        Ok(())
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
            None,
        ))
    }

    fn build(
        device: &Device,
        queue: &Queue,
        input: Input<'_>,
        rgb: &[u8],
        imported: Option<&cube::Cube>,
    ) -> Self {
        let table = reference::resolve_table(rgb);
        let lut = cube::volume(device, queue, "Resolve 33³", 33, &table);
        let sampler = device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let settings = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("monitor options"),
            contents: bytemuck::bytes_of(&Uniforms::default()),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        let size = match input {
            Input::Texture(_) => None,
            Input::Mapped(_, w, h) => Some((w, h)),
        };
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("monitor and scopes"),
            source: ShaderSource::Wgsl(shader_source(size, imported.is_some()).into()),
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
        let bindings = Self::bind(device,&pipeline,&input,&lut,&sampler,&settings);
        let resources = imported.map(|cube| cube.upload(device, queue));
        let scopes = scopes::Scopes::new(
            device,
            &shader,
            &input,
            &lut,
            &sampler,
            &settings,
            resources.as_ref(),
        );
        let custom = resources.map(|r| {
            let group = r.bind(device, &pipeline.get_bind_group_layout(1));
            (r.params, group)
        });
        Self {
            textures: size.is_none().then_some(TextureResources{lut,sampler}),
            pipeline,
            custom,
            bindings,
            settings,
            scopes,
        }
    }

    fn bind(device:&Device,pipeline:&RenderPipeline,input:&Input<'_>,lut:&TextureView,sampler:&Sampler,settings:&Buffer)->[BindGroup;2]{
        input.groups(|resource| {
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
                        resource: BindingResource::TextureView(lut),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(sampler),
                    },
                    BindGroupEntry {
                        binding: 3,
                        resource: settings.as_entire_binding(),
                    },
                ],
            })
        })
    }

    /// Keep compiled pipelines, scope storage, calibration and custom LUTs
    /// alive when a camera resolution changes or a portrait replaces a landscape.
    pub fn rebind_texture(&mut self,device:&Device,frame:&TextureView)->Result<(),&'static str>{
        let r=self.textures.as_ref().ok_or("mapped input has fixed dimensions")?;
        let input=Input::Texture(frame);
        self.bindings=Self::bind(device,&self.pipeline,&input,&r.lut,&r.sampler,&self.settings);
        self.scopes.rebind(device,&input,&r.lut,&r.sampler,&self.settings);
        Ok(())
    }

    /// Output alpha is used as the graded chroma matte only in the native UI.
    pub fn chroma(&self,queue:&Queue,threshold:u8){
        let key=u32::from(threshold);
        queue.write_buffer(&self.settings,std::mem::offset_of!(Uniforms,composite) as u64,&key.to_le_bytes());
    }

    /// Coordinates in source pixels before the assist overlay.
    pub fn inspect_at(&self, queue: &Queue, x: u16, y: u16) {
        let packed = u32::from(x) | (u32::from(y) << 16);
        queue.write_buffer(&self.settings, std::mem::offset_of!(Uniforms, crop) as u64 + 12, &packed.to_le_bytes());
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
        self.draw_with(encoder, target, slot, timestamp_writes, |_| {});
    }

    fn draw_with(
        &self,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        slot: usize,
        timestamp_writes: Option<RenderPassTimestampWrites<'_>>,
        overlay: impl FnOnce(&mut RenderPass<'_>),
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
        if let Some((_, group)) = &self.custom {
            pass.set_bind_group(1, group, &[]);
        }
        pass.draw(0..3, 0..1);
        overlay(&mut pass);
    }
}
