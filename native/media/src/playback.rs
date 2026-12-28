//! Timed playback and opt-in camera capture. Keep at most one unconsumed frame.
use crate::{Frame, Result, platform};
use std::{
    path::Path,
    sync::{Arc, Condvar, Mutex, MutexGuard, mpsc},
    thread::{self, JoinHandle},
    time::Duration,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDevice {
    pub id: String,
    pub name: String,
}

pub(crate) struct Tick {
    pub frame: Option<Frame>,
    pub position: f64,
    pub ended: bool,
    pub delay: Option<Duration>,
}

/// Pace RGBA conversion, not the decoder or its audio clock. Use source
/// timestamps so late decoder callbacks don't turn 30 → 30 into 30 → 15.
#[derive(Default)]
pub(crate) struct Conversion {
    fps: u64,
    previous: u64,
    // Time to the consumer's next deadline in µs × fps. One period always
    // costs 1_000_000, so fractional frame times never accumulate rounding.
    remaining: u64,
    counts: (u64, u64),
}

impl Conversion {
    fn configure(&mut self, fps: u32, reset: bool) {
        if self.fps != u64::from(fps) || reset {
            self.fps = fps.into();
            self.remaining = 0;
        }
    }

    pub fn accept(&mut self, pts_us: u64, force: bool) -> bool {
        if self.fps != 0 {
            const PERIOD: u64 = 1_000_000;
            let delta = pts_us
                .saturating_sub(self.previous)
                .saturating_mul(self.fps);
            self.previous = pts_us;
            if force || self.remaining == 0 || delta == 0 || delta >= self.remaining + PERIOD {
                self.remaining = PERIOD;
            } else {
                // Keep the last frame before the deadline. Skip only if a
                // second equal PTS step would still be on time, allowing 1 µs
                // for integer timestamps. A discontinuity resets above.
                if delta < self.remaining && 2 * delta <= self.remaining + self.fps {
                    self.remaining -= delta;
                    self.counts.1 += 1;
                    return false;
                }
                self.remaining = self.remaining + PERIOD - delta;
            }
        }
        self.counts.0 += 1;
        true
    }
}

#[derive(Default, PartialEq, Eq)]
enum Capture {
    #[default]
    Start,
    Active,
    Paused,
}

#[derive(Default)]
struct State {
    frame: Option<Frame>,
    error: Option<String>,
    stopped: bool,
    playing: bool,
    seek: Option<f64>,
    position: f64,
    duration: f64,
    capture: Capture,
    wakeup: Option<Arc<dyn Fn() + Send + Sync>>,
    unread: bool,
    max_fps: u32,
    counts: (u64, u64),
}

#[derive(Default)]
struct Mailbox {
    state: Mutex<State>,
    wake: Condvar,
    #[cfg(windows)]
    clock: std::sync::OnceLock<Option<crate::clock::Clock>>,
}

impl Mailbox {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn signal(&self) {
        #[cfg(windows)]
        if let Some(Some(clock)) = self.clock.get() {
            clock.wake();
        }
        self.wake.notify_one();
    }

    fn wait_frame(&self, s: MutexGuard<'_, State>, delay: Duration) {
        #[cfg(windows)]
        if let Some(clock) = self.clock.get_or_init(crate::clock::Clock::new) {
            // Auto-reset retains a signal arriving between unlock and wait.
            drop(s);
            clock.wait_timeout(delay);
            return;
        }
        drop(self.wake.wait_timeout(s, delay));
    }

    // At most one outstanding notification, even if a slow display skips
    // many frames. Never call host code under the mailbox lock. Callers must
    // recheck control requests before waiting or making another driver call.
    fn publish<'a>(&'a self, mut s: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        if s.unread {
            return s;
        }
        s.unread = true;
        let Some(wakeup) = s.wakeup.clone() else {
            return s;
        };
        drop(s);
        wakeup();
        self.lock()
    }

    fn playback(
        &self,
        mut player: platform::Playback,
        autoplay: bool,
        ready: mpsc::SyncSender<()>,
    ) -> Result<()> {
        {
            let mut s = self.lock();
            s.playing = autoplay;
            s.duration = player.duration();
            if !autoplay {
                s.seek = Some(0.);
            }
        }
        let mut opening = !autoplay;
        if autoplay {
            let _ = ready.send(());
        }
        let mut running = false;
        let mut conversion = Conversion::default();
        loop {
            let (playing, seek) = {
                let mut s = self.lock();
                if s.stopped {
                    return Ok(());
                }
                conversion.configure(s.max_fps, s.seek.is_some() || running != s.playing);
                (s.playing, s.seek.take())
            };
            // Pause before a simultaneous scrub so a late pause can't cancel
            // the decoder's one-shot frame. A resume must still follow seek.
            if running && !playing {
                player.set_playing(false)?;
                running = false;
            }
            if let Some(position) = seek {
                player.seek(position)?;
            }
            if !running && playing {
                player.set_playing(true)?;
                running = true;
            }
            let tick = player.tick(&mut conversion)?;
            let mut s = self.lock();
            s.counts = conversion.counts;
            if s.stopped {
                return Ok(());
            }
            // A seek arriving during decode invalidates even a just-decoded frame.
            if s.seek.is_some() {
                continue;
            }
            let incoming = tick.frame.is_some();
            if incoming {
                s.frame = tick.frame;
            }
            s.position = tick.position;
            if opening {
                // Recovery callers need a decodable frame, not just a parsable
                // MP4 header. Never start the speaker clock in this path.
                if s.frame.is_some() {
                    opening = false;
                    let _ = ready.send(());
                } else if tick.ended || tick.delay.is_none() {
                    return Err("Не удалось прочитать первый кадр".into());
                }
            }
            if tick.ended && s.playing == playing {
                s.playing = false;
                running = false;
            }
            if incoming || tick.ended {
                s = self.publish(s);
            }
            if s.stopped || s.playing != running || s.seek.is_some() {
                continue;
            }
            match tick.delay {
                Some(d) if !d.is_zero() => {
                    self.wait_frame(s, d);
                }
                None => {
                    drop(self.wake.wait(s));
                }
                _ => {}
            }
        }
    }

    fn camera<C>(
        &self,
        ready: mpsc::SyncSender<()>,
        mut open: impl FnMut() -> Result<C>,
        mut read: impl FnMut(&mut C, &mut Conversion) -> Result<Option<Frame>>,
    ) -> Result<()> {
        let mut ready = Some(ready);
        let mut conversion = Conversion::default();
        loop {
            let mut s = self
                .wake
                .wait_while(self.lock(), |s| !s.stopped && s.capture == Capture::Paused)
                .unwrap_or_else(|e| e.into_inner());
            if s.stopped {
                return Ok(());
            }
            s.capture = Capture::Active;
            drop(s);

            // Opening, reading and releasing a device can block in the driver.
            // Keep them on this worker, always outside the UI's mailbox lock.
            let opened = open();
            {
                let s = self.lock();
                if s.stopped || s.capture != Capture::Active {
                    continue;
                }
                conversion.configure(s.max_fps, true);
            }
            let mut input = opened?;
            if let Some(ready) = ready.take() {
                let _ = ready.send(());
            }
            loop {
                let next = read(&mut input, &mut conversion);
                let mut s = self.lock();
                s.counts = conversion.counts;
                conversion.configure(s.max_fps, false);
                // A fast pause + resume leaves Start here, never Active.
                // Discard both the stale sample and any error from that read.
                if s.stopped || s.capture != Capture::Active {
                    break;
                }
                if let Some(frame) = next? {
                    s.frame = Some(frame);
                    s = self.publish(s);
                    if s.stopped || s.capture != Capture::Active {
                        break;
                    }
                }
            }
            // Drop the input before waiting. A suspended stream cannot keep
            // Camera2 or Media Foundation capturing into a driver-side queue.
        }
    }
}

