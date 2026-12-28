//! Media Foundation sources. Enumeration never activates a camera.
use super::{MediaFoundation, attributes, media_type};
use crate::{Frame, InputDevice, Result, playback::Conversion};
use std::{path::Path, ptr};
use windows::{
    Win32::{
        Media::MediaFoundation::*,
        System::Com::{
            CoTaskMemFree,
            StructuredStorage::{PROPVARIANT, PropVariantClear, PropVariantToInt64},
        },
    },
    core::{GUID, Interface},
};

pub(super) const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
pub(super) const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

pub(super) fn file_reader(path: &Path) -> windows::core::Result<IMFSourceReader> {
    let attrs = attributes(&[
        MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING,
        MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
    ])?;
    // The URL resolver treats canonical Windows verbatim paths as network
    // addresses. Open the exact UTF-16 path, including long and UNC prefixes.
    // SAFETY: MF retains the stream for the reader's lifetime.
    unsafe {
        let stream = MFCreateFile(
            MF_ACCESSMODE_READ,
            MF_OPENMODE_FAIL_IF_NOT_EXIST,
            MF_FILEFLAGS_NONE,
            &super::file_name(path),
        )?;
        MFCreateSourceReaderFromByteStream(&stream, &attrs)
    }
}

pub(super) fn select(
    reader: &IMFSourceReader,
    stream: u32,
    ty: &IMFMediaType,
) -> windows::core::Result<()> {
    // SAFETY: synchronous reader, configured before any samples have been requested.
    unsafe {
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(stream, true)?;
        reader.SetCurrentMediaType(stream, None, ty)
    }
}

pub(super) fn seek(reader: &IMFSourceReader, pos: i64) -> Result<()> {
    // SAFETY: GUID_NULL requests 100 ns units. An i64 PROPVARIANT owns no pointers.
    unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(pos)) }
        .map_err(|e| format!("Перемотка недоступна · {e}"))
}

pub(super) fn next(reader: &IMFSourceReader, stream: u32) -> Result<Option<(i64, IMFSample)>> {
    for _ in 0..256 {
        let (mut flags, mut timestamp, mut sample) = (0, 0, None);
        // SAFETY: no callbacks or outstanding asynchronous reads.
        unsafe {
            reader.ReadSample(
                stream,
                0,
                None,
                Some(&mut flags),
                Some(&mut timestamp),
                Some(&mut sample),
            )
        }
        .map_err(|e| format!("Видеопоток недоступен · {e}"))?;
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            return Err("Ошибка декодирования".into());
        }
        if let Some(sample) = sample {
            // Audio priming samples may precede the video origin.
            let pts = if stream == AUDIO {
                timestamp
            } else {
                timestamp.max(0)
            };
            return Ok(Some((pts, sample)));
        }
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            return Ok(None);
        }
    }
    Err("Поток не содержит данных".into())
}

pub(super) fn read_bytes<T>(
    buffer: &IMFMediaBuffer,
    read: impl FnOnce(&[u8]) -> Result<T>,
) -> Result<T> {
    let (mut data, mut size) = (ptr::null_mut(), 0);
    // SAFETY: the source remains locked only during read, whose result cannot borrow it.
    unsafe {
        buffer
            .Lock(&mut data, None, Some(&mut size))
            .map_err(|e| e.to_string())?;
        let result = if data.is_null() || size == 0 {
            Err("Пустой образец".into())
        } else {
            read(std::slice::from_raw_parts(data, size as usize))
        };
        buffer.Unlock().map_err(|e| e.to_string())?;
        result
    }
}

pub(super) struct Video(pub IMFSourceReader);

impl Video {
    pub fn new(reader: IMFSourceReader) -> Result<Self> {
        media_type(MFMediaType_Video, MFVideoFormat_RGB32)
            .and_then(|ty| select(&reader, VIDEO, &ty))
            .map_err(|e| format!("Видео не открылось. Проверь формат и кодек · {e}"))?;
        Ok(Self(reader))
    }

