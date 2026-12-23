//! Application state shared by the UI builder, event handlers and platform
//! probes. Pure data + deterministic state transitions, no windowing types so
//! it can be unit-tested headlessly.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use crate::fs::places::Place;
use crate::fs::properties::PropertiesData;
use crate::fs::scan::{ScanMessage, ScanOutcome};
use crate::fs::{Entry, EntryKind, ScanError, SortColumn, SortSpec, sanitize_os_str};
use crate::icons::IconId;
use crate::navigator::{NavigatorEvent, NavigatorMode, NavigatorResult};
use crate::ops::archive::{ArchiveEntry, ArchiveKind};
use crate::ops::engine::ConflictPrompt;
use crate::ops::{JobProgress, OperationEngine, OperationReceipt, OperationRequest, TrashEntry};
use crate::platform::apps::DesktopApp;
use crate::platform::devices::{DeviceActionKind, DeviceInfo};
use crate::preview::PreviewData;
use crate::scene::ImageTexture;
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
    Power(crate::power::PowerAction),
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
    SearchToggle,
    SearchField,
    Tab(usize),
    TabClose(usize),
    TabNew,
    Bookmark(usize),
    Recent(usize),
    Device(usize),
    PropertiesClose,
    OpenWithItem(usize),
    OpenWithButton(usize),
    OpenWithClose,
    ArchiveItem(usize),
    ArchiveButton(usize),
    ArchiveClose,
    CloseModal,
    CommanderDivider,
    PaneFocus(PaneSide),
    InactiveItem(usize),
    CommanderCopyOther,
    CommanderMoveOther,
    LensClose,
    LensZoomIn,
    LensZoomOut,
    LensPagePrev,
    LensPageNext,
    NavigatorClose,
    NavigatorField,
    NavigatorRootField,
    NavigatorModeToggle,
    NavigatorHiddenToggle,
    NavigatorItem(usize),
    PaletteClose,
    PaletteField,
    PaletteItem(usize),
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

