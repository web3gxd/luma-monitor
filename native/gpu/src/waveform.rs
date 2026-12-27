//! Keep the chart on the GPU. Only the small cached texture is blended into
//! the final render pass between graph updates, with no CPU readback or timer.
use crate::{
    COLOR, Monitor,
    output::{Fit, Viewport},
    scopes::{HEIGHT, WIDTH},
};
use std::time::{Duration, Instant};
use wgpu::{util::DeviceExt, *};

pub(super) struct Waveform {
    pipeline: ComputePipeline,
    group: BindGroup,
    image: Fit,
    area: Viewport,
    format: TextureFormat,
    period: Duration,
    next: Option<Instant>,
    pub updates: u32,
}

fn due(next: &mut Option<Instant>, now: Instant, period: Duration) -> bool {
    let deadline = next.unwrap_or(now);
    if now < deadline {
        return false;
    }
    // Preserve cadence through ordinary jitter. Never catch up after a pause.
    let following = deadline + period;
    *next = Some(if following > now {
        following
    } else {
        now + period
    });
    true
}

impl Waveform {
    pub fn new(
        device: &Device,
        queue: &Queue,
        monitor: &Monitor,
        format: TextureFormat,
        area: Viewport,
        grid: &[u8],
        hz: u32,
    ) -> Result<Self, &'static str> {
        if grid.len() != WIDTH * HEIGHT * 4
            || area.width == 0
            || area.height == 0
            || !matches!(hz, 1 | 2 | 5)
        {
            return Err("invalid waveform grid, viewport or rate");
        }
        let desc = TextureDescriptor {
            label: Some("Waveform grid"),
            size: Extent3d {
                width: WIDTH as u32,
                height: HEIGHT as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: COLOR,
            usage: TextureUsages::TEXTURE_BINDING,
            texture_binding_view_dimension: None,
            view_formats: &[],
        };
        let base = device
            .create_texture_with_data(queue, &desc, util::TextureDataOrder::LayerMajor, grid)
            .create_view(&Default::default());
        let target = device
            .create_texture(&TextureDescriptor {
                label: Some("Cached waveform"),
                usage: desc.usage | TextureUsages::STORAGE_BINDING,
                ..desc
            })
            .create_view(&Default::default());
        let shader = device.create_shader_module(include_wgsl!("waveform.wgsl"));
        let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("Paint waveform at scope rate"),
            layout: None,
            module: &shader,
            entry_point: Some("paint"),
            compilation_options: Default::default(),
            cache: None,
        });
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("Waveform density, grid and output"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: monitor.scopes.buffer().as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&base),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&target),
                },
            ],
        });
        Ok(Self {
            pipeline,
            group,
            image: Fit::new(device, format, &target),
            area,
            format,
            period: Duration::from_millis(1000 / u64::from(hz)),
            next: None,
            updates: 0,
        })
    }

    pub fn invalidate(&mut self) {
        self.next = None;
    }

    pub fn fits(&self, frame: &Texture) -> bool {
        self.format == frame.format()
            && self
                .area
                .x
                .checked_add(self.area.width)
                .is_some_and(|x| x <= frame.width())
            && self
                .area
                .y
                .checked_add(self.area.height)
                .is_some_and(|y| y <= frame.height())
    }

    pub fn prepare(&mut self, encoder: &mut CommandEncoder, monitor: &Monitor) {
        if !due(&mut self.next, Instant::now(), self.period) {
            return;
        }
        monitor.scopes.encode(encoder, true);
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor::default());
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.group, &[]);
        pass.dispatch_workgroups((WIDTH as u32).div_ceil(8), (HEIGHT as u32).div_ceil(8), 1);
        self.updates = self.updates.saturating_add(1);
    }

    pub fn draw(&self, pass: &mut RenderPass<'_>) {
        self.image.draw(pass, self.area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refresh_on_live_input_without_accumulating_work_on_pause() {
        let start = Instant::now();
        for hz in [1, 2, 5] {
            let period = Duration::from_millis(1000 / hz);
            let mut next = None;
            let mut updates = 0;
            for i in 0..300 {
                let t = start + Duration::from_millis((i * 1000) / 30 + i % 3);
                updates += u64::from(due(&mut next, t, period));
            }
            assert_eq!(updates, 10 * hz);
            let after = start + Duration::from_secs(60);
            assert!(due(&mut next, after, period));
            assert!(!due(&mut next, after + Duration::from_millis(33), period));
        }
    }
}
