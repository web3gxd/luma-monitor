//! One application loop on both platforms. Sleep until input, a camera packet,
//! an actual media deadline or a visible change. The OS UI thread never waits
//! for a camera, a file, or the next frame.
use crate::{
    camera::{self, Purpose},
    config::{Endpoint, Key, Preferences},
    model::{Action as A, *},
    paint,
    render::{self, Display, Draw, Gpu, Result},
    system::*,
    timing::Profiler,
    ui,
    view::{Framing, Screen},
};
use epaint::{Fonts, Pos2, Vec2};
use luma_media::{Frame, Player, Recorder, VideoInput};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};
mod connection;
mod controls;
mod media;
#[cfg(windows)]
mod photos;
#[cfg(feature = "qa")]
pub mod qa;

#[allow(dead_code)] // Some window events are platform-specific.
pub enum Event {
    Attach(Window, Screen),
    Resize(Screen),
    Detach(Sender<()>),
    Visible(bool),
    Redraw,
    #[cfg(windows)]
    DisplayChanged,
    Close,
    HostGone,
    Expired,
    Pointer(Pointer, [f32; 2]),
    Key(KeyPress),
    Text(String),
    PasteIp(String),
    Back,
    Browse(u64, Browse, std::result::Result<Vec<PathBuf>, String>),
    Exported(std::result::Result<String, String>),
    #[cfg(target_os = "android")]
    Permission(u16, bool),
    #[cfg(target_os = "android")]
    VideoDocument(u64, std::os::fd::OwnedFd),
    #[cfg(target_os = "android")]
    UsbDetached(u64),
    #[cfg(target_os = "android")]
    Prepared(
        u64,
        std::result::Result<Option<crate::android::Grant>, String>,
        bool,
    ),
    Camera(u64, camera::Report),
    Media(media::Report),
    MediaReady(u64),
    #[cfg(windows)]
    Photo(crate::session::Report),
}
#[derive(Default)]
struct Stream {
    worker: Option<camera::Worker>,
    serial: u64,
    desired: Option<Endpoint>,
    preparing: bool,
    stopping: bool,
    reconnect: Option<Instant>,
    tries: u8,
    first_usb_error: Option<String>,
    watchdog: Option<Instant>,
    status_until: Option<Instant>,
    status_since: Option<Instant>,
    rate: bool,
    focus_pending: bool,
    packet: Option<Vec<u8>>,
    last: Vec<u8>,
    transfer: Duration,
    resumed_at: Option<Instant>,
    acquired_at: Option<Instant>,
    ready_at: Option<Instant>,
    cleanup_at: Option<Instant>,
    failures: u8,
}
#[derive(Default)]
struct Playback {
    still: Option<Arc<Frame>>,
    display_pending: bool,
    player: Option<Player>,
    input: Option<VideoInput>,
    movie_due: Option<Instant>,
    resume: bool,
    serial: u64,
    browsing: bool,
    input_pending: bool,
    permission: Option<(u16, Access)>,
    started: Option<Instant>,
    rec: Option<Recorder>,
    target: Option<PathBuf>,
    stop: bool,
    exporting: Option<PathBuf>,
    awaiting: std::collections::VecDeque<PathBuf>,
    session_files: Vec<crate::takes::LocalCopy>,
    position_due: Option<Instant>,
    generation: u64,
    earliest: Option<Instant>,
}
struct Drag {
    at: Instant,
    down: Pos2,
    last: Pos2,
    origin: Framing,
    origin_point: Vec2,
    origin_split: f32,
    focus: Option<u64>,
    control: Option<A>,
    scrolling: bool,
}
struct App {
    init: Init,
    tx: Sender<Event>,
    // Drop the surface first, and only then the device.
    display: Option<Attached>,
    gpu: Gpu,
    instance: wgpu::Instance,
    fonts: Fonts,
    m: Model,
    hits: ui::Map,
    drag: Option<Drag>,
    visible: bool,
    keep_awake: bool,
    done: bool,
    closing: bool,
    dirty: bool,
    redraw: bool,
    measure: bool,
    retry: Option<Instant>,
    surface_misses: u8,
    cadence: crate::charts::Cadence,
    save_at: Option<Instant>,
    feedback_at: Option<Instant>,
    tip_at: Option<Instant>,
    tooltip: bool,
    cursor: Option<bool>,
    blink: bool,
    blink_at: Option<Instant>,
    fresh: bool,
    stats: Profiler,
    fps_at: Instant,
    frames: u32,
    background_at: Option<Instant>,
    camera: Stream,
    media: Playback,
    #[cfg(windows)]
    photos: photos::Desktop,
    #[cfg(feature = "qa")]
    qa: crate::qa::State,
}
pub fn run(init: Init, tx: Sender<Event>, rx: Receiver<Event>) -> Result<()> {
    let mut backlog = Vec::new();
    let (window, screen) = loop {
        match rx.recv()? {
            Event::Attach(window, screen) => break (window, screen),
            Event::Close | Event::HostGone => return Ok(()),
            Event::Detach(ack) => {
                let _ = ack.send(());
            }
            other => backlog.push(other),
        }
    };
    let mut app = App::new(init, tx, window, screen)?;
    for event in backlog {
        app.event(event)?;
    }
    #[cfg(feature = "qa")]
    app.qa_start();
    loop {
        app.tick()?;
        if app.done {
            break;
        }
        let first = if let Some(due) = app.deadline() {
            match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(msg) => msg,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            }
        } else {
            rx.recv()?
        };
        app.event(first)?;
        // Batch pointer motion and resizes, but don't starve live presentation.
        for _ in 0..48 {
            if app.done {
                break;
            }
            let Ok(event) = rx.try_recv() else {
                break;
            };
            app.event(event)?;
        }
        if app.done {
            break;
        }
    }
    app.shutdown();
    Ok(())
}
impl App {
    fn new(init: Init, tx: Sender<Event>, window: Window, screen: Screen) -> Result<Self> {
        let instance = render::instance();
        let surface = window.surface(&instance)?;
        let gpu = Gpu::new(&instance, Some(&surface))?;
        let display = Display::new(&gpu, surface, screen.px)?;
        let mut prefs = Preferences::load(&init.dir);
        if prefs.guid == [0; 16] {
            prefs.guid = init.guid;
            let _ = prefs.save(&init.dir);
        }
        let now = Instant::now();
        let mut app = Self {
            init,
            tx,
            instance,
            display: Some(Attached { display, window }),
            gpu,
            m: Model::new(screen, prefs),
            fonts: paint::fonts()?,
            hits: Default::default(),
            drag: None,
            visible: true,
            keep_awake: true,
            done: false,
            closing: false,
            dirty: true,
            redraw: true,
            measure: true,
            retry: None,
            surface_misses: 0,
            cadence: crate::charts::Cadence::new(now),
            save_at: None,
            feedback_at: None,
            tip_at: None,
            tooltip: false,
            cursor: Some(false),
            blink: false,
            blink_at: None,
            fresh: false,
            stats: Profiler::default(),
            fps_at: now,
            frames: 0,
            background_at: None,
            camera: Default::default(),
            media: Default::default(),
            #[cfg(windows)]
            photos: Default::default(),
            #[cfg(feature = "qa")]
            qa: Default::default(),
        };
        app.restore_takes();
        app.demo()?;
        app.keep_awake = app.m.prefs.on(Key::Awake);
        app.host(Output::Awake(app.keep_awake));
        Ok(app)
    }
    fn host(&self, msg: Output) {
        (self.init.host)(msg);
    }
    fn foreground(&self) -> bool {
        self.visible && self.display.is_some() && !self.done
    }
    fn background_recording(&self) -> bool {
        !self.m.screen.mobile && !self.visible && self.m.media.recording && !self.closing
    }
    fn notify(&mut self, s: impl Into<String>) {
        self.m.notify(s);
        self.dirty = true;
    }
    fn changed(&mut self) {
        self.dirty = true;
        self.redraw = true;
        self.measure = true;
    }
    fn persist(&mut self) {
        self.save_at = Some(Instant::now() + Duration::from_millis(330));
    }
    fn flush(&mut self) {
        if self.save_at.take().is_some() && self.m.prefs.save(&self.init.dir).is_err() {
            self.notify("Не удалось сохранить настройки");
        }
    }
    fn event(&mut self, e: Event) -> Result<()> {
        match e {
            Event::Attach(window, s) => {
                self.display = None;
                let surface = window.surface(&self.instance)?;
                let display = Display::new(&self.gpu, surface, s.px)?;
                self.display = Some(Attached { display, window });
                self.resize(s);
                self.changed();
            }
            Event::Resize(s) => self.resize(s),
            Event::Detach(reply) => {
                self.visibility(false);
                self.display = None;
                let _ = reply.send(());
            }
            Event::Visible(on) => self.visibility(on),
            Event::Redraw => {
                self.retry = None;
                self.redraw = true;
            }
            #[cfg(windows)]
            Event::DisplayChanged => {
                if let Some(attached) = &mut self.display {
                    attached.display.invalidate();
                }
                self.retry = None;
                self.surface_misses = 0;
                self.redraw = true;
            }
            Event::Close => self.close(),
            Event::HostGone => {
                // Activity destruction severs UI callbacks. Finish Rust-owned
                // writes only. A successful export records its receipt in I/O.
                if self.media.exporting.take().is_some() {
                    self.m.media.saving = false;
                }
                self.quit();
            }
            Event::Expired => {
                // Android elapsedRealtime also counts deep sleep.
                if self.camera.desired.is_some() {
                    self.disconnect();
                    self.m.warning = "Sony отключена в фоне".into();
                }
            }
            Event::Pointer(kind, p) => {
                self.pointer(kind, (Vec2::from(p) / self.m.screen.scale).to_pos2())
            }
            Event::Key(k) => self.key(k),
            Event::Text(s) => self.text(&s),
            Event::PasteIp(s) => {
                if self.m.page == Some(Page::Sources) && self.m.camera.keyboard {
                    if !self.m.camera.paste_ip(&s) {
                        self.notify("В буфере нужен локальный IPv4 камеры");
                    }
                    self.dirty = true;
                }
            }
            Event::Back => self.back(),
            Event::Browse(request, kind, selection) => {
                if request == 0 || self.media.accept_browse(request) {
                    self.browse_result(kind, selection);
                } else {
                    #[cfg(target_os = "android")]
                    if let Ok(paths) = selection {
                        for path in paths {
                            if self.temporary_import(&path) {
                                let _ = std::fs::remove_file(path);
                            }
                        }
                    }
                }
            }
            #[cfg(target_os = "android")]
            Event::VideoDocument(request, fd) => {
                if self.media.accept_browse(request) {
                    self.open_fd(fd);
                }
            }
            Event::Exported(result) => self.exported(result),
            #[cfg(target_os = "android")]
            Event::Permission(request, granted) => {
                if let Some((_, access)) = self.media.permission.take_if(|p| p.0 == request) {
                    self.permission_result(access, granted);
                }
            }
            #[cfg(target_os = "android")]
            Event::Prepared(id, result, denied) => self.prepared(id, result, denied),
            #[cfg(target_os = "android")]
            Event::UsbDetached(id) => self.usb_detached(id),
            Event::Camera(id, reply) => self.sony_report(id, reply),
            Event::Media(reply) => self.media_report(reply),
            Event::MediaReady(generation) => self.media_ready(generation),
            #[cfg(windows)]
            Event::Photo(result) => self.photo_report(result),
        }
        Ok(())
    }
    fn resize(&mut self, s: Screen) {
        // Repeated insets or WM_SIZE messages need not discard a held button,
        // reset a scrolled menu or schedule a new scope pass.
        if self.m.screen == s {
            return;
        }
        self.surface_misses = 0;
        self.m.screen = s;
        self.drag = None;
        self.m.down = None;
        self.m.hover = None;
        self.m.scroll = 0.;
        self.retry = None;
        #[cfg(windows)]
        self.schedule_resolution();
        self.changed();
    }
    fn visibility(&mut self, on: bool) {
        if self.visible == on {
            return;
        }
        // The last pre-Home status may arrive after the window has returned.
        // Keep camera controls locked until the worker's foreground poll.
        if on && self.camera.worker.is_some() && !self.background_recording() {
            self.camera.status_since = Some(Instant::now());
            self.expire_status();
        }
        self.visible = on;
        #[cfg(windows)]
        self.photo_visibility(on);
        if !on {
            self.flush();
            self.m.focus = None;
            self.camera.focus_pending = false;
            self.m.down = None;
            self.drag = None;
            self.tooltip = false;
            self.tip_at = None;
            // Minimizing a Windows monitor pauses preview traffic, but keeps
            // the manually opened session and any tether destination. Only a
            // background Android Activity releases the camera after 10 s.
            self.background_at = self
                .m
                .screen
                .mobile
                .then(|| Instant::now() + Duration::from_secs(10));
            self.cancel_input();
            if !self.background_recording() {
                self.stop_recording();
                self.pause_media();
                self.drop_packet();
                self.camera.watchdog = None;
            }
            self.m.fps = 0;
            self.frames = 0;
            self.end_measurement();
        } else {
            self.background_at = None;
            self.retry = None;
            self.surface_misses = 0;
            self.fps_at = Instant::now();
            // sync_camera below rearms the watchdog only for a resumed
            // preview. A frozen frame and Studio review remain usable.
            if self.media.display_pending
                && let Some(f) = &self.media.still
            {
                self.media.display_pending =
                    self.gpu.image(false, [f.width, f.height], &f.rgba).is_err();
            }
            self.resume_media();
            // A paused seek can finish while hidden. A single poll consumes
            // that notification without starting playback.
            if self.media.player.is_some() && !self.m.photo() && !self.m.frozen {
                self.media.movie_due = Some(Instant::now());
            }
            self.changed();
        }
        self.sync_camera();
    }
    fn sync_mode(&mut self) {
        self.sync_camera();
        if self.m.photo() && self.media.input.is_some() {
            if self.m.review() && !self.media.resume {
                self.pause_media();
            }
            if !self.m.review() && self.media.resume {
                self.resume_media();
            }
        }
        if !self.m.screen.mobile {
            let hidden =
                self.m.photo() && self.m.clean && self.m.page.is_none() && self.foreground();
            if hidden != self.cursor.is_none() {
                self.cursor = (!hidden).then_some(false);
                self.host(Output::Cursor(self.cursor));
            }
        }
        let blinking = self.foreground()
            && self.m.photo()
            && !self.m.photo_scanning()
            && !self.m.clean
            && self.m.prefs.on(Key::PhotoClip);
        if blinking && self.blink_at.is_none() {
            self.blink = true;
            self.blink_at = Some(Instant::now() + Duration::from_millis(550));
            self.redraw = true;
        } else if !blinking && self.blink_at.is_some() {
            self.blink_at = None;
            self.blink = false;
            self.redraw = true;
        }
    }
    fn deadline(&self) -> Option<Instant> {
        let mut times = [
            self.save_at,
            self.background_at,
            self.m.toast.as_ref().map(|t| t.1),
            self.tip_at,
            self.blink_at,
            self.m.focus.map(|t| t.1),
            self.camera.watchdog,
            self.camera.reconnect,
            self.media.movie_due,
            self.m.camera.rec_pending.map(|t| t.1),
            self.retry,
            self.feedback_at,
            self.stats.started.map(|s| s + Duration::from_secs(10)),
            None,
            None,
            None,
            self.camera.cleanup_at,
            self.camera.status_until,
            self.media
                .started
                .map(|s| s + Duration::from_secs(self.m.media.elapsed + 1)),
        ];
        #[cfg(windows)]
        {
            times[13] = self.photo_deadline();
        }
        #[cfg(feature = "qa")]
        {
            times[14] = self.qa.next;
        }
        if self.foreground() && (self.dirty || self.redraw) && self.retry.is_none() {
            times[15] = Some(Instant::now());
        }
        times.into_iter().flatten().min()
    }
    fn tick(&mut self) -> Result<()> {
        let now = Instant::now();
        if self.save_at.is_some_and(|t| now >= t) {
            self.flush();
        }
        if self.m.toast.as_ref().is_some_and(|t| now >= t.1) {
            self.m.toast = None;
            self.dirty = true;
        }
        if self.tip_at.is_some_and(|t| now >= t) {
            self.tip_at = None;
            self.tooltip = true;
            self.dirty = true;
        }
        if self.m.focus.is_some_and(|t| now >= t.1) {
            self.m.focus = None;
            self.dirty = true;
        }
        if self.blink_at.is_some_and(|t| now >= t) {
            self.blink = !self.blink;
            self.blink_at = Some(now + Duration::from_millis(if self.blink { 550 } else { 500 }));
            self.redraw = true;
        }
        if self
            .stats
            .started
            .is_some_and(|t| now - t >= Duration::from_secs(10))
        {
            self.end_measurement();
        }
        self.camera_tick(now);
        self.media_tick(now);
        #[cfg(windows)]
        self.photo_tick(now);
        #[cfg(feature = "qa")]
        self.qa_tick(now);
        self.sync_mode();
        if self.camera.cleanup_at.is_some_and(|t| t <= now) {
            self.camera.cleanup_at = None;
        }
        if self.closing
            && (self.camera.worker.is_none() || self.camera.cleanup_at.is_none())
            && !self.m.media.changing
            && !self.m.media.saving
            && !self.m.media.recording
        {
            self.done = true;
            return Ok(());
        }
        if self.feedback_at.is_some_and(|at| at <= now) || self.fresh {
            self.feedback_at = None;
            if let Some(charts) = &mut self.gpu.charts {
                if let Some((r, req)) = charts.poll(&self.gpu.device) {
                    let [graph, spot] = charts.missed();
                    self.measure |= graph;
                    if spot {
                        self.cadence.retry();
                        self.redraw = true;
                    }
                    let current = self.m.meter();
                    let old = &mut self.m.reading;
                    if req.modes[0] != crate::charts::OFF
                        && req.modes == current.modes
                        && req.low == current.low
                        && req.high == current.high
                    {
                        if (old.low as f32 / 36.864).round() != (r.low as f32 / 36.864).round()
                            || (old.high as f32 / 36.864).round()
                                != (r.high as f32 / 36.864).round()
                        {
                            self.dirty = true;
                        }
                        old.low = r.low;
                        old.high = r.high;
                    }
                    if req.point.is_some() && req.point == current.point && old.pixel != r.pixel {
                        old.pixel = r.pixel;
                        self.dirty = true;
                    }
                } else if charts.waiting() {
                    self.feedback_at = Some(now + Duration::from_millis(16));
                }
            }
        }
        if !self.foreground() {
            self.retry = None;
            self.feedback_at = None;
            return Ok(());
        }
        if self.retry.is_some_and(|at| at > now) {
            return Ok(());
        }
        self.retry = None;
        if !self.dirty && !self.redraw && !self.fresh && !self.measure {
            return Ok(());
        }
        self.present()
    }
    fn compose(&mut self) {
        #[cfg(feature = "qa")]
        {
            self.qa.composes += 1;
        }
        let (mut scene, mut map) = ui::scene(&self.m, &mut self.fonts, self.tooltip);
        if self.m.scroll > map.scroll + 0.5 || self.m.list_scroll > map.list_scroll + 0.5 {
            self.m.scroll = self.m.scroll.min(map.scroll);
            self.m.list_scroll = self.m.list_scroll.min(map.list_scroll);
            // Submit the earlier atlas delta too in case fonts were allocated on this pass.
            self.gpu.scene(self.m.screen.px, scene);
            (scene, map) = ui::scene(&self.m, &mut self.fonts, self.tooltip);
        }
        self.gpu.scene(self.m.screen.px, scene);
        self.hits = map;
        self.dirty = false;
        #[cfg(windows)]
        self.queue_thumbs();
    }
    fn retry_surface(&mut self, first_ms: u64) {
        // Timeouts can already have consumed a frame interval. Measure the
        // pause from return, and back off if the same surface stays unavailable.
        let delay = (first_ms << self.surface_misses).min(480);
        self.surface_misses = (self.surface_misses + 1).min(6);
        self.retry = Some(Instant::now() + Duration::from_millis(delay));
        self.redraw = true;
    }
    fn present(&mut self) -> Result<()> {
        let now = Instant::now();
        let px = self.m.screen.px;
        if self.dirty {
            self.compose();
        }
        if self.fresh
            && self
                .camera
                .acquired_at
                .is_some_and(|v| v.elapsed() >= luma_sony::STALE_AFTER)
        {
            self.drop_packet();
            self.fresh = false;
            self.camera.acquired_at = None;
        }
        let screen = match self
            .display
            .as_mut()
            .unwrap()
            .display
            .acquire(&self.gpu.device, px)
        {
            Ok(Some(s)) => {
                self.surface_misses = 0;
                s
            }
            Ok(None) => {
                self.retry_surface(if self.fresh { 14 } else { 120 });
                return Ok(());
            }
            Err(_) => {
                let Attached { display, window } = self.display.take().unwrap();
                drop(display);
                let surface = window.surface(&self.instance)?;
                let display = Display::new(&self.gpu, surface, px)?;
                self.display = Some(Attached { display, window });
                self.retry_surface(80);
                return Ok(());
            }
        };
        let request = self
            .cadence
            .due(self.m.meter(), now, self.fresh, self.measure);
        let measure = request.active();
        let target = screen.texture.create_view(&Default::default());
        let camera = self.camera.packet.is_some();
        let result = self.gpu.draw(
            &target,
            Draw {
                screen: &self.m.screen,
                prefs: &self.m.prefs,
                photo: self.m.photo(),
                review: self.m.review(),
                clean: self.m.clean,
                blink: self.blink,
                meter: request,
                measure,
                jpeg: self.camera.packet.as_deref_mut(),
            },
        );
        let cost = match result {
            Ok(Some(cost)) => cost,
            Err(e) if camera => {
                self.drop_packet();
                self.fresh = false;
                self.redraw = false;
                self.camera.failures = self.camera.failures.saturating_add(1);
                // One bad JPEG needn't tear down a working queue. Recreate both
                // mapped slots on repeated faults, then stop after a bounded retry.
                if matches!(self.camera.failures, 2 | 5) {
                    self.gpu.reset_upload();
                }
                if self.camera.failures >= 8 {
                    self.disconnect();
                    self.m.warning = format!("Ошибка вывода Sony · {e}");
                    self.changed();
                }
                return Ok(());
            }
            Ok(None) => {
                self.drop_packet();
                self.fresh = false;
                self.redraw = true;
                self.retry = Some(Instant::now() + Duration::from_millis(20));
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        self.gpu.queue.present(screen);
        #[cfg(all(feature = "qa", windows))]
        if self.m.review() && cost.graph {
            self.qa.analyses += 1;
        }
        #[cfg(windows)]
        self.photo_shown();
        #[cfg(feature = "qa")]
        self.qa.presented(self.fresh, self.camera.transfer, &cost);
        if cost.measured {
            self.cadence
                .record(request, now, self.m.prefs.budget().scope);
            let idle = !self.m.source.live() || self.m.frozen || self.m.review() || !self.fresh;
            self.feedback_at = Some(now + Duration::from_millis(if idle { 8 } else { 100 }));
        }
        self.redraw = false;
        self.measure = false;
        if self.fresh {
            if let Some(packet) = self.camera.packet.take() {
                let old = std::mem::replace(&mut self.camera.last, packet);
                if let Some(w) = &self.camera.worker {
                    w.recycle(old);
                }
            }
            self.fresh = false;
            self.stats
                .frame(Instant::now(), self.camera.transfer, &cost);
            self.frames += 1;
            if now - self.fps_at >= Duration::from_secs(1) {
                let fps = (self.frames as f64 / (now - self.fps_at).as_secs_f64()).round() as u32;
                if self.m.fps != fps && !self.m.screen.mobile && !self.m.photo() && !self.m.clean {
                    self.dirty = true;
                }
                self.m.fps = fps;
                self.frames = 0;
                self.fps_at = now;
            }
            if self.m.camera.online {
                self.camera.failures = 0;
                self.camera.watchdog = Some(now + luma_sony::STALE_AFTER);
                if self.m.camera.waiting || !self.m.warning.is_empty() {
                    self.m.camera.waiting = false;
                    self.m.warning.clear();
                    self.dirty = true;
                }
            }
        }
        Ok(())
    }
    fn end_measurement(&mut self) {
        if !self.m.measuring {
            return;
        }
        let api = format!("{:?}", self.gpu.adapter.get_info().backend);
        let result = self
            .stats
            .finish(self.m.prefs.label(Key::Power), self.m.size, &api);
        self.m.metrics = result;
        self.m.measuring = false;
        self.notify("Замер готов · Меню → Ресурсы");
    }
    fn close(&mut self) {
        #[cfg(windows)]
        if self.m.photo() {
            self.leave_photo(crate::studio::After::Quit);
            return;
        }
        self.quit();
    }
    fn quit(&mut self) {
        if self.closing {
            return;
        }
        self.stop_recording();
        self.closing = true;
        self.redraw = true;
        self.disconnect();
        if self.camera.worker.is_some() {
            self.camera.cleanup_at = Some(Instant::now() + Duration::from_secs(5));
        }
    }
    fn shutdown(&mut self) {
        self.flush();
        self.display = None;
        if let Some(w) = self.camera.worker.take() {
            w.stop();
        }
        self.media.rec.take();
        self.host(Output::Rate(false));
    }
}
