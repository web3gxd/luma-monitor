//! Local preview media. Only explicit opens acquire selected devices. Codec
//! objects stay on their worker thread. Callers supply tightly packed RGBA8.
use std::{
    fs::{self, File},
    io::{self, Write},
    path::Path,
};

mod capture;
#[cfg(windows)]
pub mod clock;
#[cfg(windows)]
#[path = "windows/mod.rs"]
mod platform;
#[cfg(target_os = "android")]
#[path = "android/mod.rs"]
mod platform;
mod playback;
#[cfg(all(test, windows))]
mod tests;
mod webm;
#[cfg(any(test, target_os = "android"))]
mod yuv;

pub use capture::{MIN_TAKE_BYTES, Recorder, TAKE_LIMIT};
#[cfg(target_os = "android")]
pub use platform::init_android;
pub use playback::{InputDevice, Player, VideoInput};

#[cfg(all(feature = "media-qa", target_os = "android", target_arch = "aarch64"))]
pub fn check_neon() -> Result<(u128, u128)> {
    yuv::check_neon()
}

type Result<T> = std::result::Result<T, String>;

#[derive(Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

fn frame_len(width: u32, height: u32) -> Result<usize> {
    if width > 65_535 || height > 65_535 || !(1..=64_000_000).contains(&(width * height)) {
        return Err("Недопустимый размер кадра".into());
    }
    Ok((width * height * 4) as usize)
}

impl Frame {
    fn new(width: u32, height: u32) -> Result<Self> {
        let len = frame_len(width, height)?;
        let mut rgba = Vec::new();
        rgba.try_reserve_exact(len).map_err(|e| e.to_string())?;
        rgba.resize(len, 0);
        Ok(Self {
            width,
            height,
            rgba,
        })
    }
}

fn validate_image(bytes: &[u8]) -> Result<()> {
    if !(4..=256 * 1024 * 1024).contains(&bytes.len()) {
        return Err("Недопустимый размер изображения".into());
    }
    Ok(())
}

pub fn decode_image(bytes: &[u8]) -> Result<Frame> {
    validate_image(bytes)?;
    platform::decode(bytes, None)?.ok_or_else(|| "Ошибка чтения изображения".into())
}

/// Reuse a caller-owned buffer. A dimension mismatch is reported before writing.
pub fn decode_into(bytes: &[u8], width: u32, height: u32, dst: &mut [u8]) -> Result<()> {
    validate_image(bytes)?;
    if frame_len(width, height)? != dst.len() {
        return Err("Размер буфера RGBA не совпадает с кадром".into());
    }
    platform::decode(bytes, Some((width, height, dst))).map(|_| ())
}

/// A failed write never replaces an existing original or an unsaved take.
fn create_export(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> Result<()> {
    let mut dst = File::create_new(path).map_err(|e| e.to_string())?;
    let result = write(&mut dst).and_then(|_| dst.sync_all());
    if let Err(e) = result {
        drop(dst);
        let _ = fs::remove_file(path);
        return Err(e.to_string());
    }
    Ok(())
}

pub fn save_jpeg(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
    if frame_len(width, height)? != rgba.len() {
        return Err("Неполный кадр RGBA".into());
    }
    let data = platform::jpeg(width, height, rgba)?;
    if data.is_empty() {
        return Err("JPEG не записан".into());
    }
    create_export(path, |out| out.write_all(&data))
}

/// Stream the original encoded bytes. The local take remains available for retry.
pub fn copy_take(src: &Path, dst: &Path) -> Result<()> {
    let mut input = File::open(src).map_err(|e| e.to_string())?;
    let meta = input.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() == 0 {
        return Err("Дубль не найден или пуст".into());
    }
    create_export(dst, |out| {
        if io::copy(&mut input, out)? != meta.len() {
            return Err(io::Error::other("Файл изменился во время копирования"));
        }
        Ok(())
    })
}
