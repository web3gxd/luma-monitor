//! Windows WIA's PTP driver owns the session and transaction IDs.
use crate::{Error, Result, Transport, photo::PHOTO};
use std::io;
use windows::Win32::Devices::ImageAcquisition::{
    IWiaDevMgr, IWiaItemExtras, WIA_DEVINFO_ENUM_LOCAL, WIA_DIP_DEV_ID, WIA_DIP_PNP_ID, WiaDevMgr,
};
use windows::Win32::System::Com::StructuredStorage::{
    PROPSPEC, PROPSPEC_0, PROPVARIANT, PRSPEC_PROPID,
};
use windows::Win32::System::Com::{
    CLSCTX_LOCAL_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Variant::VT_BSTR;
use windows::core::{BSTR, Interface};

const HEADER: usize = 30;
const VENDOR_COMMAND: u32 = 0x0100;

fn wia_error(error: windows::core::Error) -> Error {
    Error::Io(io::Error::other(format!(
        "Windows WIA 0x{:08X}: {}",
        error.code().0,
        error.message()
    )))
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // Camera is !Send. All WIA objects drop before their apartment on the same thread.
        unsafe { CoUninitialize() };
    }
}

fn selected(id: &str) -> bool {
    id.to_ascii_uppercase().contains("VID_054C&PID_0D97")
}

fn find_camera() -> Result<IWiaItemExtras> {
    // All pointers passed to WIA refer to initialized local storage of the declared length.
    unsafe {
        let manager: IWiaDevMgr =
            CoCreateInstance(&WiaDevMgr, None, CLSCTX_LOCAL_SERVER).map_err(wia_error)?;
        let devices = manager
            .EnumDeviceInfo(WIA_DEVINFO_ENUM_LOCAL as i32)
            .map_err(wia_error)?;
        let keys = [WIA_DIP_DEV_ID, WIA_DIP_PNP_ID].map(|propid| PROPSPEC {
            ulKind: PRSPEC_PROPID,
            Anonymous: PROPSPEC_0 { propid },
        });
        let mut candidate = None;
        loop {
            let mut props = None;
            let mut count = 0;
            devices.Next(1, &mut props, &mut count).map_err(wia_error)?;
            let Some(props) = props.filter(|_| count == 1) else {
                break;
            };
            let mut values = [PROPVARIANT::default(), PROPVARIANT::default()];
            if props
                .ReadMultiple(2, keys.as_ptr(), values.as_mut_ptr())
                .is_err()
            {
                continue;
            }
            let [id, pnp] = values.each_ref().map(|v| {
                (v.vt() == VT_BSTR)
                    .then(|| BSTR::try_from(v).ok())
                    .flatten()
            });
            if let Some(id) = id.filter(|s| !s.is_empty())
                && (selected(&id.to_string()) || pnp.is_some_and(|s| selected(&s.to_string())))
            {
                if candidate.is_some() {
                    return Err(Error::Rejected("Подключи к USB одну Sony ZV-E10"));
                }
                candidate = Some(id);
            }
        }
        let id = candidate.ok_or_else(|| io::Error::new(
            io::ErrorKind::NotFound,
            "Windows не видит ZV-E10. Включи PC Remote → USB, проверь кабель и закрой Imaging Edge.",
        ))?;
        manager
            .CreateDevice(&id)
            .and_then(|device| device.cast())
            .map_err(wia_error)
    }
}

// PTP_VENDOR_DATA_IN is packed. Construct bytes directly, with no Rust struct padding.
fn encode(request: &mut Vec<u8>, op: u16, out: Option<&[u8]>, params: &[u32]) -> Result<()> {
    if params.len() > 5 || out.is_some_and(|v| v.len() > 4096) {
        return Err(Error::Rejected("Неверные параметры запроса WIA"));
    }
    let phase: u32 = if out.is_some() {
        4
    } else if matches!(op, 0x1002 | 0x1003) {
        5
    } else {
        3
    };
    request.clear();
    request.extend(op.to_le_bytes());
    request.extend([0; 8]);
    for value in params {
        request.extend(value.to_le_bytes());
    }
    request.resize(30, 0);
    request.extend((params.len() as u32).to_le_bytes());
    request.extend(phase.to_le_bytes());
    if let Some(data) = out {
        request.extend(data);
    }
    Ok(())
}

