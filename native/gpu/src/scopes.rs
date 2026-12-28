//! Meter the full graded source without copying the frame back to the CPU.
use crate::reference::{Settings, pixel};
use wgpu::{BindGroupEntry, BindingResource, BufferUsages};

pub const HIST_BINS: usize = 4 * 256;
pub const WIDTH: usize = 520;
pub const HEIGHT: usize = 210;
pub const WORDS: usize = HIST_BINS + WIDTH * HEIGHT;

pub struct Scopes {
    pipeline: wgpu::ComputePipeline,
    pixels: [wgpu::BindGroup; 2],
    sampled: [wgpu::BindGroup; 2],
    histogram: [wgpu::BindGroup; 2],
    waveform: [wgpu::BindGroup; 2],
    bins: wgpu::Buffer,
    custom: Option<wgpu::BindGroup>,
}

impl Scopes {
    pub(super) fn new(
        device: &wgpu::Device,
        shader: &wgpu::ShaderModule,
        input: &crate::Input<'_>,
        lut: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
        settings: &wgpu::Buffer,
        imported: Option<&crate::cube::Resources>,
    ) -> Self {
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Graded scopes"),
            layout: None,
            module: shader,
            entry_point: Some("cs_main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let bins = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("RGBY bins and waveform density"),
            size: (WORDS * 4) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let [pixels,sampled,histogram,waveform]=Self::bindings(device,&pipeline,&bins,input,lut,sampler,settings);
        let custom = imported.map(|r| r.bind(device, &pipeline.get_bind_group_layout(1)));
        Self {
            pipeline,
            custom,
            pixels,sampled,histogram,waveform,bins,
        }
    }

    fn bindings(device:&wgpu::Device,pipeline:&wgpu::ComputePipeline,bins:&wgpu::Buffer,input:&crate::Input<'_>,lut:&wgpu::TextureView,sampler:&wgpu::Sampler,settings:&wgpu::Buffer)->[[wgpu::BindGroup;2];4]{
        let layout = pipeline.get_bind_group_layout(0);
        let bind = |words| {
            input.groups(|resource| {
                let range = wgpu::BufferBinding {
                    buffer: bins,
                    offset: 0,
                    size: wgpu::BufferSize::new((words * 4) as u64),
                };
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Graded scopes"),
                    layout: &layout,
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
                        BindGroupEntry {
                            binding: 4,
                            resource: BindingResource::Buffer(range),
                        },
                    ],
                })
            })
        };
        [bind(256*144),bind(256*144+1),bind(HIST_BINS),bind(WORDS)]
    }

    pub(super) fn rebind(&mut self,device:&wgpu::Device,input:&crate::Input<'_>,lut:&wgpu::TextureView,sampler:&wgpu::Sampler,settings:&wgpu::Buffer){
        [self.pixels,self.sampled,self.histogram,self.waveform]=Self::bindings(device,&self.pipeline,&self.bins,input,lut,sampler,settings);
    }

    /// Call only when scopes are due. No submission, mapping or waiting here.
    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder, waveform: bool) {
        self.encode_timed(encoder, waveform, None);
    }

    pub fn encode_timed(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        waveform: bool,
        timestamp_writes: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        self.encode_slot(encoder, waveform, 0, timestamp_writes);
    }

    pub fn encode_slot(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        waveform: bool,
        slot: usize,
        timestamp_writes: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let (binding, words) = if waveform {
            (&self.waveform[slot], WORDS)
        } else {
            (&self.histogram[slot], HIST_BINS)
        };
        encoder.clear_buffer(&self.bins, 0, Some((words * 4) as u64));
        self.dispatch(encoder, binding, false, timestamp_writes);
    }

    pub(crate) fn sample(&self, encoder: &mut wgpu::CommandEncoder, dest: &wgpu::Buffer) {
        self.dispatch(encoder, &self.pixels[0], false, None);
        encoder.copy_buffer_to_buffer(&self.bins, 0, dest, 0, 256 * 144 * 4);
    }

    /// GPU-only 256 by 144 graded RGBA8 survey plus the exact spot-meter pixel.
    /// The caller can bind buffer() as read-only storage in the next pass.
    pub fn survey(&self, encoder: &mut wgpu::CommandEncoder) {
        self.dispatch(encoder, &self.sampled[0], false, None);
    }

    /// One graded pixel only. Use the same offset and binding as the full
    /// survey, so moving the inspector needs no additional pipeline or LUT.
    pub fn spot(&self, encoder: &mut wgpu::CommandEncoder) {
        self.dispatch(encoder, &self.sampled[0], true, None);
    }

    fn dispatch(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        binding: &wgpu::BindGroup,
        spot: bool,
        timestamp_writes: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Graded scopes"),
            timestamp_writes,
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, binding, &[]);
        if let Some(group) = &self.custom {
            pass.set_bind_group(1, group, &[]);
        }
        if spot { pass.dispatch_workgroups(1,1,1); } else { pass.dispatch_workgroups(256 / 16, 144 / 8, 1); }
    }

    /// Four 256-bin u32 histograms (R,G,B,Y), then optional raw density.
    /// Only read density after encode(true). Clamp each row to 255 before
    /// adding the previous row when drawing the two-pixel vertical trace.
    pub fn buffer(&self) -> &wgpu::Buffer {
        &self.bins
    }
}

