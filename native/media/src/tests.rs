use crate::{
    Frame, MIN_TAKE_BYTES, Player, Recorder, TAKE_LIMIT, copy_take, decode_image, decode_into,
    save_jpeg,
};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub struct Fixture(pub PathBuf);

impl Fixture {
    pub fn new(name: &str) -> Self {
        let dir =
            std::env::var_os("LUMA_MEDIA_FIXTURES").map_or_else(std::env::temp_dir, PathBuf::from);
        let path = dir.join(format!("luma-{}-{name}", std::process::id()));
        assert!(!path.exists());
        Self(path)
    }

    pub fn size(&self) -> u64 {
        fs::metadata(&self.0).unwrap().len()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if std::env::var_os("LUMA_MEDIA_FIXTURES").is_none() {
            let _ = fs::remove_file(&self.0);
        }
    }
}

pub fn pattern(width: u32, height: u32, first: bool) -> Vec<u8> {
    let mut rgba = Vec::new();
    for y in 0..height {
        let color = if (y < height / 2) == first {
            [205, 40, 10, 255]
        } else {
            [15, 50, 222, 255]
        };
        for _ in 0..width {
            rgba.extend_from_slice(&color);
        }
    }
    rgba
}

fn check_pattern(frame: &Frame, first: bool) {
    let p = ((frame.width * frame.height / 4) + frame.width / 2) as usize * 4;
    let q = p + (frame.width * frame.height * 2) as usize;
    let (a, b) = if first { (p, q) } else { (q, p) };
    let red = &frame.rgba[a..a + 4];
    let blue = &frame.rgba[b..b + 4];
    println!("red {red:?} · blue {blue:?}");
    assert!(red[0] > 170 && red[1] < 75 && red[2] < 50 && red[3] == 255);
    assert!(blue[0] < 60 && blue[1] < 85 && blue[2] > 180 && blue[3] == 255);
}