    pub fn duration(&self) -> i64 {
        // SAFETY: read and release a local PROPVARIANT in the same scope.
        unsafe {
            let Ok(mut value) = self
                .0
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
            else {
                return 0;
            };
            let duration = PropVariantToInt64(&value).unwrap_or_default();
            let _ = PropVariantClear(&mut value);
            duration.max(0)
        }
    }

    pub fn decode(&self, sample: &IMFSample) -> Result<Frame> {
        // SAFETY: GetCurrentMediaType also handles resolution changes. All bounds
        // are checked in convert before indexing a possibly padded driver buffer.
        unsafe {
            let ty = self
                .0
                .GetCurrentMediaType(VIDEO)
                .map_err(|e| e.to_string())?;
            if ty.GetGUID(&MF_MT_SUBTYPE).ok() != Some(MFVideoFormat_RGB32) {
                return Err("Изменился формат видеовхода".into());
            }
            let size = ty.GetUINT64(&MF_MT_FRAME_SIZE).map_err(|e| e.to_string())?;
            let (w, h) = ((size >> 32) as u32, size as u32);
            crate::frame_len(w, h)?;
            // Advanced processing usually applies the track transform. Only a
            // rotation on the actual RGB output still needs to be applied.
            let rotation = ty.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0);
            let buffer = sample
                .ConvertToContiguousBuffer()
                .map_err(|e| e.to_string())?;
            if let Ok(plane) = buffer.cast::<IMF2DBuffer2>() {
                let (mut first, mut pitch, mut base, mut len) =
                    (ptr::null_mut(), 0, ptr::null_mut(), 0);
                if plane
                    .Lock2DSize(
                        MF2DBuffer_LockFlags_Read,
                        &mut first,
                        &mut pitch,
                        &mut base,
                        &mut len,
                    )
                    .is_ok()
                {
                    let result = if base.is_null() || first < base || len == 0 {
                        Err("Нет данных пикселей".into())
                    } else {
                        convert(
                            std::slice::from_raw_parts(base, len as usize),
                            w,
                            h,
                            first as i64 - base as i64,
                            pitch,
                            rotation,
                        )
                    };
                    plane.Unlock2D().map_err(|e| e.to_string())?;
                    return result;
                }
            }
            let pitch = ty.GetUINT32(&MF_MT_DEFAULT_STRIDE).unwrap_or(w * 4) as i32;
            let start = if pitch < 0 {
                -(pitch as i64) * (h as i64 - 1)
            } else {
                0
            };
            read_bytes(&buffer, |bytes| {
                convert(bytes, w, h, start, pitch, rotation)
            })
        }
    }
}

fn convert(bytes: &[u8], w: u32, h: u32, start: i64, pitch: i32, rotation: u32) -> Result<Frame> {
    let (width, height) = if matches!(rotation, 90 | 270) {
        (h, w)
    } else {
        (w, h)
    };
    let mut frame = Frame::new(width, height)?;
    let (w, h) = (w as usize, h as usize);
    for y in 0..h {
        let offset = start + pitch as i64 * y as i64;
        if offset < 0 || offset + (w * 4) as i64 > bytes.len() as i64 {
            return Err("Повреждён видеокадр".into());
        }
        let row = &bytes[offset as usize..][..w * 4];
        if rotation == 0 {
            let out = &mut frame.rgba[y * w * 4..][..w * 4];
            for (p, q) in row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(out.as_chunks_mut::<4>().0)
            {
                q.copy_from_slice(&[p[2], p[1], p[0], 255]);
            }
        } else {
            for (x, p) in row.as_chunks::<4>().0.iter().enumerate() {
                let pixel = match rotation {
                    90 => x * h + (h - 1 - y),
                    180 => (h - 1 - y) * w + w - 1 - x,
                    270 => (w - 1 - x) * h + y,
                    _ => y * w + x,
                };
                frame.rgba[pixel * 4..][..4].copy_from_slice(&[p[2], p[1], p[0], 255]);
            }
        }
    }
    Ok(frame)
}

