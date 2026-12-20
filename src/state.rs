//! Application state shared by the UI builder, event handlers and platform
//! probes. Pure data + deterministic state transitions, no windowing types so
//! it can be unit-tested headlessly.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use crate::fs::places::Place;
use crate::fs::scan::ScanOutcome;
use crate::fs::{Entry, EntryKind, ScanError, SortColumn, SortSpec, sanitize_os_str};
use crate::icons::IconId;
use crate::ops::engine::ConflictPrompt;
use crate::ops::{JobProgress, OperationReceipt, TrashEntry};
use crate::theme::Theme;

/// Compact list row height (logical px) shared by the UI builder and the
/// event handler for scroll math.
pub const ROW_HEIGHT: f32 = 36.0;
/// Minimum grid card width used to choose adaptive column counts.
pub const GRID_MIN_CELL_W: f32 = 170.0;
/// Horizontal gap between grid cards.
pub const GRID_GAP: f32 = 16.0;
/// Vertical grid row pitch (card + gap).
pub const GRID_ROW_HEIGHT: f32 = 166.0;
/// Height of one grid card (icon + up to two name lines).
pub const GRID_CARD_H: f32 = 158.0;
pub const MIN_WINDOW_W: f64 = 560.0;
pub const MIN_WINDOW_H: f64 = 600.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ViewMode {
    List,
    Grid,
}

impl ViewMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ViewMode::List => "list",
            ViewMode::Grid => "grid",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "list" => Some(ViewMode::List),
            "grid" => Some(ViewMode::Grid),
            _ => None,
        }
    }
}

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
    Forward,
    Up,
    Refresh,
    RailToggle,
    InspectorToggle,
    ViewList,
    ViewGrid,
    HiddenToggle,
    EditPath,
    RailCollapse,
    InspectorCollapse,
    Crumb(usize),
    Sort(SortColumn),
    RailItem(usize),
    /// Visible position (after hidden-file filtering) in the current view.
    Item(usize),
    ScrollbarTrack,
    CloseOverlays,
    MenuItem(usize),
    CloseMenu,
    OpsToggle,
    OpsClose,
    OpsCancel(u64),
    DialogButton(usize),
    DialogField,
    DialogApplyAll,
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

/// Aggregate metadata for the current selection (cached so large Ctrl+A
/// selections never cost O(n) inside the frame builder).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SelectionSummary {
    pub count: usize,
    pub directories: usize,
    pub files: usize,
    pub symlinks: usize,
    pub others: usize,
    /// Sum of known byte lengths of regular files in the selection.
    pub file_bytes: u64,
    /// Regular files (or other files) whose metadata was unavailable.
    pub unknown_files: usize,
}

impl SelectionSummary {
    pub fn accumulate(&mut self, entry: &Entry) {
        self.count += 1;
        match entry.kind {
            EntryKind::Directory => self.directories += 1,
            EntryKind::Symlink => self.symlinks += 1,
            EntryKind::File => {
                self.files += 1;
                match entry.meta {
                    Some(meta) => self.file_bytes = self.file_bytes.saturating_add(meta.len),
                    None => self.unknown_files += 1,
                }
            }
            EntryKind::Other | EntryKind::Unknown => {
                self.others += 1;
                if entry.meta.is_none() {
                    self.unknown_files += 1;
                }
            }
        }
    }
}

fn is_hidden_name(name: &OsStr) -> bool {
    name.as_bytes().first() == Some(&b'.')
}

#[derive(Debug)]
pub struct DirState {
    pub path: PathBuf,
    pub generation: u64,
    /// All scanned entries in display sort order (including hidden entries).
    pub entries: Vec<Entry>,
    /// Indices into `entries` for entries visible under `show_hidden`,
    /// preserving display order.
    pub visible: Vec<u32>,
    pub show_hidden: bool,
    pub hidden_count: usize,
    pub status: DirStatus,
    /// Non-fatal error that stopped iteration after some entries arrived.
    pub partial_error: Option<ScanError>,
    pub dir_meta: Option<crate::fs::EntryMeta>,
    pub sort: SortSpec,
    /// Raw filename identities of selected visible entries.
    pub selection: HashSet<OsString>,
    /// Primary (focus/Inspector) selected entry, raw filename identity.
    pub primary: Option<OsString>,
    /// Range anchor for Shift-click / Shift-navigation, raw identity.
    pub anchor: Option<OsString>,
    /// Cached visible position of `primary` and `anchor`.
    pub primary_pos: Option<usize>,
    pub anchor_pos: Option<usize>,
    pub selection_summary: SelectionSummary,
    /// First visible display unit: item index in list view, grid row in grid
    /// view (scroll is row-aligned so no row is ever clipped).
    pub scroll_row: usize,
    /// Raw name to select when a scan completes (for example a dropped file).
    pub pending_select: Option<OsString>,
    /// Selection snapshot restored when a refresh scan completes.
    pub pending_selection: Option<(HashSet<OsString>, Option<OsString>, Option<OsString>)>,
    /// Revision of entry identity/order/filter; accessibility row actions
    /// encode this revision so stale actions are rejected.
    pub content_revision: u64,
}

impl DirState {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            generation: 0,
            entries: Vec::new(),
            visible: Vec::new(),
            show_hidden: false,
            hidden_count: 0,
            status: DirStatus::Loading,
            partial_error: None,
            dir_meta: None,
            sort: SortSpec::default(),
            selection: HashSet::new(),
            primary: None,
            anchor: None,
            primary_pos: None,
            anchor_pos: None,
            selection_summary: SelectionSummary::default(),
            scroll_row: 0,
            pending_select: None,
            pending_selection: None,
            content_revision: 1,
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

    pub fn visible_len(&self) -> usize {
        self.visible.len()
    }

    pub fn visible_entry(&self, pos: usize) -> Option<&Entry> {
        self.visible
            .get(pos)
            .and_then(|&idx| self.entries.get(idx as usize))
    }

    pub fn visible_pos_of_name(&self, name: &OsStr) -> Option<usize> {
        self.visible
            .iter()
            .position(|&idx| self.entries[idx as usize].name == name)
    }

    pub fn selected_count(&self) -> usize {
        self.selection.len()
    }

    pub fn is_selected(&self, name: &OsStr) -> bool {
        self.selection.contains(name)
    }

    pub fn is_primary(&self, name: &OsStr) -> bool {
        self.primary.as_deref() == Some(name)
    }

    /// Primary (last-clicked / focused) selected entry.
    pub fn selected_entry(&self) -> Option<&Entry> {
        let pos = self.primary_pos?;
        self.visible_entry(pos)
    }

    pub fn primary_visible_pos(&self) -> Option<usize> {
        self.primary_pos
    }

