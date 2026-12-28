//! Android YUV_420_888 supports planar and interleaved chroma with independent
//! row pitches. The last row need not include the transport's trailing padding.
use crate::{Frame, Result};

pub(crate) struct Planes<'a> {
    pub width: u32,
    pub height: u32,
    pub y: &'a [u8],
    pub u: &'a [u8],
    pub v: &'a [u8],
    pub y_stride: usize,
    pub uv_stride: usize,
    pub uv_step: usize,
    pub rotation: i32,
    pub data_space: i32,
}

impl Planes<'_> {
    pub fn rgba(&self) -> Result<Frame> {
        self.convert(true)
    }

    fn convert(&self, _fast: bool) -> Result<Frame> {
        let (w, h) = (self.width as usize, self.height as usize);
        crate::frame_len(self.width, self.height)?;
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        if !(1..=2).contains(&self.uv_step)
            || !(w..=1_048_576).contains(&self.y_stride)
            || !((cw - 1) * self.uv_step + 1..=1_048_576).contains(&self.uv_stride)
            || self.y.len() < self.y_stride * (h - 1) + w
            || self.u.len().min(self.v.len())
                < self.uv_stride * (ch - 1) + (cw - 1) * self.uv_step + 1
        {
            return Err("Повреждены плоскости YUV".into());
        }
        let mut frame = if matches!(self.rotation, 90 | 270) {
            Frame::new(self.height, self.width)?
        } else {
            Frame::new(self.width, self.height)?
        };
        let bt709 = match (self.data_space >> 16) & 63 {
            1 => true,
            2..=5 => false,
            _ => w >= 1280 || h >= 720,
        };
        let full = ((self.data_space >> 27) & 7) == 1;
        let (black, gain, rv, gu, gv, bu) = match (bt709, full) {
            (true, false) => (16, 298, 459, 55, 136, 541),
            (false, false) => (16, 298, 409, 100, 208, 516),
            (true, true) => (0, 256, 403, 48, 120, 475),
            (false, true) => (0, 256, 359, 88, 183, 454),
        };
        let byte = |v: i32| (v >> 8).clamp(0, 255) as u8;
        for row in 0..h {
            let luma = &self.y[row * self.y_stride..][..w];
            let chroma = row / 2 * self.uv_stride;
            #[cfg(target_arch = "aarch64")]
            let first = if _fast && self.rotation == 0 {
                convert_neon(
                    luma,
                    &self.u[chroma..],
                    &self.v[chroma..],
                    self.uv_step,
                    [black, gain, rv, gu, gv, bu],
                    &mut frame.rgba[row * w * 4..][..w * 4],
                )
            } else {
                0
            };
            #[cfg(not(target_arch = "aarch64"))]
            let first = 0;
            for (x, &y) in luma.iter().enumerate().skip(first) {
                let i = chroma + x / 2 * self.uv_step;
                let u = i32::from(self.u[i]) - 128;
                let v = i32::from(self.v[i]) - 128;
                let y = gain * (i32::from(y) - black) + 128;
                let dst = match self.rotation {
                    90 => x * h + h - 1 - row,
                    180 => (h - 1 - row) * w + w - 1 - x,
                    270 => (w - 1 - x) * h + row,
                    _ => row * w + x,
                };
                frame.rgba[dst * 4..][..4].copy_from_slice(&[
                    byte(y + rv * v),
                    byte(y - gu * u - gv * v),
                    byte(y + bu * u),
                    255,
                ]);
            }
        }
        Ok(frame)
    }
}

/// Android arm64 guarantees NEON. Compute the exact same fixed-point transform
/// eight pixels at a time. Leave any row tail with a short last plane to scalar.
#[cfg(target_arch = "aarch64")]
fn convert_neon(
    y: &[u8],
    u: &[u8],
    v: &[u8],
    step: usize,
    coeffs: [i32; 6],
    dst: &mut [u8],
) -> usize {
    use std::arch::aarch64::*;
    if dst.len() / 4 < y.len() {
        return 0;
    }
    let [black, gain, rv, gu, gv, bu] = coeffs.map(|v| v as i16);
    let mut x = 0;
    // SAFETY: dst covers the exact row. Both chroma planes and luma have at
    // least eight bytes left on every load. All stores are eight RGBA pixels.
    unsafe {
        let chroma = |address| {
            let mut values = vld1_u8(address);
            if step == 2 {
                values = vuzp1_u8(values, values);
            }
            let wide = vmovl_u8(vzip1_u8(values, values));
            vsubq_s16(vreinterpretq_s16_u16(wide), vdupq_n_s16(128))
        };
        let half = |y, u, v| {
            let y = vmull_n_s16(y, gain);
            let r = vmlal_n_s16(y, v, rv);
            let g = vmlsl_n_s16(vmlsl_n_s16(y, u, gu), v, gv);
            let b = vmlal_n_s16(y, u, bu);
            [
                vqrshrn_n_s32::<8>(r),
                vqrshrn_n_s32::<8>(g),
                vqrshrn_n_s32::<8>(b),
            ]
        };
        while x + 8 <= y.len() {
            let i = x / 2 * step;
            if i + 8 > u.len().min(v.len()) {
                break;
            }
            let luminance = vreinterpretq_s16_u16(vmovl_u8(vld1_u8(y.as_ptr().add(x))));
            let yy = vsubq_s16(luminance, vdupq_n_s16(black));
            let uu = chroma(u.as_ptr().add(i));
            let vv = chroma(v.as_ptr().add(i));
            let lo = half(vget_low_s16(yy), vget_low_s16(uu), vget_low_s16(vv));
            let hi = half(vget_high_s16(yy), vget_high_s16(uu), vget_high_s16(vv));
            let channel = |i: usize| vqmovun_s16(vcombine_s16(lo[i], hi[i]));
            vst4_u8(
                dst.as_mut_ptr().add(x * 4),
                uint8x8x4_t(channel(0), channel(1), channel(2), vdup_n_u8(255)),
            );
            x += 8;
        }
    }
    x
}

