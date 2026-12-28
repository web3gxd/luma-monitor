use crate::{Error, Result};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Setting {
    pub value: i64,
    pub choices: Vec<i64>,
    code: u16,
    width: usize,
}

/// Unknown telemetry is -1. Choices are the values writable in the current camera mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub battery: i64,
    pub rec: i64,
    pub photos: i64,
    pub seconds: i64,
    pub heat: i64,
    pub touch: i64,
    pub tracking: i64,
    pub dest: i64,
    pub zoom: i64,
    pub lv: i64,
    pub settings: BTreeMap<String, Setting>,
    queue: i64,
    pub(crate) url: Option<String>,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            battery: -1,
            rec: -1,
            photos: -1,
            seconds: -1,
            heat: -1,
            touch: -1,
            tracking: -1,
            dest: -1,
            zoom: -1,
            lv: -1,
            queue: -1,
            settings: BTreeMap::new(),
            url: None,
        }
    }
}

fn key(code: u16) -> Option<&'static str> {
    Some(match code {
        0x5007 => "aperture",
        0x5005 => "wb",
        0x500a => "focus",
        0x500e => "mode",
        0x5010 => "ev",
        0xd20d => "shutter",
        0xd20f => "kelvin",
        0xd21e | 0xd226 => "iso",
        0xd22c => "area",
        0xd26a => "quality",
        0xd241 => "format",
        0xd242 => "rate",
        0xd23f => "profile",
        0xd283 => "tap",
        0xd25f => "zoomMode",
        _ => return None,
    })
}

const TRUNCATED: Error = Error::Malformed("Неполный ответ Sony");

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        self.0.split_off(..n).ok_or(TRUNCATED)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn string(&mut self) -> Result<String> {
        let n = self.u8()? as usize;
        if n == 0 {
            return Ok(String::new());
        }
        let bytes = self.take(2 * n)?;
        let text = bytes
            .strip_suffix(&[0, 0])
            .ok_or(Error::Malformed("Некорректная строка Sony"))?;
        char::decode_utf16(
            text.as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes),
        )
        .collect::<std::result::Result<String, _>>()
        .map_err(|_| Error::Malformed("Неверная кодировка строки Sony"))
    }

    fn skip_array(&mut self, width: usize) -> Result<()> {
        let count = self.u32()? as usize;
        self.take(count.checked_mul(width).ok_or(TRUNCATED)?)?;
        Ok(())
    }

    fn value(&mut self, ty: u16) -> Result<i64> {
        Ok(match ty {
            1 => self.u8()? as i8 as i64,
            2 => self.u8()? as i64,
            3 => self.u16()? as i16 as i64,
            4 => self.u16()? as i64,
            5 => self.u32()? as i32 as i64,
            6 => self.u32()? as i64,
            7 | 8 => self.u64()? as i64,
            9 | 10 => {
                self.take(8)?;
                self.u64()? as i64
            }
            0xffff => {
                let n = self.u8()? as usize;
                self.take(2 * n)?;
                0
            }
            0x4001..=0x400a => {
                self.skip_array(1 << ((ty - 0x4001) / 2))?;
                0
            }
            _ => return Err(Error::Malformed("Неизвестный тип параметра Sony")),
        })
    }

    // Older firmware omits the second list of values writable right now.
    fn boundary(&self, offset: usize) -> bool {
        matches!(self.0.get(offset..), Some([]) | Some([_, 0x50..=0xff, ..]))
    }

    fn list(&mut self, ty: u16, writable: bool, choices: &mut Vec<i64>) -> Result<()> {
        choices.clear();
        let n = self.u16()?;
        for _ in 0..n {
            let v = self.value(ty)?;
            if writable && n <= 2048 {
                choices.push(v);
            }
        }
        Ok(())
    }
}

impl Status {
    pub fn saves_to_card(&self) -> bool {
        matches!(self.dest, 0x10 | 0x11)
    }

