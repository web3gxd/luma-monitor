//! Offscreen Android BufferQueue for the standalone Vulkan presentation probe.
use crate::Result;
use std::{
    ffi::c_void,
    io,
    os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd},
    ptr::{NonNull, null_mut},
    time::{Duration, Instant},
};
use wgpu::rwh::{AndroidDisplayHandle, AndroidNdkWindowHandle};

const RGBA_8888: i32 = 1;
const CPU_READ_RARELY: u64 = 2;
const NO_BUFFER_AVAILABLE: i32 = -30001;
const TIMEOUT: Duration = Duration::from_secs(2);

#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    // Bionic defines nfds_t as unsigned int, including on arm64.
    fn poll(fds: *mut PollFd, count: u32, timeout_ms: i32) -> i32;
}

#[link(name = "mediandk")]
unsafe extern "C" {
    fn AImageReader_newWithUsage(
        width: i32,
        height: i32,
        format: i32,
        usage: u64,
        max_images: i32,
        reader: *mut *mut c_void,
    ) -> i32;
    fn AImageReader_delete(reader: *mut c_void);
    fn AImageReader_getWindow(reader: *mut c_void, window: *mut *mut c_void) -> i32;
    fn AImageReader_acquireNextImageAsync(
        reader: *mut c_void,
        image: *mut *mut c_void,
        fence: *mut i32,
    ) -> i32;
    fn AImage_delete(image: *mut c_void);
    fn AImage_deleteAsync(image: *mut c_void, fence: i32);
    fn AImage_getWidth(image: *const c_void, width: *mut i32) -> i32;
    fn AImage_getHeight(image: *const c_void, height: *mut i32) -> i32;
    fn AImage_getFormat(image: *const c_void, format: *mut i32) -> i32;
    fn AImage_getNumberOfPlanes(image: *const c_void, planes: *mut i32) -> i32;
    fn AImage_getCropRect(image: *const c_void, rect: *mut [i32; 4]) -> i32;
    fn AImage_getPlanePixelStride(image: *const c_void, plane: i32, stride: *mut i32) -> i32;
    fn AImage_getPlaneRowStride(image: *const c_void, plane: i32, stride: *mut i32) -> i32;
    fn AImage_getPlaneData(
        image: *const c_void,
        plane: i32,
        data: *mut *mut u8,
        len: *mut i32,
    ) -> i32;
}

fn check(status: i32, operation: &str) -> Result<()> {
    if status != 0 {
        return Err(format!("{operation} failed with media status {status}").into());
    }
    Ok(())
}

pub struct Sink {
    reader: NonNull<c_void>,
    width: i32,
    height: i32,
}

impl Drop for Sink {
    fn drop(&mut self) {
        // SAFETY: all images are local to consume, and Surface borrows this reader.
        // The ANativeWindow belongs to the reader; never release it independently.
        unsafe { AImageReader_delete(self.reader.as_ptr()) };
    }
}

impl Sink {
    pub fn new(width: u32, height: u32) -> Result<Self> {
        let (width, height) = (i32::try_from(width)?, i32::try_from(height)?);
        // Both the stride and the NDK's returned plane length are signed 32-bit.
        if width == 0
            || height == 0
            || width
                .checked_mul(height)
                .and_then(|n| n.checked_mul(4))
                .is_none()
        {
            return Err("invalid RGBA8 reader dimensions".into());
        }
        let mut reader = null_mut();
        // SAFETY: the out-pointer is valid. Only one image is held at a time.
        // Consumer requests rare CPU access; Vulkan supplies producer usage bits.
        let status = unsafe {
            AImageReader_newWithUsage(width, height, RGBA_8888, CPU_READ_RARELY, 1, &mut reader)
        };
        check(status, "AImageReader_newWithUsage")?;
        Ok(Self {
            reader: NonNull::new(reader).ok_or("null AImageReader")?,
            width,
            height,
        })
    }

