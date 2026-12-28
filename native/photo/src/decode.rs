//! WIC decode directly into the renderer's RGBA buffer. No JPEG re-encode or JNI.
use super::{Frame, Request, album::THUMB_EDGE, check, invalid};
use luma_core::arw;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::marker::PhantomData;
use std::mem::MaybeUninit;
use std::ops::Range;
use std::sync::Arc;
use windows::Win32::{
    Foundation::RPC_E_CHANGED_MODE,
    Graphics::Imaging::{
        CLSID_WICImagingFactory, CLSID_WICJpegDecoder, GUID_ContainerFormatJpeg,
        GUID_WICPixelFormat32bppRGBA, IWICBitmapDecoder, IWICBitmapSource, IWICImagingFactory,
        WICBitmapInterpolationModeFant, WICConvertBitmapSource, WICDecodeMetadataCacheOnDemand,
        WICRect,
    },
    System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoCreateInstance,
        CoInitializeEx, CoUninitialize,
    },
};
use windows::core::Interface;

const TAIL_LIMIT: usize = 65536 + 2;

impl Frame {
    /// Area-average an already oriented fit. Retain only the strip-sized result.
    fn filmstrip(&self, request: &mut Request<'_>) -> io::Result<Frame> {
        if self.width.max(self.height) <= THUMB_EDGE {
            return Ok(self.clone());
        }
        let [w, h] = self.original;
        let long = w.max(h);
        let fit = |n: u32| ((n * THUMB_EDGE + long / 2) / long).max(1);
        let (width, height) = (fit(w), fit(h));
        let boundary = |n, source, target| ((n * source + target / 2) / target) as usize;
        let x: Vec<_> = (0..=width)
            .map(|n| boundary(n, self.width, width))
            .collect();
        let stride = self.width as usize * 4;
        // One scanline of RGBA sums, 32 KiB at a 4096 px fit. Adding rows in
        // pairs allows vectorization even when each output tile has an odd width.
        let mut columns = vec![0u16; stride];
        let mut bytes = Vec::with_capacity((4 * width * height) as usize);
        for y in 0..height {
            check(request)?;
            let top = boundary(y, self.height, height);
            let end = boundary(y + 1, self.height, height);
            columns.fill(0);
            let mut pairs = self.rgba[top * stride..end * stride].chunks_exact(stride * 2);
            for pair in &mut pairs {
                let (a, b) = pair.split_at(stride);
                for i in 0..stride {
                    columns[i] += u16::from(a[i]) + u16::from(b[i]);
                }
            }
            for (dst, src) in columns.iter_mut().zip(pairs.remainder()) {
                *dst += u16::from(*src);
            }
            for tile in x.windows(2) {
                let mut sum = [0u32; 4];
                for pixel in &columns.as_chunks::<4>().0[tile[0]..tile[1]] {
                    for i in 0..4 {
                        sum[i] += u32::from(pixel[i]);
                    }
                }
                let count = ((tile[1] - tile[0]) * (end - top)) as u32;
                bytes.extend(sum.map(|value| ((value + count / 2) / count) as u8));
            }
        }
        Ok(Frame {
            width,
            height,
            original: self.original,
            rgba: Arc::from(bytes),
        })
    }
}

// A USB object may be zero-padded. Validate the final marker, never truncate the saved object.
pub fn jpeg_end(bytes: &[u8]) -> Option<usize> {
    let tail = &bytes[bytes.len().saturating_sub(TAIL_LIMIT)..];
    let end = tail.iter().rposition(|b| *b != 0)? + 1;
    tail[..end]
        .ends_with(&[0xff, 0xd9])
        .then_some(bytes.len() - tail.len() + end)
}

pub fn padded_end(mut file: &File, len: u64) -> io::Result<Option<u64>> {
    let start = len.saturating_sub(TAIL_LIMIT as u64);
    let mut tail = vec![0; (len - start) as usize];
    file.seek(SeekFrom::Start(start))?;
    file.read_exact(&mut tail)?;
    Ok(jpeg_end(&tail).map(|pos| start + pos as u64))
}

#[derive(Clone, Debug)]
pub struct View {
    span: Range<u64>,
    orientation: u16,
}

impl View {
    pub fn find(mut file: &File, embedded: bool) -> io::Result<Option<Self>> {
        let (mut span, fallback) = if embedded {
            let Some(view) = arw::inspect(&mut file)? else {
                return Ok(None);
            };
            view
        } else {
            let len = file.metadata()?.len();
            if len > 128 * 1024 * 1024 {
                return Ok(None);
            }
            (0..len, 1)
        };
        let mut orientation = arw::thumbnail_orientation(&mut file, &span, fallback);
        if orientation.is_none()
            && !embedded
            && let Some(end) = padded_end(file, span.end)?
            && end < span.end
        {
            span.end = end;
            orientation = arw::thumbnail_orientation(&mut file, &span, fallback);
        }
        Ok(orientation.map(|orientation| Self { span, orientation }))
    }
}