struct Reader {
    shared: Arc<Mailbox>,
    worker: Option<JoinHandle<()>>,
    closed: mpsc::Receiver<()>,
}

impl Reader {
    fn spawn(
        run: impl FnOnce(&Mailbox, mpsc::SyncSender<()>) -> Result<()> + Send + 'static,
    ) -> Result<Self> {
        let shared = Arc::new(Mailbox::default());
        let mailbox = shared.clone();
        let (ready, opened) = mpsc::sync_channel(1);
        let (done, closed) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("luma-video".into())
            .spawn(move || {
                if let Err(error) = run(&mailbox, ready) {
                    let mut s = mailbox.lock();
                    s.playing = false;
                    s.error = Some(error);
                    if !s.stopped {
                        drop(mailbox.publish(s));
                    }
                }
                let _ = done.send(());
            })
            .map_err(|e| e.to_string())?;
        if opened.recv().is_err() {
            let _ = worker.join();
            return Err(shared
                .lock()
                .error
                .take()
                .unwrap_or_else(|| "Ошибка видеовхода".into()));
        }
        Ok(Self {
            shared,
            worker: Some(worker),
            closed,
        })
    }

    fn set_wakeup(&self, wakeup: impl Fn() + Send + Sync + 'static) {
        let wakeup = Arc::new(wakeup);
        let mut s = self.shared.lock();
        let old = s.wakeup.replace(wakeup.clone());
        let unread = s.unread;
        drop(s);
        drop(old);
        if unread {
            wakeup();
        }
    }

