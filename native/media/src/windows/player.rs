use super::{
    CLOCK, MediaFoundation,
    audio::{self, Speakers},
    source::{self, AUDIO, VIDEO, Video},
};
use crate::{
    Result,
    playback::{Conversion, Tick},
};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use windows::Win32::Media::MediaFoundation::{IMFSample, IMFSourceReader};

// Align once at open and after each seek. Follow the contiguous PCM clock
// afterwards so rounding of individual packet timestamps can't add jitter.
struct Preroll {
    target: Option<i64>,
    silence: u64,
}

impl Preroll {
    fn at(position: i64) -> Self {
        Self {
            target: Some(position),
            silence: 0,
        }
    }

    fn packet<'a>(&mut self, pts: i64, data: &'a [u8]) -> &'a [u8] {
        let data = &data[..data.len() & !3]; // Stereo i16.
        let Some(target) = self.target else {
            return data;
        };
        let shift = ((u128::from(pts.abs_diff(target)) * u128::from(audio::HZ) + CLOCK as u128 / 2)
            / CLOCK as u128) as u64;
        let trim = if pts < target { shift } else { 0 };
        if trim >= (data.len() / 4) as u64 {
            return &[];
        }
        self.target = None;
        if pts > target {
            self.silence = shift;
        }
        &data[trim as usize * 4..]
    }
}

struct Audio {
    reader: IMFSourceReader,
    speakers: Speakers,
    pcm: Vec<u8>,
    cursor: usize,
    exhausted: bool,
    preroll: Preroll,
}

impl Audio {
    fn open(path: &Path) -> windows::core::Result<Self> {
        let reader = source::file_reader(path)?;
        source::select(&reader, AUDIO, &audio::pcm(2)?)?;
        let speakers = Speakers::open()?;
        Ok(Self {
            reader,
            speakers,
            pcm: Vec::new(),
            cursor: 0,
            exhausted: false,
            preroll: Preroll::at(0),
        })
    }

    fn seek(&mut self, position: i64, playing: bool) -> Result<()> {
        self.speakers.reset().map_err(|e| e.to_string())?;
        self.exhausted = false;
        self.preroll = Preroll::at(position);
        self.pcm.clear();
        self.cursor = 0;
        source::seek(&self.reader, position)?;
        if playing {
            self.play(true)?;
        }
        Ok(())
    }

    fn play(&mut self, playing: bool) -> Result<()> {
        if playing {
            // Prime the stopped endpoint before starting both clocks.
            self.fill()?;
        }
        self.speakers.play(playing).map_err(|e| e.to_string())
    }

    fn fill(&mut self) -> Result<()> {
        // A separate reader allows the speaker queue to run slightly ahead
        // without blocking the video reader on a disabled or late audio stream.
        for _ in 0..64 {
            if self.exhausted {
                break;
            }
            if self.cursor == self.pcm.len() {
                let Some((pts, sample)) = source::next(&self.reader, AUDIO)? else {
                    self.exhausted = true;
                    break;
                };
                // SAFETY: this sample is owned on the output thread.
                let buffer =
                    unsafe { sample.ConvertToContiguousBuffer() }.map_err(|e| e.to_string())?;
                self.pcm.clear();
                self.cursor = 0;
                source::read_bytes(&buffer, |bytes| {
                    self.pcm.extend_from_slice(self.preroll.packet(pts, bytes));
                    Ok(())
                })?;
                if self.pcm.is_empty() {
                    continue;
                }
            }
            if self.preroll.silence != 0 {
                self.speakers
                    .silence(&mut self.preroll.silence)
                    .map_err(|e| e.to_string())?;
                if self.preroll.silence != 0 {
                    break;
                }
            }
            let written = self
                .speakers
                .write(&self.pcm[self.cursor..])
                .map_err(|e| e.to_string())?;
            if written == 0 {
                break;
            }
            self.cursor += written;
        }
        Ok(())
    }
}

pub(crate) struct Playback {
    video: Video,
    audio: Option<Audio>,
    queued: Option<(i64, IMFSample)>,
    duration: i64,
    offset: i64,
    start: Option<Instant>,
    preview: bool,
    _mf: MediaFoundation,
}

impl Playback {
    pub fn open(path: &Path) -> Result<Self> {
        let mf = MediaFoundation::new()?;
        let reader = source::file_reader(path).map_err(|e| format!("Видео не открылось · {e}"))?;
        // SAFETY: querying metadata does not start playback or acquire an endpoint.
        let has_audio = unsafe { reader.GetNativeMediaType(AUDIO, 0) }.is_ok();
        let video = Video::new(reader)?;
        let duration = video.duration();
        let queued = source::next(&video.0, VIDEO)?;
        if queued.is_none() {
            return Err("В этом файле нет видеокадров".into());
        }
        // A missing speaker or unsupported audio codec needn't prevent inspection.
        let audio = if has_audio {
            Audio::open(path).ok()
        } else {
            None
        };
        Ok(Self {
            video,
            audio,
            queued,
            duration,
            offset: 0,
            start: None,
            preview: true,
            _mf: mf,
        })
    }

    pub fn duration(&self) -> f64 {
        self.duration as f64 / CLOCK as f64
    }

    fn position(&self) -> i64 {
        let delta = self
            .start
            .map_or(0, |t| (t.elapsed().as_nanos() / 100) as i64);
        self.offset.saturating_add(delta)
    }

