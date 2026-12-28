//! H.264 and optional AAC through Media Foundation. No codec DLLs shipped.
use super::{CLOCK, MediaFoundation, attributes, audio, media_type};
use crate::capture::Format;
use std::{path::Path, ptr};
use windows::{
    Win32::Media::MediaFoundation::*,
    core::{GUID, Result},
};

pub(crate) struct Encoder {
    writer: IMFSinkWriter,
    video: u32,
    audio: Option<u32>,
    mic: Option<audio::Mic>,
    pcm: Vec<u8>,
    audio_frames: i64,
    format: Format,
    _mf: MediaFoundation,
}

fn video_type(fmt: Format, subtype: GUID) -> Result<IMFMediaType> {
    let ty = media_type(MFMediaType_Video, subtype)?;
    // SAFETY: MF packs the numerator (width) in the upper 32 bits.
    unsafe {
        ty.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        ty.SetUINT64(
            &MF_MT_FRAME_SIZE,
            ((fmt.width as u64) << 32) | fmt.height as u64,
        )?;
        ty.SetUINT64(&MF_MT_FRAME_RATE, ((fmt.fps as u64) << 32) | 1)?;
        ty.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)?;
        ty.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        ty.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        ty.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        ty.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
    }
    Ok(ty)
}

fn writer(path: &Path, fmt: Format, hardware: bool) -> Result<(IMFSinkWriter, u32, Option<u32>)> {
    let attrs = attributes(&[MF_SINK_WRITER_DISABLE_THROTTLING])?;
    // SAFETY: synchronous construction. The sink retains its own references to
    // media types and opens only the private path reserved by Recorder.
    unsafe {
        if hardware {
            attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        }
        let w = MFCreateSinkWriterFromURL(&super::file_name(path), None, &attrs)?;
        let h264 = video_type(fmt, MFVideoFormat_H264)?;
        h264.SetUINT32(&MF_MT_AVG_BITRATE, 6_500_000)?;
        let video = w.AddStream(&h264)?;
        let nv12 = video_type(fmt, MFVideoFormat_NV12)?;
        nv12.SetUINT32(&MF_MT_DEFAULT_STRIDE, fmt.width)?;
        // A bitrate target alone makes some hardware encoders pad still scenes
        // to the full budget. Prefer constant quality, with the original 6.5 Mb/s
        // setting retained for drivers that don't accept quality-based VBR.
        let rate = attributes(&[])?;
        rate.SetUINT32(
            &CODECAPI_AVEncCommonRateControlMode,
            eAVEncCommonRateControlMode_Quality.0 as u32,
        )?;
        rate.SetUINT32(&CODECAPI_AVEncCommonQuality, 75)?;
        w.SetInputMediaType(video, &nv12, &rate)
            .or_else(|_| w.SetInputMediaType(video, &nv12, None))?;
        let audio = if fmt.mic {
            let aac = media_type(MFMediaType_Audio, MFAudioFormat_AAC)?;
            aac.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            aac.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, audio::HZ)?;
            aac.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 1)?;
            aac.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 12_000)?;
            aac.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
            let stream = w.AddStream(&aac)?;
            w.SetInputMediaType(stream, &audio::pcm(1)?, None)?;
            Some(stream)
        } else {
            None
        };
        w.BeginWriting()?;
        Ok((w, video, audio))
    }
}

fn submit(
    writer: &IMFSinkWriter,
    stream: u32,
    len: u32,
    pts: i64,
    duration: i64,
    fill: impl FnOnce(&mut [u8]),
) -> Result<()> {
    // SAFETY: MF owns this new exact-sized buffer. It remains locked only while
    // the closure fills it. WriteSample may asynchronously retain its COM refs.
    unsafe {
        let buffer = MFCreateMemoryBuffer(len)?;
        let mut data = ptr::null_mut();
        buffer.Lock(&mut data, None, None)?;
        ptr::write_bytes(data, 0, len as usize);
        fill(std::slice::from_raw_parts_mut(data, len as usize));
        buffer.Unlock()?;
        buffer.SetCurrentLength(len)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(pts)?;
        sample.SetSampleDuration(duration)?;
        writer.WriteSample(stream, &sample)
    }
}

