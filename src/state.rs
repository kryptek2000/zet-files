//! Application state shared by the UI builder, event handlers and platform
//! probes. Pure data + deterministic state transitions, no windowing types so
//! it can be unit-tested headlessly.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::time::Instant;

use crate::fs::places::Place;
use crate::fs::scan::ScanOutcome;
use crate::fs::{Entry, ScanError, SortSpec, compare_sort_keys};
use crate::theme::Theme;

/// Row height (logical px) shared by the UI builder and the event handler for
/// scroll math.
pub const ROW_HEIGHT: f32 = 42.0;
pub const MIN_WINDOW_W: f64 = 560.0;
pub const MIN_WINDOW_H: f64 = 600.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusRegion {
    List,
    Rail,
}

/// Interactive region under the pointer or a click target. Indices refer to
/// the layout snapshot that produced them; the layout is rebuilt whenever the
/// model changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Back,
    Up,
    Refresh,
    RailToggle,
    InspectorToggle,
    RailCollapse,
    InspectorCollapse,
    Crumb(usize),
    Sort(crate::fs::SortColumn),
    RailItem(usize),
    Row(usize),
    ScrollbarTrack,
    CloseOverlays,
}

#[derive(Debug, Clone)]
pub struct Transient {
    pub text: String,
    pub until: Instant,
}

#[derive(Debug, Clone)]
pub struct PendingDrag {
    pub name: OsString,
    pub start: (f32, f32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirStatus {
    Loading,
    Loaded,
    Failed(ScanError),
}

#[derive(Debug)]
pub struct DirState {
    pub path: PathBuf,
    pub generation: u64,
    pub entries: Vec<Entry>,
    pub status: DirStatus,
    /// Non-fatal error that stopped iteration after some entries arrived.
    pub partial_error: Option<ScanError>,
    pub dir_meta: Option<crate::fs::EntryMeta>,
    pub sort: SortSpec,
    /// Raw filename identity; never the escaped display string.
    pub selected: Option<OsString>,
    pub selected_index: Option<usize>,
    /// First visible row (scroll is row-aligned so no row is ever clipped).
    pub scroll_row: usize,
    pub pending_select: Option<OsString>,
}

impl DirState {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            generation: 0,
            entries: Vec::new(),
            status: DirStatus::Loading,
            partial_error: None,
            dir_meta: None,
            sort: SortSpec::default(),
            selected: None,
            selected_index: None,
            scroll_row: 0,
            pending_select: None,
        }
    }

    pub fn is_loading(&self) -> bool {
        self.status == DirStatus::Loading
    }

    pub fn error(&self) -> Option<&ScanError> {
        match &self.status {
            DirStatus::Failed(err) => Some(err),
            _ => None,
        }
    }

    pub fn selected_entry(&self) -> Option<&Entry> {
        let index = self.selected_index?;
        self.entries.get(index)
    }

    pub fn resolve_selection(&mut self) {
        self.selected_index = self
            .selected
            .as_ref()
            .and_then(|name| self.entries.iter().position(|entry| &entry.name == name));
    }

    pub fn select_index(&mut self, index: Option<usize>) {
        match index.and_then(|i| self.entries.get(i)) {
            Some(entry) => {
                self.selected = Some(entry.name.clone());
                self.selected_index = Some(index.unwrap_or(0));
            }
            None => {
                self.selected = None;
                self.selected_index = None;
            }
        }
    }

    /// Clamp scroll so `visible_rows` rows starting at `scroll_row` exist.
    pub fn clamp_scroll(&mut self, visible_rows: usize) {
        let visible_rows = visible_rows.max(1);
        let max_first = self.entries.len().saturating_sub(visible_rows);
        if self.scroll_row > max_first {
            self.scroll_row = max_first;
        }
    }

    /// Ensure the selected row is within the visible window.
    pub fn reveal_selection(&mut self, visible_rows: usize) {
        let Some(index) = self.selected_index else {
            return;
        };
        let visible_rows = visible_rows.max(1);
        if index < self.scroll_row {
            self.scroll_row = index;
        } else if index >= self.scroll_row + visible_rows {
            self.scroll_row = index + 1 - visible_rows;
        }
        self.clamp_scroll(visible_rows);
    }

