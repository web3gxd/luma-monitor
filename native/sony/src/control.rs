use crate::{Error, Result};
use luma_core::ptpip;
use std::net::{Shutdown, TcpStream};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Start,
    Stop,
    Af,
    /// Monitor: either Sony setting which keeps a copy on the card.
    Photo,
    /// Studio: explicit SD shutter, without a tether folder.
    CardPhoto,
    /// Studio: receive the file on the PC and keep the original on the card.
    TetherPhoto,
    Mf(i16),
    Zoom(i16),
    Tap(u16, u16),
    Cancel,
    Set(String, i64),
}

const INVALID: Error = Error::Rejected("Некорректная команда Sony");
const STALE: Error = Error::Rejected("Команда Sony отменена после смены сеанса");
const FOREGROUND: u64 = 0;
const SUSPENDED: u64 = 1;
const TETHER_ONLY: u64 = 2;
const MODE: u64 = 3;

impl Command {
    pub(crate) fn validate(&self) -> Result<()> {
        match self {
            Self::Mf(v) if !(-7..=7).contains(v) => Err(INVALID),
            Self::Zoom(v) if !(-1..=1).contains(v) => Err(INVALID),
            Self::Tap(x, y) if *x >= 640 || *y >= 480 => Err(INVALID),
            Self::Set(name, _) if name.is_empty() || name.len() > 16 => Err(INVALID),
            _ => Ok(()),
        }
    }
}

impl FromStr for Command {
    type Err = Error;

    fn from_str(input: &str) -> Result<Self> {
        if input.len() > 64 {
            return Err(INVALID);
        }
        let mut words = input.split(':');
        let cmd = match (words.next(), words.next(), words.next(), words.next()) {
            (Some("start"), None, None, None) => Self::Start,
            (Some("stop"), None, None, None) => Self::Stop,
            (Some("af"), None, None, None) => Self::Af,
            (Some("photo"), None, None, None) => Self::Photo,
            (Some("cancel"), None, None, None) => Self::Cancel,
            (Some("mf"), Some(v), None, None) => Self::Mf(v.parse().map_err(|_| INVALID)?),
            (Some("zoom"), Some(v), None, None) => Self::Zoom(v.parse().map_err(|_| INVALID)?),
            (Some("tap"), Some(x), Some(y), None) => Self::Tap(
                x.parse().map_err(|_| INVALID)?,
                y.parse().map_err(|_| INVALID)?,
            ),
            (Some("set"), Some(name), Some(v), None) => {
                Self::Set(name.into(), v.parse().map_err(|_| INVALID)?)
            }
            _ => return Err(INVALID),
        };
        cmd.validate()?;
        Ok(cmd)
    }
}

/// Single-use message. Tag it on the UI thread *before* queueing it, including during pairing.
#[derive(Debug)]
pub struct Queued {
    owner: Weak<State>,
    epoch: u64,
    until: Instant,
    pub(crate) command: Command,
}

#[derive(Default)]
struct Channel {
    ptp: Option<ptpip::Cancel>,
    pressed: bool,
}

#[derive(Default)]
struct State {
    claimed: AtomicBool,
    cancelled: AtomicBool,
    // Two low bits select the mode. Every transition invalidates queued controls.
    epoch: AtomicU64,
    channel: Mutex<Channel>,
    preview_epoch: AtomicU64,
    http: Mutex<Option<TcpStream>>,
}

/// Cloneable, thread-safe handle for exactly one connection, including its initial pairing.
#[derive(Clone, Default)]
pub struct Cancel(Arc<State>);

impl Cancel {
    pub fn queue(&self, command: Command) -> Queued {
        Queued {
            owner: Arc::downgrade(&self.0),
            epoch: self.epoch(),
            until: Instant::now() + crate::STALE_AFTER,
            command,
        }
    }

    pub fn visible(&self, shown: bool) {
        self.set_mode(if shown { FOREGROUND } else { SUSPENDED });
    }

    /// Keep a desktop tethered folder receiving originals with controls and preview disabled.
    pub fn background_tether(&self) {
        self.set_mode(TETHER_ONLY);
    }

