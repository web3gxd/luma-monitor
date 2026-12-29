//! App state. Platform adapters send input events, never manipulate presentation.
use crate::{
    charts::{Reading, Request},
    config::{Endpoint, Key, Preferences},
    view::{Framing, Screen, View},
};
use epaint::{Pos2, Vec2};
use luma_sony::Status;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Frame,
    Light,
    Color,
    Power,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Sources,
    Media,
    Tools(Tab),
    Controls,
    PhotoOptions,
    Library,
    Unsaved,
    Conflicts,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selector {
    Choice(Key),
    Camera(&'static str),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Browse {
    Media,
    Cube,
    Reference,
    Folder,
    Selection,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Ignore,
    Close,
    Open(Page),
    Select(Selector),
    Dismiss,
    Set(Key, u8),
    Toggle(Key),
    Slider(Key),
    Cycle(Key),
    Source(Endpoint),
    Wifi,
    Delete(usize),
    Direct,
    Ip,
    IpKey(char),
    Disconnect,
    Info,
    Devices,
    VideoInput(usize),
    Demo,
    Browse(Browse),
    Take(usize),
    Export(usize),
    Freeze,
    Zoom,
    Inspect,
    Compare,
    Still,
    Record,
    StopPreview,
    Mic,
    RecSony,
    StopSony,
    Play,
    Seek,
    Bright,
    Clean,
    Full,
    Reset,
    Measure,
    Command(&'static str),
    SetParam(&'static str, i64),
    #[cfg(windows)]
    Photo(crate::studio::Action),
}
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Demo,
    Still,
    Movie,
    Input,
    Sony(Endpoint),
}
impl Source {
    pub fn live(&self) -> bool {
        matches!(self, Self::Movie | Self::Input | Self::Sony(_))
    }
    pub fn name(&self) -> &'static str {
        match self {
            Self::Demo => "ДЕМО",
            Self::Still => "ФОТО",
            Self::Movie => "МЕДИА",
            Self::Input => "USB VIDEO",
            Self::Sony(Endpoint::Usb) => "USB · LIVE",
            Self::Sony(Endpoint::Wifi(_)) => "WI-FI · LIVE",
        }
    }
}
#[derive(Debug)]
pub struct Take {
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub pending: bool,
}
#[derive(Default, Debug)]
pub struct Transport {
    pub online: bool,
    pub connecting: bool,
    pub status: Status,
    pub rec_pending: Option<(bool, Instant)>,
    pub status_stale: bool,
    pub busy: bool,
    pub hint: String,
    pub waiting: bool,
    pub ip: String,
    pub ip_cursor: usize,
    pub ip_all: bool,
    pub keyboard: bool,
    pub info: bool,
    pub inputs: Vec<(String, String)>,
}
impl Transport {
    pub fn begin_ip(&mut self) {
        self.ip_cursor = self.ip.len();
        self.ip_all = false;
    }
    pub fn edit_ip(&mut self, c: char) {
        if !matches!(c, '⌫' | '\u{8}' | '\u{7f}' | '0'..='9' | '.') {
            return;
        }
        if self.ip_all {
            self.ip.clear();
            self.begin_ip();
        }
        self.ip_cursor = self.ip_cursor.min(self.ip.len());
        match c {
            '⌫' | '\u{8}' => {
                if self.ip_cursor > 0 {
                    self.ip_cursor -= 1;
                    self.ip.remove(self.ip_cursor);
                }
            }
            '\u{7f}' => {
                if self.ip_cursor < self.ip.len() {
                    self.ip.remove(self.ip_cursor);
                }
            }
            _ if self.ip.len() < 15 => {
                self.ip.insert(self.ip_cursor, c);
                self.ip_cursor += 1;
            }
            _ => {}
        }
    }
    pub fn paste_ip(&mut self, value: &str) -> bool {
        let Ok(ip) = value.trim().parse::<std::net::Ipv4Addr>() else {
            return false;
        };
        if !ip.is_private() {
            return false;
        }
        self.ip = ip.to_string();
        self.begin_ip();
        true
    }
    pub fn recording(&self) -> bool {
        self.online && !self.status_stale && self.status.recording_state() == Some(true)
    }
    pub fn controls_ready(&self) -> bool {
        self.online && !self.status_stale && !self.busy
    }
    pub fn rec_ready(&self) -> bool {
        self.controls_ready()
            && self.rec_pending.is_none()
            && self.status.recording_state().is_some()
    }
    pub fn shutter_ready(&self) -> bool {
        self.controls_ready() && self.status.can_take_photo() && self.rec_pending.is_none()
    }
    pub fn telemetry(&self) -> String {
        if self.status_stale {
            return String::new();
        }
        ["mode", "shutter", "aperture", "iso", "ev", "focus"]
            .iter()
            .filter_map(|&id| {
                self.status.settings.get(id).map(|p| {
                    let value = format_value(id, p.value);
                    if id == "iso" {
                        format!("ISO {value}")
                    } else {
                        value
                    }
                })
            })
            .collect::<Vec<_>>()
            .join("   ")
    }
    pub fn alert(&self) -> Option<String> {
        if !self.online || self.status_stale {
            return None;
        }
        let battery = self.status.battery;
        let low = (0..=10).contains(&battery);
        match (self.status.heat > 0, low) {
            (true, true) => Some(format!("НАГРЕВ · {battery}%")),
            (true, false) => Some("НАГРЕВ SONY".into()),
            (false, true) => Some(format!("SONY · {battery}%")),
            (false, false) => None,
        }
    }
    pub fn battery(&self) -> String {
        if !self.online {
            return String::new();
        }
        if self.status_stale {
            return "Жду данные Sony".into();
        }
        let s = &self.status;
        let mut labels = vec![];
        if s.heat > 0 {
            labels.push("Нагрев".into());
        }
        if (0..=100).contains(&s.battery) {
            labels.push(format!("{}%", s.battery));
        }
        if s.seconds > 0 {
            labels.push(format!("SD {}", timecode(s.seconds as f64)));
        }
        labels.join(" · ")
    }
}
#[derive(Default)]
pub struct Media {
    pub playing: bool,
    pub position: f64,
    pub duration: f64,
    pub mic: bool,
    pub recording: bool,
    pub elapsed: u64,
    pub changing: bool,
    pub saving: bool,
    pub takes: Vec<Take>,
}
pub struct Model {
    pub screen: Screen,
    pub prefs: Preferences,
    pub source: Source,
    pub size: [u32; 2],
    pub camera: Transport,
    pub page: Option<Page>,
    pub selector: Option<Selector>,
    pub key_choice: Option<Action>,
    pub scroll: f32,
    pub list_scroll: f32,
    pub hover: Option<Pos2>,
    pub down: Option<Action>,
    pub clean: bool,
    pub fullscreen: bool,
    pub bright: bool,
    pub frozen: bool,
    pub compare: bool,
    pub split: f32,
    pub inspector: bool,
    pub point: Vec2,
    pub focus: Option<(Vec2, Instant)>,
    pub framing: Framing,
    pub toast: Option<(String, Instant)>,
    pub warning: String,
    pub media: Media,
    pub reading: Reading,
    pub fps: u32,
    pub metrics: String,
    pub measuring: bool,
    pub has_lut: bool,
    pub lut_name: String,
    pub has_reference: bool,
    #[cfg(windows)]
    pub studio: crate::studio::Studio,
}
impl Model {
    pub fn new(screen: Screen, prefs: Preferences) -> Self {
        Self {
            screen,
            prefs,
            source: Source::Demo,
            size: [1280, 720],
            camera: Transport::default(),
            page: None,
            selector: None,
            key_choice: None,
            scroll: 0.,
            list_scroll: 0.,
            hover: None,
            down: None,
            clean: false,
            fullscreen: false,
            bright: false,
            frozen: false,
            compare: false,
            split: 0.5,
            inspector: false,
            point: Vec2::splat(0.5),
            focus: None,
            framing: Framing::default(),
            toast: None,
            warning: String::new(),
            media: Media::default(),
            reading: Reading::default(),
            fps: 0,
            metrics: String::new(),
            measuring: false,
            has_lut: false,
            lut_name: String::new(),
            has_reference: false,
            #[cfg(windows)]
            studio: Default::default(),
        }
    }
    pub fn photo(&self) -> bool {
        #[cfg(windows)]
        {
            self.studio.active
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
    pub fn review(&self) -> bool {
        #[cfg(windows)]
        {
            self.studio.active && self.studio.selected.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
    pub fn photo_scanning(&self) -> bool {
        #[cfg(windows)]
        {
            self.studio.active && self.studio.scanning()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
    pub fn dimensions(&self) -> [u32; 2] {
        #[cfg(windows)]
        if self.review() {
            return self.studio.original;
        }
        self.size
    }
    pub fn layout(&self) -> View {
        let frame = if self.photo() && !self.review() {
            Framing::photo()
        } else {
            self.framing
        };
        let mut view = frame.layout(
            &self.screen,
            &self.prefs,
            self.dimensions(),
            self.photo(),
            self.clean || self.photo_scanning(),
        );
        if self.screen.mobile && self.source == Source::Movie && view.scope.is_positive() {
            let bar = view.player(&self.screen);
            if view.scope.intersects(bar) {
                view.scope = view
                    .scope
                    .translate(epaint::vec2(0., bar.top() - view.scope.bottom() - 6.));
                for cut in &self.screen.cuts {
                    if view.scope.intersects(*cut) {
                        view.scope = view
                            .scope
                            .translate(epaint::vec2(cut.right() - view.scope.left() + 6., 0.));
                    }
                }
            }
        }
        view
    }
    pub fn meter(&self) -> Request {
        let point = (self.inspector && !self.clean && !self.photo()).then(|| {
            let view = self.layout();
            let at = view.source(view.image.min + view.image.size() * self.point);
            [
                (at.x * (self.size[0] - 1) as f32).round() as u16,
                (at.y * (self.size[1] - 1) as f32).round() as u16,
            ]
        });
        Request::from(
            &self.prefs,
            self.screen.mobile,
            self.photo(),
            self.clean || self.photo_scanning(),
            point,
        )
    }
    pub fn choices(&self, sel: Selector) -> (usize, Option<usize>) {
        match sel {
            Selector::Choice(k) => (k.choices().len(), Some(self.prefs.index(k))),
            Selector::Camera(k) => self.camera.status.settings.get(k).map_or((0, None), |s| {
                (
                    s.choices.len(),
                    s.choices.iter().position(|v| *v == s.value),
                )
            }),
        }
    }
    pub fn choice(&self, sel: Selector, i: usize) -> Option<Action> {
        match sel {
            Selector::Choice(k) => k.choices().get(i).map(|_| Action::Set(k, i as u8)),
            Selector::Camera(k) => self
                .camera
                .status
                .settings
                .get(k)?
                .choices
                .get(i)
                .map(|v| Action::SetParam(k, *v)),
        }
    }
    pub fn open(&mut self, page: Option<Page>) {
        self.key_choice = None;
        self.page = page;
        self.selector = None;
        self.scroll = 0.;
        self.list_scroll = 0.;
        self.camera.keyboard = false;
        self.down = None;
        self.focus = None;
    }
    pub fn notify(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now() + Duration::from_millis(3650)));
    }
    pub fn set_clean(&mut self, clean: bool) {
        self.open(None);
        self.toast = None;
        self.clean = clean;
    }
    pub fn has_frame(&self) -> bool {
        !self.camera.waiting
            && self.warning.is_empty()
            && (!matches!(self.source, Source::Sony(_)) || self.camera.online)
    }
    pub fn can_configure_rec(&self) -> bool {
        self.source.live() && self.has_frame() && !self.media.recording && !self.media.changing
    }
    pub fn can_freeze(&self) -> bool {
        self.frozen || self.can_record()
    }
    pub fn can_record(&self) -> bool {
        self.can_configure_rec()
            && !self.frozen
            && (self.source != Source::Movie || self.media.playing)
    }
    pub fn can_still(&self) -> bool {
        !self.media.saving && self.has_frame()
    }
    /// The explicit card button is separate from the Studio tether shutter.
    pub fn card_check(&self) -> Result<(), &'static str> {
        if self.photo() && self.camera.status.dest == 16 && self.camera.shutter_ready() {
            #[cfg(windows)]
            if !self.studio.blocked && !self.studio.changing {
                return Ok(());
            }
        }
        Err("Для спуска на карту выбери Camera Only на Sony")
    }
    pub fn shutter_check(&self) -> Result<(), &'static str> {
        if !self.camera.online {
            return Err("Подключи Sony");
        }
        #[cfg(windows)]
        if self.photo() {
            if self.camera.status.dest != 17 {
                return Err("Для передачи выбери PC + Camera на Sony");
            }
            if self.studio.blocked {
                return Err("Сначала сохрани предыдущий кадр");
            }
            if !self.studio.tether() {
                return Err("Выбери папку для съёмки и проверь доступ к ней");
            }
        }
        if !self.camera.shutter_ready() {
            return Err("Проверь карту памяти и режим сохранения Sony");
        }
        Ok(())
    }
    pub fn can_focus(&self) -> bool {
        self.camera.controls_ready()
            && !self.camera.waiting
            && !self.clean
            && !self.compare
            && !self.inspector
            && !self.frozen
            && !self.review()
            && self.warning.is_empty()
            && self.page.is_none()
            && self.selector.is_none()
    }
    pub fn badge(&self) -> &'static str {
        if self.frozen {
            "СТОП-КАДР"
        } else if self.camera.waiting || self.camera.connecting {
            "ОЖИДАНИЕ"
        } else if matches!(self.source, Source::Sony(_)) && !self.camera.online {
            "ОТКЛЮЧЕНО"
        } else {
            self.source.name()
        }
    }
}
pub fn timecode(secs: f64) -> String {
    let s = secs as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}
pub const PARAMS: [(&str, &str); 15] = [
    ("mode", "Режим"),
    ("shutter", "Выдержка"),
    ("aperture", "Диафрагма"),
    ("iso", "ISO"),
    ("ev", "Коррекция"),
    ("wb", "Баланс белого"),
    ("kelvin", "Температура"),
    ("focus", "Фокус"),
    ("area", "Зона AF"),
    ("tap", "Касание"),
    ("zoomMode", "Зум"),
    ("profile", "Профиль"),
    ("format", "Формат"),
    ("rate", "Режим видео"),
    ("quality", "Live View"),
];
pub fn format_value(name: &str, value: i64) -> String {
    let code = value & 65535;
    let labels: &[(i64, &str)] = match name {
        "iso" => {
            return if value & 0xffffff == 0xffffff {
                "AUTO".into()
            } else {
                (value & 0xffffff).to_string()
            };
        }
        "ev" => return format!("{:.1} EV", value as f64 / 1000.),
        "kelvin" => return format!("{value} K"),
        "aperture" => {
            return if value >= 65533 {
                "—".into()
            } else {
                format!("ƒ/{}", value as f64 / 100.)
            };
        }
        "shutter" => {
            let n = (value >> 16) & 65535;
            return if value == 0 {
                "BULB".into()
            } else if code == 0 || value == 0xffffffff {
                "—".into()
            } else if n >= code {
                format!("{} s", (n as f64 * 100. / code as f64).round() / 100.)
            } else {
                format!("{n}/{code}")
            };
        }
        "profile" => {
            return if value == 0 {
                "Выкл.".into()
            } else {
                format!("PP{value}")
            };
        }
        "mode" => &[
            (1, "M"),
            (2, "P"),
            (3, "A"),
            (4, "S"),
            (32768, "AUTO"),
            (32769, "AUTO+"),
            (32848, "Movie P"),
            (32849, "Movie A"),
            (32850, "Movie S"),
            (32851, "Movie M"),
            (32852, "Movie Auto"),
        ],
        "wb" => &[
            (1, "Manual"),
            (2, "AWB"),
            (4, "День"),
            (5, "Лампа"),
            (6, "Накаливание"),
            (7, "Вспышка"),
            (32784, "Облачно"),
            (32785, "Тень"),
            (32786, "Кельвины"),
            (32800, "Custom 1"),
            (32801, "Custom 2"),
            (32802, "Custom 3"),
        ],
        "focus" => &[
            (1, "MF"),
            (2, "AF-S"),
            (32772, "AF-C"),
            (32773, "AF-A"),
            (32774, "DMF"),
        ],
        "area" => &[
            (1, "Широкая"),
            (2, "Зонная"),
            (3, "Центр"),
            (257, "Spot S"),
            (258, "Spot M"),
            (259, "Spot L"),
            (260, "Expand Spot"),
        ],
        "quality" => &[(1, "Низкое"), (2, "Высокое")],
        "format" => &[(8, "XAVC S 4K"), (9, "XAVC S HD")],
        "tap" => &[(1, "Выкл."), (3, "Фокус"), (4, "Трекинг")],
        "zoomMode" => &[(1, "Оптический"), (3, "Clear Image"), (4, "Цифровой")],
        _ => &[],
    };
    labels
        .iter()
        .find(|(k, _)| *k == code)
        .map_or_else(|| value.to_string(), |(_, s)| s.to_string())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edit_camera_address() {
        let mut c = Transport::default();
        for ch in "192.168.22.1".chars() {
            c.edit_ip(ch);
        }
        c.ip_cursor = 8;
        c.edit_ip('1');
        assert_eq!(c.ip, "192.168.122.1");
        c.edit_ip('⌫');
        c.edit_ip('\u{7f}');
        assert_eq!(c.ip, "192.168.2.1");
        assert!(!c.paste_ip("   192.168.1.1 wrong "));
        assert!(!c.paste_ip("8.8.8.8"));
        assert_eq!(c.ip, "192.168.2.1");
        assert!(c.paste_ip(" 10.1.2.3\n"));
        assert_eq!(c.ip, "10.1.2.3");
        c.ip_all = true;
        c.edit_ip('1');
        assert_eq!(c.ip, "1");
    }
    #[test]
    fn sony_values() {
        assert_eq!(format_value("mode", 32851), "Movie M");
        assert_eq!(format_value("ev", 300), "0.3 EV");
        assert_eq!(format_value("shutter", 65536 + 50), "1/50");
        assert_eq!(format_value("iso", 0xffffffff), "AUTO");
        assert_eq!(format_value("wb", 32786), "Кельвины");
    }
}
