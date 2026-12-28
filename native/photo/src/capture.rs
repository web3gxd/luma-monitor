//! Tether publication owns the transfer until the complete object is durably staged and renamed.
use super::album::Album;
use super::files::{Asset, Root, Staged, absent};
use super::invalid;
use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;

#[derive(Default)]
pub struct Capture {
    connection: u64,
    pairs: VecDeque<(String, Asset)>,
    // Unfinished pairs share one owner. After switching folders only an
    // uninterrupted run of their verified companions may return there.
    previous: Option<Root>,
    pending: Option<Incoming>,
    pub(super) starts_shot: bool,
}

struct Incoming {
    base: String,
    named: bool,
    jpeg: bool,
    bytes: Box<dyn AsRef<[u8]> + Send>,
}

fn base_name(name: &str) -> Option<String> {
    let (base, ext) = name.rsplit_once('.')?;
    if !(1..=72).contains(&base.len())
        || !base
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        || !["JPG", "JPEG", "ARW"]
            .iter()
            .any(|e| ext.eq_ignore_ascii_case(e))
    {
        return None;
    }
    let base = base.to_ascii_uppercase();
    let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((base.starts_with("COM") || base.starts_with("LPT"))
            && base.len() == 4
            && base.as_bytes()[3].is_ascii_digit());
    Some(if reserved {
        format!("SONY_{base}")
    } else {
        base
    })
}

fn free(root: &Root, name: &str) -> io::Result<bool> {
    for ext in ["ARW", "JPG", "JPEG", "xmp", "acr"] {
        if !absent(&root.path.join(format!("{name}.{ext}")))? {
            return Ok(false);
        }
    }
    Ok(true)
}

impl Incoming {
    fn accepts(&self, first: &Asset) -> io::Result<bool> {
        if Asset::read(&first.path)?.as_ref() != Some(first)
            || !absent(&first.path.with_extension("JPEG"))?
            || !absent(
                &first
                    .path
                    .with_extension(if self.jpeg { "JPG" } else { "ARW" }),
            )?
        {
            return Ok(false);
        }
        // Lightroom can save edits after a RAW was received but before the JPEG arrives.
        Ok(self.jpeg
            || (absent(&first.path.with_extension("xmp"))?
                && absent(&first.path.with_extension("acr"))?))
    }
}

impl Capture {
    pub fn folder_changed(&mut self, root: &Root) {
        if !self.pairs.is_empty() && self.previous.is_none() {
            self.previous = Some(root.clone());
        }
    }

    fn clear_pairs(&mut self) {
        self.pairs.clear();
        self.previous = None;
    }

    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn queue<T: AsRef<[u8]> + Send + 'static>(
        &mut self,
        connection: u64,
        name: &str,
        bytes: T,
    ) -> io::Result<()> {
        self.starts_shot = false;
        if self.has_pending() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Предыдущий кадр ещё не сохранён",
            ));
        }
        if self.connection != connection {
            self.clear_pairs();
            self.connection = connection;
        }
        let data = bytes.as_ref();
        let jpeg = data.len() > 4
            && data.starts_with(&[0xff, 0xd8, 0xff])
            && super::decode::jpeg_end(data).is_some();
        let raw = data.len() > 8 && (data.starts_with(b"II*\0") || data.starts_with(b"MM\0*"));
        if !jpeg && !raw {
            self.clear_pairs();
            return Err(invalid(
                "Неполный или неизвестный файл Sony. Проверь оригинал на карте",
            ));
        }
        let base = base_name(name);
        self.pending = Some(Incoming {
            named: base.is_some(),
            base: base.unwrap_or_else(|| "SONY".into()),
            jpeg,
            bytes: Box::new(bytes),
        });
        Ok(())
    }

    pub fn save(&mut self, album: &mut Album, serial: &mut u64) -> io::Result<Option<PathBuf>> {
        self.starts_shot = false;
        let Some(photo) = &self.pending else {
            return Ok(None);
        };
        let mut root = &album.root;
        let mut companion = None;
        // A camera may queue RAW1, RAW2, JPEG1, JPEG2 even with a repeated
        // original name. File suffixes are assigned on the first arrival.
        let opposite = if photo.jpeg { ".ARW" } else { ".JPG" };
        let candidate = self.pairs.iter().position(|(name, first)| {
            photo.named && name == &photo.base && first.name().ends_with(opposite)
        });
        if let Some(index) = candidate {
            let first = &self.pairs[index].1;
            if let Some(owner) = &self.previous {
                owner.check()?;
            }
            if photo.accepts(first)? {
                root = self.previous.as_ref().unwrap_or(&album.root);
                companion = Some(first.clone());
            }
        }
        let _dir = root.lock()?;
        let _pair = companion.as_ref().map(Asset::open).transpose()?;
        let base = if let Some(first) = &companion {
            first.name().rsplit_once('.').unwrap().0.to_owned()
        } else {
            let mut candidate = photo.base.clone();
            for index in 1u64.. {
                if free(root, &candidate)? {
                    break;
                }
                candidate = format!("{}_{index}", photo.base);
            }
            candidate
        };
        let dest = root
            .path
            .join(&base)
            .with_extension(if photo.jpeg { "JPG" } else { "ARW" });
        let stage = Staged::write(root, photo.bytes.as_ref().as_ref())?;
        let _writer = root.writer()?;
        root.check()?;
        let valid = match &companion {
            Some(first) => photo.accepts(first)?,
            None => free(root, &base)?,
        };
        if !valid {
            return Err(invalid(
                "Папка изменилась во время передачи. Повтори сохранение",
            ));
        }
        let published = stage.publish(&dest, None)?;
        self.starts_shot = companion.is_none();
        // From here on retrying publication would duplicate the shot. Release the camera buffer.
        let current = *root == album.root;
        let photo = self.pending.take().unwrap();
        drop(photo.bytes);
        if let Some(index) = candidate {
            self.pairs.remove(index);
        }
        if self.pairs.is_empty() || (self.previous.is_some() && self.starts_shot) {
            self.clear_pairs();
        }
        let saved = Asset::from(&published, &dest)?;
        drop(published);
        if !current {
            return Ok(None);
        }
        if self.starts_shot && photo.named {
            self.pairs.push_back((photo.base, saved.clone()));
            if self.pairs.len() > 64 {
                self.pairs.pop_front();
            }
        }
        let shown = album.captured(saved, companion, serial);
        Ok(shown.then(|| album.root.display().join(dest.file_name().unwrap())))
    }
}
