//! Retained geometry. Fonts, strokes and corners are rasterized only when
//! the controls change. Video frames can re-use every vertex and draw call.
use epaint::{
    emath::Align2,
    text::{FontData, FontDefinitions},
    *,
};
use std::path::Path;
include!(concat!(env!("OUT_DIR"), "/icons.rs"));
pub const VIDEO: u64 = 1;
pub const ORIGINAL: u64 = 2;
pub const CHART1: u64 = 3;
pub const CHART2: u64 = 4;
pub const THUMB: u64 = 10;
pub const ALL: Rect = Rect {
    min: pos2(0., 0.),
    max: pos2(1., 1.),
};
pub const INK: Color32 = Color32::from_rgb(244, 246, 247);
pub const DIM: Color32 = Color32::from_rgb(161, 167, 170);
pub const LIME: Color32 = Color32::from_rgb(210, 255, 91);
pub const RED: Color32 = Color32::from_rgb(255, 84, 88);
pub const BLUE: Color32 = Color32::from_rgb(131, 177, 255);
pub const BG: Color32 = Color32::from_rgb(20, 22, 24);
pub const LINE: Color32 = Color32::from_rgb(48, 51, 54);
pub const DARK: Color32 = Color32::from_rgb(8, 9, 10);
pub const FILL: Color32 = Color32::from_rgb(34, 37, 40);
pub const PANEL: Color32 = Color32::from_rgb(25, 28, 31);
pub const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}
pub fn alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}
fn bold() -> FontFamily {
    FontFamily::Name("strong".into())
}

