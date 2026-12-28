//! The render thread only enqueues a frame when the encoder has a spare slot.
//! Keep the encoded movie on disk even when exporting to Downloads fails.
use crate::{Frame, Result, frame_len, platform::Encoder};
use std::{
    fs::{self, File},
    path::Path,
    sync::Arc,
    sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub const TAKE_LIMIT: u64 = 256 * 1024 * 1024;
pub const MIN_TAKE_BYTES: u64 = 2 * 1024 * 1024;
const NO_SIGNAL: Duration = Duration::from_secs(8);

#[derive(Clone, Copy)]
pub(crate) struct Format {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub mic: bool,
}

struct Sample {
    pts_us: u64,
    slot: Vec<u8>,
    shared: Option<Arc<Frame>>,
}

pub struct Recorder {
    input: Option<SyncSender<Sample>>,
    spare: Receiver<Vec<u8>>,
    worker: Option<JoinHandle<Result<u64>>>,
    bytes: usize,
    width: u32,
    start: Instant,
    interval: Duration,
    due: Duration,
}

impl Recorder {
    /// Create a new MP4, refusing to overwrite an existing take. Access to the
    /// default microphone is attempted only for an explicitly requested mic.
    pub fn start(path: &Path, width: u32, height: u32, fps: u32, mic: bool) -> Result<Self> {
        Self::start_limited(path, width, height, fps, mic, TAKE_LIMIT)
    }

    /// Use the remaining budget after accounting for unexported takes.
    /// The limit is soft: never truncate the final frames or MP4 index.
    pub fn start_limited(
        path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        mic: bool,
        available: u64,
    ) -> Result<Self> {
        if available < MIN_TAKE_BYTES {
            return Err("Сначала сохрани дубли из «Медиа»".into());
        }
        let limit = available.min(TAKE_LIMIT);
        let bytes = frame_len(width, height)?;
        if !(1..=120).contains(&fps)
            || width < 16
            || height < 16
            || width.max(height) > 4096
            || width * height > 4096 * 2160
            || !(width | height).is_multiple_of(2)
        {
            return Err("Для H.264 нужен чётный размер до 4K и частота 1–120 к/с".into());
        }
        let fmt = Format {
            width,
            height,
            fps,
            mic,
        };
        let (input, incoming) = mpsc::sync_channel(2);
        let (pool, spare) = mpsc::sync_channel(2);
        for _ in 0..2 {
            pool.send(Vec::new()).map_err(|e| e.to_string())?;
        }
        let path = path.to_owned();
        let (ready, opened) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("luma-encode".into())
            .spawn(move || {
                File::create_new(&path).map_err(|e| e.to_string())?;
                let mut wrote = false;
                let result = run(&path, fmt, limit, incoming, pool, ready, &mut wrote);
                // Only delete the output we just reserved if it never accepted a frame.
                if !wrote {
                    let _ = fs::remove_file(&path);
                }
                result
            })
            .map_err(|e| e.to_string())?;
        let Ok(start) = opened.recv() else {
            return Err(join(worker)
                .err()
                .unwrap_or_else(|| "Кодер не запустился".into()));
        };
        Ok(Self {
            input: Some(input),
            spare,
            worker: Some(worker),
            bytes,
            width,
            start,
            interval: Duration::from_secs_f64(1.0 / fps as f64),
            due: Duration::ZERO,
        })
    }

    /// false = frame rate already satisfied or codec busy. Borrowed frames
    /// reuse two lazily allocated slots and never block the render thread.
    pub fn push(&mut self, rgba: &[u8]) -> Result<bool> {
        if rgba.len() != self.bytes {
            return Err("Размер кадра изменился во время записи".into());
        }
        self.enqueue(rgba, None)
    }

    /// Share a decoded frame with the renderer without copying or allocating
    /// pixel storage. No GPU readback, duplicate JPEG decode or unbounded queue.
    pub fn push_frame(&mut self, frame: Arc<Frame>) -> Result<bool> {
        if frame.width != self.width
            || frame.rgba.len() != self.bytes
            || frame_len(frame.width, frame.height)? != self.bytes
        {
            return Err("Размер кадра изменился во время записи".into());
        }
        self.enqueue(&[], Some(frame))
    }

    fn enqueue(&mut self, data: &[u8], shared: Option<Arc<Frame>>) -> Result<bool> {
        let elapsed = self.start.elapsed();
        if self.finished() {
            return Err("Запись остановлена".into());
        }
        if elapsed + Duration::from_millis(2) < self.due {
            return Ok(false);
        }
        let mut slot = match self.spare.try_recv() {
            Ok(slot) => slot,
            Err(TryRecvError::Empty) => return Ok(false),
            Err(TryRecvError::Disconnected) => return Err("Кодер остановился".into()),
        };
        slot.clear();
        slot.try_reserve_exact(data.len())
            .map_err(|e| e.to_string())?;
        slot.extend_from_slice(data);
        let sample = Sample {
            pts_us: elapsed.as_micros() as u64,
            slot,
            shared,
        };
        self.input
            .as_ref()
            .ok_or("Запись завершена")?
            .try_send(sample)
            .map_err(|_| "Кодер остановился")?;
        self.due = if self.due + self.interval <= elapsed {
            elapsed
        } else {
            self.due
        } + self.interval;
        Ok(true)
    }

    pub fn finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub fn finish(mut self) -> Result<u64> {
        self.input.take();
        join(self.worker.take().ok_or("Запись уже завершена")?)
    }
}

fn join(worker: JoinHandle<Result<u64>>) -> Result<u64> {
    worker.join().map_err(|_| "Не удалось завершить запись")?
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.input.take();
        if let Some(worker) = self.worker.take() {
            let _ = join(worker);
        }
    }
}

