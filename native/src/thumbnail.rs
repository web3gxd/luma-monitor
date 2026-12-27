//! WIC filmstrip thumbnails from a caller-validated, read-locked JPEG or ARW preview.
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    os::windows::io::AsRawHandle,
    ptr,
};
use windows::Win32::{
    Foundation::RPC_E_CHANGED_MODE,
    Graphics::Imaging::{
        CLSID_WICImagingFactory, CLSID_WICJpegDecoder, CLSID_WICJpegEncoder,
        GUID_ContainerFormatJpeg, GUID_VendorMicrosoft, GUID_WICPixelFormat24bppBGR,
        IWICBitmapDecoder, IWICBitmapEncoder, IWICBitmapSource, IWICImagingFactory,
        WICBitmapCacheOnLoad, WICBitmapEncoderNoCache, WICBitmapInterpolationModeFant,
        WICBitmapTransformFlipHorizontal, WICBitmapTransformFlipVertical,
        WICBitmapTransformRotate90, WICBitmapTransformRotate180, WICBitmapTransformRotate270,
        WICConvertBitmapSource, WICDecodeMetadataCacheOnDemand,
    },
    System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize, STREAM_SEEK_CUR,
    },
};
use windows::core::Interface;

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: local to thumbnail(), only constructed for S_OK or S_FALSE.
        unsafe { CoUninitialize() }
    }
}

pub fn thumbnail(mut file: &File, offset: u64, len: u64, orientation: u16) -> Option<Vec<u8>> {
    let meta = file.metadata().ok()?;
    if !meta.is_file()
        || !(1..=8).contains(&orientation)
        || !(32..=128 * 1024 * 1024).contains(&len)
        || offset.checked_add(len)? > meta.len()
        || (offset == 0 && len != meta.len())
    {
        return None;
    }
    file.seek(SeekFrom::Start(offset)).ok()?;
    // SAFETY: the decoder borrows the open file or embedded JPEG until all local
    // WIC objects drop, before the apartment guard. No path is reopened.
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _apartment = if hr == RPC_E_CHANGED_MODE {
            None // The caller already owns a different COM apartment.
        } else if hr.is_ok() {
            Some(Apartment)
        } else {
            return None;
        };
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let mut embedded = Vec::new();
        let input;
        let decoder: IWICBitmapDecoder = if offset == 0 {
            factory
                .CreateDecoderFromFileHandle(
                    file.as_raw_handle() as usize,
                    &GUID_VendorMicrosoft,
                    WICDecodeMetadataCacheOnDemand,
                )
                .ok()?
        } else {
            // WIC's file-handle decoder has no region limit. Isolate just the ARW preview.
            embedded.try_reserve_exact(len as usize).ok()?;
            embedded.resize(len as usize, 0);
            file.read_exact(&mut embedded).ok()?;
            input = factory.CreateStream().ok()?;
            input.InitializeFromMemory(&embedded).ok()?;
            let jpeg: IWICBitmapDecoder =
                CoCreateInstance(&CLSID_WICJpegDecoder, None, CLSCTX_INPROC_SERVER).ok()?;
            jpeg.Initialize(&input, WICDecodeMetadataCacheOnDemand)
                .ok()?;
            jpeg
        };
        if decoder.GetContainerFormat().ok()? != GUID_ContainerFormatJpeg {
            return None;
        }
        let frame = decoder.GetFrame(0).ok()?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h).ok()?;
        let edge = w.max(h);
        if w == 0 || h == 0 || edge > 65535 || w * h > 100_000_000 {
            return None;
        }
        let fit = |n: u32| ((n * edge.min(180) + edge / 2) / edge).max(1);
        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&frame, fit(w), fit(h), WICBitmapInterpolationModeFant)
            .ok()?;
        let bgr = WICConvertBitmapSource(&GUID_WICPixelFormat24bppBGR, &scaler).ok()?;
        // Materialize only the small bitmap. A vertical flip can otherwise re-decode scanlines.
        let small = factory
            .CreateBitmapFromSource(&bgr, WICBitmapCacheOnLoad)
            .ok()?;
        let rotation = match orientation {
            1 => return encode(&factory, &small),
            2 => WICBitmapTransformFlipHorizontal,
            3 => WICBitmapTransformRotate180,
            4 => WICBitmapTransformFlipVertical,
            5..=7 => WICBitmapTransformRotate90,
            8 => WICBitmapTransformRotate270,
            _ => return None,
        };
        let rotated = factory.CreateBitmapFlipRotator().ok()?;
        rotated.Initialize(&small, rotation).ok()?;
        if matches!(orientation, 5 | 7) {
            // EXIF transpose/transverse require a flip *after* the clockwise rotation.
            let flip = factory.CreateBitmapFlipRotator().ok()?;
            let axis = if orientation == 5 {
                WICBitmapTransformFlipHorizontal
            } else {
                WICBitmapTransformFlipVertical
            };
            flip.Initialize(&rotated, axis).ok()?;
            return encode(&factory, &flip);
        }
        encode(&factory, &rotated)
    }
}

fn encode(factory: &IWICImagingFactory, image: &IWICBitmapSource) -> Option<Vec<u8>> {
    let mut output = vec![0u8; 256 * 1024];
    let mut end = 0;
    // SAFETY: WIC writes to a fixed-size buffer. Pass its mutable pointer directly
    // because the generated InitializeFromMemory wrapper takes a shared slice.
    // All stream users drop before Rust inspects or resizes the buffer.
    unsafe {
        let stream = factory.CreateStream().ok()?;
        (stream.vtable().InitializeFromMemory)(
            stream.as_raw(),
            output.as_mut_ptr(),
            output.len() as u32,
        )
        .ok()
        .ok()?;
        let encoder: IWICBitmapEncoder =
            CoCreateInstance(&CLSID_WICJpegEncoder, None, CLSCTX_INPROC_SERVER).ok()?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache).ok()?;
        let (mut target, mut options) = (None, None);
        encoder.CreateNewFrame(&mut target, &mut options).ok()?;
        let target = target?;
        target.Initialize(options.as_ref()).ok()?;
        let (mut w, mut h) = (0, 0);
        image.GetSize(&mut w, &mut h).ok()?;
        target.SetSize(w, h).ok()?;
        target.SetResolution(96.0, 96.0).ok()?;
        let mut format = GUID_WICPixelFormat24bppBGR;
        target.SetPixelFormat(&mut format).ok()?;
        target.WriteSource(image, ptr::null()).ok()?;
        target.Commit().ok()?;
        encoder.Commit().ok()?;
        stream.Seek(0, STREAM_SEEK_CUR, Some(&mut end)).ok()?;
    }
    let n = usize::try_from(end).ok()?;
    if !output.starts_with(&[0xff, 0xd8]) || !output.get(..n)?.ends_with(&[0xff, 0xd9]) {
        return None;
    }
    output.truncate(n);
    Some(output)
}