fn wait_frame(player: &mut Player) -> Frame {
    let start = Instant::now();
    loop {
        if let Some(frame) = player.poll().unwrap() {
            return frame;
        }
        assert!(start.elapsed() < Duration::from_secs(3), "no frame");
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub fn check_player(path: &Path) {
    let mut player = Player::open(path).unwrap();
    println!("duration {}", player.duration());
    assert!((1.90..2.10).contains(&player.duration()));
    assert!(player.playing());
    player.set_playing(false);
    check_pattern(&wait_frame(&mut player), true);
    player.seek(1.50);
    check_pattern(&wait_frame(&mut player), false);
    assert!((1.48..1.52).contains(&player.position()));
    assert!(!player.playing());
    player.seek(0.10);
    player.seek(1.25);
    player.seek(-1.0);
    check_pattern(&wait_frame(&mut player), true);
    player.seek(99.0);
    check_pattern(&wait_frame(&mut player), false);
    player.set_playing(true);
    check_pattern(&wait_frame(&mut player), true);
}

#[test]
fn jpeg_direct_destination_and_export() {
    let file = Fixture::new("still.jpg");
    let copy = Fixture::new("copy.jpg");
    let rgba = pattern(320, 192, true);
    save_jpeg(&file.0, 320, 192, &rgba).unwrap();
    let bytes = fs::read(&file.0).unwrap();
    assert!(bytes.starts_with(&[255, 216, 255]));
    let decoded = decode_image(&bytes).unwrap();
    check_pattern(&decoded, true);
    let mut dst = vec![0; rgba.len()];
    assert!(decode_into(&bytes, 192, 320, &mut dst).is_err());
    assert!(dst.iter().all(|&b| b == 0));
    decode_into(&bytes, 320, 192, &mut dst).unwrap();
    assert_eq!(decoded.rgba, dst);
    assert!(save_jpeg(&file.0, 320, 192, &rgba).is_err());
    copy_take(&file.0, &copy.0).unwrap();
    assert!(copy_take(&file.0, &copy.0).is_err());
    assert_eq!(fs::read(&copy.0).unwrap(), bytes);
}

#[test]
fn interrupted_recording_finalizes_and_reopens() {
    let file = Fixture::new("drop.mp4");
    let mut recorder = Recorder::start(&file.0, 320, 192, 25, false).unwrap();
    let rgba = pattern(320, 192, true);
    let shared = std::sync::Arc::new(Frame {
        width: 320,
        height: 192,
        rgba: rgba.clone(),
    });
    assert!(recorder.push_frame(shared.clone()).unwrap());
    let wrong = std::sync::Arc::new(Frame {
        width: 192,
        height: 320,
        rgba: rgba.clone(),
    });
    assert!(recorder.push_frame(wrong).is_err());
    assert!(!recorder.push(&rgba).unwrap());
    assert!(recorder.push(&rgba[..rgba.len() - 1]).is_err());
    std::thread::sleep(Duration::from_millis(50));
    assert!(recorder.push(&rgba).unwrap());
    drop(recorder);
    assert_eq!(std::sync::Arc::strong_count(&shared), 1);
    assert!(file.size() > 100);
    let mut player = Player::open(&file.0).unwrap();
    check_pattern(&wait_frame(&mut player), true);
}

#[test]
fn player_wakes_once_per_unread_update_including_paused_seek_and_eof() {
    let file = Fixture::new("wake.mp4");
    let mut recorder = Recorder::start(&file.0, 320, 192, 25, false).unwrap();
    assert!(recorder.push(&pattern(320, 192, true)).unwrap());
    recorder.finish().unwrap();
    let mut player = Player::open_paused(&file.0).unwrap();
    let (send, wakes) = std::sync::mpsc::channel();
    player.set_wakeup(move || send.send(()).unwrap());
    assert!(wakes.try_recv().is_ok());
    check_pattern(&player.poll().unwrap().unwrap(), true);
    player.seek(0.);
    wakes.recv_timeout(Duration::from_secs(3)).unwrap();
    check_pattern(&player.poll().unwrap().unwrap(), true);
    player.set_playing(true);
    assert!(wakes.try_recv().is_ok());
    player.poll().unwrap();
    while player.playing() {
        wakes
            .recv_timeout(Duration::from_secs(3))
            .expect("missing EOF");
        player.poll().unwrap();
    }
    assert!(!player.playing());
}

#[test]
fn canonical_windows_paths_round_trip() {
    for padding in [0, 224, 225] {
        let file = Fixture::new(&format!("Файл #{}.mp4", "x".repeat(padding)));
        let parent = fs::canonicalize(file.0.parent().unwrap()).unwrap();
        let path = parent.join(file.0.file_name().unwrap());
        let output = if padding == 224 { &file.0 } else { &path };
        let mut recorder = Recorder::start(output, 320, 192, 25, false).unwrap();
        assert!(recorder.push(&pattern(320, 192, true)).unwrap());
        assert_eq!(recorder.finish().unwrap(), file.size());
        let canonical = fs::canonicalize(&file.0).unwrap();
        for saved in [&canonical, &file.0] {
            let mut player = Player::open_paused(saved).unwrap();
            check_pattern(&player.poll().unwrap().unwrap(), true);
        }
    }
}

#[test]
fn fail_closed_without_frames() {
    let file = Fixture::new("empty.mp4");
    assert!(Recorder::start(&file.0, 319, 192, 25, false).is_err());
    assert!(!file.0.exists());
    let recorder = Recorder::start(&file.0, 320, 192, 25, false).unwrap();
    assert!(recorder.finish().is_err());
    assert!(!file.0.exists());
    fs::write(&file.0, b"sentinel").unwrap();
    assert!(Recorder::start(&file.0, 320, 192, 25, false).is_err());
    assert_eq!(fs::read(&file.0).unwrap(), b"sentinel");
    assert!(Player::open(&file.0).is_err());
    assert!(Player::open_paused(&file.0).is_err());
}

#[test]
fn limited_recording_refuses_insufficient_space_and_existing_outputs() {
    let file = Fixture::new("budget.mp4");
    let start = |available| Recorder::start_limited(&file.0, 320, 192, 30, false, available);
    for available in [0, MIN_TAKE_BYTES - 1] {
        assert!(start(available).is_err());
        assert!(!file.0.exists());
    }
    fs::write(&file.0, b"sentinel").unwrap();
    for available in [MIN_TAKE_BYTES, TAKE_LIMIT, u64::MAX] {
        assert!(start(available).is_err());
        assert_eq!(fs::read(&file.0).unwrap(), b"sentinel");
    }
}

#[test]
fn limited_recording_auto_stops_with_playable_final_frame() {
    let file = Fixture::new("limited.mp4");
    let mut recorder =
        Recorder::start_limited(&file.0, 320, 192, 30, false, MIN_TAKE_BYTES).unwrap();
    let mut rgba = pattern(320, 192, true);
    assert!(recorder.push(&rgba).unwrap());
    let mut state = 0x1aba_f00du32;
    let start = Instant::now();
    while !recorder.finished() {
        assert!(start.elapsed() < Duration::from_secs(20), "budget ignored");
        // A static image compresses too well to exercise the size limit.
        for pixel in rgba.as_chunks_mut::<4>().0 {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            pixel[..3].copy_from_slice(&state.to_le_bytes()[1..]);
        }
        std::thread::sleep(Duration::from_millis(32));
        if recorder.push(&rgba).is_err() {
            break; // Encoder may have just auto-stopped.
        }
    }
    let size = recorder.finish().unwrap();
    assert_eq!(size, file.size());
    println!("budget {MIN_TAKE_BYTES}, finalized {size} bytes");
    assert!((MIN_TAKE_BYTES..4 * MIN_TAKE_BYTES).contains(&size));
    let mut player = Player::open_paused(&file.0).unwrap();
    check_pattern(&player.poll().unwrap().unwrap(), true);
    let end = player.duration();
    assert!(end > 0.);
    player.seek(end);
    let last = wait_frame(&mut player);
    assert_eq!((last.width, last.height), (320, 192));
    assert_eq!(file.size(), size);
}

#[test]
fn signal_loss_stops_the_worker_and_preserves_a_playable_partial() {
    let file = Fixture::new("lost.mp4");
    let mut recorder = Recorder::start(&file.0, 320, 192, 25, false).unwrap();
    let rgba = pattern(320, 192, true);
    for _ in 0..3 {
        recorder.push(&rgba).unwrap();
        std::thread::sleep(Duration::from_millis(45));
    }
    let start = Instant::now();
    while !recorder.finished() {
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "lost input did not stop"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(recorder.finish().unwrap_err().contains("Сигнал пропал"));
    let mut player = Player::open_paused(&file.0).unwrap();
    assert!(!player.playing());
    check_pattern(&player.poll().unwrap().unwrap(), true);
    assert!(player.poll().unwrap().is_none());
    assert_eq!(player.position(), 0.);
    player.set_playing(true);
    check_pattern(&wait_frame(&mut player), true);
}

#[test]
fn reject_bad_sizes_and_incomplete_inputs() {
    for (w, h) in [(0, 0), (u32::MAX, 1), (8192, 8192), (1, u32::MAX)] {
        assert!(crate::frame_len(w, h).is_err());
    }
    assert!(decode_image(&[255, 216, 255, 0, 1]).is_err());
    assert!(decode_into(&[], 1, 1, &mut [0; 4]).is_err());
    assert!(crate::VideoInput::open("").is_err());
}