#[cfg(all(feature = "media-qa", target_arch = "aarch64"))]
pub(crate) fn check_neon() -> Result<(u128, u128)> {
    for step in [1, 2] {
        for width in [15usize, 16, 23, 32, 127, 128] {
            let height = 37usize;
            let y: Vec<_> = (0..width * height).map(|p| (p * 53) as u8).collect();
            let stride = width.div_ceil(2) * step;
            let n = stride * height.div_ceil(2) - step + 1;
            let u: Vec<_> = (0..n).map(|p| (p * 67 + 11) as u8).collect();
            let v: Vec<_> = (0..n).map(|p| (p * 71 + 23) as u8).collect();
            for data_space in [
                1 << 16,
                2 << 16,
                (1 << 27) | (1 << 16),
                (1 << 27) | (2 << 16),
            ] {
                let planes = Planes {
                    width: width as u32,
                    height: height as u32,
                    y: &y,
                    u: &u,
                    v: &v,
                    y_stride: width,
                    uv_stride: stride,
                    uv_step: step,
                    rotation: 0,
                    data_space,
                };
                if planes.convert(false)?.rgba != planes.convert(true)?.rgba {
                    return Err(format!("NEON mismatch {width} {step} {data_space}"));
                }
            }
        }
    }
    let samples: Vec<u8> = (0..1280 * 720).map(|p| (p * 19) as u8).collect();
    let pattern = Planes {
        width: 1280,
        height: 720,
        y: &samples,
        u: &samples,
        v: &samples[1..],
        y_stride: 1280,
        uv_stride: 1280,
        uv_step: 2,
        rotation: 0,
        data_space: 1 << 16,
    };
    let mut times = [[0; 13]; 2];
    for pass in 0..15 {
        for fast in [pass % 2 == 0, pass % 2 != 0] {
            let start = std::time::Instant::now();
            std::hint::black_box(pattern.convert(fast)?);
            if pass >= 2 {
                times[fast as usize][pass - 2] = start.elapsed().as_micros();
            }
        }
    }
    times[0].sort();
    times[1].sort();
    Ok((times[0][6], times[1][6]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_visible_pixels_clockwise_once_without_row_padding() {
        let mut planes = Planes {
            width: 3,
            height: 2,
            y: &[1, 2, 3, 255, 4, 5, 6],
            u: &[128, 128],
            v: &[128, 128],
            y_stride: 4,
            uv_stride: 2,
            uv_step: 1,
            rotation: 0,
            data_space: 1 << 27,
        };
        for (rotation, size, expected) in [
            (0, (3, 2), [1, 2, 3, 4, 5, 6]),
            (90, (2, 3), [4, 1, 5, 2, 6, 3]),
            (180, (3, 2), [6, 5, 4, 3, 2, 1]),
            (270, (2, 3), [3, 6, 2, 5, 1, 4]),
        ] {
            planes.rotation = rotation;
            let frame = planes.rgba().unwrap();
            assert_eq!((frame.width, frame.height), size);
            assert_eq!(frame.rgba, expected.map(|y| [y, y, y, 255]).concat());
        }
    }

    #[test]
    fn padded_interleaved_and_rotated_planes() {
        let mut planes = Planes {
            width: 3,
            height: 2,
            y: &[16, 235, 63, 0, 235, 16, 63],
            u: &[128, 0, 102],
            v: &[128, 0, 240],
            y_stride: 4,
            uv_stride: 4,
            uv_step: 2,
            rotation: 90,
            data_space: 1 << 16,
        };
        let image = planes.rgba().unwrap();
        assert_eq!((image.width, image.height), (2, 3));
        assert_eq!(&image.rgba[..8], &[255, 255, 255, 255, 0, 0, 0, 255]);
        assert_eq!(&image.rgba[16..20], &[255, 1, 0, 255]);
        planes.u = &[128, 0];
        assert!(planes.rgba().is_err());
    }

    #[test]
    fn full_range_planar_and_odd_dimensions() {
        let planes = Planes {
            width: 1,
            height: 1,
            y: &[72],
            u: &[128],
            v: &[128],
            y_stride: 1,
            uv_stride: 1,
            uv_step: 1,
            rotation: 0,
            data_space: 1 << 27,
        };
        assert_eq!(planes.rgba().unwrap().rgba, [72, 72, 72, 255]);
    }
}
