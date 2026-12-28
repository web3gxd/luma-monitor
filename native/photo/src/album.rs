use super::catalog::Catalog;
use super::decode::{Decoder, View};
use super::files::{Asset, Root, Staged, absent};
use super::watch::{Changes, Watch};
use super::{Frame, Item, Rating, Snapshot, invalid, key, metadata};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};

pub const THUMB_EDGE: u32 = 180;

// An empty selection means the whole directory. A specific JPEG may never silently switch crops.
type Selection = HashMap<String, Option<String>>;

fn name_parts(name: &str) -> Option<(&str, &'static str)> {
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty() || stem.contains([':', '/', '\\']) || stem.ends_with(['.', ' ']) {
        return None;
    }
    ["JPG", "JPEG", "ARW", "XMP"]
        .into_iter()
        .find(|e| ext.eq_ignore_ascii_case(e))
        .map(|e| (stem, e))
}

fn asset_parts(file: &Asset) -> (String, &'static str) {
    let (name, ext) = name_parts(file.name()).unwrap();
    (key(name), ext)
}

pub fn selection(paths: &[PathBuf]) -> io::Result<(Root, Selection)> {
    let Some(first) = paths.first() else {
        return Err(invalid("Выбери папку или кадры"));
    };
    if paths.len() == 1 && first.is_dir() {
        return Ok((Root::new(first)?, Selection::new()));
    }
    let dir = first
        .parent()
        .ok_or_else(|| invalid("Не удалось открыть папку"))?;
    let root = Root::new(dir)?;
    let mut selected = Selection::new();
    for path in paths {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let Some((stem, ext)) = name_parts(name) else {
            return Err(invalid("Выбери ARW или JPEG"));
        };
        if ext == "XMP" || path.parent() != Some(dir) || Asset::read(path)?.is_none() {
            return Err(invalid("Выбери кадры из одной папки"));
        }
        let preferred = selected.entry(key(stem)).or_default();
        if ext != "ARW" {
            let chosen = key(name);
            if preferred.as_ref().is_some_and(|s| s != &chosen) {
                return Err(invalid("Выбери один JPEG на пару"));
            }
            *preferred = Some(chosen);
        }
    }
    Ok((root, selected))
}

#[derive(Default)]
struct Group {
    jpeg: Option<Asset>,
    raw: Option<Asset>,
    xmp: Option<Asset>,
    ambiguous: bool,
}

impl Group {
    fn add(&mut self, asset: Asset, preferred: Option<&String>) {
        match asset_parts(&asset).1 {
            "XMP" => self.ambiguous |= self.xmp.replace(asset).is_some(),
            _ if asset.size < 4 => (),
            "ARW" => self.ambiguous |= self.raw.replace(asset).is_some(),
            ext if asset.size <= 128 * 1024 * 1024 => {
                self.ambiguous |= self.jpeg.is_some();
                if self.jpeg.is_none()
                    || preferred.map_or(ext == "JPG", |p| *p == key(asset.name()))
                {
                    self.jpeg = Some(asset);
                }
            }
            _ => (),
        }
    }
}

fn complete_jpeg(file: &Asset) -> io::Result<bool> {
    if file.size < 6 {
        return Ok(false);
    }
    let mut reader = file.open()?;
    let mut tag = [0; 2];
    reader.read_exact(&mut tag)?;
    if tag != [0xff, 0xd8] {
        return Ok(false);
    }
    reader.seek(SeekFrom::End(-2))?;
    reader.read_exact(&mut tag)?;
    Ok(tag == [0xff, 0xd9]
        || (tag[1] == 0 && super::decode::padded_end(&reader, file.size)?.is_some()))
}

fn read_xmp(asset: &Asset) -> io::Result<(File, String)> {
    if asset.size > metadata::LIMIT {
        return Err(invalid("XMP превышает 4 МиБ"));
    }
    let mut text = String::with_capacity(asset.size as usize);
    let mut file = asset.open()?;
    file.read_to_string(&mut text)?;
    Ok((file, text))
}