    fn recompute_summary(&mut self) {
        let mut summary = SelectionSummary::default();
        if !self.selection.is_empty() {
            for &idx in &self.visible {
                let entry = &self.entries[idx as usize];
                if self.selection.contains(&entry.name) {
                    summary.accumulate(entry);
                }
            }
        }
        self.selection_summary = summary;
    }

    fn sync_positions(&mut self) {
        self.primary_pos = None;
        self.anchor_pos = None;
        if self.primary.is_none() && self.anchor.is_none() {
            return;
        }
        for (pos, &idx) in self.visible.iter().enumerate() {
            let name = &self.entries[idx as usize].name;
            if self.primary_pos.is_none() && self.primary.as_ref() == Some(name) {
                self.primary_pos = Some(pos);
            }
            if self.anchor_pos.is_none() && self.anchor.as_ref() == Some(name) {
                self.anchor_pos = Some(pos);
            }
            if self.primary_pos.is_some() && self.anchor_pos.is_some() {
                break;
            }
        }
    }

    /// Drop selection identities that are no longer visible (vanished,
    /// hidden by the filter, or removed by a new scan) and repair primary and
    /// anchor pointers.
    fn reconcile_selection(&mut self) {
        if !self.selection.is_empty() {
            let mut kept = HashSet::with_capacity(self.selection.len());
            for &idx in &self.visible {
                let name = &self.entries[idx as usize].name;
                if self.selection.contains(name) {
                    kept.insert(name.clone());
                }
            }
            self.selection = kept;
        }
        if let Some(primary) = &self.primary
            && !self.selection.contains(primary)
        {
            self.primary = None;
        }
        if self.primary.is_none() && !self.selection.is_empty() {
            for &idx in &self.visible {
                let name = &self.entries[idx as usize].name;
                if self.selection.contains(name) {
                    self.primary = Some(name.clone());
                    break;
                }
            }
        }
        if let Some(anchor) = &self.anchor
            && !self.selection.contains(anchor)
        {
            self.anchor = None;
        }
        if self.anchor.is_none() {
            self.anchor = self.primary.clone();
        }
        self.sync_positions();
        self.recompute_summary();
    }

    fn rebuild_visible(&mut self) {
        let mut visible = Vec::with_capacity(self.entries.len());
        let mut hidden = 0usize;
        for (index, entry) in self.entries.iter().enumerate() {
            if !self.show_hidden && is_hidden_name(&entry.name) {
                hidden += 1;
            } else {
                visible.push(index as u32);
            }
        }
        self.visible = visible;
        self.hidden_count = hidden;
        self.content_revision = self.content_revision.wrapping_add(1);
        self.reconcile_selection();
    }

    /// Append a batch of entries during scanning. Existing visible indices do
    /// not change, so this avoids re-filtering 100k entries per batch.
    pub fn append_entries(&mut self, batch: Vec<Entry>) {
        let start = self.entries.len();
        self.entries.extend(batch);
        for (offset, entry) in self.entries[start..].iter().enumerate() {
            if !self.show_hidden && is_hidden_name(&entry.name) {
                self.hidden_count += 1;
            } else {
                self.visible.push((start + offset) as u32);
            }
        }
    }

