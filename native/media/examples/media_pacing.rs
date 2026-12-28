//! QA only. Measure decoder process CPU time on a generated silent 60 fps clip.
#[cfg(windows)]
fn main() -> Result<(), String> {
    use luma_media::Player;
    use std::{
        path::PathBuf,
        sync::mpsc,
        time::{Duration, Instant},
    };
    use windows::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentProcess, GetProcessTimes},
    };

    fn cpu() -> Result<u64, String> {
        let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
        // SAFETY: pseudo-handle for this process and four live output structures.
        unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut start,
                &mut end,
                &mut kernel,
                &mut user,
            )
            .map_err(|e| e.to_string())?;
        }
        let ticks = |v: FILETIME| u64::from(v.dwHighDateTime) << 32 | u64::from(v.dwLowDateTime);
        Ok((ticks(user) + ticks(kernel)) / 10_000)
    }

    let mut args = std::env::args_os().skip(1);
    let path = PathBuf::from(args.next().ok_or("Pass a synthetic MP4 path")?);
    for arg in args {
        let limit = arg
            .to_string_lossy()
            .parse::<u32>()
            .map_err(|e| e.to_string())?;
        let mut player = Player::open_paused(&path)?;
        let (wake, ready) = mpsc::sync_channel(1);
        player.set_wakeup(move || {
            let _ = wake.try_send(());
        });
        player.set_max_fps(limit);
        let start = Instant::now();
        let before = cpu()?;
        let mut displayed = 0;
        player.set_playing(true);
        loop {
            ready
                .recv_timeout(Duration::from_secs(3))
                .map_err(|e| e.to_string())?;
            if player.poll()?.is_some() {
                displayed += 1;
            }
            if !player.playing() {
                break;
            }
            if start.elapsed() > Duration::from_secs(20) {
                return Err("Use a synthetic clip under 20 seconds".into());
            }
        }
        let cost = cpu()? - before;
        let (converted, skipped) = player.conversion_counts();
        println!(
            "max={limit} frames={displayed} converted={converted} skipped={skipped} cpu={cost}ms elapsed={:?}",
            start.elapsed()
        );
        if (player.position() - player.duration()).abs() > 0.1 {
            return Err("missing EOF".into());
        }
        // Limiting conversion must not drop an isolated backwards seek after EOF.
        player.seek(player.duration() / 4.);
        while player.poll()?.is_none() {
            ready
                .recv_timeout(Duration::from_secs(3))
                .map_err(|e| e.to_string())?;
        }
        if player.playing() || (player.position() - player.duration() / 4.).abs() > 0.1 {
            return Err("paused seek after EOF failed".into());
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn main() {}
