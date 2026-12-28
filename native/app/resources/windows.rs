//! Windows build only. Rasterize the existing Android vector into the
//! bottom-up BGRA bitmaps used by Explorer. No image library in the app.
use super::{Contour, contours};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn inside(shape: &[Contour], x: f64, y: f64) -> bool {
    shape.iter().any(|line| {
        line.windows(2).fold(false, |hit, p| {
            let [(a, b), (c, d)] = [p[0], p[1]];
            hit ^ ((b > y) != (d > y) && x < (c - a) * (y - b) / (d - b) + a)
        })
    })
}
fn stroke(shape: &[Contour], x: f64, y: f64) -> bool {
    shape.iter().any(|line| {
        line.windows(2).any(|p| {
            let (a, b) = p[0];
            let (u, v) = (p[1].0 - a, p[1].1 - b);
            let len = u * u + v * v;
            let t = if len > 0. {
                (((x - a) * u + (y - b) * v) / len).clamp(0., 1.)
            } else {
                0.
            };
            (x - a - t * u).powi(2) + (y - b - t * v).powi(2) <= 4.
        })
    })
}
fn icon() -> Vec<u8> {
    let shapes: Vec<_> = include_str!("../../../android/src/main/res/drawable/monitor.xml")
        .split("android:pathData=\"")
        .skip(1)
        .map(|d| contours(d.split('"').next().unwrap()))
        .collect();
    assert_eq!(shapes.len(), 3);
    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 96, 128];
    let mut ico = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    ico.resize(6 + 16 * sizes.len(), 0);
    for (i, w) in sizes.into_iter().enumerate() {
        let offset = ico.len();
        let entry = 6 + i * 16;
        let mask = (w.div_ceil(32) * 4 * w) as usize;
        let bytes = 40 + (w * w * 4) as usize + mask;
        ico[entry..entry + 8].copy_from_slice(&[w as u8, w as u8, 0, 0, 1, 0, 32, 0]);
        ico[entry + 8..entry + 12].copy_from_slice(&(bytes as u32).to_le_bytes());
        ico[entry + 12..entry + 16].copy_from_slice(&(offset as u32).to_le_bytes());
        for v in [40, w, 2 * w, 0x200001, 0, 4 * w * w, 0, 0, 0, 0] {
            ico.extend(v.to_le_bytes());
        }
        let at = |n| 16. + (n as f64 + 0.5) * 76. / (w * 4) as f64;
        for row in (0..w).rev() {
            for col in 0..w {
                let mut sum = [0u32; 3];
                let mut count = 0;
                for j in 0..16 {
                    let (x, y) = (at(col * 4 + j % 4), at(row * 4 + j / 4));
                    if ((x - 54.).abs() - 20.).max(0.).powi(2)
                        + ((y - 54.).abs() - 20.).max(0.).powi(2)
                        > 17. * 17.
                    {
                        continue;
                    }
                    let color = if stroke(&shapes[0], x, y) {
                        [241, 247, 244]
                    } else if inside(&shapes[1], x, y) {
                        [74, 255, 206]
                    } else if inside(&shapes[2], x, y) {
                        [72, 92, 255]
                    } else {
                        [19, 17, 15]
                    };
                    for (dst, c) in sum.iter_mut().zip(color) {
                        *dst += c;
                    }
                    count += 1;
                }
                ico.extend(sum.map(|v| ((v + count / 2) / count.max(1)) as u8));
                ico.push(((count * 255 + 8) / 16) as u8);
            }
        }
        ico.resize(ico.len() + mask, 0);
        assert_eq!(ico.len(), offset + bytes);
    }
    ico
}

fn resource_compiler() -> PathBuf {
    let sdk = env::var_os("WindowsSdkDir")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("ProgramFiles(x86)").unwrap_or_default())
                .join("Windows Kits/10")
        });
    fs::read_dir(sdk.join("bin"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|p| p.path().join("x64/rc.exe"))
        .filter(|p| p.is_file())
        .max()
        .unwrap_or_else(|| "rc.exe".into())
}
pub fn embed(out: &Path) {
    println!("cargo:rerun-if-env-changed=WindowsSdkDir");
    println!("cargo:rerun-if-changed=resources");
    println!("cargo:rerun-if-changed=../../android/src/main/res/drawable/monitor.xml");
    fs::write(out.join("monitor.ico"), icon()).unwrap();
    for file in ["monitor.manifest", "monitor.rc"] {
        fs::copy(Path::new("resources").join(file), out.join(file)).unwrap();
    }
    let status = Command::new(resource_compiler())
        .current_dir(out)
        .args(["/nologo", "/fomonitor.res", "monitor.rc"])
        .status()
        .expect("Install the Windows 10/11 SDK with rc.exe");
    assert!(status.success(), "rc.exe failed");
    println!(
        "cargo:rustc-link-arg-bin=luma-monitor={}",
        out.join("monitor.res").display()
    );
    println!("cargo:rustc-link-arg-bin=luma-monitor=/MANIFEST:NO");
}
