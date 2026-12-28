//! Shared-mode WASAPI. We never own a device exclusively or alter its volume.
use super::{CLOCK, media_type};
use windows::{
    Win32::{
        Media::{Audio::*, MediaFoundation::*},
        System::Com::{CLSCTX_ALL, CoCreateInstance},
    },
    core::Result,
};

pub(super) const HZ: u32 = 48_000;

pub(super) fn pcm(channels: u32) -> Result<IMFMediaType> {
    let ty = media_type(MFMediaType_Audio, MFAudioFormat_PCM)?;
    // SAFETY: all attributes describe the same interleaved little-endian i16 stream.
    unsafe {
        ty.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        ty.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
        ty.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, HZ)?;
        ty.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, channels * 2)?;
        ty.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, HZ * channels * 2)?;
    }
    Ok(ty)
}

fn shared(flow: EDataFlow, channels: u16) -> Result<IAudioClient> {
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: channels,
        nSamplesPerSec: HZ,
        nAvgBytesPerSec: HZ * u32::from(channels) * 2,
        nBlockAlign: channels * 2,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    // SAFETY: same COM worker throughout the life of this client. The system audio
    // engine handles conversion between the fixed codec format and the endpoint.
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let endpoint = devices.GetDefaultAudioEndpoint(flow, eMultimedia)?;
        let client: IAudioClient = endpoint.Activate(CLSCTX_ALL, None)?;
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            CLOCK / 5,
            0,
            &format,
            None,
        )?;
        Ok(client)
    }
}

pub(super) struct Mic {
    capture: IAudioCaptureClient,
    client: IAudioClient,
}

impl Mic {
    pub fn open() -> Result<Self> {
        let client = shared(eCapture, 1)?;
        // SAFETY: the source is retained until capture is released.
        unsafe {
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Self { capture, client })
        }
    }

    pub fn drain(&mut self, pcm: &mut Vec<u8>) -> Result<()> {
        pcm.clear();
        // SAFETY: every successful GetBuffer is released on this same thread.
        // Silent buffers may be null. WASAPI reports the length in mono frames.
        unsafe {
            while self.capture.GetNextPacketSize()? != 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                self.capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let len = frames as usize * 2;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    pcm.resize(pcm.len() + len, 0);
                } else {
                    pcm.extend_from_slice(std::slice::from_raw_parts(data, len));
                }
                self.capture.ReleaseBuffer(frames)?;
                if frames == 0 {
                    break;
                }
            }
        }
        Ok(())
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        // SAFETY: successful open owns a running shared-mode endpoint.
        let _ = unsafe { self.client.Stop() };
    }
}

pub(super) struct Speakers {
    render: IAudioRenderClient,
    client: IAudioClient,
    capacity: u32,
}

impl Speakers {
    pub fn open() -> Result<Self> {
        let client = shared(eRender, 2)?;
        // SAFETY: same COM thread as the reader. Audio begins with play().
        unsafe {
            let render = client.GetService()?;
            let capacity = client.GetBufferSize()?;
            Ok(Self {
                render,
                client,
                capacity,
            })
        }
    }

    pub fn play(&self, enable: bool) -> Result<()> {
        // SAFETY: only called on a state change.
        unsafe {
            if enable {
                self.client.Start()
            } else {
                self.client.Stop()
            }
        }
    }

    pub fn reset(&self) -> Result<()> {
        // SAFETY: Stop precedes Reset, no buffer is checked out across calls.
        unsafe {
            self.client.Stop()?;
            self.client.Reset()
        }
    }

    fn free(&self) -> Result<u32> {
        // SAFETY: render client belongs to this worker.
        Ok(self
            .capacity
            .saturating_sub(unsafe { self.client.GetCurrentPadding()? }))
    }

    pub fn silence(&mut self, remaining: &mut u64) -> Result<()> {
        let frames = (*remaining).min(u64::from(self.free()?)) as u32;
        if frames != 0 {
            // SAFETY: the silent flag makes the entire reserved span zero.
            // Even a multi-hour gap needs no PCM allocation.
            unsafe {
                self.render.GetBuffer(frames)?;
                self.render
                    .ReleaseBuffer(frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
            }
            *remaining -= u64::from(frames);
        }
        Ok(())
    }

    pub fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        // SAFETY: 4 bytes per stereo frame. Reserve at most the free space and
        // fill exactly the number of frames passed back to ReleaseBuffer.
        unsafe {
            let frames = self.free()?.min((bytes.len() / 4) as u32);
            if frames == 0 {
                return Ok(0);
            }
            let dst = self.render.GetBuffer(frames)?;
            let len = frames as usize * 4;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, len);
            self.render.ReleaseBuffer(frames, 0)?;
            Ok(len)
        }
    }
}

impl Drop for Speakers {
    fn drop(&mut self) {
        let _ = self.play(false);
    }
}