    /// Only confirmed idle and recording states can authorize another action.
    pub fn recording_state(&self) -> Option<bool> {
        match self.rec {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }

    pub fn can_take_photo(&self) -> bool {
        self.saves_to_card()
            && self.recording_state() == Some(false)
            && (1..0xffff_ffff).contains(&self.photos)
    }

    /// Accessing C001 before the ready bit and a nonzero count can hang the camera.
    pub fn photo_ready(&self) -> bool {
        self.dest == 0x11 && (0x8001..0xffff).contains(&self.queue)
    }

    pub(crate) fn writable(&self, name: &str, value: i64) -> Result<(u32, usize)> {
        self.settings
            .get(name)
            .filter(|s| s.choices.contains(&value))
            .map(|s| (s.code as u32, s.width))
            .ok_or(Error::Rejected(
                "Настройка недоступна в текущем режиме Sony",
            ))
    }

    pub(crate) fn parse(packet: &[u8]) -> Result<Self> {
        let mut r = Reader(packet);
        let count = r.u64()?;
        if !(1..=4096).contains(&count) {
            return Err(Error::Malformed("Некорректное число параметров Sony"));
        }
        let mut status = Self::default();
        let mut seen = BTreeSet::new();
        for _ in 0..count {
            let code = r.u16()?;
            let ty = r.u16()?;
            let access = r.u8()?;
            let enabled = r.u8()?;
            // Compact SDIO controls are five bytes, regardless of type.
            if access & 128 != 0 && r.boundary(5) {
                r.take(5)?;
                continue;
            }
            let name = key(code);
            let writable = access == 1 && enabled == 1 && name.is_some() && (1..=6).contains(&ty);
            r.value(ty)?;
            let value = if code == 0xd278 && ty == 0xffff {
                status.url = Some(r.string()?);
                0
            } else {
                r.value(ty)?
            };
            let mut choices = Vec::new();
            match r.u8()? {
                0 => (),
                1 => {
                    let (min, max, step) = (r.value(ty)?, r.value(ty)?, r.value(ty)?);
                    if writable && step > 0 && max >= min && (max - min) / step < 1024 {
                        choices.extend((min..=max).step_by(step as usize));
                    }
                }
                2 => {
                    r.list(ty, writable, &mut choices)?;
                    if !r.boundary(0) {
                        r.list(ty, writable, &mut choices)?;
                    }
                }
                _ => return Err(Error::Malformed("Неизвестный формат параметра Sony")),
            }
            if matches!(code, 0xd21e | 0xd226 | 0xd20d) && ty != 6 {
                continue;
            }
            if !seen.insert(code) {
                return Err(Error::Malformed("Повтор параметра Sony"));
            }
            match code {
                0xd218 => status.battery = value,
                0xd21d => status.rec = value,
                0xd249 => status.photos = value,
                0xd24a => status.seconds = value,
                0xd251 => status.heat = value,
                0xd284 => status.touch = value,
                0xd285 => status.tracking = value,
                0xd222 => status.dest = value,
                0xd25c => status.zoom = value,
                0xd221 => status.lv = value,
                0xd215 => status.queue = value,
                _ => (),
            }
            if let Some(name) = name {
                // Firmware 1.00 can expose both ISO properties. Prefer D21E unless only D226 is writable.
                if let Some(other) = status.settings.get(name)
                    && if code == 0xd226 {
                        !other.choices.is_empty() || choices.is_empty()
                    } else {
                        choices.is_empty() && !other.choices.is_empty()
                    }
                {
                    continue;
                }
                let width = if writable { 1 << ((ty - 1) / 2) } else { 0 };
                status.settings.insert(
                    name.into(),
                    Setting {
                        value,
                        choices,
                        code,
                        width,
                    },
                );
            }
        }
        if !r.0.is_empty() {
            return Err(Error::Malformed("Лишние данные в ответе Sony"));
        }
        Ok(status)
    }
}

pub(crate) fn verify_model(info: &[u8]) -> Result<()> {
    let mut r = Reader(info);
    r.take(8)?;
    r.string()?;
    r.take(2)?;
    for _ in 0..5 {
        r.skip_array(2)?;
    }
    r.string()?;
    if !r.string()?.trim().eq_ignore_ascii_case("ZV-E10") {
        return Err(Error::Rejected(
            "Поддерживается Sony ZV-E10 первого поколения",
        ));
    }
    Ok(())
}

pub(crate) fn photo_info(info: &[u8]) -> Result<(String, usize)> {
    let mut r = Reader(info);
    r.take(8)?;
    let size = r.u32()? as usize;
    if !(1..=64 * 1024 * 1024).contains(&size) {
        return Err(Error::Malformed("Некорректный размер снимка Sony"));
    }
    r.take(40)?;
    let name = r.string()?;
    Ok((name, size))
}
