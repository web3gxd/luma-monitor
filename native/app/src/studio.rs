//! Windows photo review. A selection identifies a completed decode, never a
//! requested file. Rapid arrows may coalesce, but P/X and stars cannot land
//! on an image that hasn't appeared yet.
use crate::{
    config::{Key, Preferences, REVIEW},
    paint::THUMB,
};
use luma_photo::{Item, Rating, Snapshot};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Enter,
    Leave,
    Live,
    Choose,
    Folder,
    Selection,
    Open(u64),
    Step(i32),
    Pick(i8),
    Stars(i8),
    Apply,
    Retry,
    Fit,
    One,
    Zoom(f32),
    Discard,
    ReloadConflicts,
    Cancel,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    Live,
    Video,
    Browse,
    Quit,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edit {
    pub expected: Rating,
    pub value: Rating,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pending {
    pub id: u64,
    pub rev: u64,
    pub ticket: u64,
    pub automatic: bool,
    pub full: bool,
}
#[derive(Default)]
pub struct Studio {
    pub active: bool,
    pub previous_full: bool,
    pub data: Snapshot,
    pub selected: Option<u64>,
    pub opening: Option<Pending>,
    pub queued: Option<u64>,
    // Keep the last strip in place while the decoder skips intermediate shots.
    scan_anchor: Option<usize>,
    pub original: [u32; 2],
    pub full: bool,
    pub filtered: Vec<u64>,
    index: BTreeMap<u64, usize>,
    pub edits: BTreeMap<u64, Edit>,
    pub thumbs: BTreeMap<u64, (u64, [u32; 2])>,
    pub next_after_save: Option<(u64, u64, u8)>,
    pub automatic: Option<Instant>,
    pub saving: bool,
    pub changing: bool,
    pub blocked: bool,
    pub offline: bool,
    pub after: Option<After>,
    pub ticket: u64,
}
impl Studio {
    pub fn item(&self, id: u64) -> Option<&Item> {
        self.index.get(&id).and_then(|i| self.data.items.get(*i))
    }
    pub fn current(&self) -> Option<&Item> {
        self.selected.and_then(|id| self.item(id))
    }
    pub fn mark(&self, it: &Item) -> Rating {
        self.edits
            .get(&it.id)
            .filter(|e| it.raw && e.expected == it.rating)
            .map_or(it.rating, |e| e.value)
    }
    pub fn conflict(&self, id: u64) -> bool {
        self.edits.get(&id).is_some_and(|e| {
            self.item(id)
                .is_none_or(|it| !it.raw || it.rating != e.expected)
        })
    }
    pub fn conflicts(&self) -> Vec<u64> {
        self.edits
            .keys()
            .copied()
            .filter(|id| self.conflict(*id))
            .collect()
    }
    pub fn ready(&self) -> bool {
        !self.data.folder.as_os_str().is_empty() && !self.offline && !self.changing
    }
    pub fn tether(&self) -> bool {
        self.active && self.ready() && !self.blocked
    }
    /// A resolution upgrade never changes the identity of the selected shot.
    /// A pending arrow, filter jump or replacement on disk does.
    pub fn navigating(&self) -> bool {
        self.scanning()
            || self.queued.is_some()
            || self.opening.is_some_and(|p| {
                self.current()
                    .is_none_or(|i| (i.id, i.image_rev) != (p.id, p.rev))
            })
    }
    pub fn can_edit(&self) -> bool {
        self.current()
            .is_some_and(|it| it.raw && it.rating.stars >= 0 && !self.conflict(it.id))
            && !self.saving
            && !self.changing
            && !self.offline
            && !self.navigating()
    }
    pub fn rebuild(&mut self, filter: u8) {
        self.filtered.clear();
        for it in &self.data.items {
            let m = self.mark(it);
            if match filter {
                1 => m.pick == 1,
                2 => m.pick == 0,
                3 => m.pick == -1,
                4 => m.stars >= 4,
                _ => true,
            } {
                self.filtered.push(it.id);
            }
        }
    }
    pub fn position(&self) -> Option<usize> {
        let id = self.selected?;
        self.filtered.iter().position(|v| *v == id)
    }
    pub fn scanning(&self) -> bool {
        self.scan_anchor.is_some()
    }
    pub fn neighbour(&self, delta: i32) -> Option<u64> {
        // Navigation follows the requested destination. The on-screen counter
        // and caption always describe the frame actually being presented.
        let id = self.queued.or(self.opening.map(|x| x.id)).or(self.selected);
        let index = match id.and_then(|id| self.filtered.iter().position(|v| *v == id)) {
            Some(i) => i.checked_add_signed(delta as isize)?,
            None if delta < 0 => self.filtered.len().checked_sub(1)?,
            None => 0,
        };
        self.filtered.get(index).copied()
    }
    pub fn step(&mut self, delta: i32, repeat: bool) -> Option<u64> {
        let target = self.neighbour(delta)?;
        if repeat && self.opening.is_some_and(|p| !p.automatic) {
            if self.scan_anchor.is_none() {
                self.scan_anchor = Some(self.position().unwrap_or(self.filtered.len()));
            }
            self.queued = Some(target);
            return None;
        }
        Some(target)
    }
    pub fn counter_width(&self) -> f32 {
        match self.filtered.len() {
            0..=999 => 60.,
            1000..=9999 => 74.,
            10000..=99999 => 87.,
            _ => 106.,
        }
    }
    pub fn strip_count(&self, width: f32) -> usize {
        (((width - 164. - self.counter_width()) / 68.).floor() as usize).clamp(1, 11)
    }
    pub fn window(&self, count: usize) -> &[u64] {
        let n = self.filtered.len();
        let start = self
            .scan_anchor
            .or_else(|| self.position())
            .unwrap_or(n)
            .saturating_sub(count / 2)
            .min(n.saturating_sub(count));
        &self.filtered[start..(start + count).min(n)]
    }
    pub fn thumb_key(id: u64) -> u64 {
        THUMB + id
    }
    pub fn update(&mut self, snapshot: Snapshot, prefs: &Preferences) -> Option<u64> {
        let old_max = self.index.keys().next_back().copied().unwrap_or(0);
        let fresh = snapshot
            .items
            .iter()
            .rfind(|it| it.id > old_max)
            .map(|it| it.id);
        self.index = snapshot
            .items
            .iter()
            .enumerate()
            .map(|(i, it)| (it.id, i))
            .collect();
        self.data = snapshot;
        self.thumbs.retain(|id, (rev, _)| {
            self.index
                .get(id)
                .is_some_and(|&i| self.data.items[i].image_rev == *rev)
        });
        self.rebuild(prefs.get(Key::Filter));
        self.queued = self.queued.filter(|id| self.filtered.contains(id));
        if self.queued.is_none() && self.opening.is_none() {
            self.scan_anchor = None;
        }
        fresh
    }
    pub fn edit(&mut self, p: &Preferences, apply: impl FnOnce(&mut Rating)) -> Option<u64> {
        if !self.can_edit() {
            return None;
        }
        self.automatic = None;
        let it = self.current()?;
        let id = it.id;
        let next = self.neighbour(1);
        let original = self.edits.get(&id).map_or(it.rating, |e| e.expected);
        let mut mark = self.mark(it);
        apply(&mut mark);
        if mark == original {
            self.edits.remove(&id);
        } else {
            self.edits.insert(
                id,
                Edit {
                    expected: original,
                    value: mark,
                },
            );
        }
        let filter = p.get(Key::Filter);
        self.rebuild(filter);
        if p.on(Key::Quick) && self.edits.contains_key(&id) {
            self.next_after_save = next.map(|target| (id, target, filter));
            None
        } else if p.on(Key::Quick) || p.on(Key::Advance) {
            next
        } else {
            None
        }
    }
    pub fn cancel_open(&mut self) {
        self.ticket = self.ticket.wrapping_add(1);
        self.opening = None;
        self.queued = None;
        self.scan_anchor = None;
        self.automatic = None;
        self.next_after_save = None;
    }
    pub fn restart_timer(&mut self, prefs: &Preferences, online: bool, now: Instant) {
        let seconds = REVIEW[prefs.index(Key::Duration)];
        self.automatic = (online && self.selected.is_some() && seconds > 0)
            .then(|| now + Duration::from_secs(seconds as u64));
    }
    pub fn finish_open(&mut self, id: u64) {
        self.opening = None;
        if self.queued.is_none() || self.queued == Some(id) {
            self.queued = None;
            self.scan_anchor = None;
        }
    }
    pub fn prepare(&mut self, id: u64, automatic: bool, full: bool) -> Option<Pending> {
        let rev = self.item(id)?.image_rev;
        let anchor = self
            .scan_anchor
            .filter(|_| self.queued == Some(id) && !automatic);
        self.cancel_open();
        self.scan_anchor = anchor;
        let pending = Pending {
            id,
            rev,
            ticket: self.ticket,
            automatic,
            full,
        };
        self.opening = Some(pending);
        Some(pending)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::{Action as A, Model, Selector},
        paint::fonts,
        ui,
        view::Screen,
    };
    fn album() -> Snapshot {
        Snapshot {
            folder: "test".into(),
            items: (1..=12)
                .map(|id| Item {
                    id,
                    raw: true,
                    image_rev: id,
                    embedded: false,
                    name: format!("{id}.JPG"),
                    rating: Rating::default(),
                })
                .collect(),
            ..Default::default()
        }
    }
    #[test]
    fn quick_selection_checks_destination() {
        let mut st = Studio::default();
        let mut p = Preferences::default();
        p.set(Key::Quick, 1);
        st.update(album(), &p);
        st.selected = Some(8);
        assert_eq!(st.window(5), &[6, 7, 8, 9, 10]);
        assert_eq!(st.neighbour(1), Some(9));
        st.edit(&p, |m| m.pick = 1);
        assert_eq!(st.next_after_save, Some((8, 9, 0)));
        let a = st.prepare(9, false, false).unwrap();
        assert_eq!(st.next_after_save, None);
        assert!(!st.can_edit());
        assert_eq!(st.neighbour(-1), Some(8));
        assert_eq!(st.neighbour(1), Some(10));
        assert_ne!(a, st.prepare(9, false, true).unwrap());
    }
    #[test]
    fn keep_expected_on_external_change() {
        let mut st = Studio::default();
        let p = Preferences::default();
        st.update(album(), &p);
        st.selected = Some(1);
        st.edit(&p, |m| m.stars = 5);
        let mut a = album();
        a.items[0].rating.stars = 3;
        st.update(a, &p);
        st.edit(&p, |m| m.pick = 1);
        let e = st.edits[&1];
        assert_eq!(e.expected, Rating::default());
        assert_eq!(e.value, Rating { stars: 5, pick: 0 });
        assert_eq!(st.conflicts(), vec![1]);
        assert_eq!(st.mark(st.current().unwrap()).stars, 3);
        assert!(!st.can_edit());
    }
    #[test]
    fn only_a_resolution_upgrade_may_accept_rapid_marks() {
        let p = Preferences::default();
        let mut st = Studio::default();
        st.update(album(), &p);
        st.selected = Some(3);
        st.prepare(3, false, true).unwrap();
        assert!(st.can_edit());
        st.edit(&p, |m| m.pick = 1);
        assert_eq!(st.edits[&3].value.pick, 1);
        let mut changed = album();
        changed.items[2].image_rev += 91;
        st.update(changed, &p);
        assert!(!st.can_edit());
        st.prepare(2, false, false).unwrap();
        assert!(!st.can_edit());
    }
    #[test]
    fn holding_an_arrow_queues_only_the_last_destination() {
        let mut st = Studio::default();
        st.update(album(), &Preferences::default());
        assert_eq!(st.window(4), &[9, 10, 11, 12]);
        st.selected = Some(1);
        let id = st.step(1, false).unwrap();
        let pending = st.prepare(id, false, false).unwrap();
        for direction in [1, 1, 1, 1, -1, -1, -1, 1] {
            assert_eq!(st.step(direction, true), None);
            assert_eq!(st.opening, Some(pending));
            assert!(!st.can_edit());
        }
        assert_eq!(st.queued, Some(4));
        assert_eq!(st.position(), Some(0));
        assert_eq!(st.neighbour(1), Some(5));
        assert!(st.scanning());
        st.cancel_open();
        assert!(st.queued.is_none() && !st.scanning());
    }
    #[test]
    fn scan_keeps_the_strip_inert_until_the_requested_photo_is_shown() {
        let screen = Screen::new([2880, 1920], 2.25, false, [0.; 4], vec![]);
        let mut m = Model::new(screen, Preferences::default());
        let mut fonts = fonts().unwrap();
        let can_click = |map: &ui::Map| {
            map.controls
                .iter()
                .any(|h| matches!(h.action, A::Photo(Action::Open(_))))
        };
        m.studio.active = true;
        m.studio.update(album(), &m.prefs);
        m.studio.selected = Some(6);
        m.studio.original = [6000, 4000];
        m.studio.prepare(7, false, false).unwrap();
        assert_eq!(m.studio.step(1, true), None);
        assert_eq!(m.studio.step(1, true), None);
        m.studio.finish_open(7);
        m.studio.selected = Some(7);
        assert_eq!(m.studio.position(), Some(6));
        assert_eq!(m.studio.window(3), &[5, 6, 7]);
        assert!(m.photo_scanning() && !m.meter().active());
        assert!(!m.layout().scope.is_positive());
        assert!(!can_click(&ui::scene(&m, &mut fonts, false).1));
        let id = m.studio.queued.unwrap();
        m.studio.prepare(id, false, false).unwrap();
        assert!(m.photo_scanning() && m.studio.queued.is_none());
        assert_eq!(m.studio.step(-1, true), None);
        assert_eq!(m.studio.step(1, true), None);
        m.studio.finish_open(id);
        m.studio.selected = Some(id);
        assert_eq!(m.studio.position(), Some(8));
        assert_eq!(m.studio.window(3), &[8, 9, 10]);
        assert!(m.studio.can_edit() && !m.photo_scanning());
        assert!(m.meter().active() && m.layout().scope.is_positive());
        assert!(can_click(&ui::scene(&m, &mut fonts, false).1));
    }
    #[test]
    fn quick_camera_controls_and_folder_hint_survive_compact_widths() {
        let mut fonts = fonts().unwrap();
        let screen = |w| Screen::new([w, 650], 1., false, [0.; 4], vec![]);
        let mut m = Model::new(screen(1280), Preferences::default());
        m.studio.active = true;
        m.studio.update(album(), &m.prefs);
        m.studio.selected = Some(6);
        m.studio.original = [6000, 4000];
        m.studio.data.folder = r"C:\Test\Album".into();
        m.camera.online = true;
        let params = ["shutter", "aperture", "iso", "wb", "ev"];
        for key in params {
            let mut field = luma_sony::Setting::default();
            field.choices.push(0);
            m.camera.status.settings.insert(key.into(), field);
        }
        for width in [865, 905, 906, 1024, 1110, 1111, 1280] {
            m.screen = screen(width);
            let (_, map) = ui::scene(&m, &mut fonts, false);
            let find = |a| map.controls.iter().find(|h| h.action == a);
            for key in params {
                let expected = match key {
                    "wb" => width > 905,
                    "ev" => width > 1110,
                    _ => true,
                };
                let hit = find(A::Select(Selector::Camera(key)));
                assert_eq!(hit.is_some(), expected, "{width} {key}");
                if let Some(h) = hit {
                    assert_eq!(map.over(h.rect.center()), Some(h.action.clone()));
                }
            }
            for (action, label) in [
                (Action::Choose, r"C:\Test\Album"),
                (Action::Open(6), "6.JPG"),
            ] {
                m.hover = Some(find(A::Photo(action)).unwrap().rect.center());
                let tip = ui::scene(&m, &mut fonts, true).1.tooltip;
                assert_eq!(tip.unwrap().1, label);
            }
        }
    }
    #[test]
    fn duration_can_restart_a_held_or_manual_photo_only_with_a_camera() {
        let mut st = Studio::default();
        let mut p = Preferences::default();
        let now = Instant::now();
        st.restart_timer(&p, true, now);
        assert!(st.automatic.is_none());
        st.selected = Some(1);
        for (setting, seconds) in [(6, 0), (2, 5), (0, 0), (3, 10)] {
            p.set(Key::Duration, setting);
            st.restart_timer(&p, true, now);
            let expected = (seconds > 0).then(|| now + Duration::from_secs(seconds));
            assert_eq!(st.automatic, expected);
        }
        st.restart_timer(&p, false, now);
        assert!(st.automatic.is_none());
    }
    #[test]
    fn disappearing_raw_preserves_other_edits() {
        let mut st = Studio::default();
        let p = Preferences::default();
        st.update(album(), &p);
        for id in [1, 2] {
            st.selected = Some(id);
            st.edit(&p, |mark| mark.pick = 1);
        }
        let mut book = album();
        book.items.remove(0);
        st.update(book, &p);
        assert_eq!(st.conflicts(), vec![1]);
        assert_eq!(st.mark(st.current().unwrap()).pick, 1);
    }
}