fn run(
    path: &Path,
    format: Format,
    limit: u64,
    input: Receiver<Sample>,
    pool: SyncSender<Vec<u8>>,
    ready: SyncSender<Instant>,
    wrote: &mut bool,
) -> Result<u64> {
    let mut encoder = Encoder::new(path, format)?;
    let mut last_signal = Instant::now();
    let mut next_size_check = last_signal + size_interval(limit);
    let timeout = if format.mic {
        Duration::from_millis(20)
    } else {
        Duration::from_millis(500)
    };
    let _ = ready.send(last_signal);
    let result: Result<()> = (|| {
        loop {
            match input.recv_timeout(timeout) {
                Ok(frame) => {
                    last_signal = Instant::now();
                    let pixels = frame
                        .shared
                        .as_ref()
                        .map_or(frame.slot.as_slice(), |f| f.rgba.as_slice());
                    encoder.write(pixels, frame.pts_us)?;
                    *wrote = true;
                    drop(frame.shared);
                    let _ = pool.try_send(frame.slot);
                }
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
            if last_signal.elapsed() >= NO_SIGNAL {
                return Err("Сигнал пропал. Запись остановлена".into());
            }
            encoder.pump()?;
            if Instant::now() >= next_size_check {
                let size = fs::metadata(path).map_err(|e| e.to_string())?.len();
                if size >= limit {
                    break;
                }
                next_size_check = Instant::now() + size_interval(limit - size);
            }
        }
        Ok(())
    })();
    // Always drain/close the muxer, including after a failed frame or disconnect.
    let finalized = encoder.finish();
    result?;
    if !*wrote {
        return Err("Кадры не записаны".into());
    }
    finalized?;
    let file = File::open(path).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    if size == 0 {
        return Err("Пустой файл после записи".into());
    }
    Ok(size)
}

// Keep filesystem queries off the render thread and away from the frame rate.
// Only shorten the interval near the end of the shared budget.
fn size_interval(remaining: u64) -> Duration {
    Duration::from_millis(if remaining <= MIN_TAKE_BYTES {
        250
    } else {
        1000
    })
}