fn alternate_absent(path: &Path, extension: &str) -> io::Result<bool> {
    let other = path.with_extension(extension);
    match absent(&other) {
        // A 255-unit .JPG or .ARW can exist on NTFS even though the same
        // stem with .JPEG is too long. Do not ignore other lookup errors.
        Err(e)
            if e.kind() == io::ErrorKind::InvalidFilename
                && other.file_name().unwrap().encode_wide().count() > 255 =>
        {
            Ok(true)
        }
        result => result,
    }
}

#[derive(Clone)]
struct Shot {
    id: u64,
    image: Asset,
    raw: Option<Asset>,
    xmp: Option<Asset>,
    order: u64,
    image_rev: u64,
    view: Option<View>,
    rating: Rating,
    base: Option<Rating>,
}

impl Shot {
    fn embedded(&self) -> bool {
        self.raw.as_ref() == Some(&self.image)
    }

    fn item(&self) -> Item {
        Item {
            id: self.id,
            name: self.image.name().to_owned(),
            embedded: self.embedded(),
            raw: self.raw.is_some(),
            image_rev: self.image_rev,
            rating: self.rating,
        }
    }

    fn sidecar(&self) -> PathBuf {
        self.raw
            .as_ref()
            .unwrap_or(&self.image)
            .path
            .with_extension("xmp")
    }

    fn base(&mut self) -> io::Result<Rating> {
        if let Some(mark) = self.base {
            return Ok(mark);
        }
        let Some(raw) = &self.raw else {
            return Ok(Rating::default());
        };
        let mark = metadata::camera_stars(raw.open()?)?;
        self.base = Some(mark);
        Ok(mark)
    }

    fn read_mark(&mut self) -> io::Result<Rating> {
        if let Some(sidecar) = &self.xmp {
            if !sidecar.matches_path(self.sidecar())? {
                return Err(invalid("XMP не соответствует имени снимка"));
            }
            return metadata::rating(&read_xmp(sidecar)?.1, || self.base());
        }
        self.base()
    }

    fn read_or_defer(&mut self, locked: &mut VecDeque<(Instant, u64)>) -> Rating {
        self.read_mark().unwrap_or_else(|e| {
            if [ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION]
                .iter()
                .any(|code| e.raw_os_error() == Some(code.0 as i32))
                && locked.len() < 64
                && !locked.iter().any(|&(_, id)| id == self.id)
            {
                locked.push_back((Instant::now(), self.id));
            }
            Rating::PROTECTED
        })
    }

    fn deferred(&self) -> bool {
        self.xmp.is_none() && self.base.is_none() && self.embedded() && self.view.is_none()
    }

    // Keep originals read-locked through publication. A second crop can arrive before the next tick.
    fn lock_pair(&mut self) -> io::Result<(File, Option<File>)> {
        let changed = || invalid("Пара ARW + JPEG изменилась. Проверь кадр заново");
        let raw = self.raw.as_ref().ok_or_else(changed)?;
        let file = raw.open()?;
        if self.embedded() {
            for ext in ["JPG", "JPEG"] {
                if !alternate_absent(&raw.path, ext)? {
                    return Err(changed());
                }
            }
            if self.view.is_none() {
                self.view = Some(View::find(&file, true)?.ok_or_else(changed)?);
            }
            return Ok((file, None));
        }
        let alternate = if asset_parts(&self.image).1 == "JPG" {
            "JPEG"
        } else {
            "JPG"
        };
        if !alternate_absent(&self.image.path, alternate)? {
            return Err(changed());
        }
        // Verify by Windows file identity as well as by case-insensitive name.
        if !raw.matches_path(self.image.path.with_extension("ARW"))? {
            return Err(changed());
        }
        Ok((file, Some(self.image.open()?)))
    }