    fn poll(&self) -> Result<Option<Frame>> {
        let mut s = self.shared.lock();
        s.unread = false;
        if let Some(error) = &s.error {
            return Err(error.clone());
        }
        if self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            return Err("Видеовход остановлен".into());
        }
        Ok(s.frame.take())
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.shared.lock().stopped = true;
        self.shared.signal();
        // A driver stuck waiting for USB must not hang the UI. Its worker still
        // owns the device and will release it on return, without publishing more.
        if self.closed.recv_timeout(Duration::from_millis(250)).is_ok()
            && let Some(worker) = self.worker.take()
        {
            let _ = worker.join();
        }
    }
}

pub struct Player(Reader);

impl Player {
    /// Limit RGBA conversion before handoff. Zero (default) converts every frame.
    /// The first frame, paused seeks and the end of the clip remain visible.
    pub fn set_max_fps(&mut self, fps: u32) {
        self.0.shared.lock().max_fps = fps;
    }

    /// Frames converted and skipped by the conversion limit since opening.
    pub fn conversion_counts(&self) -> (u64, u64) {
        self.0.shared.lock().counts
    }

    /// Ask the host to poll when a frame, playback state, EOF or error arrives.
    /// Already unread data triggers the callback synchronously. Post a short,
    /// nonblocking notification. Further updates coalesce until poll().
    pub fn set_wakeup(&mut self, wakeup: impl Fn() + Send + Sync + 'static) {
        self.0.set_wakeup(wakeup);
    }

    pub fn open(path: &Path) -> Result<Self> {
        Self::start(path, true)
    }

    /// Validate a local take without starting playback or audio. Like open(),
    /// call off the UI thread. The first decoded frame is ready for poll().
    pub fn open_paused(path: &Path) -> Result<Self> {
        Self::start(path, false)
    }

    fn start(path: &Path, autoplay: bool) -> Result<Self> {
        if !path.is_file() {
            return Err("Видеофайл не найден".into());
        }
        let path = path.to_owned();
        Reader::spawn(move |mailbox, ready| {
            // Only recognized live WebM layouts need a temporary seek index.
            let indexed = crate::webm::index(&path);
            let player = match &indexed {
                Some(temp) => temp.player()?,
                None => platform::Playback::open(&path)?,
            };
            mailbox.playback(player, autoplay, ready)
        })
        .map(Self)
    }

    /// Open a complete seekable document supplied by Android's file picker.
    /// The caller duplicates the borrowed descriptor before leaving JNI.
    /// Never pass a pipe or an AssetFileDescriptor representing a subrange.
    #[cfg(target_os = "android")]
    pub fn open_fd_paused(fd: std::os::fd::OwnedFd) -> Result<Self> {
        use std::{fs::File, os::fd::AsFd};

        Reader::spawn(move |mailbox, ready| {
            // The file stays on this worker until after the decoder is dropped,
            // even if the UI stopped waiting during a blocking codec operation.
            let mut file = File::from(fd);
            let indexed = crate::webm::index_document(&mut file).map_err(|e| e.to_string())?;
            let player = if let Some(temp) = &indexed {
                temp.player()?
            } else {
                platform::Playback::open_fd(file.as_fd())?
            };
            mailbox.playback(player, false, ready)
        })
        .map(Self)
    }

