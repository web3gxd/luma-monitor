use super::*;
use crate::studio::{Action as P, Studio};
fn act(a: P) -> A {
    A::Photo(a)
}
impl Ui<'_, '_> {
    pub(super) fn photo(&mut self) {
        let s = &self.m.studio;
        let w = self.b.width();
        let h = self.b.height();
        let compact = w < 1130.;
        let left = rect(16., 14., if compact { 290. } else { 342. }, 44.);
        self.group(left);
        self.button(
            rect(20., 19., 76., 34.),
            act(P::Leave),
            "left",
            "Видео",
            Plain,
        );
        self.g.line(pos2(101., 26.), pos2(101., 46.), 1., LINE);
        let sony = self.m.camera.online;
        let (title, connection) = self.sony_title();
        self.button(
            rect(107., 19., if sony { 112. } else { 61. }, 34.),
            A::Open(Page::Sources),
            "",
            if sony { &title } else { "Sony" },
            if sony { connection } else { Plain },
        );
        let x = if sony { 222. } else { 172. };
        let folder = &s.data.folder;
        let name = folder
            .file_name()
            .unwrap_or(folder.as_os_str())
            .to_string_lossy();
        let name = if s.changing {
            "Открываю…".into()
        } else if s.ready() && s.data.subset {
            format!("{name} · {}", s.data.items.len())
        } else if name.is_empty() {
            "Папка или файлы".into()
        } else {
            name.into_owned()
        };
        let dir = rect(x, 19., left.right() - x - 5., 34.);
        self.button(
            dir,
            act(P::Choose),
            "folder",
            &name,
            Plain.enabled(!s.changing),
        );
        if !s.changing
            && !folder.as_os_str().is_empty()
            && self.m.hover.is_some_and(|p| dir.contains(p))
        {
            self.map.tooltip = Some((dir, folder.to_string_lossy().into_owned()));
        }
        let right = rect(
            w - 16. - if compact { 409. } else { 481. },
            14.,
            if compact { 409. } else { 481. },
            44.,
        );
        self.group(right);
        let mut x = right.left() + 4.;
        for (len, a, icon, label, style) in [
            (48., act(P::Live), "", "LIVE", Style::on(!self.m.review())),
            (
                99.,
                A::Select(Choice(Key::Duration)),
                "",
                self.p.label(Key::Duration),
                Field,
            ),
            (
                if compact { 46. } else { 80. },
                A::Toggle(Key::PhotoScopes),
                "panel",
                if compact { "" } else { "Скопы" },
                Style::on(self.p.on(Key::PhotoScopes)),
            ),
            (
                71.,
                A::Toggle(Key::PhotoClip),
                "limits",
                "CLIP",
                Style::on(self.p.on(Key::PhotoClip)),
            ),
            (
                if compact { 43. } else { 81. },
                A::Clean,
                "monitor",
                if compact { "" } else { "Clean" },
                Plain,
            ),
            (38., A::Full, "full", "", Plain),
            (38., A::Open(Page::PhotoOptions), "tune", "", Plain),
        ] {
            let z = rect(x, 19., len, 34.);
            if let A::Select(sel) = a {
                self.dropdown(z, sel, label, style);
            } else {
                self.button(z, a, icon, label, style);
            }
            x += len + 3.;
        }
        let mut caption;
        let kind;
        if let Some(it) = s.current() {
            kind = if it.embedded {
                "ARW · ВСТРОЕННЫЙ"
            } else if it.raw {
                "ARW + JPEG"
            } else {
                "JPEG"
            };
            caption = format!("{}   {} × {}", it.name, s.original[0], s.original[1]);
            if s.conflict(it.id) {
                caption.push_str("   XMP изменён");
            } else if it.raw && it.rating.stars < 0 {
                caption.push_str("   XMP защищён");
            }
        } else if s.opening.is_some() {
            kind = "";
            caption = "Открываю кадр…".into();
        } else {
            kind = if !self.m.warning.is_empty() {
                "НЕТ СИГНАЛА"
            } else if self.m.camera.waiting || self.m.camera.connecting {
                "ОЖИДАНИЕ"
            } else if sony {
                "LIVE"
            } else if matches!(self.m.source, Source::Demo) {
                "ДЕМО"
            } else {
                "ПРОСМОТР"
            };
            let status = &self.m.camera.status;
            caption = if !s.ready() {
                "Выбери папку или файлы для просмотра".into()
            } else if !sony && s.data.items.is_empty() {
                "Ожидаю новые кадры".into()
            } else if !sony {
                "Просмотр папки".into()
            } else if self.m.camera.status_stale {
                "Жду данные Sony".into()
            } else if status.dest != 17 {
                "Для передачи выбери PC + Camera на Sony".into()
            } else {
                let mut summary = String::from("ZV-E10");
                if (0..=100).contains(&status.battery) {
                    summary.push_str(&format!("   ·   {}%", status.battery));
                }
                if status.photos >= 0 {
                    summary.push_str(&format!("   ·   {} кадров на SD", status.photos));
                }
                summary
            };
        }
        if !caption.is_empty() {
            let x = if kind.is_empty() {
                0.
            } else {
                self.g.width(kind, Mono, 11.5) + 9.
            };
            let z = rect(
                16.,
                66.,
                (x + self.g.width(&caption, Mono, 11.5) + 20.).min(w * 0.68),
                27.,
            );
            self.g.fill(z, 5, alpha(DARK, 200));
            self.g.text(
                z.left_center() + vec2(9., 0.),
                Align2::LEFT_CENTER,
                kind,
                Mono,
                11.5,
                LIME,
            );
            self.g.fit_text(
                rect(25. + x, z.top(), z.width() - x - 18., 27.),
                Align2::LEFT_CENTER,
                &caption,
                Mono,
                11.5,
                INK,
            );
            if let Some(until) = s.automatic {
                let delay = crate::config::REVIEW[self.p.index(Key::Duration)].max(1) as f32;
                let frac = (until
                    .saturating_duration_since(Instant::now())
                    .as_secs_f32()
                    / delay)
                    .min(1.);
                self.g.fill(
                    rect(z.left() + 3., z.bottom() - 1., (z.width() - 6.) * frac, 1.),
                    0,
                    LIME,
                );
            }
        }
        if s.blocked || s.offline {
            let retry = rect(16., 102., 285., 39.);
            self.button(
                retry,
                act(P::Retry),
                "save",
                if s.blocked {
                    "Повторить сохранение снимка"
                } else {
                    "Проверить доступ к папке"
                },
                Red,
            );
        }
        if self.v.scope.is_positive() {
            let area = if self.v.meter2.is_positive() {
                self.v.scope.union(self.v.meter2)
            } else {
                self.v.scope
            };
            self.g.fill(area, 11, alpha(DARK, 200));
            self.g.outline(area, 11, 1., alpha(INK, 36));
            for (i, z) in [(0, self.v.scope), (1, self.v.meter2)] {
                if !z.is_positive() {
                    continue;
                }
                let wave = self.m.meter().modes[i] == 3;
                let pos = z.left_top() + vec2(10., 11.);
                self.g.text(
                    pos,
                    Align2::LEFT_CENTER,
                    if wave { "WAVEFORM" } else { "RGB" },
                    Mono,
                    10.,
                    DIM,
                );
                self.g.text(
                    pos2(z.right() - 10., pos.y),
                    Align2::RIGHT_CENTER,
                    if wave { "Y" } else { "0 – 255" },
                    Mono,
                    10.,
                    DIM,
                );
                self.chart(
                    rect(
                        z.left() + 10.,
                        z.top() + 20.,
                        z.width() - 20.,
                        z.height() - 26.,
                    ),
                    CHART1 + i as u64,
                    if wave { 3 } else { 0 },
                );
            }
        }
        self.ratings();
        let has_cam = sony;
        let (fast_count, units, cam_width) = if w <= 905. {
            (3, 3., w * 0.455)
        } else if w <= 1110. {
            (4, 4.45, (w * 0.492).max(490.))
        } else {
            (5, 5.6, (w * 0.492).clamp(557., 662.))
        };
        let strip_width = if has_cam {
            (w - cam_width - 46.).min(646.)
        } else {
            (w - 268.).min(890.)
        };
        self.strip(rect(16., h - 69., strip_width, 54.));
        if self.m.review() {
            let percent = format!("{:.0}%", self.v.pixel_scale * 100.);
            let stats_width = (self.g.width(&percent, Strong, 12.) + 9.).max(40.);
            let width = 165. + stats_width;
            let z = rect(
                w - 16. - width,
                h - if has_cam { 145. } else { 60. },
                width,
                44.,
            );
            self.group(z);
            let mut x = z.left() + 4.;
            for (len, a, label) in [
                (68., P::Fit, "Вписать".to_string()),
                (27., P::Zoom(1. / 1.35), "−".into()),
                (stats_width, P::One, percent),
                (27., P::Zoom(1.35), "+".into()),
                (35., P::One, "1:1".into()),
            ] {
                self.button(
                    rect(x, z.top() + 5., len, 34.),
                    act(a),
                    "",
                    &label,
                    Style::on(label == "1:1" && self.m.framing.zoom == 1.),
                );
                x += len;
            }
        }
        if has_cam {
            let z = rect(w - 16. - cam_width, h - 92., cam_width, 77.);
            self.group(z);
            let keys = ["shutter", "aperture", "iso", "wb", "ev"];
            let mut x = z.left() + 11.;
            let cam = &self.m.camera;
            let unit = (cam_width - 178.) / units;
            for &key in &keys[..fast_count] {
                let width = unit
                    * if key == "wb" {
                        1.45
                    } else if key == "ev" {
                        1.15
                    } else {
                        1.
                    };
                if let Some(setting) = self.m.camera.status.settings.get(key) {
                    let label = PARAMS.iter().find(|(k, _)| *k == key).map_or(key, |p| p.1);
                    self.g.fit_text(
                        rect(x, z.top() + 13., width - 6., 19.),
                        Align2::LEFT_CENTER,
                        label,
                        Body,
                        10.5,
                        DIM,
                    );
                    self.dropdown(
                        rect(x, z.top() + 33., width - 5., 29.),
                        Camera(key),
                        &if cam.status_stale {
                            "—".into()
                        } else {
                            format_value(key, setting.value)
                        },
                        Field.enabled(cam.controls_ready() && !setting.choices.is_empty()),
                    );
                }
                x += width;
            }
            self.button(
                rect(z.right() - 167., z.top() + 21., 72., 34.),
                A::Open(Page::Controls),
                "tune",
                "Sony",
                Plain,
            );
            self.button(
                rect(z.right() - 91., z.top() + 21., 83., 34.),
                A::Command("photo"),
                "camera",
                "Снять",
                Main.enabled(self.m.shutter_check().is_ok()),
            );
        }
    }
    fn ratings(&mut self) {
        let s = &self.m.studio;
        if s.selected.is_none() && s.edits.is_empty() {
            return;
        }
        let active = s.can_edit();
        let m = s.current().map(|it| s.mark(it)).unwrap_or_default();
        let label = if s.saving {
            "Запись…".into()
        } else if s.edits.is_empty() {
            "XMP".into()
        } else {
            format!("Записать XMP · {}", s.edits.len())
        };
        let len = (self.g.width(&label, Strong, 12.) + 18.).max(46.);
        let z = rect(16., self.b.bottom() - 122., 251. + len, 44.);
        self.group(z);
        let mut x = z.left() + 5.;
        for (n, width, icon, lab) in [
            (1, 49., "flag", "P"),
            (0, 34., "", "U"),
            (-1, 34., "close", ""),
        ] {
            let r = rect(x, z.top() + 5., width, 34.);
            let a = act(P::Pick(n));
            if active && n == -1 && m.pick == n {
                let reject = rgb(255, 118, 110);
                self.surface(r, 7.into(), &a, Plain, "Брак · X");
                self.g.fill(r, 7, alpha(reject, 32));
                self.g.outline(r, 7, 1., alpha(reject, 153));
                self.g.icon(icon, r.center(), 16., reject);
            } else {
                self.button(r, a, icon, lab, Style::on(n == m.pick).enabled(active));
            }
            x += width;
        }
        x += 4.;
        self.g
            .line(pos2(x, z.top() + 11.), pos2(x, z.bottom() - 11.), 1., LINE);
        x += 4.;
        for i in 1..=5 {
            let r = rect(x, z.top() + 5., 22.5, 34.);
            if active {
                self.hit(r, act(P::Stars(i)), "Рейтинг");
            }
            self.g.icon(
                "star",
                r.center(),
                17.,
                if m.stars >= i { LIME } else { rgb(87, 92, 95) },
            );
            x += 22.5;
        }
        self.button(
            rect(x, z.top() + 5., len, 34.),
            act(P::Apply),
            "",
            &label,
            Style::on(!s.edits.is_empty()).enabled(!s.edits.is_empty() && !s.saving),
        );
    }
    fn strip(&mut self, r: Rect) {
        self.group(r);
        self.map.strip = Some(r);
        let s = &self.m.studio;
        let scanning = self.m.photo_scanning();
        let count = s.strip_count(r.width());
        let ids = s.window(count);
        let mut x = r.left() + 4.;
        self.button(
            rect(x, r.top() + 10., 27., 34.),
            act(P::Step(-1)),
            "left",
            "",
            Plain.enabled(s.neighbour(-1).is_some()),
        );
        x += 30.;
        for &id in ids {
            let Some(it) = s.item(id) else {
                continue;
            };
            let z = rect(x, r.top() + 5., 64., 44.);
            self.g.fill(z, 4, DARK);
            if scanning {
                self.hit(z, A::Ignore, "");
            } else {
                self.surface(z, 4.into(), &act(P::Open(id)), Plain, &it.name);
            }
            if let Some((_, [w, h])) = s.thumbs.get(&id) {
                let a = fit(z.shrink(2.), *w as f32 / (*h).max(1) as f32, false);
                self.g.image(Studio::thumb_key(id), a, ALL);
            } else {
                self.g
                    .fit_text(z.shrink(3.), Align2::CENTER_CENTER, &it.name, Mono, 9., DIM);
            }
            let mark = s.mark(it);
            let chosen = !scanning && s.selected == Some(id);
            let pending = !scanning && s.opening.is_some_and(|p| p.id == id);
            if s.edits.contains_key(&id) {
                self.g.fill(
                    rect(z.right() - 10., z.top() + 4., 6., 6.),
                    3,
                    if s.conflict(id) { RED } else { LIME },
                );
            }
            if mark.pick != 0 || mark.stars > 0 {
                let badge = rect(
                    x + 3.,
                    z.bottom() - 18.,
                    if mark.stars > 0 { 36. } else { 16. },
                    16.,
                );
                self.g.fill(badge, 4, alpha(DARK, 195));
                if mark.pick != 0 {
                    self.g.icon(
                        if mark.pick == 1 { "flag" } else { "close" },
                        badge.left_center() + vec2(7., 0.),
                        11.,
                        if mark.pick == 1 { INK } else { RED },
                    );
                }
                if mark.stars > 0 {
                    self.g.text(
                        badge.right_center() - vec2(13., 0.),
                        Align2::RIGHT_CENTER,
                        &mark.stars.to_string(),
                        Mono,
                        10.,
                        INK,
                    );
                    self.g
                        .icon("star", badge.right_center() - vec2(7., 0.), 10., INK);
                }
            }
            self.g.outline(
                z,
                4,
                if chosen || pending { 2. } else { 1. },
                if chosen {
                    LIME
                } else if pending {
                    INK
                } else {
                    LINE
                },
            );
            if scanning {
                self.g.fill(z, 4, alpha(DARK, 166));
            }
            x += 68.;
        }
        if ids.is_empty() {
            let label = if s.data.unread_stars && self.p.get(Key::Filter) == 4 {
                "Читаю XMP…"
            } else if s.ready() {
                "Нет кадров"
            } else {
                "Папка или файлы"
            };
            self.button(
                rect(x, r.top() + 10., r.width() - 221., 34.),
                act(P::Choose),
                "folder",
                label,
                Plain,
            );
        }
        let counter = s.counter_width();
        let next = r.right() - 126. - counter;
        self.button(
            rect(next, r.top() + 10., 27., 34.),
            act(P::Step(1)),
            "right",
            "",
            Plain.enabled(s.neighbour(1).is_some()),
        );
        let index = match s.position() {
            Some(i) => format!("{} / {}", i + 1, s.filtered.len()),
            None => format!("– / {}", s.filtered.len()),
        };
        self.g.fit_text(
            rect(next + 29., r.top(), counter, r.height()),
            Align2::CENTER_CENTER,
            &index,
            Mono,
            11.,
            DIM,
        );
        self.dropdown(
            rect(r.right() - 94., r.top() + 10., 89., 34.),
            Choice(Key::Filter),
            self.p.label(Key::Filter),
            Field,
        );
    }
}
