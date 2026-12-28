use super::*;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

const JPEG: &[u8] = &[255, 216, 255, 23, 255, 217];
const PHOTO: u32 = photo::PHOTO;

fn string(buf: &mut Vec<u8>, value: &str) {
    buf.push((value.encode_utf16().count() + 1) as u8);
    buf.extend(value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
}

fn item(b: &mut Vec<u8>, code: u16, current: u32, values: &[u32]) {
    b.extend(code.to_le_bytes());
    b.extend([6, 0, 1, 1]);
    b.extend([0; 4]);
    b.extend(current.to_le_bytes());
    if values.is_empty() {
        b.push(0);
    } else {
        b.push(2);
        b.extend((values.len() as u16).to_le_bytes());
        for v in values {
            b.extend(v.to_le_bytes());
        }
    }
}

fn model(name: &str) -> Vec<u8> {
    let mut b = vec![0; 31];
    string(&mut b, "Sony");
    string(&mut b, name);
    b
}

#[test]
fn model_and_object_lengths_checked_before_get_object() {
    let valid = model("ZV-E10");
    for n in 0..valid.len() {
        assert!(properties::verify_model(&valid[..n]).is_err());
    }
    assert!(properties::verify_model(&model("ZV-E10M2")).is_err());
    properties::verify_model(&model(" zv-e10 ")).unwrap();
    let mut info = vec![0; 52];
    string(&mut info, "Файл.ARW");
    for size in [0_u32, 1 + (64 << 20), u32::MAX] {
        info[8..12].copy_from_slice(&size.to_le_bytes());
        assert!(properties::photo_info(&info).is_err());
    }
    info[8..12].copy_from_slice(&123_u32.to_le_bytes());
    for n in 0..info.len() {
        assert!(properties::photo_info(&info[..n]).is_err());
    }
    assert_eq!(
        properties::photo_info(&info).unwrap(),
        ("Файл.ARW".into(), 123)
    );
}

#[test]
fn property_versions_ranges_and_invalid_packets() {
    let mut old = 3u64.to_le_bytes().to_vec();
    item(&mut old, 0xd21e, 0xffffff, &[]);
    item(&mut old, 0xd226, 100, &[0xffffff, 100, 200]);
    item(&mut old, 0xd218, 91, &[]);
    let status = Status::parse(&old).unwrap();
    assert_eq!(status.battery, 91);
    assert_eq!(status.settings["iso"].value, 100);
    assert_eq!(status.writable("iso", 0xffffff).unwrap(), (0xd226, 4));
    let mut b = 6u64.to_le_bytes().to_vec();
    item(&mut b, 0xd226, 100, &[100]);
    item(&mut b, 0xd21e, 200, &[0xffffff, 100, 200]);
    b.extend([1, 0, 200, 0, 0, 0]);
    item(&mut b, 0xd20d, 65586, &[65586]);
    b.extend([0, 0]);
    b.extend([0x78, 0xd2, 0xff, 0xff, 0, 1, 0]);
    let url = "http://192.168.122.1:60152/liveviewstream?%21";
    string(&mut b, url);
    b.push(0);
    b.extend([0xe4, 0xd2, 6, 0, 0x82, 1, 0, 0, 0, 0, 1]);
    b.extend([0x10, 0x50, 3, 0, 1, 1, 0, 0, 0, 0, 1]);
    for value in [-300_i16, 300, 300] {
        b.extend(value.to_le_bytes());
    }
    let status = Status::parse(&b).unwrap();
    assert_eq!(status.settings["ev"].choices, [-300, 0, 300]);
    assert_eq!(status.writable("ev", -300).unwrap(), (0x5010, 2));
    assert_eq!(status.writable("iso", 200).unwrap(), (0xd21e, 4));
    assert!(status.writable("iso", 100).is_err());
    assert!(status.settings["shutter"].choices.is_empty());
    assert_eq!(status.url.as_deref(), Some(url));
    for n in 0..b.len() {
        assert!(Status::parse(&b[..n]).is_err());
    }
    b.push(0);
    assert!(Status::parse(&b).is_err());
    let mut duplicate = 2u64.to_le_bytes().to_vec();
    for _ in 0..2 {
        item(&mut duplicate, 0xd218, 5, &[]);
    }
    assert!(Status::parse(&duplicate).is_err());
    let mut malformed = 1u64.to_le_bytes().to_vec();
    malformed.extend([0x01, 0xd2, 0x0a, 0x40, 0, 1, 255, 255, 255, 255]);
    assert!(Status::parse(&malformed).is_err());
}

#[derive(Default)]
struct State {
    model: &'static str,
    dest: u32,
    shots: u32,
    rec: u32,
    ready: u32,
    frame_error: u16,
    status_count: usize,
    fallback: usize,
    busy: usize,
    phase: Vec<u32>,
    writes: Vec<(u16, u32, i32, usize)>,
    pause_status: bool,
    pause_after: usize,
    cancel_after: usize,
    fail_press: bool,
    fail_io: bool,
    suspend_after_read: bool,
    info_error: u16,
    info_count: usize,
    consumed: usize,
    files: VecDeque<(&'static str, Vec<u8>)>,
    detached: bool,
}

struct Rig {
    state: Rc<RefCell<State>>,
    cancel: Cancel,
    buffer: Vec<u8>,
}

impl Rig {
    fn open(cancel: &Cancel) -> (Camera, Rc<RefCell<State>>) {
        let state = Rc::new(RefCell::new(State {
            model: "ZV-E10",
            dest: 0x11,
            shots: 42,
            ..State::default()
        }));
        let rig = Rig {
            state: state.clone(),
            cancel: cancel.clone(),
            buffer: Vec::new(),
        };
        let camera = Camera::connect(rig, cancel.clone()).unwrap();
        (camera, state)
    }
}

impl Transport for Rig {
    fn call(&mut self, op: u16, out: Option<&[u8]>, params: &[u32]) -> Result<&[u8]> {
        self.buffer.clear();
        let mut s = self.state.borrow_mut();
        match op {
            0x1001 => self.buffer = model(s.model),
            0x1002 => assert_eq!(params, &[1]),
            0x1003 => s.detached = true,
            0x9201 | 0x9202 => s.phase.push(params[0]),
            0x9209 => {
                if !params.is_empty() {
                    assert_eq!(params, &[0, 0]);
                    s.fallback += 1;
                    return Err(Error::Ptp(0x201d));
                }
                if s.busy != 0 {
                    s.busy -= 1;
                    return Err(Error::Ptp(0x2019));
                }
                s.status_count += 1;
                self.buffer.extend(8u64.to_le_bytes());
                for (code, v) in [
                    (0xd222, s.dest),
                    (0xd249, s.shots),
                    (0xd21d, s.rec),
                    (0xd284, 1),
                    (0xd215, s.ready),
                ] {
                    item(&mut self.buffer, code, v, &[]);
                }
                item(&mut self.buffer, 0xd21e, 200, &[100, 200]);
                self.buffer.extend([0x10, 0x50, 3, 0, 1, 1, 0, 0, 0, 0, 1]);
                for value in [-300_i16, 300, 300] {
                    self.buffer.extend(value.to_le_bytes());
                }
                self.buffer
                    .extend([0x6a, 0xd2, 2, 0, 1, 1, 0, 2, 2, 2, 0, 1, 2]);
                if s.pause_status {
                    self.cancel.visible(false);
                    self.cancel.visible(true);
                }
            }
            0x9205 | 0x9207 => {
                let b = out.unwrap();
                let value = match b.len() {
                    1 => b[0] as i32,
                    2 => i16::from_le_bytes(b.try_into().unwrap()) as i32,
                    4 => i32::from_le_bytes(b.try_into().unwrap()),
                    _ => panic!("invalid write"),
                };
                s.writes.push((op, params[0], value, b.len()));
                if s.writes.len() == s.pause_after {
                    self.cancel.visible(false);
                }
                if s.writes.len() == s.cancel_after {
                    self.cancel.cancel();
                }
                if s.fail_io {
                    return Err(io::Error::other("dropped ACK").into());
                }
                if s.fail_press && params[0] == 0xd2c2 && value == 2 {
                    return Err(Error::Ptp(0x2019));
                }
            }
            0x1008 => {
                assert_eq!(params, &[PHOTO]);
                s.info_count += 1;
                if s.info_error != 0 {
                    return Err(Error::Ptp(s.info_error));
                }
                let (name, file) = s.files.front().unwrap();
                self.buffer.resize(52, 0);
                self.buffer[8..12].copy_from_slice(&(file.len() as u32).to_le_bytes());
                string(&mut self.buffer, name);
            }
            _ => panic!("unexpected op {op:04x}"),
        }
        Ok(&self.buffer)
    }

    fn preview(&mut self) -> Result<Option<&mut [u8]>> {
        let code = self.state.borrow().frame_error;
        if code != 0 {
            return Err(Error::Ptp(code));
        }
        self.buffer = JPEG.to_vec();
        Ok(Some(&mut self.buffer))
    }

    fn read_photo(&mut self, dst: &mut [u8]) -> Result<()> {
        let mut s = self.state.borrow_mut();
        let (_, file) = s.files.pop_front().unwrap();
        dst.copy_from_slice(&file);
        s.ready -= 1;
        s.consumed += 1;
        if s.suspend_after_read {
            self.cancel.visible(false);
        }
        Ok(())
    }
}

#[test]
fn recorded_commands_use_exact_types_and_do_not_replay() {
    let token = Cancel::default();
    let (mut camera, state) = Rig::open(&token);
    assert_eq!(state.borrow().phase, [1, 2, 300, 3]);
    for text in [
        "mf:-8",
        "zoom:2",
        "tap:640:479",
        "tap:0:-1",
        "tap:0:1:",
        "zoom:1:0",
        "mf:1:",
        "set:iso:100:",
        "set:iso:NaN",
        "format",
        "0x100B",
        "start:",
        "photo:",
    ] {
        assert!(text.parse::<Command>().is_err(), "{text}");
    }
    for text in [
        "stop",
        "set:iso:16777215",
        "set:ev:-200",
        "set:0xD2CA:1",
        "set:iso:-1",
        "set:ev:65536",
    ] {
        assert!(camera.command(token.queue(text.parse().unwrap())).is_err());
    }
    for (dest, shots, rec) in [(1, 5, 0), (0x10, 0, 0), (0x11, u32::MAX, 0), (0x11, 6, 1)] {
        {
            let mut s = state.borrow_mut();
            s.dest = dest;
            s.shots = shots;
            s.rec = rec;
        }
        for command in [Command::Photo, Command::CardPhoto, Command::TetherPhoto] {
            assert!(camera.command(token.queue(command)).is_err());
        }
    }
    assert!(camera.command(token.queue(Command::Start)).is_err());
    assert!(state.borrow().writes.is_empty());
    camera.command(token.queue(Command::Stop)).unwrap();
    state.borrow_mut().rec = 0;
    for text in [
        "start",
        "mf:-2",
        "tap:639:479",
        "zoom:1",
        "set:quality:1",
        "set:iso:100",
        "set:ev:-300",
        "photo",
        "af",
        "cancel",
    ] {
        camera.command(token.queue(text.parse().unwrap())).unwrap();
    }
    assert_eq!(state.borrow().fallback, 1);
    assert_eq!(
        state.borrow().writes,
        [
            (0x9207, 0xd2c8, 1, 2),
            (0x9207, 0xd2c8, 2, 2),
            (0x9207, 0xd2d1, -2, 2),
            (0x9207, 0xd2e4, 639 << 16 | 479, 4),
            (0x9207, 0xd2dd, 1, 2),
            (0x9207, 0xd2dd, 0, 2),
            (0x9205, 0xd26a, 1, 1),
            (0x9205, 0xd21e, 100, 4),
            (0x9205, 0x5010, -300, 2),
            (0x9207, 0xd2c1, 2, 2),
            (0x9207, 0xd2c2, 2, 2),
            (0x9207, 0xd2c2, 1, 2),
            (0x9207, 0xd2c1, 1, 2),
            (0x9207, 0xd2c1, 2, 2),
            (0x9207, 0xd2c1, 1, 2),
            (0x9207, 0xd2e5, 2, 2),
            (0x9207, 0xd2e5, 1, 2),
        ]
    );
    drop(camera);
    assert!(state.borrow().detached && token.is_cancelled());
}

#[test]
fn studio_rechecks_the_requested_destination_before_half_press() {
    let token = Cancel::default();
    let (mut camera, state) = Rig::open(&token);
    for (old, new, command) in [
        (0x10, 0x11, Command::CardPhoto),
        (0x11, 0x10, Command::TetherPhoto),
        (0x10, 1, Command::CardPhoto),
        (0x11, 1, Command::TetherPhoto),
    ] {
        state.borrow_mut().dest = old;
        camera.refresh().unwrap();
        let queued = token.queue(command);
        state.borrow_mut().dest = new;
        assert!(matches!(camera.command(queued), Err(Error::Rejected(_))));
        assert_eq!(camera.status().dest, new as i64);
        assert!(state.borrow().writes.is_empty());
    }
    for (dest, command) in [
        (0x10, Command::CardPhoto),
        (0x11, Command::TetherPhoto),
        (0x10, Command::Photo),
    ] {
        state.borrow_mut().dest = dest;
        camera.command(token.queue(command)).unwrap();
        assert_eq!(state.borrow().writes.len(), 4);
        state.borrow_mut().writes.clear();
    }
}

#[test]
fn no_stale_controls_after_pairing_resume_or_inflight_status() {
    let token = Cancel::default();
    let queued = token.queue(Command::Photo);
    let (mut camera, state) = Rig::open(&token);
    assert!(camera.command(queued).is_err());
    assert!(
        camera
            .command(Cancel::default().queue(Command::Start))
            .is_err()
    );
    let queued = token.queue(Command::Af);
    token.visible(false);
    assert!(camera.preview().unwrap().is_none());
    assert!(camera.take_photo_file().unwrap().is_none());
    assert!(camera.command(token.queue(Command::Mf(1))).is_err());
    token.visible(true);
    assert!(camera.command(queued).is_err());
    state.borrow_mut().pause_status = true;
    for text in ["start", "stop", "photo", "set:iso:100"] {
        state.borrow_mut().rec = u32::from(text == "stop");
        assert!(camera.command(token.queue(text.parse().unwrap())).is_err());
    }
    assert!(state.borrow().writes.is_empty());
    camera.command(token.queue(Command::Mf(1))).unwrap();
    assert_eq!(state.borrow().writes.len(), 1);
}

#[test]
fn shutter_releases_both_buttons_on_pause_and_ptp_rejection() {
    for pressed in [1, 2, 0] {
        let token = Cancel::default();
        let (mut camera, state) = Rig::open(&token);
        state.borrow_mut().pause_after = pressed;
        state.borrow_mut().fail_press = pressed == 0;
        assert_eq!(
            camera.command(token.queue(Command::Photo)).is_ok(),
            pressed == 2
        );
        let buttons = state
            .borrow()
            .writes
            .iter()
            .map(|w| (w.1, w.2))
            .collect::<Vec<_>>();
        let mut expected = vec![(0xd2c1, 2)];
        if pressed != 1 {
            expected.extend([(0xd2c2, 2), (0xd2c2, 1)]);
        }
        expected.push((0xd2c1, 1));
        assert_eq!(buttons, expected);
    }
}

#[test]
fn ambiguous_write_and_five_frame_failures_are_terminal() {
    let cancel = Cancel::default();
    let (mut camera, state) = Rig::open(&cancel);
    state.borrow_mut().fail_io = true;
    assert!(
        camera
            .command(cancel.queue(Command::Photo))
            .unwrap_err()
            .is_terminal()
    );
    assert!(camera.command(cancel.queue(Command::Photo)).is_err());
    assert_eq!(state.borrow().writes.len(), 1);
    let (mut camera, state) = Rig::open(&Cancel::default());
    for code in [0x200f, 0x2019] {
        state.borrow_mut().frame_error = code;
        for _ in 0..10 {
            assert!(camera.preview().unwrap().is_none());
        }
    }
    state.borrow_mut().frame_error = 0;
    assert_eq!(camera.preview().unwrap().unwrap(), JPEG);
    state.borrow_mut().frame_error = 0x2002;
    for _ in 0..4 {
        assert!(camera.preview().unwrap().is_none());
    }
    assert!(camera.preview().unwrap_err().is_terminal());
    assert!(camera.refresh().is_err());
}

#[test]
fn disconnect_during_half_press_releases_af_and_never_opens_shutter() {
    let token = Cancel::default();
    let (mut camera, state) = Rig::open(&token);
    state.borrow_mut().cancel_after = 1;
    assert!(matches!(
        camera.command(token.queue(Command::Photo)),
        Err(Error::Cancelled)
    ));
    assert_eq!(
        state.borrow().writes,
        [(0x9207, 0xd2c1, 2, 2), (0x9207, 0xd2c1, 1, 2)]
    );
}

#[test]
fn photo_queue_requires_ready_count_and_single_writer_lease() {
    let (mut camera, state) = Rig::open(&Cancel::default());
    for ready in [0, 1, 2, 0x8000, 0xffff] {
        state.borrow_mut().ready = ready;
        assert!(camera.take_photo_file().unwrap().is_none());
    }
    state.borrow_mut().ready = 0x8002;
    for dest in [0, 1, 0x10] {
        state.borrow_mut().dest = dest;
        assert!(camera.take_photo_file().unwrap().is_none());
    }
    assert_eq!(state.borrow().info_count, 0);
    state.borrow_mut().dest = 0x11;
    for code in [0x2009, 0x2019] {
        state.borrow_mut().info_error = code;
        assert!(camera.take_photo_file().unwrap().is_none());
    }
    state.borrow_mut().info_error = 0;
    state.borrow_mut().files.extend([
        ("DSC00123.ARW", vec![42; 1 << 20]),
        ("DSC00123.JPG", JPEG.to_vec()),
    ]);
    let first = camera.take_photo_file().unwrap().unwrap();
    assert_eq!(first.name, "DSC00123.ARW");
    assert_eq!(first.connection, camera.connection());
    assert_eq!(first.bytes.len(), 1 << 20);
    assert!(camera.take_photo_file().unwrap().is_none());
    assert_eq!(state.borrow().consumed, 1);
    assert_eq!(camera.preview().unwrap().unwrap(), JPEG);
    assert!(first.bytes.iter().all(|&b| b == 42));
    let ptr = first.bytes.as_ptr();
    drop(first);
    state.borrow_mut().suspend_after_read = true;
    let second = camera.take_photo_file().unwrap().unwrap();
    assert_eq!(second.bytes.as_ptr(), ptr);
    assert_eq!(state.borrow().consumed, 2);
    assert!(camera.preview().unwrap().is_none());
    drop(camera);
    thread::spawn(move || {
        assert_eq!(second.bytes.as_ref(), JPEG);
    })
    .join()
    .unwrap();
}

#[test]
fn desktop_background_accepts_pairs_but_no_controls_or_preview() {
    let token = Cancel::default();
    let (mut camera, state) = Rig::open(&token);
    let stale = token.queue(Command::Photo);
    token.background_tether();
    token.background_tether();
    assert!(camera.preview().unwrap().is_none());
    assert!(camera.command(stale).is_err());
    assert!(camera.command(token.queue(Command::Start)).is_err());
    let before = state.borrow().status_count;
    assert_eq!(camera.refresh().unwrap().photos, 42);
    assert_eq!(state.borrow().status_count, before);
    state.borrow_mut().ready = 0x8002;
    state
        .borrow_mut()
        .files
        .extend([("F.JPG", JPEG.to_vec()), ("F.ARW", vec![42; 17])]);
    assert_eq!(camera.take_photo_file().unwrap().unwrap().name, "F.JPG");
    token.visible(false);
    assert!(camera.take_photo_file().unwrap().is_none());
    assert_eq!(state.borrow().consumed, 1);
    token.background_tether();
    assert_eq!(camera.take_photo_file().unwrap().unwrap().name, "F.ARW");
    assert_eq!(state.borrow().consumed, 2);
    let stale = token.queue(Command::Mf(-1));
    token.visible(true);
    assert!(camera.command(stale).is_err());
    assert!(state.borrow().writes.is_empty());
    assert_eq!(camera.preview().unwrap().unwrap(), JPEG);
    camera.command(token.queue(Command::Mf(-1))).unwrap();
    assert_eq!(state.borrow().writes.len(), 1);
}

#[test]
fn handshake_retries_only_busy_status_and_rejects_wrong_body() {
    for name in ["ZV-E10M2", "ZV-E10"] {
        let cancel = Cancel::default();
        let state = Rc::new(RefCell::new(State {
            model: name,
            busy: 1,
            ..State::default()
        }));
        let rig = Rig {
            state: state.clone(),
            cancel: cancel.clone(),
            buffer: Vec::new(),
        };
        let result = Camera::connect(rig, cancel);
        assert_eq!(result.is_ok(), name == "ZV-E10");
        drop(result);
        let s = state.borrow();
        assert_eq!(s.phase, [1, 2, 300, 3]);
        assert_eq!(s.fallback, usize::from(name == "ZV-E10"));
        assert_eq!(s.status_count, usize::from(name == "ZV-E10"));
        assert!(s.detached && s.writes.is_empty());
    }
}

#[test]
fn lease_released_on_busy_or_failed_transfer_and_preserves_wia_prefix() {
    let photos = photo::PhotoPool::default();
    for size in [0, 1 + (64 << 20)] {
        assert!(
            photos
                .receive(size, 30, |_| panic!("invalid transfer"))
                .is_err()
        );
    }
    assert!(matches!(
        photos.receive(64, 30, |_| Err(Error::Ptp(0x2019))),
        Err(Error::Ptp(0x2019))
    ));
    let bytes = photos
        .receive(6, 30, |dst| {
            assert_eq!(dst.len(), 36);
            dst[..30].fill(42);
            dst[30..].copy_from_slice(JPEG);
            Ok(())
        })
        .unwrap();
    assert!(
        photos
            .receive(6, 30, |_| panic!("overwrote pending file"))
            .is_err()
    );
    drop(photos);
    assert_eq!(&*bytes, JPEG);
}

#[test]
fn jpeg_between_raws_never_exposes_or_rezeros_the_raw_tail() {
    let pool = photo::PhotoPool::default();
    for header in [0, 30] {
        let raw = pool
            .receive(1 << 20, header, |dst| {
                dst.fill(43);
                Ok(())
            })
            .unwrap();
        let ptr = raw.as_ptr();
        drop(raw);
        let jpg = pool
            .receive(JPEG.len(), header, |dst| {
                assert_eq!(dst.len(), header + JPEG.len());
                dst[header..].copy_from_slice(JPEG);
                Ok(())
            })
            .unwrap();
        assert_eq!(jpg.as_ref(), JPEG);
        drop(jpg);
        let raw = pool
            .receive(1 << 20, header, |dst| {
                assert_eq!(dst.last(), Some(&43));
                dst.fill(71);
                Ok(())
            })
            .unwrap();
        assert_eq!(raw.as_ptr(), ptr);
        assert_eq!(raw.len(), 1 << 20);
        assert!(raw.iter().all(|&b| b == 71));
    }
}