    pub fn seek(&mut self, seconds: f64) -> Result<()> {
        let position = (seconds * CLOCK as f64).round() as i64;
        // Seek a little before the end so dragging the slider all the way to
        // the right still yields a valid last frame.
        let seek_to = position.min((self.duration - CLOCK / 4).max(0));
        self.queued.take();
        source::seek(&self.video.0, seek_to)?;
        self.queued = source::next(&self.video.0, VIDEO)?;
        self.preview = true;
        self.offset = position;
        if let Some(audio) = &mut self.audio
            && audio.seek(position, self.start.is_some()).is_err()
        {
            self.audio.take();
        }
        if self.start.is_some() {
            self.start = Some(Instant::now());
        }
        Ok(())
    }

    pub fn set_playing(&mut self, playing: bool) -> Result<()> {
        if let Some(audio) = &mut self.audio
            && audio.play(playing).is_err()
        {
            self.audio.take();
        }
        self.offset = self.position();
        self.start = playing.then(Instant::now);
        Ok(())
    }

    pub fn tick(&mut self, conversion: &mut Conversion) -> Result<Tick> {
        let playing = self.start.is_some();
        if playing
            && let Some(audio) = &mut self.audio
            && audio.fill().is_err()
        {
            self.audio.take();
        }
        let now = self.position();
        let mut due = None;
        // Drop stale samples before converting them. A paused seek still paints
        // one frame, and the next sample remains queued until its presentation time.
        while let Some((timestamp, _)) = &self.queued {
            if *timestamp > now && !self.preview {
                break;
            }
            due = self.queued.take();
            self.preview = false;
            self.queued = source::next(&self.video.0, VIDEO)?;
        }
        let frame = due
            .filter(|(pts, _)| {
                conversion.accept(*pts as u64 / 10, !playing || self.queued.is_none())
            })
            .map(|(_, sample)| self.video.decode(&sample))
            .transpose()?;
        let ended = self.queued.is_none() && now >= self.duration;
        if ended {
            self.set_playing(false)?;
            if self.duration != 0 {
                self.offset = self.duration;
            }
        }
        let delay = if playing && !ended {
            let next = self.queued.as_ref().map_or(self.duration, |(pts, _)| *pts);
            let wait = (next - self.position()).clamp(0, CLOCK / 10);
            Some(Duration::from_nanos(wait as u64 * 100))
        } else {
            None
        };
        Ok(Tick {
            frame,
            position: self.position() as f64 / CLOCK as f64,
            ended,
            delay,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_aac_marker_keeps_its_position_across_seeks_without_audio_devices() {
        let file = crate::tests::Fixture::new("delayed.mp4");
        super::super::encoder::delayed_audio_fixture(&file.0);
        let _mf = MediaFoundation::new().unwrap();
        let reader = source::file_reader(&file.0).unwrap();
        source::select(&reader, AUDIO, &audio::pcm(2).unwrap()).unwrap();
        let mut baseline = None;
        for ms in [0, 250, 600, 800, 200, 0] {
            let pos = ms * CLOCK / 1000;
            source::seek(&reader, pos).unwrap();
            let mut preroll = Preroll::at(pos);
            let mut position = ms * 48;
            let mut peak = (0, 0);
            let mut first = None;
            while let Some((pts, sample)) = source::next(&reader, AUDIO).unwrap() {
                first.get_or_insert(pts);
                // SAFETY: this test owns the sample on the decoding thread.
                let buffer = unsafe { sample.ConvertToContiguousBuffer() }.unwrap();
                source::read_bytes(&buffer, |bytes| {
                    let pcm = preroll.packet(pts, bytes);
                    position += std::mem::take(&mut preroll.silence) as i64;
                    for frame in pcm.as_chunks::<4>().0 {
                        let amplitude = i16::from_le_bytes([frame[0], frame[1]]).unsigned_abs();
                        if amplitude > peak.0 {
                            peak = (amplitude, position);
                        }
                        position += 1;
                    }
                    Ok(())
                })
                .unwrap();
            }
            println!("Seek {ms} ms, first PTS {first:?}, PCM peak {peak:?}");
            if ms == 0 {
                assert!(first.is_some_and(|pts| pts >= CLOCK / 3));
            }
            assert!(peak.0 > 100 && peak.1.abs_diff(48_000) <= 1024);
            assert!(peak.1.abs_diff(*baseline.get_or_insert(peak.1)) <= 1);
        }
    }

    #[test]
    fn late_audio_queues_silence_only_before_first_complete_packet() {
        let pcm = [1, 2, 3, 4, 5, 6, 7, 8];
        for (start, expected) in [(0, 20_160), (250, 8_160), (420, 0)] {
            let mut preroll = Preroll::at(start * CLOCK / 1000);
            assert!(preroll.packet(0, &[1, 2]).is_empty());
            assert_eq!(preroll.packet(420 * CLOCK / 1000, &pcm), pcm);
            assert_eq!(std::mem::take(&mut preroll.silence), expected);
            assert_eq!(preroll.packet(482 * CLOCK / 1000, &pcm), pcm);
            assert_eq!(preroll.silence, 0);
        }
        let mut preroll = Preroll::at(0);
        assert_eq!(preroll.packet(i64::MAX, &pcm), pcm);
        assert!(preroll.silence > u32::MAX as u64);
    }

    #[test]
    fn early_audio_discards_whole_and_partial_packets_on_seek() {
        let pcm = [1, 2, 3, 4, 5, 6, 7, 8];
        let tick = CLOCK / i64::from(audio::HZ);
        for target in [0, CLOCK / 4, CLOCK * 15] {
            let mut preroll = Preroll::at(target);
            assert!(preroll.packet(i64::MIN, &pcm).is_empty());
            assert!(preroll.packet(target - tick * 3, &pcm).is_empty());
            assert_eq!(preroll.packet(target - tick, &pcm), &pcm[4..]);
            assert_eq!(preroll.packet(target + tick, &pcm), pcm);
            assert_eq!(preroll.silence, 0);
        }
    }
}