fn descriptors() -> windows::core::Result<Vec<(InputDevice, IMFActivate)>> {
    fn get_string(device: &IMFActivate, key: GUID) -> windows::core::Result<String> {
        // SAFETY: GetStringLength excludes the terminator.
        unsafe {
            let n = device.GetStringLength(&key)? as usize;
            let mut s = vec![0; n + 1];
            device.GetString(&key, &mut s, None)?;
            Ok(String::from_utf16_lossy(&s[..n]))
        }
    }
    let attrs = attributes(&[])?;
    // SAFETY: take each activation reference exactly once before freeing the
    // CoTaskMem array. No ActivateObject call is made during enumeration.
    unsafe {
        attrs.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )?;
        let (mut devices, mut count) = (ptr::null_mut(), 0);
        MFEnumDeviceSources(&attrs, &mut devices, &mut count)?;
        let mut output = Vec::new();
        for i in 0..count {
            if let Some(device) = (*devices.add(i as usize)).take()
                && let Ok(id) = get_string(
                    &device,
                    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                )
            {
                let name = get_string(&device, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
                    .unwrap_or_else(|_| format!("Видеовход {}", i + 1));
                output.push((InputDevice { id, name }, device));
            }
        }
        CoTaskMemFree(Some(devices.cast()));
        Ok(output)
    }
}

struct Device(IMFMediaSource);

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: reader is released first, including on setup failure.
        let _ = unsafe { self.0.Shutdown() };
    }
}

pub(crate) struct Camera {
    video: Video,
    _device: Device,
    _mf: MediaFoundation,
}

impl Camera {
    pub fn list() -> Result<Vec<InputDevice>> {
        let _mf = MediaFoundation::new()?;
        Ok(descriptors()
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|(d, _)| d)
            .collect())
    }

    pub fn open(id: &str) -> Result<Self> {
        let mf = MediaFoundation::new()?;
        let (_, selected) = descriptors()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|(device, _)| device.id == id)
            .ok_or("Выбранный видеовход отключён")?;
        let attrs = attributes(&[
            MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING,
            MF_LOW_LATENCY,
        ])
        .map_err(|e| e.to_string())?;
        // SAFETY: activation is limited to the exact symbolic link chosen by the user.
        unsafe {
            let device = Device(
                selected
                    .ActivateObject()
                    .map_err(|e| format!("Камера недоступна · {e}"))?,
            );
            let reader = MFCreateSourceReaderFromMediaSource(&device.0, &attrs)
                .map_err(|e| e.to_string())?;
            let mut best = None;
            for i in 0..256 {
                let Ok(ty) = reader.GetNativeMediaType(VIDEO, i) else {
                    break;
                };
                let Ok(size) = ty.GetUINT64(&MF_MT_FRAME_SIZE) else {
                    continue;
                };
                let (w, h) = ((size >> 32) as u32, size as u32);
                if crate::frame_len(w, h).is_err() {
                    continue;
                }
                let ratio = ty.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(1);
                let fps = (ratio >> 32) as u32 / (ratio as u32).max(1);
                let score = w.abs_diff(1280) + h.abs_diff(720) + fps.abs_diff(30).min(1000) * 20;
                if best.as_ref().is_none_or(|(s, _)| score < *s) {
                    best = Some((score, ty));
                }
            }
            if let Some((_, ty)) = best {
                let _ = reader.SetCurrentMediaType(VIDEO, None, &ty);
            }
            let video = Video::new(reader)?;
            Ok(Self {
                video,
                _device: device,
                _mf: mf,
            })
        }
    }

    pub fn frame(&mut self, conversion: &mut Conversion) -> Result<Option<Frame>> {
        let (pts, sample) = next(&self.video.0, VIDEO)?.ok_or("Видеовход отключён")?;
        if !conversion.accept(pts as u64 / 10, false) {
            return Ok(None);
        }
        self.video.decode(&sample).map(Some)
    }
}