fn payload(packet: &mut [u8], received: usize) -> Result<&mut [u8]> {
    if !(HEADER..=packet.len()).contains(&received) {
        return Err(Error::Malformed("Неполный ответ WIA"));
    }
    let code = u16::from_le_bytes([packet[0], packet[1]]);
    if code != 0x2001 {
        return Err(Error::Ptp(code));
    }
    Ok(&mut packet[HEADER..received])
}

fn exchange<'a>(
    device: &IWiaItemExtras,
    request: &[u8],
    response: &'a mut [u8],
) -> Result<&'a mut [u8]> {
    let mut received = 0;
    // The WIA call is synchronous. The response is either the worker's buffer or an exclusive RAW lease.
    unsafe { device.Escape(VENDOR_COMMAND, request, response, &mut received) }
        .map_err(wia_error)?;
    payload(response, received as usize)
}

pub(crate) struct Wia {
    device: IWiaItemExtras,
    _apartment: Apartment,
    request: Vec<u8>,
    response: Vec<u8>,
}

impl Wia {
    pub fn open() -> Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(wia_error)?;
        let apartment = Apartment;
        let device = find_camera()?;
        Ok(Self {
            device,
            _apartment: apartment,
            request: Vec::with_capacity(46),
            response: vec![0; HEADER + (4 << 20)],
        })
    }
}

impl Transport for Wia {
    fn link(&self) -> crate::Link {
        crate::Link::Wia
    }

    fn manages_session(&self) -> bool {
        true
    }

    fn call(&mut self, op: u16, out: Option<&[u8]>, params: &[u32]) -> Result<&[u8]> {
        encode(&mut self.request, op, out, params)?;
        Ok(exchange(&self.device, &self.request, &mut self.response)?)
    }

    fn preview(&mut self) -> Result<Option<&mut [u8]>> {
        encode(&mut self.request, 0x1009, None, &[0xffffc002])?;
        let data = exchange(&self.device, &self.request, &mut self.response)?;
        Ok(luma_core::frame::jpeg_mut(data))
    }

    fn photo_header(&self) -> usize {
        HEADER
    }

    fn read_photo(&mut self, target: &mut [u8]) -> Result<()> {
        encode(&mut self.request, 0x1009, None, &[PHOTO])?;
        let size = target.len() - HEADER;
        if exchange(&self.device, &self.request, target)?.len() != size {
            return Err(Error::Malformed("Размер снимка не совпал с описанием Sony"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_escape_headers_match_windows_ptp_driver() {
        assert!(selected(r"USB\Vid_054c&Pid_0d97\Sony"));
        assert!(!selected("VID_054C&PID_0DE3"));
        let mut b = Vec::new();
        encode(&mut b, 0x9207, Some(&[2, 0]), &[0xd2c8]).unwrap();
        assert_eq!(b.len(), 40);
        assert_eq!(
            &b[..14],
            &[7, 0x92, 0, 0, 0, 0, 0, 0, 0, 0, 0xc8, 0xd2, 0, 0]
        );
        assert_eq!(&b[30..], &[1, 0, 0, 0, 4, 0, 0, 0, 2, 0]);
        encode(&mut b, 0x1009, None, &[PHOTO]).unwrap();
        assert_eq!(b.len(), 38);
        assert_eq!(&b[10..14], &PHOTO.to_le_bytes());
        assert_eq!(b[34], 3);
        encode(&mut b, 0x9209, None, &[]).unwrap();
        assert_eq!(&b[2..34], &[0; 32]);
        assert!(encode(&mut b, 0x9209, None, &[0; 6]).is_err());
    }

    #[test]
    fn wia_returns_no_copy_only_after_final_status() {
        let mut data = [0; 45];
        data[..2].copy_from_slice(&0x2019_u16.to_le_bytes());
        assert!(matches!(payload(&mut data, 30), Err(Error::Ptp(0x2019))));
        data[..2].copy_from_slice(&0x2001_u16.to_le_bytes());
        for len in [0, 29, 46] {
            assert!(payload(&mut data, len).is_err());
        }
        let base = data[30..].as_ptr();
        let body = payload(&mut data, 45).unwrap();
        assert_eq!(body.as_ptr(), base);
        assert_eq!(body.len(), 15);
    }
}
