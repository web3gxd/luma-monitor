//! QA only. Relay a silent, synthetic Sony-sized 30 fps stream without a UI.
//! The retained Arc models display ownership. No camera or audio capture.
#[cfg(windows)]
fn main() -> Result<(), String> {
    use luma_media::{Player, Recorder};
    use std::{
        path::PathBuf,
        sync::{Arc, mpsc},
        thread::sleep,
        time::{Duration, Instant},
    };

    let mut args = std::env::args_os().skip(1);
    let input = PathBuf::from(args.next().ok_or("Expected a silent 1024x576 input")?)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let output = PathBuf::from(args.next().ok_or("Expected an unused MP4 path")?);
    let timer = match args.next() {
        None => false,
        Some(flag) if flag == "--timer" => true,
        _ => return Err("Expected --timer or no further arguments".into()),
    };
    let mut player = Player::open_paused(&input)?;
    let mut recorder = Recorder::start(&output, 1024, 576, 30, false)?;
    let (wake, ready) = mpsc::sync_channel(1);
    if !timer {
        player.set_wakeup(move || {
            let _ = wake.try_send(());
        });
    }

    let (mut frames, mut empty) = (0, 0);
    let (mut gaps, mut submits) = (Vec::new(), Vec::new());
    let (mut previous, mut display) = (None, None);
    let step = Duration::from_nanos(1_000_000_000 / 30);
    let start = Instant::now();
    let mut due = start;
    player.set_playing(true);
    loop {
        if !timer {
            ready
                .recv_timeout(Duration::from_secs(3))
                .map_err(|e| e.to_string())?;
        }
        sleep(due.saturating_duration_since(Instant::now()));
        let now = Instant::now();
        if timer {
            due = (due + step).max(now + step / 3);
        }
        if let Some(frame) = player.poll()? {
            if !timer {
                due = (due + step).max(now + step / 2);
            }
            if let Some(last) = previous.replace(now) {
                gaps.push(now.duration_since(last).as_micros());
            }
            frames += 1;
            let shared = Arc::new(frame);
            let before = Instant::now();
            if recorder.push_frame(shared.clone())? {
                submits.push(before.elapsed().as_micros());
            }
            display = Some(shared);
        } else {
            empty += 1;
        }
        if !player.playing() {
            break;
        }
        if start.elapsed() > Duration::from_secs(15) {
            return Err("Expected a 10 s test clip".into());
        }
    }
    let elapsed = start.elapsed();
    drop(display);
    recorder.finish()?;
    if gaps.is_empty() || submits.is_empty() {
        return Err("Insufficient frames".into());
    }
    gaps.sort_unstable();
    submits.sort_unstable();
    let summary = |v: &[u128]| (v[v.len() / 2], v[v.len() * 95 / 100], v[v.len() - 1]);
    let mode = if timer { "timer" } else { "event" };
    println!(
        "{mode} {elapsed:?}, {} of {frames} frames accepted, {empty} empty polls, (p50, p95, max) us gap {:?}, submit {:?}",
        submits.len(),
        summary(&gaps),
        summary(&submits)
    );
    Ok(())
}

#[cfg(not(windows))]
fn main() {}