    pub fn sort_in_place(&mut self, spec: SortSpec) {
        self.sort = spec;
        let keys: Vec<crate::fs::SortKey> = self.entries.iter().map(Into::into).collect();
        let mut index: Vec<usize> = (0..keys.len()).collect();
        index.sort_by(|&a, &b| compare_sort_keys(&keys[a], &keys[b], spec));
        let mut slots: Vec<Option<Entry>> = self.entries.drain(..).map(Some).collect();
        for i in index {
            if let Some(entry) = slots[i].take() {
                self.entries.push(entry);
            }
        }
        self.resolve_selection();
    }

    /// Apply the default name-ascending permutation computed by the scan
    /// worker, then re-apply the user's chosen sort if it differs.
    pub fn apply_worker_order(&mut self, order: Option<Vec<u32>>) {
        if let Some(order) = order
            && order.len() == self.entries.len()
        {
            let mut slots: Vec<Option<Entry>> = self.entries.drain(..).map(Some).collect();
            for index in order {
                if let Some(entry) = slots.get_mut(index as usize).and_then(Option::take) {
                    self.entries.push(entry);
                }
            }
            // Put back anything unexpected (defensive; lengths matched).
            for entry in slots.into_iter().flatten() {
                self.entries.push(entry);
            }
        }
        self.sort = SortSpec::default();
        self.resolve_selection();
        if self.selected.is_some() && self.selected_index.is_none() {
            self.selected = None;
        }
    }

    pub fn selected_or_pending_name(&self) -> Option<&OsStr> {
        self.selected.as_deref()
    }

    /// Complete a scan outcome into the state. Returns true when the state
    /// changed in a way that requires re-render.
    pub fn complete(&mut self, outcome: ScanOutcome) -> bool {
        let desired_sort = self.sort;
        if let Some(order) = outcome.order {
            self.apply_worker_order(Some(order));
            if desired_sort != self.sort {
                self.sort_in_place(desired_sort);
            }
        } else {
            self.resolve_selection();
        }
        if let Some(fatal) = outcome.fatal {
            self.status = DirStatus::Failed(fatal);
            self.partial_error = None;
            self.entries.clear();
            self.selected = None;
            self.selected_index = None;
            self.scroll_row = 0;
            return true;
        }
        self.status = DirStatus::Loaded;
        self.partial_error = outcome.partial;
        if self.selected_index.is_none() {
            self.selected = None;
        }
        if let Some(pending) = self.pending_select.take()
            && let Some(index) = self.entries.iter().position(|e| e.name == pending)
        {
            self.selected = Some(pending);
            self.selected_index = Some(index);
        }
        true
    }
}

pub struct AppState {
    pub home: PathBuf,
    pub places: Vec<Place>,
    pub theme: Theme,
    pub dir: DirState,
    pub back: Vec<PathBuf>,
    pub focus: FocusRegion,
    /// Index into `places` for keyboard cursor in the rail.
    pub rail_cursor: usize,
    pub rail_scroll: f32,
    /// User preference for the docked rail on wide windows.
    pub rail_docked: bool,
    /// Overlay drawer state used when the rail cannot dock.
    pub rail_overlay: bool,
    /// User preference for the docked inspector on wide windows.
    pub inspector_docked: bool,
    /// Overlay drawer state used when the inspector cannot dock.
    pub inspector_overlay: bool,
    pub viewport: (f32, f32),
    pub scale: f32,
    pub hover: Option<Target>,
    pub pointer: (f32, f32),
    pub transient: Option<Transient>,
    pub drag_pending: Option<PendingDrag>,
    pub dnd_hover: bool,
    pub window_focused: bool,
    pub last_click: Option<(Instant, Target)>,
}

impl AppState {
    pub fn new(home: PathBuf, places: Vec<Place>, theme: Theme, start: PathBuf) -> Self {
        let rail_cursor = places.iter().position(|p| p.path == start).unwrap_or(0);
        Self {
            home,
            places,
            theme,
            dir: DirState::new(start),
            back: Vec::new(),
            focus: FocusRegion::List,
            rail_cursor,
            rail_scroll: 0.0,
            rail_docked: true,
            rail_overlay: false,
            inspector_docked: true,
            inspector_overlay: false,
            viewport: (1280.0, 720.0),
            scale: 1.0,
            hover: None,
            pointer: (-1.0, -1.0),
            transient: None,
            drag_pending: None,
            dnd_hover: false,
            window_focused: true,
            last_click: None,
        }
    }

