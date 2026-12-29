use super::*;
#[cfg(windows)]
use crate::studio::Action as P;
use luma_sony::Command;

impl App {
    pub(super) fn set(&mut self, k: Key, val: u8) {
        if val == 1 {
            if k == Key::Lut && !self.m.has_lut {
                self.browse(Browse::Cube);
                return;
            }
            if k == Key::Overlay && !self.m.has_reference {
                self.browse(Browse::Reference);
                return;
            }
            if k == Key::Log {
                self.m.prefs.set(Key::Lut, 0);
            }
        }
        if k == Key::Power {
            self.end_measurement();
        }
        self.m.prefs.set(k, val);
        if k == Key::Power {
            self.conversion_budget(self.m.prefs.budget().fps);
        }
        self.m.focus = None;
        #[cfg(windows)]
        if k == Key::Filter {
            self.filter();
        }
        #[cfg(windows)]
        if k == Key::Duration && self.m.photo() {
            self.restart_photo_timer();
        }
        self.persist();
        self.changed();
    }
    fn select(&mut self, sel: Selector) {
        if matches!(sel, Selector::Camera(_)) && !self.m.camera.controls_ready() {
            return;
        }
        self.m.selector = Some(sel);
        let (len, index) = self.m.choices(sel);
        self.m.key_choice = None;
        self.place_choice(index.unwrap_or_default(), len);
    }
    fn place_choice(&mut self, index: usize, len: usize) {
        let height = (self.m.screen.safe_area().height() - 44.).max(40.);
        self.m.list_scroll = ((index as f32 + 0.5) * 43. - height * 0.5)
            .clamp(0., (len as f32 * 43. - height).max(0.));
    }
    fn picker_key(&mut self, sel: Selector, k: KeyPress) {
        let (len, selected) = self.m.choices(sel);
        if len == 0 {
            self.action(A::Dismiss);
            return;
        }
        let focused = self
            .m
            .key_choice
            .as_ref()
            .and_then(|v| (0..len).find(|&i| self.m.choice(sel, i).as_ref() == Some(v)));
        let index = focused.or(selected).unwrap_or_default();
        let new_index = match k.code {
            13 | 32 if !k.repeat => {
                if let Some(action) = self.m.choice(sel, index) {
                    self.action(action);
                }
                return;
            }
            38 | 37 => index.saturating_sub(1),
            40 | 39 => (index + 1).min(len - 1),
            33 => index.saturating_sub(5),
            34 => (index + 5).min(len - 1),
            36 => 0,
            35 => len - 1,
            _ => return,
        };
        self.m.key_choice = self.m.choice(sel, new_index);
        self.place_choice(new_index, len);
        self.m.hover = None;
        self.dirty = true;
    }
    pub(super) fn action(&mut self, action: A) {
        self.dirty = true;
        self.tooltip = false;
        self.tip_at = None;
        if self.closing {
            return;
        }
        match action {
            A::Ignore => {}
            A::Open(p) => {
                self.m.open(Some(p));
            }
            A::Close => {
                self.cancel_input();
                #[cfg(windows)]
                if self.m.page == Some(Page::Unsaved) {
                    self.m.studio.after = None;
                }
                self.m.open(None);
            }
            A::Dismiss => {
                self.m.selector = None;
                self.m.list_scroll = 0.;
            }
            A::Select(sel) => self.select(sel),
            A::Toggle(k) => self.set(k, u8::from(!self.m.prefs.on(k))),
            A::Cycle(k) => {
                self.set(
                    k,
                    (self.m.prefs.get(k) + 1) % (k.choices().len().max(1) as u8),
                );
                self.notify(self.m.prefs.label(k));
            }
            A::Set(k, v) => {
                self.m.selector = None;
                self.m.list_scroll = 0.;
                self.set(k, v);
            }
            A::Slider(_) | A::Seek => {}
            A::Source(endpoint) => {
                if let Endpoint::Wifi(ip) = &endpoint {
                    self.m.camera.ip.clone_from(ip);
                }
                self.connect(endpoint);
            }
            A::Delete(i) => {
                if i < self.m.prefs.cameras.len() {
                    self.m.prefs.cameras.remove(i);
                    self.persist();
                }
            }
            A::Direct => {
                self.m.camera.ip = "192.168.122.1".into();
                self.m.camera.keyboard = false;
            }
            A::Ip => {
                self.m.camera.keyboard = !self.m.camera.keyboard;
                self.m.camera.begin_ip();
                self.m.scroll = 0.;
            }
            A::IpKey(c) => self.text(&c.to_string()),
            A::Info => self.m.camera.info = !self.m.camera.info,
            A::Wifi => self.connect(Endpoint::Wifi(self.m.camera.ip.trim().to_owned())),
            A::Disconnect | A::Demo => {
                if self.m.media.recording || self.m.media.changing {
                    self.notify("Сначала заверши запись");
                } else if let Err(e) = self.demo() {
                    self.notify(e.to_string());
                }
            }
            A::Devices => self.request_access(Access::VideoInputs),
            A::VideoInput(i) => self.open_input(i),
            A::Browse(kind) => self.browse(kind),
            A::Take(i) => {
                if let Some(t) = self.m.media.takes.get(i) {
                    self.open_file(Browse::Media, t.path.clone());
                }
            }
            A::Export(i) => self.export(i),
            A::Freeze => {
                if !self.m.can_freeze() {
                    return;
                }
                self.m.frozen = !self.m.frozen;
                self.m.open(None);
                if self.m.frozen {
                    self.pause_media_frame();
                } else {
                    self.resume_media_frame();
                }
                self.changed();
            }
            A::Zoom => {
                let zoom = if self.m.framing.zoom <= 1. {
                    2.
                } else if self.m.framing.zoom <= 2. {
                    4.
                } else {
                    1.
                };
                self.m.framing = Framing {
                    zoom,
                    ..Default::default()
                };
                self.m.focus = None;
            }
            A::Inspect => {
                self.m.inspector = !self.m.inspector;
                self.m.open(None);
                self.changed();
            }
            A::Compare => {
                let on = !self.m.compare;
                if on && !self.m.has_frame() {
                    self.notify("Нет свежего кадра для сравнения");
                    return;
                }
                match self.gpu.compare(on) {
                    Err(e) => self.notify(e.to_string()),
                    Ok(()) => {
                        self.m.compare = on;
                        self.m.split = 0.5;
                        self.m.focus = None;
                        if on {
                            self.notify("Слева зафиксирован исходный кадр. Перетащи границу");
                        }
                    }
                }
            }
            A::Still => self.save_still(),
            A::StopPreview => self.stop_recording(),
            A::Record => {
                if !self.m.can_record() {
                    self.notify("Для записи нужен активный видеопоток");
                } else if self.m.media.mic {
                    self.request_access(Access::Microphone);
                } else {
                    self.start_recording();
                }
            }
            A::Mic => {
                if self.m.can_configure_rec() {
                    self.media.permission = None;
                    self.m.media.mic = !self.m.media.mic;
                    self.notify(if self.m.media.mic {
                        "При старте записи включится микрофон"
                    } else {
                        "Запись без звука"
                    });
                }
            }
            // The action belongs to the button that was pressed. Never
            // reinterpret a held STOP as START after a change on the body.
            A::RecSony => self.send_camera(Command::Start, Purpose::Record),
            A::StopSony => self.send_camera(Command::Stop, Purpose::Record),
            A::Play => self.play(),
            A::Bright => {
                self.m.bright = !self.m.bright;
                self.host(Output::Brightness(self.m.bright));
            }
            A::Clean => {
                self.m.set_clean(!self.m.clean);
                self.drag = None;
                self.changed();
            }
            A::Full => self.fullscreen(!self.m.fullscreen),
            A::Reset => {
                self.m.prefs.reset_tools();
                self.conversion_budget(self.m.prefs.budget().fps);
                self.m.framing = Framing::default();
                self.persist();
                self.changed();
                self.notify("Ассистенты сброшены");
            }
            A::Measure => {
                if self.m.measuring {
                    self.end_measurement();
                } else if self.m.frozen || !self.m.source.live() {
                    self.notify("Для замера подключи Sony или открой видео");
                } else {
                    self.m.measuring = true;
                    self.stats.start();
                    self.m.open(None);
                    self.notify("Замер идёт 10 секунд");
                }
            }
            A::Command("sd") => self.send_camera(Command::Photo, Purpose::Card),
            A::Command(text) => {
                if let Ok(cmd) = text.parse::<Command>() {
                    let purpose = if matches!(cmd, Command::Photo) {
                        Purpose::Shutter
                    } else {
                        Purpose::Normal
                    };
                    self.send_camera(cmd, purpose);
                }
            }
            A::SetParam(key, v) => {
                self.m.selector = None;
                self.m.list_scroll = 0.;
                self.send_camera(Command::Set(key.into(), v), Purpose::Normal);
            }
            #[cfg(windows)]
            A::Photo(a) => self.photo_action(a),
        }
        self.host_awake();
        self.sync_mode();
    }
    fn host_awake(&mut self) {
        if self.m.screen.mobile {
            let flag = self.m.prefs.on(Key::Awake);
            if flag != self.keep_awake {
                self.keep_awake = flag;
                self.host(Output::Awake(flag));
            }
        }
    }
    pub(super) fn fullscreen(&mut self, on: bool) {
        if self.m.fullscreen != on && !self.m.screen.mobile {
            self.m.fullscreen = on;
            self.host(Output::Fullscreen(on));
            self.dirty = true;
        }
    }
    fn pause_media_frame(&mut self) {
        if let Some(input) = &mut self.media.input {
            input.set_paused(true);
        }
        if let Some(player) = &mut self.media.player {
            player.set_playing(false);
            self.m.media.playing = false;
        }
        self.media.movie_due = None;
        self.drop_packet();
    }
    fn resume_media_frame(&mut self) {
        if let Some(input) = &mut self.media.input {
            input.set_paused(false);
            self.m.camera.waiting = true;
        }
        if let Some(player) = &mut self.media.player {
            player.set_playing(true);
            self.m.media.playing = true;
        }
        if self.media.player.is_some() || self.media.input.is_some() {
            self.media.movie_due = Some(Instant::now());
        }
    }
    pub(super) fn text(&mut self, s: &str) {
        if self.m.page != Some(Page::Sources) || !self.m.camera.keyboard {
            return;
        }
        for c in s.chars() {
            self.m.camera.edit_ip(c);
        }
        self.dirty = true;
    }
    pub(super) fn back(&mut self) {
        if self.m.selector.is_some() {
            self.action(A::Dismiss);
        } else if self.m.camera.keyboard {
            self.m.camera.keyboard = false;
            self.dirty = true;
        } else if self.m.page.is_some() {
            self.action(A::Close);
        } else if self.m.clean {
            self.action(A::Clean);
        } else if self.m.photo() {
            #[cfg(windows)]
            if self.m.review() {
                self.photo_action(P::Live);
            } else {
                self.photo_action(P::Leave);
            }
        } else if self.m.screen.mobile && (self.m.media.recording || self.m.media.changing) {
            self.stop_recording();
        } else if self.m.screen.mobile && self.m.media.saving {
            self.notify("Сохраняю файл…");
        } else if self.m.frozen {
            self.action(A::Freeze);
        } else if self.m.fullscreen {
            self.fullscreen(false);
        } else if self.m.screen.mobile {
            self.host(Output::Background);
        }
    }
    pub(super) fn key(&mut self, k: KeyPress) {
        if k.code == 27 {
            if !k.repeat {
                self.back();
            }
            return;
        }
        if let Some(sel) = self.m.selector {
            self.picker_key(sel, k);
            return;
        }
        if self.m.page.is_some() {
            if self.m.camera.keyboard {
                let c = &mut self.m.camera;
                let all = std::mem::take(&mut c.ip_all);
                match k.code {
                    8 | 46 => {
                        c.ip_all = all;
                        c.edit_ip(if k.code == 8 { '⌫' } else { '\u{7f}' });
                    }
                    36 => c.ip_cursor = 0,
                    35 => c.ip_cursor = c.ip.len(),
                    37 => {
                        c.ip_cursor = if all {
                            0
                        } else {
                            c.ip_cursor.saturating_sub(1)
                        }
                    }
                    39 => {
                        c.ip_cursor = if all {
                            c.ip.len()
                        } else {
                            (c.ip_cursor + 1).min(c.ip.len())
                        }
                    }
                    65 if k.ctrl => c.ip_all = true,
                    86 if k.ctrl && !k.repeat => self.host(Output::PasteIp),
                    13 if !k.repeat => self.action(A::Wifi),
                    _ => c.ip_all = all,
                }
                self.dirty = true;
            }
            if matches!(k.code, 33 | 34 | 38 | 40) {
                self.scroll(match k.code {
                    33 => -180.,
                    34 => 180.,
                    38 => -43.,
                    _ => 43.,
                });
            }
            return;
        }
        if self.m.photo() {
            #[cfg(windows)]
            self.photo_key(k);
            return;
        }
        if k.repeat || k.ctrl {
            return;
        }
        let action = match k.code {
            9 => A::Clean,
            122 => A::Full,
            179 if self.m.source == Source::Movie => A::Play,
            32 if self.m.clean => A::Clean,
            _ if self.m.clean => return,
            32 => A::Freeze,
            49 => A::Zoom,
            90 => A::Toggle(Key::Zebra),
            80 => A::Toggle(Key::Peak),
            71 => A::Toggle(Key::Grid),
            70 => A::Toggle(Key::False),
            76 => A::Toggle(Key::Lut),
            88 => A::Compare,
            73 => A::Inspect,
            86 => A::Toggle(Key::Scopes),
            _ => return,
        };
        self.action(action);
    }
    fn scroll(&mut self, dy: f32) {
        if self.m.selector.is_some() {
            self.m.list_scroll = (self.m.list_scroll + dy).clamp(0., self.hits.list_scroll);
        } else {
            self.m.scroll = (self.m.scroll + dy).clamp(0., self.hits.scroll);
        }
        self.tooltip = false;
        self.dirty = true;
    }
    fn move_slider(&mut self, a: &A, at: Pos2) {
        if let Some(track) = self.hits.slider(a) {
            let t = ((at.x - track.left()) / track.width()).clamp(0., 1.);
            match a {
                A::Slider(k) => {
                    let (min, max, _) = k.bounds();
                    self.set(*k, min + ((max - min) as f32 * t).round() as u8);
                }
                A::Seek => self.seek(t),
                _ => {}
            }
        }
    }
    fn hover(&mut self, at: Option<Pos2>) {
        if self.m.screen.mobile {
            return;
        }
        let current = at.and_then(|p| self.hits.over(p));
        if self.m.hover.and_then(|p| self.hits.over(p)) != current {
            self.dirty = true;
            self.tooltip = false;
            self.tip_at = current
                .as_ref()
                .map(|_| Instant::now() + Duration::from_millis(650));
        }
        self.m.hover = at;
        let hand = (!(self.m.photo() && self.m.clean && self.m.page.is_none()))
            .then(|| current.is_some_and(|a| a != A::Ignore));
        if hand != self.cursor {
            self.cursor = hand;
            self.host(Output::Cursor(hand));
        }
    }
    pub(super) fn pointer(&mut self, kind: Pointer, at: Pos2) {
        let now = Instant::now();
        match kind {
            Pointer::Cancel => {
                // ReleaseCapture sends WM_CAPTURECHANGED even after a normal Up.
                // Don't erase an already submitted focus tap on its way to Sony.
                if self.drag.take().is_some() {
                    self.camera.focus_pending = false;
                    self.m.down = None;
                    self.dirty = true;
                }
            }
            Pointer::Leave => self.hover(None),
            Pointer::Right => {
                if self.hits.over(at) == Some(A::Toggle(Key::Grid)) {
                    self.action(A::Open(Page::Tools(Tab::Frame)));
                }
            }
            Pointer::Wheel(d) => {
                if self.m.page.is_some() || self.m.selector.is_some() {
                    self.scroll(-d * 47.);
                    return;
                }
                #[cfg(windows)]
                if self.m.photo() {
                    if self.hits.strip.is_some_and(|r| r.contains(at)) {
                        if !self.m.photo_scanning() {
                            self.photo_action(P::Step(if d < 0. { 1 } else { -1 }));
                        }
                    } else if self.m.review() {
                        self.zoom_photo(at, self.m.layout().pixel_scale * 1.25f32.powf(d));
                    }
                    return;
                }
                if !self.m.clean && self.m.layout().image.contains(at) {
                    self.magnify(at, 1.25f32.powf(d));
                }
            }
            Pointer::Magnify(factor) => {
                self.drag = None;
                self.m.down = None;
                if self.m.page.is_none() && !self.m.clean && self.m.selector.is_none() {
                    self.magnify(at, factor);
                }
            }
            Pointer::Double => {
                #[cfg(windows)]
                if self.m.review() && self.hits.over(at).is_none() {
                    self.toggle_photo_zoom(at);
                    return;
                }
                self.pointer(Pointer::Down, at);
            }
            Pointer::Down => {
                self.camera.focus_pending = false;
                self.hover(Some(at));
                let control = self.hits.over(at);
                self.m.down = control.clone();
                self.m.focus = None;
                let origin_point = self.m.point;
                let origin_split = self.m.split;
                let inside = self.m.layout().image.contains(at);
                let focus = (inside && control.is_none() && self.m.can_focus())
                    .then_some(self.camera.serial);
                if let Some(a) = &control {
                    self.move_slider(a, at);
                } else if (!self.m.clean || self.m.review()) && inside {
                    self.m.point = self.m.layout().local(at);

                    if self.m.compare {
                        self.m.split = self.m.point.x;
                    }
                    #[cfg(windows)]
                    if self.m.review() {
                        self.m.studio.automatic = None;
                    }
                }
                self.drag = Some(Drag {
                    at: now,
                    down: at,
                    last: at,
                    origin: self.m.framing,
                    origin_point,
                    origin_split,
                    focus,
                    control,
                    scrolling: false,
                });
                self.dirty = true;
            }
            Pointer::Move => {
                self.hover(Some(at));
                let Some(mut drag) = self.drag.take() else {
                    return;
                };
                let delta = at - drag.last;
                drag.last = at;
                if (at - drag.down).length() >= 8. {
                    drag.focus = None;
                    if drag.control.is_none() {
                        drag.scrolling = true;
                    }
                }
                if let Some(a @ (A::Slider(_) | A::Seek)) = &drag.control {
                    self.move_slider(a, at);
                } else if self.m.page.is_some() || self.m.selector.is_some() {
                    if drag.scrolling || (at.y - drag.down.y).abs() >= 5. {
                        drag.scrolling = true;
                        self.m.down = None;
                        self.scroll(-delta.y);
                    }
                } else if drag.control.is_none() && (!self.m.clean || self.m.review()) {
                    let v = self.m.layout();
                    self.m.point = v.local(at);
                    if self.m.compare {
                        self.m.split = self.m.point.x;
                    } else if !self.m.inspector && (self.m.framing.zoom > 1. || self.m.review()) {
                        self.m.framing.pan(v, delta);
                        self.m.focus = None;
                    }

                    self.dirty = true;
                }
                self.drag = Some(drag);
            }
            Pointer::Up => {
                let Some(drag) = self.drag.take() else {
                    return;
                };
                self.m.down = None;
                self.dirty = true;
                let delta = at - drag.down;
                if let Some(a) = drag.control {
                    if drag.scrolling {
                        return;
                    }
                    if matches!(a, A::Seek | A::Slider(_)) {
                        self.move_slider(&a, at);
                        return;
                    }
                    if self.hits.over(at) != Some(a.clone()) {
                        return;
                    }
                    if a == A::Toggle(Key::Grid) && now - drag.at >= Duration::from_millis(480) {
                        self.action(A::Open(Page::Tools(Tab::Frame)));
                    } else {
                        self.action(a);
                    }
                } else if self.m.photo() && self.m.clean && delta.length() < 5. && !drag.scrolling {
                    self.action(A::Clean);
                } else if self.m.screen.mobile
                    && delta.y.abs() >= 46f32.max(delta.x.abs() * 1.6)
                    && (delta.y > 0.) != self.m.clean
                {
                    self.m.framing = drag.origin;
                    self.m.point = drag.origin_point;
                    self.m.split = drag.origin_split;
                    self.action(A::Clean);
                } else if delta.length() < 8.
                    && drag.focus == Some(self.camera.serial)
                    && self.m.layout().image.contains(at)
                    && self.m.can_focus()
                {
                    let v = self.m.layout();
                    let p = v.source(at);
                    self.send_camera(
                        Command::Tap((p.x * 639.).round() as u16, (p.y * 479.).round() as u16),
                        Purpose::Focus(v.local(at), v.uv),
                    );
                }
            }
        }
    }
    fn magnify(&mut self, at: Pos2, factor: f32) {
        if !factor.is_finite() || factor <= 0. {
            return;
        }
        let v = self.m.layout();
        #[cfg(windows)]
        if self.m.review() {
            self.zoom_photo(at, v.pixel_scale * factor);
            return;
        }
        let anchor = v.source(at);
        self.m.framing.zoom = (self.m.framing.zoom * factor).clamp(1., 8.);
        let next = self.m.layout();
        self.m.framing.center += anchor - next.source(at);
        self.m.framing.pan(next, Vec2::ZERO);

        self.m.focus = None;
        self.dirty = true;
    }
}
