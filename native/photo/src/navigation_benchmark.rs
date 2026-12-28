//! Same bytes, same WIC runtime, rotating order to reduce thermal drift.
use super::{Asset, TestDir, cpu_ms, decode, fs, selected};
use luma_core::arw;
use std::{hint::black_box, path::PathBuf, time::Instant};

#[path = "../../src/thumbnail.rs"]
mod preview7;

#[derive(Default)]
struct Timing {
    fit: Vec<f64>,
    strip: Vec<f64>,
    total: Vec<f64>,
    cpu: f64,
}

fn elapsed(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.
}

impl Timing {
    fn report(mut self, name: &str, engine: &str) {
        let n = self.total.len();
        let stats = |v: &mut Vec<f64>| {
            v.sort_by(f64::total_cmp);
            format!("{:.3}/{:.3}", v[n / 2], v[(n * 95).div_ceil(100) - 1])
        };
        let thumb = stats(&mut self.strip);
        let cpu = self.cpu / n as f64;
        if self.fit.iter().all(|&ms| ms == 0.) {
            println!("WIC {name} {engine} n={n} thumb={thumb} cpu_mean_ms={cpu:.3}");
        } else {
            println!(
                "WIC {name} {engine} n={n} fit={} thumb={thumb} pair={} cpu_mean_ms={cpu:.3}",
                stats(&mut self.fit),
                stats(&mut self.total),
            );
        }
    }
}

#[test]
#[ignore = "Run native/photo/tests/compare.py --decode with synthetic 24 MP inputs"]
fn navigation_benchmark() {
    let input =
        PathBuf::from(std::env::var_os("LUMA_PHOTO_FIXTURE").expect("Use tests/compare.py"));
    let rounds = std::env::var("LUMA_PHOTO_ROUNDS")
        .unwrap()
        .parse::<usize>()
        .unwrap();
    let decoder = decode::Decoder::new().unwrap();
    println!("Elapsed ms p50/p95. Preview 7 had no WIC fit step. CPU time is for one worker.");
    for name in ["Test.JPG", "Test.ARW"] {
        // Separate folders. An ARW with a JPEG companion should intentionally use that JPEG.
        let temp = TestDir::new();
        let path = temp.join(name);
        fs::copy(input.join(name), &path).unwrap();
        let raw = name.ends_with(".ARW");
        let asset = Asset::read(&path).unwrap().unwrap();
        let mut timing: [Timing; 4] = Default::default();
        for pass in 0..=rounds {
            let mut cases = [0usize, 1, 2, 3];
            cases.rotate_left(pass % 4);
            if pass / 4 % 2 != 0 {
                cases.reverse();
            }
            let mut reference = [None, None];
            let mut thumbnails = [None, None];
            for index in cases {
                let mut live = || black_box(true);
                let mut req = Some(&mut live as &mut dyn FnMut() -> bool);
                let mut session = selected(&temp);
                assert_eq!(session.snapshot().items[0].embedded, raw);
                let cpu = cpu_ms();
                let start = Instant::now();
                let (fit_ms, frames) = match index {
                    0 => {
                        let file = asset.open().unwrap();
                        let (span, fallback) = if raw {
                            arw::inspect(&mut &file).unwrap().unwrap()
                        } else {
                            (0..asset.size, 1)
                        };
                        let orientation =
                            arw::thumbnail_orientation(&mut &file, &span, fallback).unwrap();
                        let bytes = preview7::thumbnail(
                            &file,
                            span.start,
                            span.end - span.start,
                            orientation,
                        )
                        .unwrap();
                        black_box(bytes);
                        (0., None)
                    }
                    1 => {
                        let file = asset.open().unwrap();
                        let view = decode::View::find(&file, raw).unwrap().unwrap();
                        let fit = decoder.reference(&file, &view, 2880, &mut req).unwrap();
                        let fit_ms = elapsed(start);
                        let fit = (pass == 0).then_some(fit);
                        let thumb = decoder
                            .reference(&asset.open().unwrap(), &view, 180, &mut req)
                            .unwrap();
                        (fit_ms, Some((fit, thumb)))
                    }
                    2 => {
                        let fit = session
                            .frame_fit_while(1, 2880, || black_box(true))
                            .unwrap();
                        let fit_ms = elapsed(start);
                        let fit = (pass == 0).then_some(fit);
                        let thumb = session.frame_fit_while(1, 180, || black_box(true)).unwrap();
                        (fit_ms, Some((fit, thumb)))
                    }
                    _ => {
                        let thumb = session.frame_fit_while(1, 180, || black_box(true)).unwrap();
                        assert_eq!((thumb.width, thumb.height), (180, 120));
                        black_box(thumb);
                        (0., None)
                    }
                };
                let total = elapsed(start);
                let cpu = cpu_ms() - cpu;
                if pass != 0 {
                    let t = &mut timing[index];
                    t.fit.push(fit_ms);
                    t.strip.push(total - fit_ms);
                    t.total.push(total);
                    t.cpu += cpu;
                } else if let Some((Some(fit), thumb)) = frames {
                    assert_eq!((fit.width, fit.height), (2880, 1920));
                    assert_eq!((thumb.width, thumb.height), (180, 120));
                    reference[index - 1] = Some(fit.rgba);
                    thumbnails[index - 1] = Some(thumb.rgba);
                }
            }
            if pass == 0 {
                assert!(reference[0] == reference[1], "Primary image changed");
                let [a, b] = thumbnails.map(Option::unwrap);
                let mut sum = 0u32;
                let mut peak = 0u8;
                for (p, q) in a.iter().zip(b.iter()) {
                    let d = p.abs_diff(*q);
                    sum += u32::from(d);
                    peak = peak.max(d);
                }
                let mae = sum as f64 / (180. * 120. * 3.);
                println!(
                    "{name} fit byte-identical, thumb RGB mean absolute error={mae:.3}, max={peak}"
                );
                assert!(mae < 1. && peak < 8);
            }
        }
        for (t, engine) in timing.into_iter().zip([
            "Preview7-thumb-only",
            "Native-independent",
            "Native-reuse",
            "Native-thumb-only",
        ]) {
            t.report(name, engine);
        }
    }
}