    pub fn rail_docked_at(&self, width: f32) -> bool {
        width >= crate::ui::RAIL_DOCK_MIN_WIDTH && self.rail_docked
    }

    pub fn inspector_docked_at(&self, width: f32) -> bool {
        width >= crate::ui::INSPECTOR_DOCK_MIN_WIDTH && self.inspector_docked
    }

    pub fn rail_overlay_at(&self, width: f32) -> bool {
        !self.rail_docked_at(width) && self.rail_overlay
    }

    pub fn inspector_overlay_at(&self, width: f32) -> bool {
        !self.inspector_docked_at(width) && self.inspector_overlay
    }

    /// The places rail is visible (docked or as an overlay drawer).
    pub fn rail_visible(&self) -> bool {
        let w = self.viewport.0;
        self.rail_docked_at(w) || self.rail_overlay_at(w)
    }

    pub fn inspector_visible(&self) -> bool {
        let w = self.viewport.0;
        self.inspector_docked_at(w) || self.inspector_overlay_at(w)
    }

    pub fn set_transient(
        &mut self,
        text: impl Into<String>,
        duration: std::time::Duration,
        now: Instant,
    ) {
        self.transient = Some(Transient {
            text: text.into(),
            until: now + duration,
        });
    }

    pub fn expire_transient(&mut self, now: Instant) -> bool {
        if let Some(t) = &self.transient
            && now >= t.until
        {
            self.transient = None;
            return true;
        }
        false
    }
}

/// The place highlighted for the current directory: the most specific
/// configured place that contains it (so `~/Documents/reports` highlights
/// Documents rather than Home). Falls back to None outside all places.
pub fn active_place_index(places: &[Place], dir: &std::path::Path) -> Option<usize> {
    places
        .iter()
        .enumerate()
        .filter(|(_, place)| dir == place.path || dir.starts_with(&place.path))
        .max_by_key(|(_, place)| place.path.as_os_str().len())
        .map(|(index, _)| index)
}

/// Pure selection math shared by keyboard navigation and tests.
pub fn move_selection(dir: &mut DirState, delta: isize, visible_rows: usize) {
    if dir.entries.is_empty() {
        dir.select_index(None);
        return;
    }
    let current = dir.selected_index;
    let next = match current {
        None => {
            if delta >= 0 {
                0
            } else {
                dir.entries.len() - 1
            }
        }
        Some(index) => {
            let target = index as isize + delta;
            target.clamp(0, dir.entries.len() as isize - 1) as usize
        }
    };
    dir.select_index(Some(next));
    dir.reveal_selection(visible_rows);
}

