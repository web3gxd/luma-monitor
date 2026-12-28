//! Small, bounded preferences. A key also describes the native picker/slider.
use luma_render::reference::Settings;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, path::Path, time::Duration};

pub const GRADES: &[&str] = &["Resolve · 33³", "S-кривая", "Линейная"];
pub const SCOPES: &[&str] = &[
    "Гистограмма RGB",
    "Гистограмма Y",
    "Вектороскоп",
    "Вейвформ",
    "RGB-парад",
];
pub const MATTE: [f32; 8] = [0., 2.39, 1.85, 16. / 9., 4. / 3., 1., 0.8, 9. / 16.];
pub const DESQUEEZE: [f32; 7] = [1., 1.25, 1.33, 1.5, 1.6, 1.8, 2.];
pub const REVIEW: [i32; 7] = [0, 3, 5, 10, 15, 30, -1];
pub const CLIP: [u32; 3] = [0, 2, 5];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub fps: u32,
    pub scope: Duration,
    pub status: Duration,
}
impl Budget {
    const fn new(fps: u32, scope: u64, status: u64) -> Self {
        Self {
            fps,
            scope: Duration::from_millis(scope),
            status: Duration::from_millis(status),
        }
    }
    pub fn interval(self) -> Duration {
        Duration::from_nanos(1_000_000_000 / self.fps as u64)
    }
}
const BUDGETS: [Budget; 3] = [
    Budget::new(18, 1000, 2600),
    Budget::new(25, 500, 1600),
    Budget::new(30, 200, 950),
];

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Key {
    Layout,
    Grid,
    Lines,
    Center,
    Safe,
    SafeSize,
    Crop,
    Mask,
    Squeeze,
    Mirror,
    Osd,
    Log,
    Curve,
    White,
    Hi,
    Black,
    Lo,
    Clip,
    Zebra,
    Threshold,
    Peak,
    Sensitivity,
    Tint,
    False,
    Lut,
    Amount,
    Chroma,
    KeyLevel,
    Overlay,
    Opacity,
    Power,
    Awake,
    Scopes,
    First,
    Second,
    Duration,
    PhotoScopes,
    Charts,
    PhotoClip,
    Limits,
    Quick,
    Advance,
    Keep,
    Filter,
}

