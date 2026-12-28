//! Read-only WIC stream over one validated JPEG region of a locked file.
//! Coalesce the decoder's small reads without retaining a whole ARW preview.
use std::{ffi::c_void, fs::File, io, ops::Range, os::windows::fs::FileExt, ptr, sync::Mutex};
use windows::Win32::{
    Foundation::{
        E_FAIL, E_INVALIDARG, E_NOTIMPL, E_POINTER, S_FALSE, S_OK, STG_E_ACCESSDENIED,
        STG_E_READFAULT, STG_E_SEEKERROR,
    },
    System::Com::{
        ISequentialStream_Impl, IStream, IStream_Impl, LOCKTYPE, STATFLAG, STATSTG, STGC,
        STGTY_STREAM, STREAM_SEEK, STREAM_SEEK_CUR, STREAM_SEEK_END, STREAM_SEEK_SET,
    },
};
use windows_core::{HRESULT, Ref, Result, implement};

const WINDOW: usize = 128 * 1024;

struct Cursor {
    pos: u64,
    first: u64,
    valid: usize,
    bytes: Vec<u8>,
}

#[implement(IStream)]
struct Jpeg {
    file: File,
    offset: u64,
    len: u64,
    cursor: Mutex<Cursor>,
}

pub(super) fn open(file: &File, span: &Range<u64>) -> io::Result<IStream> {
    if span.is_empty() {
        return Err(super::invalid("Пустой диапазон JPEG"));
    }
    let len = span.end - span.start;
    Ok(Jpeg {
        file: file.try_clone()?,
        offset: span.start,
        len,
        cursor: Mutex::new(Cursor {
            pos: 0,
            first: 0,
            valid: 0,
            bytes: vec![0; len.min(WINDOW as u64) as usize],
        }),
    }
    .into())
}

impl ISequentialStream_Impl for Jpeg_Impl {
    fn Read(&self, dst: *mut c_void, cb: u32, read: *mut u32) -> HRESULT {
        if dst.is_null() && cb != 0 {
            return E_POINTER;
        }
        let Ok(mut c) = self.cursor.lock() else {
            return E_FAIL;
        };
        let count = self.len.saturating_sub(c.pos).min(u64::from(cb)) as usize;
        let mut copied = 0;
        while copied < count {
            let at = c.pos;
            if at < c.first || at - c.first >= c.valid as u64 {
                let n = (self.len - at).min(c.bytes.len() as u64) as usize;
                c.valid = 0;
                let Ok(n) = self.file.seek_read(&mut c.bytes[..n], self.offset + at) else {
                    break;
                };
                if n == 0 {
                    break;
                }
                c.first = at;
                c.valid = n;
            }
            let start = (at - c.first) as usize;
            let block = (c.valid - start).min(count - copied);
            // SAFETY: WIC supplies cb writable bytes. The private read window is
            // disjoint and only its initialized subrange intersects this read.
            unsafe {
                ptr::copy_nonoverlapping(
                    c.bytes.as_ptr().add(start),
                    dst.cast::<u8>().add(copied),
                    block,
                );
            }
            c.pos += block as u64;
            copied += block;
        }
        if !read.is_null() {
            // SAFETY: the optional COM out parameter points to one ULONG.
            unsafe { read.write(copied as u32) }
        }
        if copied < count {
            STG_E_READFAULT
        } else if copied == cb as usize {
            S_OK
        } else {
            S_FALSE
        }
    }

    fn Write(&self, _: *const c_void, _: u32, _: *mut u32) -> HRESULT {
        STG_E_ACCESSDENIED
    }
}

impl IStream_Impl for Jpeg_Impl {
    fn Seek(&self, delta: i64, origin: STREAM_SEEK, position: *mut u64) -> Result<()> {
        let mut c = self.cursor.lock().map_err(|_| E_FAIL)?;
        let base = match origin {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => c.pos,
            STREAM_SEEK_END => self.len,
            _ => return Err(E_INVALIDARG.into()),
        };
        c.pos = base.checked_add_signed(delta).ok_or(STG_E_SEEKERROR)?;
        if !position.is_null() {
            // SAFETY: the optional COM out parameter points to one ULARGE_INTEGER.
            unsafe { position.write(c.pos) }
        }
        Ok(())
    }

    fn Stat(&self, info: *mut STATSTG, _: &STATFLAG) -> Result<()> {
        if info.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: COM supplies writable storage for STATSTG. Do not reveal the
        // host filename or any offsets outside the embedded image.
        unsafe {
            info.write(STATSTG {
                r#type: STGTY_STREAM.0 as u32,
                cbSize: self.len,
                ..Default::default()
            });
        }
        Ok(())
    }

    fn SetSize(&self, _: u64) -> Result<()> {
        Err(STG_E_ACCESSDENIED.into())
    }
    fn CopyTo(&self, _: Ref<IStream>, _: u64, _: *mut u64, _: *mut u64) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Commit(&self, _: &STGC) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Revert(&self) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn LockRegion(&self, _: u64, _: u64, _: &LOCKTYPE) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }
    fn Clone(&self) -> Result<IStream> {
        Err(E_NOTIMPL.into())
    }
}
