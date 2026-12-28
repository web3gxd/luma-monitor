//! Platform JPEG decoder for the API 30+ native renderer and its probes.
use super::Result;
use std::{ffi::c_void, ptr::null_mut};

#[link(name = "jnigraphics")]
unsafe extern "C" {
    fn AImageDecoder_createFromBuffer(data: *const u8, size: usize, out: *mut *mut c_void) -> i32;
    fn AImageDecoder_delete(decoder: *mut c_void);
    fn AImageDecoder_setAndroidBitmapFormat(decoder: *mut c_void, format: i32) -> i32;
    fn AImageDecoder_getHeaderInfo(decoder: *mut c_void) -> *const c_void;
    fn AImageDecoderHeaderInfo_getWidth(header: *const c_void) -> i32;
    fn AImageDecoderHeaderInfo_getHeight(header: *const c_void) -> i32;
    fn AImageDecoder_getMinimumStride(decoder: *mut c_void) -> usize;
    fn AImageDecoder_decodeImage(
        decoder: *mut c_void,
        pixels: *mut u8,
        stride: usize,
        size: usize,
    ) -> i32;
}

struct Image(*mut c_void);

impl Drop for Image {
    fn drop(&mut self) {
        // SAFETY: Image is created only after a successful createFromBuffer.
        unsafe { AImageDecoder_delete(self.0) };
    }
}

pub struct Decoder {
    #[cfg(feature = "jpeg-bench")]
    pub bench: Probe,
}
#[cfg(feature = "jpeg-bench")]
#[derive(Default)]
pub struct Probe {
    pub copy: bool,
    scratch: Vec<u8>,
    timings: Vec<[u32; 3]>,
}
#[cfg(feature = "jpeg-bench")]
impl Probe {
    pub fn take(&mut self) -> Vec<[u32; 3]> {
        std::mem::take(&mut self.timings)
    }
}

impl Decoder {
    pub fn new() -> Result<Self> {
        Ok(Self {
            #[cfg(feature = "jpeg-bench")]
            bench: Probe::default(),
        })
    }

    pub fn decode(
        &mut self,
        jpeg: &mut [u8],
        width: u32,
        height: u32,
        mut rgba: wgpu::WriteOnly<'_, [u8]>,
    ) -> Result<()> {
        const RGBA_8888: i32 = 1;
        let stride = super::stride(width, height, rgba.len())? as usize;
        if jpeg.is_empty() {
            return Err("invalid JPEG buffer dimensions".into());
        }
        #[cfg(feature = "jpeg-bench")]
        let start = std::time::Instant::now();
        let mut raw = null_mut();
        // SAFETY: the decoder borrows jpeg until the Image guard goes out of scope.
        // The output is exclusively borrowed, sized for RGBA8 and never escapes this call.
        unsafe {
            if AImageDecoder_createFromBuffer(jpeg.as_ptr(), jpeg.len(), &mut raw) != 0
                || raw.is_null()
            {
                return Err("AImageDecoder rejected input".into());
            }
            let decoder = Image(raw);
            let header = AImageDecoder_getHeaderInfo(decoder.0);
            if header.is_null()
                || AImageDecoderHeaderInfo_getWidth(header) != width as i32
                || AImageDecoderHeaderInfo_getHeight(header) != height as i32
                || AImageDecoder_setAndroidBitmapFormat(decoder.0, RGBA_8888) != 0
                || AImageDecoder_getMinimumStride(decoder.0) > stride
            {
                return Err("unexpected Android JPEG dimensions or stride".into());
            }
            let pixels = rgba.as_raw_element_ptr().as_ptr();
            #[cfg(feature = "jpeg-bench")]
            let pixels = if self.bench.copy {
                self.bench.scratch.resize(rgba.len(), 0);
                self.bench.scratch.as_mut_ptr()
            } else {
                pixels
            };
            #[cfg(feature = "jpeg-bench")]
            let ready = start.elapsed();
            let status = AImageDecoder_decodeImage(decoder.0, pixels, stride, rgba.len());
            #[cfg(feature = "jpeg-bench")]
            {
                let decoded = start.elapsed();
                drop(decoder);
                if self.bench.copy && status == 0 {
                    std::ptr::copy_nonoverlapping(
                        pixels,
                        rgba.as_raw_element_ptr().as_ptr(),
                        rgba.len(),
                    );
                }
                self.bench.timings.push([
                    ready.as_micros() as u32,
                    (decoded - ready).as_micros() as u32,
                    (start.elapsed() - decoded).as_micros() as u32,
                ]);
            }
            if status != 0 {
                return Err(format!("AImageDecoder status {status}").into());
            }
        }
        Ok(())
    }
}
