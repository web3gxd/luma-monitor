//! Sole owner of an SDIO session. Commands, captures and frames never race
//! on a USB endpoint. One recycled compressed destination provides backpressure.
use crate::{
    config::{Budget, Endpoint},
    runtime::Event,
};
use luma_sony::{Camera, Cancel, Command, Queued, Status};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};
#[cfg(windows)]
use {luma_media::clock::Clock, std::sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub visible: bool,
    pub preview: bool,
    pub tether: bool,
    pub urgent: bool,
    pub budget: Budget,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Purpose {
    Normal,
    Focus(epaint::Vec2, epaint::Rect),
    Shutter,
    Card,
    Record,
}
pub enum Report {
    Ready(Status, Instant, luma_sony::Link),
    Status(Option<Status>, Instant),
    Answer(Purpose, Result<(), String>),
    Jpeg(Vec<u8>, Duration, Instant),
    #[cfg(windows)]
    File(luma_sony::PhotoFile),
    #[cfg(windows)]
    Fence,
    End(Option<String>),
}
pub struct Link {
    pub endpoint: Endpoint,
    pub guid: [u8; 16],
    #[cfg(target_os = "android")]
    pub grant: Option<crate::android::Grant>,
    #[cfg(feature = "qa")]
    pub loopback: Option<u16>,
    #[cfg(feature = "qa")]
    pub usb_replay: bool,
}
impl Link {
    fn connect(&mut self, cancel: Cancel) -> luma_sony::Result<Camera> {
        #[cfg(feature = "qa")]
        if let Some(port) = self.loopback {
            return Camera::loopback(port, cancel);
        }
        match &self.endpoint {
            Endpoint::Wifi(ip) => Camera::wifi(ip, self.guid, cancel),
            #[cfg(windows)]
            Endpoint::Usb => Camera::usb(cancel),
            #[cfg(target_os = "android")]
            Endpoint::Usb => {
                let usb = self
                    .grant
                    .as_mut()
                    .and_then(|g| g.usb.take())
                    .ok_or(luma_sony::Error::Rejected("Нет доступа к USB"))?;
                Camera::android(usb, cancel)
            }
        }
    }
}
enum Control {
    Update(Mode),
    Send(Queued, Purpose),
    Stop,
    Recycle(Vec<u8>),
    #[cfg(windows)]
    Saved,
    #[cfg(windows)]
    Fence,
}
pub struct Worker {
    send: Sender<Control>,
    cancel: Cancel,
    mode: Mode,
    #[cfg(windows)]
    wake: Option<Arc<Clock>>,
}
impl Worker {
    pub fn spawn(
        id: u64,
        mut link: Link,
        mode: Mode,
        output: Sender<Event>,
    ) -> std::io::Result<Self> {
        let (send, rx) = mpsc::channel();
        let cancel = Cancel::default();
        #[cfg(windows)]
        let wake = Clock::new().map(Arc::new);
        let mut worker = Self {
            send,
            cancel: cancel.clone(),
            mode,
            #[cfg(windows)]
            wake: wake.clone(),
        };
        worker.apply(mode);
        thread::Builder::new()
            .name("Sony PC Remote".into())
            .spawn(move || {
                let report = |r| output.send(Event::Camera(id, r)).is_ok();
                #[cfg(feature = "qa")]
                let replay = link.usb_replay;
                let result = link.connect(cancel.clone()).and_then(|mut cam| {
                    if !report(Report::Ready(
                        cam.status().clone(),
                        cam.status_at(),
                        cam.link(),
                    )) {
                        return Ok(());
                    }
                    run(
                        &mut cam,
                        mode,
                        rx,
                        &report,
                        &cancel,
                        #[cfg(windows)]
                        wake.as_deref(),
                        #[cfg(feature = "qa")]
                        replay,
                    )
                });
                // Drop the Android grant after Camera (including CloseSession)
                // and before End can start a new connection.
                drop(link);
                let error = match result {
                    Err(luma_sony::Error::Cancelled) | Ok(()) => None,
                    Err(e) => Some(e.to_string()),
                };
                report(Report::End(error));
            })?;
        Ok(worker)
    }
    fn queue(&self, item: Control) -> Result<(), mpsc::SendError<Control>> {
        self.send.send(item)?;
        #[cfg(windows)]
        if let Some(clock) = &self.wake {
            clock.wake();
        }
        Ok(())
    }
    fn apply(&mut self, mode: Mode) {
        if !mode.visible && mode.tether {
            self.cancel.background_tether();
        } else {
            self.cancel.visible(mode.visible);
        }
        if !mode.preview && self.mode.preview {
            self.cancel.pause_preview();
        }
        self.mode = mode;
    }
    pub fn update(&mut self, mode: Mode) {
        if mode != self.mode {
            self.apply(mode);
            let _ = self.queue(Control::Update(mode));
        }
    }
    pub fn command(&self, cmd: Command, purpose: Purpose) -> bool {
        !self.cancel.is_cancelled()
            && self.mode.visible
            && self
                .queue(Control::Send(self.cancel.queue(cmd), purpose))
                .is_ok()
    }
    pub fn recycle(&self, mut jpeg: Vec<u8>) {
        jpeg.clear();
        let _ = self.queue(Control::Recycle(jpeg));
    }
    #[cfg(windows)]
    pub fn saved(&self) {
        let _ = self.queue(Control::Saved);
    }
    #[cfg(windows)]
    pub fn fence(&self) -> bool {
        self.queue(Control::Fence).is_ok()
    }
    pub fn stop(&self) {
        self.cancel.cancel();
        let _ = self.queue(Control::Stop);
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run(
    cam: &mut Camera,
    mut mode: Mode,
    rx: Receiver<Control>,
    send: &impl Fn(Report) -> bool,
    cancel: &Cancel,
    #[cfg(windows)] wake: Option<&Clock>,
    #[cfg(feature = "qa")] simulate: bool,
) -> luma_sony::Result<()> {
    #[cfg(feature = "qa")]
    let mut replay = simulate.then(crate::qa::Replay::default);
    let mut buffer = Some(Vec::with_capacity(192 * 1024));
    let mut frame = Instant::now();
    let mut status = frame + Duration::from_millis(800);
    #[cfg(windows)]
    let mut file = frame;
    #[cfg(windows)]
    let mut pending = false;
    let mut empty = 0u32;
    let mut next = None;
    let mut last = cam.status().clone();
    let mut confirmed = cam.status_at();
    loop {
        if cancel.is_cancelled() {
            break;
        }
        match next.take().map(Ok).unwrap_or_else(|| rx.try_recv()) {
            Ok(control) => {
                let now = Instant::now();
                match control {
                    Control::Update(new) => {
                        if !new.preview && mode.preview {
                            cam.pause_preview();
                        }
                        if new.preview && !mode.preview {
                            frame = now;
                            empty = 0;
                        }
                        if new.visible && !mode.visible {
                            status = now;
                        }
                        if new.urgent {
                            status = status.min(now + Duration::from_millis(400));
                        }
                        #[cfg(windows)]
                        if new.tether && !mode.tether {
                            file = now;
                        }
                        mode = new;
                    }
                    Control::Stop => break,
                    Control::Recycle(v) => buffer = Some(v),
                    #[cfg(windows)]
                    Control::Saved => {
                        pending = false;
                        file = now + Duration::from_millis(40);
                    }
                    #[cfg(windows)]
                    Control::Fence => {
                        if !send(Report::Fence) {
                            break;
                        }
                    }
                    Control::Send(cmd, purpose) => {
                        let result = cam.command(cmd).map(|_| ());
                        if !send(Report::Answer(
                            purpose,
                            result.as_ref().map(|_| ()).map_err(|e| e.to_string()),
                        )) {
                            break;
                        }
                        if let Err(e) = result
                            && e.is_terminal()
                        {
                            return Err(e);
                        }
                        // Repeated manual-focus or zoom input may bring the next
                        // poll forward, never postpone a status poll already due.
                        status = status.min(Instant::now() + Duration::from_millis(120));
                        #[cfg(windows)]
                        if purpose == Purpose::Shutter {
                            file = Instant::now() + Duration::from_millis(40);
                        }
                    }
                }
                continue;
            }
            Err(mpsc::TryRecvError::Disconnected) => break,
            Err(mpsc::TryRecvError::Empty) => {}
        }
        let now = Instant::now();
        let mut due = None::<Instant>;
        #[cfg(not(windows))]
        let refresh = false;
        #[cfg(windows)]
        let mut refresh = false;
        #[cfg(windows)]
        if mode.tether && !pending {
            if file <= now {
                match cam.take_photo_file() {
                    Ok(Some(photo)) => {
                        pending = true;
                        if !send(Report::File(photo)) {
                            break;
                        }
                    }
                    Ok(None) | Err(luma_sony::Error::Ptp(0x2019 | 0x2009)) => {}
                    Err(luma_sony::Error::Rejected(_)) if !cam.status().saves_to_card() => {}
                    Err(e) => return Err(e),
                }
                file = Instant::now() + Duration::from_millis(400);
                refresh = true;
            }
            if !pending {
                due = Some(file);
            }
        }
        if mode.visible {
            if refresh || status <= now {
                if !refresh {
                    match cam.refresh() {
                        Ok(_) | Err(luma_sony::Error::Ptp(0x2019)) => {}
                        Err(e) => return Err(e),
                    }
                }
                status = Instant::now()
                    + if mode.urgent {
                        Duration::from_millis(400)
                    } else {
                        mode.budget.status
                    };
            }
            due = Some(due.map_or(status, |t| t.min(status)));
        }
        // A successful poll may confirm identical REC bits after a long Busy.
        // Pass a timestamp without cloning or rebuilding the UI on steady input.
        if confirmed != cam.status_at() {
            confirmed = cam.status_at();
            let update = (cam.status() != &last).then(|| {
                last = cam.status().clone();
                last.clone()
            });
            if !send(Report::Status(update, confirmed)) {
                break;
            }
        }
        if mode.visible && mode.preview && buffer.is_some() {
            if frame <= Instant::now() {
                let start = Instant::now();
                #[cfg(feature = "qa")]
                let sample = if let Some(r) = &mut replay {
                    r.read(cam)?
                } else {
                    cam.preview()?
                };
                #[cfg(not(feature = "qa"))]
                let sample = cam.preview()?;
                if let Some(jpeg) = sample {
                    let mut data = buffer.take().unwrap();
                    data.extend_from_slice(jpeg);
                    if !send(Report::Jpeg(data, start.elapsed(), start)) {
                        break;
                    }
                    empty = 0;
                    let step = mode.budget.interval();
                    frame = (frame + step).max(start + step * 3 / 4);
                    if frame + step < Instant::now() {
                        frame = Instant::now();
                    }
                } else {
                    empty = empty.saturating_add(1);
                    let initial = if mode.budget.fps < 20 { 24 } else { 12 };
                    let delay = if empty >= 80 {
                        1_000 // No JPEG for over 20s. Keep commands and status responsive.
                    } else if empty >= 36 {
                        500
                    } else {
                        (initial << empty.saturating_sub(3).min(5)).min(250)
                    };
                    frame = Instant::now() + Duration::from_millis(delay);
                }
            }
            if buffer.is_some() {
                due = Some(due.map_or(frame, |t| t.min(frame)));
            }
        }
        next = if let Some(at) = due {
            let wait = at.saturating_duration_since(Instant::now());
            // The Windows channel alone can oversleep by a full 15.6 ms tick.
            // Wake only for an actual message or a single frame deadline.
            #[cfg(windows)]
            if let Some(clock) = wake {
                clock.wait_timeout(wait);
                continue;
            }
            match rx.recv_timeout(wait) {
                Ok(c) => Some(c),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => None,
            }
        } else {
            match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => break,
            }
        };
    }
    Ok(())
}