// Rec.709, video range. Average each 2x2 block before chroma quantization.
fn nv12(rgba: &[u8], width: usize, height: usize, out: &mut [u8]) {
    let (y, uv) = out.split_at_mut(width * height);
    for (dst, src) in y.iter_mut().zip(rgba.as_chunks::<4>().0) {
        *dst = (16 + ((47 * src[0] as u32 + 157 * src[1] as u32 + 16 * src[2] as u32 + 128) >> 8))
            as u8;
    }
    for (row, chroma) in rgba.chunks_exact(8 * width).zip(uv.chunks_exact_mut(width)) {
        let (a, b) = row.split_at(4 * width);
        for ((p, q), pair) in a
            .as_chunks::<8>()
            .0
            .iter()
            .zip(b.as_chunks::<8>().0)
            .zip(chroma.as_chunks_mut::<2>().0)
        {
            let sum = |i: usize| p[i] as i32 + p[i + 4] as i32 + q[i] as i32 + q[i + 4] as i32;
            let (r, g, b) = (sum(0), sum(1), sum(2));
            pair[0] = (128 + ((-26 * r - 86 * g + 112 * b + 512) >> 10)) as u8;
            pair[1] = (128 + ((112 * r - 102 * g - 10 * b + 512) >> 10)) as u8;
        }
    }
}

impl Encoder {
    pub fn new(path: &Path, fmt: Format) -> crate::Result<Self> {
        Self::open(path, fmt, fmt.mic)
    }

    fn open(path: &Path, format: Format, use_device: bool) -> crate::Result<Self> {
        let mf = MediaFoundation::new()?;
        let (writer, video, audio) = writer(path, format, true)
            .or_else(|_| writer(path, format, false))
            .map_err(|e| format!("Кодер MP4 недоступен · {e}"))?;
        let mic = use_device
            .then(audio::Mic::open)
            .transpose()
            .map_err(|e| format!("Микрофон недоступен · {e}"))?;
        Ok(Self {
            writer,
            video,
            audio,
            mic,
            format,
            _mf: mf,
            pcm: Vec::new(),
            audio_frames: 0,
        })
    }

    pub fn write(&mut self, rgba: &[u8], pts_us: u64) -> crate::Result<()> {
        let Format {
            width, height, fps, ..
        } = self.format;
        submit(
            &self.writer,
            self.video,
            width * height * 3 / 2,
            pts_us as i64 * 10,
            CLOCK / fps as i64,
            |bytes| nv12(rgba, width as usize, height as usize, bytes),
        )
        .map_err(|e| format!("Запись видео · {e}"))
    }

    fn submit_audio(&mut self) -> crate::Result<()> {
        let Some(stream) = self.audio else {
            return Ok(());
        };
        if self.pcm.is_empty() {
            return Ok(());
        }
        let pts = self.audio_frames * CLOCK / audio::HZ as i64;
        self.audio_frames += self.pcm.len() as i64 / 2;
        let end = self.audio_frames * CLOCK / audio::HZ as i64;
        submit(
            &self.writer,
            stream,
            self.pcm.len() as u32,
            pts,
            end - pts,
            |out| out.copy_from_slice(&self.pcm),
        )
        .map_err(|e| format!("Запись AAC · {e}"))
    }

