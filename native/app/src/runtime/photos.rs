//! Desktop photo workflow. All expensive operations run on the folder worker.
//! A camera barrier followed by a folder barrier keeps an in-flight transfer
//! in the original folder when the user changes albums or quits.
use super::*;
use crate::{
    config::REVIEW,
    session::{Report, Task, Worker},
    studio::{Action as P, After, Studio},
};
use luma_photo::{Rating, Snapshot};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Desktop {
    worker: Option<Worker>,
    pub(super) fence: Option<After>,
    checked: bool,
    pending_select: Option<Vec<PathBuf>>,
    pub(super) unsaved_camera: Option<u64>,
    requested: BTreeSet<(u64, u64)>,
    deferred: Option<(u64, bool, bool)>,
    previous: Framing,
    timer_tick: Option<Instant>,
    resize_at: Option<Instant>,
    raw_hint_at: Option<Instant>,
    outstanding: u32,
    shutter_until: Option<Instant>,
    after_shutter: Option<After>,
    loaded: Option<(u64, u64)>,
    shown: Option<(u64, u64)>,
    pub(super) decoded: [u32; 2],
}
impl App {
    fn photo_task(&mut self, task: Task) -> bool {
        if self.photos.worker.as_ref().is_some_and(|w| w.task(task)) {
            true
        } else {
            self.notify("Не удалось передать запрос фоторежиму");
            false
        }
    }
    fn enter_photo(&mut self) -> bool {
        if self.m.photo() {
            return true;
        }
        if self.m.media.recording || self.m.media.changing {
            self.notify("Сначала заверши запись");
            return false;
        }
        if self.photos.worker.is_none() {
            match Worker::spawn(self.tx.clone()) {
                Ok(worker) => self.photos.worker = Some(worker),
                Err(e) => {
                    self.notify(e.to_string());
                    return false;
                }
            }
        }
        self.end_measurement();
        self.pause_media();
        self.m.frozen = false;
        self.m.inspector = false;
        if self.m.compare {
            let _ = self.gpu.compare(false);
            self.m.compare = false;
        }
        self.photos.previous = self.m.framing;
        self.m.studio.previous_full = self.m.fullscreen;
        self.m.studio.active = true;
        self.m.prefs.set(Key::Filter, 0);
        self.m.framing = Framing::photo();
        self.m.set_clean(false);
        self.m.open(None);
        self.fullscreen(true);
        self.changed();
        true
    }
    pub(super) fn select_photos(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() || !self.enter_photo() || self.m.studio.changing {
            return;
        }
        self.photos.pending_select = Some(paths);
        self.leave_photo(After::Browse);
    }
    pub(super) fn shutter_sent(&mut self, on: bool) {
        if self.m.photo() {
            // The camera acknowledges a press long before 0xC001 is ready.
            // A subsequent failed press must not release an earlier transfer.
            let p = &mut self.photos;
            if on {
                p.outstanding = p.outstanding.saturating_add(1);
                p.shutter_until = Some(Instant::now() + Duration::from_secs(8));
            } else {
                p.outstanding = p.outstanding.saturating_sub(1);
                if p.outstanding == 0 {
                    p.shutter_until = None;
                }
            }
        }
    }
    pub(super) fn leave_photo(&mut self, after: After) {
        if self.m.studio.changing || self.m.studio.saving {
            self.notify("Дождись завершения операции");
            return;
        }
        if self.m.studio.blocked {
            self.photos.pending_select = None;
            self.photos.after_shutter = None;
            self.m.set_clean(false);
            self.m.open(None);
            self.notify("Сначала повтори сохранение снимка");
            return;
        }
        if self.m.camera.online && self.photos.shutter_until.is_some() {
            self.photos.after_shutter = Some(after);
            self.notify("Ожидаю передачу снимка от Sony…");
            return;
        }
        self.m.studio.automatic = None;
        if !self.m.studio.edits.is_empty() {
            self.m.studio.after = Some(after);
            self.m.set_clean(false);
            self.m.open(Some(Page::Unsaved));
            self.dirty = true;
            return;
        }
        self.m.open(None);
        self.m.studio.after = None;
        self.m.studio.changing = true;
        self.m.studio.cancel_open();
        self.photos.deferred = None;
        self.photo_task(Task::Cancel);
        self.photos.requested.clear();
        self.photos.fence = Some(after);
        self.photos.checked = false;
        self.sync_camera();
        self.dirty = true;
        if self.camera.worker.is_none() {
            self.photo_fence();
        } else if let Some(worker) = &self.camera.worker {
            // A disconnected camera still emits End after its last file.
            let _ = worker.fence();
        }
    }
    pub(super) fn photo_fence(&mut self) {
        if self.photos.fence.is_some() && !self.photos.checked {
            self.photos.checked = self.photo_task(Task::Check);
        }
    }
    fn checked_photo(&mut self, blocked: bool) {
        let Some(after) = self.photos.fence.take() else {
            return;
        };
        if blocked || self.m.studio.blocked {
            self.m.studio.changing = false;
            self.m.studio.blocked = true;
            self.notify("Есть несохранённый снимок. Восстанови доступ к папке");
            return;
        }
        if after == After::Browse {
            if let Some(paths) = self.photos.pending_select.take() {
                self.photo_task(Task::Select(paths));
            } else {
                self.m.studio.changing = false;
                self.m.open(Some(Page::Library));
            }
        } else {
            self.m.studio.after = Some(after);
            self.photo_task(Task::Close);
        }
        self.dirty = true;
    }
    fn closed_photo(&mut self, result: std::result::Result<(), String>) {
        let after = self.m.studio.after.take();
        self.m.studio.changing = false;
        if let Err(e) = result {
            self.notify(e);
            return;
        }
        let full = self.m.studio.previous_full;
        self.gpu.release_photo();
        self.gpu.retain_thumbs(&[]);
        self.m.studio = Studio::default();
        self.m.framing = self.photos.previous;
        self.m.set_clean(false);
        self.m.open(None);
        // Keep the capture ledger. A delayed companion of a just-received
        // RAW still belongs in its original folder after a trip to Video.
        self.photos = Desktop {
            worker: self.photos.worker.take(),
            ..Desktop::default()
        };
        if after == Some(After::Quit) {
            self.quit();
        } else {
            self.fullscreen(full);
            self.resume_media();
        }
        self.changed();
    }
    pub(super) fn receive_photo(&mut self, id: u64, photo: luma_sony::PhotoFile) {
        if self.photo_task(Task::File(id, photo)) {
            self.photos.unsaved_camera = Some(id);
        }
    }
    fn live(&mut self) {
        self.m.studio.cancel_open();
        self.photos.deferred = None;
        self.m.studio.selected = None;
        self.m.studio.full = false;
        self.m.framing.center = Framing::photo().center;
        if !self.m.prefs.on(Key::Keep) {
            self.m.framing = Framing::photo();
        }
        self.photos.loaded = None;
        self.photos.shown = None;
        self.photos.resize_at = None;
        self.gpu.release_photo();
        self.photos.requested.clear();
        self.photo_task(Task::Cancel);
        if self.m.camera.online {
            self.m.camera.waiting = true;
        }
        self.changed();
        self.sync_camera();
    }
    fn open_photo(&mut self, id: u64, automatic: bool, full: bool) {
        if self.m.studio.changing {
            return;
        }
        let full = full
            || (self.m.framing.zoom > 0.
                && (self.m.prefs.on(Key::Keep) || self.m.studio.selected == Some(id)));
        self.photos.resize_at = None;
        let Some(request) = self.m.studio.prepare(id, automatic, full) else {
            return;
        };
        self.photos.requested.clear();
        if !self.foreground() {
            self.photos.deferred = Some((id, automatic, full));
            return;
        }
        self.photos.deferred = None;
        let edge = if full {
            u32::MAX
        } else {
            *self.m.screen.px.iter().max().unwrap()
        };
        self.photo_task(Task::Open(request, edge));
        self.dirty = true;
    }
    pub(super) fn zoom_photo(&mut self, at: Pos2, scale: f32) {
        let Some(id) = self.m.studio.selected else {
            return;
        };
        self.m.studio.automatic = None;
        let src = self.m.studio.original;
        let scale = self.m.screen.bound_zoom(src, scale);
        self.m
            .framing
            .photo_zoom(self.m.layout(), at, scale, &self.m.screen, src);
        if self.m.studio.opening.is_none() && self.needs_more_pixels() {
            self.open_photo(id, false, true);
        }
        self.dirty = true;
    }
    fn needs_more_pixels(&self) -> bool {
        if !self.m.review() || self.m.studio.full {
            return false;
        }
        let original = self.m.studio.original;
        let scale = self.m.layout().pixel_scale.min(1.);
        (0..2).any(|i| self.photos.decoded[i] + 1 < (original[i] as f32 * scale).round() as u32)
    }
    pub(super) fn schedule_resolution(&mut self) {
        if self.needs_more_pixels() {
            self.photos.resize_at = Some(Instant::now() + Duration::from_millis(180));
        }
    }
    pub(super) fn toggle_photo_zoom(&mut self, at: Pos2) {
        let fit = self.m.screen.fit_scale(self.m.studio.original);
        let z = if (self.m.layout().pixel_scale - fit).abs() > 0.0001 {
            0.
        } else if (fit - 1.).abs() < 0.0001 {
            2.
        } else {
            1.
        };
        self.zoom_photo(at, z);
    }
    fn show_conflicts(&mut self) {
        self.m.studio.after = None;
        self.m.studio.next_after_save = None;
        self.m.set_clean(false);
        self.m.open(Some(Page::Conflicts));
        self.dirty = true;
    }
    fn save_photo_edits(&mut self, only: Option<u64>) {
        let s = &self.m.studio;
        if s.saving || s.changing {
            return;
        }
        let list: Vec<_> = s
            .edits
            .iter()
            .filter(|(id, _)| only.is_none_or(|n| n == **id) && !s.conflict(**id))
            .map(|(id, e)| (*id, *e))
            .collect();
        if list.is_empty() {
            if !s.edits.is_empty() {
                self.show_conflicts();
            }
        } else if self.photo_task(Task::Save(list)) {
            self.m.studio.saving = true;
            self.dirty = true;
        }
    }
    fn edit_photo(&mut self, apply: impl FnOnce(&mut Rating)) {
        let s = &self.m.studio;
        let Some(it) = s.current() else {
            return;
        };
        if self.photos.shown != Some((it.id, it.image_rev)) || s.navigating() {
            return;
        }
        if s.conflict(it.id) {
            self.show_conflicts();
            return;
        }
        if !it.raw || it.rating.stars < 0 {
            let raw = it.raw;
            self.m.set_clean(false);
            self.notify(if !raw {
                "Для записи отметок нужен парный ARW"
            } else {
                "XMP защищён. Исходные данные сохранены"
            });
            return;
        }
        if !s.can_edit() {
            return;
        }
        if let Some(next) = self.m.studio.edit(&self.m.prefs, apply) {
            self.open_photo(next, false, false);
        } else if self.m.prefs.on(Key::Quick) {
            self.save_photo_edits(self.m.studio.selected);
        }
        self.dirty = true;
    }
    fn saved_marks(&mut self, list: Vec<(u64, std::result::Result<(), String>)>) {
        let s = &mut self.m.studio;
        s.saving = false;
        let mut count = 0;
        let mut error = None;
        for (id, result) in list {
            match result {
                Ok(()) => {
                    s.edits.remove(&id);
                    count += 1;
                }
                Err(e) => error = Some(e),
            }
        }
        let follow = s.next_after_save.take();
        let filter = self.m.prefs.get(Key::Filter);
        s.rebuild(filter);
        self.dirty = true;
        if let Some(e) = error {
            s.after = None;
            self.m.set_clean(false);
            self.notify(format!("Записано {count} · {e}"));
            return;
        }
        if follow.is_none() && !s.conflicts().is_empty() {
            self.show_conflicts();
            return;
        }
        if let Some(after) = s.after.take() {
            self.leave_photo(after);
        } else if let Some((id, next, old)) = follow {
            if s.selected == Some(id)
                && s.opening.is_none()
                && filter == old
                && s.filtered.contains(&next)
            {
                self.open_photo(next, false, false);
            }
        } else if !self.m.prefs.on(Key::Quick) {
            self.notify(format!("XMP сохранены · {count}"));
        }
    }
    pub(super) fn filter(&mut self) {
        let filter = self.m.prefs.get(Key::Filter);
        let s = &self.m.studio;
        if s.scanning() || s.opening.is_some_and(|p| !p.automatic && s.navigating()) {
            self.m.studio.cancel_open();
            self.photos.deferred = None;
            self.photo_task(Task::Cancel);
            self.photos.requested.clear();
        }
        self.m.studio.rebuild(filter);
        self.m.studio.next_after_save = None;
        self.photo_task(Task::Poll(filter == 4));
        if self.m.review()
            && self.m.studio.opening.is_none_or(|p| !p.automatic)
            && self.m.studio.position().is_none()
            && let Some(&first) = self.m.studio.filtered.first()
        {
            self.open_photo(first, false, false);
        }
        self.dirty = true;
    }
    pub(super) fn photo_action(&mut self, a: P) {
        if a == P::Enter {
            self.enter_photo();
            return;
        }
        if !self.m.photo() || self.m.studio.changing {
            return;
        }
        match a {
            P::Enter => {}
            P::Leave => self.leave_photo(After::Video),
            P::Live => self.live(),
            P::Choose => {
                self.m.studio.automatic = None;
                self.m.open(Some(Page::Library));
            }
            P::Folder | P::Selection => {
                self.m.open(None);
                self.browse(if a == P::Folder {
                    Browse::Folder
                } else {
                    Browse::Selection
                });
            }
            P::Open(id) if !self.m.photo_scanning() => {
                if self.m.studio.selected == Some(id) && self.m.studio.opening.is_none() {
                    self.m.studio.automatic = None;
                    if !self.m.prefs.on(Key::Keep) {
                        self.m.framing = Framing::photo();
                    }
                    self.dirty = true;
                } else {
                    self.open_photo(id, false, false);
                }
            }
            P::Open(_) => {}
            P::Step(n) => {
                if let Some(id) = self.m.studio.neighbour(n) {
                    self.open_photo(id, false, false);
                }
            }
            P::Pick(v) => self.edit_photo(|m| m.pick = v),
            P::Stars(n) => self.edit_photo(|m| m.stars = if n == m.stars { 0 } else { n }),
            P::Apply => self.save_photo_edits(None),
            P::Retry => {
                if self.m.studio.blocked {
                    self.photo_task(Task::Retry);
                } else {
                    self.photo_task(Task::Poll(self.m.prefs.get(Key::Filter) == 4));
                }
            }
            P::One | P::Fit | P::Zoom(_) => {
                let v = self.m.layout();
                let scale = match a {
                    P::One => 1.,
                    P::Zoom(f) => v.pixel_scale * f,
                    _ => 0.,
                };
                self.zoom_photo(v.image.center(), scale);
            }
            P::ReloadConflicts => {
                if self.m.studio.saving {
                    return;
                }
                let s = &mut self.m.studio;
                for id in s.conflicts() {
                    s.edits.remove(&id);
                }
                s.rebuild(self.m.prefs.get(Key::Filter));
                self.m.open(None);
                self.photos.pending_select = None;
                self.photo_task(Task::Poll(self.m.prefs.get(Key::Filter) == 4));
            }
            P::Discard => {
                if self.m.studio.saving {
                    return;
                }
                if let Some(after) = self.m.studio.after.take() {
                    self.m.studio.edits.clear();
                    self.m.studio.rebuild(self.m.prefs.get(Key::Filter));
                    self.leave_photo(after);
                }
            }
            P::Cancel => {
                self.m.studio.after = None;
                self.photos.pending_select = None;
                self.m.open(None);
            }
        }
        self.dirty = true;
    }
    pub(super) fn photo_key(&mut self, k: KeyPress) {
        if k.ctrl {
            if k.code == 83 && !k.repeat {
                self.photo_action(P::Apply);
            }
            return;
        }
        if k.repeat && !matches!(k.code, 37 | 39) {
            return;
        }
        match k.code {
            9 => self.action(A::Clean),
            37 | 39 => {
                let scanning = self.m.photo_scanning();
                if let Some(id) = self
                    .m
                    .studio
                    .step(if k.code == 37 { -1 } else { 1 }, k.repeat)
                {
                    self.open_photo(id, false, false);
                } else if !scanning && self.m.photo_scanning() {
                    self.dirty = true;
                }
            }
            80 | 85 | 88 => self.photo_action(P::Pick(match k.code {
                80 => 1,
                88 => -1,
                _ => 0,
            })),
            48..=53 => self.edit_photo(|m| m.stars = k.code as i8 - 48),
            72 => self.action(A::Toggle(Key::PhotoScopes)),
            66 => self.action(A::Toggle(Key::PhotoClip)),
            76 => self.photo_action(P::Live),
            70 | 122 => self.action(A::Full),
            90 => self.toggle_photo_zoom(self.m.layout().image.center()),
            96 => self.photo_action(P::Fit),
            32 => self.action(A::Command("photo")),
            _ => {}
        }
    }
    fn album_updated(&mut self, snapshot: Snapshot) {
        let s = &mut self.m.studio;
        let old = s.current().map(|it| (it.id, it.image_rev));
        let index = s.data.unread_stars;
        let conflicts = s.conflicts().len();
        let raw_missing = snapshot.raw_only > s.data.raw_only;
        let fresh = s.update(snapshot, &self.m.prefs);
        self.dirty = true;
        self.photos
            .requested
            .retain(|(id, rev)| s.item(*id).is_some_and(|it| it.image_rev == *rev));
        if s.changing {
            return;
        }
        if !s.saving && s.conflicts().len() > conflicts {
            if self.m.clean {
                self.m.set_clean(false);
            }
            self.notify("Файлы изменились вне LUMA. Проверь отбор перед записью XMP");
        }
        if raw_missing {
            self.photos.raw_hint_at = Some(Instant::now() + Duration::from_secs(1));
        }
        if self.m.studio.data.raw_only == 0 {
            self.photos.raw_hint_at = None;
        }
        let s = &mut self.m.studio;
        let auto = REVIEW[self.m.prefs.index(Key::Duration)];
        let removed = s.selected.is_some() && s.current().is_none();
        let request = s.opening;
        if request.is_some_and(|p| s.item(p.id).is_none()) {
            s.cancel_open();
            self.photo_task(Task::Cancel);
            self.photos.requested.clear();
            self.changed();
        }
        let s = &self.m.studio;
        let target = s
            .opening
            .map(|p| (p.id, p.rev, p.automatic, p.full))
            .or_else(|| {
                old.map(|(id, rev)| {
                    (
                        id,
                        rev,
                        s.automatic.is_some(),
                        s.full && self.m.framing.zoom > 0.,
                    )
                })
            });
        if let Some((id, rev, automatic, full)) = target
            && s.item(id).is_some_and(|it| it.image_rev != rev)
        {
            self.open_photo(id, automatic, full);
        } else if let Some(id) = fresh
            && (auto != 0 || !self.m.camera.online)
        {
            self.open_photo(id, true, false);
        } else if removed && s.opening.is_none() {
            self.live();
        } else if self.m.review()
            && index
            && self.m.prefs.get(Key::Filter) == 4
            && s.opening.is_none()
            && s.position().is_none()
            && let Some(&id) = s.filtered.first()
        {
            self.open_photo(id, false, false);
        }
    }
    fn chosen(&mut self, result: std::result::Result<(), String>) {
        self.m.studio.changing = false;
        self.dirty = true;
        if let Err(e) = result {
            self.notify(e);
            return;
        }
        let keep = self.m.studio.current().map(|it| (it.id, it.image_rev));
        if keep.is_none() {
            self.live();
        }
        self.gpu.retain_thumbs(&[]);
        self.m.prefs.set(Key::Filter, 0);
        let s = &mut self.m.studio;
        s.offline = false;
        s.thumbs.clear();
        s.edits.clear();
        s.rebuild(0);
        let first = s.filtered.first().copied();
        let data = &self.m.studio.data;
        if !data.catalog_warning.is_empty() {
            self.notify(data.catalog_warning.clone());
        } else if data.raw_only > 0 {
            self.notify(format!(
                "ARW без превью · {}. Для них нужен JPEG",
                data.raw_only
            ));
        } else if !self.m.camera.online {
            let n = data.items.len();
            let selected = data.items.iter().filter(|i| i.rating.pick == 1).count();
            self.notify(format!("Кадров · {n}     Выбрано · {selected}"));
        }
        if let Some((id, rev)) = keep {
            if self.photos.loaded != Some((id, rev)) {
                self.open_photo(id, false, false);
            }
        } else if !self.m.camera.online
            && let Some(first) = first
        {
            self.open_photo(first, false, false);
        }
    }
    pub(super) fn restart_photo_timer(&mut self) {
        let now = Instant::now();
        self.m
            .studio
            .restart_timer(&self.m.prefs, self.m.camera.online, now);
        self.photos.timer_tick = self
            .m
            .studio
            .automatic
            .map(|_| now + Duration::from_millis(150));
    }
    fn picture(
        &mut self,
        req: crate::studio::Pending,
        result: std::result::Result<luma_photo::Frame, String>,
    ) {
        if self.m.studio.opening != Some(req) {
            return;
        }
        self.m.studio.finish_open(req.id);
        self.dirty = true;
        if !self
            .m
            .studio
            .item(req.id)
            .is_some_and(|i| i.image_rev == req.rev)
        {
            return;
        }
        let decoded = result.and_then(|frame| {
            self.gpu
                .image(true, [frame.width, frame.height], &frame.rgba)
                .map_err(|e| e.to_string())?;
            Ok(frame)
        });
        let frame = match decoded {
            Ok(f) => f,
            Err(e) => {
                if let Some(id) = self.m.studio.queued {
                    self.open_photo(id, false, false);
                } else if self.photos.loaded
                    != self.m.studio.current().map(|it| (it.id, it.image_rev))
                {
                    self.live();
                }
                self.m.set_clean(false);
                self.notify(e);
                // A failed destination can leave an intermediate frame visible.
                // Its scopes were deliberately skipped during the scan.
                self.changed();
                return;
            }
        };
        let size = [frame.width, frame.height];
        let s = &mut self.m.studio;
        if s.selected != Some(req.id) && !self.m.prefs.on(Key::Keep) {
            self.m.framing = Framing::photo();
        }
        let key = (req.id, req.rev);
        if self.photos.loaded != Some(key) {
            self.drag = None;
            self.m.down = None;
        }
        self.photos.loaded = Some(key);
        self.photos.shown = self.photos.shown.filter(|&shown| shown == key);
        self.photos.decoded = size;
        s.selected = Some(req.id);
        s.original = frame.original;
        s.full = frame.original == size;
        if req.automatic {
            self.restart_photo_timer();
        }
        self.changed();
        self.sync_camera();
    }
    #[cfg(feature = "qa")]
    pub(super) fn photo_visible(&self) -> bool {
        let s = &self.m.studio;
        self.m.review()
            && !s.changing
            && !s.saving
            && s.queued.is_none()
            && s.opening.is_none()
            && s.current()
                .is_some_and(|it| self.photos.shown == Some((it.id, it.image_rev)))
    }
    pub(super) fn photo_shown(&mut self) {
        if !self.m.photo() {
            return;
        }
        #[cfg(feature = "qa")]
        if self.photos.shown != self.photos.loaded
            && let Some((id, rev)) = self.photos.loaded
        {
            self.trace(serde_json::json!({"event":"photo","id":id,"rev":rev,"full":self.m.studio.full,"file":self.m.studio.item(id).map(|it|&it.name)}));
        }
        self.photos.shown = self.photos.loaded;
        if self.m.studio.opening.is_none()
            && let Some(id) = self.m.studio.queued
        {
            self.open_photo(id, false, false);
        }
    }
    pub(super) fn photo_visibility(&mut self, on: bool) {
        if !self.m.photo() {
            return;
        }
        if !on {
            let s = &mut self.m.studio;
            if let Some(p) = s.opening {
                self.photos.deferred = Some((s.queued.unwrap_or(p.id), p.automatic, p.full));
                s.cancel_open();
            }
            self.photos.requested.clear();
            self.photo_task(Task::Cancel);
            self.photos.shown = None;
        }
        self.photo_task(Task::Active(on));
    }
    pub(super) fn photo_report(&mut self, report: Report) {
        match report {
            Report::Changed(snapshot) => self.album_updated(snapshot),
            Report::Chosen(result) => self.chosen(result),
            Report::Closed(result) => self.closed_photo(result),
            Report::Saved(saved) => self.saved_marks(saved),
            Report::Picture(req, result) => self.picture(req, result),
            Report::Thumbnail(id, rev, result) => {
                let s = &mut self.m.studio;
                if !self.photos.requested.contains(&(id, rev))
                    || !s.item(id).is_some_and(|it| it.image_rev == rev)
                {
                    return;
                }
                if let Ok(frame) = result {
                    let size = [frame.width, frame.height];
                    if self
                        .gpu
                        .thumbnail(Studio::thumb_key(id), size, &frame.rgba)
                        .is_ok()
                    {
                        s.thumbs.insert(id, (rev, size));
                        self.dirty = true;
                    }
                }
            }
            Report::Checked(pending) => self.checked_photo(pending),
            Report::File {
                camera,
                result,
                pending,
                first,
            } => {
                let camera = camera.or(self.photos.unsaved_camera.take());
                if camera == Some(self.camera.serial)
                    && result.is_ok()
                    && self.photos.shutter_until.is_some()
                {
                    // Count a capture just once, regardless of JPEG/ARW order.
                    // Classification comes from the actual publication ledger.
                    let p = &mut self.photos;
                    if first {
                        p.outstanding = p.outstanding.saturating_sub(1);
                    }
                    let grace = if p.outstanding == 0 {
                        Duration::from_millis(650)
                    } else {
                        Duration::from_secs(8)
                    };
                    p.shutter_until = Some(Instant::now() + grace);
                }
                if pending {
                    self.photos.unsaved_camera = camera;
                    self.photos.pending_select = None;
                    self.photos.after_shutter = None;
                } else if camera == Some(self.camera.serial)
                    && let Some(w) = &self.camera.worker
                {
                    w.saved();
                }
                self.m.studio.blocked = pending;
                self.dirty = true;
                match result {
                    Err(e) => {
                        self.m.set_clean(false);
                        self.notify(e);
                    }
                    Ok(Some(path))
                        if path
                            .extension()
                            .is_some_and(|s| s.eq_ignore_ascii_case("arw"))
                            && self.m.studio.data.raw_only > 0 =>
                    {
                        self.notify("ARW сохранён · ожидаю JPEG")
                    }
                    _ => {}
                }
            }
            Report::FolderError(e) => {
                self.m.studio.offline = e.is_some();
                self.dirty = true;
                if e.is_none() {
                    self.photos.requested.clear();
                }
                if let Some(e) = e {
                    self.m.set_clean(false);
                    self.notify(e);
                }
            }
        }
    }
    pub(super) fn queue_thumbs(&mut self) {
        let Some(strip) = self.hits.strip else {
            if !self.photos.requested.is_empty() {
                self.photos.requested.clear();
                if self.m.studio.opening.is_none() {
                    self.photo_task(Task::Cancel);
                }
            }
            return;
        };
        let s = &mut self.m.studio;
        if !s.ready() || s.opening.is_some() || s.queued.is_some() {
            return;
        }
        let count = s.strip_count(strip.width());
        let keep = s.window(count).to_vec();
        // Keep a second strip warm across filters. Drop only the furthest
        // off-screen thumbnails, with a hard GPU ceiling of 24 textures.
        let center = keep.get(keep.len() / 2).copied().unwrap_or_default();
        while s.thumbs.len() > 24 - keep.iter().filter(|id| !s.thumbs.contains_key(id)).count() {
            let Some(id) = s
                .thumbs
                .keys()
                .copied()
                .filter(|id| !keep.contains(id))
                .max_by_key(|id| id.abs_diff(center))
            else {
                break;
            };
            s.thumbs.remove(&id);
        }
        self.gpu.retain_thumbs(
            &s.thumbs
                .keys()
                .copied()
                .map(Studio::thumb_key)
                .collect::<Vec<_>>(),
        );
        let requested = &mut self.photos.requested;
        requested.retain(|(id, _)| keep.contains(id));
        let list = keep
            .into_iter()
            .filter(|id| !s.thumbs.contains_key(id))
            .filter_map(|id| s.item(id).map(|it| (id, it.image_rev)))
            .collect::<Vec<_>>();
        if list.iter().any(|key| !requested.contains(key)) {
            #[cfg(feature = "qa")]
            {
                self.qa.thumb_requests += list.len() as u64;
            }
            requested.extend(list.iter().copied());
            self.photo_task(Task::Thumbs(list));
        }
    }
    pub(super) fn photo_tick(&mut self, now: Instant) {
        if !self.m.photo() {
            return;
        }
        if !self.m.camera.online || self.photos.shutter_until.is_some_and(|until| now >= until) {
            self.photos.shutter_until = None;
            self.photos.outstanding = 0;
        }
        if self.photos.shutter_until.is_none()
            && let Some(after) = self.photos.after_shutter.take()
        {
            self.leave_photo(after);
            return;
        }
        if self.foreground()
            && let Some((id, automatic, full)) = self.photos.deferred.take()
        {
            self.open_photo(id, automatic, full);
        }
        if self.photos.raw_hint_at.is_some_and(|at| at <= now) {
            self.photos.raw_hint_at = None;
            if self.m.studio.data.raw_only > 0 {
                self.notify("ARW без встроенного превью. Дождись парного JPEG");
            }
        }
        if self.photos.resize_at.is_some_and(|at| at <= now) {
            self.photos.resize_at = None;
            if self.foreground()
                && self.needs_more_pixels()
                && self.m.studio.opening.is_none()
                && let Some(id) = self.m.studio.selected
            {
                let timer = self.m.studio.automatic;
                self.open_photo(id, false, self.m.framing.zoom > 0.);
                self.m.studio.automatic = timer;
            }
        }
        if self.m.studio.automatic.is_some() && !self.m.camera.online {
            self.m.studio.automatic = None;
            self.dirty = true;
        }
        if self.m.studio.automatic.is_some_and(|at| at <= now) {
            self.live();
        }
        if self.m.studio.automatic.is_some() && self.foreground() && !self.m.clean {
            if self.photos.timer_tick.is_none_or(|t| t <= now) {
                self.dirty = true;
                self.photos.timer_tick = Some(now + Duration::from_millis(150));
            }
        } else {
            self.photos.timer_tick = None;
        }
    }
    pub(super) fn photo_deadline(&self) -> Option<Instant> {
        self.photos
            .timer_tick
            .into_iter()
            .chain(self.photos.shutter_until)
            .chain(self.photos.raw_hint_at)
            .chain(self.photos.resize_at)
            .chain(self.m.studio.automatic)
            .min()
    }
}
