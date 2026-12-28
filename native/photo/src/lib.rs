//! Native Windows photo sessions. Call these blocking operations on the photo worker.
#![cfg(windows)]

use std::{io, path::PathBuf, sync::Arc};

mod album;
mod capture;
mod catalog;
mod decode;
mod files;
mod metadata;
mod stream;
mod watch;

// Windows directory case tables operate on UTF-16 code units. A full Unicode
// expansion or a mapping of two surrogates can point at an unrelated filename.
fn key(name: &str) -> String {
    if name.is_ascii() {
        return name.to_ascii_uppercase();
    }
    name.chars()
        .map(|ch| {
            let mut upper = ch.to_uppercase();
            let first = upper.next().unwrap();
            if ch.len_utf16() != 1 || first.len_utf16() != 1 || upper.next().is_some() {
                ch
            } else {
                first
            }
        })
        .collect()
}
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rating {
    /// -1 indicates a protected sidecar. Valid user ratings are 0..=5.
    pub stars: i8,
    /// Reject / unflagged / pick.
    pub pick: i8,
}

impl Rating {
    const PROTECTED: Self = Self { stars: -1, pick: 0 };

    fn valid(self) -> bool {
        (0..=5).contains(&self.stars) && (-1..=1).contains(&self.pick)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: u64,
    pub name: String,
    pub embedded: bool,
    pub raw: bool,
    pub image_rev: u64,
    pub rating: Rating,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub folder: PathBuf,
    pub revision: u64,
    pub subset: bool,
    pub unread_stars: bool,
    pub raw_only: usize,
    pub catalog_warning: String,
    pub items: Vec<Item>,
}

#[derive(Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// Full displayed JPEG dimensions after EXIF orientation, before scaling.
    pub original: [u32; 2],
    /// Tightly packed, top-left, oriented RGBA8 ready for the renderer.
    pub rgba: Arc<[u8]>,
}

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Frame")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("original", &self.original)
            .field("bytes", &self.rgba.len())
            .finish()
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Construct on the dedicated photo thread. The decoder owns its thread's COM apartment.
#[derive(Default)]
pub struct Session {
    album: Option<album::Album>,
    decoder: Option<decode::Decoder>,
    capture: capture::Capture,
    serial: u64,
    revision: u64,
}

fn no_folder() -> io::Error {
    invalid("Сначала выбери папку съёмки")
}

type Request<'a> = Option<&'a mut dyn FnMut() -> bool>;

fn check(request: &mut Request<'_>) -> io::Result<()> {
    if request.as_mut().is_some_and(|current| !current()) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

impl Session {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn snapshot(&self) -> Snapshot {
        self.album.as_ref().map_or_else(
            || Snapshot {
                revision: self.revision,
                ..Default::default()
            },
            |a| a.snapshot(self.revision),
        )
    }

    /// The current selection stays active until the replacement has been read in full.
    pub fn select(&mut self, paths: &[PathBuf]) -> io::Result<()> {
        self.retry()?;
        let (root, chosen) = album::selection(paths)?;
        let next = album::Album::open(root, chosen, self.album.as_ref(), &mut self.serial, true)?;
        if let Some(old) = &self.album
            && old.root != next.root
        {
            self.capture.folder_changed(&old.root);
        }
        self.album = Some(next);
        self.revision += 1;
        Ok(())
    }

    pub fn close(&mut self) -> io::Result<()> {
        self.retry()?;
        if let Some(old) = self.album.take() {
            self.capture.folder_changed(&old.root);
        }
        self.revision += 1;
        Ok(())
    }

    /// Process directory events and up to 25 ms / 64 deferred camera ratings.
    /// True also requests a short next tick when indexing more unrated RAWs.
    /// Compare revision() to decide whether to send another snapshot to the UI.
    pub fn poll(&mut self, index_stars: bool) -> io::Result<bool> {
        let before = self.revision;
        if let Some(album) = &mut self.album {
            album.poll(index_stars, &mut self.serial, &mut self.revision)?;
            if index_stars && album.needs_index() {
                return Ok(true);
            }
        }
        Ok(self.revision != before)
    }

    pub fn rate(&mut self, id: u64, expected: Rating, mark: Rating) -> io::Result<()> {
        self.album
            .as_mut()
            .ok_or_else(no_folder)?
            .rate(id, expected, mark, &mut self.revision)
    }

    pub fn frame(&mut self, id: u64, thumb: bool) -> io::Result<Frame> {
        self.frame_fit(id, if thumb { album::THUMB_EDGE } else { u32::MAX })
    }

    /// Decode to at most the requested long edge. Never upscale the source.
    pub fn frame_fit(&mut self, id: u64, max_edge: u32) -> io::Result<Frame> {
        self.decode(id, max_edge, None)
    }

    /// Cancel obsolete navigation work between strips. A cancelled decode returns
    /// ErrorKind::Interrupted and never publishes a partially initialized image.
    pub fn frame_fit_while(
        &mut self,
        id: u64,
        max_edge: u32,
        mut current: impl FnMut() -> bool,
    ) -> io::Result<Frame> {
        self.decode(id, max_edge, Some(&mut current))
    }

    fn decode(&mut self, id: u64, max_edge: u32, mut request: Request<'_>) -> io::Result<Frame> {
        check(&mut request)?;
        if max_edge == 0 {
            return Err(invalid("Пустой размер превью"));
        }
        let album = self.album.as_mut().ok_or_else(no_folder)?;
        if self.decoder.is_none() {
            self.decoder = Some(decode::Decoder::new()?);
        }
        album.frame(
            self.decoder.as_ref().unwrap(),
            id,
            max_edge,
            &mut self.revision,
            &mut request,
        )
    }

    /// Do not pull another camera object or drop the session while this is true.
    pub fn has_pending_write(&self) -> bool {
        self.capture.has_pending()
    }

    /// True if the most recent receive/retry published the first object of a shot.
    /// A delayed companion can be published outside this selection and return Ok(None).
    pub fn last_capture_starts_shot(&self) -> bool {
        self.capture.starts_shot
    }

    /// Takes ownership without copying the WIA or PTP buffer. A disk failure keeps it for retry.
    /// Ok(None) completes a pair outside the current folder or subset.
    pub fn receive<T: AsRef<[u8]> + Send + 'static>(
        &mut self,
        connection: u64,
        name: &str,
        bytes: T,
    ) -> io::Result<Option<PathBuf>> {
        if self.album.is_none() {
            return Err(no_folder());
        }
        self.capture.queue(connection, name, bytes)?;
        self.retry()
    }

    pub fn retry(&mut self) -> io::Result<Option<PathBuf>> {
        if !self.has_pending_write() {
            self.capture.starts_shot = false;
            return Ok(None);
        }
        let path = self
            .capture
            .save(self.album.as_mut().ok_or_else(no_folder)?, &mut self.serial)?;
        if path.is_some() {
            self.revision += 1;
        }
        Ok(path)
    }
}
