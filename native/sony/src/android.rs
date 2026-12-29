//! Android grants permission and claims the STILL_IMAGE interface. Rust duplicates
//! its fd and uses usbfs directly, with no JNI calls for individual bulk transfers.
use crate::{Error, Result, usb::Bulk};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

const BULK_IN: usize = 16 * 1024;
const SMALL_IN: usize = 4 * 1024;
const _: () = assert!(SMALL_IN < BULK_IN && SMALL_IN.is_multiple_of(1024));

// Duplicate inside the JNI callback, while Java still owns the grant. A
// queued connection attempt must never refer to a recycled descriptor.
#[derive(Debug)]
pub struct AndroidUsb {
    fd: OwnedFd,
    input: u8,
    output: u8,
    first: bool,
    read_limit: usize,
    awaiting_jpeg: bool,
}
impl AndroidUsb {
    pub fn claim(fd: i32, input: u8, output: u8) -> Result<Self> {
        if !(0x81..=0x8f).contains(&input) || !(1..=15).contains(&output) {
            return Err(Error::Rejected("Нет USB-канала PTP"));
        }
        let fd = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error().into());
        }
        // SAFETY: F_DUPFD_CLOEXEC returned a fresh descriptor.
        Ok(Self {
            fd: unsafe { OwnedFd::from_raw_fd(fd) },
            input,
            output,
            first: true,
            read_limit: BULK_IN,
            awaiting_jpeg: false,
        })
    }

    fn timeout(&self) -> u32 {
        // Only the initial GetDeviceInfo can span wake-up after USB permission.
        // Never repeat a write, even on a timeout before the first frame.
        if self.first { 5000 } else { 2500 }
    }
}

pub(super) fn log_close(session: bool, poisoned: bool, cancelled: bool, reply: Option<Result<()>>) {
    let cause = if poisoned {
        "transport error"
    } else if cancelled {
        "cancel"
    } else if session {
        "worker ended"
    } else {
        "open failed"
    };
    let status = match reply {
        Some(Ok(())) => "ACK".to_owned(),
        Some(Err(Error::Ptp(code))) => format!("PTP {code:04X}"),
        Some(Err(_)) => "failed".to_owned(),
        None if !session => "no session".to_owned(),
        None => "skipped (out of sync)".to_owned(),
    };
    log_usb(4, &format!("CloseSession: {status}, {cause}"));
}

pub(super) fn log_failure(message: &str) {
    log_usb(5, message);
}

fn log_usb(level: i32, message: &str) {
    #[link(name = "log")]
    unsafe extern "C" {
        fn __android_log_write(
            level: i32,
            tag: *const libc::c_char,
            message: *const libc::c_char,
        ) -> i32;
    }
    // Only transport state and codes. No buffers, file names or identifiers.
    if let Ok(text) = std::ffi::CString::new(message) {
        unsafe {
            __android_log_write(level, c"LumaUSB".as_ptr(), text.as_ptr());
        }
    }
}

// NDK linux/usbdevice_fs.h: USBDEVFS_BULK, _IOWR('U', 2, struct usbdevfs_bulktransfer).
#[repr(C)]
struct Transfer {
    ep: u32,
    len: u32,
    timeout: u32,
    data: *mut libc::c_void,
}

const BULK: libc::Ioctl = libc::_IOWR::<Transfer>(b'U' as u32, 2);

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<Transfer>() == 24 && BULK as u32 == 0xc018_5502);

impl Transfer {
    fn run(&mut self, fd: &OwnedFd) -> io::Result<usize> {
        // USBDEVFS_BULK completes synchronously. All buffers below outlive this ioctl.
        let n = unsafe { libc::ioctl(fd.as_raw_fd(), BULK, self as *mut Transfer) };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    }

    fn read(fd: &OwnedFd, input: u8, data: &mut [u8], timeout: u32) -> io::Result<usize> {
        Self {
            ep: input as u32,
            len: data.len() as u32,
            timeout,
            data: data.as_mut_ptr().cast(),
        }
        .run(fd)
    }
}

impl Bulk for AndroidUsb {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        // This is a validated OUT endpoint. The kernel reads but cannot write this slice.
        let n = Transfer {
            ep: self.output as u32,
            len: data.len() as u32,
            timeout: self.timeout(),
            data: data.as_ptr().cast_mut().cast(),
        }
        .run(&self.fd)?;
        if n != data.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }

    fn receive(&mut self, data: &mut [u8]) -> io::Result<usize> {
        // usbfs allocates a kernel buffer for each BULK request. Limit that
        // allocation without changing PTP sizes or copying the frame.
        let len = data.len().min(self.read_limit);
        let n = Transfer::read(&self.fd, self.input, &mut data[..len], self.timeout())?;
        if n > 0 {
            self.first = false;
        }
        Ok(n)
    }

    fn receive_preview(&mut self, id: u32, data: &mut [u8]) -> io::Result<usize> {
        let first = match self.receive(data) {
            Ok(n) => return Ok(n),
            Err(error) => error,
        };
        if first.raw_os_error() != Some(libc::ENOMEM)
            || self.read_limit <= SMALL_IN
            || data.len() <= SMALL_IN
        {
            return Err(first);
        }
        // usbfs may refuse its temporary buffer before submitting an IN.
        // Continue this same Live View reply once. No new OUT or control
        // request. The parser still requires the complete data and matching ACK.
        self.read_limit = SMALL_IN;
        self.awaiting_jpeg = true;
        log_failure(&format!("USB 12 · LIVE IN 1009 #{id} · 16 -> 4 KiB"));
        self.receive(data).map_err(|error| {
            log_failure(&format!(
                "LIVE IN 1009 #{id} · 4 KiB failed ({:?})",
                error.raw_os_error()
            ));
            first
        })
    }

    fn preview_ok(&mut self, id: u32) {
        if self.awaiting_jpeg {
            self.awaiting_jpeg = false;
            log_usb(4, &format!("LIVE IN 1009 #{id} · 4 KiB JPEG OK"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_connection_fails_before_using_endpoints() {
        assert!(matches!(AndroidUsb::claim(-1, 0x81, 2), Err(Error::Io(_))));
        for (input, output) in [(1, 2), (0x80, 2), (0x81, 0), (0x81, 0x82)] {
            assert!(matches!(
                AndroidUsb::claim(-1, input, output),
                Err(Error::Rejected(_))
            ));
        }
    }

    #[test]
    fn descriptor_is_held_even_if_the_original_grant_is_dropped() {
        let f = std::fs::File::open("/dev/null").unwrap();
        let usb = AndroidUsb::claim(f.as_raw_fd(), 0x81, 2).unwrap();
        assert_ne!(usb.fd.as_raw_fd(), f.as_raw_fd());
        drop(f);
        assert!(std::fs::File::from(usb.fd).metadata().is_ok());
    }
}