    pub fn surface(&self, instance: &wgpu::Instance) -> Result<wgpu::Surface<'_>> {
        let mut window = null_mut();
        // SAFETY: self owns the reader, and this method's output borrows self.
        let status = unsafe { AImageReader_getWindow(self.reader.as_ptr(), &mut window) };
        check(status, "AImageReader_getWindow")?;
        let window = NonNull::new(window).ok_or("null ANativeWindow")?;
        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(AndroidDisplayHandle::new().into()),
            raw_window_handle: AndroidNdkWindowHandle::new(window).into(),
        };
        // SAFETY: Android's display is stateless and the window remains valid
        // until AImageReader_delete, after the returned Surface is dropped.
        Ok(unsafe { instance.create_surface_unsafe(target)? })
    }

    pub fn consume(&self, sample: bool) -> Result<Option<Vec<u8>>> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let (mut raw, mut fd) = (null_mut(), -1);
            // SAFETY: live reader and writable out-pointers. Async avoids an
            // unbounded wait in the synchronous acquire on a stalled producer.
            let status = unsafe {
                AImageReader_acquireNextImageAsync(self.reader.as_ptr(), &mut raw, &mut fd)
            };
            if status == NO_BUFFER_AVAILABLE {
                if Instant::now() >= deadline {
                    return Err("Android present did not enqueue an image within 2 s".into());
                }
                std::thread::sleep(Duration::from_micros(250));
                continue;
            }
            check(status, "AImageReader_acquireNextImageAsync")?;
            // SAFETY: successful acquisition transfers a fresh fence descriptor
            // to us, or -1 if the producer has already finished.
            let fence = (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) });
            let mut image = Image {
                raw: NonNull::new(raw).ok_or("null AImage")?,
                fence,
            };
            if !sample {
                return Ok(None);
            }
            image.wait_ready(deadline)?;
            return image.rgba(self.width, self.height).map(Some);
        }
    }
}

struct Image {
    raw: NonNull<c_void>,
    fence: Option<OwnedFd>,
}

impl Drop for Image {
    fn drop(&mut self) {
        // SAFETY: on a skipped sample or timeout no pixels have been accessed.
        // Forward the acquire fence as the release fence so the queue cannot
        // reuse the buffer early. AImage_deleteAsync takes ownership of that fd.
        unsafe {
            match self.fence.take() {
                Some(fd) => AImage_deleteAsync(self.raw.as_ptr(), fd.into_raw_fd()),
                None => AImage_delete(self.raw.as_ptr()),
            }
        }
    }
}

impl Image {
    fn wait_ready(&mut self, deadline: Instant) -> Result<()> {
        const POLLIN: i16 = 1;
        let Some(fence) = &self.fence else {
            return Ok(());
        };
        let mut p = PollFd {
            fd: fence.as_raw_fd(),
            events: POLLIN,
            revents: 0,
        };
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("Android present fence timed out".into());
            }
            // SAFETY: one valid pollfd, borrowing a live fd for at most TIMEOUT.
            let n = unsafe { poll(&mut p, 1, remaining.as_millis().max(1) as i32) };
            if n < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error.into());
            }
            if n == 0 {
                return Err("Android present fence timed out".into());
            }
            if p.revents != POLLIN {
                return Err(format!("Android present fence error: {:#x}", p.revents).into());
            }
            self.fence = None;
            return Ok(());
        }
    }

    fn rgba(&self, width: i32, height: i32) -> Result<Vec<u8>> {
        let image = self.raw.as_ptr();
        let (mut w, mut h, mut format, mut planes) = (0, 0, 0, 0);
        let mut crop = [0; 4];
        let (mut pixel, mut stride, mut data, mut len) = (0, 0, null_mut(), 0);
        // SAFETY: this acquired image is ready. Out-pointers refer to valid
        // locals, including the four int32_t fields of AImageCropRect.
        unsafe {
            check(AImage_getWidth(image, &mut w), "width")?;
            check(AImage_getHeight(image, &mut h), "height")?;
            check(AImage_getFormat(image, &mut format), "format")?;
            check(AImage_getNumberOfPlanes(image, &mut planes), "plane count")?;
            check(AImage_getCropRect(image, &mut crop), "crop")?;
            if (w, h, format, planes) != (width, height, RGBA_8888, 1) || crop != [0, 0, w, h] {
                return Err(format!(
                    "unexpected AImage {w}x{h} format={format} planes={planes} crop={crop:?}"
                )
                .into());
            }
            check(
                AImage_getPlanePixelStride(image, 0, &mut pixel),
                "pixel stride",
            )?;
            check(
                AImage_getPlaneRowStride(image, 0, &mut stride),
                "row stride",
            )?;
            check(
                AImage_getPlaneData(image, 0, &mut data, &mut len),
                "plane data",
            )?;
        }
        let row = width * 4;
        let end = (height - 1)
            .checked_mul(stride)
            .and_then(|n| n.checked_add(row));
        if data.is_null() || pixel != 4 || stride < row || !end.is_some_and(|n| n <= len) {
            return Err(
                format!("invalid RGBA8 plane: pixel={pixel} stride={stride} len={len}").into(),
            );
        }
        let mut rgba = Vec::new();
        rgba.try_reserve_exact((row * height) as usize)?;
        for y in 0..height {
            // SAFETY: each row lies in the reported plane and the guard keeps
            // the CPU lock alive. Never read uninitialized bytes in row padding.
            let pixels = unsafe {
                std::slice::from_raw_parts(data.add((y * stride) as usize), row as usize)
            };
            rgba.extend_from_slice(pixels);
        }
        Ok(rgba)
    }
}
