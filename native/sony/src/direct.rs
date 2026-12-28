//! Windows may expose the ZV-E10 through libusbK or WinUSB instead of WIA.
//! Use the selected driver as installed. Never reset, detach or reconfigure it.
use crate::{Camera, Cancel, Error, Result, Transport, usb};
use rusb::{Context, DeviceHandle, TransferType, UsbContext};
use std::{io, time::Duration};
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE},
        System::Threading::CreateMutexW,
    },
    core::{PCWSTR, w},
};

const VID_PID: (u16, u16) = (0x054c, 0x0d97);
const TIMEOUT: Duration = Duration::from_millis(3500);

// Some USB drivers permit more than one process to claim the same interface.
// This is an existence-only lease. No kernel mutex wait or thread ownership.
pub(super) struct Owner(HANDLE);

impl Owner {
    pub fn claim() -> Result<Self> {
        Self::named(w!("Local\\LUMA.Monitor.USB.054C.0D97"))
    }
    fn named(name: PCWSTR) -> Result<Self> {
        // SAFETY: the UTF-16 name is kept alive through the kernel call.
        let lease = Self(
            unsafe { CreateMutexW(None, false, name) }
                .map_err(|e| io::Error::other(e.message()))?,
        );
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Err(Error::Rejected("Sony уже открыта в другом окне LUMA"));
        }
        Ok(lease)
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        // SAFETY: only this lease closes the handle returned by CreateMutexW.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

// Probe the second driver only before a PTP transaction has been sent.
// In particular, do not replay a failed handshake through another driver.
pub(super) fn connect<W: Transport + 'static, B: usb::Bulk + 'static>(
    wia: Result<W>,
    direct: impl FnOnce() -> Result<Option<B>>,
    cancel: Cancel,
) -> Result<Camera> {
    cancel.check()?;
    match wia {
        Ok(device) => Camera::connect(device, cancel),
        Err(wia_error @ Error::Io(_)) => {
            let device = direct()?.ok_or(wia_error)?;
            Camera::connect(usb::Ptp::new(device, cancel.clone()), cancel)
        }
        // Never bypass an ambiguous selection by probing another driver.
        Err(error) => Err(error),
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Interface {
    number: u8,
    input: u8,
    output: u8,
}

fn select(
    number: u8,
    alternate: u8,
    class: u8,
    endpoints: impl Iterator<Item = (u8, TransferType)>,
) -> Option<Interface> {
    // PC Remote only, no UVC, audio, mass storage or non-default alt settings.
    if alternate != 0 || !matches!(class, 6 | 0xff) {
        return None;
    }
    let mut input = None;
    let mut output = None;
    for (address, kind) in endpoints {
        if kind != TransferType::Bulk {
            continue;
        }
        let slot = if address & 128 != 0 {
            &mut input
        } else {
            &mut output
        };
        if address & 0x70 != 0 || address & 15 == 0 || slot.replace(address).is_some() {
            return None;
        }
    }
    Some(Interface {
        number,
        input: input?,
        output: output?,
    })
}

pub(super) struct Device {
    handle: DeviceHandle<Context>,
    pipes: Interface,
}

fn usb_error(error: rusb::Error) -> io::Error {
    use io::ErrorKind::*;
    let (kind, message) = match error {
        rusb::Error::Busy | rusb::Error::Access => (
            PermissionDenied,
            "Sony занята. Закрой Imaging Edge и другие программы для камеры",
        ),
        rusb::Error::Timeout => (TimedOut, "Sony не ответила по USB"),
        rusb::Error::NoDevice => (NotConnected, "Sony отключена от USB"),
        rusb::Error::NotSupported => (
            Unsupported,
            "Проверь режим PC Remote и установленный драйвер Sony",
        ),
        _ => return io::Error::other(format!("USB Sony · {error}")),
    };
    io::Error::new(kind, message)
}
impl Device {
    pub fn open() -> Result<Option<Self>> {
        let context = Context::new().map_err(usb_error)?;
        let devices = context.devices().map_err(usb_error)?;
        let mut candidates = devices.iter().filter(|d| {
            d.device_descriptor()
                .is_ok_and(|desc| (desc.vendor_id(), desc.product_id()) == VID_PID)
        });
        let Some(camera) = candidates.next() else {
            return Ok(None);
        };
        if candidates.next().is_some() {
            return Err(Error::Rejected("Подключи к USB одну Sony ZV-E10"));
        }
        let config = camera.active_config_descriptor().map_err(usb_error)?;
        let mut choices = config
            .interfaces()
            .flat_map(|i| i.descriptors())
            .filter_map(|d| {
                select(
                    d.interface_number(),
                    d.setting_number(),
                    d.class_code(),
                    d.endpoint_descriptors()
                        .map(|ep| (ep.address(), ep.transfer_type())),
                )
            });
        let pipes = choices.next().ok_or(Error::Rejected(
            "Не найден интерфейс PC Remote. Проверь режим USB на Sony",
        ))?;
        if choices.next().is_some() {
            return Err(Error::Rejected("Неоднозначный интерфейс PC Remote"));
        }
        // DeviceHandle releases the claimed interface before closing the
        // device, even after a timeout, a cancelled handshake or unplugging.
        let handle = camera.open().map_err(usb_error)?;
        handle.claim_interface(pipes.number).map_err(usb_error)?;
        Ok(Some(Self { handle, pipes }))
    }
}
impl usb::Bulk for Device {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        let n = self
            .handle
            .write_bulk(self.pipes.output, data, TIMEOUT)
            .map_err(usb_error)?;
        if n != data.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }
    fn receive(&mut self, data: &mut [u8]) -> io::Result<usize> {
        self.handle
            .read_bulk(self.pipes.input, data, TIMEOUT)
            .map_err(usb_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusb::TransferType::{Bulk, Interrupt, Isochronous};

    #[test]
    fn only_a_single_pair_of_bulk_endpoints_can_run_ptp() {
        let sony = [(0x81, Bulk), (0x02, Bulk), (0x83, Interrupt)];
        assert_eq!(
            select(0, 0, 6, sony.into_iter()),
            Some(Interface {
                number: 0,
                input: 0x81,
                output: 2
            })
        );
        assert_eq!(
            select(3, 0, 255, [(6, Bulk), (0x89, Bulk)].into_iter()),
            Some(Interface {
                number: 3,
                input: 0x89,
                output: 6
            })
        );
        for (alt, class) in [(1, 6), (0, 8), (0, 14), (0, 1)] {
            assert!(select(0, alt, class, sony.into_iter()).is_none());
        }
        for pair in [
            [(0x81, Isochronous), (2, Bulk)],
            [(0, Bulk), (129, Bulk)],
            [(0x81, Bulk), (0x82, Bulk)],
            [(0x90, Bulk), (2, Bulk)],
        ] {
            assert!(select(0, 0, 6, pair.into_iter()).is_none());
        }
        assert!(select(0, 0, 6, sony.into_iter().chain([(0x84, Bulk)])).is_none());
    }

    #[test]
    fn only_one_owner_is_allowed_until_close() {
        let name = windows::core::HSTRING::from(format!("Local\\Luma.QA.{}", std::process::id()));
        let claim = || Owner::named(PCWSTR(name.as_ptr()));
        let first = claim().unwrap();
        assert!(matches!(claim(), Err(Error::Rejected(_))));
        assert!(matches!(claim(), Err(Error::Rejected(_))));
        drop(first);
        assert!(claim().is_ok());
    }

    struct NoDevice;
    impl usb::Bulk for NoDevice {
        fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
            assert_eq!(&bytes[6..8], &0x1001u16.to_le_bytes());
            Err(io::ErrorKind::NotConnected.into())
        }
        fn receive(&mut self, _: &mut [u8]) -> io::Result<usize> {
            panic!("read after failed command")
        }
    }

    #[test]
    fn fallback_only_after_discovery_and_before_commands() {
        let missing = || Err::<usb::Ptp<NoDevice>, _>(Error::Io(io::ErrorKind::NotFound.into()));
        assert!(matches!(
            connect(missing(), || Ok(None::<NoDevice>), Cancel::default()),
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound
        ));
        let cancel = Cancel::default();
        cancel.cancel();
        let forbidden = || -> Result<Option<NoDevice>> { panic!("unexpected direct USB probe") };
        assert!(matches!(
            connect(
                Err::<usb::Ptp<NoDevice>, _>(Error::Rejected("ambiguous")),
                forbidden,
                Cancel::default()
            ),
            Err(Error::Rejected("ambiguous"))
        ));
        assert!(matches!(
            connect(missing(), forbidden, cancel),
            Err(Error::Cancelled)
        ));
        assert!(matches!(
            connect(missing(), || Ok(Some(NoDevice)), Cancel::default()),
            Err(Error::Io(_))
        ));
        let cancel = Cancel::default();
        assert!(matches!(
            connect(
                Ok(usb::Ptp::new(NoDevice, cancel.clone())),
                forbidden,
                cancel
            ),
            Err(Error::Io(_))
        ));
    }
}
