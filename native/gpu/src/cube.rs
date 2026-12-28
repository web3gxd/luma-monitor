//! Optional .cube input. The calibrated 33³ profile is independent of this
//! second, user-selected transform, just as in the original WebGL grade pass.
use half::f16;
use wgpu::{util::DeviceExt, *};

pub struct Cube {
    edge: u32,
    min: [f32; 3],
    scale: [f32; 3],
    rgba: Vec<u8>,
}

fn triple(line: &str) -> Result<[f32; 3], &'static str> {
    let mut fields = line.split_whitespace();
    let mut values = [0.; 3];
    for v in &mut values {
        *v = fields
            .next()
            .and_then(|s| s.parse::<f32>().ok())
            .filter(|f| f.is_finite())
            .ok_or("expected three finite channels")?;
    }
    if fields.next().is_some() {
        return Err("extra channel");
    }
    Ok(values)
}

pub(super) fn volume(
    device: &Device,
    queue: &Queue,
    label: &str,
    edge: u32,
    data: &[u8],
) -> TextureView {
    device
        .create_texture_with_data(
            queue,
            &TextureDescriptor {
                label: Some(label),
                size: Extent3d {
                    width: edge,
                    height: edge,
                    depth_or_array_layers: edge,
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
            data,
        )
        .create_view(&Default::default())
}

impl Cube {
    pub fn size(&self) -> u32 { self.edge }

    /// Parse once on import. The fastest-varying input axis is red.
    pub fn parse(text: &str) -> Result<Self, &'static str> {
        if text.len() > 16 * 1024 * 1024 {
            return Err("cube larger than 16 MiB");
        }
        let (mut edge, mut min, mut max) = (0_u32, [0.; 3], [1.; 3]);
        let mut rgba = Vec::new();
        let mut expected = 0;
        for raw in text.trim_start_matches('\u{feff}').lines() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let (field, rest) = line
                .split_once(char::is_whitespace)
                .ok_or("missing value")?;
            match field {
                "TITLE" => (),
                "DOMAIN_MIN" => min = triple(rest)?,
                "DOMAIN_MAX" => max = triple(rest)?,
                "LUT_3D_SIZE" => {
                    if edge != 0 {
                        return Err("duplicate cube size");
                    }
                    edge = rest.trim().parse().map_err(|_| "invalid cube size")?;
                    if !(2..=65).contains(&edge) {
                        return Err("cube size must be 2..65");
                    }
                    expected = 8 * (edge as usize).pow(3);
                    rgba.try_reserve_exact(expected)
                        .map_err(|_| "cube allocation failed")?;
                }
                _ => {
                    if rgba.len() >= expected {
                        return Err("unexpected cube row");
                    }
                    for v in triple(line)? {
                        if v.abs() > 65504. {
                            return Err("out of range for half precision");
                        }
                        rgba.extend_from_slice(&f16::from_f32(v).to_le_bytes());
                    }
                    rgba.extend_from_slice(&f16::ONE.to_le_bytes());
                }
            }
        }
        if edge == 0 || rgba.len() != expected {
            return Err("incomplete cube");
        }
        let scale = std::array::from_fn(|c| 1. / (max[c] - min[c]));
        if scale.iter().any(|&v| !v.is_finite() || v <= 0.) {
            return Err("invalid cube domain");
        }
        Ok(Self {
            edge,
            min,
            scale,
            rgba,
        })
    }

    /// Independent CPU reference for the imported volume, including values
    /// outside 0..1. Only clamp after the strength mix.
    pub fn apply(&self, rgb: [f32; 3], percent: u8) -> [f32; 3] {
        let coords =
            std::array::from_fn(|i| ((rgb[i] - self.min[i]) * self.scale[i]).clamp(0., 1.));
        let out = crate::reference::sample(coords, &self.rgba, self.edge as usize);
        let weight = f32::from(percent.min(100)) / 100.;
        std::array::from_fn(|i| (rgb[i] + (out[i] - rgb[i]) * weight).clamp(0., 1.))
    }

    pub(super) fn upload(&self, device: &Device, queue: &Queue) -> Resources {
        let edge = self.edge;
        let view = volume(device, queue, "Imported .cube", edge, &self.rgba);
        let [r, g, b] = self.min;
        let [x, y, z] = self.scale;
        let params = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("Imported cube domain and amount"),
            contents: bytemuck::cast_slice(&[r, g, b, 1.0, x, y, z, edge as f32]),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        Resources { view, params }
    }
}

