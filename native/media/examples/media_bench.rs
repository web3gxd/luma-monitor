//! QA helper. Compare with qa/preview7.py using identical synthetic frames.
//! Inputs are produced by qa/compare.py inside an isolated temporary directory.
#[cfg(windows)]
fn main() -> Result<(), String> {
    use luma_media::{Frame, Player, Recorder};
    use std::{
        path::PathBuf,
        sync::Arc,
        thread::sleep,
        time::{Duration, Instant},
    };

    fn check(path: &std::path::Path) -> Result<(), String> {
        let mut player = Player::open_paused(path)?;
        if !(2.5..3.5).contains(&player.duration()) {
            return Err(format!("duration {:.3}", player.duration()));
        }
        if player.playing() || player.poll()?.is_none() {
            return Err("unavailable paused frame".into());
        }
        for (sec, red) in [(2.4, false), (0.25, true)] {
            player.seek(sec);
            let start = Instant::now();
            loop {
                if let Some(frame) = player.poll()? {
                    if (frame.width, frame.height) != (1280, 720) {
                        return Err("wrong size".into());
                    }
                    let p = &frame.rgba[(640 + 1280 * 180) * 4..][..4];
                    if (p[0] > p[2]) != red {
                        return Err(format!("seek @ {sec}: {p:?}"));
                    }
                    break;
                }
                if start.elapsed() > Duration::from_secs(5) {
                    return Err("seek timed out".into());
                }
                sleep(Duration::from_millis(4));
            }
        }
        Ok(())
    }

    let dir = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .ok_or("Pass a synthetic QA directory")?,
    );
    let movie = dir.join("native.mp4");
    let mut frames: [Arc<Frame>; 3] = std::array::from_fn(|_| {
        Arc::new(Frame {
            width: 1280,
            height: 720,
            rgba: vec![0; 1280 * 720 * 4],
        })
    });
    let before = Instant::now();
    let mut recorder = Recorder::start(&movie, 1280, 720, 30, false)?;
    let setup = before.elapsed();
    let start = Instant::now();
    let mut count = 0;
    let (mut copied, mut shared) = (Vec::new(), Vec::new());
    for i in 0..90 {
        sleep(Duration::from_secs_f64(i as f64 / 30.).saturating_sub(start.elapsed()));
        let frame = &mut frames[i % 3];
        for (y, row) in Arc::make_mut(frame)
            .rgba
            .as_chunks_mut::<5120>()
            .0
            .iter_mut()
            .enumerate()
        {
            let color = if (y < 360) == (i < 45) {
                [205, 40, 10, 255]
            } else {
                [15, 50, 222, 255]
            };
            row.as_chunks_mut::<4>().0.fill(color);
            row[i * 16..i * 16 + 32].fill(255);
        }
        let t = Instant::now();
        let (accepted, series) = if i % 2 == 0 {
            (recorder.push(&frame.rgba)?, &mut copied)
        } else {
            (recorder.push_frame(frame.clone())?, &mut shared)
        };
        if accepted {
            series.push(t.elapsed().as_micros());
            count += 1;
        }
    }
    sleep(Duration::from_secs(3).saturating_sub(start.elapsed()));
    let t = Instant::now();
    let bytes = recorder.finish()?;
    let finish = t.elapsed();
    copied.sort();
    shared.sort();
    if copied.is_empty() || shared.is_empty() {
        return Err("no samples".into());
    }
    let summary = |v: &[u128]| (v[v.len() / 2], v[v.len() * 95 / 100]);
    println!(
        "Native start {setup:?} stop {finish:?}, {bytes} bytes, {count}/90 accepted, p50 p95 us copied {:?} shared {:?}",
        summary(&copied),
        summary(&shared)
    );
    check(&movie)?;
    check(&dir.join("preview7.webm"))?;
    let opus = dir.join("preview7-opus.webm");
    if opus.exists() {
        check(&opus)?;
        println!("Preview 7 + synthetic Opus passed bidirectional paused seek in Native");
    }
    println!("Silent MP4 and WebM passed bidirectional paused seek in Native");
    Ok(())
}

#[cfg(not(windows))]
fn main() {}
