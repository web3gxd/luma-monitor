//! WIC can read the original JPEG directly from the camera buffer.
use super::Apartment;
use crate::{Frame, Result};
use windows::Win32::{
    Graphics::Imaging::*,
    System::{
        Com::{
            CLSCTX_INPROC_SERVER, CoCreateInstance, STREAM_SEEK_END, STREAM_SEEK_SET,
            StructuredStorage::{
                CreateStreamOnHGlobal, PROPBAG2, PROPVARIANT, PropVariantClear, PropVariantToUInt16,
            },
        },
        Variant::{VARIANT, VT_R4},
    },
};
use windows::core::{Interface, PWSTR, w};

fn oriented(
    factory: &IWICImagingFactory,
    frame: &IWICBitmapFrameDecode,
) -> windows::core::Result<IWICBitmapSource> {
    // SAFETY: optional metadata belongs to the live decoder. Clear its PROPVARIANT
    // after reading even if the orientation happens to have a non-integer type.
    unsafe {
        let mut orientation = 1;
        if let Ok(reader) = frame.GetMetadataQueryReader() {
            let mut value = PROPVARIANT::default();
            for tag in [w!("/app1/ifd/{ushort=274}"), w!("/ifd/{ushort=274}")] {
                if reader.GetMetadataByName(tag, &mut value).is_ok() {
                    orientation = PropVariantToUInt16(&value).unwrap_or(1);
                    let _ = PropVariantClear(&mut value);
                    break;
                }
            }
        }
        let rotation = match orientation {
            2 => WICBitmapTransformFlipHorizontal,
            3 => WICBitmapTransformRotate180,
            4 => WICBitmapTransformFlipVertical,
            5..=7 => WICBitmapTransformRotate90,
            8 => WICBitmapTransformRotate270,
            _ => return frame.cast(),
        };
        let rotated = factory.CreateBitmapFlipRotator()?;
        rotated.Initialize(frame, rotation)?;
        if matches!(orientation, 5 | 7) {
            let flip = factory.CreateBitmapFlipRotator()?;
            flip.Initialize(
                &rotated,
                if orientation == 5 {
                    WICBitmapTransformFlipHorizontal
                } else {
                    WICBitmapTransformFlipVertical
                },
            )?;
            return flip.cast();
        }
        rotated.cast()
    }
}

pub(crate) fn decode(bytes: &[u8], dst: Option<(u32, u32, &mut [u8])>) -> Result<Option<Frame>> {
    let _apartment = Apartment::new()?;
    // SAFETY: the decoder only reads the borrowed stream and cannot outlive it.
    // CopyPixels checks its destination length before writing.
    let read = || -> windows::core::Result<_> {
        unsafe {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let stream = factory.CreateStream()?;
            stream.InitializeFromMemory(bytes)?;
            let decoder = if bytes.starts_with(&[255, 216, 255]) {
                let decoder: IWICBitmapDecoder =
                    CoCreateInstance(&CLSID_WICJpegDecoder, None, CLSCTX_INPROC_SERVER)?;
                decoder.Initialize(&stream, WICDecodeMetadataCacheOnDemand)?;
                decoder
            } else {
                factory.CreateDecoderFromStream(
                    &stream,
                    &GUID_VendorMicrosoft,
                    WICDecodeMetadataCacheOnDemand,
                )?
            };
            let image = decoder.GetFrame(0)?;
            let source = oriented(&factory, &image)?;
            let (mut width, mut height) = (0, 0);
            source.GetSize(&mut width, &mut height)?;
            let target = WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, &source)?;
            Ok((width, height, target))
        }
    };
    let (width, height, source) =
        read().map_err(|e| format!("Не удалось открыть изображение · {e}"))?;
    let mut frame = None;
    let out = match dst {
        Some((w, h, out)) if (w, h) == (width, height) => out,
        Some(_) => return Err("Размер изображения изменился".into()),
        None => &mut frame.insert(Frame::new(width, height)?).rgba,
    };
    // SAFETY: dimensions and length were checked above. WIC retains the stream
    // through source, which is dropped while bytes are still borrowed.
    unsafe { source.CopyPixels(std::ptr::null(), width * 4, out) }.map_err(|e| e.to_string())?;
    Ok(frame)
}

pub(crate) fn jpeg(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    let _apartment = Apartment::new()?;
    encode(width, height, rgba).map_err(|e| format!("JPEG · {e}"))
}

fn encode(width: u32, height: u32, rgba: &[u8]) -> windows::core::Result<Vec<u8>> {
    // SAFETY: WIC takes a read-only RGBA source, the COM stream owns its
    // storage and the property bag only reads the name during Write.
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let source = factory.CreateBitmapFromMemory(
            width,
            height,
            &GUID_WICPixelFormat32bppRGBA,
            width * 4,
            rgba,
        )?;
        let bgr = WICConvertBitmapSource(&GUID_WICPixelFormat24bppBGR, &source)?;
        let stream = CreateStreamOnHGlobal(Default::default(), true)?;
        let encoder: IWICBitmapEncoder =
            CoCreateInstance(&CLSID_WICJpegEncoder, None, CLSCTX_INPROC_SERVER)?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let (mut output, mut options) = (None, None);
        encoder.CreateNewFrame(&mut output, &mut options)?;
        let output = output.ok_or_else(windows::core::Error::empty)?;
        if let Some(bag) = &options {
            let mut key: Vec<u16> = "ImageQuality\0".encode_utf16().collect();
            let prop = PROPBAG2 {
                pstrName: PWSTR(key.as_mut_ptr()),
                ..Default::default()
            };
            let mut quality = VARIANT::default();
            let value = &mut *quality.Anonymous.Anonymous;
            value.vt = VT_R4;
            value.Anonymous.fltVal = 0.98;
            bag.Write(1, &prop, &quality)?;
        }
        output.Initialize(options.as_ref())?;
        output.SetSize(width, height)?;
        let mut format = GUID_WICPixelFormat24bppBGR;
        output.SetPixelFormat(&mut format)?;
        output.WriteSource(&bgr, std::ptr::null())?;
        output.Commit()?;
        encoder.Commit()?;
        let mut end = 0;
        stream.Seek(0, STREAM_SEEK_END, Some(&mut end))?;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        let mut out =
            vec![0; u32::try_from(end).map_err(|_| windows::core::Error::empty())? as usize];
        let mut read = 0;
        stream
            .Read(out.as_mut_ptr().cast(), out.len() as u32, Some(&mut read))
            .ok()?;
        out.truncate(read as usize);
        Ok(out)
    }
}
