//! Decode into the caller's tightly packed RGBA8 staging buffer on this thread.
use crate::Result;
use std::{marker::PhantomData, ptr};
use windows::Win32::{
    Foundation::RPC_E_CHANGED_MODE,
    Graphics::Imaging::{
        CLSID_WICImagingFactory, CLSID_WICJpegDecoder, GUID_WICPixelFormat32bppRGBA,
        IWICBitmapDecoder, IWICImagingFactory, WICConvertBitmapSource,
        WICDecodeMetadataCacheOnDemand,
    },
    System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoCreateInstance,
        CoInitializeEx, CoUninitialize,
    },
};
use windows::core::Interface;

// Keep the successful COM initialization and its matching release on one thread.
struct Apartment(PhantomData<*mut ()>);

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: created only after S_OK or S_FALSE, never moved between threads.
        unsafe { CoUninitialize() }
    }
}

pub struct Decoder {
    factory: IWICImagingFactory,
    _apartment: Apartment, // Fields drop in order. Release the factory before COM.
}

impl Decoder {
    pub fn new() -> Result<Self> {
        // SAFETY: acquire our own COM reference, including on an existing UI apartment.
        unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            if hr == RPC_E_CHANGED_MODE {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            } else {
                hr.ok()?;
            }
            let apartment = Apartment(PhantomData);
            let factory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            Ok(Self {
                factory,
                _apartment: apartment,
            })
        }
    }

    pub fn decode(
        &mut self,
        jpeg: &mut [u8],
        width: u32,
        height: u32,
        mut rgba: wgpu::WriteOnly<'_, [u8]>,
    ) -> Result<()> {
        if !jpeg.starts_with(&[0xff, 0xd8, 0xff]) || jpeg.len() > u32::MAX as usize {
            return Err("invalid JPEG input".into());
        }
        let stride = width.checked_mul(4).ok_or("RGBA stride overflow")?;
        let size = stride.checked_mul(height).ok_or("RGBA size overflow")?;
        if size == 0 || rgba.len() != size as usize {
            return Err("expected tightly packed RGBA8 output".into());
        }
        // SAFETY: the stream borrows jpeg. All stream consumers are local and drop
        // before it, including on error. CopyPixels completes within the output borrow.
        unsafe {
            let stream = self.factory.CreateStream()?;
            stream.InitializeFromMemory(jpeg)?;
            let decoder: IWICBitmapDecoder =
                CoCreateInstance(&CLSID_WICJpegDecoder, None, CLSCTX_INPROC_SERVER)?;
            decoder.Initialize(&stream, WICDecodeMetadataCacheOnDemand)?;
            let frame = decoder.GetFrame(0)?;
            let (mut w, mut h) = (0, 0);
            frame.GetSize(&mut w, &mut h)?;
            if (w, h) != (width, height) {
                return Err("JPEG dimensions do not match the output".into());
            }
            let source = WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, &frame)?;
            // SAFETY: pass the checked write-only region directly. The generated
            // CopyPixels wrapper would require a readable &mut [u8] here.
            (Interface::vtable(&source).CopyPixels)(
                Interface::as_raw(&source),
                ptr::null(),
                stride,
                size,
                rgba.as_raw_element_ptr().as_ptr(),
            )
            .ok()?;
        }
        Ok(())
    }
}
