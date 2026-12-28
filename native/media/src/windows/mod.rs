mod audio;
mod bitmap;
mod encoder;
mod player;
mod source;
pub(super) use bitmap::{decode, jpeg};
pub(super) use encoder::Encoder;
pub(super) use player::Playback;
pub(super) use source::Camera;

use std::{marker::PhantomData, path::Path};
use windows::Win32::{
    Foundation::RPC_E_CHANGED_MODE,
    Media::MediaFoundation::*,
    System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
};
use windows::core::{GUID, HSTRING};

const CLOCK: i64 = 10_000_000;

fn file_name(path: &Path) -> HSTRING {
    // Both existing inputs and reserved outputs may arrive without a verbatim
    // prefix. MFCreateFile still applies MAX_PATH to ordinary long names.
    if path.as_os_str().len() >= 260
        && let Ok(absolute) = path.canonicalize()
    {
        return HSTRING::from(absolute.as_os_str());
    }
    HSTRING::from(path.as_os_str())
}

fn attributes(keys: &[GUID]) -> windows::core::Result<IMFAttributes> {
    let mut attributes = None;
    // SAFETY: MF creates a fresh store and the keys are live throughout SetUINT32.
    unsafe {
        MFCreateAttributes(&mut attributes, keys.len() as u32)?;
        let attrs = attributes.ok_or_else(windows::core::Error::empty)?;
        for key in keys {
            attrs.SetUINT32(key, 1)?;
        }
        Ok(attrs)
    }
}

fn media_type(major: GUID, subtype: GUID) -> windows::core::Result<IMFMediaType> {
    // SAFETY: all GUIDs are passed by value to a local COM media type.
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &major)?;
        t.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
        Ok(t)
    }
}

struct Apartment(PhantomData<*mut ()>);

impl Apartment {
    fn new() -> crate::Result<Option<Self>> {
        // SAFETY: if the UI owns a different apartment, keep using that one.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == RPC_E_CHANGED_MODE {
            return Ok(None);
        }
        hr.ok().map_err(|e| e.to_string())?;
        Ok(Some(Self(PhantomData)))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: this type is thread-affine and only constructed for S_OK/S_FALSE.
        unsafe { CoUninitialize() };
    }
}

struct MediaFoundation {
    _apartment: Option<Apartment>,
}

impl MediaFoundation {
    fn new() -> crate::Result<Self> {
        let apartment = Apartment::new()?;
        // SAFETY: balanced by Drop, which executes after our last MF object.
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.map_err(|e| e.to_string())?;
        Ok(Self {
            _apartment: apartment,
        })
    }
}

impl Drop for MediaFoundation {
    fn drop(&mut self) {
        // SAFETY: local app/worker thread, not an MF callback.
        let _ = unsafe { MFShutdown() };
    }
}
