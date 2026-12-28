//! CPU reference for the 1:1 viewfinder. RGB code values are display-referred.
use half::f16;

/// Uniform layout must match monitor.wgsl. The display rate is independent of the look.
#[derive(bytemuck::Pod, bytemuck::Zeroable, Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct Settings {
    /// 0 = source / still photo, 1 = soft, 2 = linear, 3 = calibrated Resolve.
    pub profile: u32,
    /// 0 disables peaking. Active range 1..=100.
    pub sensitivity: u32,
    /// 0 = red, 1 = green, 2 = cyan.
    pub peak_color: u32,
    pub false_color: u32,
    /// Thresholds in percent. 101 disables each assist independently.
    pub zebra: u32,
    pub white: u32,
    pub black: u32,
    pub flip: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            profile: 0,
            sensitivity: 0,
            peak_color: 1,
            false_color: 0,
            zebra: 101,
            white: 101,
            black: 101,
            flip: 0,
        }
    }
}

const N: usize = 33;

fn extension(rgb: &[u8], i: usize, stride: usize, pos: usize) -> f32 {
    let black = rgb[i] == 0;
    let span = if black { N - 1 - pos } else { pos };
    if span < 2 {
        return 0.0;
    }
    let distance = |n: usize| {
        let next = if black {
            i + n * stride
        } else {
            i - n * stride
        };
        f32::from(rgb[next].abs_diff(rgb[i]))
    };
    let (a, b) = (distance(1), distance(2));
    if a == 0.0 || b <= a || b == 255.0 {
        return 0.0;
    }
    let mut edge = 2.0 * a - b;
    if span >= 3 {
        let d = distance(3);
        if d > b && d < 255.0 {
            edge += a - 2.0 * b + d;
        }
    }
    let extra = (-edge).clamp(0.0, (b - a) * 0.5);
    if black { -extra } else { extra }
}

/// Expand the 33³ RGB8 calibration to filterable RGBA16F once. Red varies fastest.
/// The first saturated sample may exceed the display range so interpolation clips
/// inside its cell, as in web/image.js. Leave the neutral ramp untouched.
pub fn resolve_table(rgb: &[u8]) -> Vec<u8> {
    assert_eq!(rgb.len(), N * N * N * 3);
    let mut out = Vec::with_capacity(N * N * N * 8);
    for (node, color) in rgb.as_chunks::<3>().0.iter().enumerate() {
        let [r, g, b] = [node % N, node / N % N, node / (N * N)];
        let neutral = r.max(g).max(b) - r.min(g).min(b) <= 1;
        for (c, &value) in color.iter().enumerate() {
            let mut code = f32::from(value);
            if !neutral && (value == 0 || value == 255) {
                code += extension(rgb, node * 3 + c, [3, 3 * N, 3 * N * N][c], [r, g, b][c]);
            }
            out.extend_from_slice(&f16::from_f32(code / 255.0).to_le_bytes());
        }
        out.extend_from_slice(&f16::ONE.to_le_bytes());
    }
    out
}

pub(super) fn sample(rgb: [f32; 3], lut: &[u8], n: usize) -> [f32; 3] {
    let coords = rgb.map(|c| c * (n - 1) as f32);
    let [x, y, z] = coords.map(|c| (c as usize).min(n - 2));
    let [dx, dy, dz] = [
        coords[0] - x as f32,
        coords[1] - y as f32,
        coords[2] - z as f32,
    ];
    let base = (x + n * (y + n * z)) * 8;
    let mut out = [0.0; 3];
    for (ox, wx) in [(0, 1.0 - dx), (8, dx)] {
        for (oy, wy) in [(0, 1.0 - dy), (8 * n, dy)] {
            for (oz, wz) in [(0, 1.0 - dz), (8 * n * n, dz)] {
                let offset = base + ox + oy + oz;
                for (i, c) in out.iter_mut().enumerate() {
                    let j = offset + 2 * i;
                    *c += f16::from_le_bytes([lut[j], lut[j + 1]]).to_f32() * wx * wy * wz;
                }
            }
        }
    }
    out
}

/// Primary grade before any user-selected cube or RGBA8 quantization.
pub fn primary(src: &[u8], lut: &[u8], profile: u32) -> [f32; 3] {
    let input = [src[0], src[1], src[2]].map(|c| f32::from(c) / 255.0);
    let color = if profile == 0 {
        input
    } else if profile == 3 {
        sample(input, lut, N)
    } else {
        const P: f32 = 0.335;
        let contrast = input.map(|v| {
            if profile != 1 {
                (v - P) * 1.3 + P
            } else if v <= P {
                P * (v / P).powf(1.3)
            } else {
                1.0 - (1.0 - P) * ((1.0 - v) / (1.0 - P)).powf(1.3)
            }
        });
        let [r, g, b] = contrast;
        let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        contrast.map(|v| y + 1.22 * (v - y))
    };
    color.map(|v| v.clamp(0., 1.))
}
fn grade(src: &[u8], lut: &[u8], profile: u32) -> [u8; 3] {
    primary(src, lut, profile).map(|v| (v * 255.0).round_ties_even() as u8)
}