    fn rate(&mut self, root: &Root, expected: Rating, mark: Rating) -> io::Result<()> {
        if self.rating != expected || !expected.valid() || !mark.valid() {
            return Err(invalid("Отметка устарела или XMP защищён"));
        }
        let _writer = root.writer()?;
        let _dir = root.lock()?;
        let _originals = self.lock_pair()?;
        if let Some(sidecar) = &self.xmp
            && !sidecar.matches_path(self.sidecar())?
        {
            return Err(invalid("XMP не соответствует имени снимка"));
        }
        let target = self
            .xmp
            .as_ref()
            .map_or_else(|| self.sidecar(), |a| a.path.clone());
        let current = Asset::read(&target)?;
        let conflict = || invalid("XMP изменился в другой программе. Проверь отметку заново");
        if current != self.xmp {
            return Err(conflict());
        }
        let previous = current.as_ref().map(read_xmp).transpose()?;
        if previous.is_none() && self.base()? != expected {
            return Err(conflict());
        }
        let body = metadata::update(
            previous.as_ref().map(|(_, text)| text.as_str()),
            || self.base(),
            expected,
            mark,
        )?;
        let stage = Staged::write(root, body.as_bytes())?;
        root.check()?;
        self.lock_pair()?;
        if Asset::read(&target)? != current {
            return Err(conflict());
        }
        let published = stage.publish(&target, previous.map(|(file, _)| file))?;
        self.xmp = Some(Asset::from(&published, &target)?);
        self.rating = mark;
        Ok(())
    }
}

pub struct Album {
    pub root: Root,
    selection: Selection,
    catalog: Rc<Catalog>,
    shots: HashMap<String, Shot>,
    ids: HashMap<u64, String>,
    unread: BTreeSet<u64>,
    hidden: HashMap<String, Asset>,
    thumbnails: VecDeque<(u64, u64, Frame)>,
    watch: Option<Watch>,
    dirty: Option<Instant>,
    scanned: Instant,
    locked: VecDeque<(Instant, u64)>,
}

impl Album {
    pub fn open(
        root: Root,
        selection: Selection,
        previous: Option<&Self>,
        serial: &mut u64,
        refresh: bool,
    ) -> io::Result<Self> {
        let previous = previous.filter(|old| old.root == root);
        let _dir = root.lock()?;
        let watch = Watch::new(&root).ok();
        let entries = root.entries(|name| {
            name_parts(name)
                .is_some_and(|(stem, _)| selection.is_empty() || selection.contains_key(&key(stem)))
        })?;
        let mut groups = BTreeMap::<String, Group>::new();
        for entry in entries {
            let (stem, _) = asset_parts(&entry);
            let preferred = selection.get(&stem).and_then(Option::as_ref);
            groups.entry(stem).or_default().add(entry, preferred);
        }
        // The Lightroom snapshot belongs to the explicit selection, not each file notification.
        let catalog = previous
            .filter(|_| !refresh)
            .map_or_else(|| Rc::new(Catalog::load(&root)), |old| old.catalog.clone());
        let mut album = Album {
            root,
            selection,
            catalog,
            watch,
            shots: HashMap::with_capacity(groups.len()),
            ids: HashMap::with_capacity(groups.len()),
            unread: BTreeSet::new(),
            hidden: HashMap::new(),
            thumbnails: VecDeque::new(),
            scanned: Instant::now(),
            dirty: None,
            locked: previous
                .filter(|_| !refresh)
                .map(|p| p.locked.clone())
                .unwrap_or_default(),
        };
        for (stem, group) in groups {
            let old = previous.and_then(|a| a.shots.get(&stem));
            if !refresh
                && group.jpeg.is_none()
                && let Some(raw) = &group.raw
                && previous.and_then(|a| a.hidden.get(&stem)) == Some(raw)
            {
                album.hidden.insert(stem, raw.clone());
                continue;
            }
            album.insert(stem, group, old, serial, refresh);
        }
        if let Some(old) = previous {
            for (id, rev, frame) in &old.thumbnails {
                if album.shot(*id).is_some_and(|s| s.image_rev == *rev) {
                    album.thumbnails.push_back((*id, *rev, frame.clone()));
                }
            }
        }
        album.root.check()?;
        Ok(album)
    }

