//! Both charts consume the same graded 256x144 sample. The UI only needs
//! 12 bytes asynchronously: two clipping counts and one exact RGB reading.
use crate::config::{Key, Preferences};
use luma_render::Monitor;
use std::{
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};
use wgpu::*;
const PLANE: u64 = 520 * 210;
const HEADER: u64 = 1028;
pub const OFF: u32 = 5;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Request {
    pub modes: [u32; 2],
    pub low: u32,
    pub high: u32,
    pub point: Option<[u16; 2]>,
}
impl Request {
    pub fn from(
        p: &Preferences,
        mobile: bool,
        photo: bool,
        clean: bool,
        point: Option<[u16; 2]>,
    ) -> Self {
        use Key::*;
        let modes = if clean || !p.on(if photo { PhotoScopes } else { Scopes }) {
            [OFF; 2]
        } else if photo {
            [[0, 3], [0, OFF], [3, OFF]][p.index(Charts)]
        } else {
            [
                p.get(First) as u32,
                if mobile {
                    OFF
                } else {
                    [3, 4, 2][p.index(Second)]
                },
            ]
        };
        Self {
            modes,
            low: p.get(Lo) as u32,
            high: p.get(Hi) as u32,
            point: if clean || photo { None } else { point },
        }
    }
    pub fn active(self) -> bool {
        self.modes[0] != OFF || self.point.is_some()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Reading {
    pub low: u32,
    pub high: u32,
    pub pixel: [u8; 4],
}
impl Reading {
    pub fn luma(self) -> f32 {
        let [r, g, b, _] = self.pixel.map(u32::from);
        ((13933 * r + 46871 * g + 4732 * b + 32768) >> 16) as f32 / 2.55
    }
}
/// Scope cadence depends only on the power preset. Dragging the inspector
/// never forces a chart refresh, even on a paused or frozen frame.
pub struct Cadence {
    graph: Instant,
    point: Instant,
    location: Option<[u16; 2]>,
}
impl Cadence {
    pub fn new(now: Instant) -> Self {
        Self {
            graph: now,
            point: now,
            location: None,
        }
    }
    pub fn due(&self, mut req: Request, now: Instant, fresh: bool, force: bool) -> Request {
        if !force && (!fresh || now < self.graph) {
            req.modes = [OFF; 2];
            if req.point == self.location && (!fresh || now < self.point) {
                req.point = None;
            }
        }
        req
    }
    pub fn record(&mut self, req: Request, now: Instant, period: Duration) {
        let slop = Duration::from_millis(3);
        if req.modes[0] != OFF {
            self.graph = now + period.saturating_sub(slop);
        }
        if req.point.is_some() {
            self.point = now + Duration::from_millis(200) - slop;
            self.location = req.point;
        }
    }
    pub fn retry(&mut self) {
        self.location = None;
    }
}
pub struct Charts {
    pub(crate) bins: Buffer,
    options: Buffer,
    collect: ComputePipeline,
    graph: ComputePipeline,
    from: Option<(Buffer, BindGroup)>,
    to: BindGroup,
    readback: Buffer,
    pending: Option<(Receiver<bool>, Request)>,
    missed: [bool; 2],
    pub texture: Texture,
}
fn entry(binding: u32, resource: BindingResource<'_>) -> BindGroupEntry<'_> {
    BindGroupEntry { binding, resource }
}
impl Charts {
    pub fn new(device: &Device) -> Self {
        let shader = device.create_shader_module(include_wgsl!("charts.wgsl"));
        let pipeline = |name| {
            device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(name),
                layout: None,
                module: &shader,
                entry_point: Some(name),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let collect = pipeline("collect");
        let graph = pipeline("graph");
        let buffer = |label, size, usage| {
            device.create_buffer(&BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let bins = buffer(
            "scope densities",
            (HEADER + 2 * PLANE) * 4,
            BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
        );
        let options = buffer(
            "scope options",
            16,
            BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        );
        let readback = buffer("meter", 12, BufferUsages::MAP_READ | BufferUsages::COPY_DST);
        let texture = crate::render::texture(
            device,
            [520, 420],
            TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC,
        );
        let to = device.create_bind_group(&BindGroupDescriptor {
            label: Some("scope pixels"),
            layout: &graph.get_bind_group_layout(0),
            entries: &[
                entry(4, bins.as_entire_binding()),
                entry(2, options.as_entire_binding()),
                entry(
                    3,
                    BindingResource::TextureView(&texture.create_view(&Default::default())),
                ),
            ],
        });
        Self {
            bins,
            options,
            collect,
            graph,
            from: None,
            to,
            readback,
            pending: None,
            missed: [false; 2],
            texture,
        }
    }
    pub fn missed(&mut self) -> [bool; 2] {
        std::mem::take(&mut self.missed)
    }
    pub fn discard(&mut self) {
        if let Some((_, req)) = &mut self.pending {
            req.modes = [OFF; 2];
            req.point = None;
        }
        self.missed = [false; 2];
    }
    pub fn waiting(&self) -> bool {
        self.pending.is_some()
    }
    pub fn poll(&mut self, device: &Device) -> Option<(Reading, Request)> {
        let (rx, request) = self.pending.as_ref()?;
        let _ = device.poll(PollType::Poll);
        let ok = match rx.try_recv() {
            Ok(ok) => ok,
            Err(mpsc::TryRecvError::Disconnected) => false,
            Err(mpsc::TryRecvError::Empty) => return None,
        };
        let request = *request;
        self.pending = None;
        if !ok {
            return None;
        }
        let result = self
            .readback
            .get_mapped_range(..)
            .ok()
            .map(|bytes| Reading {
                low: u32::from_le_bytes(bytes[0..4].try_into().unwrap()),
                high: u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
                pixel: bytes[8..12].try_into().unwrap(),
            });
        self.readback.unmap();
        result.map(|r| (r, request))
    }
    pub fn encode(
        &mut self,
        device: &Device,
        queue: &Queue,
        encoder: &mut CommandEncoder,
        monitor: &Monitor,
        req: Request,
    ) {
        if !req.active() {
            return;
        }
        let source = monitor.scopes.buffer();
        if let Some([x, y]) = req.point {
            monitor.inspect_at(queue, x, y);
        }
        if req.modes[0] == OFF {
            if self.pending.is_some() {
                self.missed[1] = true;
                return;
            }
            monitor.scopes.spot(encoder);
        } else {
            monitor.scopes.survey(encoder);
            if self.from.as_ref().is_none_or(|(buf, _)| buf != source) {
                self.from = Some((
                    source.clone(),
                    device.create_bind_group(&BindGroupDescriptor {
                        label: Some("survey"),
                        layout: &self.collect.get_bind_group_layout(0),
                        entries: &[
                            entry(0, source.as_entire_binding()),
                            entry(1, self.bins.as_entire_binding()),
                            entry(2, self.options.as_entire_binding()),
                        ],
                    }),
                ));
            }
            let [a, b] = req.modes;
            queue.write_buffer(
                &self.options,
                0,
                bytemuck::cast_slice(&[a, b, req.low, req.high]),
            );
            let density = |m| matches!(m, 2..=4);
            let planes = if density(b) { 2 } else { u64::from(density(a)) };
            encoder.clear_buffer(&self.bins, 0, Some((HEADER + planes * PLANE) * 4));
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("RGBY and graphs"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.collect);
            pass.set_bind_group(0, &self.from.as_ref().unwrap().1, &[]);
            pass.dispatch_workgroups(16, 18, 1);
            pass.set_pipeline(&self.graph);
            pass.set_bind_group(0, &self.to, &[]);
            pass.dispatch_workgroups(33, 27, if b == OFF { 1 } else { 2 });
        }
        if self.pending.is_none() {
            if req.modes[0] != OFF {
                encoder.copy_buffer_to_buffer(&self.bins, 1026 * 4, &self.readback, 0, 8);
            }
            if req.point.is_some() {
                encoder.copy_buffer_to_buffer(source, 256 * 144 * 4, &self.readback, 8, 4);
            }
            let (tx, rx) = mpsc::channel();
            encoder.map_buffer_on_submit(&self.readback, MapMode::Read, .., move |r| {
                let _ = tx.send(r.is_ok());
            });
            self.pending = Some((rx, req));
        } else {
            self.missed[0] = true;
            self.missed[1] |= req.point.is_some();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dragging_and_grading_have_independent_budgets() {
        let now = Instant::now();
        let mut clock = Cadence::new(now);
        let mut req = Request {
            modes: [3, OFF],
            point: Some([10, 20]),
            low: 2,
            high: 98,
        };
        clock.record(req, now, Duration::from_secs(1));
        for i in 1..=99 {
            let frame = now + Duration::from_millis(i * 10);
            req.point = Some([10 + i as u16, 20]);
            let due = clock.due(req, frame, false, false);
            assert_eq!(due.modes, [OFF; 2]);
            assert_eq!(due.point, req.point);
            clock.record(due, frame, Duration::from_secs(1));
            assert!(!clock.due(req, frame, true, false).active());
        }
        let next = now + Duration::from_secs(1);
        assert_eq!(clock.due(req, next, true, false), req);
        clock.record(req, next, Duration::from_secs(1));
        let next = next + Duration::from_millis(200);
        assert_eq!(
            clock.due(req, next, true, false),
            Request {
                modes: [OFF; 2],
                ..req
            }
        );
        assert!(!clock.due(req, next, false, false).active());
        assert_eq!(clock.due(req, next, false, true), req);
        clock.retry();
        assert_eq!(clock.due(req, next, false, false).point, req.point);
    }
}
