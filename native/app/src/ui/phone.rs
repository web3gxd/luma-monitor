use super::*;

/// Split controls *between* rows around the lens rather than shifting a single
/// button, which would place other targets in the cutout on reverse landscape.
fn rows(area: Rect, n: usize, cols: usize, short_first: bool) -> Vec<Rect> {
    if n == 0 {
        return vec![];
    }
    let count = n.div_ceil(cols);
    let mut sizes = vec![cols; count];
    let mut excess = count * cols - n;
    for i in 0..count {
        if excess == 0 {
            break;
        }
        let j = if (i % 2 == 0) == short_first {
            i / 2
        } else {
            count - 1 - i / 2
        };
        sizes[j] -= 1;
        excess -= 1;
    }
    sizes[count - 1] -= excess;
    let gap = if area.height() / (count as f32) < 39. {
        2.
    } else {
        4.
    };
    let height = (area.height() + gap) / count as f32;
    let mut result = Vec::with_capacity(n);
    for (i, len) in sizes.into_iter().enumerate() {
        let step = (area.width() + gap) / len as f32;
        for j in 0..len {
            result.push(rect(
                area.left() + step * j as f32,
                area.top() + i as f32 * height,
                step - gap,
                height - gap,
            ));
        }
    }
    result
}
fn cells(area: Rect, n: usize, cols: usize, cuts: &[Rect]) -> Vec<Rect> {
    let Some(cut) = cuts.iter().find(|c| c.intersects(area)) else {
        return rows(area, n, cols, true);
    };
    let above = Rect::from_min_max(
        area.min,
        pos2(area.right(), (cut.top() - 7.).max(area.top())),
    );
    let below = Rect::from_min_max(
        pos2(area.left(), (cut.bottom() + 7.).min(area.bottom())),
        area.max,
    );
    let mut best = vec![];
    let mut score = f32::NEG_INFINITY;
    for top in 0..=n {
        let mut v = rows(above, top, cols, true);
        v.extend(rows(below, n - top, cols, false));
        let min = v
            .iter()
            .map(|r| r.height().min(r.width()))
            .fold(f32::INFINITY, f32::min);
        let balance =
            (above.height() * (n - top) as f32 - below.height() * top as f32).abs() / area.height();
        if min - balance > score {
            score = min - balance;
            best = v;
        }
    }
    best
}
impl Ui<'_, '_> {
    pub(super) fn phone(&mut self) {
        let dock = self.v.dock;
        let edge = self.p.get(Key::Layout) == 2 && !self.m.screen.portrait();
        if self.v.scope.is_positive() {
            self.phone_chart();
        }
        let online = self.m.camera.online;
        let tile = |k| Style::tile(self.p.on(k));
        let title = format!("{}/3", self.p.index(Key::Layout) + 1);
        let zoom = crate::view::zoom_label(self.m.framing.zoom);
        let source = (
            A::Open(Page::Sources),
            "connect",
            "SONY",
            if online { On } else { Main },
        );
        let layout = (A::Cycle(Key::Layout), "layout", title.as_str(), Tile);
        let menu = (A::Open(Page::Tools(Tab::Frame)), "more", "МЕНЮ", Tile);
        let scope = (A::Toggle(Key::Scopes), "panel", "СКОП", tile(Key::Scopes));
        let log = (A::Toggle(Key::Log), "curve", "S-LOG2", tile(Key::Log));
        let clip = (A::Toggle(Key::Clip), "limits", "CLIP", tile(Key::Clip));
        let peak = (A::Toggle(Key::Peak), "peak", "PEAK", tile(Key::Peak));
        let fc = (A::Toggle(Key::False), "layers", "FALSE", tile(Key::False));
        let zebra = (A::Toggle(Key::Zebra), "zebra", "ZEBRA", tile(Key::Zebra));
        let grid = (A::Toggle(Key::Grid), "grid", "СЕТКА", tile(Key::Grid));
        let enlarge = (
            A::Zoom,
            "zoom",
            zoom.as_str(),
            Style::tile(self.m.framing.zoom > 1.),
        );
        let bright = (A::Bright, "sun", "СВЕТ", Style::tile(self.m.bright));
        let compare = (A::Compare, "split", "A/B", Style::tile(self.m.compare));
        let cam = (A::Open(Page::Controls), "camera", "CAM", Tile);
        let rec = if self.m.camera.recording() {
            (
                A::StopSony,
                "stop",
                if self.m.camera.rec_pending.is_some() {
                    "…"
                } else {
                    "СТОП"
                },
                self.rec_style(),
            )
        } else {
            (
                A::RecSony,
                "rec",
                if self.m.camera.status_stale || self.m.camera.status.rec < 0 {
                    "REC ?"
                } else if self.m.camera.rec_pending.is_some() {
                    "…"
                } else {
                    "REC"
                },
                self.rec_style(),
            )
        };
        let files = (A::Open(Page::Media), "folder", "МЕДИА", Tile);
        let shot = (A::Still, "save", "КАДР", Tile.enabled(self.m.can_still()));
        if edge {
            let width = if self.b.height() < 367. { 48. } else { 53. };
            let left = rect(5., 6., width, self.b.height() - 12.);
            let right = rect(
                self.b.right() - width - 5.,
                6.,
                width,
                self.b.height() - 12.,
            );
            self.pad(
                left,
                1,
                vec![source, log, clip, peak, fc, zebra, grid, enlarge],
            );
            let mut list = vec![menu, layout, bright, scope];
            if online {
                list.extend([cam, rec, compare, files]);
            } else {
                list.extend([compare, files, shot]);
            }
            self.pad(right, 1, list);
        } else {
            let mut list = vec![
                source, layout, menu, scope, log, clip, peak, fc, zebra, grid, enlarge, bright,
                compare,
            ];
            if online {
                list.extend([cam, rec, files]);
            } else {
                list.extend([shot, files]);
            }
            let cols = if self.m.screen.portrait() {
                if list.len() == 15 { 5 } else { 4 }
            } else if dock.width() >= 205. {
                4
            } else if dock.width() >= 149. {
                3
            } else {
                2
            };
            let area = if self.m.screen.portrait() {
                dock
            } else {
                dock.shrink(6.)
            };
            self.g.fill(
                dock,
                0,
                alpha(
                    DARK,
                    if dock.intersects(self.v.image) && self.v.image.right() > dock.left() + 1. {
                        166
                    } else {
                        255
                    },
                ),
            );
            self.pad(area, cols, list);
        }
    }
    fn pad(&mut self, area: Rect, cols: usize, list: Vec<(A, &str, &str, Style)>) {
        let boxes = cells(area, list.len(), cols, &self.m.screen.cuts);
        for (r, (action, ico, label, style)) in boxes.into_iter().zip(list) {
            let mut c = self.m.screen.corners(r, 0.);
            let max = r.height().min(r.width()).floor().max(8.) as u8 - 6;
            for x in [&mut c.nw, &mut c.ne, &mut c.se, &mut c.sw] {
                *x = (*x).min(max).max(8);
            }
            self.tile(r, action, ico, label, style, c);
        }
    }
    fn phone_chart(&mut self) {
        let area = self.v.scope;
        self.hit(area, A::Ignore, "");
        let mut c = self.m.screen.corners(area, 0.);
        for a in [&mut c.nw, &mut c.sw, &mut c.ne, &mut c.se] {
            *a = (*a).max(8);
        }
        self.g.fill(area, c, alpha(DARK, 215));
        self.g.outline(area, c, 0.9, alpha(INK, 33));
        let top = area.top() + 2.;
        let title = rect(
            area.left() + 11.,
            top,
            area.width() - 19. - c.ne as f32 * 0.42,
            22.,
        );
        self.hit(title.expand(3.), A::Select(Choice(Key::First)), "Видеоскоп");
        self.g.fit_text(
            title.shrink2(vec2(5., 0.)),
            Align2::LEFT_CENTER,
            self.p.label(Key::First),
            Strong,
            11.5,
            INK,
        );
        self.g
            .icon("v", title.right_center() - vec2(8., 0.), 15., DIM);
        let bottom = rect(
            area.left() + 9. + c.sw as f32 * 0.39,
            area.bottom() - 20.,
            area.width() - 18. - (c.sw as f32 + c.se as f32) * 0.39,
            16.,
        );
        self.levels(bottom);
        self.chart(
            rect(
                area.left() + 8.,
                title.bottom() + 2.,
                area.width() - 16.,
                (bottom.top() - title.bottom() - 2.).max(12.),
            ),
            CHART1,
            self.p.get(Key::First) as u32,
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_button_on_camera() {
        for n in [15, 16] {
            for w in [108., 180., 220.] {
                let area = rect(6., 6., w, 399.);
                let cut = rect(w - 50., 189., 39., 34.);
                let v = cells(
                    area,
                    n,
                    if w < 145. {
                        2
                    } else if w < 205. {
                        3
                    } else {
                        4
                    },
                    &[cut],
                );
                assert_eq!(v.len(), n);
                assert!(
                    v.iter()
                        .all(|r| !r.intersects(cut) && r.height() >= 32. && r.width() >= 32.)
                );
            }
        }
    }
}
