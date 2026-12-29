use super::*;
use luma_media::{InputDevice, TAKE_LIMIT};
use luma_render::cube::Cube;
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

type Reply<T> = std::result::Result<T, String>;
pub enum Report {
    Inputs(u64, Reply<Vec<InputDevice>>),
    Input(u64, Reply<VideoInput>),
    Open(u64, Reply<Asset>),
    Record(Reply<(Recorder, PathBuf)>),
    Saved(Reply<PathBuf>, bool),
    Partial(PathBuf, String),
}
pub enum Asset {
    Still(Frame),
    Movie(Player),
    Reference(Frame),
    Cube(Cube, String),
}
fn load(path: &Path, kind: Browse) -> Reply<Asset> {
    let length = fs::metadata(path).map_err(|e| e.to_string())?.len();
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    if kind == Browse::Cube {
        if length > 16 * 1024 * 1024 {
            return Err("Файл LUT больше 16 МБ".into());
        }
        let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
        let cube = Cube::parse(text.trim_start_matches('\u{feff}'))?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let name =
            if name.starts_with("open-") && path.parent().is_some_and(|p| p.ends_with("imports")) {
                name.split_once("__")
                    .map_or("3D LUT", |(_, s)| s)
                    .to_string()
            } else {
                name.into_owned()
            };
        let label = format!("{name} · {}³", cube.size());
        return Ok(Asset::Cube(cube, label));
    }
    let movie = matches!(
        ext.as_str(),
        "mp4" | "webm" | "mov" | "m4v" | "mkv" | "avi" | "3gp" | "mts" | "m2ts"
    );
    if kind == Browse::Media && movie {
        return Player::open_paused(path).map(Asset::Movie);
    }
    if length > 256 * 1024 * 1024 {
        return Err("Изображение больше 256 МБ".into());
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    match luma_media::decode_image(&bytes) {
        Ok(image) => Ok(if kind == Browse::Reference {
            Asset::Reference(image)
        } else {
            Asset::Still(image)
        }),
        Err(e) if kind == Browse::Media => {
            Player::open_paused(path).map(Asset::Movie).map_err(|_| e)
        }
        Err(e) => Err(e),
    }
}
fn staged(dir: &Path, extension: &str) -> Reply<PathBuf> {
    static ID: AtomicU64 = AtomicU64::new(0);
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let dir = dir.join("takes");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join(format!(
        "LUMA-{at}-{}.{extension}",
        (u64::from(std::process::id()) << 32) | ID.fetch_add(1, Ordering::Relaxed)
    )))
}
fn job(tx: &Sender<Event>, task: impl FnOnce() -> Report + Send + 'static) {
    let out = tx.clone();
    thread::spawn(move || {
        let _ = out.send(Event::Media(task()));
    });
}
impl Playback {
    pub(super) fn accept_browse(&mut self, serial: u64) -> bool {
        self.serial == serial && std::mem::take(&mut self.browsing)
    }
}
impl App {
    // Allocate before showing SAF. A cloud provider may still be copying a
    // file after the user has selected a different source.
    fn next_media_job(&mut self) -> u64 {
        #[cfg(target_os = "android")]
        if self.media.browsing {
            self.host(Output::CancelBrowse);
        }
        self.media.browsing = false;
        self.media.permission = None;
        self.media.input_pending = false;
        self.media.serial = (self.media.serial % (i64::MAX as u64 >> 2)) + 1;
        self.media.serial
    }
    pub(super) fn browse(&mut self, kind: Browse) {
        self.cancel_input();
        let request = self.next_media_job();
        self.media.browsing = true;
        self.host(Output::Browse(kind, request));
    }
    pub(super) fn conversion_budget(&mut self, fps: u32) {
        if let Some(player) = &mut self.media.player {
            player.set_max_fps(fps);
        }
        if let Some(input) = &mut self.media.input {
            input.set_max_fps(fps);
        }
    }
    pub(super) fn restore_takes(&mut self) {
        self.m.media.takes = crate::takes::restore(&self.init.dir);
    }
    pub(super) fn demo(&mut self) -> Result<()> {
        let mut frame = luma_media::decode_image(crate::DEMO)?;
        if frame.width == 1280 && frame.height >= 786 {
            frame.rgba.copy_within(1280 * 4 * 66..1280 * 4 * 786, 0);
            frame.height = 720;
            frame.rgba.truncate(1280 * 720 * 4);
        }
        self.reset_source(Source::Demo);
        self.display_rgba(frame, false)?;
        self.m.open(None);
        Ok(())
    }
    fn display_rgba(&mut self, frame: Frame, live: bool) -> Result<()> {
        let size = [frame.width, frame.height];
        let visible = !self.background_recording();
        if visible {
            self.gpu.image(false, size, &frame.rgba)?;
        }
        self.frame_size(size);
        if self.m.camera.waiting && !self.m.camera.online {
            self.m.camera.waiting = false;
            self.changed();
        }
        if !visible {
            self.camera.watchdog = self
                .m
                .camera
                .online
                .then(|| Instant::now() + luma_sony::STALE_AFTER);
        }
        let frame = Arc::new(frame);
        if live {
            if let Some(rec) = &mut self.media.rec
                && rec.push_frame(Arc::clone(&frame)).is_err()
            {
                self.stop_recording();
            }
            self.fresh = visible;
        }
        self.media.still = Some(frame);
        self.media.display_pending = !visible;
        self.redraw = true;
        Ok(())
    }
    pub(super) fn frame_size(&mut self, size: [u32; 2]) {
        if size != self.m.size {
            self.m.size = size;
            if self.m.compare {
                let _ = self.gpu.compare(false);
                self.m.compare = false;
            }
            if !self.m.photo() {
                self.m.framing = Framing::default();
            }
            self.changed();
        }
    }
    pub(super) fn reset_source(&mut self, source: Source) {
        self.next_media_job();
        self.end_measurement();
        self.stop_recording();
        self.disconnect();
        self.media.movie_due = None;
        self.media.position_due = None;
        self.media.generation = self.media.generation.wrapping_add(1);
        self.media.earliest = None;
        self.media.resume = false;
        self.media.player = None;
        self.media.input = None;
        self.media.still = None;
        self.media.display_pending = false;
        self.m.media.position = 0.;
        self.m.media.duration = 0.;
        self.m.media.playing = false;
        self.m.source = source;
        self.m.reading = Default::default();
        self.gpu.invalidate();
        self.feedback_at = None;
        self.m.camera.waiting = self.m.source.live();
        self.m.warning.clear();
        self.m.focus = None;
        self.m.frozen = false;
        self.m.compare = false;
        self.m.inspector = false;
        self.m.fps = 0;
        self.frames = 0;
        self.fps_at = Instant::now();
        self.camera.last.clear();
        self.camera.transfer = Duration::ZERO;
        self.fresh = false;
        let _ = self.gpu.compare(false);
        if !self.m.photo() {
            self.m.framing = Framing::default();
        }
        self.changed();
    }
    pub(super) fn pause_media(&mut self) {
        if let Some(player) = &mut self.media.player {
            self.media.resume |= player.playing();
            player.set_playing(false);
            self.m.media.playing = false;
        }
        if let Some(input) = &mut self.media.input {
            input.set_paused(true);
            self.media.resume = true;
        }
        self.media.movie_due = None;
    }
    fn can_play_source(&self) -> bool {
        !self.m.photo() || self.media.input.is_some() && !self.m.review()
    }
    pub(super) fn resume_media(&mut self) {
        if self.media.resume
            && self.foreground()
            && !self.closing
            && self.can_play_source()
            && !self.m.frozen
        {
            self.media.resume = false;
            if let Some(input) = &mut self.media.input {
                input.set_paused(false);
                self.m.camera.waiting = true;
                self.media.movie_due = Some(Instant::now());
            }
            if let Some(player) = &mut self.media.player {
                player.set_playing(true);
                self.m.media.playing = true;
                self.media.movie_due = Some(Instant::now());
            }
        }
    }
    pub(super) fn play(&mut self) {
        if let Some(player) = &mut self.media.player {
            let play = !player.playing();
            if play && player.duration() > 0. && player.position() + 0.05 >= player.duration() {
                player.seek(0.);
            }
            player.set_playing(play);
            self.m.media.playing = play;
            self.m.frozen = false;
            self.media.movie_due = play.then(Instant::now);
            if !play {
                self.stop_recording();
            }
            self.dirty = true;
        }
    }
    pub(super) fn seek(&mut self, t: f32) {
        if let Some(player) = &mut self.media.player {
            let secs = t.clamp(0., 1.) as f64 * player.duration();
            player.seek(secs);
            self.m.media.position = secs;
            self.media.movie_due = Some(Instant::now());
            self.media.position_due = Some(Instant::now() + Duration::from_secs(6));
            self.dirty = true;
        }
    }
    pub(super) fn request_access(&mut self, access: Access) {
        if !self.foreground() || self.closing || self.media.permission.is_some() {
            return;
        }
        #[cfg(target_os = "android")]
        {
            // A result can arrive on a replacement Activity. Keep request codes
            // distinct across instances and never let a cancelled tap start REC.
            use std::sync::atomic::AtomicU16;
            static NEXT: AtomicU16 = AtomicU16::new(0);
            let request = NEXT.fetch_add(1, Ordering::Relaxed);
            self.media.permission = Some((request, access));
            self.host(Output::Permission(access, request));
        }
        #[cfg(windows)]
        self.permission_result(access, true);
    }
    pub(super) fn permission_result(&mut self, access: Access, granted: bool) {
        if !self.foreground() || self.closing {
            return;
        }
        if !granted {
            self.notify(match access {
                Access::Microphone => "Микрофон недоступен",
                Access::VideoInputs => "Нет доступа к видеовходам",
            });
        } else if access == Access::Microphone {
            if self.m.media.mic {
                self.start_recording();
            }
        } else if self.m.page == Some(Page::Sources) && !self.media.input_pending {
            let serial = self.next_media_job();
            self.media.input_pending = true;
            job(&self.tx, move || Report::Inputs(serial, VideoInput::list()));
        }
    }
    pub(super) fn cancel_input(&mut self) {
        self.media.permission = None;
        if self.media.input_pending {
            self.next_media_job();
            self.m.camera.hint.clear();
        }
    }
    fn accept_input(&mut self, serial: u64) -> bool {
        if self.media.serial != serial || !self.media.input_pending {
            return false;
        }
        self.media.input_pending = false;
        self.foreground()
            && !self.closing
            && self.m.page == Some(Page::Sources)
            && !self.m.media.recording
            && !self.m.media.changing
    }
    pub(super) fn open_input(&mut self, id: usize) {
        if self.m.media.recording || self.m.media.changing || self.m.page != Some(Page::Sources) {
            return;
        }
        let Some((id, _)) = self.m.camera.inputs.get(id) else {
            return;
        };
        let key = id.clone();
        let serial = self.next_media_job();
        self.media.input_pending = true;
        self.m.camera.hint = "Открываю видеовход…".into();
        self.dirty = true;
        job(&self.tx, move || {
            Report::Input(serial, VideoInput::open(&key))
        });
    }
    pub(super) fn browse_result(&mut self, kind: Browse, selection: Reply<Vec<PathBuf>>) {
        let paths = match selection {
            Ok(paths) if !paths.is_empty() => paths,
            Ok(_) => return,
            Err(e) => {
                self.notify(e);
                return;
            }
        };
        #[cfg(windows)]
        if matches!(kind, Browse::Folder | Browse::Selection) {
            self.select_photos(paths);
            return;
        }
        self.open_file(kind, paths.into_iter().next().unwrap());
    }
    #[cfg(target_os = "android")]
    pub(super) fn open_fd(&mut self, file: std::os::fd::OwnedFd) {
        if self.m.media.recording || self.m.media.changing {
            self.notify("Сначала заверши запись");
            return;
        }
        let serial = self.next_media_job();
        self.notify("Открываю видео…");
        job(&self.tx, move || {
            Report::Open(serial, Player::open_fd_paused(file).map(Asset::Movie))
        });
    }
    #[cfg(target_os = "android")]
    pub(super) fn temporary_import(&self, path: &Path) -> bool {
        self.init
            .dir
            .parent()
            .is_some_and(|root| path.parent() == Some(&root.join("cache/imports")))
            && path
                .file_name()
                .is_some_and(|p| p.to_string_lossy().starts_with("open-"))
    }
    pub(super) fn open_file(&mut self, kind: Browse, path: PathBuf) {
        #[cfg(target_os = "android")]
        let temporary = self.temporary_import(&path);
        if kind == Browse::Media && (self.m.media.recording || self.m.media.changing) {
            #[cfg(target_os = "android")]
            if temporary {
                let _ = fs::remove_file(path);
            }
            self.notify("Сначала заверши запись");
            return;
        }
        let serial = self.next_media_job();
        self.notify("Открываю файл…");
        job(&self.tx, move || {
            let result = load(&path, kind);
            #[cfg(target_os = "android")]
            if temporary {
                // Playback has opened its own file descriptor by now.
                let _ = fs::remove_file(path);
            }
            Report::Open(serial, result)
        });
    }
    fn opened(&mut self, asset: Asset) -> Result<()> {
        self.m.toast = None;
        match asset {
            Asset::Cube(cube, label) => {
                self.gpu.cube(cube);
                self.m.lut_name = label;
                self.m.has_lut = true;
                self.m.prefs.set(Key::Lut, 1);
                self.notify("LUT загружен");
                self.persist();
            }
            Asset::Reference(frame) => {
                self.gpu
                    .reference([frame.width, frame.height], &frame.rgba)?;
                self.m.has_reference = true;
                if !self.m.prefs.on(Key::Chroma) {
                    self.m.prefs.set(Key::Overlay, 1);
                }
                self.notify("Референс загружен");
            }
            Asset::Still(frame) => {
                self.reset_source(Source::Still);
                self.display_rgba(frame, false)?;
                self.m.open(None);
            }
            Asset::Movie(mut player) => {
                self.reset_source(Source::Movie);
                player.set_max_fps(self.m.prefs.budget().fps);
                player.set_wakeup(self.media_wakeup());
                self.m.media.duration = player.duration();
                self.media.player = Some(player);
                self.media.resume = true;
                self.m.open(None);
                self.resume_media();
            }
        }
        self.changed();
        Ok(())
    }
    pub(super) fn media_report(&mut self, report: Report) {
        match report {
            Report::Inputs(id, result) => {
                if !self.accept_input(id) {
                    return;
                }
                match result {
                    Ok(list) => {
                        // A refreshed list can put a different device under a held tap.
                        if matches!(self.m.down, Some(A::VideoInput(_))) {
                            self.m.down = None;
                            self.drag = None;
                        }
                        self.m.camera.inputs = list.into_iter().map(|d| (d.id, d.name)).collect();
                        self.m.camera.hint = if self.m.camera.inputs.is_empty() {
                            "Нет доступных устройств"
                        } else {
                            "Выбери видеовход ниже"
                        }
                        .into();
                    }
                    Err(e) => self.m.camera.hint = e,
                }
                self.dirty = true;
            }
            Report::Input(id, result) => {
                if !self.accept_input(id) {
                    return;
                }
                match result {
                    Ok(mut input) => {
                        self.reset_source(Source::Input);
                        input.set_max_fps(self.m.prefs.budget().fps);
                        input.set_wakeup(self.media_wakeup());
                        self.media.input = Some(input);
                        self.media.movie_due = Some(Instant::now());
                        self.m.open(None);
                    }
                    Err(e) => {
                        self.m.camera.hint = e;
                        self.dirty = true;
                    }
                }
            }
            Report::Open(id, result) => {
                if self.media.serial != id || self.closing {
                    return;
                }
                match result {
                    Ok(Asset::Still(_) | Asset::Movie(_))
                        if self.m.media.recording || self.m.media.changing || self.m.photo() =>
                    {
                        self.notify("Смена источника отменена")
                    }
                    Ok(asset) => {
                        if let Err(e) = self.opened(asset) {
                            self.notify(e.to_string());
                        }
                    }
                    Err(e) => self.notify(e),
                }
            }
            Report::Record(r) => {
                self.m.media.changing = false;
                match r {
                    Ok((rec, path)) => {
                        self.m.media.recording = true;
                        self.m.media.elapsed = 0;
                        self.media.started = Some(Instant::now());
                        self.media.rec = Some(rec);
                        self.media.target = Some(path);
                        if self.media.stop || !self.foreground() || self.closing {
                            self.stop_recording();
                        } else {
                            self.notify("Запись превью");
                        }
                    }
                    Err(e) => self.notify(e),
                }
                self.dirty = true;
            }
            Report::Partial(path, error) => {
                self.m.media.changing = false;
                self.keep_take(path);
                self.notify(format!(
                    "Запись прервалась · {error}. Частичный дубль в «Медиа»"
                ));
            }
            Report::Saved(r, video) => {
                if video {
                    self.m.media.changing = false;
                } else {
                    self.m.media.saving = false;
                }
                match r {
                    Err(e) => self.notify(e),
                    Ok(path) => {
                        self.media.awaiting.push_back(path.clone());
                        self.keep_take(path);
                    }
                }
                self.export_next();
            }
        }
    }
    fn export_next(&mut self) {
        if self.m.media.saving || self.closing && self.m.screen.mobile {
            return;
        }
        while let Some(path) = self.media.awaiting.pop_front() {
            if let Some(i) = self
                .m
                .media
                .takes
                .iter()
                .position(|t| t.path == path && t.pending)
            {
                self.export(i);
                break;
            }
        }
    }
    fn keep_take(&mut self, path: PathBuf) {
        let bytes = path.metadata().map_or(0, |m| m.len());
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        self.m.media.takes.insert(
            0,
            Take {
                bytes,
                name,
                path,
                pending: true,
            },
        );
        self.dirty = true;
    }
    pub(super) fn save_still(&mut self) {
        if self.m.media.saving {
            return;
        }
        if !self.m.has_frame() {
            self.notify("Нет свежего кадра для сохранения");
            return;
        }
        if self.free_take_space().is_none() {
            return;
        }
        let dir = self.init.dir.clone();
        let mut jpeg = self.camera.last.clone();
        let still = self.media.still.clone();
        if jpeg.is_empty() && still.is_none() {
            self.notify("Нет кадра");
            return;
        }
        self.m.media.saving = true;
        self.m.open(None);
        self.dirty = true;
        job(&self.tx, move || {
            let save = || -> Reply<PathBuf> {
                let path = staged(&dir, "jpg")?;
                if !jpeg.is_empty() {
                    use std::io::Write;
                    crate::takes::preview_jpeg(&mut jpeg).ok_or("Повреждён JPEG превью")?;
                    let mut file = fs::File::create_new(&path).map_err(|e| e.to_string())?;
                    if let Err(e) = file.write_all(&jpeg).and_then(|_| file.sync_all()) {
                        drop(file);
                        let _ = fs::remove_file(&path);
                        return Err(e.to_string());
                    }
                } else if let Some(f) = still {
                    luma_media::save_jpeg(&path, f.width, f.height, &f.rgba)?;
                }
                Ok(path)
            };
            Report::Saved(save(), false)
        });
    }
    pub(super) fn export(&mut self, index: usize) {
        if self.m.media.saving {
            return;
        }
        if let Some(t) = self.m.media.takes.get(index) {
            self.media.exporting = Some(t.path.clone());
            self.m.media.saving = true;
            self.host(Output::Export(t.path.clone()));
            self.dirty = true;
        }
    }
    pub(super) fn exported(&mut self, result: Reply<String>) {
        self.m.media.saving = false;
        if let Some(path) = self.media.exporting.take() {
            match result {
                Ok(name) => {
                    if let Some(t) = self.m.media.takes.iter_mut().find(|t| t.path == path) {
                        if t.pending {
                            self.media
                                .session_files
                                .push(crate::takes::LocalCopy::hold(path));
                        }
                        t.pending = false;
                        self.notify(format!("Загрузки · {name}"));
                    }
                }
                Err(e) => self.notify(format!("{e} · Повтори сохранение в «Медиа»")),
            }
        }
        crate::takes::limit(&mut self.m.media.takes, &mut self.media.session_files);
        self.dirty = true;
        self.export_next();
    }
    fn free_take_space(&mut self) -> Option<u64> {
        let mut pending = 0;
        let mut available = TAKE_LIMIT;
        for t in self.m.media.takes.iter().filter(|t| t.pending) {
            available = available.saturating_sub(t.bytes);
            pending += 1;
        }
        if pending >= 6 || available < luma_media::MIN_TAKE_BYTES {
            self.notify("Сначала сохрани дубли из «Медиа»");
            return None;
        }
        Some(available)
    }
    pub(super) fn start_recording(&mut self) {
        if !self.m.can_record() || !self.foreground() || self.closing {
            return;
        }
        let Some(available) = self.free_take_space() else {
            return;
        };
        let dir = self.init.dir.clone();
        let [w, h] = self.m.size;
        let fps = self.m.prefs.budget().fps;
        let mic = self.m.media.mic;
        self.media.stop = false;
        self.m.media.changing = true;
        self.m.open(None);
        self.notify("Подготовка записи…");
        job(&self.tx, move || {
            Report::Record(staged(&dir, "mp4").and_then(|path| {
                Recorder::start_limited(&path, w, h, fps, mic, available).map(|rec| (rec, path))
            }))
        });
    }
    pub(super) fn stop_recording(&mut self) {
        self.media.permission.take_if(|p| p.1 == Access::Microphone);
        self.media.stop = true;
        let Some(rec) = self.media.rec.take() else {
            return;
        };
        self.m.media.changing = true;
        self.m.media.recording = false;
        self.media.started = None;
        self.dirty = true;
        // Visibility alone controls when a background USB session expires.
        if !self.foreground() {
            self.pause_media();
        }
        let target = self.media.target.take().unwrap();
        job(&self.tx, move || match rec.finish() {
            Ok(_) => Report::Saved(Ok(target), true),
            Err(error) if Player::open_paused(&target).is_ok() => Report::Partial(target, error),
            Err(e) => Report::Saved(Err(e), true),
        });
    }
    pub(super) fn record_jpeg(&mut self, data: &[u8], size: [u32; 2]) {
        let [w, h] = size;
        let mut frame = self
            .media
            .still
            .take()
            .and_then(Arc::into_inner)
            .filter(|f| [f.width, f.height] == size)
            .unwrap_or_else(|| Frame {
                width: w,
                height: h,
                rgba: vec![0; (w * h * 4) as usize],
            });
        if luma_media::decode_into(data, w, h, &mut frame.rgba).is_ok() {
            self.camera.last.clear();
            if let Err(e) = self.display_rgba(frame, true) {
                self.notify(e.to_string());
            }
        }
    }
    fn media_wakeup(&self) -> impl Fn() + Send + Sync + 'static {
        let tx = self.tx.clone();
        let generation = self.media.generation;
        move || {
            let _ = tx.send(Event::MediaReady(generation));
        }
    }
    pub(super) fn media_ready(&mut self, generation: u64) {
        if generation != self.media.generation
            || self.closing
            || self.m.frozen
            || !self.can_play_source()
            || !(self.foreground() || self.background_recording())
        {
            return;
        }
        let now = Instant::now();
        // One notification per unread frame. At high source rates only the
        // latest frame waits in the mailbox until the power budget permits it.
        let at = self.media.earliest.unwrap_or(now).max(now);
        self.media.movie_due = Some(self.media.movie_due.map_or(at, |prev| prev.min(at)));
    }
    pub(super) fn media_tick(&mut self, now: Instant) {
        if self.media.rec.as_ref().is_some_and(Recorder::finished) {
            self.stop_recording();
        }
        if let Some(start) = self.media.started
            && self.m.media.elapsed != start.elapsed().as_secs()
        {
            self.m.media.elapsed = start.elapsed().as_secs();
            if !self.m.clean && self.foreground() {
                self.dirty = true;
            }
        }
        let Some(due) = self.media.movie_due.filter(|&due| now >= due) else {
            return;
        };
        self.media.movie_due = None;
        if !(self.foreground() || self.background_recording())
            || !self.can_play_source()
            || self.m.frozen
        {
            return;
        }
        let mut stop = false;
        let result = if let Some(player) = self.media.player.as_mut() {
            let result = player.poll();
            let position = player.position();
            let playing = player.playing();
            if (self.m.media.position - position).abs() >= 0.2
                || self.m.media.playing != playing
                || result.as_ref().is_ok_and(Option::is_some) && !playing
            {
                self.m.media.position = position;
                self.m.media.duration = player.duration();
                self.m.media.playing = playing;
                if !self.m.clean {
                    self.dirty = true;
                }
            }
            if result.as_ref().is_ok_and(Option::is_some) {
                self.measure |= !playing || self.media.position_due.is_some();
                self.media.position_due = None;
            }
            if !playing {
                stop = true;
                if let Some(end) = self.media.position_due {
                    if now < end {
                        self.media.movie_due = Some(end);
                    } else {
                        self.media.position_due = None;
                        self.notify("Не удалось перейти к выбранному кадру");
                    }
                }
            }
            result
        } else if let Some(input) = &mut self.media.input {
            input.poll()
        } else {
            return;
        };
        match result {
            Ok(Some(f)) => {
                let step = self.m.prefs.budget().interval();
                // Recover the source cadence after an occasional late wakeup.
                let origin = self.media.earliest.unwrap_or(due).min(now);
                self.media.earliest = Some((origin + step).max(now + step / 2));
                if let Err(e) = self.display_rgba(f, true) {
                    self.m.warning = e.to_string();
                    self.dirty = true;
                    stop = true;
                }
            }
            Ok(None) => {}
            Err(e) => {
                self.media.movie_due = None;
                self.m.warning = e;
                self.dirty = true;
                stop = true;
            }
        }
        // Include the final frame in the take before draining the encoder.
        if stop {
            self.stop_recording();
        }
    }
}
impl Drop for Playback {
    fn drop(&mut self) {
        self.player = None;
        self.input = None;
        for copy in self.session_files.drain(..) {
            copy.release();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_or_duplicate_documents_cannot_take_over_the_source() {
        let mut p = Playback::default();
        p.serial = 3;
        p.browsing = true;
        assert!(!p.accept_browse(1));
        assert!(p.accept_browse(3));
        assert!(!p.accept_browse(3));
        p.serial += 1;
        assert!(!p.accept_browse(4));
    }
}