/// Independent CPU oracle using the original chart's floating point positions.
pub fn reference(src: &[u8], width: u32, height: u32, lut: &[u8], s: &Settings) -> Vec<u32> {
    let mut bins = vec![0; WORDS];
    let grade = Settings {
        profile: s.profile,
        ..Settings::default()
    };
    for j in 0..144 {
        let y = ((j as f64 + 0.5) * f64::from(height) / 144.0) as u32;
        for i in 0..256 {
            let x = ((i as f64 + 0.5) * f64::from(width) / 256.0) as u32;
            let [r, g, b, _] = pixel(src, width, height, lut, &grade, x, y).map(usize::from);
            let code = (13933 * r + 46871 * g + 4732 * b + 32768) >> 16;
            for bin in [r, 256 + g, 512 + b, 768 + code] {
                bins[bin] += 1;
            }
            let u = i as f64 * (WIDTH - 40) as f64 / 256.0;
            let f = (u.fract() * 32.0).round() as u32;
            let v = 7.0 + (1.0 - code as f64 / 255.0) * (HEIGHT - 14) as f64;
            let p = HIST_BINS + v.round() as usize * WIDTH + u as usize;
            bins[p] += 32 - f;
            bins[p + 1] += 32;
            bins[p + 2] += f;
        }
    }
    bins
}

#[cfg(test)]
mod tests {
    use super::*;
    const SAMPLES: u32 = 256 * 144;

    fn check_totals(bins: &[u32]) {
        assert_eq!(bins.len(), WORDS);
        for channel in bins[..HIST_BINS].as_chunks::<256>().0 {
            assert_eq!(channel.iter().sum::<u32>(), SAMPLES);
        }
        assert_eq!(bins[HIST_BINS..].iter().sum::<u32>(), 64 * SAMPLES);
    }

    #[test]
    fn validate_scopes_with_the_actual_grade_function() {
        use wgpu::naga::{
            self,
            valid::{Capabilities, ValidationFlags, Validator},
        };
        for size in [None, Some((1024, 576)), Some((1280, 720))] {
            for custom in [false, true] {
                let shader = crate::shader_source(size, custom);
                let module = naga::front::wgsl::parse_str(&shader)
                    .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&shader)));
                Validator::new(ValidationFlags::all(), Capabilities::empty())
                    .validate(&module)
                    .unwrap();
                let cs = module
                    .entry_points
                    .iter()
                    .find(|e| e.name == "cs_main")
                    .unwrap();
                assert_eq!(cs.workgroup_size, [16, 8, 1]);
            }
        }
    }

    #[test]
    fn gray_keeps_unsaturated_coverage_until_display() {
        let bins = reference(&[128, 128, 128, 255], 1, 1, &[], &Settings::default());
        check_totals(&bins);
        for c in 0..4 {
            assert_eq!(bins[c * 256 + 128], SAMPLES);
        }
        let p = HIST_BINS + 105 * WIDTH;
        // Column 1 covers both the centre of sample 0 and the edge of sample 1.
        assert_eq!(bins[p], 32 * 144);
        assert_eq!(bins[p + 1], 36 * 144);
        assert_eq!(bins[p + 480], 4 * 144);
    }

    #[test]
    fn bars_ignore_assists_and_mirroring() {
        let bars = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let s = Settings {
            flip: 1,
            zebra: 50,
            sensitivity: 100,
            false_color: 1,
            white: 95,
            black: 10,
            ..Settings::default()
        };
        let bins = reference(&bars, 4, 1, &[], &s);
        check_totals(&bins);
        assert_eq!(bins, reference(&bars, 4, 1, &[], &Settings::default()));
        for c in 0..3 {
            assert_eq!(bins[c * 256], SAMPLES / 2);
            assert_eq!(bins[c * 256 + 255], SAMPLES / 2);
        }
        for y in [54, 182, 18, 255] {
            assert_eq!(bins[768 + y], SAMPLES / 4);
        }
        assert_eq!(bins[HIST_BINS + 7 * WIDTH], 0);
        assert_eq!(bins[HIST_BINS + 7 * WIDTH + 480], 4 * 144);
    }

    #[test]
    fn ramp_uses_nearest_texel_centres_and_both_luma_extremes() {
        let mut frame = vec![0; 512 * 288 * 4];
        for y in 0..144 {
            for x in 0..256 {
                let i = ((2 * y + 1) * 512 + 2 * x + 1) * 4;
                frame[i..i + 3].fill(x as u8);
            }
        }
        let bins = reference(&frame, 512, 288, &[], &Settings::default());
        check_totals(&bins);
        assert!(bins[..HIST_BINS].iter().all(|n| *n == 144));
        assert_eq!(bins[HIST_BINS + 203 * WIDTH], 32 * 144);
        assert_eq!(bins[HIST_BINS + 7 * WIDTH + 480], 4 * 144);
    }

    #[test]
    fn resolve_uses_the_same_graded_pixels_as_the_viewfinder() {
        let lut = crate::reference::resolve_table(&[255, 0, 0].repeat(33usize.pow(3)));
        let s = Settings {
            profile: 3,
            ..Settings::default()
        };
        let bins = reference(&[127, 127, 127, 255], 1, 1, &lut, &s);
        assert_eq!(
            bins,
            reference(&[255, 0, 0, 255], 1, 1, &[], &Settings::default())
        );
        check_totals(&bins);
    }
}