struct Apartment(PhantomData<*mut ()>);
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: exactly one matching successful initialization on this worker.
        unsafe { CoUninitialize() }
    }
}

pub struct Decoder {
    factory: IWICImagingFactory,
    _apartment: Apartment,
}

impl Decoder {
    pub fn new() -> io::Result<Self> {
        // SAFETY: acquire a COM reference even if the worker has its own apartment.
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
        &self,
        file: &File,
        view: &View,
        max_edge: u32,
        prefetch: bool,
        request: &mut Request<'_>,
    ) -> io::Result<(Frame, Option<Frame>)> {
        let input = super::stream::open(file, &view.span)?;
        // SAFETY: private read-only stream owns a duplicate of the validated handle.
        // Restrict decoding to the built-in JPEG codec for both sources.
        unsafe {
            let decoder: IWICBitmapDecoder =
                CoCreateInstance(&CLSID_WICJpegDecoder, None, CLSCTX_INPROC_SERVER)?;
            decoder.Initialize(&input, WICDecodeMetadataCacheOnDemand)?;
            self.render(&decoder, view, max_edge, prefetch, request)
        }
    }

    /// Previous full-payload path, kept out of the application for A/B tests.
    #[cfg(test)]
    pub fn reference(
        &self,
        mut file: &File,
        view: &View,
        max_edge: u32,
        request: &mut Request<'_>,
    ) -> io::Result<Frame> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Graphics::Imaging::GUID_VendorMicrosoft;
        file.seek(SeekFrom::Start(view.span.start))?;
        // SAFETY: use only the already locked file or its bounded JPEG payload. COM consumers
        // drop before the backing memory or file is released, including on an error path.
        unsafe {
            let mut embedded;
            let input;
            let decoder: IWICBitmapDecoder = if view.span.start == 0 {
                self.factory.CreateDecoderFromFileHandle(
                    file.as_raw_handle() as usize,
                    &GUID_VendorMicrosoft,
                    WICDecodeMetadataCacheOnDemand,
                )?
            } else {
                let size = (view.span.end - view.span.start) as usize;
                embedded = vec![0; size];
                for block in embedded.chunks_mut(1024 * 1024) {
                    check(request)?;
                    file.read_exact(block)?;
                }
                input = self.factory.CreateStream()?;
                input.InitializeFromMemory(&embedded)?;
                let jpeg: IWICBitmapDecoder =
                    CoCreateInstance(&CLSID_WICJpegDecoder, None, CLSCTX_INPROC_SERVER)?;
                jpeg.Initialize(&input, WICDecodeMetadataCacheOnDemand)?;
                jpeg
            };
            Ok(self.render(&decoder, view, max_edge, false, request)?.0)
        }
    }

    fn render(
        &self,
        decoder: &IWICBitmapDecoder,
        view: &View,
        max_edge: u32,
        prefetch: bool,
        request: &mut Request<'_>,
    ) -> io::Result<(Frame, Option<Frame>)> {
        // SAFETY: all bitmap sources remain local to the decoder's COM apartment.
        unsafe {
            if decoder.GetContainerFormat()? != GUID_ContainerFormatJpeg {
                return Err(invalid("Ожидался файл JPEG"));
            }
            let image = decoder.GetFrame(0)?;
            check(request)?;
            let (mut width, mut height) = (0, 0);
            image.GetSize(&mut width, &mut height)?;
            let edge = width.max(height);
            if width == 0 || height == 0 || edge > 65535 || width * height > 100_000_000 {
                return Err(invalid("Неверный размер снимка"));
            }
            let original = if view.orientation >= 5 {
                [height, width]
            } else {
                [width, height]
            };
            // Many camera JPEGs carry a second, filmstrip-size EXIF image. Accept it only
            // for the strip and only when its aspect ratio agrees with the primary image.
            let prefetch = prefetch && max_edge > THUMB_EDGE && max_edge <= 4096;
            let tiny = if (max_edge == THUMB_EDGE || prefetch)
                && edge > THUMB_EDGE
                && let Ok(tiny) = image.GetThumbnail()
            {
                self.thumbnail(&tiny, width, height, view.orientation, original)
            } else {
                None
            };
            if max_edge == THUMB_EDGE
                && let Some(tiny) = tiny
            {
                return Ok((tiny, None));
            }
            let frame = self.scale(
                &image,
                [width, height],
                max_edge,
                view.orientation,
                original,
                request,
            )?;
            let thumb = if prefetch && tiny.is_none() {
                Some(frame.filmstrip(request)?)
            } else {
                tiny
            };
            Ok((frame, thumb))
        }
    }

    fn thumbnail(
        &self,
        image: &IWICBitmapSource,
        w: u32,
        h: u32,
        orientation: u16,
        original: [u32; 2],
    ) -> Option<Frame> {
        let (mut width, mut height) = (0, 0);
        // SAFETY: this source shares the decoder's live COM apartment and input lifetime.
        unsafe {
            image.GetSize(&mut width, &mut height).ok()?;
            let edge = width.max(height);
            if !(144..=2048).contains(&edge)
                || width == 0
                || height == 0
                || (width * h).abs_diff(height * w) > (width * h) / 100
            {
                return None;
            }
            self.scale(
                image,
                [width, height],
                THUMB_EDGE,
                orientation,
                original,
                &mut None,
            )
            .ok()
        }
    }

    fn scale(
        &self,
        image: &IWICBitmapSource,
        [mut width, mut height]: [u32; 2],
        target: u32,
        orientation: u16,
        original: [u32; 2],
        request: &mut Request<'_>,
    ) -> io::Result<Frame> {
        let edge = width.max(height);
        // SAFETY: local COM objects, bounded source and target dimensions verified above.
        unsafe {
            let source = if target < edge {
                let fit = |n: u32| ((n * target + edge / 2) / edge).max(1);
                width = fit(width);
                height = fit(height);
                let scaler = self.factory.CreateBitmapScaler()?;
                scaler.Initialize(image, width, height, WICBitmapInterpolationModeFant)?;
                WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, &scaler)?
            } else {
                WICConvertBitmapSource(&GUID_WICPixelFormat32bppRGBA, image)?
            };
            pixels(&source, width, height, orientation, original, request)
        }
    }
}