    fn insert(
        &mut self,
        stem: String,
        mut group: Group,
        old: Option<&Shot>,
        serial: &mut u64,
        refresh: bool,
    ) {
        let preferred = self.selection.get(&stem).and_then(Option::as_ref);
        if preferred.is_some_and(|name| group.jpeg.as_ref().is_none_or(|j| key(j.name()) != *name))
        {
            return;
        }
        if group.ambiguous
            && let Some(raw) = group.raw.take()
        {
            self.hidden.insert(stem.clone(), raw);
        }
        // Keep the embedded view when a tethering tool has only created the final JPEG name.
        if let (Some(prior), Some(raw), Some(jpg)) = (old, &group.raw, &group.jpeg)
            && prior.raw.as_ref() == Some(raw)
            && &prior.image != jpg
            && !complete_jpeg(jpg).unwrap_or(false)
        {
            if preferred.is_some() {
                return;
            }
            group.jpeg = None;
        }
        let image = match group.jpeg {
            Some(jpg) => jpg,
            None => match &group.raw {
                Some(raw) if raw.size >= 40 => raw.clone(),
                Some(_) => {
                    self.hidden.insert(stem, group.raw.unwrap());
                    return;
                }
                None => return,
            },
        };
        let prior = old.filter(|s| {
            (group.raw.is_some() && group.raw == s.raw) || (s.raw.is_none() && s.image == image)
        });
        let same_image = prior.filter(|s| s.image == image);
        let same_raw = prior.filter(|s| s.raw == group.raw);
        let mut shot = Shot {
            id: prior.map_or_else(
                || {
                    *serial += 1;
                    *serial
                },
                |s| s.id,
            ),
            order: prior.map_or(image.modified, |s| s.order),
            image_rev: prior.map_or(0, |s| s.image_rev + u64::from(s.image != image)),
            view: same_image.and_then(|s| s.view.clone()),
            rating: Rating::default(),
            base: None,
            image,
            raw: group.raw,
            xmp: group.xmp,
        };
        if shot.raw.is_some() {
            shot.base = self.catalog.marks.get(&stem).copied();
            if !refresh && shot.base.is_none() {
                shot.base = same_raw.and_then(|s| s.base);
            }
        }
        if !refresh
            && let Some(prior) = same_raw.filter(|s| s.xmp == shot.xmp && s.image == shot.image)
        {
            shot.rating = prior.rating;
        } else if !shot.deferred() {
            shot.rating = shot.read_or_defer(&mut self.locked);
        }
        if shot.deferred() {
            self.unread.insert(shot.id);
        }
        self.ids.insert(shot.id, stem.clone());
        self.shots.insert(stem, shot);
    }

    fn shot(&self, id: u64) -> Option<&Shot> {
        self.shots.get(self.ids.get(&id)?)
    }

    pub fn needs_index(&self) -> bool {
        !self.unread.is_empty()
    }

    pub fn snapshot(&self, revision: u64) -> Snapshot {
        let mut shots: Vec<_> = self.shots.values().collect();
        shots.sort_unstable_by(|a, b| {
            a.order.cmp(&b.order).then_with(|| {
                a.raw
                    .as_ref()
                    .unwrap_or(&a.image)
                    .name()
                    .cmp(b.raw.as_ref().unwrap_or(&b.image).name())
            })
        });
        Snapshot {
            folder: self.root.display(),
            revision,
            subset: !self.selection.is_empty(),
            unread_stars: self.needs_index(),
            raw_only: self.hidden.len(),
            catalog_warning: self.catalog.warning.clone(),
            items: shots.into_iter().map(Shot::item).collect(),
        }
    }

    pub fn rate(
        &mut self,
        id: u64,
        expected: Rating,
        mark: Rating,
        revision: &mut u64,
    ) -> io::Result<()> {
        let shot = self
            .ids
            .get(&id)
            .and_then(|stem| self.shots.get_mut(stem))
            .ok_or_else(|| invalid("Кадр больше не входит в выборку"))?;
        if self.unread.contains(&id) {
            shot.rating = shot.read_mark()?;
            self.unread.remove(&id);
            *revision += 1;
        }
        let result = shot.rate(&self.root, expected, mark);
        if result.is_ok() {
            *revision += 1;
        } else {
            self.dirty = Some(Instant::now() - Duration::from_secs(1));
        }
        result
    }

