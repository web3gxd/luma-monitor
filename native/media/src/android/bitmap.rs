//! API 30. Decode directly to the caller's RGBA storage without crossing JNI.
use crate::{Frame, Result};
use std::{ffi::c_void, ptr};

#[repr(C)]
struct BitmapInfo {
    width: u32,
    height: u32,
    stride: u32,
    format: i32,
    flags: u32,
}

const RGBA_8888: i32 = 1;
const SRGB: i32 = 142_671_872;

#[link(name = "jnigraphics")]
unsafe extern "C" {
    fn AImageDecoder_createFromBuffer(data: *const u8, len: usize, out: *mut *mut c_void) -> i32;
    fn AImageDecoder_delete(decoder: *mut c_void);
    fn AImageDecoder_getHeaderInfo(decoder: *mut c_void) -> *const c_void;
    fn AImageDecoderHeaderInfo_getWidth(header: *const c_void) -> i32;
    fn AImageDecoderHeaderInfo_getHeight(header: *const c_void) -> i32;
    fn AImageDecoder_setAndroidBitmapFormat(decoder: *mut c_void, format: i32) -> i32;
    fn AImageDecoder_setUnpremultipliedRequired(decoder: *mut c_void, value: bool) -> i32;
    fn AImageDecoder_getMinimumStride(decoder: *mut c_void) -> usize;
    fn AImageDecoder_decodeImage(
        decoder: *mut c_void,
        pixels: *mut u8,
        stride: usize,
        size: usize,
    ) -> i32;
    fn AndroidBitmap_compress(
        info: *const BitmapInfo,
        dataspace: i32,
        pixels: *const u8,
        format: i32,
        quality: i32,
        context: *mut c_void,
        write: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> bool,
    ) -> i32;
}

struct Decoder(*mut c_void);

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: constructed only for a successful AImageDecoder_createFromBuffer.
        unsafe { AImageDecoder_delete(self.0) };
    }
}

pub(crate) fn decode(bytes: &[u8], dst: Option<(u32, u32, &mut [u8])>) -> Result<Option<Frame>> {
    let mut raw = ptr::null_mut();
    // SAFETY: decoder is destroyed while bytes remain borrowed, and the checked
    // destination is exclusively borrowed until the synchronous decode returns.
    unsafe {
        if AImageDecoder_createFromBuffer(bytes.as_ptr(), bytes.len(), &mut raw) != 0
            || raw.is_null()
        {
            return Err("Не удалось открыть изображение".into());
        }
        let decoder = Decoder(raw);
        let header = AImageDecoder_getHeaderInfo(decoder.0);
        if header.is_null() {
            return Err("Нет заголовка изображения".into());
        }
        let width = AImageDecoderHeaderInfo_getWidth(header) as u32;
        let height = AImageDecoderHeaderInfo_getHeight(header) as u32;
        let mut frame = None;
        let out = match dst {
            Some((w, h, out)) if (w, h) == (width, height) => out,
            Some(_) => return Err("Размер изображения изменился".into()),
            None => &mut frame.insert(Frame::new(width, height)?).rgba,
        };
        let stride = width as usize * 4;
        if AImageDecoder_setAndroidBitmapFormat(decoder.0, RGBA_8888) != 0
            || AImageDecoder_setUnpremultipliedRequired(decoder.0, true) != 0
            || AImageDecoder_getMinimumStride(decoder.0) > stride
            || AImageDecoder_decodeImage(decoder.0, out.as_mut_ptr(), stride, out.len()) != 0
        {
            return Err("Ошибка декодирования изображения".into());
        }
        Ok(frame)
    }
}

pub(crate) fn jpeg(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    unsafe extern "C" fn append(context: *mut c_void, data: *const u8, size: usize) -> bool {
        if data.is_null() {
            return size == 0;
        }
        // SAFETY: AndroidBitmap_compress calls synchronously, with size bytes
        // and the exclusively borrowed output Vec provided below.
        unsafe {
            let out = &mut *context.cast::<Vec<u8>>();
            if out.try_reserve(size).is_err() {
                return false;
            }
            out.extend_from_slice(std::slice::from_raw_parts(data, size));
        }
        true
    }
    let info = BitmapInfo {
        width,
        height,
        stride: width * 4,
        format: RGBA_8888,
        flags: 1,
    };
    let mut data = Vec::new();
    // SAFETY: save_jpeg validated the entire RGBA8 slice. Compression mode 0
    // is JPEG and flag 1 denotes opaque, matching the preview framebuffer.
    let result = unsafe {
        AndroidBitmap_compress(
            &info,
            SRGB,
            rgba.as_ptr(),
            0,
            98,
            (&raw mut data).cast(),
            append,
        )
    };
    if result != 0 {
        return Err(format!("Ошибка JPEG · {result}"));
    }
    Ok(data)
}