impl Key {
    pub fn choices(self) -> &'static [&'static str] {
        use Key::*;
        match self {
            Layout => &["Пульт справа", "Скоп справа", "По краям"],
            Lines => &["3 × 3", "4 × 4", "Золотое сечение", "6 × 6"],
            Center => &["Точка", "Перекрестие", "Точка и крест", "Скрыть"],
            Mask => &[
                "Без рамки",
                "2.39:1",
                "1.85:1",
                "16:9",
                "4:3",
                "1:1",
                "4:5",
                "9:16",
            ],
            Squeeze => &["1", "1.25", "1.33", "1.5", "1.6", "1.8", "2"],
            Curve => GRADES,
            Tint => &["Красный", "Зелёный", "Голубой"],
            Power => &["Light", "Medium", "High"],
            First => SCOPES,
            Second => &["Вейвформ", "RGB-парад", "Вектороскоп"],
            Duration => &[
                "Без показа",
                "3 с",
                "5 с",
                "10 с",
                "15 с",
                "30 с",
                "До смены",
            ],
            Charts => &["RGB + Waveform", "RGB", "Waveform"],
            Limits => &["0 / 255", "2% / 98%", "5% / 95%"],
            Filter => &["Все", "Выбор", "Без флага", "Брак", "★★★★+"],
            _ => &[],
        }
    }
    pub fn bounds(self) -> (u8, u8, u8) {
        use Key::*;
        match self {
            SafeSize => (60, 100, 94),
            Hi => (85, 100, 98),
            Lo => (0, 15, 2),
            Threshold => (45, 100, 95),
            Sensitivity => (1, 100, 61),
            Amount => (0, 100, 100),
            KeyLevel => (1, 80, 18),
            Opacity => (1, 100, 40),
            _ => {
                let max = self.choices().len().max(2) as u8 - 1;
                let val = match self {
                    Safe | White | Black | Osd | Awake | Scopes | PhotoScopes | Tint | Power => 1,
                    Duration => 3,
                    _ => 0,
                };
                (0, max, val)
            }
        }
    }
    fn sticky(self) -> bool {
        !matches!(self, Self::Lut | Self::Overlay | Self::Filter)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Endpoint {
    Usb,
    Wifi(String),
}
impl Endpoint {
    pub fn title(&self) -> String {
        match self {
            Self::Usb => "USB".into(),
            Self::Wifi(ip) => format!(
                "Wi-Fi · {}",
                if ip.is_empty() {
                    "автопоиск"
                } else {
                    ip
                }
            ),
        }
    }
}
#[derive(Default, Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    values: BTreeMap<Key, u8>,
    pub cameras: Vec<Endpoint>,
    pub guid: [u8; 16],
}
impl Preferences {
    pub fn get(&self, key: Key) -> u8 {
        let (min, max, default) = key.bounds();
        self.values
            .get(&key)
            .copied()
            .unwrap_or(default)
            .clamp(min, max)
    }
    pub fn index(&self, key: Key) -> usize {
        self.get(key) as usize
    }
    pub fn label(&self, key: Key) -> &'static str {
        key.choices().get(self.index(key)).copied().unwrap_or("")
    }
    pub fn on(&self, key: Key) -> bool {
        self.get(key) != 0
    }
    pub fn set(&mut self, key: Key, value: u8) {
        use Key::*;
        let (min, max, _) = key.bounds();
        self.values.insert(key, value.clamp(min, max));
        match key {
            Crop | SafeSize => {
                self.values.insert(Safe, 1);
            }
            Safe if value == 0 => {
                self.values.insert(Crop, 0);
            }
            Lines => {
                self.values.insert(Grid, 1);
            }
            Chroma if value > 0 => {
                self.values.insert(Overlay, 0);
            }
            Overlay if value > 0 => {
                self.values.insert(Chroma, 0);
            }
            Clip if value > 0 && !self.on(White) && !self.on(Black) => {
                self.values.insert(White, 1);
                self.values.insert(Black, 1);
            }
            _ => {}
        }
    }
    pub fn toggle(&mut self, key: Key) {
        self.set(key, (!self.on(key)) as u8);
    }
    pub fn reset_tools(&mut self) {
        self.values
            .retain(|k, _| *k >= Key::Duration || *k == Key::Scopes);
    }
    pub fn budget(&self) -> Budget {
        BUDGETS[self.index(Key::Power)]
    }
    pub fn effects(&self, photo: bool, clean: bool) -> Settings {
        use Key::*;
        if photo {
            return Settings::default();
        }
        let show = |k| !clean && self.on(k);
        Settings {
            profile: if self.on(Log) {
                [3, 1, 2][self.index(Curve)]
            } else {
                0
            },
            sensitivity: if show(Peak) {
                self.get(Sensitivity).into()
            } else {
                0
            },
            peak_color: self.get(Tint).into(),
            false_color: show(False).into(),
            zebra: if show(Zebra) {
                self.get(Threshold).into()
            } else {
                101
            },
            white: if show(Clip) && self.on(White) {
                self.get(Hi).into()
            } else {
                101
            },
            black: if show(Clip) && self.on(Black) {
                self.get(Lo).into()
            } else {
                101
            },
            flip: 0, // mirrored in the compositing pass, including references and crop
        }
    }
    pub fn remember(&mut self, endpoint: Endpoint) {
        self.cameras.retain(|ep| ep != &endpoint);
        self.cameras.insert(0, endpoint);
        self.cameras.truncate(8);
    }
    pub fn load(dir: &Path) -> Self {
        let path = dir.join("preferences.json");
        let mut prefs: Self = fs::metadata(&path)
            .ok()
            .filter(|m| m.len() <= 65536)
            .and_then(|_| fs::read(path).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        prefs.values.retain(|k, _| k.sticky());
        prefs.cameras.retain(|ep| match ep {
            Endpoint::Usb => true,
            Endpoint::Wifi(ip) => ip.is_empty() || ip.parse::<std::net::Ipv4Addr>().is_ok(),
        });
        prefs.cameras.truncate(8);
        prefs
    }
    pub fn save(&self, dir: &Path) -> io::Result<()> {
        let mut copy = self.clone();
        copy.values.retain(|k, _| k.sticky());
        let temp = dir.join(format!("preferences.{}.tmp", std::process::id()));
        fs::create_dir_all(dir)?;
        fs::write(&temp, serde_json::to_vec(&copy)?)?;
        fs::rename(temp, dir.join("preferences.json"))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use Key::*;
    #[test]
    fn no_processing_leaks_into_photo() {
        let mut p = Preferences::default();
        for k in [Peak, Log, Zebra, Mirror, Clip, False, Lut] {
            p.set(k, 1);
        }
        assert_eq!(p.effects(true, false), Settings::default());
        let v = p.effects(false, false);
        assert_eq!(
            (v.profile, v.sensitivity, v.zebra, v.black, v.white),
            (3, 61, 95, 2, 98)
        );
        let c = p.effects(false, true);
        assert_eq!(
            (c.profile, c.sensitivity, c.zebra, c.black, c.white),
            (3, 0, 101, 101, 101)
        );
    }
    #[test]
    fn settings_invariants() {
        let mut p = Preferences::default();
        p.set(Crop, 1);
        p.set(Safe, 0);
        assert!(!p.on(Crop));
        p.set(SafeSize, 4);
        assert!(p.on(Safe));
        assert_eq!(p.get(SafeSize), 60);
        p.set(Overlay, 1);
        p.set(Chroma, 1);
        assert!(!p.on(Overlay));
        p.set(Power, 255);
        assert_eq!(p.budget().fps, 30);
        p.set(Quick, 1);
        p.reset_tools();
        assert!(p.on(Quick));
        assert_eq!(p.budget().fps, 25);
    }
}