    pub fn frame(
        &mut self,
        decoder: &Decoder,
        id: u64,
        edge: u32,
        revision: &mut u64,
        request: &mut super::Request<'_>,
    ) -> io::Result<Frame> {
        let stem = self
            .ids
            .get(&id)
            .ok_or_else(|| invalid("Кадр больше не входит в выборку"))?;
        let shot = self.shots.get_mut(stem).unwrap();
        let _dir = self.root.lock()?;
        let mut file = shot.image.open()?;
        let cached = self
            .thumbnails
            .iter()
            .position(|(key, rev, _)| *key == id && *rev == shot.image_rev);
        if edge == THUMB_EDGE
            && let Some(i) = cached
        {
            let hit = self.thumbnails.remove(i).unwrap();
            let frame = hit.2.clone();
            self.thumbnails.push_back(hit);
            super::check(request)?;
            return Ok(frame);
        }
        if shot.view.is_none() {
            let embedded = shot.embedded();
            shot.view = View::find(&file, embedded)?;
            // The folder can already contain a partially written companion on first open.
            if !embedded
                && shot.view.is_none()
                && self.selection.get(stem).and_then(Option::as_ref).is_none()
                && let Some(raw) = &shot.raw
                && !complete_jpeg(&shot.image)?
            {
                let fallback = raw.open()?;
                if let Some(view) = View::find(&fallback, true)? {
                    file = fallback;
                    shot.view = Some(view);
                    shot.image = raw.clone();
                    shot.image_rev += 1;
                    *revision += 1;
                }
            }
            if embedded && shot.view.is_none() {
                let shot = self.shots.remove(stem).unwrap();
                self.hidden.insert(stem.clone(), shot.image);
                self.ids.remove(&id);
                self.unread.remove(&id);
                *revision += 1;
                return Err(invalid("В ARW нет поддерживаемого превью"));
            }
        }
        if self.unread.contains(&id) {
            let mark = metadata::camera_stars(&file)?;
            shot.base = Some(mark);
            shot.rating = mark;
            self.unread.remove(&id);
            if shot.rating != Rating::default() || self.unread.is_empty() {
                *revision += 1;
            }
        }
        let view = shot
            .view
            .as_ref()
            .ok_or_else(|| invalid("JPEG недоступен или ещё записывается"))?;
        super::check(request)?;
        // The worker displays a fit first, then requests the visible filmstrip. Reuse
        // those pixels instead of decoding the same camera JPEG a second time.
        let (frame, thumb) = decoder.decode(&file, view, edge, cached.is_none(), request)?;
        super::check(request)?;
        if let Some(thumb) = thumb.or_else(|| (edge == THUMB_EDGE).then(|| frame.clone())) {
            if self.thumbnails.len() >= 24 {
                self.thumbnails.pop_front();
            }
            self.thumbnails.push_back((id, shot.image_rev, thumb));
        }
        Ok(frame)
    }

    fn changed(&mut self, name: &str, revision: &mut u64) {
        let Some((stem, ext)) = name_parts(name) else {
            return;
        };
        let stem = key(stem);
        if !self.selection.is_empty() && !self.selection.contains_key(&stem) {
            return;
        }
        let current = self.shots.get_mut(&stem);
        if ext == "XMP" {
            if let Some(shot) = current {
                let xmp = shot.sidecar();
                if let Ok(asset) = Asset::read(&xmp) {
                    if shot.xmp != asset || shot.rating == Rating::PROTECTED {
                        shot.xmp = asset;
                        let mark = shot.read_or_defer(&mut self.locked);
                        let was_unread = self.unread.remove(&shot.id);
                        if mark != shot.rating || (was_unread && self.unread.is_empty()) {
                            shot.rating = mark;
                            *revision += 1;
                        }
                    }
                } else {
                    self.dirty.get_or_insert_with(Instant::now);
                }
            }
            return;
        }
        // Our own complete captures have already updated the relevant pair in memory.
        if let Some(shot) = current {
            let shown = if ext == "ARW" {
                shot.raw.as_ref()
            } else {
                Some(&shot.image)
            };
            if let Some(saved) = shown
                && saved.name() == name
                && Asset::read(&saved.path).ok().flatten().as_ref() == Some(saved)
            {
                return;
            }
        }
        self.dirty.get_or_insert_with(Instant::now);
    }

