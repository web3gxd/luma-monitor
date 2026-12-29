//! Keep the calibration and vector paths identical to the comparison build.
//! Only the raw 33³ codes and pre-tessellated icon paths enter the binary.
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{env, fmt::Write, fs, path::PathBuf};
use svgtypes::{SimplePathSegment::*, SimplifyingPathParser};

#[path = "resources/windows.rs"]
mod windows;

type Contour = Vec<(f64, f64)>;

fn contours(d: &str) -> Vec<Contour> {
    let mut result = Vec::new();
    let mut line = Vec::new();
    let finish = |line: &mut Contour, out: &mut Vec<Contour>| {
        if line.len() > 1 {
            out.push(std::mem::take(line));
        }
        line.clear();
    };
    for seg in SimplifyingPathParser::from(d) {
        match seg.expect("invalid icon") {
            MoveTo { x, y } => {
                finish(&mut line, &mut result);
                line.push((x, y));
            }
            LineTo { x, y } => line.push((x, y)),
            ClosePath => {
                if let Some(&first) = line.first() {
                    line.push(first);
                }
                finish(&mut line, &mut result);
            }
            CurveTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => {
                let (u, v) = *line.last().unwrap();
                for i in 1..=10 {
                    let t = i as f64 / 10.;
                    let s = 1. - t;
                    let eval = |a, b, c, d| {
                        s * s * s * a + 3. * s * s * t * b + 3. * s * t * t * c + t * t * t * d
                    };
                    line.push((eval(u, x1, x2, x), eval(v, y1, y2, y)));
                }
            }
            Quadratic { x1, y1, x, y } => {
                let (u, v) = *line.last().unwrap();
                for i in 1..=12 {
                    let t = i as f64 / 12.;
                    let s = 1. - t;
                    line.push((
                        s * s * u + 2. * s * t * x1 + t * t * x,
                        s * s * v + 2. * s * t * y1 + t * t * y,
                    ));
                }
            }
        }
    }
    finish(&mut line, &mut result);
    result
}

fn paths(d: &str) -> String {
    let mut out = String::new();
    for line in contours(d) {
        out.push_str("&[");
        for (x, y) in line {
            write!(out, "({x:.3},{y:.3}),").unwrap();
        }
        out.push_str("],");
    }
    out
}

fn main() {
    println!("cargo:rerun-if-env-changed=LUMA_SOURCE_REVISION");
    let revision = env::var("LUMA_SOURCE_REVISION")
        .ok()
        .filter(|s| {
            let hash = s.strip_suffix('+').unwrap_or(s);
            hash.len() == 8 && hash.bytes().all(|b| b.is_ascii_hexdigit())
        })
        .unwrap_or_else(|| "local".into());
    println!("cargo:rustc-env=LUMA_BUILD_REVISION={revision}");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows::embed(&out);
    }
    println!("cargo:rerun-if-changed=../../web/resolve.js");
    println!("cargo:rerun-if-changed=../../web/app.js");
    let chart = fs::read_to_string("../../web/resolve.js").unwrap();
    let data = chart
        .split_once("atob('")
        .unwrap()
        .1
        .split_once('\'')
        .unwrap()
        .0;
    let bytes = STANDARD.decode(data).unwrap();
    assert_eq!(bytes.len(), 33 * 33 * 33 * 3);
    fs::write(out.join("resolve.rgb"), bytes).unwrap();
    let source = fs::read_to_string("../../web/app.js").unwrap();
    let mut icons = String::from("fn paths(key:&str)->&'static [&'static [(f32,f32)]]{match key{");
    let entries = source
        .split_once("const icons={")
        .unwrap()
        .1
        .split_once("};")
        .unwrap()
        .0;
    let mut count = 0;
    for entry in entries.split(',') {
        let Some((id, d)) = entry.trim().split_once(":'") else {
            continue;
        };
        writeln!(
            icons,
            "{id:?}=>&[{}],",
            paths(d.strip_suffix('\'').unwrap())
        )
        .unwrap();
        count += 1;
    }
    assert!(count >= 30);
    icons.push_str("_=>&[]}}");
    fs::write(out.join("icons.rs"), icons).unwrap();
}