pub fn fonts() -> Result<Fonts, String> {
    let mut defs = FontDefinitions::empty();
    let dir = if cfg!(windows) {
        std::env::var_os("WINDIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "C:/Windows".into())
            .join("Fonts")
    } else {
        Path::new("/system/fonts").into()
    };
    for (name, files) in [
        (
            "body",
            &[
                "segoeui.ttf",
                "Roboto-Regular.ttf",
                "RobotoStatic-Regular.ttf",
                "RobotoFlex-Regular.ttf",
                "NotoSans-Regular.ttf",
                "arial.ttf",
            ][..],
        ),
        (
            "strong",
            &[
                "seguisb.ttf",
                "Roboto-Medium.ttf",
                "Roboto-Bold.ttf",
                "RobotoStatic-Medium.ttf",
                "DroidSans-Bold.ttf",
                "segoeuib.ttf",
            ][..],
        ),
        (
            "mono",
            &[
                "consolab.ttf",
                "RobotoMono-Medium.ttf",
                "DroidSansMono.ttf",
                "RobotoMono-Regular.ttf",
                "consola.ttf",
            ][..],
        ),
        (
            "symbols",
            &[
                "seguisym.ttf",
                "NotoSansSymbols2-Regular.ttf",
                "NotoSansSymbols-Regular-Subsetted.ttf",
            ][..],
        ),
    ] {
        if let Some(data) = files.iter().find_map(|f| std::fs::read(dir.join(f)).ok()) {
            defs.font_data
                .insert(name.into(), FontData::from_owned(data).into());
        }
    }
    if !defs.font_data.contains_key("body") {
        return Err("Нет системного шрифта".into());
    }
    for (family, names) in [
        (FontFamily::Proportional, vec!["body", "symbols"]),
        (bold(), vec!["strong", "body", "symbols"]),
        (
            FontFamily::Monospace,
            vec!["mono", "strong", "body", "symbols"],
        ),
    ] {
        defs.families.insert(
            family,
            names
                .into_iter()
                .filter(|n| defs.font_data.contains_key(*n))
                .map(String::from)
                .collect(),
        );
    }
    Ok(Fonts::new(TextOptions::default(), defs))
}
#[derive(Clone, Copy)]
pub enum Face {
    Body,
    Strong,
    Mono,
}
impl Face {
    fn font(self, size: f32) -> FontId {
        FontId::new(
            size,
            match self {
                Self::Body => FontFamily::Proportional,
                Self::Strong => bold(),
                Self::Mono => FontFamily::Monospace,
            },
        )
    }
}
pub struct Scene {
    pub meshes: Vec<ClippedPrimitive>,
    pub atlas: Option<ImageDelta>,
    pub scale: f32,
}
pub struct Paint<'a> {
    fonts: &'a mut Fonts,
    shapes: Vec<ClippedShape>,
    pub clip: Rect,
    pub scale: f32,
}
impl<'a> Paint<'a> {
    pub fn new(fonts: &'a mut Fonts, screen: &crate::view::Screen) -> Self {
        fonts.begin_pass(TextOptions::default(), Default::default());
        Self {
            fonts,
            shapes: Vec::with_capacity(150),
            clip: screen.bounds(),
            scale: screen.scale,
        }
    }
    pub fn finish(self) -> Scene {
        let atlas = self.fonts.font_image_delta();
        let meshes = Tessellator::new(
            self.scale,
            TessellationOptions::default(),
            self.fonts.font_image_resolution(),
            vec![],
        )
        .tessellate_shapes(self.shapes);
        Scene {
            meshes,
            atlas,
            scale: self.scale,
        }
    }
    pub fn add(&mut self, shape: impl Into<Shape>) {
        if self.clip.is_positive() {
            self.shapes.push(ClippedShape::new(self.clip, shape));
        }
    }
    pub fn fill(&mut self, r: Rect, radius: impl Into<CornerRadius>, color: Color32) {
        if r.is_positive() {
            self.add(Shape::rect_filled(r, radius, color));
        }
    }
    pub fn line(&mut self, a: Pos2, b: Pos2, w: f32, col: Color32) {
        self.add(Shape::line_segment([a, b], (w, col)));
    }
    pub fn outline(&mut self, r: Rect, radius: impl Into<CornerRadius>, w: f32, col: Color32) {
        if r.is_positive() {
            self.add(Shape::rect_stroke(r, radius, (w, col), StrokeKind::Inside));
        }
    }
    pub fn circle(&mut self, p: Pos2, r: f32, col: Color32) {
        self.add(Shape::circle_filled(p, r, col));
    }
    pub fn image(&mut self, id: u64, r: Rect, uv: Rect) {
        if r.is_positive() {
            self.add(Shape::image(TextureId::User(id), r, uv, Color32::WHITE));
        }
    }
    pub fn width(&mut self, text: &str, face: Face, size: f32) -> f32 {
        self.fonts
            .with_pixels_per_point(self.scale)
            .layout_no_wrap(text.into(), face.font(size), INK)
            .size()
            .x
    }
    pub fn text(
        &mut self,
        p: Pos2,
        align: Align2,
        text: &str,
        face: Face,
        size: f32,
        color: Color32,
    ) -> Rect {
        let g = self.fonts.with_pixels_per_point(self.scale).layout_no_wrap(
            text.into(),
            face.font(size),
            INK,
        );
        let r = align.anchor_size(p, g.size());
        self.add(Shape::galley_with_override_text_color(r.min, g, color));
        r
    }
    pub fn fit_text(
        &mut self,
        r: Rect,
        align: Align2,
        text: &str,
        face: Face,
        size: f32,
        color: Color32,
    ) {
        if text.is_empty() || !r.is_positive() {
            return;
        }
        let width = self.width(text, face, size);
        let size = size * (r.width() / width.max(0.1)).clamp(0.84, 1.);
        let mut job = text::LayoutJob::simple_singleline(text.to_owned(), face.font(size), color);
        job.wrap.max_width = r.width();
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let g = self.fonts.with_pixels_per_point(self.scale).layout_job(job);
        let origin = align.align_size_within_rect(g.size(), r).min;
        self.add(Shape::galley(origin, g, color));
    }
    pub fn paragraph(&mut self, p: Pos2, width: f32, text: &str, size: f32, color: Color32) -> f32 {
        let g = self.fonts.with_pixels_per_point(self.scale).layout(
            text.into(),
            Face::Body.font(size),
            color,
            width,
        );
        let h = g.size().y;
        self.add(Shape::galley(p, g, color));
        h
    }
    pub fn icon(&mut self, name: &str, center: Pos2, side: f32, color: Color32) {
        let s = side / 24.;
        let t = |x: f32, y: f32| center + vec2(x - 12., y - 12.) * s;
        let stroke = Stroke::new((1.65 * s).max(0.85), color);
        match name {
            "v" | "left" | "right" => {
                let pts = match name {
                    "v" => vec![t(6., 9.), t(12., 15.), t(18., 9.)],
                    "left" => vec![t(15., 6.), t(9., 12.), t(15., 18.)],
                    _ => vec![t(9., 6.), t(15., 12.), t(9., 18.)],
                };
                self.add(Shape::line(pts, Stroke::new(stroke.width * 1.6, color)));
            }
            "flag" => self.add(Shape::line(
                vec![
                    t(5., 22.),
                    t(5., 3.),
                    t(13., 3.),
                    t(15., 6.),
                    t(21., 6.),
                    t(21., 16.),
                    t(13., 16.),
                    t(11., 13.),
                    t(5., 13.),
                ],
                stroke,
            )),
            "star" => {
                let points: [Pos2; 10] = std::array::from_fn(|i| {
                    center
                        + Vec2::angled(
                            i as f32 * std::f32::consts::PI / 5. - std::f32::consts::FRAC_PI_2,
                        ) * (if i % 2 == 0 { 11. } else { 4.7 })
                            * s
                });
                for i in 0..5 {
                    self.add(Shape::convex_polygon(
                        vec![
                            center,
                            points[(2 * i + 9) % 10],
                            points[2 * i],
                            points[2 * i + 1],
                        ],
                        color,
                        Stroke::NONE,
                    ));
                }
            }
            "logo" => {
                let l = |x: f32, y: f32| center + vec2(x - 18., y - 16.) * (side / 36.);
                for x in [1., 11.] {
                    self.add(Shape::convex_polygon(
                        vec![l(x, 27.), l(x + 11., 4.), l(x + 17., 4.), l(x + 6., 27.)],
                        color,
                        Stroke::NONE,
                    ));
                }
                self.add(Shape::convex_polygon(
                    vec![l(21., 27.), l(29., 10.), l(33., 17.), l(28., 27.)],
                    color,
                    Stroke::NONE,
                ));
            }
            "rec" => self.circle(center, side * 0.405, RED),
            "stop" => self.fill(
                Rect::from_center_size(center, Vec2::splat(side * 0.84)),
                4,
                INK,
            ),
            _ => {
                for path in paths(name) {
                    let mut pts: Vec<_> = path.iter().map(|&(x, y)| t(x, y)).collect();
                    if pts.len() > 2 && pts.first() == pts.last() {
                        pts.pop();
                        self.add(Shape::closed_line(pts, stroke));
                    } else {
                        self.add(Shape::line(pts, stroke));
                    }
                }
            }
        }
    }
}
