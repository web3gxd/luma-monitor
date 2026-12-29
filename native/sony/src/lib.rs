//! Single-owner Sony ZV-E10 PC Remote session. The caller schedules camera work
//! on one thread. Only Cancel and completed PhotoFiles cross thread boundaries.
#[cfg(target_os = "android")]
mod android;
mod control;
#[cfg(windows)]
mod direct;
mod http;
mod photo;
mod properties;
mod usb;
#[cfg(windows)]
mod wia;
mod wifi;

#[cfg(target_os = "android")]
pub use android::AndroidUsb;
pub use control::{Cancel, Command, Queued};
pub use photo::{PhotoBytes, PhotoFile};
pub use properties::{Setting, Status};

use luma_core::ptpip;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use std::{fmt, io, thread};

pub type Result<T> = std::result::Result<T, Error>;

/// Keep the UI's signal watchdog independent of blocked camera I/O.
pub const STALE_AFTER: Duration = Duration::from_secs(4);

#[derive(Debug)]
pub enum Error {
    Cancelled,
    Io(io::Error),
    Malformed(&'static str),
    Ptp(u16),
    Rejected(&'static str),
}

impl Error {
    /// Reconnect only the transport, never resubmit a command or a consumed file.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Cancelled | Self::Io(_) | Self::Malformed(_))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => out.write_str("Соединение с Sony закрыто"),
            Self::Malformed(message) | Self::Rejected(message) => out.write_str(message),
            Self::Io(error) => fmt::Display::fmt(error, out),
            Self::Ptp(0x2019) => out.write_str("Sony занята (0x2019)"),
            Self::Ptp(code) => write!(out, "Sony PTP 0x{code:04X}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
impl From<ptpip::Error> for Error {
    fn from(error: ptpip::Error) -> Self {
        match error {
            ptpip::Error::Io(e) => Self::Io(e),
            ptpip::Error::Ptp(code) => Self::Ptp(code),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Link {
    Usb,
    #[cfg(windows)]
    Wia,
    Wifi(Ipv4Addr),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreviewKind {
    Pending,
    Ptp,
    Http,
}

trait Transport {
    fn call(&mut self, op: u16, out: Option<&[u8]>, params: &[u32]) -> Result<&[u8]>;
    fn preview(&mut self) -> Result<Option<&mut [u8]>>;
    fn read_photo(&mut self, target: &mut [u8]) -> Result<()>;
    fn photo_header(&self) -> usize {
        0
    }
    fn manages_session(&self) -> bool {
        false
    }
    fn link(&self) -> Link {
        Link::Usb
    }
    fn live_view_url(&mut self, _url: &str) {}
    fn preview_kind(&self) -> PreviewKind {
        PreviewKind::Ptp
    }
    fn pause_preview(&mut self) {}
}

pub struct Camera {
    device: Box<dyn Transport>,
    cancel: Cancel,
    status: Status,
    status_at: Instant,
    connection: u64,
    photos: photo::PhotoPool,
    session: bool,
    poisoned: bool,
    plain_status: bool,
    frame_errors: u8,
    // Last field so the handle outlives the transport and its PTP session.
    #[cfg(windows)]
    usb_owner: Option<direct::Owner>,
}

impl Camera {
    /// Empty IP requests Sony SSDP discovery. The GUID is in PTP/IP wire order.
    pub fn wifi(ip: &str, guid: [u8; 16], cancel: Cancel) -> Result<Self> {
        cancel.claim()?;
        let device = wifi::Wifi::open(ip.trim(), guid, cancel.clone())?;
        Self::connect(device, cancel)
    }

    /// Local QA fixture only. No SSDP, saved pairing identity, LAN or physical USB.
    #[cfg(any(test, feature = "qa"))]
    pub fn loopback(port: u16, cancel: Cancel) -> Result<Self> {
        cancel.claim()?;
        let device = wifi::Wifi::connect(Ipv4Addr::LOCALHOST, port, [77; 16], cancel.clone())?;
        Self::connect(device, cancel)
    }

    /// Keep a single owner on the worker thread, whether Windows supplies
    /// WIA or an existing WinUSB/libusbK driver owns this camera.
    #[cfg(windows)]
    pub fn usb(cancel: Cancel) -> Result<Self> {
        cancel.claim()?;
        let owner = direct::Owner::claim()?;
        let mut camera = direct::connect(wia::Wia::open(), direct::Device::open, cancel)?;
        camera.usb_owner = Some(owner);
        Ok(camera)
    }

    #[cfg(target_os = "android")]
    pub fn android(usb: AndroidUsb, cancel: Cancel) -> Result<Self> {
        cancel.claim()?;
        Self::connect(usb::Ptp::new(usb, cancel.clone()), cancel)
    }

    fn connect(device: impl Transport + 'static, cancel: Cancel) -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut camera = Self {
            device: Box::new(device),
            cancel,
            status: Status::default(),
            status_at: Instant::now(),
            connection: NEXT.fetch_add(1, Ordering::Relaxed),
            photos: photo::PhotoPool::default(),
            session: false,
            poisoned: false,
            plain_status: false,
            frame_errors: 0,
            #[cfg(windows)]
            usb_owner: None,
        };
        if !camera.device.manages_session() {
            camera.call(0x1001, None, &[])?;
            camera.call(0x1002, None, &[1])?;
            camera.session = true;
        }
        camera.call(0x9201, None, &[1, 0, 0])?;
        camera.call(0x9201, None, &[2, 0, 0])?;
        camera.call(0x9202, None, &[300])?;
        camera.call(0x9201, None, &[3, 0, 0])?;
        properties::verify_model(camera.call(0x1001, None, &[])?)?;
        for attempt in 0..=12 {
            match camera.read_status() {
                Err(Error::Ptp(0x2019)) if attempt < 12 => {
                    thread::sleep(Duration::from_millis(200))
                }
                other => {
                    other?;
                    break;
                }
            }
        }
        camera.cancel.ready();
        Ok(camera)
    }

    pub fn connection(&self) -> u64 {
        self.connection
    }
    pub fn link(&self) -> Link {
        self.device.link()
    }
    pub fn status(&self) -> &Status {
        &self.status
    }
    /// Request time of the last successful 0x9209, including unchanged bits.
    /// Busy, cached reads and preview packets cannot advance this clock. A delayed
    /// pre-Home response must not be mistaken for the first foreground poll.
    pub fn status_at(&self) -> Instant {
        self.status_at
    }
    pub fn preview_kind(&self) -> PreviewKind {
        self.device.preview_kind()
    }

    fn call(&mut self, op: u16, out: Option<&[u8]>, params: &[u32]) -> Result<&[u8]> {
        self.cancel.check()?;
        self.exchange(op, out, params)
    }

    // Only releases may bypass cancellation. Never write into a desynchronized transport.
    fn exchange(&mut self, op: u16, out: Option<&[u8]>, params: &[u32]) -> Result<&[u8]> {
        if self.poisoned {
            return Err(Error::Cancelled);
        }
        let result = self.device.call(op, out, params);
        if result.as_ref().is_err_and(Error::is_terminal) {
            self.poisoned = true;
            self.cancel.check()?;
            self.cancel.cancel();
        }
        result
    }

    /// A poll racing the UI's background transition is a cached read, not a disconnect.
    pub fn refresh(&mut self) -> Result<&Status> {
        self.cancel.check()?;
        if self.cancel.hidden() {
            return Ok(&self.status);
        }
        self.read_status()
    }

    fn read_status(&mut self) -> Result<&Status> {
        let plain = self.plain_status;
        let mut requested = Instant::now();
        let data = match self.call(0x9209, None, if plain { &[] } else { &[0, 0] }) {
            Err(Error::Ptp(0x201d)) if !plain => {
                self.plain_status = true;
                requested = Instant::now();
                self.call(0x9209, None, &[])?
            }
            result => result?,
        };
        self.status = Status::parse(data).inspect_err(|_| self.cancel.cancel())?;
        self.status_at = requested;
        if let Some(url) = self.status.url.take() {
            self.device.live_view_url(&url);
        }
        Ok(&self.status)
    }

    /// A frame borrows transport storage only until the next call. None means no new frame yet.
    pub fn preview(&mut self) -> Result<Option<&mut [u8]>> {
        self.cancel.check()?;
        if self.cancel.hidden() {
            return Ok(None);
        }
        let epoch = self.cancel.preview_epoch();
        let started = Instant::now();
        match self.device.preview() {
            Ok(jpeg) => {
                self.frame_errors = 0;
                self.cancel.check()?;
                Ok(
                    if self.cancel.preview_epoch() == epoch && started.elapsed() < STALE_AFTER {
                        jpeg
                    } else {
                        None
                    },
                )
            }
            Err(Error::Ptp(0x200f | 0x2019)) => Ok(None),
            Err(Error::Ptp(_)) if self.frame_errors < 4 => {
                self.frame_errors += 1;
                Ok(None)
            }
            Err(error) => {
                self.poisoned = true;
                self.cancel.check()?;
                self.cancel.cancel();
                Err(if error.is_terminal() {
                    error
                } else {
                    Error::Malformed("Live View прерван")
                })
            }
        }
    }

    pub fn pause_preview(&mut self) {
        self.cancel.pause_preview();
        self.device.pause_preview();
    }

    /// Returns the last observed status, never an optimistic update. Poll to confirm changes.
    pub fn command(&mut self, queued: Queued) -> Result<&Status> {
        self.cancel.validate(&queued)?;
        if self.status_at.elapsed() >= STALE_AFTER {
            return Err(Error::Rejected("Дождись обновления статуса Sony"));
        }
        match queued.command {
            Command::Start | Command::Stop => {
                self.refresh()?;
                let start = queued.command == Command::Start;
                if self.status.recording_state() != Some(!start) {
                    return Err(Error::Rejected("Проверь статус REC на Sony"));
                }
                self.cancel.validate(&queued)?;
                self.control(0xd2c8, if start { 2 } else { 1 })?;
            }
            Command::Af => {
                let _guard = self.cancel.protect_release(&queued)?;
                self.pulse(0xd2c1, 2, 1, 320)?;
            }
            Command::Photo | Command::CardPhoto | Command::TetherPhoto => {
                self.refresh()?;
                if !self.status.saves_to_card() {
                    return Err(Error::Rejected(
                        "Выбери Camera Only или PC + Camera на Sony",
                    ));
                }
                // The user can change PC Remote on the camera while a UI click is queued.
                if queued.command == Command::CardPhoto && self.status.dest != 0x10 {
                    return Err(Error::Rejected("Для фото на SD выбери Camera Only на Sony"));
                }
                if queued.command == Command::TetherPhoto && self.status.dest != 0x11 {
                    return Err(Error::Rejected("Для передачи выбери PC + Camera на Sony"));
                }
                if !self.status.can_take_photo() {
                    return Err(Error::Rejected("Выбери режим фото и проверь карту памяти"));
                }
                let _guard = self.cancel.protect_release(&queued)?;
                let result = self.control(0xd2c1, 2).and_then(|_| {
                    thread::sleep(Duration::from_millis(260));
                    self.cancel.validate(&queued)?;
                    self.pulse(0xd2c2, 2, 1, 100)
                });
                self.release(0xd2c1, 1, result)?;
            }
            Command::Mf(value) => self.control(0xd2d1, value)?,
            Command::Zoom(value) => {
                let _guard = self.cancel.protect_release(&queued)?;
                self.pulse(0xd2dd, value, 0, 240)?;
            }
            Command::Tap(x, y) => {
                if self.status.touch != 1 {
                    return Err(Error::Rejected("Sony сейчас блокирует сенсорный фокус"));
                }
                let xy = (x as u32) << 16 | y as u32;
                self.call(0x9207, Some(&xy.to_le_bytes()), &[0xd2e4])?;
            }
            Command::Cancel => {
                let _guard = self.cancel.protect_release(&queued)?;
                self.pulse(0xd2e5, 2, 1, 50)?;
            }
            Command::Set(ref name, value) => {
                self.refresh()?;
                let (code, width) = self.status.writable(name, value)?;
                self.cancel.validate(&queued)?;
                self.call(0x9205, Some(&value.to_le_bytes()[..width]), &[code])?;
            }
        }
        Ok(&self.status)
    }

    fn control(&mut self, code: u32, value: i16) -> Result<()> {
        self.call(0x9207, Some(&value.to_le_bytes()), &[code])?;
        Ok(())
    }

    fn release(&mut self, code: u32, value: i16, result: Result<()>) -> Result<()> {
        if !self.poisoned {
            self.exchange(0x9207, Some(&value.to_le_bytes()), &[code])?;
        }
        result
    }

    fn pulse(&mut self, code: u32, down: i16, up: i16, ms: u64) -> Result<()> {
        let result = self
            .control(code, down)
            .map(|_| thread::sleep(Duration::from_millis(ms)));
        self.release(code, up, result)
    }

    /// Poll readiness, ObjectInfo and GetObject on the same thread, without intervening requests.
    pub fn take_photo_file(&mut self) -> Result<Option<PhotoFile>> {
        self.cancel.check()?;
        let epoch = self.cancel.epoch();
        if !self.cancel.tether_allowed(epoch) || !self.photos.available() {
            return Ok(None);
        }
        let result = self.poll_photo(epoch);
        match result {
            Err(Error::Ptp(0x2019 | 0x2009)) => Ok(None),
            Err(Error::Rejected(_)) if !self.cancel.tether_allowed(epoch) => Ok(None),
            Err(ref error) if error.is_terminal() => {
                self.poisoned = true;
                self.cancel.cancel();
                result
            }
            _ => result,
        }
    }

    fn poll_photo(&mut self, epoch: u64) -> Result<Option<PhotoFile>> {
        if !self.read_status()?.photo_ready() || !self.cancel.tether_allowed(epoch) {
            return Ok(None);
        }
        let (name, size) = properties::photo_info(self.call(0x1008, None, &[photo::PHOTO])?)?;
        if !self.cancel.tether_allowed(epoch) {
            return Ok(None);
        }
        let bytes = self
            .photos
            .receive(size, self.device.photo_header(), |target| {
                self.cancel.check()?;
                if !self.cancel.tether_allowed(epoch) {
                    return Err(Error::Rejected("Приём снимков приостановлен"));
                }
                if let Err(error) = self.device.read_photo(target) {
                    self.cancel.check()?;
                    return Err(error);
                }
                Ok(())
            })?;
        Ok(Some(PhotoFile {
            name,
            bytes,
            connection: self.connection,
        }))
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.pause_preview();
        let reply = (self.session && !self.poisoned)
            .then(|| self.device.call(0x1003, None, &[]).map(|_| ()));
        #[cfg(target_os = "android")]
        if self.device.link() == Link::Usb {
            android::log_close(
                self.session,
                self.poisoned,
                self.cancel.is_cancelled(),
                reply,
            );
        }
        #[cfg(not(target_os = "android"))]
        let _ = reply;
        self.cancel.cancel();
    }
}

#[cfg(test)]
mod benchmark;
#[cfg(test)]
mod tests;