#[derive(Debug, Clone)]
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
    /// Scroll row restored when the next scan completes (tab/session restore).
    pub pending_scroll_row: Option<usize>,
    /// Optional search-filter match set over existing entries. Filtering only
    /// narrows the authoritative directory entries; it never creates paths.
    pub search_filter: Option<HashSet<OsString>>,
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
            pending_scroll_row: None,
            search_filter: None,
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
            } else if self
                .search_filter
                .as_ref()
                .is_none_or(|matches| matches.contains(&entry.name))
            {
                visible.push(index as u32);
            }
        }
        self.visible = visible;
        self.hidden_count = hidden;
        self.content_revision = self.content_revision.wrapping_add(1);
        self.reconcile_selection();
    }

    /// Apply or clear a search-result filter over the already-loaded entries.
    /// Raw names are matched against the authoritative entries; no result
    /// entries are ever synthesized for filesystem operations.
    pub fn set_search_filter(&mut self, matches: Option<HashSet<OsString>>) -> bool {
        if self.search_filter == matches {
            return false;
        }
        self.search_filter = matches;
        self.rebuild_visible();
        true
    }

    /// Append a batch of entries during scanning. Existing visible indices do
    /// not change, so this avoids re-filtering 100k entries per batch.
    pub fn append_entries(&mut self, batch: Vec<Entry>) {
        let start = self.entries.len();
        self.entries.extend(batch);
        for (offset, entry) in self.entries[start..].iter().enumerate() {
            if !self.show_hidden && is_hidden_name(&entry.name) {
                self.hidden_count += 1;
            } else if self
                .search_filter
                .as_ref()
                .is_none_or(|matches| matches.contains(&entry.name))
            {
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
        if !selection.is_empty() {
            self.pending_selection = Some((selection, primary, anchor));
        }
        // Preserve the scroll position across the refresh scan and restore it
        // when the newer generation completes (clamped later to the new row
        // count by the UI).
        let prior_scroll = self.pending_scroll_row.unwrap_or(self.scroll_row);
        self.pending_scroll_row = Some(prior_scroll);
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
            self.pending_scroll_row = None;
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
            if self.selection.is_empty() {
                self.select_single(Some(pos));
            } else {
                // Preserve unaffected selections and make the operation target
                // the primary selected entry.
                self.selection.insert(pending.clone());
                self.primary = Some(pending.clone());
                self.primary_pos = Some(pos);
                if self.anchor.is_none() {
                    self.anchor = Some(pending);
                    self.anchor_pos = Some(pos);
                }
                self.recompute_summary();
            }
        }
        if let Some(scroll) = self.pending_scroll_row.take() {
            self.scroll_row = scroll;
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
    Bookmark(usize),
    Recent(usize),
    Device(usize),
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
    Open,
    OpenWith,
    Properties,
    BrowseArchive,
    LensPreview,
    CommanderToggle,
    CommanderCopyOther,
    CommanderMoveOther,
    SwitchPane,
    BatchRename,
    ComparePanes,
    FindDuplicates,
    AnalyzeStorage,
    SmartCollections,
    Recovery,
    InstantNavigator,
    InstantNavigatorContent,
    CommandPalette,
    AddBookmark,
    RemoveBookmark,
    RenameBookmark,
    BookmarkMoveUp,
    BookmarkMoveDown,
    RemoveRecent,
    DeviceMount,
    DeviceUnmount,
    DeviceEject,
    Search,
    NewTab,
    DuplicateTab,
    CloseTab,
    ReopenTab,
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
    fn item(label: impl AsRef<str>, icon: IconId, action: MenuAction) -> MenuItem {
        MenuItem {
            label: label.as_ref().to_string(),
            icon,
            action,
        }
    }
    match target {
        MenuTarget::Entry(name) => {
            let Some(entry) = state.dir.entries.iter().find(|e| &e.name == name) else {
                return items;
            };
            if state.dir.visible_pos_of_name(name).is_none() {
                return items;
            }
            let multi = state.dir.selection.contains(name) && state.dir.selected_count() > 1;
            let count = if multi { state.dir.selected_count() } else { 1 };
            if in_trash {
                let label = if multi {
                    format!("Restore {count} items")
                } else {
                    "Restore".to_string()
                };
                items.push(item(label, IconId::Restore, MenuAction::Restore));
                items.push(item("Inspect", IconId::Info, MenuAction::Inspect));
                items.push(item("Refresh", IconId::Refresh, MenuAction::Refresh));
                return items;
            }
            if !multi {
                if entry.kind == EntryKind::Directory {
                    items.push(item(
                        "Open folder",
                        IconId::FolderLine,
                        MenuAction::OpenFolder,
                    ));
                } else {
                    items.push(item("Open", IconId::File, MenuAction::Open));
                    items.push(item("Open With…", IconId::Layers, MenuAction::OpenWith));
                    items.push(item(
                        "Preview with ZET Lens",
                        IconId::Eye,
                        MenuAction::LensPreview,
                    ));
                    if crate::ops::archive::kind_from_extension(Path::new(&entry.name)).is_some() {
                        items.push(item(
                            "Browse archive…",
                            IconId::Layers,
                            MenuAction::BrowseArchive,
                        ));
                    }
                }
            }
            let cut_label = if multi {
                format!("Cut {count} items")
            } else {
                "Cut".to_string()
            };
            items.push(item(cut_label, IconId::Scissors, MenuAction::Cut));
            let copy_label = if multi {
                format!("Copy {count} items")
            } else {
                "Copy".to_string()
            };
            items.push(item(copy_label, IconId::Copy, MenuAction::Copy));
            if !multi {
                items.push(item("Rename…", IconId::FilePlus, MenuAction::Rename));
                if entry.kind == EntryKind::Directory {
                    items.push(item(
                        "Add folder to Bookmarks",
                        IconId::Star,
                        MenuAction::AddBookmark,
                    ));
                }
            }
            items.push(item(
                if multi {
                    format!("Batch rename {count} items…")
                } else {
                    "Batch rename…".to_string()
                },
                IconId::Layers,
                MenuAction::BatchRename,
            ));
            let trash_label = if multi {
                format!("Move {count} items to Trash")
            } else {
                "Move to Trash".to_string()
            };
            items.push(item(trash_label, IconId::Trash, MenuAction::MoveToTrash));
            if !multi {
                items.push(item("Properties…", IconId::Info, MenuAction::Properties));
            }
            items.push(item("Inspect", IconId::Info, MenuAction::Inspect));
            if multi {
                items.push(item(
                    format!("Copy {count} paths"),
                    IconId::Copy,
                    MenuAction::CopyPaths,
                ));
            } else {
                items.push(item("Copy path", IconId::Copy, MenuAction::CopyPath));
            }
            if state.commander.enabled && !in_trash {
                items.push(item(
                    if multi {
                        format!("Copy {count} items to other pane")
                    } else {
                        "Copy to other pane".to_string()
                    },
                    IconId::Copy,
                    MenuAction::CommanderCopyOther,
                ));
                items.push(item(
                    if multi {
                        format!("Move {count} items to other pane")
                    } else {
                        "Move to other pane".to_string()
                    },
                    IconId::ArrowRight,
                    MenuAction::CommanderMoveOther,
                ));
            }
            items.push(item("Refresh", IconId::Refresh, MenuAction::Refresh));
        }
        MenuTarget::Empty => {
            if !in_trash {
                items.push(item("New File", IconId::FilePlus, MenuAction::NewFile));
                items.push(item(
                    "New Folder",
                    IconId::FolderPlus,
                    MenuAction::NewFolder,
                ));
                let paste_label = match &state.clipboard {
                    Some(clip) if clip.paths.len() > 1 => {
                        format!("Paste {} items", clip.paths.len())
                    }
                    Some(clip) if clip.cut => "Paste (move)".to_string(),
                    _ => "Paste".to_string(),
                };
                items.push(item(&paste_label, IconId::Clipboard, MenuAction::Paste));
                items.push(item(
                    "Search this folder",
                    IconId::Search,
                    MenuAction::Search,
                ));
                items.push(item(
                    "Add this folder to Bookmarks",
                    IconId::Star,
                    MenuAction::AddBookmark,
                ));
                items.push(item(
                    "Find duplicate files…",
                    IconId::Copy,
                    MenuAction::FindDuplicates,
                ));
                items.push(item(
                    "Storage analysis…",
                    IconId::Layers,
                    MenuAction::AnalyzeStorage,
                ));
                items.push(item(
                    "Smart Collections…",
                    IconId::Star,
                    MenuAction::SmartCollections,
                ));
                if state.commander.enabled {
                    items.push(item(
                        "Compare Commander panes",
                        IconId::PanelRight,
                        MenuAction::ComparePanes,
                    ));
                }
                if !state.ops.receipts.is_empty() {
                    items.push(item("Recovery…", IconId::Restore, MenuAction::Recovery));
                }
            }
            items.push(item("Refresh", IconId::Refresh, MenuAction::Refresh));
            if state.dir.visible_len() > 0 {
                items.push(item("Select all", IconId::Check, MenuAction::SelectAll));
            }
            if !in_trash {
                items.push(item(
                    "Copy folder path",
                    IconId::Copy,
                    MenuAction::CopyFolderPath,
                ));
                items.push(item(
                    if state.show_hidden {
                        "Hide hidden files"
                    } else {
                        "Show hidden files"
                    },
                    if state.show_hidden {
                        IconId::EyeOff
                    } else {
                        IconId::Eye
                    },
                    MenuAction::ToggleHidden,
                ));
                items.push(item("New tab", IconId::Plus, MenuAction::NewTab));
                items.push(item(
                    "Duplicate tab",
                    IconId::Copy,
                    MenuAction::DuplicateTab,
                ));
                if !state.closed_tabs.is_empty() {
                    items.push(item(
                        "Reopen closed tab",
                        IconId::Restore,
                        MenuAction::ReopenTab,
                    ));
                }
                items.push(item(
                    if state.commander.enabled {
                        "Hide ZET Commander"
                    } else {
                        "Open ZET Commander"
                    },
                    IconId::PanelRight,
                    MenuAction::CommanderToggle,
                ));
            }
            items.push(item(
                "Instant Navigator…",
                IconId::Search,
                MenuAction::InstantNavigator,
            ));
            items.push(item(
                "Search names & content…",
                IconId::Search,
                MenuAction::InstantNavigatorContent,
            ));
            items.push(item(
                "Command Palette…",
                IconId::Activity,
                MenuAction::CommandPalette,
            ));
            match state.view {
                ViewMode::List => {
                    items.push(item(
                        "Switch to grid view",
                        IconId::Grid,
                        MenuAction::ViewGrid,
                    ));
                }
                ViewMode::Grid => {
                    items.push(item(
                        "Switch to list view",
                        IconId::List,
                        MenuAction::ViewList,
                    ));
                }
            }
        }
        MenuTarget::Bookmark(index) => {
            if state.bookmarks.list().get(*index).is_none() {
                return items;
            }
            items.push(item("Open bookmark", IconId::Star, MenuAction::Open));
            items.push(item(
                "Rename bookmark…",
                IconId::FilePlus,
                MenuAction::RenameBookmark,
            ));
            items.push(item(
                "Move bookmark up",
                IconId::ChevronUp,
                MenuAction::BookmarkMoveUp,
            ));
            items.push(item(
                "Move bookmark down",
                IconId::ChevronDown,
                MenuAction::BookmarkMoveDown,
            ));
            items.push(item(
                "Remove bookmark",
                IconId::X,
                MenuAction::RemoveBookmark,
            ));
        }
        MenuTarget::Recent(index) => {
            if state.recent.get(*index).is_none() {
                return items;
            }
            items.push(item(
                "Open recent location",
                IconId::FolderLine,
                MenuAction::Open,
            ));
            items.push(item(
                "Remove from recent",
                IconId::X,
                MenuAction::RemoveRecent,
            ));
        }
        MenuTarget::Device(index) => {
            let Some(device) = state.devices.devices.get(*index) else {
                return items;
            };
            if device.is_mounted {
                if device.mount_point.is_some() {
                    items.push(item(
                        "Open mount location",
                        IconId::FolderLine,
                        MenuAction::Open,
                    ));
                }
                items.push(item("Unmount", IconId::Drive, MenuAction::DeviceUnmount));
                if device.removable {
                    items.push(item("Eject", IconId::X, MenuAction::DeviceEject));
                }
            } else {
                items.push(item("Mount", IconId::Drive, MenuAction::DeviceMount));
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
    BookmarkName {
        id: u64,
        name: PathEdit,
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
    /// Job ids accepted synchronously by `OperationEngine::submit` and not
    /// yet finished. This includes jobs still queued before their first
    /// `JobUpdate`, so device ejection guards cannot miss them.
    pub submitted: HashSet<u64>,
}

impl OpsUiState {
    pub fn register_submitted(&mut self, job_id: u64) {
        self.submitted.insert(job_id);
    }

    pub fn finish_job(&mut self, job_id: u64) {
        self.active.retain(|job| job.job_id != job_id);
        self.submitted.remove(&job_id);
    }

    pub fn has_pending_jobs(&self) -> bool {
        !self.active.is_empty() || !self.submitted.is_empty()
    }
}

#[derive(Debug, Clone, Default)]
pub struct SearchUiState {
    pub active: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub request_id: u64,
    /// Number of raw-name matches from the last applied result.
    pub matches: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct DevicesUiState {
    pub devices: Vec<DeviceInfo>,
    pub loading: bool,
    pub request_id: u64,
    pub action_pending: Option<u64>,
    pub action_pending_kind: Option<DeviceActionKind>,
    pub error: Option<String>,
}

impl DevicesUiState {
    /// Reserve the single device action slot synchronously. Returns false if
    /// another action is already pending so callers fail closed.
    pub fn begin_action(&mut self, request_id: u64, kind: DeviceActionKind) -> bool {
        if self.action_pending.is_some() {
            return false;
        }
        self.action_pending = Some(request_id);
        self.action_pending_kind = Some(kind);
        true
    }

    /// Clear the pending slot only for the matching request id. Both success
    /// and failure device results use this same cleanup path.
    pub fn finish_action(&mut self, request_id: u64) -> bool {
        if self.action_pending == Some(request_id) {
            self.action_pending = None;
            self.action_pending_kind = None;
            true
        } else {
            false
        }
    }

    pub fn action_in_flight(&self) -> bool {
        self.action_pending.is_some()
    }

    pub fn unmount_or_eject_pending(&self) -> bool {
        self.action_pending.is_some()
            && matches!(
                self.action_pending_kind,
                Some(DeviceActionKind::Unmount | DeviceActionKind::Eject)
            )
    }
}

#[derive(Debug, Clone)]
pub struct OpenWithUi {
    pub path: PathBuf,
    pub request_id: u64,
    pub mime: Option<String>,
    pub apps: Vec<DesktopApp>,
    pub selected: usize,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PropertiesUi {
    pub path: PathBuf,
    pub request_id: u64,
    pub data: Option<PropertiesData>,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ArchiveUi {
    pub path: PathBuf,
    pub request_id: u64,
    pub destination: PathBuf,
    pub kind: Option<ArchiveKind>,
    pub entries: Vec<ArchiveEntry>,
    pub selected: HashSet<usize>,
    pub cursor: usize,
    pub scroll: usize,
    pub button_focus: Option<usize>,
    pub loading: bool,
    pub error: Option<String>,
}

/// Per-tab explorer state. The active tab is materialized into the canonical
/// `AppState.dir/back/forward/view/show_hidden` fields; inactive tabs retain
/// their own location, history, selection, scroll, view settings and query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabState {
    pub path: PathBuf,
    pub back: Vec<PathBuf>,
    pub forward: Vec<PathBuf>,
    pub view: ViewMode,
    pub show_hidden: bool,
    pub sort: SortSpec,
    pub selection: HashSet<OsString>,
    pub primary: Option<OsString>,
    pub anchor: Option<OsString>,
    pub scroll_row: usize,
    pub search_query: String,
}

impl TabState {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            back: Vec::new(),
            forward: Vec::new(),
            view: ViewMode::List,
            show_hidden: false,
            sort: SortSpec::default(),
            selection: HashSet::new(),
            primary: None,
            anchor: None,
            scroll_row: 0,
            search_query: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneSide {
    Left,
    Right,
}

impl PaneSide {
    pub fn other(self) -> Self {
        match self {
            PaneSide::Left => PaneSide::Right,
            PaneSide::Right => PaneSide::Left,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            PaneSide::Left => "Left",
            PaneSide::Right => "Right",
        }
    }
    pub fn index(self) -> usize {
        match self {
            PaneSide::Left => 0,
            PaneSide::Right => 1,
        }
    }
}

/// Full independent state of one Commander pane. The active pane is mirrored
/// into the canonical explorer fields on `AppState`; the other pane lives in
/// `CommanderState::inactive`.
#[derive(Debug, Clone)]
pub struct PaneState {
    pub dir: DirState,
    pub back: Vec<PathBuf>,
    pub forward: Vec<PathBuf>,
    pub view: ViewMode,
    pub show_hidden: bool,
    pub search_query: String,
    pub search: SearchUiState,
}

impl PaneState {
    pub fn new(path: PathBuf, generation: u64) -> Self {
        let mut dir = DirState::new(path);
        dir.generation = generation;
        Self {
            dir,
            back: Vec::new(),
            forward: Vec::new(),
            view: ViewMode::List,
            show_hidden: false,
            search_query: String::new(),
            search: SearchUiState::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CommanderState {
    pub enabled: bool,
    pub active: PaneSide,
    pub ratio: f32,
    pub inactive: PaneState,
    pub initialized: bool,
}

impl CommanderState {
    pub fn new(home: &Path) -> Self {
        Self {
            enabled: false,
            active: PaneSide::Left,
            ratio: 0.5,
            inactive: PaneState::new(home.to_path_buf(), 0),
            initialized: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LensState {
    pub open: bool,
    pub path: Option<PathBuf>,
    pub request_id: u64,
    pub page: usize,
    pub loading: bool,
    pub data: Option<PreviewData>,
    pub error: Option<String>,
    /// Relative zoom multiplier over fit-to-panel for images (1.0 = fit).
    pub zoom: f32,
    /// Scroll offset in content lines/rows for text-like previews.
    pub scroll: usize,
    /// True when the worker response belongs to the current request id.
    pub stale_results: u64,
}

impl Default for LensState {
    fn default() -> Self {
        Self {
            open: false,
            path: None,
            request_id: 0,
            page: 1,
            loading: false,
            data: None,
            error: None,
            zoom: 1.0,
            scroll: 0,
            stale_results: 0,
        }
    }
}

pub const RAIL_WHEEL_STEP: f32 = 38.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelTarget {
    ModalBlocked,
    Lens,
    Rail,
    Explorer,
}

/// Deterministic wheel routing priority: modal surfaces isolate input first,
/// then an open Lens over its rect consumes events, then the Places rail,
/// then the explorer. A rail/Lens target never falls through to explorer
/// scrolling in the same event.
pub fn wheel_target(modal_blocks: bool, lens_contains: bool, rail_contains: bool) -> WheelTarget {
    if modal_blocks {
        WheelTarget::ModalBlocked
    } else if lens_contains {
        WheelTarget::Lens
    } else if rail_contains {
        WheelTarget::Rail
    } else {
        WheelTarget::Explorer
    }
}

/// Apply normalized wheel/pixel input to the Places rail using the same
/// direction and accumulation as the explorer and ZET Lens. Positive units
/// (wheel down / toward user) scroll the rail downward (increase offset),
/// clamped to `0..=max_scroll`.
pub fn rail_wheel_scroll(accum: &mut f32, dy: f32, scroll: f32, max_scroll: f32) -> (f32, bool) {
    let units = wheel_scroll_units(accum, dy);
    if units == 0 {
        return (scroll.clamp(0.0, max_scroll.max(0.0)), false);
    }
    let next = (scroll + units as f32 * RAIL_WHEEL_STEP).clamp(0.0, max_scroll.max(0.0));
    (next, (next - scroll).abs() > f32::EPSILON)
}

impl LensState {
    /// Apply a preview worker result only if it matches the active request,
    /// open panel and exact preview path. Stale results are counted and
    /// discarded without disturbing newer state.
    pub fn accept_result(
        &mut self,
        request_id: u64,
        path: &Path,
        result: Result<PreviewData, String>,
    ) -> bool {
        if !self.open || request_id != self.request_id || self.path.as_deref() != Some(path) {
            self.stale_results = self.stale_results.saturating_add(1);
            return false;
        }
        self.loading = false;
        match result {
            Ok(data) => {
                self.data = Some(data);
                self.error = None;
                self.scroll = 0;
                // Clamp a page request that the decoder clamped to page_count.
                if let Some(PreviewData::Pdf { page, .. }) = &self.data {
                    self.page = *page;
                }
            }
            Err(err) => {
                self.data = None;
                self.error = Some(err);
            }
        }
        true
    }
}

/// Shared wheel normalization/accumulation used by both the main explorer and
/// ZET Lens. Winit/Wayland delivers the system/compositor-adjusted delta:
/// positive `dy` means scroll up/away, negative `dy` means scroll down/toward.
/// Returning a non-zero row/unit delta consumes accumulated high-resolution
/// touchpad/pixel motion in the same direction as line wheel events.
pub fn wheel_scroll_units(accum: &mut f32, dy: f32) -> isize {
    if dy == 0.0 || !dy.is_finite() {
        return 0;
    }
    *accum += -dy * 3.0;
    let whole = accum.trunc();
    if whole.abs() >= 1.0 {
        *accum -= whole;
        whole as isize
    } else {
        0
    }
}

impl LensState {
    /// Maximum bounded scroll offset (in row/unit steps) for the current
    /// text-like preview and visible line count.
    pub fn max_scroll(&self, visible_lines: usize) -> usize {
        match &self.data {
            Some(PreviewData::Text { lines, .. }) => {
                lines.len().saturating_sub(visible_lines.max(1))
            }
            Some(PreviewData::Markdown { blocks, .. }) => blocks.len().saturating_sub(1),
            _ => 0,
        }
    }

    /// Apply a row/unit scroll delta clamped to the current preview bounds.
    pub fn scroll_by_rows(&mut self, delta: isize, visible_lines: usize) -> bool {
        let max = self.max_scroll(visible_lines);
        let next = (self.scroll as isize)
            .saturating_add(delta)
            .clamp(0, max as isize) as usize;
        if next == self.scroll {
            false
        } else {
            self.scroll = next;
            true
        }
    }

    /// Apply a normalized wheel/pixel delta using the same direction and
    /// accumulation as the main explorer, clamped to Lens scroll bounds.
    pub fn apply_wheel_scroll(&mut self, dy: f32, accum: &mut f32, visible_lines: usize) -> bool {
        let units = wheel_scroll_units(accum, dy);
        if units == 0 {
            false
        } else {
            self.scroll_by_rows(units, visible_lines)
        }
    }

    /// Wheel-up zooms image/PDF previews in, wheel-down zooms out, clamped to
    /// the same 0.25–8x bounds as keyboard +/-.
    pub fn apply_wheel_zoom(&mut self, dy: f32) -> bool {
        if dy == 0.0 || !dy.is_finite() {
            return false;
        }
        let factor = if dy > 0.0 { 1.12 } else { 1.0 / 1.12 };
        let zoom = (self.zoom * factor).clamp(0.25, 8.0);
        if (zoom - self.zoom).abs() < f32::EPSILON {
            false
        } else {
            self.zoom = zoom;
            true
        }
    }
}

impl NavigatorUi {
    /// Apply one incremental worker event, rejecting stale request ids.
    pub fn apply_event(&mut self, event: NavigatorEvent) -> bool {
        match event {
            NavigatorEvent::Progress {
                request_id,
                scanned_entries,
                scanned_bytes,
                results,
                truncated,
            } => {
                if request_id != self.request_id || !self.loading {
                    return false;
                }
                self.scanned_entries = scanned_entries;
                self.scanned_bytes = scanned_bytes;
                self.total_results = results;
                if truncated.is_some() {
                    self.truncated = truncated;
                }
                true
            }
            NavigatorEvent::Batch {
                request_id,
                results,
                done: _,
            } => {
                if request_id != self.request_id || !self.loading {
                    return false;
                }
                self.results.extend(results);
                crate::navigator::trim_results(&mut self.results);
                self.selected = self.selected.min(self.results.len().saturating_sub(1));
                self.total_results = self.results.len();
                true
            }
            NavigatorEvent::Finished {
                request_id,
                scanned_entries,
                scanned_bytes,
                results,
                truncated,
                cancelled,
            } => {
                if request_id != self.request_id {
                    return false;
                }
                self.loading = false;
                self.done = true;
                self.cancelled = cancelled;
                self.scanned_entries = scanned_entries;
                self.scanned_bytes = scanned_bytes;
                self.truncated = truncated;
                self.total_results = results;
                true
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct NavigatorUi {
    pub open: bool,
    pub query: String,
    pub root: PathBuf,
    pub mode: NavigatorMode,
    pub include_hidden: bool,
    pub exclusions: Vec<String>,
    pub request_id: u64,
    pub loading: bool,
    pub results: Vec<NavigatorResult>,
    pub selected: usize,
    pub scanned_entries: usize,
    pub scanned_bytes: u64,
    pub total_results: usize,
    pub truncated: Option<String>,
    pub done: bool,
    pub cancelled: bool,
    pub error: Option<String>,
    pub focus_root: bool,
    pub root_edit: Option<PathEdit>,
}

impl NavigatorUi {
    pub fn new(root: PathBuf, include_hidden: bool, mode: NavigatorMode) -> Self {
        Self {
            open: true,
            query: String::new(),
            root_edit: Some(PathEdit::for_path(&root)),
            root,
            mode,
            include_hidden,
            exclusions: crate::navigator::DEFAULT_EXCLUSIONS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            request_id: 0,
            loading: false,
            results: Vec::new(),
            selected: 0,
            scanned_entries: 0,
            scanned_bytes: 0,
            total_results: 0,
            truncated: None,
            done: false,
            cancelled: false,
            error: None,
            focus_root: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct PaletteUi {
    pub query: String,
    pub selected: usize,
}

#[derive(Debug, Clone, Default)]
pub struct ThumbnailUiState {
    pub cache: HashMap<PathBuf, Arc<ImageTexture>>,
    pub order: VecDeque<PathBuf>,
    pub bytes: usize,
    pub pending: HashMap<PathBuf, u64>,
    pub failed: HashMap<PathBuf, String>,
    pub generation: u64,
}

impl ThumbnailUiState {
    pub const MAX_MEMORY_ENTRIES: usize = 128;
    pub const MAX_MEMORY_BYTES: usize = 24 * 1024 * 1024;

    pub fn insert(&mut self, path: PathBuf, image: Arc<ImageTexture>) {
        let bytes = image.rgba.len();
        if let Some(old) = self.cache.remove(&path) {
            self.bytes = self.bytes.saturating_sub(old.rgba.len());
            if let Some(pos) = self.order.iter().position(|p| p == &path) {
                self.order.remove(pos);
            }
        }
        self.bytes = self.bytes.saturating_add(bytes);
        self.cache.insert(path.clone(), image);
        self.order.push_back(path);
        while self.cache.len() > Self::MAX_MEMORY_ENTRIES || self.bytes > Self::MAX_MEMORY_BYTES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(removed) = self.cache.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(removed.rgba.len());
            }
        }
    }

    pub fn get(&mut self, path: &Path) -> Option<Arc<ImageTexture>> {
        let image = self.cache.get(path).cloned()?;
        if let Some(pos) = self.order.iter().position(|p| p == path) {
            self.order.remove(pos);
        }
        self.order.push_back(path.to_path_buf());
        Some(image)
    }

    pub fn clear_live_requests(&mut self) {
        self.pending.clear();
        self.failed.clear();
    }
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
    /// Open tabs; `active_tab` indexes this vector and mirrors into `dir`.
    pub tabs: Vec<TabState>,
    pub active_tab: usize,
    pub closed_tabs: Vec<TabState>,
    /// Persistent recent visited directories (most recent first).
    pub recent: Vec<PathBuf>,
    /// Persistent bookmarks loaded from XDG config.
    pub bookmarks: crate::bookmarks::Bookmarks,
    /// Active quick-search query (filters existing entries only).
    pub search_query: String,
    pub search: SearchUiState,
    pub devices: DevicesUiState,
    pub open_with: Option<OpenWithUi>,
    pub properties: Option<PropertiesUi>,
    pub archive_browser: Option<ArchiveUi>,
    pub commander: CommanderState,
    pub lens: LensState,
    pub navigator: Option<NavigatorUi>,
    pub palette: Option<PaletteUi>,
    pub power: Option<crate::power::PowerUi>,
    pub collections: crate::collections::CollectionsStore,
    pub collection_warning: Option<String>,
    pub thumbnails: ThumbnailUiState,
    /// Revision for accessibility IDs on interactive collections.
    pub ui_revision: u64,
    /// Monotonic scan generation across all tabs.
    next_generation: u64,
    menu_revision_seq: u64,
}

/// Which Commander/explorer pane is affected by an operation receipt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaneRefreshPlan {
    pub active: bool,
    pub inactive: bool,
    pub active_select: Option<OsString>,
    pub inactive_select: Option<OsString>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanDestination {
    Active,
    Inactive,
}

/// Result of applying a generation-tagged scan message to the inactive
/// Commander pane. `invalidate_frame` tells the app layer to request a new
/// rendered frame; `reveal_name` carries the operation target that must be
/// brought into view once the refresh completes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InactiveScanUpdate {
    pub applied: bool,
    pub invalidate_frame: bool,
    pub reveal_name: Option<OsString>,
}

impl AppState {
    /// Map an operation receipt (including partial successes/failures) to the
    /// panes whose directory listings must be refreshed against actual
    /// filesystem state. Parent matching uses raw paths; both panes are marked
    /// when they display the same directory.
    pub fn receipt_refresh_plan(&self, receipt: &OperationReceipt) -> PaneRefreshPlan {
        use crate::ops::OperationKind;
        let active_path = self.dir.path.as_path();
        let inactive_path = self
            .commander
            .initialized
            .then_some(self.commander.inactive.dir.path.as_path());
        let mut plan = PaneRefreshPlan::default();
        let select_kind = matches!(
            receipt.kind,
            OperationKind::CreateFile
                | OperationKind::CreateFolder
                | OperationKind::Rename
                | OperationKind::Copy
                | OperationKind::Move
                | OperationKind::RecoveryRename
                | OperationKind::RecoveryMove
                | OperationKind::RecoveryBatchRename
                | OperationKind::Restore
        );
        for item in &receipt.items {
            let source_parent = item.source.parent();
            let target_parent = item.target.as_deref().and_then(Path::parent);
            for parent in [source_parent, target_parent].into_iter().flatten() {
                if parent == active_path {
                    plan.active = true;
                }
                if inactive_path == Some(parent) {
                    plan.inactive = true;
                }
            }
            if item.outcome.is_success()
                && select_kind
                && let Some(target) = &item.target
                && let Some(name) = target.file_name()
            {
                if target.parent() == Some(active_path) && plan.active_select.is_none() {
                    plan.active_select = Some(name.to_os_string());
                }
                if inactive_path == target.parent() && plan.inactive_select.is_none() {
                    plan.inactive_select = Some(name.to_os_string());
                }
            }
        }
        plan
    }

    /// Resolve which pane (if any) owns a generation-tagged scan message.
    /// Stale generations return None so asynchronous results can never
    /// overwrite newer directory state after a refresh or navigation.
    pub fn scan_destination(&self, generation: u64) -> Option<ScanDestination> {
        if generation == 0 {
            return None;
        }
        if self.dir.generation == generation {
            return Some(ScanDestination::Active);
        }
        if self.commander.initialized && self.commander.inactive.dir.generation == generation {
            return Some(ScanDestination::Inactive);
        }
        None
    }

    /// Begin a generation-tagged active-pane refresh, preserving selection and
    /// scroll through `DirState::begin_refresh`.
    pub fn begin_active_refresh(&mut self) -> (u64, PathBuf, SortSpec) {
        let generation = self.next_generation();
        self.dir.generation = generation;
        self.dir.begin_refresh();
        (generation, self.dir.path.clone(), self.dir.sort)
    }

    /// Begin a generation-tagged inactive Commander pane refresh without
    /// disturbing the active pane, history, view mode or search state.
    pub fn begin_inactive_refresh(&mut self) -> Option<(u64, PathBuf, SortSpec)> {
        if !self.commander.initialized {
            return None;
        }
        let generation = self.next_generation();
        let inactive = &mut self.commander.inactive;
        inactive.dir.generation = generation;
        inactive.dir.begin_refresh();
        Some((generation, inactive.dir.path.clone(), inactive.dir.sort))
    }

    /// Apply one scan message to the inactive Commander pane if (and only if)
    /// its generation currently owns that pane. Stale or active-owned messages
    /// are ignored (`applied == false`). Every applied message invalidates the
    /// frame; completing a refresh with a pending operation target returns
    /// that target name so the app can reveal it in the destination pane.
    pub fn apply_inactive_scan_message(&mut self, message: ScanMessage) -> InactiveScanUpdate {
        let generation = message.generation();
        if self.scan_destination(generation) != Some(ScanDestination::Inactive) {
            return InactiveScanUpdate::default();
        }
        match message {
            ScanMessage::DirMeta { meta, .. } => {
                self.commander.inactive.dir.dir_meta = meta;
                InactiveScanUpdate {
                    applied: true,
                    invalidate_frame: true,
                    reveal_name: None,
                }
            }
            ScanMessage::Batch { entries, .. } => {
                self.commander.inactive.dir.append_entries(entries);
                InactiveScanUpdate {
                    applied: true,
                    invalidate_frame: true,
                    reveal_name: None,
                }
            }
            ScanMessage::Sorted { order, .. } => {
                self.commander.inactive.dir.apply_order(order);
                InactiveScanUpdate {
                    applied: true,
                    invalidate_frame: true,
                    reveal_name: None,
                }
            }
            ScanMessage::Complete { outcome, .. } => {
                let pending = outcome
                    .fatal
                    .is_none()
                    .then(|| self.commander.inactive.dir.pending_select.clone())
                    .flatten();
                self.commander.inactive.dir.complete(outcome);
                let reveal_name = pending.filter(|name| {
                    self.commander
                        .inactive
                        .dir
                        .visible_pos_of_name(name)
                        .is_some()
                });
                InactiveScanUpdate {
                    applied: true,
                    invalidate_frame: true,
                    reveal_name,
                }
            }
        }
    }

    /// Minimally scroll the inactive pane so `name` is visible in its current
    /// view mode, preserving the active pane and any already-visible scroll
    /// position. Returns true when the inactive scroll row changed.
    pub fn reveal_inactive_target(&mut self, name: &OsStr, cols: usize, rows: usize) -> bool {
        if !self.commander.initialized {
            return false;
        }
        let inactive = &mut self.commander.inactive;
        let Some(pos) = inactive.dir.visible_pos_of_name(name) else {
            return false;
        };
        let before = inactive.dir.scroll_row;
        inactive.dir.reveal_pos(pos, inactive.view, cols, rows);
        inactive.dir.scroll_row != before
    }

    /// True when a modal owns pointer/wheel input and the underlying explorer
    /// must not scroll (Lens is handled separately because its docked/overlay
    /// surface consumes wheel events whenever the pointer is over it).
    pub fn modal_blocks_wheel(&self) -> bool {
        self.palette.is_some()
            || self.navigator.is_some()
            || self.dialog.is_some()
            || self.conflict.is_some()
            || self.open_with.is_some()
            || self.properties.is_some()
            || self.archive_browser.is_some()
            || self.power.is_some()
            || self.menu.is_some()
    }
}

impl AppState {
    pub fn new(home: PathBuf, places: Vec<Place>, theme: Theme, start: PathBuf) -> Self {
        let home_for_commander = home.clone();
        let rail_cursor = places.iter().position(|p| p.path == start).unwrap_or(0);
        Self {
            home,
            places,
            theme,
            dir: DirState::new(start.clone()),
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
            tabs: vec![TabState::new(start.clone())],
            active_tab: 0,
            closed_tabs: Vec::new(),
            recent: Vec::new(),
            bookmarks: crate::bookmarks::Bookmarks::new(),
            search_query: String::new(),
            search: SearchUiState::default(),
            devices: DevicesUiState::default(),
            open_with: None,
            properties: None,
            archive_browser: None,
            commander: CommanderState::new(&home_for_commander),
            lens: LensState::default(),
            navigator: None,
            palette: None,
            power: None,
            collections: crate::collections::CollectionsStore::new(),
            collection_warning: None,
            thumbnails: ThumbnailUiState::default(),
            ui_revision: 0,
            next_generation: 0,
            menu_revision_seq: 0,
        }
    }

    pub fn bump_ui_revision(&mut self) {
        self.ui_revision = self.ui_revision.wrapping_add(1);
    }

    pub fn next_menu_revision(&mut self) -> u64 {
        self.menu_revision_seq = self.menu_revision_seq.wrapping_add(1);
        self.menu_revision_seq
    }

    pub fn next_generation(&mut self) -> u64 {
        self.next_generation = self.next_generation.wrapping_add(1);
        self.next_generation
    }

    /// Copy the active canonical fields into the active tab snapshot.
    pub fn active_pane_side(&self) -> PaneSide {
        if self.commander.enabled {
            self.commander.active
        } else {
            PaneSide::Left
        }
    }

    pub fn capture_active_pane(&self) -> PaneState {
        PaneState {
            dir: self.dir.clone(),
            back: self.back.clone(),
            forward: self.forward.clone(),
            view: self.view,
            show_hidden: self.show_hidden,
            search_query: self.search_query.clone(),
            search: self.search.clone(),
        }
    }

    pub fn install_pane_state(&mut self, pane: PaneState) {
        self.dir = pane.dir;
        self.back = pane.back;
        self.forward = pane.forward;
        self.view = pane.view;
        self.show_hidden = pane.show_hidden;
        self.dir.show_hidden = self.show_hidden;
        self.search_query = pane.search_query;
        self.search = pane.search;
        self.path_edit = None;
        self.menu = None;
        self.rail_overlay = false;
        self.inspector_overlay = false;
        self.drag_pending = None;
        self.dnd_hover = false;
        self.last_click = None;
    }

    /// Toggle Commander mode. Returns the generation of a newly initialized
    /// inactive pane that needs a scan, if any.
    pub fn toggle_commander_mode(&mut self) -> Option<u64> {
        if self.commander.enabled {
            self.commander.enabled = false;
            return None;
        }
        self.commander.enabled = true;
        if !self.commander.initialized {
            let path = self
                .dir
                .path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.home.clone());
            let generation = self.next_generation();
            self.commander.inactive = PaneState::new(path, generation);
            self.commander.active = PaneSide::Left;
            self.commander.initialized = true;
            self.commander.inactive.dir.show_hidden = self.show_hidden;
            return Some(generation);
        }
        if self.commander.inactive.dir.generation == 0 {
            let generation = self.next_generation();
            self.commander.inactive.dir.generation = generation;
            return Some(generation);
        }
        None
    }

    pub fn switch_pane_focus(&mut self) -> bool {
        if !self.commander.enabled {
            return false;
        }
        let current = self.capture_active_pane();
        let other = std::mem::replace(&mut self.commander.inactive, current);
        self.install_pane_state(other);
        self.commander.active = self.commander.active.other();
        true
    }

    pub fn set_commander_ratio(&mut self, ratio: f32) {
        self.commander.ratio = ratio.clamp(0.28, 0.72);
    }

    pub fn tab_from_active_fields(&self) -> TabState {
        TabState {
            path: self.dir.path.clone(),
            back: self.back.clone(),
            forward: self.forward.clone(),
            view: self.view,
            show_hidden: self.show_hidden,
            sort: self.dir.sort,
            selection: self.dir.selection.clone(),
            primary: self.dir.primary.clone(),
            anchor: self.dir.anchor.clone(),
            scroll_row: self.dir.scroll_row,
            search_query: self.search_query.clone(),
        }
    }

    pub fn tab_from_pane(pane: &PaneState) -> TabState {
        TabState {
            path: pane.dir.path.clone(),
            back: pane.back.clone(),
            forward: pane.forward.clone(),
            view: pane.view,
            show_hidden: pane.show_hidden,
            sort: pane.dir.sort,
            selection: pane.dir.selection.clone(),
            primary: pane.dir.primary.clone(),
            anchor: pane.dir.anchor.clone(),
            scroll_row: pane.dir.scroll_row,
            search_query: pane.search_query.clone(),
        }
    }

    pub fn pane_from_tab(tab: TabState, generation: u64) -> PaneState {
        let mut dir = DirState::new(tab.path);
        dir.generation = generation;
        dir.sort = tab.sort;
        dir.show_hidden = tab.show_hidden;
        dir.pending_selection = if tab.selection.is_empty() {
            None
        } else {
            Some((
                tab.selection.clone(),
                tab.primary.clone(),
                tab.anchor.clone(),
            ))
        };
        dir.pending_scroll_row = Some(tab.scroll_row);
        PaneState {
            dir,
            back: tab.back,
            forward: tab.forward,
            view: tab.view,
            show_hidden: tab.show_hidden,
            search_query: tab.search_query.clone(),
            search: SearchUiState {
                active: !tab.search_query.trim().is_empty(),
                loading: !tab.search_query.trim().is_empty(),
                ..SearchUiState::default()
            },
        }
    }

    /// Snapshot left and right Commander panes in display order.
    pub fn commander_tabs(&self) -> (TabState, TabState) {
        let active = self.tab_from_active_fields();
        let inactive = Self::tab_from_pane(&self.commander.inactive);
        match self.commander.active {
            PaneSide::Left => (active, inactive),
            PaneSide::Right => (inactive, active),
        }
    }

    /// Selected raw paths in the active pane, in visible order.
    pub fn commander_selected_paths(&self) -> Vec<PathBuf> {
        let dir = &self.dir;
        if dir.selection.is_empty() {
            return Vec::new();
        }
        dir.visible
            .iter()
            .filter_map(|&idx| dir.entries.get(idx as usize))
            .filter(|entry| dir.selection.contains(&entry.name))
            .map(|entry| entry.path_in(&dir.path))
            .collect()
    }

    /// Build a cross-pane transfer request with explicit captured source and
    /// destination paths. The caller submits it through the authoritative
    /// operation engine (never directly mutating the filesystem).
    pub fn commander_transfer_request(&self, move_items: bool) -> Result<OperationRequest, String> {
        if !self.commander.enabled {
            return Err("Commander is not active".to_string());
        }
        if self.is_trash() {
            return Err("Trash cannot be a Commander transfer source".to_string());
        }
        let sources = self.commander_selected_paths();
        if sources.is_empty() {
            return Err("Select one or more items in the active pane first".to_string());
        }
        let destination = self.commander.inactive.dir.path.clone();
        if !destination.is_absolute() || is_trash_path(&destination) {
            return Err("Other pane destination is unavailable".to_string());
        }
        Ok(if move_items {
            OperationRequest::move_items(sources, destination, crate::ops::ConflictPolicy::Ask)
        } else {
            OperationRequest::copy(sources, destination, crate::ops::ConflictPolicy::Ask)
        })
    }

    pub fn capture_active_tab(&mut self) {
        if self.tabs.is_empty() {
            self.tabs.push(TabState::new(self.dir.path.clone()));
            self.active_tab = 0;
        }
        let index = self.active_tab.min(self.tabs.len() - 1);
        self.active_tab = index;
        let tab = &mut self.tabs[index];
        tab.path = self.dir.path.clone();
        tab.back = self.back.clone();
        tab.forward = self.forward.clone();
        tab.view = self.view;
        tab.show_hidden = self.show_hidden;
        tab.sort = self.dir.sort;
        tab.selection = self.dir.selection.clone();
        tab.primary = self.dir.primary.clone();
        tab.anchor = self.dir.anchor.clone();
        tab.scroll_row = self.dir.scroll_row;
        tab.search_query = self.search_query.clone();
    }

    /// Materialize a tab snapshot into the active canonical fields, preparing
    /// a fresh scan generation and deferred selection/scroll restoration.
    pub fn load_active_tab(&mut self, tab: TabState) {
        let generation = self.next_generation();
        let mut dir = DirState::new(tab.path.clone());
        dir.generation = generation;
        dir.sort = tab.sort;
        dir.show_hidden = tab.show_hidden;
        dir.pending_selection = if tab.selection.is_empty() {
            None
        } else {
            Some((
                tab.selection.clone(),
                tab.primary.clone(),
                tab.anchor.clone(),
            ))
        };
        dir.pending_scroll_row = Some(tab.scroll_row);
        self.dir = dir;
        self.back = tab.back;
        self.forward = tab.forward;
        self.view = tab.view;
        self.show_hidden = tab.show_hidden;
        self.search_query = tab.search_query;
        self.path_edit = None;
        self.menu = None;
        self.rail_overlay = false;
        self.inspector_overlay = false;
        self.drag_pending = None;
        self.dnd_hover = false;
    }

    /// Restore persisted session tabs/recents into state.
    pub fn restore_session_tabs(
        &mut self,
        tabs: Vec<TabState>,
        active: usize,
        closed: Vec<TabState>,
        recent: Vec<PathBuf>,
    ) {
        if tabs.is_empty() {
            return;
        }
        self.tabs = tabs.into_iter().take(32).collect();
        self.active_tab = active.min(self.tabs.len().saturating_sub(1));
        self.closed_tabs = closed.into_iter().take(16).collect();
        self.recent = recent.into_iter().take(20).collect();
        let tab = self.tabs[self.active_tab].clone();
        self.load_active_tab(tab);
    }

    /// Switch to an existing tab. Returns the path needing a scan when the
    /// active tab changed.
    pub fn switch_tab(&mut self, index: usize) -> Option<PathBuf> {
        if index >= self.tabs.len() || index == self.active_tab {
            return None;
        }
        self.capture_active_tab();
        self.active_tab = index;
        let tab = self.tabs[index].clone();
        let path = tab.path.clone();
        self.load_active_tab(tab);
        self.record_recent(&path);
        Some(path)
    }

    /// Open a new tab at `path` (or duplicate the current tab's exact state).
    pub fn open_tab(&mut self, path: PathBuf, duplicate_current: bool) -> PathBuf {
        self.capture_active_tab();
        let tab = if duplicate_current {
            let mut cloned = self
                .tabs
                .get(self.active_tab)
                .cloned()
                .unwrap_or_else(|| TabState::new(path.clone()));
            if !path.as_os_str().is_empty() {
                cloned.path = path.clone();
            }
            cloned
        } else {
            let current = self.tabs.get(self.active_tab);
            let mut tab = TabState::new(path.clone());
            if let Some(current) = current {
                tab.view = current.view;
                tab.show_hidden = current.show_hidden;
                tab.sort = current.sort;
            }
            tab
        };
        let active_path = tab.path.clone();
        self.tabs.push(tab.clone());
        self.active_tab = self.tabs.len() - 1;
        self.load_active_tab(tab);
        self.record_recent(&active_path);
        active_path
    }

    pub fn can_close_tab(&self) -> bool {
        self.tabs.len() > 1
    }

    /// Close a tab. Returns `Some(path)` when the active tab changed and the
    /// new active location needs a scan; `None` for an inactive-tab close or
    /// when closing the last tab is refused.
    pub fn close_tab(&mut self, index: usize) -> Option<PathBuf> {
        if index >= self.tabs.len() || self.tabs.len() <= 1 {
            return None;
        }
        self.capture_active_tab();
        let was_active = index == self.active_tab;
        let removed = self.tabs.remove(index);
        self.closed_tabs.insert(0, removed);
        self.closed_tabs.truncate(16);
        if was_active {
            self.active_tab = index.min(self.tabs.len() - 1);
            let tab = self.tabs[self.active_tab].clone();
            let path = tab.path.clone();
            self.load_active_tab(tab);
            Some(path)
        } else {
            if index < self.active_tab {
                self.active_tab -= 1;
            }
            None
        }
    }

    /// Reopen the most recently closed tab as the active tab.
    pub fn reopen_closed_tab(&mut self) -> Option<PathBuf> {
        if self.closed_tabs.is_empty() {
            return None;
        }
        self.capture_active_tab();
        let tab = self.closed_tabs.remove(0);
        let path = tab.path.clone();
        self.tabs.push(tab.clone());
        self.active_tab = self.tabs.len() - 1;
        self.load_active_tab(tab);
        self.record_recent(&path);
        Some(path)
    }

    pub fn record_recent(&mut self, path: &Path) {
        if is_trash_path(path) || !path.is_absolute() {
            return;
        }
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_path_buf());
        self.recent.truncate(20);
    }

    pub fn tab_label(&self, index: usize) -> String {
        let Some(tab) = self.tabs.get(index) else {
            return "Tab".to_string();
        };
        if is_trash_path(&tab.path) {
            "Trash".to_string()
        } else if tab.path == self.home {
            "Home".to_string()
        } else {
            tab.path
                .file_name()
                .map(sanitize_os_str)
                .unwrap_or_else(|| "/".to_string())
        }
    }

    /// Session tabs with the active canonical state captured first.
    pub fn session_tabs(&mut self) -> (Vec<TabState>, usize, Vec<TabState>) {
        self.capture_active_tab();
        (self.tabs.clone(), self.active_tab, self.closed_tabs.clone())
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

/// Unmount/eject is unsafe while any ZET Files operation is active/queued, a
/// conflict decision is pending, or another device action is in flight. Device
/// actions fail closed in that state.
pub fn can_eject_device(state: &AppState) -> bool {
    !state.ops.has_pending_jobs() && state.conflict.is_none() && !state.devices.action_in_flight()
}

/// New filesystem operation submissions fail closed while an unmount/eject
/// action is pending, preventing overlap in either direction.
pub fn device_action_blocks_operation_submission(state: &AppState) -> bool {
    state.devices.unmount_or_eject_pending()
}

impl AppState {
    /// Serialize filesystem operation submission with pending device actions:
    /// reject new operations synchronously while unmount/eject is pending,
    /// and register accepted job ids synchronously before returning so a
    /// queued operation is visible to the ejection guard immediately.
    pub fn submit_operation(
        &mut self,
        engine: &OperationEngine,
        request: OperationRequest,
    ) -> Result<u64, String> {
        if device_action_blocks_operation_submission(self) {
            return Err("wait for the pending unmount/eject action to finish".to_string());
        }
        let job_id = engine.submit(request)?;
        self.ops.register_submitted(job_id);
        Ok(job_id)
    }
}

pub const RECENT_RAIL_LIMIT: usize = 8;
pub const DEVICE_RAIL_LIMIT: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailEntry {
    Place(usize),
    Bookmark(usize),
    Recent(usize),
    Device(usize),
    CollectionsManage,
    Collection(usize),
    Tag(usize),
    SavedSearch(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RailRow {
    Section(&'static str),
    Divider,
    Entry(RailEntry),
}

pub fn rail_row_height(row: RailRow) -> f32 {
    match row {
        RailRow::Section(_) => 24.0,
        RailRow::Divider => 12.0,
        RailRow::Entry(RailEntry::Device(_)) => 54.0,
        RailRow::Entry(_) => 36.0,
    }
}

/// Combined keyboard/accessibility rail entries in visual order: system
/// places before Locations, then bookmarks, recent locations, Locations and
/// devices. Indices are stable within the current state revision.
pub fn rail_entries(state: &AppState) -> Vec<RailEntry> {
    let mut out = Vec::new();
    let split = state
        .places
        .iter()
        .position(|p| p.id == crate::fs::places::PlaceId::FileSystem)
        .unwrap_or(state.places.len());
    for index in 0..split {
        out.push(RailEntry::Place(index));
    }
    for index in 0..state.bookmarks.len() {
        out.push(RailEntry::Bookmark(index));
    }
    for index in 0..state.recent.len().min(RECENT_RAIL_LIMIT) {
        out.push(RailEntry::Recent(index));
    }
    for index in split..state.places.len() {
        out.push(RailEntry::Place(index));
    }
    for index in 0..state.devices.devices.len().min(DEVICE_RAIL_LIMIT) {
        out.push(RailEntry::Device(index));
    }
    out.push(RailEntry::CollectionsManage);
    for index in 0..state.collections.collections.len() {
        out.push(RailEntry::Collection(index));
    }
    for index in 0..state.collections.tags.len() {
        out.push(RailEntry::Tag(index));
    }
    for index in 0..state.collections.saved_searches.len() {
        out.push(RailEntry::SavedSearch(index));
    }
    out
}

pub fn rail_rows(state: &AppState) -> Vec<RailRow> {
    let mut rows = Vec::new();
    let entries = rail_entries(state);
    let split = state
        .places
        .iter()
        .position(|p| p.id == crate::fs::places::PlaceId::FileSystem)
        .unwrap_or(state.places.len());
    let mut emitted_bookmarks_header = false;
    let mut emitted_recent_header = false;
    let mut emitted_locations_header = false;
    let mut emitted_devices_header = false;
    let mut emitted_collections_header = false;
    for entry in entries {
        match entry {
            RailEntry::Place(index) => {
                if index >= split && !emitted_locations_header {
                    if !rows.is_empty() {
                        rows.push(RailRow::Divider);
                    }
                    rows.push(RailRow::Section("Locations"));
                    emitted_locations_header = true;
                }
                rows.push(RailRow::Entry(entry));
            }
            RailEntry::Bookmark(_) => {
                if !emitted_bookmarks_header {
                    if !rows.is_empty() {
                        rows.push(RailRow::Divider);
                    }
                    rows.push(RailRow::Section("Bookmarks"));
                    emitted_bookmarks_header = true;
                }
                rows.push(RailRow::Entry(entry));
            }
            RailEntry::Recent(_) => {
                if !emitted_recent_header {
                    if !rows.is_empty() {
                        rows.push(RailRow::Divider);
                    }
                    rows.push(RailRow::Section("Recent"));
                    emitted_recent_header = true;
                }
                rows.push(RailRow::Entry(entry));
            }
            RailEntry::Device(_) => {
                if !emitted_devices_header {
                    if !rows.is_empty() {
                        rows.push(RailRow::Divider);
                    }
                    rows.push(RailRow::Section("Devices"));
                    emitted_devices_header = true;
                }
                rows.push(RailRow::Entry(entry));
            }
            RailEntry::CollectionsManage
            | RailEntry::Collection(_)
            | RailEntry::Tag(_)
            | RailEntry::SavedSearch(_) => {
                if !emitted_collections_header {
                    if !rows.is_empty() {
                        rows.push(RailRow::Divider);
                    }
                    rows.push(RailRow::Section("Smart Collections"));
                    emitted_collections_header = true;
                }
                rows.push(RailRow::Entry(entry));
            }
        }
    }
    rows
}

/// Row top offset (before rail scroll) of a rail entry for scroll-reveal.
pub fn rail_entry_row_top(state: &AppState, cursor: usize) -> Option<f32> {
    let entries = rail_entries(state);
    let target: RailEntry = *entries.get(cursor)?;
    let mut y = 0.0f32;
    for row in rail_rows(state) {
        if let RailRow::Entry(entry) = row
            && entry == target
        {
            return Some(y);
        }
        y += rail_row_height(row);
    }
    None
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
                MenuAction::Open,
                MenuAction::OpenWith,
                MenuAction::LensPreview,
                MenuAction::Cut,
                MenuAction::Copy,
                MenuAction::Rename,
                MenuAction::BatchRename,
                MenuAction::MoveToTrash,
                MenuAction::Properties,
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
                MenuAction::AddBookmark,
                MenuAction::BatchRename,
                MenuAction::MoveToTrash,
                MenuAction::Properties,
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
                MenuAction::Search,
                MenuAction::AddBookmark,
                MenuAction::FindDuplicates,
                MenuAction::AnalyzeStorage,
                MenuAction::SmartCollections,
                MenuAction::Refresh,
                MenuAction::SelectAll,
                MenuAction::CopyFolderPath,
                MenuAction::ToggleHidden,
                MenuAction::NewTab,
                MenuAction::DuplicateTab,
                MenuAction::CommanderToggle,
                MenuAction::InstantNavigator,
                MenuAction::InstantNavigatorContent,
                MenuAction::CommandPalette,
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