pub(super) struct Resources {
    view: TextureView,
    pub params: Buffer,
}
impl Resources {
    pub fn bind(&self, device: &Device, layout: &BindGroupLayout) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("Imported LUT"),
            layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&self.view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: self.params.as_entire_binding(),
                },
            ],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SWAP: &str = "\u{feff}TITLE \"BGR\" # comment\r\nLUT_3D_SIZE 2\n\
        0 0 0\n0 0 1\n0 1 0\n0 1 1\n1 0 0\n1 0 1\n1 1 0\n1 1 1\n";

    #[test]
    fn parse_and_mix_in_red_fastest_order() {
        let c = Cube::parse(SWAP).unwrap();
        let image = [0.25, 0.125, 0.75];
        assert_eq!(c.apply(image, 0), image);
        assert_eq!(c.apply(image, 100), [0.75, 0.125, 0.25]);
        assert_eq!(c.apply(image, 50), [0.5, 0.125, 0.5]);
        let domain = format!("{SWAP}DOMAIN_MIN 0.25 -1 0\nDOMAIN_MAX 7.5e-1 1 1");
        assert_eq!(
            Cube::parse(&domain).unwrap().apply([0.75, 0., 0.], 100),
            [0., 0.5, 1.]
        );
        assert_eq!(
            Cube::parse(&domain).unwrap().apply([0., 1., 0.], 100),
            [0., 1., 0.]
        );
    }

    #[test]
    fn mix_before_clipping() {
        let data = "LUT_3D_SIZE 2\n".to_owned() + &"-0.25 1.25 0.5\n".repeat(8);
        let c = Cube::parse(&data).unwrap();
        assert_eq!(c.apply([0.75, 0.25, 1.], 50), [0.25, 0.75, 0.75]);
        assert_eq!(c.apply([0.75, 0.25, 1.], 100), [0., 1., 0.5]);
    }

    #[test]
    fn reject_invalid_dimensions_domains_or_data() {
        for s in [
            "",
            "TITLE test",
            "LUT_3D_SIZE 1",
            "LUT_3D_SIZE 66",
            "LUT_1D_SIZE 3",
            "LUT_3D_SIZE 2\n1 1 1 1",
            "LUT_3D_SIZE 2\n1 1 1",
        ] {
            assert!(Cube::parse(s).is_err());
        }
        for s in [
            "LUT_3D_SIZE 2",
            "DOMAIN_MIN nan 0 0",
            "DOMAIN_MAX 1 -1 2",
            "DOMAIN_MIN 0 1 0",
            "1 0 0",
            "DOMAIN_MIN 0 0 0 0",
            "DOMAIN_MAX 1 1 1e-43",
        ] {
            assert!(Cube::parse(&format!("{SWAP}{s}")).is_err());
        }
        for bad in ["-Inf 0 0", "1 0 NaN", "0 0 65505", "1 1", "1 1 2 3"] {
            assert!(Cube::parse(&SWAP.replacen("0 0 0", bad, 1)).is_err());
        }
        let max = "LUT_3D_SIZE 65\n".to_owned() + &"0 1 0\n".repeat(65 * 65 * 65);
        assert_eq!(Cube::parse(&max).unwrap().apply([1.; 3], 100), [0., 1., 0.]);
    }
}