fn pixels(
    image: &IWICBitmapSource,
    w: u32,
    h: u32,
    orientation: u16,
    original: [u32; 2],
    request: &mut Request<'_>,
) -> io::Result<Frame> {
    if !(1..=8).contains(&orientation) {
        return Err(invalid("Неверная ориентация снимка"));
    }
    check(request)?;
    let len = w * h * 4;
    let mut buffer = Arc::<[u8]>::new_uninit_slice(len as usize);
    let output = Arc::get_mut(&mut buffer).unwrap();
    let (width, height) = if orientation >= 5 { (h, w) } else { (w, h) };
    // Rotate forward-only strips instead of making a second full frame. Interruptible
    // requests also bound the number of source rows decoded before checking the ticket.
    let rows = if request.is_some() {
        let source_h = if orientation < 5 {
            original[1]
        } else {
            original[0]
        };
        (h * 128 / source_h).clamp(1, if orientation == 1 { 128 } else { 32 })
    } else if orientation == 1 {
        h
    } else {
        32
    };
    let mut scratch = if orientation == 1 {
        Vec::new()
    } else {
        vec![0u8; (4 * w * rows.min(h)) as usize]
    };
    for y in (0..h).step_by(rows as usize) {
        check(request)?;
        let lines = (h - y).min(rows);
        let rect = WICRect {
            X: 0,
            Y: y as i32,
            Width: w as i32,
            Height: lines as i32,
        };
        if orientation == 1 {
            // SAFETY: every rect has exactly lines tightly packed RGBA8 rows. The loop
            // writes disjoint, consecutive regions covering the full output on success.
            unsafe {
                (image.vtable().CopyPixels)(
                    image.as_raw(),
                    &rect,
                    w * 4,
                    lines * w * 4,
                    output.as_mut_ptr().add((y * w * 4) as usize).cast(),
                )
                .ok()?;
            }
            continue;
        }
        let strip = &mut scratch[..(lines * w * 4) as usize];
        // SAFETY: the source rectangle is inside the image. The slice has exactly lines rows.
        unsafe { image.CopyPixels(&rect, w * 4, strip)? };
        write_oriented(
            strip.as_chunks::<4>().0,
            output.as_chunks_mut::<4>().0,
            w as usize,
            h as usize,
            y as usize,
            orientation,
        );
    }
    // SAFETY: the direct copy or the bijective EXIF transform has initialized every output pixel.
    let rgba = unsafe { buffer.assume_init() };
    Ok(Frame {
        width,
        height,
        original,
        rgba,
    })
}

fn write_oriented(
    strip: &[[u8; 4]],
    output: &mut [[MaybeUninit<u8>; 4]],
    w: usize,
    h: usize,
    y: usize,
    orientation: u16,
) {
    if orientation < 5 {
        for (i, src) in strip.chunks_exact(w).enumerate() {
            let row = if orientation == 2 {
                y + i
            } else {
                h - 1 - y - i
            };
            let dst = &mut output[row * w..(row + 1) * w];
            for (x, pixel) in src.iter().enumerate() {
                let column = if orientation == 4 { x } else { w - 1 - x };
                dst[column] = pixel.map(MaybeUninit::new);
            }
        }
        return;
    }
    // Transpose to contiguous destination spans. Scattering one pixel into every
    // rotated row for each source row repeatedly evicts the same cache lines.
    let rows = strip.len() / w;
    let reverse = matches!(orientation, 6 | 7);
    let start = if reverse { h - y - rows } else { y };
    for (row, dst) in output.chunks_exact_mut(h).enumerate() {
        let x = if orientation >= 7 { w - 1 - row } else { row };
        for (i, dest) in dst[start..start + rows].iter_mut().enumerate() {
            let src_y = if reverse { rows - 1 - i } else { i };
            *dest = strip[src_y * w + x].map(MaybeUninit::new);
        }
    }
}
