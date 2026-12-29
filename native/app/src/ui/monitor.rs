use super::*;
impl Ui<'_, '_> {
    pub(super) fn sony_title(&self) -> (String, Style) {
        if let Some(alert) = self.m.camera.alert() {
            return (alert, Caution);
        }
        let title = match &self.m.source {
            Source::Sony(Endpoint::Usb) if self.m.camera.online => "ZV-E10 · USB",
            Source::Sony(_) if self.m.camera.online => "ZV-E10 · Wi-Fi",
            _ if self.m.camera.connecting => "Соединение…",
            _ => "Подключить Sony",
        };
        (title.into(), if self.m.camera.online { On } else { Main })
    }
    pub(super) fn rec_style(&self) -> Style {
        if !self.m.camera.rec_ready() {
            Off
        } else if self.m.camera.recording() {
            Red
        } else {
            Record
        }
    }
    pub(super) fn local_style(&self) -> Style {
        if self.m.media.changing {
            Off
        } else if self.m.media.recording {
            Red
        } else {
            Field.enabled(self.m.can_record())
        }
    }
    pub(super) fn desktop(&mut self) {
        let w = self.b.width();
        let h = self.b.height();
        let compact = w < 1110.;
        self.g.fill(rect(0., 0., w, 62.), 0, BG);
        self.g.fill(rect(0., 61., w, 1.), 0, LINE);
        let mut x = if compact { 12. } else { 20. };
        self.g.icon("logo", pos2(x + 15., 31.), 30., LIME);
        x += 39.;
        self.g.text(
            pos2(x, 31.),
            Align2::LEFT_CENTER,
            "L U M A",
            Strong,
            17.,
            INK,
        );
        x += 77.;
        if w >= 1160. {
            self.g.text(
                pos2(x, 32.),
                Align2::LEFT_CENTER,
                "M O N I T O R",
                Strong,
                10.,
                DIM,
            );
            x += 97.;
        }
        let (title, connection) = self.sony_title();
        self.button(
            rect(x, 13., 182., 36.),
            A::Open(Page::Sources),
            "connect",
            &title,
            connection,
        );
        x += 190.;
        #[cfg(windows)]
        {
            self.button(
                rect(x, 11., 82., 40.),
                A::Photo(crate::studio::Action::Enter),
                "camera",
                "Фото",
                Plain,
            );
            x += 90.;
        }
        self.button(
            rect(x, 11., 96., 40.),
            A::Toggle(Key::Log),
            "curve",
            "S-Log2",
            Style::on(self.p.on(Key::Log)),
        );
        x += 104.;
        let clip = if compact { 42. } else { 120. };
        self.button(
            rect(x, 11., clip, 40.),
            A::Toggle(Key::Clip),
            "limits",
            if compact { "" } else { "Клиппинг" },
            Style::on(self.p.on(Key::Clip)),
        );
        x += clip + 8.;
        let mut right = w - 16.;
        for (icon, a, style) in [
            ("full", A::Full, Style::on(self.m.fullscreen)),
            ("lock", A::Clean, Plain),
            (
                "panel",
                A::Toggle(Key::Scopes),
                Style::on(self.p.on(Key::Scopes)),
            ),
        ] {
            right -= 42.;
            self.button(rect(right, 11., 42., 40.), a, icon, "", style);
            right -= 7.;
        }
        let mw = if compact { 43. } else { 98. };
        right -= mw;
        self.button(
            rect(right, 11., mw, 40.),
            A::Open(Page::Media),
            "folder",
            if compact { "" } else { "Медиа" },
            Plain,
        );
        if right > x + 35. {
            self.g.fit_text(
                rect(x, 11., right - x - 5., 40.),
                Align2::LEFT_CENTER,
                &self.m.camera.battery(),
                Mono,
                12.,
                DIM,
            );
        }
        if self.v.dock.is_positive() {
            self.desk_panel();
        }
        self.g.fill(rect(0., h - 68., w, 68.), 0, BG);
        self.g.fill(rect(0., h - 68., w, 1.), 0, LINE);
        let y = h - 54.;
        let mut x = if compact { 10. } else { 20. };
        if !compact {
            let mut size = format!("{}×{}", self.m.size[0], self.m.size[1]);
            if self.m.source.live() && self.m.fps > 0 {
                size.push_str(&format!("  {} fps", self.m.fps));
            }
            self.g
                .text(pos2(x, y + 20.), Align2::LEFT_CENTER, &size, Mono, 12., DIM);
            x += if self.m.source.live() { 148. } else { 94. };
        }
        if self.m.camera.online {
            self.button(
                rect(x, y, if compact { 42. } else { 100. }, 40.),
                A::Open(Page::Controls),
                "camera",
                if compact { "" } else { "Камера" },
                Plain,
            );
            x += if compact { 45. } else { 104. };
        }
        self.button(
            rect(x, y, 72., 40.),
            A::Zoom,
            "zoom",
            &crate::view::zoom_label(self.m.framing.zoom),
            Style::on(self.m.framing.zoom > 1.),
        );
        x += 75.;
        for (a, icon, on) in [
            (A::Inspect, "cross", self.m.inspector),
            (A::Freeze, "pause", self.m.frozen),
            (A::Compare, "split", self.m.compare),
            (A::Still, "save", false),
        ] {
            let disabled = (a == A::Freeze && !self.m.can_freeze())
                || (a == A::Still && !self.m.can_still())
                || (a == A::Compare && !self.m.compare && !self.m.has_frame());
            self.button(
                rect(x, y, 42., 40.),
                a,
                icon,
                "",
                Style::on(on).enabled(!disabled),
            );
            x += 45.;
        }
        if !self.p.on(Key::Scopes) {
            self.button(
                rect(x, y, 42., 40.),
                A::Open(Page::Tools(Tab::Light)),
                "tune",
                "",
                Plain,
            );
        }
        let mut x = w - 18.;
        if self.m.camera.online {
            let rec = self.m.camera.recording();
            let pending = self.m.camera.rec_pending.is_some();
            x -= 125.;
            self.button(
                rect(x, y, 125., 40.),
                if rec { A::StopSony } else { A::RecSony },
                if rec { "stop" } else { "rec" },
                if self.m.camera.status_stale || self.m.camera.status.rec < 0 {
                    "REC ?"
                } else if pending {
                    "Ожидание…"
                } else if rec {
                    "Стоп Sony"
                } else {
                    "REC Sony"
                },
                self.rec_style(),
            );
            x -= 8.;
        }
        let rec = self.m.media.recording;
        x -= 163.;
        self.button(
            rect(x, y, 163., 40.),
            if rec { A::StopPreview } else { A::Record },
            if rec { "stop" } else { "rec" },
            if rec {
                "Остановить"
            } else {
                "Запись превью"
            },
            self.local_style(),
        );
        x -= 50.;
        self.button(
            rect(x, y, 42., 40.),
            A::Mic,
            if self.m.media.mic { "mic" } else { "mute" },
            "",
            Style::on(self.m.media.mic).enabled(self.m.can_configure_rec()),
        );
    }
    fn desk_panel(&mut self) {
        let r = self.v.dock;
        self.g.fill(r, 0, BG);
        self.g.line(r.left_top(), r.left_bottom(), 1., LINE);
        let x = r.left() + 16.;
        let w = r.width() - 32.;
        let shown = if self.p.on(Key::Log) {
            "S-LOG2"
        } else {
            "ВХОД"
        };
        let lut = if self.p.on(Key::Lut) { " + LUT" } else { "" };
        self.g.fit_text(
            rect(x, r.top() + 4., w - 82., 34.),
            Align2::LEFT_CENTER,
            &format!("GPU / {shown}{lut}"),
            Mono,
            11.5,
            DIM,
        );
        self.button(
            rect(x + w - 80., r.top() + 6., 80., 30.),
            A::Open(Page::Tools(Tab::Power)),
            "",
            self.p.label(Key::Power),
            Field,
        );
        for (i, key, scope) in [
            (CHART1, Key::First, self.v.scope),
            (CHART2, Key::Second, self.v.meter2),
        ] {
            let lower = i == CHART2;
            let mode = self.m.meter().modes[(i - CHART1) as usize];
            self.dropdown(
                rect(x, scope.top(), w - 52., 31.),
                Choice(key),
                self.p.label(key),
                Plain,
            );
            if lower {
                self.g.text(
                    pos2(scope.right(), scope.top() + 15.),
                    Align2::RIGHT_CENTER,
                    match mode {
                        2 => "Cb/Cr",
                        3 => "Y · %",
                        _ => "RGB",
                    },
                    Mono,
                    11.,
                    DIM,
                );
            }
            self.chart(
                rect(
                    x,
                    scope.top() + 33.,
                    w,
                    scope.height() - if lower { 43. } else { 63. },
                ),
                i,
                mode,
            );
            if !lower {
                self.levels(rect(x, scope.bottom() - 28., w, 24.));
            }
            self.g
                .line(scope.left_bottom(), scope.right_bottom(), 1., LINE);
        }
        let y = self.v.meter2.bottom() + 4.;
        self.g.text(
            pos2(x, y + 17.),
            Align2::LEFT_CENTER,
            "Ассистенты",
            Strong,
            14.,
            INK,
        );
        self.button(
            rect(x + w - 36., y, 36., 34.),
            A::Open(Page::Tools(Tab::Light)),
            "tune",
            "",
            Plain,
        );
        let y = y + 40.;
        let tw = (w - 12.) / 3.;
        let th = (r.bottom() - y - 20.) * 0.5;
        for (i, (a, ico, label, k)) in [
            (A::Toggle(Key::Zebra), "zebra", "Зебра", Some(Key::Zebra)),
            (A::Toggle(Key::Peak), "peak", "Пикинг", Some(Key::Peak)),
            (
                A::Toggle(Key::False),
                "layers",
                "False color",
                Some(Key::False),
            ),
            (A::Toggle(Key::Grid), "grid", "Сетка", Some(Key::Grid)),
            (A::Toggle(Key::Lut), "cube", "LUT", Some(Key::Lut)),
            (A::Open(Page::Tools(Tab::Color)), "more", "Ещё", None),
        ]
        .into_iter()
        .enumerate()
        {
            let r = rect(
                x + (i % 3) as f32 * (tw + 6.),
                y + (i / 3) as f32 * (th + 6.),
                tw,
                th,
            );
            self.tile(
                r,
                a,
                ico,
                label,
                Style::tile(k.is_some_and(|k| self.p.on(k))),
                8.into(),
            );
        }
    }
}