    pub fn pump(&mut self) -> crate::Result<()> {
        if let Some(mic) = &mut self.mic {
            mic.drain(&mut self.pcm)
                .map_err(|e| format!("Микрофон отключён · {e}"))?;
            self.submit_audio()?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> crate::Result<()> {
        let drained = self.pump();
        self.mic.take();
        // SAFETY: no concurrent WriteSample, and the worker only finishes once.
        unsafe { self.writer.Finalize() }.map_err(|e| format!("Завершение записи · {e}"))?;
        drained
    }
}

#[cfg(test)]
pub(super) fn delayed_audio_fixture(path: &Path) {
    let format = Format {
        width: 320,
        height: 192,
        fps: 25,
        mic: true,
    };
    // The test writer negotiates AAC but never creates a capture client.
    let mut writer = Encoder::open(path, format, false).unwrap();
    assert!(writer.mic.is_none());
    writer.audio_frames = 19_200; // Start 400 ms after video.
    let rgba = crate::tests::pattern(320, 192, true);
    for i in 0..50 {
        writer.write(&rgba, i * 40_000).unwrap();
        if i >= 10 {
            writer.pcm.resize(3840, 0);
            writer.pcm.fill(0);
            if i == 25 {
                writer.pcm[..2].copy_from_slice(&24_000i16.to_le_bytes()); // One marker at 1 s.
            }
            writer.submit_audio().unwrap();
        }
    }
    writer.finish().unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{Fixture, pattern};
    use std::time::Instant;

    #[test]
    fn nv12_video_range_and_chroma() {
        let rgba = [
            0, 0, 0, 255, 255, 255, 255, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 255, 255, 255,
            0, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255,
        ];
        let mut output = [0; 12];
        nv12(&rgba, 4, 2, &mut output);
        assert_eq!(
            output,
            [16, 235, 63, 63, 235, 16, 63, 63, 128, 128, 102, 240]
        );
    }

    #[test]
    fn encode_avc_with_synthetic_pcm_no_mic() {
        let file = Fixture::new("av.mp4");
        let fmt = Format {
            width: 1280,
            height: 720,
            fps: 30,
            mic: true,
        };
        let start = Instant::now();
        let mut writer = Encoder::open(&file.0, fmt, false).unwrap();
        assert!(writer.mic.is_none());
        let startup = start.elapsed();
        let rgba = pattern(1280, 720, true);
        let inverted = pattern(1280, 720, false);
        let before = Instant::now();
        // Generated PCM silence exercises AAC interleaving without ever opening a mic.
        writer.pcm.resize(3200, 0);
        for i in 0..60 {
            writer
                .write(if i < 30 { &rgba } else { &inverted }, i * 1_000_000 / 30)
                .unwrap();
            writer.submit_audio().unwrap();
        }
        writer.finish().unwrap();
        println!(
            "AVC+AAC 60 x 1280x720 · startup {startup:?} · encode+drain {:?} · {} bytes",
            before.elapsed(),
            file.size()
        );
        assert!(file.size() > 1024);
        // Verify the exact stereo PCM negotiation used during playback, with
        // neither an audio capture client nor an output endpoint.
        use crate::platform::source;
        let _mf = MediaFoundation::new().unwrap();
        let reader = source::file_reader(&file.0).unwrap();
        source::select(&reader, source::AUDIO, &audio::pcm(2).unwrap()).unwrap();
        let mut frames = 0;
        while let Some((_, sample)) = source::next(&reader, source::AUDIO).unwrap() {
            // SAFETY: reader and sample stay on this MF test thread.
            let buffer = unsafe { sample.ConvertToContiguousBuffer() }.unwrap();
            source::read_bytes(&buffer, |bytes| {
                assert_eq!(bytes.len() % 4, 0);
                frames += bytes.len() / 4;
                Ok(())
            })
            .unwrap();
        }
        assert!((93_000..100_000).contains(&frames), "{frames} PCM frames");
    }

    #[test]
    fn timeline_seek_matches_changing_frames() {
        let file = Fixture::new("timeline.mp4");
        let fmt = Format {
            width: 320,
            height: 192,
            fps: 24,
            mic: false,
        };
        let mut writer = Encoder::new(&file.0, fmt).unwrap();
        let a = pattern(fmt.width, fmt.height, true);
        let b = pattern(fmt.width, fmt.height, false);
        for i in 0..48 {
            writer
                .write(if i < 24 { &a } else { &b }, i * 1_000_000 / 24)
                .unwrap();
        }
        writer.finish().unwrap();
        crate::tests::check_player(&file.0);
    }
}
