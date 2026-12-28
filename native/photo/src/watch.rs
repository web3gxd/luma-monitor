//! One outstanding directory request. No polling thread and no full listing on idle ticks.
use super::files::{Root, handle};
use std::cell::UnsafeCell;
use std::fs::File;
use std::io;
use std::mem::offset_of;
use windows::Win32::{
    Foundation::{ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, ERROR_NOTIFY_ENUM_DIR},
    Storage::FileSystem::{
        FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
        FILE_NOTIFY_INFORMATION, ReadDirectoryChangesW,
    },
    System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
};

pub enum Changes {
    Idle,
    Names(Vec<String>),
    Overflow,
}

const BYTES: usize = 64 * 1024;

pub struct Watch {
    file: File,
    op: Box<UnsafeCell<OVERLAPPED>>,
    buffer: Box<UnsafeCell<[u32; BYTES / 4]>>,
    pending: bool,
}

impl Watch {
    pub fn new(root: &Root) -> io::Result<Self> {
        let mut watch = Self {
            file: root.watch_file()?,
            op: Box::new(UnsafeCell::new(OVERLAPPED::default())),
            buffer: Box::new(UnsafeCell::new([0; BYTES / 4])),
            pending: false,
        };
        watch.start()?;
        Ok(watch)
    }

    fn start(&mut self) -> io::Result<()> {
        // SAFETY: stable boxed storage is not touched until GetOverlappedResult completes.
        // This is the only asynchronous request on the directory handle.
        let result = unsafe {
            *self.op.get() = OVERLAPPED::default();
            ReadDirectoryChangesW(
                handle(&self.file),
                self.buffer.get().cast(),
                BYTES as u32,
                false,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_LAST_WRITE
                    | FILE_NOTIFY_CHANGE_SIZE,
                None,
                Some(self.op.get()),
                None,
            )
        };
        if let Err(e) = result
            && e.code() != ERROR_IO_PENDING.to_hresult()
        {
            return Err(e.into());
        }
        self.pending = true;
        Ok(())
    }

    pub fn changes(&mut self) -> io::Result<Changes> {
        let mut len = 0;
        // SAFETY: both the file and request remain alive until completion.
        let result =
            unsafe { GetOverlappedResult(handle(&self.file), self.op.get(), &mut len, false) };
        if let Err(e) = &result
            && e.code() == ERROR_IO_INCOMPLETE.to_hresult()
        {
            return Ok(Changes::Idle);
        }
        self.pending = false;
        let change = match result {
            Err(e) if e.code() != ERROR_NOTIFY_ENUM_DIR.to_hresult() => return Err(e.into()),
            Ok(()) if len > 0 && len as usize <= BYTES => self.names(len as usize),
            _ => Changes::Overflow,
        };
        self.start()?;
        Ok(change)
    }

    fn names(&self, len: usize) -> Changes {
        // SAFETY: called only after a completed operation. Its byte count is checked above.
        let data = unsafe { std::slice::from_raw_parts(self.buffer.get().cast::<u8>(), len) };
        let mut at = 0;
        let mut names = Vec::new();
        const START: usize = offset_of!(FILE_NOTIFY_INFORMATION, FileName);
        loop {
            let Some(entry) = data.get(at..).filter(|e| e.len() >= START) else {
                return Changes::Overflow;
            };
            let next = u32::from_ne_bytes(entry[..4].try_into().unwrap()) as usize;
            let size = u32::from_ne_bytes(entry[8..12].try_into().unwrap()) as usize;
            let Some(name) = entry.get(START..START + size).filter(|b| b.len() % 2 == 0) else {
                return Changes::Overflow;
            };
            let chars = name
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_ne_bytes(*b));
            let Ok(name) = char::decode_utf16(chars).collect::<Result<String, _>>() else {
                return Changes::Overflow;
            };
            names.push(name);
            if next == 0 {
                return Changes::Names(names);
            }
            if next < START + size {
                return Changes::Overflow;
            }
            at += next;
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if self.pending {
            let mut len = 0;
            // SAFETY: cancellation may race completion. Always wait before releasing storage.
            unsafe {
                let _ = CancelIoEx(handle(&self.file), Some(self.op.get()));
                let _ = GetOverlappedResult(handle(&self.file), self.op.get(), &mut len, true);
            }
        }
    }
}