    pub fn poll(&mut self) -> Result<Option<Frame>> {
        self.0.poll()
    }

    pub fn duration(&self) -> f64 {
        self.0.shared.lock().duration
    }

    pub fn position(&self) -> f64 {
        self.0.shared.lock().position
    }

    pub fn playing(&self) -> bool {
        self.0.shared.lock().playing
    }

    pub fn set_playing(&mut self, play: bool) {
        let mut s = self.0.shared.lock();
        if s.error.is_some() || s.playing == play {
            return;
        }
        if play && s.duration > 0.0 && s.position >= s.duration && s.seek.is_none() {
            s.position = 0.0;
            s.seek = Some(0.0);
            s.frame = None;
        }
        s.playing = play;
        self.0.shared.signal();
        drop(self.0.shared.publish(s));
    }

    pub fn seek(&mut self, seconds: f64) {
        if !seconds.is_finite() {
            return;
        }
        let mut s = self.0.shared.lock();
        let position = seconds.clamp(0.0, s.duration);
        s.frame = None;
        s.position = position;
        s.seek = Some(position);
        self.0.shared.signal();
    }
}

pub struct VideoInput(Reader);

impl VideoInput {
    /// Limit RGBA conversion without slowing the device. Zero disables the limit.
    pub fn set_max_fps(&mut self, fps: u32) {
        self.0.shared.lock().max_fps = fps;
    }

    /// Frames converted and skipped by the conversion limit since opening.
    pub fn conversion_counts(&self) -> (u64, u64) {
        self.0.shared.lock().counts
    }

    /// Like Player::set_wakeup, coalesce unread frames and errors until poll().
    pub fn set_wakeup(&mut self, wakeup: impl Fn() + Send + Sync + 'static) {
        self.0.set_wakeup(wakeup);
    }

    /// Enumerate descriptors only. No fallback to a default camera on failure.
    pub fn list() -> Result<Vec<InputDevice>> {
        platform::Camera::list()
    }

    pub fn open(id: &str) -> Result<Self> {
        if id.is_empty() || id.contains('\0') {
            return Err("Выбери видеовход".into());
        }
        let id = id.to_owned();
        Reader::spawn(move |mailbox, ready| {
            mailbox.camera(
                ready,
                || platform::Camera::open(&id),
                platform::Camera::frame,
            )
        })
        .map(Self)
    }

    /// Pause without waiting on the driver. Keep the displayed frame in the
    /// renderer. Resuming reopens only the selected ID, reporting failure via
    /// poll(). Calls that repeat the current state are harmless.
    pub fn set_paused(&mut self, paused: bool) {
        let mut s = self.0.shared.lock();
        if s.stopped || s.error.is_some() || (s.capture == Capture::Paused) == paused {
            return;
        }
        s.capture = if paused {
            Capture::Paused
        } else {
            Capture::Start
        };
        s.frame = None;
        self.0.shared.signal();
    }

    pub fn poll(&mut self) -> Result<Option<Frame>> {
        self.0.poll()
    }
}

#[cfg(test)]
mod input_tests {
    use super::*;
    use mpsc::RecvTimeoutError;

