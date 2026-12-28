//! Android-only synthetic instrumentation entry point.
#![cfg(target_os = "android")]

use jni::{
    EnvUnowned,
    errors::ThrowRuntimeExAndDefault,
    objects::{JClass, JString},
};
use luma_media::{
    Frame, Player, Recorder, copy_take, decode_image, decode_into, init_android, save_jpeg,
};
use std::{
    fs,
    os::fd::AsFd,
    path::Path,
    thread::sleep,
    time::{Duration, Instant},
};

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_MediaSmoke_runTests<'a>(
    mut scope: EnvUnowned<'a>,
    _: JClass<'a>,
    directory: JString<'a>,
) -> JString<'a> {
    scope
        .with_env(|env| -> jni::errors::Result<_> {
            let directory = directory.try_to_string(env)?;
            let mut report = String::new();
            let result = init_android(env).and_then(|_| run(Path::new(&directory), &mut report));
            env.new_string(match result {
                Ok(()) => format!("PASS {report}"),
                Err(error) => format!("FAIL {report} · {error}"),
            })
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;

fn cpu_ms() -> u64 {
    unsafe extern "C" {
        fn clock_gettime(clock: i32, out: *mut i64) -> i32;
    }
    let mut time = [0i64; 2];
    // SAFETY: Android LP64 timespec. Measure this process only, excluding
    // system codec services and GPU time. CLOCK_PROCESS_CPUTIME_ID = 2.
    if unsafe { clock_gettime(2, time.as_mut_ptr()) } != 0 {
        return 0;
    }
    (time[0] * 1000 + time[1] / 1_000_000) as u64
}

fn pattern(w: u32, h: u32, first: bool) -> Vec<u8> {
    let mut buffer = vec![0; (w * h * 4) as usize];
    for (row, data) in buffer.chunks_exact_mut(w as usize * 4).enumerate() {
        let color = if (row < h as usize / 2) == first {
            [205, 40, 10, 255]
        } else {
            [15, 50, 222, 255]
        };
        for pixel in data.as_chunks_mut::<4>().0 {
            pixel.copy_from_slice(&color);
        }
    }
    buffer
}

fn check(frame: Frame, first: bool) -> Result<(), String> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let a = (w * h / 4 + w / 2) * 4;
    let b = a + w * h * 2;
    let (red, blue) = if first { (a, b) } else { (b, a) };
    let (r, b) = (&frame.rgba[red..red + 4], &frame.rgba[blue..blue + 4]);
    if r[0] < 160 || r[2] > 65 || b[2] < 166 || b[0] > 65 || r[3] != 255 || b[3] != 255 {
        return Err(format!("pattern {first} {w}x{h} red={r:?} blue={b:?}"));
    }
    Ok(())
}

fn wait_frame(player: &mut Player) -> Result<Frame, String> {
    let start = Instant::now();
    loop {
        if let Some(frame) = player.poll()? {
            return Ok(frame);
        }
        if start.elapsed() > Duration::from_secs(4) {
            return Err(format!(
                "no frame at {} / {} playing={}",
                player.position(),
                player.duration(),
                player.playing()
            ));
        }
        sleep(Duration::from_millis(4));
    }
}

fn open_document(path: &Path) -> Result<Player, String> {
    let file = fs::File::open(path).map_err(|e| e.to_string())?;
    let owned = file
        .as_fd()
        .try_clone_to_owned()
        .map_err(|e| e.to_string())?;
    drop(file); // Simulate the picker closing its lease immediately after JNI.
    let player = Player::open_fd_paused(owned)?;
    if player.playing() {
        return Err("unrequested document playback".into());
    }
    Ok(player)
}

fn run(dir: &Path, report: &mut String) -> Result<(), String> {
    let (scalar, neon) = luma_media::check_neon()?;
    report.push_str(&format!("NEON exact p50 {scalar}us -> {neon}us; "));
    let jpeg = dir.join("chart.jpg");
    let movie = dir.join("chart.mp4");
    let backup = dir.join("export.mp4");
    let first = pattern(WIDTH, HEIGHT, true);
    let second = pattern(WIDTH, HEIGHT, false);
    save_jpeg(&jpeg, WIDTH, HEIGHT, &first)?;
    let encoded = fs::read(&jpeg).map_err(|e| e.to_string())?;
    check(decode_image(&encoded)?, true)?;
    let mut frame = Frame {
        width: WIDTH,
        height: HEIGHT,
        rgba: vec![0; first.len()],
    };
    let start = Instant::now();
    for _ in 0..30 {
        decode_into(&encoded, WIDTH, HEIGHT, &mut frame.rgba)?;
    }
    let decode_us = start.elapsed().as_micros() / 30;
    check(frame, true)?;
    report.push_str(&format!("JPEG 1280x720 {decode_us}us/frame; "));
    let shared = |rgba| {
        std::sync::Arc::new(Frame {
            width: WIDTH,
            height: HEIGHT,
            rgba,
        })
    };
    let (first, second) = (shared(first), shared(second));
    let (mut copied, mut reused) = (Vec::new(), Vec::new());

    let start = Instant::now();
    let mut recorder = Recorder::start(&movie, WIDTH, HEIGHT, 30, false)?;
    let setup_ms = start.elapsed().as_millis();
    let mut count = 0;
    let encode_cpu = cpu_ms();
    let begin = Instant::now();
    for i in 0..66 {
        let time = Duration::from_secs_f64(i as f64 / 30.);
        sleep(time.saturating_sub(begin.elapsed()));
        let frame = if i < 33 { &first } else { &second };
        let t = Instant::now();
        let (accepted, series) = if i % 2 == 0 {
            (recorder.push(&frame.rgba)?, &mut copied)
        } else {
            (recorder.push_frame(frame.clone())?, &mut reused)
        };
        if accepted {
            series.push(t.elapsed().as_micros());
            count += 1;
        }
    }
    let finalize = Instant::now();
    let encode_cpu = cpu_ms().saturating_sub(encode_cpu);
    let len = recorder.finish()?;
    let finalize_ms = finalize.elapsed().as_millis();
    report.push_str(&format!(
        "AVC {count}/66 {len}B start {setup_ms}ms stop {finalize_ms}ms CPU {encode_cpu}ms; "
    ));
    if count < 48 || len < 1000 {
        return Err("video incomplete".into());
    }
    copied.sort();
    reused.sort();
    report.push_str(&format!(
        "p50 copy {}us shared {}us; ",
        copied[copied.len() / 2],
        reused[reused.len() / 2]
    ));
    copy_take(&movie, &backup)?;
    if copy_take(&movie, &backup).is_ok() {
        return Err("overwrite".into());
    }

    let (pipe, writer) = std::io::pipe().map_err(|e| e.to_string())?;
    drop(writer);
    if Player::open_fd_paused(pipe.into()).is_ok() {
        return Err("unexpected pipe access".into());
    }
    let mut document = open_document(&backup)?;
    check(document.poll()?.ok_or("no direct document frame")?, true)?;
    document.seek(1.65);
    check(wait_frame(&mut document)?, false)?;
    drop(document);
    report.push_str("FD open + seek OK; ");

    let mut player = Player::open(&backup)?;
    report.push_str(&format!("open {:.3}s; ", player.duration()));
    if !(1.6..2.7).contains(&player.duration()) {
        return Err("duration".into());
    }
    let preview = wait_frame(&mut player)?;
    if (preview.width, preview.height) != (WIDTH, HEIGHT) {
        return Err("size".into());
    }
    let center = ((WIDTH * HEIGHT / 4 + WIDTH / 2) * 4) as usize;
    let lower = center + (WIDTH * HEIGHT * 2) as usize;
    report.push_str(&format!(
        "RGB {:?}/{:?}; ",
        &preview.rgba[center..center + 3],
        &preview.rgba[lower..lower + 3]
    ));
    check(preview, true)?;
    player.set_playing(false);
    player.seek(1.65);
    check(wait_frame(&mut player)?, false)?;
    report.push_str("paused seek forward; ");
    player.seek(0.10);
    check(wait_frame(&mut player)?, true)?;
    report.push_str("paused seek back; ");
    player.set_playing(true);
    let mut seen = 0;
    let start = Instant::now();
    let playback_cpu = cpu_ms();
    while player.playing() && start.elapsed() < Duration::from_secs(5) {
        if player.poll()?.is_some() {
            seen += 1;
        }
        sleep(Duration::from_millis(4));
    }
    player.poll()?;
    report.push_str(&format!(
        "{seen} decoded in {}ms CPU {}ms; ",
        start.elapsed().as_millis(),
        cpu_ms().saturating_sub(playback_cpu)
    ));
    if player.playing() || seen < 30 {
        return Err("playback incomplete".into());
    }
    player.set_playing(true);
    check(wait_frame(&mut player)?, true)?;
    drop(player);

    let partial = dir.join("interrupted.mp4");
    let input = std::sync::Arc::new(Frame {
        width: 1024,
        height: 576,
        rgba: pattern(1024, 576, true),
    });
    let mut recorder = Recorder::start(&partial, 1024, 576, 24, false)?;
    let mut sent = 0;
    for _ in 0..10 {
        if recorder.push_frame(input.clone())? {
            sent += 1;
        }
        sleep(Duration::from_millis(43));
    }
    drop(recorder);
    let mut player = Player::open_paused(&partial)?;
    if player.playing() {
        return Err("unrequested playback on recovery".into());
    }
    check(player.poll()?.ok_or("missing first frame")?, true)?;
    report.push_str(&format!(
        "replay and interrupted 1024x576 shared {sent}/10 recovered paused"
    ));
    drop(player);

    let mut player = Player::open(&dir.join("silent.mp4"))?;
    check(wait_frame(&mut player)?, true)?;
    player.set_playing(false);
    player.set_max_fps(18);
    player.seek(1.5);
    check(wait_frame(&mut player)?, false)?;
    player.seek(0.1);
    check(wait_frame(&mut player)?, true)?;
    player.set_playing(true);
    let start = Instant::now();
    while player.playing() && start.elapsed() < Duration::from_secs(4) {
        player.poll()?;
        sleep(Duration::from_millis(8));
    }
    player.poll()?;
    let (converted, skipped) = player.conversion_counts();
    if player.playing() || start.elapsed() < Duration::from_secs(1) || skipped == 0 {
        return Err("MP4+AAC playback".into());
    }
    drop(player);
    report.push_str(&format!(
        "; Windows MP4+AAC seek OK, {converted} conversions, {skipped} skipped"
    ));

    for (name, label) in [("preview7.webm", "WebM"), ("preview7-opus.webm", "Opus")] {
        let legacy = dir.join(name);
        if !legacy.exists() {
            continue;
        }
        let mut player = open_document(&legacy)?;
        let limited = name == "preview7-opus.webm";
        if limited {
            player.set_max_fps(18);
        }
        report.push_str(&format!("; Preview 7 {label} {:.3}s", player.duration()));
        if !(2.5..3.5).contains(&player.duration()) {
            return Err("WebM duration".into());
        }
        check(wait_frame(&mut player)?, true)?;
        report.push_str(" first");
        player.set_playing(false);
        player.seek(2.4);
        let frame = wait_frame(&mut player)?;
        report.push_str(&format!(" forward {:.3}", player.position()));
        check(frame, false)?;
        player.seek(0.25);
        check(wait_frame(&mut player)?, true)?;
        report.push_str(&format!(" seek OK {:.3}", player.position()));
        player.set_playing(true);
        let start = Instant::now();
        let mut count = 0;
        while player.playing() && start.elapsed() < Duration::from_secs(5) {
            if player.poll()?.is_some() {
                count += 1;
            }
            sleep(Duration::from_millis(6));
        }
        player.poll()?;
        let (_, skipped) = player.conversion_counts();
        report.push_str(&format!(
            " {count} in {}ms, {skipped} skipped",
            start.elapsed().as_millis()
        ));
        if player.playing()
            || count < 30
            || start.elapsed() < Duration::from_secs(1)
            || limited != (skipped > 0)
        {
            return Err("WebM playback".into());
        }
        player.seek(player.duration());
        check(wait_frame(&mut player)?, false)?;
        player.seek(0.);
        check(wait_frame(&mut player)?, true)?;
        report.push_str(" end/home");
    }
    Ok(())
}
