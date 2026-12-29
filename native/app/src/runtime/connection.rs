use super::*;
use camera::{Link, Report};
use luma_sony::{Command, STALE_AFTER, Status};
impl App {
    fn camera_mode(&self) -> camera::Mode {
        let visible = (self.foreground() || self.background_recording()) && !self.closing;
        #[cfg(windows)]
        let tether = self.m.studio.tether()
            && (!self.m.camera.online || self.m.camera.status.dest == 17)
            && self.photos.fence.is_none()
            && self
                .photos
                .unsaved_camera
                .is_none_or(|id| id == self.camera.serial);
        #[cfg(not(windows))]
        let tether = false;
        camera::Mode {
            visible,
            preview: visible && !self.m.frozen && !self.m.review(),
            tether,
            urgent: self.m.camera.rec_pending.is_some(),
            budget: self.m.prefs.budget(),
        }
    }
    pub(super) fn sync_camera(&mut self) {
        let mode = self.camera_mode();
        if (mode.visible || mode.tether)
            && self.camera.desired.is_some()
            && self.camera.worker.is_none()
            && !self.camera.preparing
            && !self.camera.stopping
            && self.camera.reconnect.is_none()
            && !self.closing
        {
            self.begin_link();
        }
        if !mode.preview {
            self.camera.resumed_at = None;
        } else if self.camera.resumed_at.is_none() && self.camera.worker.is_some() {
            self.camera.resumed_at = Some(Instant::now());
            if self.m.camera.online {
                self.m.camera.waiting = true;
                self.dirty = true;
            }
        }
        if let Some(worker) = &mut self.camera.worker {
            worker.update(mode);
            if !mode.preview {
                self.camera.watchdog = None;
                self.drop_packet();
            } else if self.m.camera.online
                && self.camera.watchdog.is_none()
                && !self.camera.stopping
            {
                self.camera.watchdog = Some(Instant::now() + STALE_AFTER);
            }
        }
        let rate = mode.preview
            && mode.budget.fps == 30
            && self.m.camera.online
            && !self.m.camera.waiting
            && self.m.fps >= 29
            && self.m.page.is_none()
            && self.m.warning.is_empty()
            && self.m.selector.is_none();
        if self.camera.rate != rate {
            self.camera.rate = rate;
            self.host(Output::Rate(rate));
        }
    }
    pub(super) fn drop_packet(&mut self) {
        if let Some(data) = self.camera.packet.take() {
            if let Some(w) = &self.camera.worker {
                w.recycle(data);
            }
            self.fresh = false;
        }
    }
    fn clear_camera_input(&mut self) {
        self.camera.focus_pending = false;
        self.m.focus = None;
        if matches!(self.m.selector, Some(Selector::Camera(_))) {
            self.m.selector = None;
            self.m.key_choice = None;
            self.m.list_scroll = 0.;
        }
        if self.drag.as_ref().is_some_and(|d| {
            d.focus.is_some()
                || matches!(
                    d.control,
                    Some(
                        A::RecSony
                            | A::StopSony
                            | A::Command(_)
                            | A::SetParam(..)
                            | A::Select(Selector::Camera(_))
                    )
                )
        }) {
            self.drag = None;
            self.m.down = None;
        }
    }
    pub(super) fn expire_status(&mut self) {
        self.camera.status_until = None;
        self.m.camera.status_stale = self.m.camera.online;
        self.clear_camera_input();
        self.dirty = true;
    }
    pub(super) fn disconnect(&mut self) {
        self.clear_camera_input();
        self.drop_packet();
        self.camera.watchdog = None;
        self.camera.status_until = None;
        self.camera.resumed_at = None;
        self.camera.acquired_at = None;
        self.camera.ready_at = None;
        self.camera.desired = None;
        self.camera.failures = 0;
        self.camera.reconnect = None;
        self.camera.tries = 0;
        self.camera.first_usb_error = None;
        if let Some(w) = &self.camera.worker {
            self.camera.stopping = true;
            w.stop();
        }
        if self.camera.preparing {
            self.host(Output::Released(self.camera.serial));
            self.camera.preparing = false;
        }
        let c = &mut self.m.camera;
        c.online = false;
        c.connecting = false;
        c.waiting = false;
        c.busy = false;
        c.rec_pending = None;
        c.status_stale = false;
        c.status = Status::default();
        c.hint.clear();
        self.dirty = true;
    }
    pub(super) fn connect(&mut self, endpoint: Endpoint) {
        if let Endpoint::Wifi(ip) = &endpoint
            && !ip.is_empty()
            && !ip
                .parse::<std::net::Ipv4Addr>()
                .is_ok_and(|a| a.is_private())
        {
            self.m.camera.hint = "Укажи локальный IPv4 камеры или оставь поле пустым".into();
            self.dirty = true;
            return;
        }
        if self.m.media.recording || self.m.media.changing {
            self.notify("Сначала заверши запись");
            return;
        }
        self.reset_source(Source::Sony(endpoint.clone()));
        self.camera.desired = Some(endpoint.clone());
        self.m.camera.connecting = true;
        self.m.camera.waiting = true;
        self.m.camera.hint = match endpoint {
            Endpoint::Usb => "Ожидаю USB · PC Remote".into(),
            Endpoint::Wifi(_) => {
                "Подключаюсь к Sony. При первом подключении открой Pairing на камере.".into()
            }
        };
        if self.camera.worker.is_none() {
            self.begin_link();
        }
        self.changed();
    }
    fn begin_link(&mut self) {
        let Some(endpoint) = self.camera.desired.clone() else {
            return;
        };
        if self.camera.worker.is_some() || self.camera.preparing {
            return;
        }
        self.camera.reconnect = None;
        self.clear_camera_input();
        self.camera.status_since = None;
        self.camera.serial = self.camera.serial.wrapping_add(1);
        self.m.camera.connecting = true;
        #[cfg(windows)]
        self.start_worker(Link {
            endpoint,
            guid: self.m.prefs.guid,
            #[cfg(feature = "qa")]
            loopback: self.init.qa.as_ref().and_then(|q| q.port),
            #[cfg(feature = "qa")]
            usb_replay: self.init.qa.as_ref().is_some_and(|q| q.usb),
        });
        #[cfg(target_os = "android")]
        {
            self.camera.preparing = true;
            #[cfg(feature = "qa")]
            if self.init.qa.as_ref().is_some_and(|q| q.port.is_some()) {
                self.prepared(self.camera.serial, Ok(None), false);
                return;
            }
            self.host(Output::Prepare(
                self.camera.serial,
                endpoint,
                self.camera.tries > 0,
            ));
        }
    }
    #[cfg(target_os = "android")]
    pub(super) fn prepared(
        &mut self,
        id: u64,
        result: std::result::Result<Option<crate::android::Grant>, String>,
        denied: bool,
    ) {
        if self.camera.serial != id || !self.camera.preparing {
            return;
        }
        self.camera.preparing = false;
        let Some(endpoint) = self.camera.desired.clone() else {
            return;
        };
        match result {
            // The grant may arrive after Home. Drop it without touching the camera.
            // If still desired when the user returns, sync_camera will reopen it.
            Ok(_) if !self.foreground() => (),
            Ok(grant) => self.start_worker(Link {
                endpoint,
                guid: self.m.prefs.guid,
                grant,
                #[cfg(feature = "qa")]
                loopback: self.init.qa.as_ref().and_then(|q| q.port),
                #[cfg(feature = "qa")]
                usb_replay: self.init.qa.as_ref().is_some_and(|q| q.usb),
            }),
            Err(message) => {
                // A user declining a permission dialog must never be prompted
                // again by the automatic recovery loop.
                if denied {
                    self.camera.desired = None;
                }
                self.sony_report(id, Report::End(Some(message)));
            }
        }
    }
    fn start_worker(&mut self, link: Link) {
        let id = self.camera.serial;
        match camera::Worker::spawn(id, link, self.camera_mode(), self.tx.clone()) {
            Ok(w) => self.camera.worker = Some(w),
            Err(e) => self.sony_report(id, Report::End(Some(e.to_string()))),
        }
    }
    pub(super) fn send_camera(&mut self, cmd: Command, purpose: Purpose) {
        if !self.foreground()
            || self.camera.stopping
            || !self.m.camera.controls_ready()
            || self
                .camera
                .status_until
                .is_none_or(|at| at <= Instant::now())
        {
            return;
        }
        if matches!(cmd, Command::Photo)
            && let Err(reason) = if purpose == Purpose::Card {
                self.m.card_check()
            } else {
                self.m.shutter_check()
            }
        {
            self.notify(reason);
            return;
        }
        if matches!(cmd, Command::Start | Command::Stop)
            && (!self.m.camera.rec_ready()
                || self.m.camera.recording() == matches!(cmd, Command::Start))
        {
            return;
        }
        // A fresh camera-side check enforces the requested destination even
        // if the mode dial changed between rendering the button and dispatch.
        let cmd = if matches!(cmd, Command::Photo) && self.m.photo() {
            if purpose == Purpose::Card {
                Command::CardPhoto
            } else {
                Command::TetherPhoto
            }
        } else {
            cmd
        };
        let start = matches!(cmd, Command::Start);
        if self
            .camera
            .worker
            .as_ref()
            .is_some_and(|w| w.command(cmd, purpose))
        {
            self.m.camera.busy = true;
            self.camera.focus_pending = matches!(purpose, Purpose::Focus(..));
            #[cfg(windows)]
            if purpose == Purpose::Shutter {
                self.shutter_sent(true);
            }
            if purpose == Purpose::Record {
                self.m.camera.rec_pending = Some((start, Instant::now() + Duration::from_secs(7)));
            }
            self.dirty = true;
        } else {
            self.notify("Sony недоступна");
        }
    }
    fn update_status(&mut self, update: Option<Status>, confirmed: Instant) {
        #[cfg(target_os = "android")]
        if self.camera.desired == Some(Endpoint::Usb) {
            self.host(Output::UsbStatus(self.camera.serial));
        }
        let until = confirmed + STALE_AFTER;
        if until <= Instant::now() || self.camera.status_since.is_some_and(|t| confirmed < t) {
            self.expire_status();
        } else {
            self.camera.status_since = None;
            self.camera.status_until = Some(until);
            self.dirty |= self.m.camera.status_stale;
            self.m.camera.status_stale = false;
        }
        if let Some(s) = update {
            self.m.camera.status = s;
            self.dirty = true;
        }
        let c = &mut self.m.camera;
        if !c.status_stale
            && let Some((wanted, _)) = c.rec_pending
            && (c.status.recording_state() == Some(wanted) || c.status.rec == 2)
        {
            c.rec_pending = None;
            self.dirty = true;
        }
    }
    pub(super) fn sony_report(&mut self, id: u64, result: Report) {
        #[cfg(windows)]
        if let Report::File(photo) = result {
            self.receive_photo(id, photo);
            return;
        }
        if id != self.camera.serial {
            return;
        }
        if self.camera.stopping && !matches!(result, Report::End(_) | Report::Jpeg(..)) {
            #[cfg(windows)]
            if matches!(result, Report::Fence) {
                self.photo_fence();
            }
            return;
        }
        match result {
            Report::Ready(s, at, link) => {
                self.fps_at = Instant::now();
                self.camera.ready_at = Some(self.fps_at);
                self.m.camera.connecting = false;
                self.m.camera.online = true;
                self.m.camera.waiting = true;
                self.m.camera.hint.clear();
                #[cfg(windows)]
                match link {
                    luma_sony::Link::Usb => {
                        self.m.camera.hint.push_str("Прямое подключение по USB")
                    }
                    luma_sony::Link::Wia => self.m.camera.hint.push_str("USB через Windows WIA"),
                    luma_sony::Link::Wifi(_) => {}
                }
                self.m.warning.clear();
                self.camera.watchdog = Some(Instant::now() + STALE_AFTER);
                if self.camera.tries == 0
                    && let Some(endpoint) = self.camera.desired.clone()
                {
                    self.m.prefs.remember(endpoint);
                    self.persist();
                }
                // Retry a discovered camera at its known address, without
                // permanently converting the user's auto-discovery profile.
                if let luma_sony::Link::Wifi(ip) = link
                    && ip.is_private()
                {
                    self.camera.desired = Some(Endpoint::Wifi(ip.to_string()));
                }
                if self.m.page == Some(Page::Sources) {
                    self.m.open(None);
                }
                if s.dest == 1 {
                    self.notify("PC Only! Переключи сохранение фото на карту Sony");
                }
                self.update_status(Some(s), at);
            }
            Report::Status(s, at) => self.update_status(s, at),
            Report::Answer(kind, result) => {
                self.m.camera.busy = false;
                let focus = std::mem::take(&mut self.camera.focus_pending);
                self.dirty = true;
                if let Err(message) = result {
                    if kind == Purpose::Record {
                        self.m.camera.rec_pending = None;
                    }
                    #[cfg(windows)]
                    if kind == Purpose::Shutter {
                        self.shutter_sent(false);
                    }
                    self.notify(message);
                    return;
                }
                match kind {
                    Purpose::Shutter | Purpose::Card => self.notify("Команда спуска отправлена"),
                    Purpose::Focus(point, uv)
                        if focus && self.m.can_focus() && self.m.layout().uv == uv =>
                    {
                        self.m.focus = Some((point, Instant::now() + Duration::from_millis(1400)))
                    }
                    _ => {}
                }
            }
            Report::Jpeg(data, time, at) => {
                let Some(size) = render::jpeg_size(&data).filter(|_| {
                    at.elapsed() < STALE_AFTER
                        && self.camera.resumed_at.is_none_or(|start| start <= at)
                        && self.camera_mode().preview
                        && !self.camera.stopping
                }) else {
                    if let Some(w) = &self.camera.worker {
                        w.recycle(data);
                    }
                    return;
                };
                // A Ready handshake alone does not replenish the retry budget.
                if self.camera.ready_at.is_some_and(|start| {
                    at.saturating_duration_since(start) >= Duration::from_secs(12)
                }) {
                    self.camera.ready_at = None;
                    self.camera.tries = 0;
                    self.camera.first_usb_error = None;
                }
                self.camera.acquired_at = Some(at);
                self.camera.transfer = time;
                if self.media.rec.is_some() {
                    self.record_jpeg(&data, size);
                    if let Some(w) = &self.camera.worker {
                        w.recycle(data);
                    }
                } else {
                    self.frame_size(size);
                    self.camera.packet = Some(data);
                    self.fresh = true;
                }
            }
            #[cfg(windows)]
            Report::File(_) => unreachable!(),
            #[cfg(windows)]
            Report::Fence => self.photo_fence(),
            Report::End(message) => {
                self.camera.worker = None;
                self.camera.ready_at = None;
                self.camera.status_until = None;
                self.camera.resumed_at = None;
                #[cfg(windows)]
                if self.photos.fence.is_some() {
                    self.photo_fence();
                }
                if self.camera.stopping {
                    self.camera.stopping = false;
                } else {
                    self.connection_lost(message);
                }
            }
        }
    }
    #[cfg(target_os = "android")]
    pub(super) fn usb_detached(&mut self, id: u64) {
        if id != self.camera.serial
            || self.camera.desired != Some(Endpoint::Usb)
            || self.camera.stopping
        {
            return;
        }
        let Some(worker) = &self.camera.worker else {
            return;
        };
        // Hide live/REC state immediately, but retain the grant until the worker
        // has actually left its blocking I/O. Ignore late replies from this session.
        self.camera.stopping = true;
        worker.stop();
        self.connection_lost(Some("Sony отключена от USB".into()));
    }
    fn connection_lost(&mut self, message: Option<String>) {
        self.m.fps = 0;
        self.frames = 0;
        self.camera.status_until = None;
        self.camera.watchdog = None;
        self.drop_packet();
        self.stop_recording();
        self.clear_camera_input();
        let c = &mut self.m.camera;
        let retry = (c.online || self.camera.tries > 0)
            && self.camera.tries < 3
            && self.camera.desired.is_some();
        c.online = false;
        c.connecting = retry;
        self.m.frozen = false;
        c.busy = false;
        c.waiting = retry;
        c.rec_pending = None;
        c.status_stale = false;
        c.status = Status::default();
        // A failed reopen (e.g. OUT 1001) can obscure the original LIVE
        // failure. Keep the first cause on screen, both in the menu.
        if retry && self.camera.tries == 0 && self.camera.desired == Some(Endpoint::Usb) {
            self.camera.first_usb_error = message.clone();
        }
        c.hint = message.unwrap_or_else(|| "Связь с Sony прервана".into());
        let detail = if !c.hint.chars().any(|ch| ('А'..='я').contains(&ch)) {
            let detail = c.hint.clone();
            c.hint = "Связь с Sony прервана. Проверь подключение".into();
            Some(detail)
        } else {
            None
        };
        if retry {
            self.camera.tries += 1;
            self.camera.reconnect =
                Some(Instant::now() + Duration::from_millis(650 * (1 << self.camera.tries)));
            c.hint = format!("Восстанавливаю связь с Sony · {}/3", self.camera.tries);
        }
        self.m.warning = c.hint.clone();
        if !retry {
            self.camera.desired = None;
            if let Some(first) = self.camera.first_usb_error.take()
                && first != c.hint
            {
                self.m.warning.clone_from(&first);
                c.hint = format!("{first}. Повторное подключение · {}", c.hint);
            }
        }
        if !retry && let Some(detail) = detail {
            c.hint.push_str(" · ");
            c.hint.push_str(&detail);
        }
        if self.m.page == Some(Page::Controls) {
            self.m.open(Some(Page::Sources));
        }
        self.changed();
    }
    pub(super) fn camera_tick(&mut self, now: Instant) {
        if self.background_at.is_some_and(|t| t <= now) {
            self.background_at = None;
            if !self.foreground()
                && !self.camera_mode().tether
                && !self.background_recording()
                && self.camera.desired.is_some()
            {
                self.disconnect();
                self.m.warning = "Sony отключена в фоне".into();
            }
        }
        if self.camera.reconnect.is_some_and(|t| now >= t) {
            // sync_camera starts only after the previous worker has retired
            // and the app can consume the connection again.
            self.camera.reconnect = None;
        }
        if self
            .m
            .camera
            .rec_pending
            .is_some_and(|(_, until)| now >= until)
        {
            self.m.camera.rec_pending = None;
            self.notify("Sony не подтвердила команду REC. Проверь экран камеры");
        }
        if self.camera.status_until.is_some_and(|at| at <= now) {
            self.expire_status();
        }
        if self.camera.watchdog.is_some_and(|at| at <= now) {
            self.camera.watchdog = Some(now + STALE_AFTER);
            self.m.camera.waiting = true;
            self.m.fps = 0;
            self.m.warning = "Нет свежего кадра от Sony".into();
            self.m.focus = None;
            self.stop_recording();
            self.dirty = true;
        }
    }
}