    #[test]
    fn conversion_follows_source_pts_and_reconfigures_without_drift() {
        for source in [18, 24, 25, 30, 50, 60, 120] {
            for fps in [0_u32, 18, 25, 30] {
                let mut gate = Conversion::default();
                let rate = if fps == 0 {
                    source
                } else {
                    source.min(fps.into())
                };
                for i in 0..source * 600 {
                    gate.configure(fps, false);
                    if gate.accept(i * 1_000_000 / source, false) {
                        // Exact last source frame at or before each deadline.
                        // Assert both phase and cadence, including at ties.
                        let deadline = gate.counts.0 - 1;
                        assert_eq!(i, deadline * source / rate, "{source} → {fps}");
                    }
                }
                assert_eq!(
                    gate.counts,
                    (rate * 600, (source - rate) * 600),
                    "{source} → {fps}"
                );
            }
        }
        let mut gate = Conversion::default();
        gate.configure(18, false);
        assert!(gate.accept(100_000, false));
        assert!(!gate.accept(110_000, false));
        assert!(gate.accept(120_000, true)); // Final sample.
        assert!(gate.accept(1_000, false)); // Rewind.
        gate.configure(18, true);
        assert!(gate.accept(2_000, false)); // Paused seek.
        gate.configure(0, false);
        assert!(gate.accept(3_000, false));
    }

