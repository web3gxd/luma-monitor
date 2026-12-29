use super::*;
use crate::config::MATTE;
impl Ui<'_, '_> {
    pub(super) fn guides(&mut self) {
        let r = self.v.image;
        self.g.clip = r;
        if self.m.compare {
            let end = r.left() + self.m.split * r.width();
            self.g.clip.max.x = end;
            self.g.image(ORIGINAL, r, self.v.uv);
            self.g.clip = r;
            self.g
                .line(pos2(end, r.top()), pos2(end, r.bottom()), 2., INK);
        }
        let aspect = MATTE[self.p.index(Key::Mask)];
        let frame = if aspect > 0. {
            fit(r, aspect, false)
        } else {
            r
        };
        let matte = alpha(Color32::BLACK, 187);
        for (min, max) in [
            (r.min, pos2(frame.left(), r.bottom())),
            (pos2(frame.right(), r.top()), r.max),
            (r.min, pos2(r.right(), frame.top())),
            (pos2(r.left(), frame.bottom()), r.max),
        ] {
            self.g.fill(Rect::from_min_max(min, max), 0, matte);
        }
        if self.p.on(Key::Grid) {
            let grid: &[f32] = match self.p.get(Key::Lines) {
                0 => &[1. / 3., 2. / 3.],
                1 => &[0.25, 0.5, 0.75],
                2 => &[0.382, 0.618],
                _ => &[1. / 6., 2. / 6., 0.5, 4. / 6., 5. / 6.],
            };
            for &k in grid {
                let p = frame.min + frame.size() * k;
                self.g.line(
                    pos2(p.x, frame.top()),
                    pos2(p.x, frame.bottom()),
                    0.85,
                    alpha(INK, 136),
                );
                self.g.line(
                    pos2(frame.left(), p.y),
                    pos2(frame.right(), p.y),
                    0.85,
                    alpha(INK, 136),
                );
            }
        }
        if self.p.on(Key::Safe) && !self.p.on(Key::Crop) {
            let zone = Rect::from_center_size(
                frame.center(),
                frame.size() * (self.p.get(Key::SafeSize) as f32 / 100.),
            );
            for dash in Shape::dashed_line(
                &[
                    zone.left_top(),
                    zone.right_top(),
                    zone.right_bottom(),
                    zone.left_bottom(),
                    zone.left_top(),
                ],
                (0.7, alpha(INK, 116)),
                5.,
                5.,
            ) {
                self.g.add(dash);
            }
        }
        let center = self.p.get(Key::Center);
        if center != 3 {
            let c = frame.center();
            for (width, color) in [(3., alpha(DARK, 170)), (1.35, INK)] {
                if center != 0 {
                    for d in [Vec2::X, Vec2::Y, -Vec2::X, -Vec2::Y] {
                        self.g.line(
                            c + d * if center == 2 { 4. } else { 0. },
                            c + d * 11.,
                            width,
                            color,
                        );
                    }
                }
                if center != 1 {
                    self.g.circle(c, 1.3 + width * 0.5, color);
                }
            }
        }
        if let Some((point, until)) = self.m.focus
            && until > Instant::now()
        {
            self.g.outline(
                Rect::from_center_size(r.min + r.size() * point, r.size() * vec2(0.07, 0.1)),
                1,
                2.,
                LIME,
            );
        }
        let mobile = self.m.screen.mobile;
        let edge = mobile && self.p.get(Key::Layout) == 2 && !self.m.screen.portrait();
        let gap = if mobile { 8. } else { 14. };
        let mut area = r.shrink(gap);
        if edge {
            area.min.x = area.left().max(64.);
            area.max.x = area.right().min(self.b.right() - 64.);
        } else if mobile && self.v.dock.is_positive() && !self.m.screen.portrait() {
            area.max.x = area.right().min(self.v.dock.left() - gap);
        }
        if mobile {
            let corners = self.m.screen.corners(r, 0.);
            let inset = |z: u8| z as f32 * 0.58 + 2.;
            area.min.x = area
                .left()
                .max(r.left() + inset(corners.nw.max(corners.sw)));
            area.max.x = area
                .right()
                .min(r.right() - inset(corners.ne.max(corners.se)));
        }
        let osd = self.p.on(Key::Osd);
        let tag = |g: &mut Paint<'_>,
                   at: Pos2,
                   right: bool,
                   s: &str,
                   fg: Color32,
                   bg: Color32,
                   limit: f32| {
            let fs = if mobile { 10.5 } else { 11.5 };
            let w = (g.width(s, Mono, fs) + 17.).min(limit.max(30.));
            let h = if mobile { 22. } else { 25. };
            let z = rect(at.x - if right { w } else { 0. }, at.y, w, h);
            g.fill(z, 4, bg);
            g.fit_text(
                z.shrink2(vec2(5., 1.)),
                Align2::CENTER_CENTER,
                s,
                Mono,
                fs,
                fg,
            );
        };
        let c = &self.m.camera;
        let alert = if mobile { c.alert() } else { None };
        let keep_badge = self.m.source == Source::Demo || self.m.frozen || c.waiting;
        if keep_badge || (osd && alert.is_none()) {
            tag(
                &mut self.g,
                area.min,
                false,
                self.m.badge(),
                INK,
                alpha(DARK, 213),
                area.width() * 0.49,
            );
        }
        if let Some(label) = alert {
            tag(
                &mut self.g,
                area.min + vec2(0., if keep_badge { 26. } else { 0. }),
                false,
                &label,
                INK,
                rgb(134, 74, 8),
                area.width() * 0.49,
            );
        }
        let lost = c.status_stale && c.status.rec >= 0;
        let badge = c.online && (lost || matches!(c.status.rec, 1 | 2));
        if badge {
            let label = if lost {
                "REC ? · SONY"
            } else if c.recording() {
                "● REC SONY"
            } else {
                "ОШИБКА REC"
            };
            tag(
                &mut self.g,
                area.right_top(),
                true,
                label,
                INK,
                if lost {
                    rgb(139, 79, 10)
                } else {
                    rgb(198, 29, 49)
                },
                area.width() * 0.45,
            );
        }
        if self.m.media.recording {
            let label = format!("● ПРЕВЬЮ  {}", timecode(self.m.media.elapsed as f64));
            let dy = if badge { 28. } else { 0. };
            tag(
                &mut self.g,
                area.right_top() + vec2(0., dy),
                true,
                &label,
                INK,
                rgb(166, 36, 47),
                area.width() * 0.49,
            );
        }
        if self.m.camera.recording() {
            let inset = if mobile { 2. } else { 0. };
            let corners = self.m.screen.corners(r, inset);
            self.g.outline(r.shrink(inset), corners, 3., RED);
        }
        let has_player = self.m.source == Source::Movie;
        let bottom = area.bottom() - if has_player { 47. } else { 0. };
        let free = if self.v.scope.intersects(r) && self.v.scope.bottom() > bottom - 40. {
            area.left().max(self.v.scope.right() + 5.)
        } else {
            area.left()
        };
        let width = (area.right() - free).max(0.);
        if osd && self.m.camera.online && width > 80. {
            let s = self.m.camera.telemetry();
            if !s.is_empty() {
                tag(
                    &mut self.g,
                    pos2(area.right(), bottom - 24.),
                    true,
                    &s,
                    INK,
                    alpha(DARK, 205),
                    width,
                );
            }
        }
        let y = bottom
            - if osd && self.m.camera.online {
                55.
            } else {
                30.
            };
        if self.m.inspector {
            self.g.add(Shape::circle_stroke(
                r.min + r.size() * self.m.point,
                9.,
                (1.3, INK),
            ));
            let [red, green, blue, _] = self.m.reading.pixel;
            let s = format!("RGB {red} {green} {blue}   Y {:.1}%", self.m.reading.luma());
            let w = width.min(202.);
            tag(
                &mut self.g,
                pos2(free + (width - w) * 0.5, y),
                false,
                &s,
                INK,
                alpha(DARK, 220),
                w,
            );
        } else if self.p.on(Key::False) && width > 92. {
            let w = width.min(260.);
            let legend = rect(free + (width - w) * 0.5, y, w, 20.);
            self.g.fill(legend, 4, alpha(DARK, 205));
            let colors = [
                rgb(124, 40, 175),
                rgb(36, 94, 226),
                rgb(58, 58, 58),
                rgb(83, 83, 83),
                rgb(49, 155, 101),
                rgb(123, 123, 123),
                rgb(210, 133, 146),
                rgb(193, 193, 193),
                rgb(213, 196, 52),
                rgb(220, 37, 52),
            ];
            for (i, &color) in colors.iter().enumerate() {
                let z = rect(legend.left() + w * i as f32 / 10., y, w / 10. + 0.25, 20.);
                self.g.fill(z, 0, color);
                self.g.fit_text(
                    z,
                    Align2::CENTER_CENTER,
                    ["0", "10", "20", "30", "40", "50", "60", "75", "90", "100"][i],
                    Mono,
                    9.,
                    if (6..9).contains(&i) { DARK } else { INK },
                );
            }
        }
        if has_player {
            self.g.clip = self.b;
            let bar = self.v.player(&self.m.screen);
            let x = bar.left();
            self.g.fill(bar, 9, alpha(BG, 223));
            self.button(
                rect(x + 2., bar.top() + 1., 37., 37.),
                A::Play,
                if self.m.media.playing {
                    "pause"
                } else {
                    "play"
                },
                "",
                Plain,
            );
            let elapsed = timecode(self.m.media.position);
            self.g.text(
                bar.right_center() - vec2(9., 0.),
                Align2::RIGHT_CENTER,
                &elapsed,
                Mono,
                11.,
                INK,
            );
            let seek = rect(x + 46., bar.top(), bar.width() - 121., bar.height());
            if seek.is_positive() {
                self.hit(seek, A::Seek, "Время");
                let t =
                    (self.m.media.position / self.m.media.duration.max(0.1)).clamp(0., 1.) as f32;
                let at = seek.left_center() + vec2(t * seek.width(), 0.);
                self.g
                    .line(seek.left_center(), seek.right_center(), 3., LINE);
                self.g.line(seek.left_center(), at, 3., LIME);
                self.g.circle(at, 5., LIME);
            }
        }
        self.g.clip = self.b;
    }
}