fn luma([r, g, b]: [u8; 3]) -> i32 {
    13933 * i32::from(r) + 46871 * i32::from(g) + 4732 * i32::from(b)
}

/// Sample the source or a calibrated frame and its assists. Origin is top left.
/// The LUT is the byte slice returned by resolve_table, unused outside profile 3.
pub fn pixel(
    src: &[u8],
    width: u32,
    height: u32,
    lut: &[u8],
    s: &Settings,
    x: u32,
    y: u32,
) -> [u8; 4] {
    let at = |i, j| {
        let offset = (j as usize * width as usize + i as usize) * 4;
        grade(&src[offset..], lut, s.profile)
    };
    let u = if s.flip != 0 { width - 1 - x } else { x };
    let rgb = at(u, y);
    let light = luma(rgb);
    let code = ((light + 32768) >> 16) as u32;
    let [r, g, b] = if s.black <= 100 && code * 100 <= s.black * 255 {
        [20, 79, 255]
    } else if s.white <= 100 && code * 100 >= s.white * 255 {
        [255, 18, 26]
    } else if s.sensitivity != 0 && {
        let dx = (light - luma(at((u + 1).min(width - 1), y))).abs();
        let dy = (light - luma(at(u, (y + 1).min(height - 1)))).abs();
        dx + dy > (105 - s.sensitivity.min(100) as i32) * 65536
    } {
        match s.peak_color {
            0 => [255, 45, 46],
            2 => [23, 216, 255],
            _ => [86, 255, 86],
        }
    } else if s.zebra <= 100 && code * 100 >= s.zebra * 255 && (x + height - y) % 16 < 7 {
        [15; 3]
    } else if s.false_color != 0 {
        match code {
            0..=7 => [124, 40, 175],
            8..=25 => [36, 94, 226],
            102..=118 => [49, 155, 101],
            145..=164 => [210, 133, 146],
            230..=248 => [213, 196, 52],
            249..=255 => [220, 37, 52],
            _ => [code as u8; 3],
        }
    } else {
        rgb
    };
    [r, g, b, 255]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gray(v: u8) -> [u8; 4] {
        [v, v, v, 255]
    }

    #[test]
    fn wgsl_validates_and_uses_the_host_uniform_layout() {
        use wgpu::naga::{
            self,
            valid::{Capabilities, ValidationFlags, Validator},
        };
        let shader = &crate::shader_source(None, false);
        let module = naga::front::wgsl::parse_str(shader).unwrap_or_else(|e| {
            panic!("{}", e.emit_to_string(shader));
        });
        Validator::new(ValidationFlags::all(), Capabilities::empty())
            .validate(&module)
            .unwrap();
        let uniform = module
            .global_variables
            .iter()
            .map(|(_, v)| v)
            .find(|v| v.space == naga::AddressSpace::Uniform)
            .unwrap();
        let naga::TypeInner::Struct { members, span } = &module.types[uniform.ty].inner else {
            panic!("Expected a Settings uniform");
        };
        assert_eq!(*span as usize, size_of::<crate::Uniforms>());
        let (composite, members) = members.split_last().unwrap();
        assert_eq!(composite.name.as_deref(), Some("composite"));
        assert_eq!(composite.offset as usize,std::mem::offset_of!(crate::Uniforms,composite));
        let (crop, members) = members.split_last().unwrap();
        assert_eq!(crop.name.as_deref(), Some("crop"));
        assert_eq!(
            crop.offset as usize,
            std::mem::offset_of!(crate::Uniforms, crop)
        );
        macro_rules! check_fields {
            ($($name:ident),+) => {
                let expected = [$( (stringify!($name), std::mem::offset_of!(Settings, $name)) ),+];
                for (member, (name, offset)) in members.iter().zip(expected) {
                    assert_eq!(member.name.as_deref(), Some(name));
                    assert_eq!(member.offset as usize, offset);
                }
                assert_eq!(members.len(), expected.len());
            }
        }
        check_fields!(
            profile,
            sensitivity,
            peak_color,
            false_color,
            zebra,
            white,
            black,
            flip
        );
    }

    #[test]
    fn source_preserves_codes_and_respects_mirror() {
        let frame = [7, 24, 55, 255, 160, 50, 203, 255];
        let mut s = Settings::default();
        let left = |s: &Settings| pixel(&frame, 2, 1, &[], s, 0, 0);
        assert_eq!(left(&s), [7, 24, 55, 255]);
        s.flip = 1;
        assert_eq!(left(&s), [160, 50, 203, 255]);
        // web/image.js applyLook() for this RGB sample.
        s.profile = 1;
        assert_eq!(left(&s), [195, 34, 248, 255]);
        s.profile = 2;
        assert_eq!(left(&s), [204, 30, 255, 255]);
    }

    #[test]
    fn resolve_samples_every_axis_and_clamps_the_last_cell() {
        let mut grid = Vec::new();
        for b in 0..=32 {
            for g in 0..=32 {
                for r in 0..=32 {
                    grid.extend([7 * r, 5 * g + 10, 3 * b + 80]);
                }
            }
        }
        let lut = resolve_table(&grid);
        assert_eq!(lut.len(), 33 * 33 * 33 * 8);
        assert_eq!(grade(&[255, 0, 255], &lut, 3), [224, 10, 176]);
        assert_eq!(grade(&[160, 96, 32], &lut, 3), [141, 70, 92]);
        let mut s = Settings {
            profile: 3,
            sensitivity: 61,
            ..Settings::default()
        };
        // The 70-code green edge falls below the peaking threshold after grading.
        let src = [0, 0, 0, 255, 0, 70, 0, 255];
        assert_eq!(pixel(&src, 2, 1, &lut, &s, 0, 0), [0, 10, 80, 255]);
        s.profile = 0;
        assert_eq!(pixel(&src, 2, 1, &[], &s, 0, 0), [86, 255, 86, 255]);
    }

    #[test]
    fn overshoot_outside_neutrals_is_kept_until_after_interpolation() {
        for (c, stride) in [1, N, N * N].into_iter().enumerate() {
            for sign in [-1isize, 1] {
                let mut grid = vec![127; N * N * N * 3];
                let neutral = 10 * (1 + N + N * N);
                let saturated = 3 + N * (20 + N * 16);
                for base in [neutral, saturated] {
                    for (step, v) in [0, 2, 10, 20].into_iter().enumerate() {
                        let node = base
                            .checked_add_signed(sign * (step * stride) as isize)
                            .unwrap();
                        grid[3 * node + c] = if sign < 0 { 255 - v } else { v };
                    }
                }
                let lut = resolve_table(&grid);
                let code = |node| {
                    let i = node * 8 + c * 2;
                    f16::from_le_bytes([lut[i], lut[i + 1]]).to_f32() * 255.0
                };
                assert_eq!(code(neutral), if sign < 0 { 255.0 } else { 0.0 });
                assert!((code(saturated) - if sign < 0 { 259.0 } else { -4.0 }).abs() < 0.13);
            }
        }
    }

    #[test]
    fn false_color_bands_and_neutral_gaps() {
        let s = Settings {
            false_color: 1,
            ..Settings::default()
        };
        for (start, end, color) in [
            (0, 7, [124, 40, 175]),
            (8, 25, [36, 94, 226]),
            (102, 118, [49, 155, 101]),
            (145, 164, [210, 133, 146]),
            (230, 248, [213, 196, 52]),
            (249, 255, [220, 37, 52]),
        ] {
            for v in start..=end {
                assert_eq!(pixel(&gray(v), 1, 1, &[], &s, 0, 0)[..3], color);
            }
        }
        for v in [26, 101, 119, 144, 165, 229] {
            assert_eq!(pixel(&gray(v), 1, 1, &[], &s, 0, 0), gray(v));
        }
    }

    #[test]
    fn clipping_overrides_peaking_then_zebra_then_false_color() {
        let mut s = Settings {
            white: 98,
            black: 2,
            sensitivity: 61,
            zebra: 95,
            false_color: 1,
            ..Settings::default()
        };
        let first = |a, b, s: &Settings| pixel(&[gray(a), gray(b)].concat(), 2, 1, &[], s, 0, 0);
        assert_eq!(first(5, 255, &s), [20, 79, 255, 255]);
        assert_eq!(first(250, 0, &s), [255, 18, 26, 255]);
        assert_eq!(first(6, 51, &s), [86, 255, 86, 255]);
        assert_eq!(first(249, 204, &s), [86, 255, 86, 255]);
        assert_eq!(first(249, 205, &s), gray(15));
        assert_eq!(first(242, 242, &s), [213, 196, 52, 255]);
        assert_eq!(first(243, 243, &s), gray(15));
        let line = gray(243).repeat(8);
        assert_eq!(pixel(&line, 8, 1, &[], &s, 6, 0), [213, 196, 52, 255]);
        s.peak_color = 0;
        assert_eq!(first(65, 110, &s), [255, 45, 46, 255]);
        s.peak_color = 2;
        assert_eq!(first(65, 110, &s), [23, 216, 255, 255]);
    }
}