    /// Apply a worker-computed permutation (`order[new_pos] = old_pos`) to all
    /// entries, rebuild the hidden filter and preserve raw selection
    /// identities. Runs in O(n) on the UI thread; sorting itself happens on the
    /// scan worker.
    pub fn apply_order(&mut self, order: Vec<u32>) {
        if order.len() == self.entries.len() {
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
        self.rebuild_visible();
    }

    pub fn set_show_hidden(&mut self, show_hidden: bool) -> bool {
        if self.show_hidden == show_hidden {
            return false;
        }
        self.show_hidden = show_hidden;
        self.rebuild_visible();
        true
    }

    pub fn select_single(&mut self, pos: Option<usize>) {
        self.selection.clear();
        self.primary = None;
        self.anchor = None;
        self.primary_pos = None;
        self.anchor_pos = None;
        if let Some(entry) = pos.and_then(|p| self.visible_entry(p)) {
            let name = entry.name.clone();
            self.selection.insert(name.clone());
            self.primary = Some(name.clone());
            self.anchor = Some(name);
            self.primary_pos = pos;
            self.anchor_pos = pos;
        }
        self.recompute_summary();
    }

    pub fn clear_selection(&mut self) {
        if self.selection.is_empty() && self.primary.is_none() && self.anchor.is_none() {
            return;
        }
        self.selection.clear();
        self.primary = None;
        self.anchor = None;
        self.primary_pos = None;
        self.anchor_pos = None;
        self.selection_summary = SelectionSummary::default();
    }

    pub fn toggle_select(&mut self, pos: usize) {
        let Some(entry) = self.visible_entry(pos) else {
            return;
        };
        let name = entry.name.clone();
        if self.selection.remove(&name) {
            if self.primary.as_ref() == Some(&name) {
                self.primary = None;
                self.primary_pos = None;
                for (p, &idx) in self.visible.iter().enumerate() {
                    let candidate = &self.entries[idx as usize].name;
                    if self.selection.contains(candidate) {
                        self.primary = Some(candidate.clone());
                        self.primary_pos = Some(p);
                        break;
                    }
                }
            }
            if self.anchor.as_ref() == Some(&name) {
                self.anchor = self.primary.clone();
            }
        } else {
            self.selection.insert(name.clone());
            self.primary = Some(name.clone());
            self.primary_pos = Some(pos);
            self.anchor = Some(name);
            self.anchor_pos = Some(pos);
        }
        if self.anchor.is_some() && self.anchor_pos.is_none() {
            self.anchor_pos = self
                .anchor
                .as_deref()
                .and_then(|a| self.visible_pos_of_name(a));
        }
        if self.primary_pos.is_none() {
            self.primary_pos = self
                .primary
                .as_deref()
                .and_then(|p| self.visible_pos_of_name(p));
        }
        self.recompute_summary();
    }

    pub fn extend_select_to(&mut self, pos: usize) {
        if self.visible_entry(pos).is_none() {
            return;
        }
        let anchor_pos = self.anchor_pos.or(self.primary_pos).or_else(|| {
            self.anchor
                .as_deref()
                .and_then(|a| self.visible_pos_of_name(a))
        });
        let Some(anchor_pos) = anchor_pos else {
            self.select_single(Some(pos));
            return;
        };
        let anchor_name = self.visible_entry(anchor_pos).map(|e| e.name.clone());
        let (lo, hi) = if anchor_pos <= pos {
            (anchor_pos, pos)
        } else {
            (pos, anchor_pos)
        };
        self.selection.clear();
        for p in lo..=hi {
            if let Some(entry) = self.visible_entry(p) {
                self.selection.insert(entry.name.clone());
            }
        }
        self.anchor = anchor_name;
        if self.anchor.is_none() {
            self.anchor = self.visible_entry(lo).map(|e| e.name.clone());
        }
        self.anchor_pos = Some(lo.min(hi));
        if let Some(entry) = self.visible_entry(pos) {
            self.primary = Some(entry.name.clone());
            self.primary_pos = Some(pos);
        }
        self.recompute_summary();
    }

    pub fn select_all_visible(&mut self) {
        self.selection.clear();
        if self.visible.is_empty() {
            self.primary = None;
            self.anchor = None;
            self.primary_pos = None;
            self.anchor_pos = None;
            self.selection_summary = SelectionSummary::default();
            return;
        }
        for &idx in &self.visible {
            self.selection
                .insert(self.entries[idx as usize].name.clone());
        }
        let keep_primary = self
            .primary
            .as_ref()
            .filter(|p| self.selection.contains(*p))
            .cloned();
        let keep_anchor = self
            .anchor
            .as_ref()
            .filter(|a| self.selection.contains(*a))
            .cloned();
        let fallback = self.visible_entry(0).map(|e| e.name.clone());
        self.primary = keep_primary.or_else(|| fallback.clone());
        self.anchor = keep_anchor.or(fallback);
        self.sync_positions();
        self.recompute_summary();
    }

    /// Restore a saved multi-selection after a refresh scan completes.
    pub fn restore_selection(
        &mut self,
        names: &HashSet<OsString>,
        primary: Option<&OsString>,
        anchor: Option<&OsString>,
    ) {
        // O(n) intersection with the visible set so refreshing a 100k-entry
        // folder with Select All never degrades to O(n²).
        let mut kept = HashSet::with_capacity(names.len().min(self.visible.len()));
        for &idx in &self.visible {
            let entry = &self.entries[idx as usize];
            if names.contains(&entry.name) {
                kept.insert(entry.name.clone());
            }
        }
        self.selection = kept;
        self.primary = primary.filter(|p| self.selection.contains(*p)).cloned();
        self.anchor = anchor.filter(|a| self.selection.contains(*a)).cloned();
        self.reconcile_selection();
    }

    /// Reset entries for a refresh scan while remembering selection
    /// identities so they can be restored when the new listing completes.
    pub fn begin_refresh(&mut self) {
        let selection = std::mem::take(&mut self.selection);
        let primary = self.primary.take();
        let anchor = self.anchor.take();
        self.pending_selection = if selection.is_empty() {
            None
        } else {
            Some((selection, primary, anchor))
        };
        self.primary_pos = None;
        self.anchor_pos = None;
        self.selection_summary = SelectionSummary::default();
        self.entries.clear();
        self.visible.clear();
        self.hidden_count = 0;
        self.status = DirStatus::Loading;
        self.partial_error = None;
        self.dir_meta = None;
        self.scroll_row = 0;
        self.content_revision = self.content_revision.wrapping_add(1);
    }

    /// Complete a scan outcome into the state. Returns true when the state
    /// changed in a way that requires re-render.
    pub fn complete(&mut self, outcome: ScanOutcome) -> bool {
        if let Some(order) = outcome.order {
            self.apply_order(order);
        } else {
            self.rebuild_visible();
        }
        if let Some(fatal) = outcome.fatal {
            self.status = DirStatus::Failed(fatal);
            self.partial_error = None;
            self.entries.clear();
            self.visible.clear();
            self.hidden_count = 0;
            self.selection.clear();
            self.primary = None;
            self.anchor = None;
            self.primary_pos = None;
            self.anchor_pos = None;
            self.selection_summary = SelectionSummary::default();
            self.pending_selection = None;
            self.scroll_row = 0;
            self.content_revision = self.content_revision.wrapping_add(1);
            return true;
        }
        self.status = DirStatus::Loaded;
        self.partial_error = outcome.partial;
        if let Some((names, primary, anchor)) = self.pending_selection.take() {
            self.restore_selection(&names, primary.as_ref(), anchor.as_ref());
        }
        if let Some(pending) = self.pending_select.take()
            && let Some(pos) = self.visible_pos_of_name(&pending)
        {
            self.select_single(Some(pos));
        }
        true
    }

    pub fn display_row_count(&self, view: ViewMode, cols: usize) -> usize {
        match view {
            ViewMode::List => self.visible_len(),
            ViewMode::Grid => {
                let cols = cols.max(1);
                self.visible_len().div_ceil(cols)
            }
        }
    }

    /// Clamp scroll so `visible_rows` display rows exist.
    pub fn clamp_scroll(&mut self, view: ViewMode, cols: usize, visible_rows: usize) {
        let visible_rows = visible_rows.max(1);
        let units = self.display_row_count(view, cols);
        let max_first = units.saturating_sub(visible_rows);
        if self.scroll_row > max_first {
            self.scroll_row = max_first;
        }
    }

    /// Ensure visible position `pos` is inside the visible window.
    pub fn reveal_pos(&mut self, pos: usize, view: ViewMode, cols: usize, visible_rows: usize) {
        let cols = cols.max(1);
        let unit = match view {
            ViewMode::List => pos,
            ViewMode::Grid => pos / cols,
        };
        let visible_rows = visible_rows.max(1);
        if unit < self.scroll_row {
            self.scroll_row = unit;
        } else if unit >= self.scroll_row + visible_rows {
            self.scroll_row = unit + 1 - visible_rows;
        }
        self.clamp_scroll(view, cols, visible_rows);
    }

    pub fn reveal_primary(&mut self, view: ViewMode, cols: usize, visible_rows: usize) {
        if let Some(pos) = self.primary_pos {
            self.reveal_pos(pos, view, cols, visible_rows);
        }
    }
}

/// Move the primary selection by `delta` visible positions (view-aware deltas
/// are computed by the caller: ±1 for list/left/right, ±cols for grid up/down).
/// With `extend`, extends the contiguous range from the current anchor.
pub fn move_primary(
    dir: &mut DirState,
    delta: isize,
    extend: bool,
    view: ViewMode,
    cols: usize,
    visible_rows: usize,
) {
    let len = dir.visible_len();
    if len == 0 {
        dir.clear_selection();
        return;
    }
    let current = dir.primary_pos;
    let next = match current {
        None => {
            if delta >= 0 {
                0
            } else {
                len - 1
            }
        }
        Some(pos) => (pos as isize + delta).clamp(0, len as isize - 1) as usize,
    };
    if extend {
        dir.extend_select_to(next);
    } else {
        dir.select_single(Some(next));
    }
    dir.reveal_pos(next, view, cols, visible_rows);
}

/// Row-aligned scroll in display-row units (list rows or grid rows).
pub fn scroll_units(
    dir: &mut DirState,
    delta: isize,
    view: ViewMode,
    cols: usize,
    visible_rows: usize,
) {
    let visible_rows = visible_rows.max(1);
    let units = dir.display_row_count(view, cols);
    let max_first = units.saturating_sub(visible_rows);
    let next = (dir.scroll_row as isize + delta).clamp(0, max_first as isize) as usize;
    dir.scroll_row = next;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathEdit {
    pub text: String,
    /// Byte offset caret (always on a UTF-8 boundary).
    pub cursor: usize,
    pub select_all: bool,
    pub error: Option<String>,
    /// For non-UTF-8 directories: the exact original path plus the lossy text
    /// shown for editing. Submitting the unchanged text keeps the original
    /// raw bytes instead of writing the lossy conversion back to the scanner.
    original_raw: Option<(PathBuf, String)>,
}

impl PathEdit {
    pub fn new(text: String) -> Self {
        let cursor = text.len();
        Self {
            text,
            cursor,
            select_all: false,
            error: None,
            original_raw: None,
        }
    }

    /// Start editing an existing directory path. UTF-8 paths are shown
    /// verbatim; non-UTF-8 paths show a sanitized form and remain byte-safe
    /// when submitted unmodified.
    pub fn for_path(path: &Path) -> Self {
        let raw = path.as_os_str().as_bytes().to_vec();
        match std::str::from_utf8(&raw) {
            Ok(text) => Self::new(text.to_string()),
            Err(_) => {
                let display = sanitize_os_str(path.as_os_str());
                let mut edit = Self::new(display.clone());
                edit.original_raw = Some((path.to_path_buf(), display));
                edit
            }
        }
    }

    fn prev_boundary(&self, index: usize) -> usize {
        self.text[..index.min(self.text.len())]
            .char_indices()
            .last()
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn next_boundary(&self, index: usize) -> usize {
        let index = index.min(self.text.len());
        if index >= self.text.len() {
            return self.text.len();
        }
        self.text[index..]
            .char_indices()
            .nth(1)
            .map(|(i, _)| index + i)
            .unwrap_or(self.text.len())
    }

    fn clear_all(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.select_all = false;
        self.error = None;
    }

    pub fn insert(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.select_all {
            self.text.clear();
            self.cursor = 0;
            self.select_all = false;
        }
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
        self.error = None;
    }

    pub fn backspace(&mut self) {
        if self.select_all {
            self.clear_all();
            return;
        }
        if self.cursor > 0 {
            let prev = self.prev_boundary(self.cursor);
            self.text.drain(prev..self.cursor);
            self.cursor = prev;
        }
        self.error = None;
    }

    pub fn delete(&mut self) {
        if self.select_all {
            self.clear_all();
            return;
        }
        if self.cursor < self.text.len() {
            let next = self.next_boundary(self.cursor);
            self.text.drain(self.cursor..next);
        }
        self.error = None;
    }

    pub fn left(&mut self) {
        if self.select_all {
            self.select_all = false;
            self.cursor = 0;
        } else {
            self.cursor = self.prev_boundary(self.cursor);
        }
    }

    pub fn right(&mut self) {
        if self.select_all {
            self.select_all = false;
            self.cursor = self.text.len();
        } else {
            self.cursor = self.next_boundary(self.cursor);
        }
    }

    pub fn home(&mut self) {
        self.select_all = false;
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.select_all = false;
        self.cursor = self.text.len();
    }

    pub fn select_all(&mut self) {
        self.select_all = true;
        self.cursor = self.text.len();
    }

    /// Resolve typed text to an absolute, lexically normalized path. Relative
    /// paths resolve against the current directory; `~` and `~/…` expand to
    /// home. Syntax errors keep the user in edit mode; missing/unreadable
    /// paths are handled by the background scan worker's error states.
    pub fn resolve(&self, home: &Path, current: &Path) -> Result<PathBuf, String> {
        if let Some((original, shown)) = &self.original_raw
            && *shown == self.text
        {
            return Ok(original.clone());
        }
        if self.text.is_empty() {
            return Err("Enter a folder path".to_string());
        }
        if self.text.contains('\0') {
            return Err("Path contains a NUL byte".to_string());
        }
        let expanded: PathBuf;
        let raw: &Path = if self.text == "~" {
            expanded = home.to_path_buf();
            &expanded
        } else if let Some(rest) = self.text.strip_prefix("~/") {
            expanded = home.join(rest);
            &expanded
        } else if self.text.starts_with('~') {
            return Err("Only ~ and ~/ expand to the home folder".to_string());
        } else {
            Path::new(&self.text)
        };
        let absolute = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            current.join(raw)
        };
        let normalized = lexical_normalize(&absolute);
        if normalized.as_os_str().is_empty() {
            return Err("Enter a folder path".to_string());
        }
        Ok(normalized)
    }
}

/// Resolve `.` and `..` lexically without touching the filesystem or
/// resolving symlinks.
pub fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                // `pop` returns false at the filesystem root, keeping `/`.
                let _ = out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from("/")
    } else {
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuTarget {
    Entry(OsString),
    Empty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    OpenFolder,
    CopyPath,
    CopyPaths,
    CopyFolderPath,
    Inspect,
    Refresh,
    ToggleHidden,
    SelectAll,
    ViewList,
    ViewGrid,
    NewFile,
    NewFolder,
    Cut,
    Copy,
    Paste,
    Rename,
    MoveToTrash,
    Restore,
}

#[derive(Debug, Clone)]
pub struct MenuItem {
    pub label: String,
    pub icon: IconId,
    pub action: MenuAction,
}

#[derive(Debug, Clone)]
pub struct ContextMenuState {
    pub target: MenuTarget,
    pub anchor: (f32, f32),
    pub items: Vec<MenuItem>,
    pub hovered: Option<usize>,
    /// Monotonic per-open revision encoded into accessibility menu item
    /// node ids so stale queued actions are rejected.
    pub revision: u64,
}

/// Build the context menu actions appropriate to a target. Only functional
/// actions are included; inapplicable ones are omitted entirely.
pub fn build_menu_items(state: &AppState, target: &MenuTarget) -> Vec<MenuItem> {
    let mut items = Vec::new();
    let in_trash = state.is_trash();
    match target {
        MenuTarget::Entry(name) => {
            let Some(entry) = state.dir.entries.iter().find(|e| &e.name == name) else {
                return items;
            };
            let visible = state.dir.visible_pos_of_name(name).is_some();
            if !visible {
                return items;
            }
            let multi = state.dir.selection.contains(name) && state.dir.selected_count() > 1;
            let count = if multi { state.dir.selected_count() } else { 1 };
            if in_trash {
                items.push(MenuItem {
                    label: if multi {
                        format!("Restore {count} items")
                    } else {
                        "Restore".to_string()
                    },
                    icon: IconId::Restore,
                    action: MenuAction::Restore,
                });
                items.push(MenuItem {
                    label: "Inspect".to_string(),
                    icon: IconId::Info,
                    action: MenuAction::Inspect,
                });
                items.push(MenuItem {
                    label: "Refresh".to_string(),
                    icon: IconId::Refresh,
                    action: MenuAction::Refresh,
                });
                return items;
            }
            if !multi && entry.kind == EntryKind::Directory {
                items.push(MenuItem {
                    label: "Open folder".to_string(),
                    icon: IconId::FolderLine,
                    action: MenuAction::OpenFolder,
                });
            }
            items.push(MenuItem {
                label: if multi {
                    format!("Cut {count} items")
                } else {
                    "Cut".to_string()
                },
                icon: IconId::Scissors,
                action: MenuAction::Cut,
            });
            items.push(MenuItem {
                label: if multi {
                    format!("Copy {count} items")
                } else {
                    "Copy".to_string()
                },
                icon: IconId::Copy,
                action: MenuAction::Copy,
            });
            if !multi {
                items.push(MenuItem {
                    label: "Rename…".to_string(),
                    icon: IconId::FilePlus,
                    action: MenuAction::Rename,
                });
            }
            items.push(MenuItem {
                label: if multi {
                    format!("Move {count} items to Trash")
                } else {
                    "Move to Trash".to_string()
                },
                icon: IconId::Trash,
                action: MenuAction::MoveToTrash,
            });
            items.push(MenuItem {
                label: "Inspect".to_string(),
                icon: IconId::Info,
                action: MenuAction::Inspect,
            });
            if multi {
                items.push(MenuItem {
                    label: format!("Copy {count} paths"),
                    icon: IconId::Copy,
                    action: MenuAction::CopyPaths,
                });
            } else {
                items.push(MenuItem {
                    label: "Copy path".to_string(),
                    icon: IconId::Copy,
                    action: MenuAction::CopyPath,
                });
            }
            items.push(MenuItem {
                label: "Refresh".to_string(),
                icon: IconId::Refresh,
                action: MenuAction::Refresh,
            });
        }
        MenuTarget::Empty => {
            if !in_trash {
                items.push(MenuItem {
                    label: "New File".to_string(),
                    icon: IconId::FilePlus,
                    action: MenuAction::NewFile,
                });
                items.push(MenuItem {
                    label: "New Folder".to_string(),
                    icon: IconId::FolderPlus,
                    action: MenuAction::NewFolder,
                });
                let paste_label = match &state.clipboard {
                    Some(clip) if clip.paths.len() > 1 => {
                        format!("Paste {} items", clip.paths.len())
                    }
                    Some(clip) if clip.cut => "Paste (move)".to_string(),
                    _ => "Paste".to_string(),
                };
                items.push(MenuItem {
                    label: paste_label,
                    icon: IconId::Clipboard,
                    action: MenuAction::Paste,
                });
            }
            items.push(MenuItem {
                label: "Refresh".to_string(),
                icon: IconId::Refresh,
                action: MenuAction::Refresh,
            });
            if state.dir.visible_len() > 0 {
                items.push(MenuItem {
                    label: "Select all".to_string(),
                    icon: IconId::Check,
                    action: MenuAction::SelectAll,
                });
            }
            if !in_trash {
                items.push(MenuItem {
                    label: "Copy folder path".to_string(),
                    icon: IconId::Copy,
                    action: MenuAction::CopyFolderPath,
                });
                items.push(MenuItem {
                    label: if state.show_hidden {
                        "Hide hidden files".to_string()
                    } else {
                        "Show hidden files".to_string()
                    },
                    icon: if state.show_hidden {
                        IconId::EyeOff
                    } else {
                        IconId::Eye
                    },
                    action: MenuAction::ToggleHidden,
                });
            }
            match state.view {
                ViewMode::List => items.push(MenuItem {
                    label: "Switch to grid view".to_string(),
                    icon: IconId::Grid,
                    action: MenuAction::ViewGrid,
                }),
                ViewMode::Grid => items.push(MenuItem {
                    label: "Switch to list view".to_string(),
                    icon: IconId::List,
                    action: MenuAction::ViewList,
                }),
            }
        }
    }
    items
}

/// Virtual Trash view path stored in navigation history. It is a relative
/// raw path that can never be a real absolute filesystem destination.
pub fn trash_view_path() -> PathBuf {
    PathBuf::from("\u{1}zet-files-trash")
}

pub fn is_trash_path(path: &Path) -> bool {
    path.as_os_str().as_bytes() == b"\x01zet-files-trash"
}

#[derive(Debug, Clone)]
pub enum DialogKind {
    NewFile {
        name: PathEdit,
    },
    NewFolder {
        name: PathEdit,
    },
    Rename {
        source: PathBuf,
        original: OsString,
        name: PathEdit,
        non_utf8: bool,
    },
}

#[derive(Debug, Clone)]
pub struct DialogState {
    pub kind: DialogKind,
    pub error: Option<String>,
    pub focus_button: usize,
}

#[derive(Debug, Clone)]
pub struct ConflictUi {
    pub prompt: ConflictPrompt,
    pub selected: usize,
    pub apply_all: bool,
}

#[derive(Debug, Clone, Default)]
pub struct TrashUiState {
    pub loading: bool,
    pub entries: Vec<TrashEntry>,
    pub error: Option<String>,
    pub request_id: u64,
}

#[derive(Debug, Clone, Default)]
pub struct FileClipboard {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}

#[derive(Debug, Clone, Default)]
pub struct OpsUiState {
    pub open: bool,
    pub active: Vec<JobProgress>,
    pub receipts: Vec<OperationReceipt>,
}

pub struct AppState {
    pub home: PathBuf,
    pub places: Vec<Place>,
    pub theme: Theme,
    pub dir: DirState,
    pub back: Vec<PathBuf>,
    pub forward: Vec<PathBuf>,
    pub view: ViewMode,
    pub show_hidden: bool,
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
    pub path_edit: Option<PathEdit>,
    pub menu: Option<ContextMenuState>,
    pub dialog: Option<DialogState>,
    pub conflict: Option<ConflictUi>,
    pub trash: TrashUiState,
    pub clipboard: Option<FileClipboard>,
    pub ops: OpsUiState,
    pub ops_request_seq: u64,
    menu_revision_seq: u64,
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
            forward: Vec::new(),
            view: ViewMode::List,
            show_hidden: false,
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
            path_edit: None,
            menu: None,
            dialog: None,
            conflict: None,
            trash: TrashUiState::default(),
            clipboard: None,
            ops: OpsUiState::default(),
            ops_request_seq: 0,
            menu_revision_seq: 0,
        }
    }

