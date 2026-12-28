//! Folder worker. Receives and edits are durable work. Review requests use a
//! single replaceable slot and always preempt stale thumbnail reads.
use crate::{
    runtime::Event,
    studio::{Edit, Pending},
};
use luma_photo::{Frame, Session, Snapshot};
use luma_sony::PhotoFile;
use std::{
    collections::VecDeque,
    io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

pub enum Task {
    Select(Vec<PathBuf>),
    Close,
    Poll(bool),
    Open(Pending, u32),
    Thumbs(Vec<(u64, u64)>),
    Save(Vec<(u64, Edit)>),
    File(u64, PhotoFile),
    Retry,
    Cancel,
    Check,
    Active(bool),
}
pub enum Report {
    Changed(Snapshot),
    Chosen(Result<(), String>),
    Closed(Result<(), String>),
    Picture(Pending, Result<Frame, String>),
    Thumbnail(u64, u64, Result<Frame, String>),
    Saved(Vec<(u64, Result<(), String>)>),
    File {
        camera: Option<u64>,
        result: Result<Option<PathBuf>, String>,
        pending: bool,
        first: bool,
    },
    FolderError(Option<String>),
    Checked(bool),
}
pub struct Worker {
    send: Sender<Task>,
    ticket: Arc<AtomicU64>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Worker {
    pub fn spawn(out: Sender<Event>) -> io::Result<Self> {
        let (send, commands) = mpsc::channel();
        let ticket = Arc::new(AtomicU64::new(0));
        let current = ticket.clone();
        let thread = thread::Builder::new()
            .name("LUMA Photo".into())
            .spawn(move || {
                run(&current, commands, |report| {
                    out.send(Event::Photo(report)).is_ok()
                });
            })?;
        Ok(Self {
            send,
            ticket,
            thread: Some(thread),
        })
    }
    pub fn task(&self, task: Task) -> bool {
        match &task {
            Task::Open(p, _) => self.ticket.store(p.ticket, Ordering::Release),
            Task::Cancel | Task::Select(_) | Task::Close => self.ticket.store(0, Ordering::Release),
            _ => {}
        }
        self.send.send(task).is_ok()
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.ticket.store(0, Ordering::Release);
        let _ = self.send.send(Task::Cancel);
        let (stop, _) = mpsc::channel();
        drop(std::mem::replace(&mut self.send, stop));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
fn run(current: &AtomicU64, rx: Receiver<Task>, emit: impl Fn(Report) -> bool) {
    let mut session = Session::default();
    let mut poll_at = None::<Instant>;
    let mut retry_at = None::<Instant>;
    let mut delay = 1;
    let mut revision = 0;
    let mut offline = false;
    let mut index = false;
    let mut thumbs = VecDeque::new();
    let mut open = None;
    let mut selected = false;
    let mut active = true;
    let mut watch = |session: &Session| {
        if session.revision() != revision {
            revision = session.revision();
            emit(Report::Changed(session.snapshot()));
        }
    };
    loop {
        let now = Instant::now();
        let task = if open.is_some() || !thumbs.is_empty() {
            match rx.try_recv() {
                Ok(task) => Some(task),
                Err(mpsc::TryRecvError::Disconnected) => break,
                Err(mpsc::TryRecvError::Empty) => None,
            }
        } else if let Some(at) = poll_at.into_iter().chain(retry_at).min() {
            match rx.recv_timeout(at.saturating_duration_since(now)) {
                Ok(task) => Some(task),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => None,
            }
        } else {
            match rx.recv() {
                Ok(task) => Some(task),
                Err(_) => break,
            }
        };
        match task {
            Some(Task::Active(on)) => {
                active = on;
                poll_at = (active && selected).then(Instant::now);
            }
            Some(Task::Cancel) => {
                thumbs.clear();
                open = None;
            }
            Some(Task::Open(p, max)) => {
                open = Some((p, max));
                thumbs.clear();
            }
            Some(Task::Thumbs(list)) => {
                thumbs = list.into();
            }
            Some(Task::Poll(by_stars)) => {
                index = by_stars;
                if active && selected {
                    poll_at = Some(Instant::now());
                }
            }
            Some(Task::Select(paths)) => {
                open = None;
                thumbs.clear();
                let result = session.select(&paths).map_err(|e| e.to_string());
                if result.is_ok() {
                    selected = true;
                    offline = false;
                    index = false;
                    poll_at = active.then(|| Instant::now() + Duration::from_millis(200));
                }
                watch(&session);
                emit(Report::Chosen(result));
            }
            Some(Task::Close) => {
                open = None;
                thumbs.clear();
                let result = session.close().map_err(|e| e.to_string());
                if result.is_ok() {
                    selected = false;
                    poll_at = None;
                }
                watch(&session);
                emit(Report::Closed(result));
            }
            Some(Task::Check) => {
                emit(Report::Checked(session.has_pending_write()));
            }
            Some(Task::Save(list)) => {
                let mut saved = Vec::with_capacity(list.len());
                for (id, m) in list {
                    let result = session
                        .rate(id, m.expected, m.value)
                        .map_err(|e| e.to_string());
                    saved.push((id, result));
                }
                watch(&session);
                emit(Report::Saved(saved));
            }
            Some(Task::File(connection, file)) => {
                let result = session
                    .receive(file.connection, &file.name, file.bytes)
                    .map_err(|e| e.to_string());
                watch(&session);
                delay = 1;
                retry_at = session
                    .has_pending_write()
                    .then(|| Instant::now() + Duration::from_secs(delay));
                emit(Report::File {
                    camera: Some(connection),
                    result,
                    pending: session.has_pending_write(),
                    first: session.last_capture_starts_shot(),
                });
            }
            Some(Task::Retry) => {
                if session.has_pending_write() {
                    let result = session.retry().map_err(|e| e.to_string());
                    watch(&session);
                    poll_at = active.then(Instant::now);
                    retry_at = session
                        .has_pending_write()
                        .then(|| Instant::now() + Duration::from_secs(delay));
                    emit(Report::File {
                        camera: None,
                        result,
                        pending: session.has_pending_write(),
                        first: session.last_capture_starts_shot(),
                    });
                }
            }
            None if retry_at.is_some_and(|t| t <= Instant::now()) => {
                // Retain the same camera buffer and original directory identity.
                // Repeatedly alerting the UI would also keep a sleeping screen busy.
                let result = session.retry().map_err(|e| e.to_string());
                if session.has_pending_write() {
                    delay = (delay * 2).min(5);
                    retry_at = Some(Instant::now() + Duration::from_secs(delay));
                } else {
                    retry_at = None;
                    watch(&session);
                    poll_at = active.then(Instant::now);
                    emit(Report::File {
                        camera: None,
                        result,
                        pending: false,
                        first: session.last_capture_starts_shot(),
                    });
                }
            }
            None if poll_at.is_some_and(|at| Instant::now() >= at) => {
                let delay = match session.poll(index) {
                    Ok(changed) => {
                        if offline {
                            offline = false;
                            emit(Report::FolderError(None));
                        }
                        if index && changed { 35 } else { 200 }
                    }
                    Err(e) => {
                        if !offline {
                            offline = true;
                            emit(Report::FolderError(Some(e.to_string())));
                        }
                        2500
                    }
                };
                watch(&session);
                poll_at = Some(Instant::now() + Duration::from_millis(delay));
            }
            None => {
                if let Some((p, max)) = open.take() {
                    let valid = || current.load(Ordering::Acquire) == p.ticket;
                    if valid() {
                        let frame = session.frame_fit_while(p.id, max, valid);
                        watch(&session);
                        if valid() && !emit(Report::Picture(p, frame.map_err(|e| e.to_string()))) {
                            break;
                        }
                    }
                } else if let Some((id, rev)) = thumbs.pop_front() {
                    let ticket = current.load(Ordering::Acquire);
                    let frame = session
                        .frame_fit_while(id, 180, || current.load(Ordering::Acquire) == ticket);
                    watch(&session);
                    if current.load(Ordering::Acquire) == ticket
                        && !emit(Report::Thumbnail(id, rev, frame.map_err(|e| e.to_string())))
                    {
                        break;
                    }
                }
            }
        }
    }
}