    pub fn poll(
        &mut self,
        index_stars: bool,
        serial: &mut u64,
        revision: &mut u64,
    ) -> io::Result<()> {
        self.root.check()?;
        let mut rescan = false;
        match &mut self.watch {
            Some(watch) => match watch.changes() {
                Ok(Changes::Idle) => (),
                Ok(Changes::Names(names)) => {
                    for name in names {
                        self.changed(&name, revision);
                    }
                }
                Ok(Changes::Overflow) => rescan = true,
                Err(_) => {
                    self.watch = None;
                    rescan = true;
                }
            },
            None => rescan = self.scanned.elapsed() > Duration::from_secs(2),
        }
        if rescan
            || self
                .dirty
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(150))
        {
            let next = Self::open(
                self.root.clone(),
                self.selection.clone(),
                Some(self),
                serial,
                false,
            )?;
            if self.hidden != next.hidden
                || self.ids != next.ids
                || self.unread != next.unread
                || self.catalog.warning != next.catalog.warning
                || self.shots.iter().any(|(stem, shot)| {
                    next.shots.get(stem).is_none_or(|new| {
                        shot.image_rev != new.image_rev
                            || shot.rating != new.rating
                            || shot.raw != new.raw
                    })
                })
            {
                *revision += 1;
            }
            *self = next;
        }
        // An editor can close a write handle without sending a change notification.
        // Retry each sharing error once, without re-listing or polling the folder.
        for _ in 0..4 {
            let Some(&(since, id)) = self.locked.front() else {
                break;
            };
            if since.elapsed() < Duration::from_millis(750) {
                break;
            }
            self.locked.pop_front();
            if let Some(shot) = self.ids.get(&id).and_then(|key| self.shots.get_mut(key))
                && shot.rating == Rating::PROTECTED
                && let Ok(mark) = shot.read_mark()
            {
                shot.rating = mark;
                *revision += 1;
            }
        }
        if index_stars && self.needs_index() {
            let start = Instant::now();
            let mut changed = false;
            for _ in 0..64 {
                let Some(&id) = self.unread.first() else {
                    break;
                };
                let shot = self.shots.get_mut(&self.ids[&id]).unwrap();
                let mark = match shot.read_mark() {
                    Ok(mark) => mark,
                    Err(e) => {
                        self.dirty = Some(Instant::now() - Duration::from_secs(1));
                        return Err(e);
                    }
                };
                changed |= shot.rating != mark;
                shot.rating = mark;
                self.unread.remove(&id);
                if start.elapsed() >= Duration::from_millis(25) {
                    break;
                }
            }
            if changed || self.unread.is_empty() {
                *revision += 1;
            }
        }
        Ok(())
    }

    pub fn captured(&mut self, saved: Asset, companion: Option<Asset>, serial: &mut u64) -> bool {
        let (stem, _) = asset_parts(&saved);
        if !self.selection.is_empty() {
            if companion.is_some() && !self.selection.contains_key(&stem) {
                return false;
            }
            self.selection.insert(stem.clone(), None);
        }
        let mut group = Group {
            xmp: Asset::read(&saved.path.with_extension("xmp"))
                .ok()
                .flatten(),
            ..Default::default()
        };
        group.add(saved, None);
        if let Some(file) = companion {
            group.add(file, None);
        }
        self.hidden.remove(&stem);
        let old = self.shots.remove(&stem);
        if let Some(prior) = &old {
            self.ids.remove(&prior.id);
            self.unread.remove(&prior.id);
        }
        self.insert(stem, group, old.as_ref(), serial, false);
        true
    }
}