    pub fn next_menu_revision(&mut self) -> u64 {
        self.menu_revision_seq = self.menu_revision_seq.wrapping_add(1);
        self.menu_revision_seq
    }

    pub fn is_trash(&self) -> bool {
        is_trash_path(&self.dir.path)
    }

    pub fn trash_entry(&self, name: &OsStr) -> Option<&TrashEntry> {
        self.trash.entries.iter().find(|e| e.name == name)
    }

    pub fn display_entry_name(&self, entry: &Entry) -> String {
        if self.is_trash()
            && let Some(t) = self.trash_entry(&entry.name)
        {
            return t.display_name();
        }
        entry.display_name()
    }

    pub fn selected_trash_entries(&self) -> Vec<TrashEntry> {
        let mut out = Vec::new();
        if !self.is_trash() {
            return out;
        }
        for &idx in &self.dir.visible {
            let entry = &self.dir.entries[idx as usize];
            if self.dir.selection.contains(&entry.name)
                && let Some(trash) = self.trash_entry(&entry.name)
            {
                out.push(trash.clone());
            }
        }
        out
    }

    /// Rebuild the synthetic Trash directory from the last listing.
    pub fn populate_trash_dir(&mut self) {
        let generation = self.dir.generation.wrapping_add(1);
        let mut dir = DirState::new(trash_view_path());
        dir.generation = generation;
        dir.sort = self.dir.sort;
        dir.show_hidden = true;
        let mut entries = Vec::with_capacity(self.trash.entries.len());
        for t in &self.trash.entries {
            let kind = t.kind;
            entries.push(Entry {
                name: t.name.clone(),
                kind,
                meta: t.meta.map(|m| crate::fs::EntryMeta {
                    len: m.size,
                    modified: None,
                    mode: m.mode,
                }),
                kind_label: match kind {
                    EntryKind::Directory => "Trashed folder",
                    EntryKind::File => "Trashed file",
                    EntryKind::Symlink => "Trashed symlink",
                    _ => "Trashed item",
                },
                link_target: None,
            });
        }
        dir.append_entries(entries);
        if let Some(err) = &self.trash.error {
            dir.status = DirStatus::Failed(ScanError {
                kind: crate::fs::ScanErrorKind::Other,
                message: err.clone(),
            });
        } else if self.trash.loading {
            dir.status = DirStatus::Loading;
        } else {
            dir.complete(ScanOutcome {
                fatal: None,
                partial: None,
                order: None,
            });
        }
        dir.scroll_row = 0;
        self.dir = dir;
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

    /// Toggle hidden-file visibility and synchronize the directory filter.
    /// Selection is reconciled; returns true when the filter changed.
    pub fn set_show_hidden(&mut self, show: bool) -> bool {
        if self.show_hidden == show {
            return false;
        }
        self.show_hidden = show;
        self.dir.set_show_hidden(show);
        true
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
pub fn active_place_index(places: &[Place], dir: &Path) -> Option<usize> {
    places
        .iter()
        .enumerate()
        .filter(|(_, place)| dir == place.path || dir.starts_with(&place.path))
        .max_by_key(|(_, place)| place.path.as_os_str().len())
        .map(|(index, _)| index)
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
        dir.rebuild_visible();
        dir
    }

    #[test]
    fn hidden_files_filter_and_counts_are_accurate() {
        let mut dir = dir_with(vec![
            entry(".git", EntryKind::Directory, None),
            entry("a.txt", EntryKind::File, Some(1)),
            entry(".env", EntryKind::File, Some(2)),
            entry("b.txt", EntryKind::File, Some(3)),
        ]);
        assert_eq!(dir.visible_len(), 2, "dotfiles hidden by default");
        assert_eq!(dir.hidden_count, 2);
        assert_eq!(dir.visible_entry(0).unwrap().name, "a.txt");
        assert_eq!(dir.visible_entry(1).unwrap().name, "b.txt");
        dir.select_single(Some(0));
        assert_eq!(dir.selected_count(), 1);
        dir.select_all_visible();
        assert_eq!(dir.selected_count(), 2);
        assert!(dir.set_show_hidden(true));
        assert_eq!(dir.visible_len(), 4);
        assert_eq!(dir.hidden_count, 0);
        assert_eq!(
            dir.selected_count(),
            2,
            "selection kept when items become visible"
        );
        assert!(dir.set_show_hidden(false));
        assert_eq!(dir.selected_count(), 2, "selected visible items remain");
        // Selecting a hidden item then hiding drops it from the selection.
        dir.set_show_hidden(true);
        dir.select_single(dir.visible_pos_of_name(OsStr::new(".git")));
        assert_eq!(dir.selected_count(), 1);
        dir.set_show_hidden(false);
        assert_eq!(dir.selected_count(), 0);
        assert!(dir.primary_pos.is_none());
    }

    #[test]
    fn multi_selection_ctrl_shift_and_select_all() {
        let mut dir = dir_with(vec![
            entry("a", EntryKind::File, Some(10)),
            entry("b", EntryKind::Directory, None),
            entry("c", EntryKind::File, Some(30)),
            entry("d", EntryKind::Symlink, None),
            entry("e", EntryKind::File, None),
        ]);
        dir.select_single(Some(1));
        assert_eq!(dir.selected_count(), 1);
        assert_eq!(dir.primary_pos, Some(1));
        dir.toggle_select(3);
        assert_eq!(dir.selected_count(), 2);
        assert!(dir.is_selected(OsStr::new("b")));
        assert!(dir.is_selected(OsStr::new("d")));
        assert_eq!(dir.primary_pos, Some(3), "last toggled is primary");
        assert_eq!(dir.anchor_pos, Some(3), "ctrl-click moves the range anchor");
        dir.extend_select_to(4);
        assert!(dir.is_selected(OsStr::new("d")));
        assert!(dir.is_selected(OsStr::new("e")));
        assert_eq!(
            dir.selected_count(),
            2,
            "range from anchor d to e replaces selection"
        );
        dir.extend_select_to(2);
        assert_eq!(dir.selected_count(), 2, "range c..=d");
        assert!(dir.is_primary(OsStr::new("c")));
        assert!(dir.is_selected(OsStr::new("c")) && dir.is_selected(OsStr::new("d")));
        let summary = dir.selection_summary;
        assert_eq!(summary.count, 2);
        assert_eq!(summary.directories, 0);
        assert_eq!(summary.files, 1);
        assert_eq!(summary.symlinks, 1);
        assert_eq!(summary.file_bytes, 30);
        dir.select_all_visible();
        assert_eq!(dir.selected_count(), 5);
        assert_eq!(dir.selection_summary.files, 3);
        assert_eq!(dir.selection_summary.directories, 1);
        assert_eq!(dir.selection_summary.symlinks, 1);
        assert_eq!(dir.selection_summary.file_bytes, 40);
        assert_eq!(dir.selection_summary.unknown_files, 1);
        dir.toggle_select(1);
        assert_eq!(dir.selected_count(), 4);
        assert!(
            dir.selection.contains(OsStr::new("a")),
            "removing non-primary keeps others"
        );
        dir.clear_selection();
        assert_eq!(dir.selected_count(), 0);
        assert!(dir.primary_pos.is_none());
        assert_eq!(dir.selection_summary, SelectionSummary::default());
    }

    #[test]
    fn selection_uses_raw_identity_across_worker_order_changes() {
        let mut dir = dir_with(vec![
            entry("b.txt", EntryKind::File, Some(2)),
            entry("a.txt", EntryKind::File, Some(1)),
            entry("run", EntryKind::File, Some(9)),
        ]);
        dir.select_single(dir.visible_pos_of_name(OsStr::new("b.txt")));
        dir.toggle_select(dir.visible_pos_of_name(OsStr::new("run")).unwrap());
        // Worker-computed size-ascending permutation: a(1), b(2), run(9) -> indices [1,0,2]
        dir.apply_order(vec![1, 0, 2]);
        let names: Vec<String> = dir
            .visible
            .iter()
            .map(|&i| dir.entries[i as usize].display_name())
            .collect();
        assert_eq!(names, vec!["a.txt", "b.txt", "run"]);
        assert!(dir.is_selected(OsStr::new("b.txt")));
        assert!(dir.is_selected(OsStr::new("run")));
        assert_eq!(dir.selected_count(), 2);
        assert_eq!(
            dir.primary_pos,
            Some(2),
            "run remains primary at new position"
        );
        assert_eq!(dir.selected_entry().unwrap().name, "run");
    }

    #[test]
    fn completion_drops_disappeared_selection_and_resolves_pending() {
        let mut dir = dir_with(vec![
            entry("a", EntryKind::File, None),
            entry("b", EntryKind::File, None),
        ]);
        dir.select_single(Some(1));
        assert!(dir.is_selected(OsStr::new("b")));
        // "b" vanished before completion: one entry remains.
        dir.entries.pop();
        dir.apply_order(vec![0]);
        assert!(dir.selection.is_empty());
        assert!(dir.primary_pos.is_none());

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
        assert_eq!(dir.primary_pos, Some(1));
        assert_eq!(dir.selected_count(), 1);
    }

    #[test]
    fn fatal_error_state_clears_entries_and_selection() {
        let mut dir = dir_with(vec![entry("a", EntryKind::File, None)]);
        dir.select_single(Some(0));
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
        assert!(dir.visible.is_empty());
        assert!(dir.selection.is_empty());
        assert!(dir.primary_pos.is_none());
    }

    #[test]
    fn keyboard_navigation_and_reveal_in_list_and_grid() {
        let entries = (0..50)
            .map(|i| entry(&format!("f{i:02}"), EntryKind::File, Some(i)))
            .collect();
        let mut dir = dir_with(entries);
        move_primary(&mut dir, 1, false, ViewMode::List, 1, 10);
        assert_eq!(dir.primary_pos, Some(0));
        assert_eq!(dir.scroll_row, 0);
        move_primary(&mut dir, -1, false, ViewMode::List, 1, 10);
        assert_eq!(dir.primary_pos, Some(0), "clamped at top");
        for _ in 0..15 {
            move_primary(&mut dir, 1, false, ViewMode::List, 1, 10);
        }
        assert_eq!(dir.primary_pos, Some(15));
        assert_eq!(dir.scroll_row, 6, "keeps primary at bottom of window");
        scroll_units(&mut dir, 100, ViewMode::List, 1, 10);
        assert_eq!(dir.scroll_row, 40);
        scroll_units(&mut dir, -100, ViewMode::List, 1, 10);
        assert_eq!(dir.scroll_row, 0);

        // Grid: 4 columns, 3 visible grid rows (12 items). Down moves +4.
        dir.select_single(Some(0));
        dir.scroll_row = 0;
        move_primary(&mut dir, 4, false, ViewMode::Grid, 4, 3);
        assert_eq!(dir.primary_pos, Some(4));
        move_primary(&mut dir, 4, false, ViewMode::Grid, 4, 3);
        assert_eq!(dir.primary_pos, Some(8));
        assert_eq!(dir.scroll_row, 0);
        move_primary(&mut dir, 4, false, ViewMode::Grid, 4, 3);
        assert_eq!(dir.primary_pos, Some(12));
        assert_eq!(dir.scroll_row, 1, "grid row 3 revealed");
        move_primary(&mut dir, 4, false, ViewMode::Grid, 4, 3);
        move_primary(&mut dir, 4, false, ViewMode::Grid, 4, 3);
        assert_eq!(dir.primary_pos, Some(20));
        assert_eq!(dir.scroll_row, 3, "grid row 5 at bottom of 3-row window");
        // Shift extension in grid follows visible order.
        dir.select_single(Some(4));
        move_primary(&mut dir, 4, true, ViewMode::Grid, 4, 3);
        assert!(dir.is_selected(OsStr::new("f04")));
        assert!(dir.is_selected(OsStr::new("f08")));
        assert_eq!(dir.selected_count(), 5);
    }

    #[test]
    fn empty_directory_navigation_clears_selection() {
        let mut dir = dir_with(Vec::new());
        move_primary(&mut dir, 1, false, ViewMode::List, 1, 10);
        assert!(dir.primary_pos.is_none());
        assert!(dir.selection.is_empty());
    }

    #[test]
    fn path_edit_typing_resolution_and_lexical_normalization() {
        let home = Path::new("/home/tester");
        let current = Path::new("/home/tester/Documents");
        let edit = PathEdit::new("~/Projects/../Projects/zet-files/".to_string());
        assert_eq!(
            edit.resolve(home, current).unwrap(),
            PathBuf::from("/home/tester/Projects/zet-files")
        );
        assert_eq!(
            PathEdit::new("../Downloads".to_string())
                .resolve(home, current)
                .unwrap(),
            PathBuf::from("/home/tester/Downloads")
        );
        assert_eq!(
            PathEdit::new("sub/./deep/..".to_string())
                .resolve(home, current)
                .unwrap(),
            PathBuf::from("/home/tester/Documents/sub")
        );
        assert_eq!(
            PathEdit::new("/".to_string())
                .resolve(home, current)
                .unwrap(),
            PathBuf::from("/")
        );
        assert_eq!(
            PathEdit::new("/../../etc".to_string())
                .resolve(home, current)
                .unwrap(),
            PathBuf::from("/etc")
        );
        assert_eq!(
            PathEdit::new("/tmp/dir with spaces ".to_string())
                .resolve(home, current)
                .unwrap(),
            PathBuf::from("/tmp/dir with spaces ")
        );
        assert!(
            PathEdit::new("".to_string())
                .resolve(home, current)
                .is_err()
        );
        assert!(
            PathEdit::new("~other/x".to_string())
                .resolve(home, current)
                .is_err()
        );
        assert!(
            PathEdit::new("bad\0path".to_string())
                .resolve(home, current)
                .is_err()
        );

        let mut edit = PathEdit::new("abc".to_string());
        edit.select_all();
        edit.insert("~/x");
        assert_eq!(edit.text, "~/x");
        assert_eq!(edit.cursor, 3);
        edit.backspace();
        assert_eq!(edit.text, "~/");
        edit.home();
        edit.insert("Z");
        assert_eq!(edit.text, "Z~/");
        edit.delete();
        assert_eq!(edit.text, "Z/");
        edit.left();
        edit.insert("é");
        assert_eq!(edit.text, "éZ/");
        assert_eq!(edit.cursor, "é".len());
    }

    #[test]
    fn context_menu_items_are_target_specific_and_honest() {
        let home = PathBuf::from("/home/t");
        let places = vec![Place {
            id: crate::fs::places::PlaceId::Home,
            label: "Home".into(),
            path: home.clone(),
        }];
        let theme = Theme {
            palette: crate::theme::Palette::signature_dark(),
            origin: crate::theme::ThemeOrigin::Fallback {
                reason: "test".into(),
            },
        };
        let mut state = AppState::new(home.clone(), places, theme, home.clone());
        state.dir = dir_with(vec![
            entry("docs", EntryKind::Directory, None),
            entry("a.txt", EntryKind::File, Some(10)),
            entry(".hidden", EntryKind::File, Some(1)),
        ]);
        state.dir.path = home.clone();
        let file_target = MenuTarget::Entry(OsString::from("a.txt"));
        let actions: Vec<MenuAction> = build_menu_items(&state, &file_target)
            .iter()
            .map(|i| i.action)
            .collect();
        assert_eq!(
            actions,
            vec![
                MenuAction::Cut,
                MenuAction::Copy,
                MenuAction::Rename,
                MenuAction::MoveToTrash,
                MenuAction::Inspect,
                MenuAction::CopyPath,
                MenuAction::Refresh
            ]
        );
        let dir_target = MenuTarget::Entry(OsString::from("docs"));
        let actions: Vec<MenuAction> = build_menu_items(&state, &dir_target)
            .iter()
            .map(|i| i.action)
            .collect();
        assert_eq!(
            actions,
            vec![
                MenuAction::OpenFolder,
                MenuAction::Cut,
                MenuAction::Copy,
                MenuAction::Rename,
                MenuAction::MoveToTrash,
                MenuAction::Inspect,
                MenuAction::CopyPath,
                MenuAction::Refresh
            ]
        );
        let empty_actions: Vec<MenuAction> = build_menu_items(&state, &MenuTarget::Empty)
            .iter()
            .map(|i| i.action)
            .collect();
        assert_eq!(
            empty_actions,
            vec![
                MenuAction::NewFile,
                MenuAction::NewFolder,
                MenuAction::Paste,
                MenuAction::Refresh,
                MenuAction::SelectAll,
                MenuAction::CopyFolderPath,
                MenuAction::ToggleHidden,
                MenuAction::ViewGrid
            ]
        );
        // Multi-selection replaces single Copy path with Copy N paths.
        state.dir.select_all_visible();
        let actions: Vec<(MenuAction, String)> = build_menu_items(&state, &file_target)
            .into_iter()
            .map(|i| (i.action, i.label))
            .collect();
        assert!(
            actions
                .iter()
                .any(|(a, l)| *a == MenuAction::CopyPaths && l == "Copy 2 paths")
        );
        assert!(
            actions
                .iter()
                .any(|(a, l)| *a == MenuAction::Cut && l == "Cut 2 items")
        );
        assert!(
            actions
                .iter()
                .any(|(a, l)| *a == MenuAction::Copy && l == "Copy 2 items")
        );
        assert!(
            actions
                .iter()
                .any(|(a, l)| *a == MenuAction::MoveToTrash && l == "Move 2 items to Trash")
        );
        assert!(!actions.iter().any(|(a, _)| *a == MenuAction::CopyPath));
        assert!(!actions.iter().any(|(a, _)| *a == MenuAction::Rename));
        // Hidden entries are not valid menu targets while hidden.
        let hidden_target = MenuTarget::Entry(OsString::from(".hidden"));
        assert!(build_menu_items(&state, &hidden_target).is_empty());
        // Grid view swaps the view-switch entry and labels hidden toggle.
        state.view = ViewMode::Grid;
        state.set_show_hidden(true);
        let empty = build_menu_items(&state, &MenuTarget::Empty);
        assert!(empty.iter().any(|i| i.action == MenuAction::ViewList));
        assert!(
            empty
                .iter()
                .any(|i| i.action == MenuAction::ToggleHidden && i.label == "Hide hidden files")
        );
    }

    #[test]
    fn refresh_restores_multi_selection_identities() {
        let mut dir = dir_with(vec![
            entry("a", EntryKind::File, Some(1)),
            entry("b", EntryKind::File, Some(2)),
            entry("c", EntryKind::File, Some(3)),
        ]);
        dir.select_single(Some(0));
        dir.toggle_select(2);
        dir.begin_refresh();
        assert_eq!(dir.selected_count(), 0);
        assert!(dir.is_loading());
        dir.append_entries(vec![
            entry("c", EntryKind::File, Some(3)),
            entry("b", EntryKind::File, Some(2)),
            entry("a", EntryKind::File, Some(1)),
        ]);
        dir.complete(ScanOutcome {
            fatal: None,
            partial: None,
            order: Some(vec![2, 1, 0]),
        });
        assert_eq!(dir.selected_count(), 2);
        assert!(dir.is_selected(OsStr::new("a")));
        assert!(dir.is_selected(OsStr::new("c")));
        assert_eq!(
            dir.primary_pos,
            Some(2),
            "primary follows raw identity to new position"
        );
    }

    #[test]
    fn path_edit_preserves_non_utf8_path_when_unmodified() {
        use std::os::unix::ffi::OsStringExt;
        let raw = PathBuf::from(OsString::from_vec(b"/tmp/bad\xffdir".to_vec()));
        let mut edit = PathEdit::for_path(&raw);
        assert!(edit.text.contains("\\xff") || edit.text.contains("bad"));
        let home = Path::new("/home/tester");
        assert_eq!(
            edit.resolve(home, home).unwrap(),
            raw,
            "unchanged text keeps raw bytes"
        );
        edit.insert("x");
        let changed = edit.resolve(home, home).unwrap();
        assert_ne!(changed, raw, "edited text resolves as typed UTF-8 path");
    }

    #[test]
    fn selection_summary_tracks_multi_kinds_and_unknowns() {
        let mut dir = dir_with(vec![
            entry("dir", EntryKind::Directory, None),
            entry("f", EntryKind::File, Some(12)),
            entry("link", EntryKind::Symlink, None),
            entry("odd", EntryKind::Other, None),
        ]);
        dir.select_all_visible();
        let s = dir.selection_summary;
        assert_eq!(
            (s.count, s.directories, s.files, s.symlinks, s.others),
            (4, 1, 1, 1, 1)
        );
        assert_eq!(s.file_bytes, 12);
        assert_eq!(s.unknown_files, 1);
    }

    #[test]
    fn sort_spec_types_are_constructible() {
        let spec = SortSpec {
            column: SortColumn::Modified,
            descending: true,
        };
        assert_eq!(spec.column, SortColumn::Modified);
    }
}