    #[test]
    fn conversion_reanchors_after_discontinuities_and_never_plays_catchup() {
        let mut gate = Conversion::default();
        gate.configure(18, false);
        for start in [0, 3_600_000_000, u64::MAX - 200_000, 10_000] {
            let selected: Vec<_> = (0..=10)
                .map(|n| n * 1_000_000 / 60)
                .filter(|&t| gate.accept(start + t, false))
                .collect();
            assert_eq!(selected, [0, 50_000, 100_000, 166_666]);
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Event {
        Open(u8),
        Read(u8),
        Closed(u8),
    }
    use Event::*;

    struct Sensor(u8, mpsc::Sender<Event>);
    impl Drop for Sensor {
        fn drop(&mut self) {
            let _ = self.1.send(Closed(self.0));
        }
    }

    struct Driver {
        next: mpsc::Sender<Result<u8>>,
        events: mpsc::Receiver<Event>,
    }
    impl Driver {
        fn expect(&self, event: Event) {
            assert_eq!(self.events.recv_timeout(Duration::from_secs(2)), Ok(event));
        }

        fn stopped(&self) {
            assert_eq!(
                self.events.recv_timeout(Duration::from_secs(2)),
                Err(RecvTimeoutError::Disconnected)
            );
        }
    }

    // Each synthetic sample blocks until supplied by the test. No camera
    // descriptors, platform permissions, or hardware are accessed.
    fn synthetic(fail_resume: bool) -> (VideoInput, Driver) {
        let (tx, events) = mpsc::channel();
        let (next, samples) = mpsc::channel::<Result<u8>>();
        let mut session = 0;
        let reader = Reader::spawn(move |mailbox, ready| {
            mailbox.camera(
                ready,
                || {
                    session += 1;
                    tx.send(Open(session)).unwrap();
                    if session > 1 && fail_resume {
                        return Err("unplugged".into());
                    }
                    Ok(Sensor(session, tx.clone()))
                },
                |sensor, conversion| {
                    tx.send(Read(sensor.0)).unwrap();
                    let code = samples
                        .recv_timeout(Duration::from_secs(6))
                        .map_err(|e| e.to_string())??;
                    if !conversion.accept(u64::from(code) * 1_000, false) {
                        return Ok(None);
                    }
                    Ok(Some(Frame {
                        width: 1,
                        height: 1,
                        rgba: vec![code, 0, 0, 255],
                    }))
                },
            )
        })
        .unwrap();
        let driver = Driver { next, events };
        driver.expect(Open(1));
        driver.expect(Read(1));
        (VideoInput(reader), driver)
    }

    #[test]
    fn input_rate_limit_suppresses_only_conversion_and_resets_on_resume() {
        let (mut video, driver) = synthetic(false);
        video.set_max_fps(18);
        for code in [1, 2, 20, 40, 60] {
            driver.next.send(Ok(code)).unwrap();
            driver.expect(Read(1));
        }
        assert_eq!(video.conversion_counts(), (3, 2));
        assert_eq!(video.poll().unwrap().unwrap().rgba[0], 40);
        video.set_paused(true);
        driver.next.send(Ok(61)).unwrap();
        driver.expect(Closed(1));
        video.set_paused(false);
        driver.expect(Open(2));
        driver.expect(Read(2));
        driver.next.send(Ok(62)).unwrap();
        driver.expect(Read(2));
        assert_eq!(video.poll().unwrap().unwrap().rgba[0], 62);
        driver.next.send(Err("closed".into())).unwrap();
        driver.expect(Closed(2));
        driver.stopped();
    }

    #[test]
    fn late_wakeup_coalesces_frames_until_poll_and_reports_failure() {
        let (mut video, driver) = synthetic(false);
        driver.next.send(Ok(7)).unwrap();
        driver.expect(Read(1));
        let (send, wakes) = mpsc::channel();
        video.set_wakeup(move || send.send(()).unwrap());
        assert!(wakes.try_recv().is_ok()); // Already pending at registration.
        for value in 8..=20 {
            driver.next.send(Ok(value)).unwrap();
            driver.expect(Read(1));
        }
        assert_eq!(wakes.try_recv(), Err(mpsc::TryRecvError::Empty));
        assert_eq!(video.poll().unwrap().unwrap().rgba[0], 20);
        driver.next.send(Ok(21)).unwrap();
        driver.expect(Read(1));
        assert!(wakes.try_recv().is_ok());
        assert_eq!(video.poll().unwrap().unwrap().rgba[0], 21);
        driver.next.send(Err("disconnected".into())).unwrap();
        wakes.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(video.poll().err().as_deref(), Some("disconnected"));
        driver.expect(Closed(1));
        driver.stopped();
    }

    #[test]
    fn pause_releases_device_and_discards_queued_and_inflight_frames() {
        let (mut video, driver) = synthetic(false);
        driver.next.send(Ok(7)).unwrap();
        driver.expect(Read(1)); // 7 queued, second read in flight
        video.set_paused(true);
        video.set_paused(true);
        assert!(video.poll().unwrap().is_none());
        driver.next.send(Ok(8)).unwrap();
        driver.expect(Closed(1));
        assert_eq!(
            driver.events.recv_timeout(Duration::from_millis(80)),
            Err(RecvTimeoutError::Timeout)
        );
        assert!(video.poll().unwrap().is_none());
        video.set_paused(false);
        video.set_paused(false);
        driver.expect(Open(2));
        driver.expect(Read(2));
        assert!(video.poll().unwrap().is_none());
        driver.next.send(Ok(9)).unwrap();
        driver.expect(Read(2));
        video.set_paused(false);
        assert_eq!(video.poll().unwrap().unwrap().rgba[0], 9);
        video.set_paused(true);
        driver.next.send(Ok(10)).unwrap();
        driver.expect(Closed(2));
        drop(video); // wake the parked worker
        driver.stopped();
    }

    #[test]
    fn quick_pause_and_resume_drop_old_response_even_if_driver_failed() {
        for stale in [Ok(111), Err("old read".to_string())] {
            let (mut video, driver) = synthetic(false);
            video.set_paused(true);
            video.set_paused(false);
            driver.next.send(stale).unwrap();
            driver.expect(Closed(1));
            driver.expect(Open(2));
            driver.expect(Read(2));
            assert!(video.poll().unwrap().is_none());
            video.set_paused(true);
            driver.next.send(Ok(222)).unwrap();
            driver.expect(Closed(2));
            drop(video);
            driver.stopped();
        }
    }

    #[test]
    fn unplugged_on_resume_reports_failure_once_without_reopening() {
        let (mut video, driver) = synthetic(true);
        video.set_paused(true);
        driver.next.send(Ok(1)).unwrap();
        driver.expect(Closed(1));
        video.set_paused(false);
        driver.expect(Open(2));
        video.0.closed.recv_timeout(Duration::from_secs(2)).unwrap();
        driver.stopped();
        assert_eq!(video.poll().err().as_deref(), Some("unplugged"));
    }

    #[test]
    fn close_is_bounded_even_while_driver_is_blocked() {
        let (video, driver) = synthetic(false);
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            drop(video);
            let _ = tx.send(());
        });
        rx.recv_timeout(Duration::from_secs(2))
            .expect("UI waited for driver");
        driver.next.send(Ok(3)).unwrap();
        driver.expect(Closed(1));
        driver.stopped();
    }
}