    fn set_mode(&self, mode: u64) {
        let changed = self
            .0
            .epoch
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |old| {
                (old & MODE != mode).then(|| (old & !MODE).wrapping_add(4) | mode)
            });
        if mode != FOREGROUND && changed.is_ok() {
            self.pause_preview();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }

    /// Interrupt HTTP independently of the camera worker (freeze, review, background).
    pub fn pause_preview(&self) {
        let mut http = self.0.http.lock().unwrap();
        self.0.preview_epoch.fetch_add(1, Ordering::AcqRel);
        if let Some(socket) = http.take() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    pub fn cancel(&self) {
        if self.0.cancelled.swap(true, Ordering::AcqRel) {
            return;
        }
        self.pause_preview();
        let channel = self.0.channel.lock().unwrap();
        if !channel.pressed
            && let Some(ptp) = &channel.ptp
        {
            ptp.close();
        }
    }

    pub(crate) fn claim(&self) -> Result<()> {
        self.check()?;
        if self.0.claimed.swap(true, Ordering::AcqRel) {
            return Err(Error::Rejected("Используй новый сеанс подключения"));
        }
        Ok(())
    }

    pub(crate) fn ready(&self) {
        self.0.epoch.fetch_add(4, Ordering::AcqRel);
    }

    pub(crate) fn register_ptp(&self, ptp: ptpip::Cancel) -> Result<()> {
        let mut channel = self.0.channel.lock().unwrap();
        self.check()?;
        channel.ptp = Some(ptp);
        Ok(())
    }

    pub(crate) fn preview_epoch(&self) -> u64 {
        self.0.preview_epoch.load(Ordering::Acquire)
    }

    pub(crate) fn register_http(&self, epoch: u64, stream: &TcpStream) -> Result<()> {
        let mut http = self.0.http.lock().unwrap();
        if self.preview_epoch() != epoch || self.is_cancelled() || self.hidden() {
            return Err(Error::Cancelled);
        }
        *http = Some(stream.try_clone()?);
        Ok(())
    }

    pub(crate) fn clear_http(&self, epoch: u64) {
        let mut http = self.0.http.lock().unwrap();
        if self.preview_epoch() == epoch {
            *http = None;
        }
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.0.epoch.load(Ordering::Acquire)
    }

    pub(crate) fn hidden(&self) -> bool {
        self.epoch() & MODE != FOREGROUND
    }

    pub(crate) fn tether_allowed(&self, epoch: u64) -> bool {
        epoch & MODE != SUSPENDED && self.epoch() == epoch
    }

    pub(crate) fn validate(&self, queued: &Queued) -> Result<()> {
        self.check()?;
        if !queued.owner.ptr_eq(&Arc::downgrade(&self.0))
            || queued.epoch & MODE != FOREGROUND
            || self.epoch() != queued.epoch
        {
            return Err(STALE);
        }
        // A long file transfer or status exchange can outlive a button press.
        // Expire the original intent, but never suppress a paired release.
        if Instant::now() >= queued.until {
            return Err(Error::Rejected("Команда Sony устарела и отменена"));
        }
        queued.command.validate()
    }

    // Do not tear down the command socket between pressing and releasing a button.
    pub(crate) fn protect_release(&self, queued: &Queued) -> Result<Press> {
        let mut channel = self.0.channel.lock().unwrap();
        self.validate(queued)?;
        channel.pressed = true;
        Ok(Press(self.clone()))
    }
}

pub(crate) struct Press(Cancel);

impl Drop for Press {
    fn drop(&mut self) {
        let cancel = &self.0;
        let mut channel = cancel.0.channel.lock().unwrap();
        channel.pressed = false;
        if cancel.is_cancelled()
            && let Some(ptp) = &channel.ptp
        {
            ptp.close();
        }
    }
}

#[test]
fn queued_commands_expire_even_without_reconnecting() {
    // Exercise the real queue and clock without opening a transport.
    let owner = Cancel::default();
    let queued = owner.queue(Command::Photo);
    assert!(owner.validate(&queued).is_ok());
    std::thread::sleep(queued.until.saturating_duration_since(Instant::now()));
    assert!(matches!(owner.validate(&queued), Err(Error::Rejected(_))));
    assert!(owner.protect_release(&queued).is_err());
    assert!(owner.validate(&owner.queue(Command::Af)).is_ok());
}