/// Row-aligned scroll by `delta` rows (positive scrolls toward the end).
pub fn scroll_rows(dir: &mut DirState, delta: isize, visible_rows: usize) {
    let visible_rows = visible_rows.max(1);
    let max_first = dir.entries.len().saturating_sub(visible_rows);
    let next = (dir.scroll_row as isize + delta).clamp(0, max_first as isize) as usize;
    dir.scroll_row = next;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::{EntryKind, EntryMeta};

    fn entry(name: &str, kind: EntryKind, size: Option<u64>) -> Entry {
        Entry {
            name: OsString::from(name),
            kind,
            meta: size.map(|len| EntryMeta {
                len,
                modified: None,
                mode: 0o644,
            }),
            kind_label: match kind {
                EntryKind::Directory => "Folder",
                _ => "File",
            },
            link_target: None,
        }
    }

    fn dir_with(entries: Vec<Entry>) -> DirState {
        let mut dir = DirState::new(PathBuf::from("/tmp/example"));
        dir.entries = entries;
        dir.status = DirStatus::Loaded;
        dir.generation = 1;
        dir
    }

    #[test]
    fn selection_uses_raw_identity_across_sorts() {
        let mut dir = dir_with(vec![
            entry("b.txt", EntryKind::File, Some(2)),
            entry("a.txt", EntryKind::File, Some(1)),
            entry("run", EntryKind::File, Some(9)),
        ]);
        dir.sort_in_place(SortSpec::default());
        let names: Vec<String> = dir.entries.iter().map(|e| e.display_name()).collect();
        assert_eq!(names, vec!["a.txt", "b.txt", "run"]);
        dir.select_index(Some(1));
        assert_eq!(dir.selected.as_deref(), Some(OsStr::new("b.txt")));
        dir.sort_in_place(SortSpec {
            column: crate::fs::SortColumn::Size,
            descending: true,
        });
        dir.resolve_selection();
        assert_eq!(dir.selected_index, Some(1), "same raw name still selected");
        assert_eq!(dir.selected_entry().unwrap().name, "b.txt");
    }

    #[test]
    fn worker_order_permutation_and_user_sort() {
        let mut dir = dir_with(vec![
            entry("zeta", EntryKind::File, Some(1)),
            entry("alpha", EntryKind::Directory, None),
            entry("beta", EntryKind::File, None),
        ]);
        dir.sort = SortSpec {
            column: crate::fs::SortColumn::Size,
            descending: true,
        };
        dir.complete(ScanOutcome {
            fatal: None,
            partial: None,
            order: Some(vec![1, 2, 0]),
        });
        // Default worker order gives dirs first then name; requested user sort
        // is re-applied after the permutation.
        let names: Vec<&str> = dir
            .entries
            .iter()
            .map(|e| e.name.to_str().unwrap())
            .collect();
        assert_eq!(names, vec!["alpha", "zeta", "beta"]);
    }

    #[test]
    fn completion_clears_disappeared_selection_and_resolves_pending() {
        let mut dir = dir_with(vec![
            entry("a", EntryKind::File, None),
            entry("b", EntryKind::File, None),
        ]);
        dir.selected = Some(OsString::from("gone"));
        dir.complete(ScanOutcome {
            fatal: None,
            partial: None,
            order: Some(vec![0, 1]),
        });
        assert!(dir.selected.is_none());
        assert!(dir.selected_index.is_none());

        let mut dir = dir_with(vec![
            entry("a", EntryKind::File, None),
            entry("b", EntryKind::File, None),
        ]);
        dir.pending_select = Some(OsString::from("b"));
        dir.complete(ScanOutcome {
            fatal: None,
            partial: None,
            order: Some(vec![0, 1]),
        });
        assert_eq!(dir.selected_index, Some(1));
    }

    #[test]
    fn fatal_error_state_clears_entries_and_selection() {
        let mut dir = dir_with(vec![entry("a", EntryKind::File, None)]);
        dir.select_index(Some(0));
        dir.complete(ScanOutcome {
            fatal: Some(ScanError {
                kind: crate::fs::ScanErrorKind::PermissionDenied,
                message: "Permission denied (os error 13)".into(),
            }),
            partial: None,
            order: None,
        });
        assert!(matches!(dir.status, DirStatus::Failed(_)));
        assert!(dir.entries.is_empty());
        assert!(dir.selected.is_none());
        assert!(dir.selected_index.is_none());
    }

    #[test]
    fn selection_moves_and_reveals_rows() {
        let entries = (0..50)
            .map(|i| entry(&format!("f{i:02}"), EntryKind::File, Some(i)))
            .collect();
        let mut dir = dir_with(entries);
        move_selection(&mut dir, 1, 10);
        assert_eq!(dir.selected_index, Some(0));
        assert_eq!(dir.scroll_row, 0);
        move_selection(&mut dir, -1, 10);
        assert_eq!(dir.selected_index, Some(0), "clamped at top");
        for _ in 0..15 {
            move_selection(&mut dir, 1, 10);
        }
        assert_eq!(dir.selected_index, Some(15));
        assert_eq!(dir.scroll_row, 6, "keeps selection at bottom of window");
        scroll_rows(&mut dir, 100, 10);
        assert_eq!(dir.scroll_row, 40);
        scroll_rows(&mut dir, -100, 10);
        assert_eq!(dir.scroll_row, 0);
    }

    #[test]
    fn empty_directory_navigation_clears_selection() {
        let mut dir = dir_with(Vec::new());
        move_selection(&mut dir, 1, 10);
        assert!(dir.selected_index.is_none());
    }
}
