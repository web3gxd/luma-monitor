//! Native controls share the original paths, dimensions and color palette.
//! Every visible hit region is emitted alongside the geometry it belongs to.
use crate::{
    config::{Endpoint, Key, Preferences},
    model::{Action as A, Selector::*, *},
    paint::{Face::*, *},
    view::{View, fit, rect},
};
use epaint::{emath::Align2, *};
use std::time::Instant;
mod guides;
mod menus;
mod monitor;
mod phone;
#[cfg(windows)]
mod photo;

#[derive(Clone, Debug)]
pub struct Hit {
    pub rect: Rect,
    pub action: A,
    pub label: String,
}
#[derive(Default, Debug)]
pub struct Map {
    pub controls: Vec<Hit>,
    pub scroll: f32,
    pub list_scroll: f32,
    pub strip: Option<Rect>,
    pub panel: Option<Rect>,
    pub tooltip: Option<(Rect, String)>,
}
impl Map {
    pub fn hit(&self, p: Pos2) -> Option<&Hit> {
        self.controls.iter().rev().find(|h| h.rect.contains(p))
    }
    pub fn over(&self, p: Pos2) -> Option<A> {
        self.hit(p).map(|h| h.action.clone())
    }
    pub fn slider(&self, a: &A) -> Option<Rect> {
        self.controls
            .iter()
            .rev()
            .find(|h| &h.action == a)
            .map(|h| h.rect)
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    Plain,
    On,
    Main,
    Tile,
    Field,
    Off,
    Record,
    Caution,
    Red,
}
impl Style {
    fn on(b: bool) -> Self {
        if b { Self::On } else { Self::Plain }
    }
    fn tile(b: bool) -> Self {
        if b { Self::On } else { Self::Tile }
    }
    fn enabled(self, b: bool) -> Self {
        if b { self } else { Self::Off }
    }
}
use Style::*;
struct Ui<'a, 'b> {
    m: &'a Model,
    p: &'a Preferences,
    v: View,
    b: Rect,
    g: Paint<'b>,
    map: Map,
}
pub fn scene(m: &Model, fonts: &mut Fonts, tooltip: bool) -> (Scene, Map) {
    let mut u = Ui {
        m,
        p: &m.prefs,
        v: m.layout(),
        b: m.screen.bounds(),
        g: Paint::new(fonts, &m.screen),
        map: Map::default(),
    };
    u.g.image(VIDEO, u.v.image, u.v.uv);
    if !m.clean {
        if m.photo() {
            #[cfg(windows)]
            u.photo();
        } else {
            u.guides();
            if m.screen.mobile {
                u.phone();
            } else {
                u.desktop();
            }
        }
    } else if !m.screen.mobile && !m.photo() {
        let r = rect(u.b.right() - 162., 12., 150., 36.);
        u.g.fill(r, 7, alpha(DARK, 207));
        u.button(r, A::Clean, "lock", "Разблокировать", Plain);
    }
    if !m.review() && !m.warning.is_empty() {
        let r = Rect::from_center_size(
            u.v.image.center(),
            vec2((u.v.image.width() - 36.).clamp(160., 488.), 52.),
        );
        u.g.fill(r, 8, alpha(DARK, 228));
        u.g.fit_text(
            r.shrink(8.),
            Align2::CENTER_CENTER,
            &m.warning,
            Strong,
            13.,
            INK,
        );
    }
    if let Some(page) = m.page {
        u.menu(page);
    }
    if let Some(sel) = m.selector {
        u.picker(sel);
    }
    if tooltip
        && !m.screen.mobile
        && let Some((r, text)) = u.map.tooltip.clone()
    {
        let w = (u.g.width(&text, Body, 12.) + 18.).min(u.b.width() - 16.);
        let y = if r.bottom() + 42. > u.b.bottom() {
            r.top() - 36.
        } else {
            r.bottom() + 5.
        };
        let box_ = rect(
            (r.center().x - w * 0.5).clamp(6., u.b.width() - w - 6.),
            y,
            w,
            30.,
        );
        u.g.fill(box_, 6, alpha(DARK, 244));
        u.g.outline(box_, 6, 1., LINE);
        u.g.fit_text(
            box_.shrink(4.),
            Align2::CENTER_CENTER,
            &text,
            Body,
            12.,
            INK,
        );
    }
    if !m.clean
        && let Some((s, until)) = &m.toast
        && *until > Instant::now()
    {
        let area = if m.screen.mobile {
            u.v.stage.intersect(m.screen.safe_area())
        } else {
            u.b
        };
        let w =
            (u.g.width(s, Strong, 13.) + 36.).clamp(142., (area.width() - 32.).clamp(142., 610.));
        let r = Rect::from_center_size(
            pos2(
                area.center().x,
                area.bottom()
                    - if m.photo() {
                        168.
                    } else if m.screen.mobile {
                        54.
                    } else {
                        96.
                    },
            ),
            vec2(w, 42.),
        );
        u.g.fill(r, 10, alpha(DARK, 239));
        u.g.outline(r, 10, 1., alpha(INK, 33));
        u.g.fit_text(r.shrink(7.), Align2::CENTER_CENTER, s, Strong, 13., INK);
    }
    (u.g.finish(), u.map)
}
impl Ui<'_, '_> {
    fn hit(&mut self, box_: Rect, action: A, label: &str) {
        let area = box_.intersect(self.g.clip);
        if area.is_positive() {
            self.map.controls.push(Hit {
                rect: area,
                action,
                label: label.into(),
            });
        }
    }
    #[cfg(windows)]
    fn group(&mut self, r: Rect) {
        self.g.fill(r, 12, alpha(rgb(16, 18, 20), 231));
        self.g.outline(r, 12, 1., alpha(INK, 32));
    }
    fn surface(
        &mut self,
        r: Rect,
        radius: CornerRadius,
        a: &A,
        style: Style,
        tip: &str,
    ) -> Color32 {
        let hover = self
            .m
            .hover
            .is_some_and(|p| self.g.clip.contains(p) && r.contains(p));
        let down = self.m.down.as_ref() == Some(a);
        let (fg, mut bg, line) = match style {
            On => (LIME, alpha(LIME, 22), alpha(LIME, 75)),
            Main => (rgb(17, 22, 5), LIME, Color32::TRANSPARENT),
            Tile => (INK, PANEL, rgb(39, 42, 46)),
            Field => (INK, FILL, rgb(57, 61, 64)),
            Record => (INK, FILL, alpha(RED, 128)),
            Caution => (INK, rgb(134, 74, 8), rgb(215, 136, 42)),
            Red => (INK, rgb(185, 27, 44), rgb(205, 42, 57)),
            Off => (
                rgb(106, 111, 113),
                Color32::TRANSPARENT,
                Color32::TRANSPARENT,
            ),
            _ => (INK, Color32::TRANSPARENT, Color32::TRANSPARENT),
        };
        if style != Off {
            if hover || down {
                if !tip.is_empty() {
                    self.map.tooltip = Some((r, tip.into()));
                }
                bg = match style {
                    Main => rgb(227, 255, 158),
                    Red => rgb(214, 32, 49),
                    Caution => rgb(154, 87, 12),
                    On => alpha(LIME, 50),
                    _ => {
                        if down {
                            rgb(56, 60, 63)
                        } else {
                            rgb(44, 47, 50)
                        }
                    }
                };
            }
            self.hit(r, a.clone(), tip);
        } else {
            self.hit(r, A::Ignore, "");
        }
        if bg != Color32::TRANSPARENT {
            self.g.fill(r, radius, bg);
        }
        if line != Color32::TRANSPARENT {
            self.g.outline(r, radius, 1., line);
        }
        fg
    }
    fn button(&mut self, r: Rect, a: A, icon: &str, label: &str, style: Style) {
        let tip = match (&a, label) {
            (A::Clean, _) if self.m.clean => "Показать интерфейс · Tab",
            (A::Clean, _) => "Скрыть интерфейс · Tab",
            (A::Full, "") if self.m.photo() => "Во весь экран · F",
            (A::Full, "") => "Во весь экран · F11",
            (A::Open(Page::Media), "") => "Медиа",
            (A::Toggle(Key::PhotoScopes), _) => "Графики · H",
            (A::Export(_), _) => "Сохранить в загрузки",
            (A::Delete(_), _) => "Забыть камеру",
            #[cfg(windows)]
            (A::Photo(crate::studio::Action::Step(-1)), _) => "Предыдущий кадр · ←",
            #[cfg(windows)]
            (A::Photo(crate::studio::Action::Step(1)), _) => "Следующий кадр · →",
            #[cfg(windows)]
            (A::Photo(crate::studio::Action::Pick(1)), _) => "Выбрано · P",
            #[cfg(windows)]
            (A::Photo(crate::studio::Action::Pick(-1)), _) => "Брак · X",
            #[cfg(windows)]
            (A::Photo(crate::studio::Action::Pick(0)), _) => "Убрать флаг · U",
            #[cfg(windows)]
            (A::Photo(crate::studio::Action::Live), _) => "Вернуться к камере · L",
            #[cfg(windows)]
            (A::Photo(crate::studio::Action::Fit), _) => "Вписать в экран · Num 0",
            #[cfg(windows)]
            (A::Photo(crate::studio::Action::One), _) => "Исходный размер · Z",
            #[cfg(windows)]
            (A::Photo(crate::studio::Action::Apply), _) => "Сохранить XMP · Ctrl+S",
            (A::Command("photo"), _) if self.m.photo() => "Снять · Пробел",
            (A::Open(Page::Controls), "") => "Параметры Sony",
            (A::Toggle(Key::False), "") => "False color · F",
            (A::Toggle(Key::Peak), "") => "Пикинг · P",
            (A::Toggle(Key::Zebra), "") => "Зебра · Z",
            (A::Toggle(Key::Grid), "") => "Сетка · G",
            (A::Play, "") => {
                if self.m.media.playing {
                    "Пауза"
                } else {
                    "Воспроизвести"
                }
            }
            (A::Toggle(Key::Scopes), "") => "Видеоскопы и ассистенты",
            (A::Freeze, "") => "Стоп-кадр",
            (A::Still, "") => "Сохранить кадр превью",
            (A::Compare, "") => "Сравнить с текущим кадром",
            (A::Inspect, "") => "Инспектор яркости и RGB",
            (A::Mic, "") => "Микрофон для записи превью",
            (A::Open(Page::Tools(_)), "") => "Настройки ассистентов",
            (A::Open(Page::PhotoOptions), "") => "Съёмка и подсказки",
            (A::Close, "") => "Закрыть",
            (A::Toggle(Key::Log), _) => "Моя проявка · S-Log2 / ITU709 Matrix",
            (A::Toggle(Key::Clip), _) => "Красные света и синие тени",
            (A::Zoom, _) => "Увеличение и панорама",
            (A::Toggle(Key::PhotoClip), _) => "Мигание светов и теней · B",
            _ => label,
        };
        let color = self.surface(r, 7.into(), &a, style, tip);
        let compact = r.height() <= 35.;
        let icon_size = if compact { 16. } else { 19. };
        let fs = if compact { 12. } else { 13. };
        let w = if !icon.is_empty() && !label.is_empty() {
            icon_size + if compact { 5. } else { 8. }
        } else {
            0.
        };
        let free = (r.width() - w - 8.).max(0.);
        let text_width = self.g.width(label, Strong, fs).min(free);
        let x = r.center().x - (text_width + w) * 0.5;
        if !icon.is_empty() {
            self.g.icon(
                icon,
                if label.is_empty() {
                    r.center()
                } else {
                    pos2(x + icon_size * 0.5, r.center().y)
                },
                icon_size,
                color,
            );
        }
        if !label.is_empty() {
            self.g.fit_text(
                rect(x + w, r.top(), text_width + 1., r.height()),
                Align2::LEFT_CENTER,
                label,
                Strong,
                fs,
                color,
            );
        }
    }
    fn tile(&mut self, r: Rect, a: A, icon: &str, label: &str, style: Style, radii: CornerRadius) {
        let color = self.surface(r, radii, &a, style, label);
        let gap = if r.height() > 48. { 3. } else { 1. };
        let fs = if self.m.screen.mobile {
            if r.height() < 40. { 8. } else { 9.5 }
        } else {
            12.
        };
        let side = (r.height() - fs - gap - 7.)
            .min(r.width() - 7.)
            .clamp(13., if self.m.screen.mobile { 21. } else { 23. });
        let dx = (radii.nw.max(radii.sw) as f32 - radii.ne.max(radii.se) as f32) * 0.20;
        let x = r.center().x + dx.clamp(-r.width() * 0.13, r.width() * 0.13);
        let y = r.center().y - (fs + gap) * 0.5;
        self.g.icon(icon, pos2(x, y), side, color);
        self.g.fit_text(
            Rect::from_center_size(
                pos2(x, y + side * 0.5 + gap + fs * 0.55),
                vec2((r.width() - 2. * dx.abs() - 3.).max(10.), fs + 4.),
            ),
            Align2::CENTER_CENTER,
            label,
            Strong,
            fs,
            color,
        );
    }
    fn dropdown(&mut self, r: Rect, selector: Selector, label: &str, style: Style) {
        let c = self.surface(r, 6.into(), &A::Select(selector), style, label);
        let inset = if style == Plain { 0. } else { 9. };
        self.g.fit_text(
            rect(
                r.left() + inset,
                r.top(),
                r.width() - inset - 21.,
                r.height(),
            ),
            Align2::LEFT_CENTER,
            label,
            Strong,
            if r.height() <= 35. { 12. } else { 14. },
            c,
        );
        self.g
            .icon("v", pos2(r.right() - 11., r.center().y), 16., c);
    }
    fn chart(&mut self, r: Rect, index: u64, mode: u32) {
        let y = if index == CHART1 { 0. } else { 0.5 };
        self.g.image(index, r, rect(0., y, 1., 0.5));
        if mode == 3 || mode == 4 {
            let fs = (r.height() * 0.103).clamp(7., 11.);
            for i in 0..5 {
                let p = pos2(
                    r.right() - r.width() * 0.038,
                    r.top() + r.height() * (7. + 49. * i as f32) / 210.,
                );
                self.g.text(
                    p,
                    Align2::CENTER_CENTER,
                    &(100 - 25 * i).to_string(),
                    Mono,
                    fs,
                    DIM,
                );
            }
        } else if mode == 2 {
            for (s, rgb) in [
                ("R", [255, 0, 0]),
                ("G", [0, 255, 0]),
                ("B", [0, 0, 255]),
                ("Y", [255, 255, 0]),
                ("C", [0, 255, 255]),
                ("M", [255, 0, 255]),
            ] {
                let [red, green, blue] = rgb.map(f32::from);
                let l = red * 0.2126 + green * 0.7152 + blue * 0.0722;
                let v = vec2((blue - l) * 0.16 / 236., (l - red) * 0.4185 / 201.) * r.size();
                self.g.text(
                    r.center() + v,
                    Align2::CENTER_CENTER,
                    s,
                    Mono,
                    9.,
                    Color32::from_rgb(rgb[0], rgb[1], rgb[2]),
                );
            }
        }
    }
    fn levels(&mut self, r: Rect) {
        let lo = format!(
            "≤{}%  {:.1}%",
            self.p.get(Key::Lo),
            self.m.reading.low as f32 / 368.64
        );
        let hi = format!(
            "≥{}%  {:.1}%",
            self.p.get(Key::Hi),
            self.m.reading.high as f32 / 368.64
        );
        let size = if self.m.screen.mobile { 10. } else { 11.5 };
        self.g
            .text(r.left_center(), Align2::LEFT_CENTER, &lo, Mono, size, BLUE);
        self.g.text(
            r.right_center(),
            Align2::RIGHT_CENTER,
            &hi,
            Mono,
            size,
            rgb(255, 135, 140),
        );
    }
}
