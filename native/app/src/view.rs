//! All input and drawing share the same logical coordinates. A crop never
//! changes the camera image, a saved image or the signal used by the scopes.
use crate::config::{DESQUEEZE, Key, Preferences};
use epaint::{CornerRadius, Pos2, Rect, Vec2, pos2, vec2};

pub fn zoom_label(zoom: f32) -> String {
    let tenth = (zoom * 10.).round() as u32;
    if tenth.is_multiple_of(10) {
        format!("{}×", tenth / 10)
    } else {
        format!("{:.1}×", tenth as f32 / 10.)
    }
}
pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w.max(0.), h.max(0.)))
}
pub fn fit(area: Rect, aspect: f32, left: bool) -> Rect {
    let w = area.width().min(area.height() * aspect);
    let mut r = Rect::from_center_size(area.center(), vec2(w, w / aspect));
    if left {
        r = r.translate(vec2(area.left() - r.left(), 0.));
    }
    r
}
#[derive(Debug, Clone, PartialEq)]
pub struct Screen {
    pub px: [u32; 2],
    pub scale: f32,
    pub mobile: bool,
    /// tl, tr, br, bl. Coordinates are physical px when reported by the OS.
    pub radius: [f32; 4],
    pub cuts: Vec<Rect>,
}
impl Screen {
    pub fn new(px: [u32; 2], density: f32, mobile: bool, radii: [f32; 4], cuts: Vec<Rect>) -> Self {
        let min = if mobile {
            vec2(320., 300.)
        } else {
            vec2(865., 544.)
        };
        let scale = density
            .min(px[0] as f32 / min.x)
            .min(px[1] as f32 / min.y)
            .max(0.1);
        Self {
            px,
            scale,
            mobile,
            radius: radii.map(|r| r / scale),
            cuts: cuts
                .into_iter()
                .map(|r| {
                    Rect::from_min_max(
                        (r.min.to_vec2() / scale).to_pos2(),
                        (r.max.to_vec2() / scale).to_pos2(),
                    )
                })
                .collect(),
        }
    }
    pub fn fit_scale(&self, source: [u32; 2]) -> f32 {
        (self.px[0] as f32 / source[0].max(1) as f32)
            .min(self.px[1] as f32 / source[1].max(1) as f32)
    }
    pub fn bound_zoom(&self, source: [u32; 2], scale: f32) -> f32 {
        let fit = self.fit_scale(source);
        if scale <= 0. {
            return 0.;
        }
        let z = scale.clamp(fit.min(1.), (20. * fit).max(1.));
        if (z - fit).abs() < 0.0001 && z != 1. {
            0.
        } else {
            z
        }
    }
    pub fn bounds(&self) -> Rect {
        rect(
            0.,
            0.,
            self.px[0] as f32 / self.scale,
            self.px[1] as f32 / self.scale,
        )
    }
    pub fn portrait(&self) -> bool {
        self.mobile && self.px[0] <= self.px[1]
    }
    pub fn corners(&self, r: Rect, inset: f32) -> CornerRadius {
        let b = self.bounds();
        let d = [
            r.left_top() - b.left_top(),
            r.right_top() - b.right_top(),
            r.right_bottom() - b.right_bottom(),
            r.left_bottom() - b.left_bottom(),
        ];
        let [nw, ne, se, sw] = std::array::from_fn(|i| {
            (self.radius[i] - d[i].x.abs().max(d[i].y.abs()) - inset)
                .round()
                .clamp(0., 255.) as u8
        });
        CornerRadius { nw, ne, se, sw }
    }
    pub fn safe_area(&self) -> Rect {
        let b = self.bounds();
        let mut r = b.shrink(self.radius.into_iter().fold(0., f32::max) * 0.3);
        for c in &self.cuts {
            if c.left() < b.width() * 0.1 {
                r.min.x = r.left().max(c.right() + 5.);
            }
            if c.right() > b.width() * 0.9 {
                r.max.x = r.right().min(c.left() - 5.);
            }
            if c.top() < b.height() * 0.1 {
                r.min.y = r.top().max(c.bottom() + 5.);
            }
            if c.bottom() > b.height() * 0.9 {
                r.max.y = r.bottom().min(c.top() - 5.);
            }
        }
        r
    }
}
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub stage: Rect,
    pub image: Rect,
    pub dock: Rect,
    pub scope: Rect,
    pub meter2: Rect,
    pub uv: Rect,
    pub pixel_scale: f32,
}
impl View {
    /// A portrait movie may be narrower than the controls. Use the adjacent
    /// letterbox, keeping the camera image intact and the slider reachable.
    pub fn player(&self, s: &Screen) -> Rect {
        let mut area = self.stage.intersect(s.safe_area()).shrink(6.);
        if s.mobile && !s.portrait() {
            if self.dock.is_positive() {
                area.max.x = area.right().min(self.dock.left() - 8.);
            } else {
                area.min.x = area.left().max(64.);
                area.max.x = area.right().min(s.bounds().right() - 64.);
            }
        }
        let w = (self.image.width() - 28.)
            .clamp(240., 620.)
            .min(area.width());
        let y = self.image.bottom().min(area.bottom()) - 42.;
        let mut x = (self.image.center().x - w * 0.5)
            .clamp(area.left(), (area.right() - w).max(area.left()));
        if self.scope.intersects(rect(x, y, w, 39.)) && area.right() - self.scope.right() >= 207. {
            x = self.scope.right() + 7.;
        }
        rect(x, y, w.min(area.right() - x), 39.)
    }
    pub fn source(&self, p: Pos2) -> Pos2 {
        self.uv.min
            + self.uv.size()
                * ((p - self.image.min) / self.image.size()).clamp(Vec2::ZERO, Vec2::splat(1.))
    }
    pub fn local(&self, p: Pos2) -> Vec2 {
        ((p - self.image.min) / self.image.size()).clamp(Vec2::ZERO, Vec2::splat(1.))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Framing {
    pub center: Vec2,
    /// Video: relative magnification. Photo: physical pixel scale, zero for fit.
    pub zoom: f32,
}
impl Default for Framing {
    fn default() -> Self {
        Self {
            center: Vec2::splat(0.5),
            zoom: 1.,
        }
    }
}
impl Framing {
    pub fn photo() -> Self {
        Self {
            zoom: 0.,
            ..Self::default()
        }
    }
    fn bounded(self, span: Vec2) -> Vec2 {
        self.center.clamp(span * 0.5, Vec2::splat(1.) - span * 0.5)
    }
    pub fn pan(&mut self, v: View, delta: Vec2) {
        self.center -= delta / v.image.size() * v.uv.size();
        self.center = self.bounded(v.uv.size().abs().min(Vec2::splat(1.)));
    }
    pub fn photo_zoom(&mut self, v: View, p: Pos2, scale: f32, screen: &Screen, source: [u32; 2]) {
        if scale <= 0. {
            *self = Self::photo();
            return;
        }
        let anchor = v.source(p);
        let full = vec2(source[0] as f32, source[1] as f32) * scale / screen.scale;
        let span = (v.stage.size() / full).min(Vec2::splat(1.));
        self.center = anchor.to_vec2() - (p - v.stage.center()) / full;
        self.center = self.bounded(span);
        self.zoom = scale;
    }
    pub fn layout(
        self,
        s: &Screen,
        p: &Preferences,
        source: [u32; 2],
        photo: bool,
        clean: bool,
    ) -> View {
        let b = s.bounds();
        let (w, h) = (b.width(), b.height());
        let src = vec2(source[0].max(1) as f32, source[1].max(1) as f32);
        let mut stage = b;
        let mut dock = Rect::NOTHING;
        let mut scope = dock;
        let mut meter2 = dock;
        let mut left = false;
        let charts = !clean && p.on(if photo { Key::PhotoScopes } else { Key::Scopes });
        let aspect = src.x / src.y
            * if photo {
                1.
            } else {
                DESQUEEZE[p.index(Key::Squeeze)]
            };
        if photo {
            if charts {
                let sw = (w * 0.18).clamp(193., 300.);
                let sh = (h * 0.126).clamp(68., 143.);
                let y = h - 132.;
                let both = p.get(Key::Charts) == 0;
                scope = rect(16., y - sh * if both { 2. } else { 1. }, sw, sh);
                if both {
                    meter2 = scope.translate(vec2(0., sh));
                }
            }
        } else if !clean && s.mobile {
            let mode = p.get(Key::Layout);
            if s.portrait() {
                let safe = s.safe_area();
                stage = rect(
                    0.,
                    safe.top(),
                    w,
                    (safe.height() - (safe.height() * 0.32).clamp(190., 268.)).max(60.),
                );
                dock = rect(
                    6.,
                    stage.bottom() + 5.,
                    w - 12.,
                    safe.bottom() - stage.bottom() - 5.,
                );
            } else if mode != 2 {
                left = true;
                let slot = (w - h * aspect)
                    .max(if mode == 1 {
                        224f32.min(w * 0.30)
                    } else {
                        108f32.min(w * 0.16)
                    })
                    .min(w * 0.45);
                dock = rect(w - slot, 0., slot, h);
                if mode == 1 {
                    stage.max.x = dock.left();
                    if charts {
                        let mut sh = (slot * 0.60).min(h * 0.32);
                        // Reverse landscape can leave less than a button row
                        // between the plot and camera. Give it to the plot.
                        if let Some(cut) = s.cuts.iter().find(|c| c.intersects(dock)) {
                            let available = cut.top() - 13.;
                            if available > sh
                                && available - sh < 48.
                                && h - cut.bottom() >= 167.
                                && slot >= 205.
                            {
                                sh = available;
                            }
                        }
                        scope = rect(dock.left() + 6., 6., slot - 12., sh);
                        dock.min.y = scope.bottom();
                    }
                }
            }
        } else if !clean {
            stage = rect(0., 62., w, h - 130.);
            if charts {
                let sw = (w * 0.215).clamp(258., 350.);
                dock = rect(w - sw, 62., sw, h - 130.);
                stage.max.x = dock.left();
                let sh = (dock.height() - 114. - (h * 0.086).clamp(54., 86.) * 2.) * 0.5;
                scope = rect(dock.left() + 16., dock.top() + 41., sw - 32., sh);
                meter2 = scope.translate(vec2(0., sh));
            }
        }
        let mut image = fit(stage, aspect, left);
        let mut pixels = image.width() * s.scale / src.x;
        let span = if photo && self.zoom > 0. {
            pixels = self.zoom.clamp(pixels.min(1.), (20. * pixels).max(1.));
            let full = src * pixels / s.scale;
            image = Rect::from_center_size(stage.center(), full.min(stage.size()));
            image.size() / full
        } else if clean || photo {
            Vec2::splat(1.)
        } else {
            let crop = if p.on(Key::Safe) && p.on(Key::Crop) {
                p.get(Key::SafeSize) as f32 / 100.
            } else {
                1.
            };
            Vec2::splat(crop / self.zoom.max(1.))
        }
        .min(Vec2::splat(1.));
        let c = self.bounded(span).to_pos2();
        let mut uv = Rect::from_center_size(c, span);
        if p.on(Key::Mirror) && !photo {
            std::mem::swap(&mut uv.min.x, &mut uv.max.x);
        }
        if charts && s.mobile && !scope.is_positive() {
            if s.portrait() && stage.height() - image.height() > 134. {
                let sh = (w * 0.49)
                    .min(210.)
                    .min(stage.height() - image.height() - 22.);
                image = image.translate(vec2(0., -(sh + 12.) * 0.5));
                scope = rect(7., image.bottom() + 12., w - 14., sh);
            } else {
                let edge = p.get(Key::Layout) == 2 && !s.portrait();
                let room = if edge {
                    image.left() - 76.
                } else {
                    dock.left() - image.right() - 12.
                };
                let x = if room >= 160. {
                    if edge { 68. } else { image.right() + 6. }
                } else {
                    image.left().max(if edge { 68. } else { 0. }) + 10.
                };
                let sw = (w * 0.25).clamp(165., 254.).min(if room >= 160. {
                    room
                } else {
                    (image.width() * 0.56).max(148.)
                });
                let sh = (sw * 0.52).min((image.height() * 0.52).max(78.));
                scope = rect(x, image.bottom() - sh - 10., sw, sh);
                for cut in &s.cuts {
                    if cut.intersects(scope) {
                        scope = scope.translate(vec2(cut.right() - scope.left() + 6., 0.));
                    }
                }
            }
        }
        View {
            stage,
            image,
            dock,
            scope,
            meter2,
            uv,
            pixel_scale: pixels,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn safe_and_flip_use_camera_coordinates() {
        let mut p = Preferences::default();
        p.set(Key::Mirror, 1);
        p.set(Key::Crop, 1);
        p.set(Key::SafeSize, 80);
        let phone = Screen::new([2424, 1080], 2.625, true, [132.; 4], vec![]);
        let v = Framing::default().layout(&phone, &p, [1024, 576], false, false);
        assert!(v.image.left().abs() < 0.01);
        assert!((v.image.height() * phone.scale - 1080.).abs() < 0.01);
        assert!((v.source(v.image.left_top()) - pos2(0.9, 0.1)).length() < 0.001);
        assert_eq!(phone.corners(v.image, 2.).ne, 0);
        assert!(phone.corners(v.image, 2.).nw > 40);
        let clean = Framing::default().layout(&phone, &p, [1024, 576], false, true);
        assert_eq!(clean.uv.width(), -1.);
        assert!(!clean.scope.is_positive());
    }
    #[test]
    fn photo_zoom_stays_anchored_and_true_to_pixels() {
        let s = Screen::new([2880, 1920], 2., false, [0.; 4], vec![]);
        let mut f = Framing::photo();
        let src = [6000, 4000];
        let layout = |f: Framing| f.layout(&s, &Preferences::default(), src, true, false);
        let v = layout(f);
        assert_eq!(v.image, s.bounds());
        let p = pos2(600., 450.);
        f.photo_zoom(v, p, 1., &s, src);
        let z = layout(f);
        assert!((z.source(p) - v.source(p)).length() < 0.0001);
        assert!((z.uv.width() * 6000. - 2880.).abs() < 0.01);
        f.pan(z, vec2(9000., -3333.));
        assert!(layout(f).uv.min.x.abs() < 0.001);
        assert!((layout(f).uv.max.y - 1.).abs() < 0.001);
    }
}
