use crate::{Error, Result};
use std::ops::{Deref, Range};
use std::sync::{Arc, Mutex, Weak};

pub(crate) const PHOTO: u32 = 0xffffc001;

pub struct PhotoFile {
    pub name: String,
    pub bytes: PhotoBytes,
    pub connection: u64,
}

type Storage = Mutex<Option<Vec<u8>>>;

/// One file in flight per connection, independent of status and Live View.
/// A failed disk write can retain this buffer across camera reconnects.
pub struct PhotoBytes {
    packet: Vec<u8>,
    image: Range<usize>,
    pool: Weak<Storage>,
}

impl Deref for PhotoBytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.packet[self.image.clone()]
    }
}

impl AsRef<[u8]> for PhotoBytes {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl Drop for PhotoBytes {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.upgrade() {
            *pool.lock().unwrap() = Some(std::mem::take(&mut self.packet));
        }
    }
}

pub(crate) struct PhotoPool(Arc<Storage>);

impl Default for PhotoPool {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Some(Vec::new()))))
    }
}

impl PhotoPool {
    pub fn available(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }

    pub fn receive(
        &self,
        size: usize,
        header: usize,
        read: impl FnOnce(&mut [u8]) -> Result<()>,
    ) -> Result<PhotoBytes> {
        if !(1..=64 << 20).contains(&size) {
            return Err(Error::Rejected("Некорректный размер снимка Sony"));
        }
        let packet = self
            .0
            .lock()
            .unwrap()
            .take()
            .ok_or(Error::Rejected("Предыдущий снимок ещё не записан"))?;
        let end = header + size;
        let mut bytes = PhotoBytes {
            packet,
            image: header..end,
            pool: Arc::downgrade(&self.0),
        };
        let target = &mut bytes.packet;
        if target.capacity() < end {
            // Release the smaller RAW before asking for a larger one.
            *target = Vec::new();
            target
                .try_reserve_exact(header + size.next_multiple_of(1 << 20))
                .map_err(|_| Error::Rejected("Недостаточно памяти для снимка Sony"))?;
        }
        // Keep initialized storage across ARW → JPEG → ARW. Transport receives
        // the exact range and confirms its length before the lease escapes.
        if target.len() < end {
            target.resize(end, 0);
        }
        read(&mut target[..end])?;
        Ok(bytes)
    }
}
