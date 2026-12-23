//! Native winit 0.31 event loop and application controller.
//!
//! Filesystem work is performed exclusively by the scan worker in
//! [`crate::fs::scan`]. The UI thread handles input, updates pure state,
//! rebuilds a virtualized scene, and submits wgpu frames.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::cursor::{Cursor, CursorIcon};
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{
    ButtonSource, ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::WindowId;

use crate::batch_rename::{BatchRenameClient, RenamePlanEvent, RenamePlanRequest};
use crate::bookmarks::Bookmarks;
use crate::collections::{CollectionClient, CollectionsStore};
use crate::commands::{CommandId, filter_commands};
use crate::compare::{CompareClient, CompareRequest};
use crate::duplicates::{
    DuplicateClient, DuplicateEvent, DuplicateRequest, MAX_TOTAL_HASH_BYTES, VerifyCandidate,
};
use crate::fs::places::{Place, PlaceId, discover_places};
use crate::fs::properties::{PropertiesClient, PropertiesEvent};
use crate::fs::scan::{ScanClient, ScanMessage};
use crate::fs::search::{MAX_QUERY_CHARS, SearchClient};
use crate::fs::{EntryKind, ScanErrorKind, SortSpec, display_path};
use crate::icons::IconAtlas;
use crate::navigator::{NavigatorClient, NavigatorMode, NavigatorRequest};
use crate::ops::archive::{ArchiveClient, ArchiveClientEvent};
use crate::ops::engine::{ConflictChoice, ConflictDecision};
use crate::ops::fsops::validate_new_name;
use crate::ops::{
    ConflictPolicy, JobState, OpEvent, OperationEngine, OperationKind, OperationReceipt,
    OperationRequest,
};
use crate::platform::a11y::{
    A11Y_TOKEN_SLOTS, A11yBridge, A11yEvent, ARCHIVE_BUTTON_BASE, ARCHIVE_CLOSE, BACK, CRUMB_BASE,
    CRUMB_SLOTS, DIALOG_APPLY_ALL, DIALOG_BUTTON_BASE, DIALOG_BUTTON_SLOTS, DIALOG_FIELD,
    EDIT_PATH, FORWARD, HIDDEN_TOGGLE, INSPECTOR_COLLAPSE, INSPECTOR_TOGGLE, MENU_ITEM_BASE,
    MENU_ITEM_SLOTS, OPENWITH_BUTTON_BASE, OPENWITH_CLOSE, OPS_CANCEL_BASE, OPS_CANCEL_SLOTS,
    OPS_CLOSE, OPS_TOGGLE, PROPERTIES_CLOSE, RAIL_COLLAPSE, RAIL_ITEM_BASE, RAIL_ITEM_SLOTS,
    RAIL_TOGGLE, REFRESH, SEARCH_FIELD, SEARCH_TOGGLE, TAB_NEW, UI_COLLECTION_BASE,
    UI_COLLECTION_STRIDE, UP, VIEW_GRID, VIEW_LIST,
};
use crate::platform::apps::{OpenEvent, OpenWithClient};
use crate::platform::data::{
    MAX_PATH_PASTE_BYTES, MAX_PAYLOAD_BYTES, parse_plain_paths_bytes, parse_uri_list_bytes,
    read_bounded_io, send_data_for_paths,
};
use crate::platform::devices::{DeviceActionKind, DeviceClient, DeviceEvent};
use crate::power::{
    CollectionSection, CompareTransfer, DuplicateRow, PowerAction, PowerTab, PowerUi,
    collection_query_for,
};
use crate::prefs::{self, Preferences};
use crate::preview::{PreviewClient, PreviewData, PreviewEvent};
use crate::recovery::{MAX_RECOVERY_VERIFY_BYTES, RecoveryAction, RecoveryClient, RecoveryRequest};
use crate::render::{RenderOutcome, RenderTiming, Renderer, WindowShell};
use crate::scene::Scene;
use crate::session;
use crate::state::{
    AppState, ArchiveUi, ConflictUi, ContextMenuState, DialogKind, DialogState, DirState,
    DirStatus, FileClipboard, FocusRegion, MIN_WINDOW_H, MIN_WINDOW_W, MenuAction, MenuTarget,
    OpenWithUi, PaneSide, PathEdit, PendingDrag, PropertiesUi, RailEntry, ScanDestination,
    SearchUiState, Target, ViewMode, build_menu_items, is_trash_path, move_primary, rail_entries,
    rail_entry_row_top, rail_row_height, rail_rows, scroll_units, trash_view_path,
    wheel_scroll_units,
};
use crate::storage::{MAX_STORAGE_ENTRIES, StorageClient, StorageRequest};
use crate::text::TextEngine;
use crate::theme::load_current_theme;
use crate::thumbnail::{
    THUMBNAIL_MAX_DIM, ThumbnailClient, ThumbnailEvent, is_thumbnail_candidate,
};
use crate::ui::{self, Layout, build_frame};

use accesskit::Action;
use winit::data_transfer::{DataTransferId, TypeHint};
use winit::event_loop::AsyncRequestSerial;
use winit::event_loop::DndAction;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayChoice {
    None,
    Rail,
    Inspector,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureMenu {
    Entry,
    Empty,
}

#[derive(Debug, Clone)]
pub struct CaptureOptions {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub select_index: Option<usize>,
    pub select_indices: Vec<usize>,
    pub select_all: bool,
    pub overlay: OverlayChoice,
    pub menu: Option<CaptureMenu>,
    /// Additional tabs (paths) opened before the capture scan.
    pub tabs: Vec<PathBuf>,
    pub search: Option<String>,
    pub properties: bool,
    pub archive: Option<PathBuf>,
    pub open_with: Option<PathBuf>,
    pub commander: bool,
    pub commander_right: Option<PathBuf>,
    pub lens: bool,
    pub lens_page: usize,
    pub navigator_query: Option<String>,
    pub navigator_content: bool,
    pub navigator_root: Option<PathBuf>,
    pub palette_query: Option<String>,
    pub wait_thumbnails: bool,
    pub power: Option<PowerTab>,
}

#[derive(Debug, Clone, Default)]
pub struct AppOptions {
    pub start_dir: Option<PathBuf>,
    pub capture: Option<CaptureOptions>,
    pub benchmark_json: Option<PathBuf>,
    pub probe_clipboard_read: bool,
    pub window_logical_size: Option<(f64, f64)>,
    /// Session-only view override (never persisted unless the user toggles).
    pub view_override: Option<ViewMode>,
    /// Session-only hidden-file override (never persisted unless the user toggles).
    pub show_hidden_override: Option<bool>,
}

pub const BENCH_IDLE_MS: u64 = 3000;
pub const BENCH_IDLE_SETTLE_MS: u64 = 500;
pub const BENCH_SCROLL_STEPS: usize = 120;
const BENCH_SCROLL_PAGE_FLIP: usize = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BenchPhase {
    AwaitListing,
    Idle,
    Scroll,
    AwaitNav,
    Done,
}

struct NavBench {
    target: PathBuf,
    requested_at: Instant,
    first_batch_ms: Option<f64>,
    first_rows_ms: Option<f64>,
    complete_ms: Option<f64>,
    entries: usize,
    failed: bool,
    listed: bool,
}

struct BenchState {
    json_out: PathBuf,
    initial_dir: String,
    phase: BenchPhase,
    started_unix: u64,
    first_frame_ms: Option<f64>,
    initial_complete: bool,
    first_batch_ms: Option<f64>,
    first_batch_process_ms: Option<f64>,
    first_rows_ms: Option<f64>,
    first_rows_process_ms: Option<f64>,
    complete_ms: Option<f64>,
    complete_process_ms: Option<f64>,
    entries: usize,
    batch_count: usize,
    max_batch_entries: usize,
    idle_end_at: Option<Instant>,
    idle_wall_ms: f64,
    idle_cpu_ms: f64,
    idle_cpu_start: f64,
    idle_started_at: Option<Instant>,
    idle_marker_printed: bool,
    scroll_presented: usize,
    scroll_total_ms: Vec<f64>,
    scroll_cpu_ms: Vec<f64>,
    scroll_acquire_ms: Vec<f64>,
    scroll_prepare_ms: Vec<f64>,
    scroll_submit_ms: Vec<f64>,
    scroll_rebuild_ms: Vec<f64>,
    nav: Option<NavBench>,
    window_px: (u32, u32),
    logical_size: (f32, f32),
    finished: bool,
}

impl BenchState {
    fn new(json_out: PathBuf, initial_dir: String) -> Self {
        let started_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Self {
            json_out,
            initial_dir,
            phase: BenchPhase::AwaitListing,
            started_unix,
            first_frame_ms: None,
            initial_complete: false,
            first_batch_ms: None,
            first_batch_process_ms: None,
            first_rows_ms: None,
            first_rows_process_ms: None,
            complete_ms: None,
            complete_process_ms: None,
            entries: 0,
            batch_count: 0,
            max_batch_entries: 0,
            idle_end_at: None,
            idle_wall_ms: 0.0,
            idle_cpu_ms: 0.0,
            idle_cpu_start: 0.0,
            idle_started_at: None,
            idle_marker_printed: false,
            scroll_presented: 0,
            scroll_total_ms: Vec::new(),
            scroll_cpu_ms: Vec::new(),
            scroll_acquire_ms: Vec::new(),
            scroll_prepare_ms: Vec::new(),
            scroll_submit_ms: Vec::new(),
            scroll_rebuild_ms: Vec::new(),
            nav: None,
            window_px: (0, 0),
            logical_size: (0.0, 0.0),
            finished: false,
        }
    }
}

fn self_cpu_ms() -> f64 {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
        return 0.0;
    }
    let user = usage.ru_utime.tv_sec as f64 + usage.ru_utime.tv_usec as f64 / 1_000_000.0;
    let sys = usage.ru_stime.tv_sec as f64 + usage.ru_stime.tv_usec as f64 / 1_000_000.0;
    (user + sys) * 1000.0
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = (p / 100.0).clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lo = rank.floor() as usize;
    let hi = rank.ceil() as usize;
    if lo == hi {
        sorted[lo]
    } else {
        sorted[lo] + (sorted[hi] - sorted[lo]) * (rank - lo as f64)
    }
}

fn stats_json(values: &[f64]) -> String {
    if values.is_empty() {
        return "{\"count\": 0}".to_string();
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mean = sorted.iter().sum::<f64>() / sorted.len() as f64;
    format!(
        "{{\"count\": {}, \"min\": {:.3}, \"p50\": {:.3}, \"p95\": {:.3}, \"p99\": {:.3}, \"max\": {:.3}, \"mean\": {:.3}}}",
        sorted.len(),
        sorted[0],
        percentile(&sorted, 50.0),
        percentile(&sorted, 95.0),
        percentile(&sorted, 99.0),
        sorted[sorted.len() - 1],
        mean
    )
}

fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 4);
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

struct DndFetch {
    id: DataTransferId,
    serial: AsyncRequestSerial,
}

/// Bookkeeping for render invalidation and successful frame presentation.
/// State updates mark the frame dirty; rebuilding consumes the dirty flag and
/// increments `builds`; only a completed surface present increments
/// `presentations`. If presentation is deferred/reconfigured, the dirty flag
/// is restored so the updated state is presented on the next frame without
/// requiring a user event.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameState {
    dirty: bool,
    builds: u64,
    presentations: u64,
    pending_present: bool,
}

impl FrameState {
    pub const fn new_dirty() -> Self {
        Self {
            dirty: true,
            builds: 0,
            presentations: 0,
            pending_present: false,
        }
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn begin_build(&mut self) {
        self.dirty = false;
        self.builds += 1;
        self.pending_present = true;
    }

    pub fn mark_presented(&mut self) {
        self.presentations += 1;
        self.pending_present = false;
    }

    /// A surface acquisition/deferred outcome (timeout, occluded, outdated or
    /// lost) did not display the rebuilt frame: keep the frame pending.
    pub fn retry_after_missed_present(&mut self) {
        self.dirty = true;
    }

    pub fn builds(&self) -> u64 {
        self.builds
    }

    pub fn presentations(&self) -> u64 {
        self.presentations
    }

    pub fn has_unpresented_build(&self) -> bool {
        self.pending_present
    }
}

pub struct App {
    state: AppState,
    text: TextEngine,
    scene: Scene,
    layout: Layout,
    options: AppOptions,
    started: Instant,
    scans: [ScanClient; 2],
    preview_client: PreviewClient,
    thumbnail_client: ThumbnailClient,
    navigator_client: NavigatorClient,
    batch_planner: BatchRenameClient,
    compare_client: CompareClient,
    duplicate_client: DuplicateClient,
    storage_client: StorageClient,
    collection_client: CollectionClient,
    recovery_client: RecoveryClient,
    next_power_request: u64,
    ops: OperationEngine,
    search_client: SearchClient,
    open_client: OpenWithClient,
    properties_client: PropertiesClient,
    archive_client: ArchiveClient,
    devices_client: DeviceClient,
    a11y: A11yBridge,
    window: Option<Arc<WindowShell>>,
    renderer: Option<Renderer>,
    frames: FrameState,
    modifiers: ModifiersState,
    pointer_down: bool,
    scroll_drag: bool,
    scroll_accum: f32,
    lens_scroll_accum: f32,
    rail_scroll_accum: f32,
    last_click: Option<(Instant, Target)>,
    // Clipboard / drag-and-drop.
    dnd_fetch: Option<DndFetch>,
    dnd_active_id: Option<DataTransferId>,
    dnd_paths: Option<Vec<PathBuf>>,
    dnd_error: Option<String>,
    dnd_drop_pending: bool,
    outgoing_drag: Option<(DataTransferId, Vec<OsString>)>,
    pending_drop_path: Option<PathBuf>,
    clipboard_probe_started: bool,
    clipboard_probe_serial: Option<AsyncRequestSerial>,
    paste_fetch_serial: Option<AsyncRequestSerial>,
    file_paste_fetch_serial: Option<AsyncRequestSerial>,
    /// Monotonic id included in worker sort requests for diagnostics.
    next_sort_request_id: u64,
    search_request_seq: u64,
    open_request_seq: u64,
    properties_request_seq: u64,
    archive_request_seq: u64,
    device_request_seq: u64,
    preview_request_seq: u64,
    navigator_request_seq: u64,
    thumbnail_request_seq: u64,
    commander_drag: bool,
    /// Reveal the primary selection on the next rebuilt frame (after a view,
    /// filter, sort or selection change).
    reveal_primary_next: bool,
    /// Newly transferred operation target awaiting minimal reveal in the
    /// inactive Commander pane once its refresh scan completes.
    reveal_inactive_name: Option<OsString>,
    // Timings and capture.
    window_created_at: Option<Instant>,
    renderer_ready_at: Option<Instant>,
    first_frame_at: Option<Instant>,
    scan_requested_at: Option<Instant>,
    first_batch_at: Option<Instant>,
    complete_at: Option<Instant>,
    capture_done: bool,
    scan_complete_seen: bool,
    scan_outcome_failed: bool,
    last_status_print: String,
    exit_code: i32,
    bench: Option<BenchState>,
    scene_has_rows: bool,
    pending_exit: bool,
    last_present_at: Option<Instant>,
}

impl App {
    pub fn new(options: AppOptions, proxy: EventLoopProxy, started: Instant) -> Self {
        let home = crate::theme::home_dir();
        let mut places = discover_places();
        places.push(Place {
            id: PlaceId::Trash,
            label: "Trash".to_string(),
            path: trash_view_path(),
        });
        let theme = load_current_theme();
        let explicit_start = options.start_dir.is_some();
        let start_dir = match &options.start_dir {
            Some(path) => absolutize(path),
            None => home.clone(),
        };
        let mut state = AppState::new(home, places, theme.clone(), start_dir.clone());
        // Load application-owned preferences (view, hidden visibility, sort,
        // docked panels) and persistent bookmarks/session.
        let loaded = prefs::load();
        state.bookmarks = Bookmarks::load();
        state.bookmarks.refresh_availability();
        let restored_tabs = if !explicit_start {
            if let Some(snapshot) = session::load() {
                let commander_snapshot = snapshot.commander.clone();
                state.restore_session_tabs(
                    snapshot.tabs,
                    snapshot.active,
                    snapshot.closed,
                    snapshot.recent,
                );
                if let Some(commander) = commander_snapshot {
                    session::apply_commander_snapshot(&mut state, commander);
                }
                true
            } else {
                false
            }
        } else {
            if let Some(snapshot) = session::load() {
                state.recent = snapshot.recent;
            }
            false
        };
        if !restored_tabs {
            state.view = options.view_override.unwrap_or(loaded.view);
            let show_hidden = options.show_hidden_override.unwrap_or(loaded.show_hidden);
            state.show_hidden = show_hidden;
            state.dir.show_hidden = show_hidden;
            state.rail_docked = loaded.rail_docked;
            state.inspector_docked = loaded.inspector_docked;
            state.dir.sort = SortSpec {
                column: loaded.sort_column,
                descending: loaded.sort_descending,
            };
        } else {
            if let Some(view) = options.view_override {
                state.view = view;
                if let Some(tab) = state.tabs.get_mut(state.active_tab) {
                    tab.view = view;
                }
            }
            if let Some(show) = options.show_hidden_override {
                state.show_hidden = show;
                state.dir.show_hidden = show;
                if let Some(tab) = state.tabs.get_mut(state.active_tab) {
                    tab.show_hidden = show;
                }
            }
            state.rail_docked = loaded.rail_docked;
            state.inspector_docked = loaded.inspector_docked;
        }
        if let Some(capture) = options.capture.clone() {
            if !capture.tabs.is_empty() {
                for path in &capture.tabs {
                    state.open_tab(absolutize(path), false);
                }
            }
            if let Some(query) = &capture.search {
                state.search.active = true;
                state.search_query = query.chars().take(MAX_QUERY_CHARS).collect();
                state.search.loading = true;
                state.search.error = None;
                state.search.matches = None;
            }
        }
        if state.dir.generation == 0 {
            state.dir.generation = state.next_generation();
        }
        let restored_search = !state.search_query.trim().is_empty();
        if restored_search {
            state.search.active = true;
            state.search.loading = true;
        }
        let collection_load = CollectionsStore::load();
        state.collections = collection_load.store;
        state.collection_warning = collection_load.warning;
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, state.viewport);
        macro_rules! wake_proxy {
            () => {{
                let proxy = proxy.clone();
                move || proxy.wake_up()
            }};
        }
        let scans = [
            ScanClient::spawn(wake_proxy!()),
            ScanClient::spawn(wake_proxy!()),
        ];
        let worker_bin = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("zet-files"));
        let preview_client = PreviewClient::spawn(wake_proxy!(), worker_bin.clone());
        let thumbnail_client = ThumbnailClient::spawn(wake_proxy!(), worker_bin);
        let navigator_client = NavigatorClient::spawn(wake_proxy!());
        let batch_planner = BatchRenameClient::spawn(wake_proxy!());
        let compare_client = CompareClient::spawn(wake_proxy!());
        let duplicate_client = DuplicateClient::spawn(wake_proxy!());
        let storage_client = StorageClient::spawn(wake_proxy!());
        let collection_client = CollectionClient::spawn(wake_proxy!());
        let recovery_client = RecoveryClient::spawn(wake_proxy!());
        let ops = OperationEngine::spawn(wake_proxy!());
        let search_client = SearchClient::spawn(wake_proxy!());
        let open_client = OpenWithClient::spawn(wake_proxy!());
        let properties_client = PropertiesClient::spawn(wake_proxy!());
        let archive_client = ArchiveClient::spawn(wake_proxy!());
        let devices_client = DeviceClient::spawn(wake_proxy!());
        let mut device_request_seq = 1u64;
        state.devices.loading = true;
        state.devices.request_id = device_request_seq;
        if let Err(err) = devices_client.refresh(device_request_seq) {
            state.devices.loading = false;
            state.devices.error = Some(err);
            device_request_seq = 0;
        }
        let now = Instant::now();
        let mut scan_requested_at = None;
        if !state.is_trash() {
            let active_side = state.active_pane_side();
            scans[active_side.index()].request(
                state.dir.generation,
                state.dir.path.clone(),
                state.dir.sort,
            );
            if state.commander.initialized && state.commander.inactive.dir.generation != 0 {
                let inactive = &state.commander.inactive;
                let side = active_side.other();
                scans[side.index()].request(
                    inactive.dir.generation,
                    inactive.dir.path.clone(),
                    inactive.dir.sort,
                );
            }
            scan_requested_at = Some(now);
        }
        let a11y = A11yBridge::new(proxy);
        let bench = options
            .benchmark_json
            .clone()
            .map(|path| BenchState::new(path, start_dir.to_string_lossy().to_string()));
        let mut app = Self {
            state,
            text,
            scene: frame.scene,
            layout: frame.layout,
            options,
            started,
            scans,
            preview_client,
            thumbnail_client,
            navigator_client,
            batch_planner,
            compare_client,
            duplicate_client,
            storage_client,
            collection_client,
            recovery_client,
            next_power_request: 0,
            ops,
            search_client,
            open_client,
            properties_client,
            archive_client,
            devices_client,
            a11y,
            window: None,
            renderer: None,
            frames: FrameState::new_dirty(),
            modifiers: ModifiersState::empty(),
            pointer_down: false,
            scroll_drag: false,
            scroll_accum: 0.0,
            lens_scroll_accum: 0.0,
            rail_scroll_accum: 0.0,
            last_click: None,
            dnd_fetch: None,
            dnd_active_id: None,
            dnd_paths: None,
            dnd_error: None,
            dnd_drop_pending: false,
            outgoing_drag: None,
            pending_drop_path: None,
            clipboard_probe_started: false,
            clipboard_probe_serial: None,
            paste_fetch_serial: None,
            file_paste_fetch_serial: None,
            next_sort_request_id: 0,
            search_request_seq: 0,
            open_request_seq: 0,
            properties_request_seq: 0,
            archive_request_seq: 0,
            device_request_seq,
            preview_request_seq: 0,
            navigator_request_seq: 0,
            thumbnail_request_seq: 0,
            commander_drag: false,
            reveal_primary_next: false,
            reveal_inactive_name: None,
            window_created_at: None,
            renderer_ready_at: None,
            first_frame_at: None,
            scan_requested_at,
            first_batch_at: None,
            complete_at: None,
            capture_done: false,
            scan_complete_seen: false,
            scan_outcome_failed: false,
            last_status_print: String::new(),
            exit_code: 0,
            bench,
            scene_has_rows: false,
            pending_exit: false,
            last_present_at: None,
        };
        if app.state.is_trash() {
            app.request_trash_list();
        }
        if restored_search {
            app.request_search();
        }
        app
    }

    pub fn exit_code(&self) -> i32 {
        self.exit_code
    }

    // -----------------------------------------------------------------
    // Frame building / dirty state
    // -----------------------------------------------------------------

    fn mark_dirty(&mut self) {
        // Rendering is driven from `about_to_wait` (and OS RedrawRequested
        // when it arrives) rather than depending on winit's Wayland frame
        // callback scheduling, which can stall when state changes arrive from
        // a background worker while the window is idle.
        self.frames.mark_dirty();
    }

    fn rebuild_frame(&mut self) {
        let mut frame = build_frame(&self.state, &mut self.text, self.state.viewport);
        let mut cols = frame.layout.grid_cols.max(1);
        let mut rows = frame.layout.visible_rows.max(1);
        self.state.dir.clamp_scroll(self.state.view, cols, rows);
        if self.reveal_primary_next {
            self.reveal_primary_next = false;
            let before = self.state.dir.scroll_row;
            self.state.dir.reveal_primary(self.state.view, cols, rows);
            if self.state.dir.scroll_row != before {
                frame = build_frame(&self.state, &mut self.text, self.state.viewport);
                cols = frame.layout.grid_cols.max(1);
                rows = frame.layout.visible_rows.max(1);
                self.state.dir.clamp_scroll(self.state.view, cols, rows);
            }
        }
        // After a copy/move refresh completes, bring the transferred target
        // into view in the inactive pane using the same geometry as rendering.
        // Active pane scroll, focus, selection and navigation stay untouched.
        if let Some(name) = self.reveal_inactive_name.take()
            && self.state.commander.enabled
        {
            let active_side = self.state.active_pane_side();
            let inactive_rect = frame
                .layout
                .commander_panes
                .iter()
                .find(|(side, _)| *side == active_side.other())
                .map(|(_, rect)| *rect);
            if let Some(rect) = inactive_rect {
                let inactive_view = self.state.commander.inactive.view;
                let (pane_cols, pane_rows) = ui::commander_inactive_viewport(rect, inactive_view);
                if self
                    .state
                    .reveal_inactive_target(&name, pane_cols, pane_rows)
                {
                    frame = build_frame(&self.state, &mut self.text, self.state.viewport);
                    cols = frame.layout.grid_cols.max(1);
                    rows = frame.layout.visible_rows.max(1);
                    self.state.dir.clamp_scroll(self.state.view, cols, rows);
                }
            }
        }
        self.scene = frame.scene;
        self.layout = frame.layout;
        self.scene_has_rows = self.state.dir.visible_len() > 0
            && !matches!(self.state.dir.status, DirStatus::Failed(_));
        self.frames.begin_build();
        self.state.rail_scroll = self
            .state
            .rail_scroll
            .clamp(0.0, self.layout.rail_max_scroll());
        let focused = self.state.window_focused;
        self.a11y.update(&self.state, &self.layout, focused);
        // Pointer hover may refer to geometry that just changed.
        let (x, y) = self.state.pointer;
        let hover = ui::hit_test(&self.layout, &self.state, x, y);
        let hover = if hover == Some(Target::CloseMenu) {
            None
        } else {
            hover
        };
        if hover != self.state.hover {
            self.state.hover = hover;
            self.frames.mark_dirty();
        }
        self.request_visible_thumbnails();
        self.update_cursor();
    }

    fn prefs_snapshot(&self) -> Preferences {
        Preferences {
            view: self.state.view,
            show_hidden: self.state.show_hidden,
            sort_column: self.state.dir.sort.column,
            sort_descending: self.state.dir.sort.descending,
            rail_docked: self.state.rail_docked,
            inspector_docked: self.state.inspector_docked,
        }
    }

    fn save_prefs(&mut self) {
        let snapshot = self.prefs_snapshot();
        if let Err(err) = prefs::save(&snapshot) {
            eprintln!("zet-files: could not save preferences: {err}");
        }
    }

    fn persist_session(&mut self) {
        if self.bench.is_some() {
            return;
        }
        if let Err(err) = session::save_state(&mut self.state) {
            eprintln!("zet-files: could not save session: {err}");
        }
    }

    fn reset_scan_timings(&mut self) {
        let now = Instant::now();
        self.scan_requested_at = Some(now);
        self.first_batch_at = None;
        self.complete_at = None;
        self.scan_complete_seen = false;
        self.scan_outcome_failed = false;
    }

    fn scan_after_tab_load(&mut self) {
        self.reset_scan_timings();
        self.pending_drop_path = None;
        self.state.path_edit = None;
        self.state.menu = None;
        self.state.search.active = !self.state.search_query.trim().is_empty();
        self.state.search.loading = self.state.search.active;
        self.state.search.error = None;
        self.state.search.matches = None;
        self.reset_thumbnail_navigation_state();
        if self.state.is_trash() {
            self.request_trash_list();
            return;
        }
        if self.state.dir.generation == 0 {
            self.state.dir.generation = self.state.next_generation();
        }
        self.request_scan_active(
            self.state.dir.generation,
            self.state.dir.path.clone(),
            self.state.dir.sort,
        );
    }

    fn clear_search_state(&mut self) {
        self.search_client.cancel();
        self.state.search = SearchUiState::default();
        self.state.search_query.clear();
        self.state.dir.set_search_filter(None);
    }

    fn close_search(&mut self) {
        if self.state.search.active
            || !self.state.search_query.is_empty()
            || self.state.dir.search_filter.is_some()
        {
            self.clear_search_state();
            self.state.menu = None;
            self.mark_dirty();
        }
    }

    fn toggle_search(&mut self) {
        if self.state.search.active {
            self.close_search();
            return;
        }
        if self.state.is_trash() {
            self.state.set_transient(
                "Quick search is available in folders, not the Trash view",
                Duration::from_secs(2),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        self.state.path_edit = None;
        self.state.menu = None;
        self.state.search = SearchUiState::default();
        self.state.search.active = true;
        self.state.search_query.clear();
        self.state.dir.set_search_filter(None);
        self.mark_dirty();
    }

    fn request_search(&mut self) {
        let query = self.state.search_query.clone();
        if query.trim().is_empty() {
            self.search_client.cancel();
            self.state.search.loading = false;
            self.state.search.error = None;
            self.state.search.matches = None;
            self.state.dir.set_search_filter(None);
            self.mark_dirty();
            return;
        }
        if self.state.is_trash() {
            self.state.search.loading = false;
            self.state.search.error = Some("Search is not available in Trash".to_string());
            self.mark_dirty();
            return;
        }
        self.search_request_seq = self.search_request_seq.wrapping_add(1).max(1);
        let id = self.search_request_seq;
        self.state.search.request_id = id;
        self.state.search.loading = true;
        self.state.search.error = None;
        if let Err(err) = self.search_client.request(
            id,
            self.state.dir.generation,
            self.state.dir.path.clone(),
            query,
            self.state.show_hidden,
        ) {
            self.state.search.loading = false;
            self.state.search.error = Some(err.clone());
            self.state.set_transient(
                format!("Search unavailable: {err}"),
                Duration::from_secs(3),
                Instant::now(),
            );
        }
        self.mark_dirty();
    }

    fn handle_search_key(&mut self, event: &KeyEvent) -> bool {
        if !self.state.search.active {
            return false;
        }
        let ctrl = self.modifiers.control_key();
        let alt = self.modifiers.alt_key();
        match &event.logical_key {
            Key::Named(NamedKey::Escape) if !event.repeat => {
                self.close_search();
                true
            }
            Key::Named(NamedKey::Backspace) if !ctrl && !alt => {
                self.state.search_query.pop();
                self.request_search();
                true
            }
            Key::Character(text) if !ctrl && !alt => {
                let clean: String = text.chars().filter(|c| !c.is_control()).collect();
                if !clean.is_empty() {
                    if self.state.search_query.chars().count() < MAX_QUERY_CHARS {
                        self.state.search_query.push_str(&clean);
                    }
                    self.request_search();
                }
                true
            }
            _ => false,
        }
    }

    fn new_tab(&mut self) {
        let path = if self.state.is_trash() {
            self.state.home.clone()
        } else {
            self.state.dir.path.clone()
        };
        self.state.open_tab(path, false);
        self.state.bump_ui_revision();
        self.scan_after_tab_load();
        self.persist_session();
        self.mark_dirty();
    }

    fn duplicate_current_tab(&mut self) {
        self.state.open_tab(PathBuf::new(), true);
        self.state.bump_ui_revision();
        self.scan_after_tab_load();
        self.persist_session();
        self.mark_dirty();
    }

    fn switch_tab_index(&mut self, index: usize) {
        if self.state.switch_tab(index).is_some() {
            self.state.bump_ui_revision();
            self.scan_after_tab_load();
            self.persist_session();
            self.mark_dirty();
        }
    }

    fn cycle_tab(&mut self, delta: isize) {
        let n = self.state.tabs.len();
        if n <= 1 {
            return;
        }
        let current = self.state.active_tab.min(n - 1) as isize;
        let next = (current + delta).rem_euclid(n as isize) as usize;
        self.switch_tab_index(next);
    }

    /// Close a tab; returns true when the last tab was closed and the window
    /// should exit.
    fn close_tab_index(&mut self, index: usize, event_loop: &dyn ActiveEventLoop) -> bool {
        if self.state.tabs.len() <= 1 {
            self.persist_session();
            event_loop.exit();
            return true;
        }
        if self.state.close_tab(index).is_some() {
            self.scan_after_tab_load();
        }
        self.state.bump_ui_revision();
        self.persist_session();
        self.mark_dirty();
        false
    }

    fn reopen_closed_tab(&mut self) {
        if self.state.reopen_closed_tab().is_some() {
            self.state.bump_ui_revision();
            self.scan_after_tab_load();
            self.persist_session();
            self.mark_dirty();
        } else {
            self.state.set_transient(
                "No closed tabs to reopen",
                Duration::from_secs(2),
                Instant::now(),
            );
            self.mark_dirty();
        }
    }

    fn refresh_bookmarks(&mut self) {
        self.state.bookmarks.refresh_availability();
        self.state.bump_ui_revision();
    }

    fn save_bookmarks(&mut self) {
        if let Err(err) = self.state.bookmarks.save() {
            self.state.set_transient(
                format!("Could not save bookmarks: {err}"),
                Duration::from_secs(3),
                Instant::now(),
            );
        }
        self.state.bump_ui_revision();
    }

    fn add_bookmark_path(&mut self, path: PathBuf, label: String) {
        match self.state.bookmarks.add(&label, path) {
            Ok(_) => {
                self.save_bookmarks();
                self.state.set_transient(
                    format!("Bookmarked {label}"),
                    Duration::from_secs(2),
                    Instant::now(),
                );
            }
            Err(err) => {
                self.state.set_transient(
                    format!("Bookmark not added: {err}"),
                    Duration::from_secs(3),
                    Instant::now(),
                );
            }
        }
        self.state.menu = None;
        self.mark_dirty();
    }

    fn add_bookmark_current(&mut self) {
        if self.state.is_trash() {
            return;
        }
        let path = self.state.dir.path.clone();
        let label = if path == self.state.home {
            "Home".to_string()
        } else if let Some(name) = path.file_name() {
            crate::fs::sanitize_os_str(name)
        } else {
            "Root".to_string()
        };
        self.add_bookmark_path(path, label);
    }

    fn rename_bookmark_dialog(&mut self, index: usize) {
        let Some(bookmark) = self.state.bookmarks.list().get(index).cloned() else {
            return;
        };
        self.state.dialog = Some(DialogState {
            kind: DialogKind::BookmarkName {
                id: bookmark.id,
                name: PathEdit::new(bookmark.label),
            },
            error: None,
            focus_button: 0,
        });
        self.state.menu = None;
        self.state.path_edit = None;
        self.mark_dirty();
    }

    fn remove_bookmark(&mut self, index: usize) {
        let Some(bookmark) = self.state.bookmarks.list().get(index).cloned() else {
            return;
        };
        if self.state.bookmarks.remove(bookmark.id) {
            self.save_bookmarks();
            self.state.set_transient(
                format!("Removed bookmark {}", bookmark.label),
                Duration::from_secs(2),
                Instant::now(),
            );
        }
        self.state.menu = None;
        self.mark_dirty();
    }

    fn move_bookmark(&mut self, index: usize, up: bool) {
        let Some(bookmark) = self.state.bookmarks.list().get(index).cloned() else {
            return;
        };
        let changed = if up {
            self.state.bookmarks.move_up(bookmark.id)
        } else {
            self.state.bookmarks.move_down(bookmark.id)
        };
        if changed {
            self.save_bookmarks();
        }
        self.state.menu = None;
        self.mark_dirty();
    }

    fn activate_bookmark(&mut self, index: usize) {
        let Some(bookmark) = self.state.bookmarks.list().get(index).cloned() else {
            return;
        };
        if !bookmark.available {
            self.state.set_transient(
                format!(
                    "Bookmark location unavailable: {}",
                    display_path(&bookmark.path, Some(&self.state.home))
                ),
                Duration::from_secs(3),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        self.navigate_to(bookmark.path, true, true);
    }

    fn remove_recent(&mut self, index: usize) {
        if index < self.state.recent.len() {
            self.state.recent.remove(index);
            self.state.bump_ui_revision();
            self.persist_session();
            self.mark_dirty();
        }
        self.state.menu = None;
    }

    fn activate_recent(&mut self, index: usize) {
        let Some(path) = self.state.recent.get(index).cloned() else {
            return;
        };
        self.navigate_to(path, true, true);
    }

    fn refresh_devices(&mut self) {
        self.device_request_seq = if self.device_request_seq == 0 {
            1
        } else {
            self.device_request_seq.wrapping_add(1).max(1)
        };
        let id = self.device_request_seq;
        self.state.devices.loading = true;
        self.state.devices.error = None;
        self.state.devices.request_id = id;
        if let Err(err) = self.devices_client.refresh(id) {
            self.state.devices.loading = false;
            self.state.devices.error = Some(err);
        }
        self.state.bump_ui_revision();
        self.mark_dirty();
    }

    fn request_device_action(&mut self, index: usize, kind: DeviceActionKind) {
        let Some(device) = self.state.devices.devices.get(index).cloned() else {
            return;
        };
        if self.state.devices.action_in_flight() {
            self.state.set_transient(
                "Wait for the current device action to finish",
                Duration::from_secs(3),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        if matches!(kind, DeviceActionKind::Unmount | DeviceActionKind::Eject)
            && !crate::state::can_eject_device(&self.state)
        {
            self.state.set_transient(
                "Wait for active ZET Files operations to finish before unmounting or ejecting",
                Duration::from_secs(4),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        self.device_request_seq = if self.device_request_seq == 0 {
            1
        } else {
            self.device_request_seq.wrapping_add(1).max(1)
        };
        let id = self.device_request_seq;
        if !self.state.devices.begin_action(id, kind) {
            self.state.set_transient(
                "Wait for the current device action to finish",
                Duration::from_secs(3),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        self.state.menu = None;
        if let Err(err) =
            self.devices_client
                .action(id, kind, device.device.clone(), device.mount_point.clone())
        {
            self.state.devices.finish_action(id);
            self.state.devices.error = Some(err.clone());
            self.state.set_transient(
                format!("{} not started: {err}", kind.verb()),
                Duration::from_secs(3),
                Instant::now(),
            );
        }
        self.mark_dirty();
    }

    fn activate_device(&mut self, index: usize) {
        let Some(device) = self.state.devices.devices.get(index).cloned() else {
            return;
        };
        if device.is_mounted {
            if let Some(mount) = device.mount_point {
                self.navigate_to(mount, true, true);
            }
        } else {
            self.request_device_action(index, DeviceActionKind::Mount);
        }
    }

    fn open_default_path(&mut self, path: PathBuf) {
        self.open_request_seq = self.open_request_seq.wrapping_add(1).max(1);
        let id = self.open_request_seq;
        if let Err(err) = self.open_client.open_default(id, path.clone()) {
            self.state.set_transient(
                format!(
                    "Could not open {}: {err}",
                    crate::fs::sanitize_os_str(path.as_os_str())
                ),
                Duration::from_secs(4),
                Instant::now(),
            );
        }
        self.state.menu = None;
        self.mark_dirty();
    }

    fn open_with_dialog(&mut self, path: PathBuf) {
        self.open_request_seq = self.open_request_seq.wrapping_add(1).max(1);
        let id = self.open_request_seq;
        self.state.open_with = Some(OpenWithUi {
            path: path.clone(),
            request_id: id,
            mime: None,
            apps: Vec::new(),
            selected: 0,
            loading: true,
            error: None,
        });
        self.state.menu = None;
        self.state.path_edit = None;
        if let Err(err) = self.open_client.list_apps(id, path)
            && let Some(ow) = self.state.open_with.as_mut()
        {
            ow.loading = false;
            ow.error = Some(err);
        }
        self.mark_dirty();
    }

    fn close_open_with(&mut self) {
        if self.state.open_with.take().is_some() {
            self.mark_dirty();
        }
    }

    fn launch_open_with(&mut self) {
        let Some(ow) = self.state.open_with.clone() else {
            return;
        };
        if ow.loading {
            return;
        }
        let Some(app) = ow.apps.get(ow.selected).cloned() else {
            return;
        };
        self.state.open_with = None;
        self.open_request_seq = self.open_request_seq.wrapping_add(1).max(1);
        let id = self.open_request_seq;
        if let Err(err) = self.open_client.open_with(id, ow.path, app) {
            self.state.set_transient(
                format!("Could not launch application: {err}"),
                Duration::from_secs(4),
                Instant::now(),
            );
        }
        self.mark_dirty();
    }

    fn open_properties_path(&mut self, path: PathBuf) {
        self.properties_request_seq = self.properties_request_seq.wrapping_add(1).max(1);
        let id = self.properties_request_seq;
        self.state.properties = Some(PropertiesUi {
            path: path.clone(),
            request_id: id,
            data: None,
            loading: true,
            error: None,
        });
        self.state.menu = None;
        self.state.path_edit = None;
        if let Err(err) = self.properties_client.inspect(id, path)
            && let Some(props) = self.state.properties.as_mut()
        {
            props.loading = false;
            props.error = Some(err);
        }
        self.mark_dirty();
    }

    fn request_scan_active(&self, generation: u64, path: PathBuf, sort: SortSpec) {
        let index = self.state.active_pane_side().index();
        self.scans[index].request(generation, path, sort);
    }

    fn request_scan_inactive(&self, generation: u64, path: PathBuf, sort: SortSpec) {
        let index = self.state.active_pane_side().other().index();
        self.scans[index].request(generation, path, sort);
    }

    fn reset_thumbnail_navigation_state(&mut self) {
        self.thumbnail_client.cancel();
        self.state.thumbnails.clear_live_requests();
    }

    /// Lazily request real thumbnails only for currently visible grid cards on
    /// the active pane. Decoding/caching happens off the UI thread.
    fn request_visible_thumbnails(&mut self) {
        if self.state.view != ViewMode::Grid {
            return;
        }
        if self.state.dir.is_loading() || matches!(self.state.dir.status, DirStatus::Failed(_)) {
            return;
        }
        let cols = self.layout.grid_cols.max(1);
        let rows = self.layout.visible_rows.max(1);
        let first_row = self.layout.row_first;
        let visible_len = self.state.dir.visible_len();
        let mut requested = 0usize;
        for row in first_row..first_row + rows {
            for col in 0..cols {
                if self.state.thumbnails.pending.len() >= 8 || requested >= 8 {
                    return;
                }
                let pos = row * cols + col;
                if pos >= visible_len {
                    continue;
                }
                let Some(entry) = self.state.dir.visible_entry(pos) else {
                    continue;
                };
                if entry.kind != EntryKind::File || !is_thumbnail_candidate(&entry.name) {
                    continue;
                }
                let path = entry.path_in(&self.state.dir.path);
                if self.state.thumbnails.cache.contains_key(&path)
                    || self.state.thumbnails.pending.contains_key(&path)
                    || self.state.thumbnails.failed.contains_key(&path)
                {
                    continue;
                }
                self.thumbnail_request_seq = self.thumbnail_request_seq.wrapping_add(1).max(1);
                let request_id = self.thumbnail_request_seq;
                match self.thumbnail_client.request(
                    request_id,
                    self.state.dir.generation,
                    path.clone(),
                    entry.name.clone(),
                    THUMBNAIL_MAX_DIM,
                ) {
                    Ok(()) => {
                        self.state.thumbnails.pending.insert(path, request_id);
                        requested += 1;
                    }
                    Err(_) => return,
                }
            }
        }
    }

    fn toggle_commander(&mut self) {
        let was_enabled = self.state.commander.enabled;
        let new_gen = self.state.toggle_commander_mode();
        if !was_enabled {
            if let Some(generation) = new_gen {
                let inactive = &self.state.commander.inactive;
                self.request_scan_inactive(
                    generation,
                    inactive.dir.path.clone(),
                    inactive.dir.sort,
                );
            } else if self.state.commander.initialized
                && self.state.commander.inactive.dir.entries.is_empty()
                && matches!(self.state.commander.inactive.dir.status, DirStatus::Loading)
            {
                let inactive = &self.state.commander.inactive;
                self.request_scan_inactive(
                    inactive.dir.generation,
                    inactive.dir.path.clone(),
                    inactive.dir.sort,
                );
            }
            self.state.set_transient(
                "ZET Commander active · Tab switches panes · Alt+C copy · Alt+M move",
                Duration::from_secs(3),
                Instant::now(),
            );
        } else {
            self.state.set_transient(
                "ZET Commander hidden · pane state preserved",
                Duration::from_secs(2),
                Instant::now(),
            );
        }
        self.state.menu = None;
        self.state.path_edit = None;
        self.state.focus = FocusRegion::List;
        self.state.bump_ui_revision();
        self.persist_session();
        self.mark_dirty();
    }

    fn switch_commander_pane(&mut self) {
        if !self.state.commander.enabled {
            self.state.set_transient(
                "Open ZET Commander (Ctrl+\\) to use dual panes",
                Duration::from_secs(2),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        if self.state.switch_pane_focus() {
            self.state.focus = FocusRegion::List;
            self.state.path_edit = None;
            self.state.menu = None;
            self.reveal_primary_next = true;
            let side = self.state.active_pane_side();
            if self.state.dir.entries.is_empty()
                && matches!(self.state.dir.status, DirStatus::Loading)
            {
                self.scans[side.index()].request(
                    self.state.dir.generation,
                    self.state.dir.path.clone(),
                    self.state.dir.sort,
                );
            }
            if !self.state.search_query.trim().is_empty() {
                self.state.search.active = true;
                self.state.search.loading = true;
                self.state.search.error = None;
                self.state.search.matches = None;
                self.request_search();
            } else {
                self.state.search = SearchUiState::default();
                self.state.dir.set_search_filter(None);
            }
            self.reset_thumbnail_navigation_state();
            self.state.bump_ui_revision();
            self.persist_session();
            self.mark_dirty();
        }
    }

    fn set_commander_ratio_from_pointer(&mut self, x: f32) {
        if let Some((left_side, left_rect)) = self.layout.commander_panes.first()
            && let Some((_, right_rect)) = self.layout.commander_panes.get(1)
        {
            let _ = left_side;
            let span = (right_rect.right() - left_rect.x).max(1.0);
            let ratio = ((x - left_rect.x) / span).clamp(0.28, 0.72);
            self.state.set_commander_ratio(ratio);
            self.persist_session();
            self.mark_dirty();
        }
    }

    fn commander_transfer_other_pane(&mut self, move_items: bool) {
        if !self.state.commander.enabled {
            self.state.set_transient(
                "Open ZET Commander to transfer between panes",
                Duration::from_secs(2),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        let request = match self.state.commander_transfer_request(move_items) {
            Ok(request) => request,
            Err(err) => {
                self.state
                    .set_transient(err, Duration::from_secs(2), Instant::now());
                self.mark_dirty();
                return;
            }
        };
        let source_pane = self.state.dir.path.clone();
        let destination = self.state.commander.inactive.dir.path.clone();
        self.state.set_transient(
            format!(
                "{} {} item(s): {} → {}",
                if move_items { "Moving" } else { "Copying" },
                self.state.dir.selected_count(),
                display_path(&source_pane, Some(&self.state.home)),
                display_path(&destination, Some(&self.state.home)),
            ),
            Duration::from_secs(3),
            Instant::now(),
        );
        self.submit_op(request);
    }

    fn selected_preview_path(&self) -> Option<PathBuf> {
        if self.state.is_trash() {
            return None;
        }
        let entry = self.state.dir.selected_entry()?;
        Some(entry.path_in(&self.state.dir.path))
    }

    fn open_lens_selected(&mut self) {
        let Some(path) = self.selected_preview_path() else {
            self.state.set_transient(
                "Select a file to preview with ZET Lens",
                Duration::from_secs(2),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        };
        self.open_lens_path(path, 1);
    }

    fn open_lens_path(&mut self, path: PathBuf, page: usize) {
        self.preview_request_seq = self.preview_request_seq.wrapping_add(1).max(1);
        let id = self.preview_request_seq;
        self.state.lens = crate::state::LensState {
            open: true,
            path: Some(path.clone()),
            request_id: id,
            page: page.max(1),
            loading: true,
            data: None,
            error: None,
            zoom: 1.0,
            scroll: 0,
            stale_results: self.state.lens.stale_results,
        };
        self.state.menu = None;
        self.lens_scroll_accum = 0.0;
        if let Err(err) = self.preview_client.request(id, path, page.max(1)) {
            self.state.lens.loading = false;
            self.state.lens.error = Some(err.clone());
            self.state.set_transient(
                format!("ZET Lens unavailable: {err}"),
                Duration::from_secs(3),
                Instant::now(),
            );
        }
        self.state.bump_ui_revision();
        self.mark_dirty();
    }

    fn close_lens(&mut self) {
        if self.state.lens.open {
            self.preview_client.cancel();
            self.state.lens.open = false;
            self.state.lens.loading = false;
            self.state.lens.path = None;
            self.state.lens.data = None;
            self.state.lens.error = None;
            self.lens_scroll_accum = 0.0;
            self.state.bump_ui_revision();
            self.mark_dirty();
        }
    }

    fn lens_zoom(&mut self, factor: f32) {
        if !self.state.lens.open {
            return;
        }
        self.state.lens.zoom = (self.state.lens.zoom * factor).clamp(0.25, 8.0);
        self.mark_dirty();
    }

    fn lens_request_page(&mut self, page: usize) {
        let Some(path) = self.state.lens.path.clone() else {
            return;
        };
        let page = page.max(1);
        if page == self.state.lens.page && self.state.lens.data.is_some() {
            return;
        }
        self.preview_request_seq = self.preview_request_seq.wrapping_add(1).max(1);
        let id = self.preview_request_seq;
        self.state.lens.request_id = id;
        self.state.lens.page = page;
        self.state.lens.loading = true;
        self.state.lens.error = None;
        self.lens_scroll_accum = 0.0;
        if let Err(err) = self.preview_client.request(id, path, page) {
            self.state.lens.loading = false;
            self.state.lens.error = Some(err);
        }
        self.mark_dirty();
    }

    fn lens_page_step(&mut self, delta: isize) {
        let Some(PreviewData::Pdf {
            page, page_count, ..
        }) = &self.state.lens.data
        else {
            return;
        };
        let next = (*page as isize + delta).clamp(1, *page_count as isize) as usize;
        if next != *page || self.state.lens.page != next {
            self.lens_request_page(next);
        }
    }

    /// Keep an open Lens synchronized with the active pane's primary selection.
    fn sync_lens_selection(&mut self) {
        if !self.state.lens.open || self.state.lens.loading {
            return;
        }
        let selected = self.selected_preview_path();
        match (selected, self.state.lens.path.clone()) {
            (Some(path), Some(current)) if path != current => self.open_lens_path(path, 1),
            (None, Some(_)) => {
                self.preview_client.cancel();
                self.state.lens.path = None;
                self.state.lens.data = None;
                self.state.lens.error = None;
                self.state.lens.loading = false;
                self.mark_dirty();
            }
            _ => {}
        }
    }

    fn toggle_lens(&mut self) {
        if self.state.lens.open {
            self.close_lens();
        } else {
            self.open_lens_selected();
        }
    }

    fn open_navigator(&mut self, mode: NavigatorMode) {
        let root = if self.state.is_trash() {
            self.state.home.clone()
        } else {
            self.state.dir.path.clone()
        };
        self.navigator_client.cancel();
        self.state.navigator = Some(crate::state::NavigatorUi::new(
            root,
            self.state.show_hidden,
            mode,
        ));
        self.state.menu = None;
        self.state.path_edit = None;
        self.state.bump_ui_revision();
        self.mark_dirty();
    }

    fn close_navigator(&mut self) {
        if self.state.navigator.take().is_some() {
            self.navigator_client.cancel();
            self.state.bump_ui_revision();
            self.mark_dirty();
        }
    }

    fn request_navigator(&mut self) {
        let Some(nav) = self.state.navigator.as_ref() else {
            return;
        };
        let query = nav.query.trim().to_string();
        if query.is_empty() {
            self.navigator_client.cancel();
            if let Some(nav) = self.state.navigator.as_mut() {
                nav.loading = false;
                nav.results.clear();
                nav.selected = 0;
                nav.done = false;
                nav.cancelled = false;
                nav.error = None;
                nav.truncated = None;
                nav.scanned_entries = 0;
                nav.scanned_bytes = 0;
                nav.total_results = 0;
            }
            self.mark_dirty();
            return;
        }
        let root = {
            let nav = self.state.navigator.as_ref().unwrap();
            nav.root_edit
                .as_ref()
                .and_then(|edit| edit.resolve(&self.state.home, &self.state.dir.path).ok())
                .unwrap_or_else(|| nav.root.clone())
        };
        self.navigator_request_seq = self.navigator_request_seq.wrapping_add(1).max(1);
        let request_id = self.navigator_request_seq;
        let Some(nav) = self.state.navigator.as_mut() else {
            return;
        };
        nav.request_id = request_id;
        nav.root = root.clone();
        nav.loading = true;
        nav.done = false;
        nav.cancelled = false;
        nav.error = None;
        nav.results.clear();
        nav.selected = 0;
        nav.scanned_entries = 0;
        nav.scanned_bytes = 0;
        nav.total_results = 0;
        nav.truncated = None;
        let request = NavigatorRequest {
            request_id,
            root,
            query,
            mode: nav.mode,
            include_hidden: nav.include_hidden,
            exclusions: nav.exclusions.clone(),
            test_delay_per_entry: None,
        };
        if let Err(err) = self.navigator_client.request(request) {
            nav.loading = false;
            nav.error = Some(err.clone());
            nav.done = true;
        }
        self.mark_dirty();
    }

    fn activate_navigator_selection(&mut self) {
        let Some(nav) = self.state.navigator.as_ref() else {
            return;
        };
        let Some(result) = nav.results.get(nav.selected).cloned() else {
            return;
        };
        // Navigator results are navigation hints only; the rescan of the
        // destination directory resolves authoritative entry identities.
        self.close_navigator();
        if result.is_dir {
            self.navigate_to(result.path, true, true);
        } else if let Some(parent) = result.path.parent() {
            let name = result.path.file_name().map(OsString::from);
            self.navigate_to(parent.to_path_buf(), true, true);
            self.state.dir.pending_select = name;
            self.reveal_primary_next = true;
            self.mark_dirty();
        }
    }

    fn open_palette(&mut self) {
        self.state.palette = Some(crate::state::PaletteUi::default());
        self.state.menu = None;
        self.state.path_edit = None;
        self.state.bump_ui_revision();
        self.mark_dirty();
    }

    fn close_palette(&mut self) {
        if self.state.palette.take().is_some() {
            self.state.bump_ui_revision();
            self.mark_dirty();
        }
    }

    fn execute_palette_command(&mut self, event_loop: &dyn ActiveEventLoop, id: CommandId) {
        self.close_palette();
        match id {
            CommandId::ToggleCommander => self.toggle_commander(),
            CommandId::ToggleLens => self.toggle_lens(),
            CommandId::OpenFuzzyNavigator => self.open_navigator(NavigatorMode::Fuzzy),
            CommandId::OpenContentNavigator => self.open_navigator(NavigatorMode::Content),
            CommandId::SearchFolder => {
                if !self.state.search.active {
                    self.toggle_search();
                } else {
                    self.close_search();
                }
            }
            CommandId::ToggleHidden => self.toggle_hidden(),
            CommandId::ViewList => self.set_view(ViewMode::List),
            CommandId::ViewGrid => self.set_view(ViewMode::Grid),
            CommandId::ToggleRail => self.toggle_rail(),
            CommandId::ToggleInspector => self.toggle_inspector(),
            CommandId::NewTab => self.new_tab(),
            CommandId::DuplicateTab => self.duplicate_current_tab(),
            CommandId::CloseTab => {
                let active = self.state.active_tab;
                self.close_tab_index(active, event_loop);
            }
            CommandId::ReopenClosedTab => self.reopen_closed_tab(),
            CommandId::NewFolder => self.open_new_dialog(true),
            CommandId::NewFile => self.open_new_dialog(false),
            CommandId::Rename => self.open_rename_dialog(),
            CommandId::Properties => self.open_properties_selected(),
            CommandId::OpenWith => {
                if let Some(path) = self.selected_preview_path() {
                    self.open_with_dialog(path);
                }
            }
            CommandId::BrowseArchive => {
                if self.state.dir.selected_entry().is_some_and(|entry| {
                    crate::ops::archive::kind_from_extension(Path::new(&entry.name)).is_some()
                }) {
                    let path = self.state.dir.path.join(
                        self.state
                            .dir
                            .selected_entry()
                            .map(|e| e.name.clone())
                            .unwrap_or_default(),
                    );
                    self.open_archive_browser(path);
                }
            }
            CommandId::AddBookmark => self.add_bookmark_current(),
            CommandId::CopySelection => self.copy_or_cut_selection(true, event_loop),
            CommandId::CutSelection => self.copy_or_cut_selection(false, event_loop),
            CommandId::Paste => self.paste_internal_or_system(event_loop),
            CommandId::MoveToTrash => self.move_selection_to_trash(),
            CommandId::CommanderCopyOther => self.commander_transfer_other_pane(false),
            CommandId::CommanderMoveOther => self.commander_transfer_other_pane(true),
            CommandId::SwitchPane => self.switch_commander_pane(),
            CommandId::LensZoomIn => self.lens_zoom(1.25),
            CommandId::LensZoomOut => self.lens_zoom(0.8),
            CommandId::LensPrevPage => self.lens_page_step(-1),
            CommandId::LensNextPage => self.lens_page_step(1),
            CommandId::Refresh => self.refresh_all(),
            CommandId::OperationsCenter => {
                self.state.ops.open = true;
                self.mark_dirty();
            }
            CommandId::OpenBatchRename => self.open_power(PowerTab::BatchRename),
            CommandId::OpenCompare => self.open_power(PowerTab::Compare),
            CommandId::OpenDuplicates => self.open_power(PowerTab::Duplicates),
            CommandId::OpenStorage => self.open_power(PowerTab::Storage),
            CommandId::OpenCollections => self.open_power(PowerTab::Collections),
            CommandId::OpenRecovery => self.open_power(PowerTab::Recovery),
        }
    }

    fn open_properties_selected(&mut self) {
        if self.state.is_trash() {
            self.state.set_transient(
                "Restore a trashed item before opening properties",
                Duration::from_secs(2),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        let path = self
            .state
            .dir
            .selected_entry()
            .map(|entry| entry.path_in(&self.state.dir.path))
            .unwrap_or_else(|| self.state.dir.path.clone());
        self.open_properties_path(path);
    }

    fn close_properties(&mut self) {
        if self.state.properties.take().is_some() {
            self.properties_client.cancel();
            self.mark_dirty();
        }
    }

    fn open_archive_browser(&mut self, path: PathBuf) {
        if crate::ops::archive::kind_from_extension(&path).is_none() {
            self.state.set_transient(
                format!(
                    "Unsupported archive format: {} (supported: .tar, .tar.gz/.tgz, .zip)",
                    crate::fs::sanitize_os_str(path.as_os_str())
                ),
                Duration::from_secs(4),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        let destination = path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.state.dir.path.clone());
        self.archive_request_seq = self.archive_request_seq.wrapping_add(1).max(1);
        let id = self.archive_request_seq;
        self.state.archive_browser = Some(ArchiveUi {
            path: path.clone(),
            request_id: id,
            destination: destination.clone(),
            kind: None,
            entries: Vec::new(),
            selected: HashSet::new(),
            cursor: 0,
            scroll: 0,
            button_focus: None,
            loading: true,
            error: None,
        });
        self.state.menu = None;
        self.state.path_edit = None;
        if let Err(err) = self.archive_client.list(id, path, destination)
            && let Some(archive) = self.state.archive_browser.as_mut()
        {
            archive.loading = false;
            archive.error = Some(err);
        }
        self.mark_dirty();
    }

    fn close_archive_browser(&mut self) {
        if self.state.archive_browser.take().is_some() {
            self.archive_client.cancel();
            self.mark_dirty();
        }
    }

    fn archive_move_cursor(&mut self, delta: isize, page: Option<usize>) {
        let Some(archive) = self.state.archive_browser.as_mut() else {
            return;
        };
        if archive.entries.is_empty() {
            return;
        }
        let len = archive.entries.len();
        let step = page.unwrap_or(1) as isize;
        archive.cursor = if let Some(page) = page {
            if delta < 0 {
                archive.cursor.saturating_sub(page)
            } else {
                (archive.cursor + page).min(len - 1)
            }
        } else {
            (archive.cursor as isize + delta).clamp(0, len as isize - 1) as usize
        };
        let _ = step;
        if archive.cursor < archive.scroll {
            archive.scroll = archive.cursor;
        } else if archive.cursor >= archive.scroll + 10 {
            archive.scroll = archive.cursor.saturating_sub(9);
        }
        self.mark_dirty();
    }

    fn toggle_archive_entry(&mut self) {
        let Some(archive) = self.state.archive_browser.as_ref() else {
            return;
        };
        let Some(entry) = archive.entries.get(archive.cursor) else {
            return;
        };
        if let Some(reason) = &entry.unsafe_reason {
            let msg = format!("Unsafe archive entry cannot be extracted: {reason}");
            if let Some(archive) = self.state.archive_browser.as_mut() {
                archive.error = Some(msg);
            }
            self.mark_dirty();
            return;
        }
        let idx = entry.index;
        if let Some(archive) = self.state.archive_browser.as_mut() {
            if archive.selected.contains(&idx) {
                archive.selected.remove(&idx);
            } else {
                archive.selected.insert(idx);
            }
        }
        self.mark_dirty();
    }

    fn select_all_archive_entries(&mut self) {
        if let Some(archive) = self.state.archive_browser.as_mut() {
            let safe: Vec<usize> = archive
                .entries
                .iter()
                .filter(|e| e.is_extractable())
                .map(|e| e.index)
                .collect();
            if archive.selected.len() == safe.len() {
                archive.selected.clear();
            } else {
                archive.selected = safe.into_iter().collect();
            }
        }
        self.mark_dirty();
    }

    fn submit_archive_extract(&mut self, selected_only: bool) {
        let Some(archive) = self.state.archive_browser.clone() else {
            return;
        };
        if archive.loading {
            return;
        }
        if let Some(err) = &archive.error {
            self.state.set_transient(
                format!("Extraction unavailable: {err}"),
                Duration::from_secs(3),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        if archive.entries.is_empty() {
            self.state.set_transient(
                "Archive contains no entries to extract",
                Duration::from_secs(2),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        let selection = if selected_only {
            let mut names = Vec::new();
            for entry in &archive.entries {
                if archive.selected.contains(&entry.index) {
                    if let Some(reason) = &entry.unsafe_reason {
                        self.state.set_transient(
                            format!("Cannot extract unsafe entry: {reason}"),
                            Duration::from_secs(3),
                            Instant::now(),
                        );
                        self.mark_dirty();
                        return;
                    }
                    names.push(entry.name.clone());
                }
            }
            if names.is_empty() {
                self.state.set_transient(
                    "Select archive entries to extract first",
                    Duration::from_secs(2),
                    Instant::now(),
                );
                self.mark_dirty();
                return;
            }
            Some(names)
        } else {
            if let Some(entry) = archive
                .entries
                .iter()
                .find(|entry| entry.unsafe_reason.is_some())
            {
                self.state.set_transient(
                    format!(
                        "Cannot extract whole archive: {} ({})",
                        entry.display_name(),
                        entry.unsafe_reason.as_deref().unwrap_or("unsafe entry")
                    ),
                    Duration::from_secs(4),
                    Instant::now(),
                );
                self.mark_dirty();
                return;
            }
            None
        };
        self.close_archive_browser();
        let req = OperationRequest::extract_archive(archive.path, archive.destination, selection);
        self.submit_op(req);
    }

    fn view_columns(&self) -> usize {
        if self.state.view == ViewMode::Grid {
            self.layout.grid_cols.max(1)
        } else {
            1
        }
    }

    fn set_view(&mut self, view: ViewMode) {
        if self.state.view == view {
            return;
        }
        self.state.view = view;
        self.state.menu = None;
        self.reveal_primary_next = true;
        self.save_prefs();
        self.persist_session();
        self.mark_dirty();
    }

    fn toggle_hidden(&mut self) {
        let show = !self.state.show_hidden;
        self.state.set_show_hidden(show);
        self.state.menu = None;
        self.reveal_primary_next = true;
        if self.state.search.active {
            self.request_search();
        }
        self.save_prefs();
        self.persist_session();
        self.mark_dirty();
    }

    fn begin_path_edit(&mut self) {
        if self.state.search.active {
            self.clear_search_state();
        }
        let path = if self.state.is_trash() {
            self.state
                .back
                .iter()
                .rev()
                .find(|p| !is_trash_path(p))
                .cloned()
                .unwrap_or_else(|| self.state.home.clone())
        } else {
            self.state.dir.path.clone()
        };
        let mut edit = PathEdit::for_path(&path);
        // Standard "go to location" behavior: typing immediately replaces the
        // current path instead of appending to it.
        edit.select_all();
        self.state.path_edit = Some(edit);
        self.state.menu = None;
        self.mark_dirty();
    }

    fn cancel_path_edit(&mut self) {
        if self.state.path_edit.take().is_some() {
            self.mark_dirty();
        }
    }

    fn submit_path_edit(&mut self) {
        let Some(edit) = self.state.path_edit.as_ref() else {
            return;
        };
        let resolved = edit.resolve(&self.state.home, &self.state.dir.path);
        match resolved {
            Ok(path) => {
                self.state.path_edit = None;
                self.navigate_to(path, true, true);
            }
            Err(message) => {
                if let Some(edit) = self.state.path_edit.as_mut() {
                    edit.error = Some(message);
                }
                self.mark_dirty();
            }
        }
    }

    fn update_hover(&mut self) {
        let (x, y) = self.state.pointer;
        let hover = ui::hit_test(&self.layout, &self.state, x, y);
        let hover = if hover == Some(Target::CloseMenu) {
            None
        } else {
            hover
        };
        if hover != self.state.hover {
            self.state.hover = hover;
            self.update_cursor();
            self.mark_dirty();
        }
    }

    fn update_cursor(&mut self) {
        if let Some(window) = &self.window {
            let cursor = if self.state.hover.is_some() || self.dnd_active_id.is_some() {
                Cursor::from(CursorIcon::Pointer)
            } else {
                Cursor::from(CursorIcon::Default)
            };
            window.window.set_cursor(cursor);
        }
    }

    fn focusable_rail(&self) -> bool {
        self.layout.rail.is_some()
    }

    // -----------------------------------------------------------------
    // Navigation
    // -----------------------------------------------------------------

    fn navigate_to(&mut self, path: PathBuf, push_history: bool, close_drawers: bool) {
        if is_trash_path(&path) {
            self.enter_trash(push_history, close_drawers);
            return;
        }
        let path = absolutize(&path);
        if path == self.state.dir.path {
            self.refresh_dir_only();
            return;
        }
        if self.state.search.active || !self.state.search_query.is_empty() {
            self.clear_search_state();
        }
        if push_history {
            if self.state.back.len() >= 256 {
                self.state.back.remove(0);
            }
            self.state.back.push(self.state.dir.path.clone());
            self.state.forward.clear();
        }
        let sort = self.state.dir.sort;
        let generation = self.state.next_generation();
        let mut new_dir = DirState::new(path.clone());
        new_dir.generation = generation;
        new_dir.sort = sort;
        new_dir.show_hidden = self.state.show_hidden;
        self.state.dir = new_dir;
        self.state.drag_pending = None;
        self.state.dnd_hover = false;
        self.state.path_edit = None;
        self.state.menu = None;
        self.state.last_click = None;
        self.pending_drop_path = None;
        if close_drawers {
            self.state.rail_overlay = false;
            self.state.inspector_overlay = false;
            if self.state.focus == FocusRegion::Rail {
                self.state.focus = FocusRegion::List;
            }
        }
        let now = Instant::now();
        self.scan_requested_at = Some(now);
        self.first_batch_at = None;
        self.complete_at = None;
        self.scan_complete_seen = false;
        self.scan_outcome_failed = false;
        self.reset_thumbnail_navigation_state();
        self.request_scan_active(generation, path.clone(), sort);
        self.state.record_recent(&path);
        self.state.bump_ui_revision();
        self.persist_session();
        self.mark_dirty();
    }

    fn enter_trash(&mut self, push_history: bool, close_drawers: bool) {
        if self.state.search.active || !self.state.search_query.is_empty() {
            self.clear_search_state();
        }
        if !self.state.is_trash() && push_history {
            if self.state.back.len() >= 256 {
                self.state.back.remove(0);
            }
            self.state.back.push(self.state.dir.path.clone());
            self.state.forward.clear();
        }
        let generation = self.state.next_generation();
        let sort = self.state.dir.sort;
        let mut dir = DirState::new(trash_view_path());
        dir.generation = generation;
        dir.sort = sort;
        dir.show_hidden = true;
        dir.status = DirStatus::Loading;
        self.state.dir = dir;
        self.state.menu = None;
        self.state.path_edit = None;
        self.state.last_click = None;
        self.state.drag_pending = None;
        self.state.dnd_hover = false;
        if close_drawers {
            self.state.rail_overlay = false;
            self.state.inspector_overlay = false;
            if self.state.focus == FocusRegion::Rail {
                self.state.focus = FocusRegion::List;
            }
        }
        self.state.bump_ui_revision();
        self.persist_session();
        self.request_trash_list();
    }

    fn request_trash_list(&mut self) {
        self.state.ops_request_seq = self.state.ops_request_seq.wrapping_add(1);
        let req_id = self.state.ops_request_seq;
        self.state.trash.loading = true;
        self.state.trash.error = None;
        self.state.trash.request_id = req_id;
        if let Err(err) = self.ops.list_trash(req_id) {
            self.state.trash.loading = false;
            self.state.trash.error = Some(err.clone());
            self.state.set_transient(
                format!("Trash listing failed: {err}"),
                Duration::from_secs(3),
                Instant::now(),
            );
        }
        self.mark_dirty();
    }

    fn go_back(&mut self) {
        let Some(previous) = self.state.back.pop() else {
            return;
        };
        let current = self.state.dir.path.clone();
        if self.state.forward.len() >= 256 {
            self.state.forward.remove(0);
        }
        self.state.forward.push(current);
        self.navigate_to(previous, false, true);
    }

    fn go_forward(&mut self) {
        let Some(next) = self.state.forward.pop() else {
            return;
        };
        let current = self.state.dir.path.clone();
        if self.state.back.len() >= 256 {
            self.state.back.remove(0);
        }
        self.state.back.push(current);
        self.navigate_to(next, false, true);
    }

    fn go_up(&mut self) {
        if self.state.is_trash() {
            return;
        }
        let Some(parent) = self.state.dir.path.parent() else {
            return;
        };
        let parent = parent.to_path_buf();
        if parent == self.state.dir.path {
            return;
        }
        self.navigate_to(parent, true, true);
    }

    fn refresh_dir_only(&mut self) {
        if self.state.is_trash() {
            self.request_trash_list();
            return;
        }
        let (generation, path, sort) = self.state.begin_active_refresh();
        let now = Instant::now();
        self.state.menu = None;
        self.state.path_edit = None;
        self.reveal_primary_next = true;
        self.scan_requested_at = Some(now);
        self.first_batch_at = None;
        self.complete_at = None;
        self.scan_complete_seen = false;
        self.scan_outcome_failed = false;
        self.reset_thumbnail_navigation_state();
        self.request_scan_active(generation, path, sort);
        self.mark_dirty();
    }

    /// Refresh the inactive Commander pane with a fresh generation while
    /// preserving its navigation history, view mode, sort, selection and
    /// scroll position. Uses the inactive pane's scan client; the active pane
    /// and its benchmark/thumbnail/scan state are untouched.
    fn refresh_inactive_pane(&mut self) {
        let Some((generation, path, sort)) = self.state.begin_inactive_refresh() else {
            return;
        };
        self.request_scan_inactive(generation, path, sort);
        self.mark_dirty();
    }

    fn reload_theme(&mut self) {
        let theme = load_current_theme();
        let changed =
            theme.palette != self.state.theme.palette || theme.label() != self.state.theme.label();
        eprintln!(
            "zet-files: theme loaded: {} ({})",
            theme.label(),
            theme.origin_detail()
        );
        self.state.theme = theme;
        if changed && let Some(renderer) = &mut self.renderer {
            let palette = self.state.theme.palette.clone();
            renderer.set_icon_atlas(&IconAtlas::build(&palette));
        }
    }

    fn refresh_all(&mut self) {
        self.reload_theme();
        self.refresh_bookmarks();
        self.refresh_devices();
        self.refresh_dir_only();
    }

    fn activate_selected(&mut self) {
        let Some(entry) = self.state.dir.selected_entry() else {
            return;
        };
        let name = entry.name.clone();
        let kind = entry.kind;
        if self.state.is_trash() {
            self.state.set_transient(
                "Trash items can be restored from the context menu (Shift+F10)",
                Duration::from_secs(3),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        let path = self.state.dir.path.join(&name);
        if kind == EntryKind::Directory {
            self.navigate_to(path, true, true);
        } else if crate::ops::archive::kind_from_extension(Path::new(&name)).is_some() {
            self.open_archive_browser(path);
        } else {
            self.open_default_path(path);
        }
    }

    fn activate_place(&mut self, index: usize, focus_list: bool) {
        let Some(place) = self.state.places.get(index).cloned() else {
            return;
        };
        self.state.rail_cursor = index;
        let overlay = self.layout.rail_overlay;
        if place.path != self.state.dir.path {
            self.navigate_to(place.path, true, true);
        } else if overlay {
            self.state.rail_overlay = false;
        } else if is_trash_path(&place.path) {
            self.refresh_dir_only();
        }
        if focus_list || overlay {
            self.state.focus = FocusRegion::List;
        }
        self.mark_dirty();
    }

    fn toggle_rail(&mut self) {
        let w = self.state.viewport.0;
        if self.state.rail_docked_at(w) {
            self.state.rail_docked = false;
            self.layout.rail_docked = false;
            if self.state.focus == FocusRegion::Rail {
                self.state.focus = FocusRegion::List;
            }
            self.save_prefs();
        } else if self.state.rail_overlay_at(w) {
            self.state.rail_overlay = false;
            if self.state.focus == FocusRegion::Rail {
                self.state.focus = FocusRegion::List;
            }
        } else if w >= ui::RAIL_DOCK_MIN_WIDTH {
            self.state.rail_docked = true;
            self.save_prefs();
        } else {
            self.state.rail_overlay = true;
            self.state.inspector_overlay = false;
            self.state.focus = FocusRegion::Rail;
            self.state.rail_cursor = self
                .state
                .places
                .iter()
                .position(|p| p.path == self.state.dir.path)
                .unwrap_or(
                    self.state
                        .rail_cursor
                        .min(self.state.places.len().saturating_sub(1)),
                );
            self.ensure_rail_cursor_visible();
        }
        self.mark_dirty();
    }

    fn collapse_rail(&mut self) {
        if self.layout.rail_overlay {
            self.state.rail_overlay = false;
            if self.state.focus == FocusRegion::Rail {
                self.state.focus = FocusRegion::List;
            }
        } else {
            self.state.rail_docked = false;
            self.layout.rail_docked = false;
            if self.state.focus == FocusRegion::Rail {
                self.state.focus = FocusRegion::List;
            }
            self.save_prefs();
        }
        self.mark_dirty();
    }

    fn toggle_inspector(&mut self) {
        let w = self.state.viewport.0;
        if self.state.inspector_docked_at(w) {
            self.state.inspector_docked = false;
            self.layout.inspector_docked = false;
            self.save_prefs();
        } else if self.state.inspector_overlay_at(w) {
            self.state.inspector_overlay = false;
        } else if w >= ui::INSPECTOR_DOCK_MIN_WIDTH {
            self.state.inspector_docked = true;
            self.save_prefs();
        } else {
            self.state.inspector_overlay = true;
            self.state.rail_overlay = false;
            if self.state.focus == FocusRegion::Rail {
                self.state.focus = FocusRegion::List;
            }
        }
        self.mark_dirty();
    }

    fn collapse_inspector(&mut self) {
        if self.layout.inspector_overlay {
            self.state.inspector_overlay = false;
        } else {
            self.state.inspector_docked = false;
            self.layout.inspector_docked = false;
            self.save_prefs();
        }
        self.mark_dirty();
    }

    fn show_inspector(&mut self) {
        if !self.state.inspector_visible() {
            self.toggle_inspector();
        }
        self.mark_dirty();
    }

    fn close_overlays(&mut self) {
        self.state.rail_overlay = false;
        self.state.inspector_overlay = false;
        if self.state.focus == FocusRegion::Rail {
            self.state.focus = FocusRegion::List;
        }
        self.mark_dirty();
    }

    fn cycle_focus(&mut self, reverse: bool) {
        let rail_visible = self.focusable_rail();
        if !rail_visible {
            self.state.focus = FocusRegion::List;
            return;
        }
        match self.state.focus {
            FocusRegion::List => {
                if reverse {
                    self.state.focus = FocusRegion::List;
                } else {
                    self.state.focus = FocusRegion::Rail;
                    if self.layout.rail_overlay {
                        self.state.focus = FocusRegion::List;
                        self.state.rail_overlay = false;
                    } else {
                        self.state.rail_cursor = self
                            .state
                            .places
                            .iter()
                            .position(|p| p.path == self.state.dir.path)
                            .unwrap_or(
                                self.state
                                    .rail_cursor
                                    .min(self.state.places.len().saturating_sub(1)),
                            );
                        self.ensure_rail_cursor_visible();
                    }
                }
            }
            FocusRegion::Rail => {
                self.state.focus = FocusRegion::List;
                if self.layout.rail_overlay {
                    self.state.rail_overlay = false;
                }
            }
        }
        self.mark_dirty();
    }

    fn set_sort(&mut self, spec: SortSpec) {
        if self.state.dir.sort == spec {
            return;
        }
        self.state.dir.sort = spec;
        self.state.menu = None;
        // Sorting always runs on the scan worker; the UI applies the returned
        // permutation in O(n) without comparing keys on the UI thread.
        self.next_sort_request_id = self.next_sort_request_id.wrapping_add(1);
        // Safe while loading too: the worker processes the queued scan first,
        // retains its keys, then computes this sort against the same display
        // order the UI applied on completion.
        let scan_index = self.state.active_pane_side().index();
        self.scans[scan_index].request_sort(
            self.state.dir.generation,
            self.next_sort_request_id,
            spec,
        );
        self.reveal_primary_next = true;
        self.save_prefs();
        self.mark_dirty();
    }

    fn ensure_rail_cursor_visible(&mut self) {
        let Some(area) = self.layout.rail_area else {
            return;
        };
        let entries = rail_entries(&self.state);
        if entries.is_empty() {
            return;
        }
        self.state.rail_cursor = self.state.rail_cursor.min(entries.len() - 1);
        let Some(row_top) = rail_entry_row_top(&self.state, self.state.rail_cursor) else {
            return;
        };
        let row_h = match entries[self.state.rail_cursor] {
            RailEntry::Device(_) => 50.0,
            _ => 34.0,
        };
        let row_bottom = row_top + row_h;
        if row_top < self.state.rail_scroll {
            self.state.rail_scroll = row_top;
        } else if row_bottom > self.state.rail_scroll + area.h {
            self.state.rail_scroll = row_bottom - area.h;
        }
        self.state.rail_scroll = self
            .state
            .rail_scroll
            .clamp(0.0, self.layout.rail_max_scroll());
        let _ = (rail_row_height, rail_rows);
    }

    fn move_rail_cursor(&mut self, delta: isize) {
        let len = rail_entries(&self.state).len();
        if len == 0 {
            return;
        }
        let max = len as isize - 1;
        let next = (self.state.rail_cursor as isize + delta).clamp(0, max) as usize;
        self.state.rail_cursor = next;
        self.ensure_rail_cursor_visible();
        self.mark_dirty();
    }

    // -----------------------------------------------------------------
    // Safe file operations, dialogs, Trash and progress center
    // -----------------------------------------------------------------

    fn submit_op(&mut self, request: OperationRequest) {
        self.state.menu = None;
        match self.state.submit_operation(&self.ops, request) {
            Ok(_job_id) => {
                self.state.ops.open = true;
                self.state.dialog = None;
                self.mark_dirty();
            }
            Err(err) => {
                self.state.set_transient(
                    format!("Operation not started: {err}"),
                    Duration::from_secs(3),
                    Instant::now(),
                );
                self.mark_dirty();
            }
        }
    }

    fn open_new_dialog(&mut self, folder: bool) {
        if self.state.is_trash() {
            self.state.set_transient(
                "Cannot create items in Trash",
                Duration::from_secs(2),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        if self.state.conflict.is_some() {
            return;
        }
        let kind = if folder {
            DialogKind::NewFolder {
                name: PathEdit::new(String::new()),
            }
        } else {
            DialogKind::NewFile {
                name: PathEdit::new(String::new()),
            }
        };
        self.state.dialog = Some(DialogState {
            kind,
            error: None,
            focus_button: 0,
        });
        self.state.menu = None;
        self.state.path_edit = None;
        self.state.ops.open = false;
        self.mark_dirty();
    }

    fn open_rename_dialog(&mut self) {
        if self.state.is_trash() {
            self.state.set_transient(
                "Restore a trashed item before renaming it",
                Duration::from_secs(2),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        let Some(entry) = self.state.dir.selected_entry() else {
            self.state.set_transient(
                "Select one item to rename",
                Duration::from_secs(2),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        };
        if self.state.dir.selected_count() != 1 {
            self.state.set_transient(
                "Rename one item at a time",
                Duration::from_secs(2),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        let name = entry.name.clone();
        let source = self.state.dir.path.join(&name);
        let (initial, non_utf8) = match name.to_str() {
            Some(text) => (text.to_string(), false),
            None => (String::new(), true),
        };
        self.state.dialog = Some(DialogState {
            kind: DialogKind::Rename {
                source,
                original: name,
                name: PathEdit::new(initial),
                non_utf8,
            },
            error: None,
            focus_button: 0,
        });
        self.state.menu = None;
        self.state.ops.open = false;
        self.mark_dirty();
    }

    fn submit_dialog(&mut self) {
        let Some(dialog) = self.state.dialog.clone() else {
            return;
        };
        let set_error = |this: &mut Self, error: String| {
            if let Some(d) = this.state.dialog.as_mut() {
                d.error = Some(error);
            }
            this.mark_dirty();
        };
        match &dialog.kind {
            DialogKind::NewFile { name } | DialogKind::NewFolder { name } => {
                let os_name = OsString::from(name.text.clone());
                if let Err(err) = validate_new_name(&os_name) {
                    set_error(self, err);
                    return;
                }
                let dest = self.state.dir.path.clone();
                let req = if matches!(dialog.kind, DialogKind::NewFolder { .. }) {
                    OperationRequest::create_folder(dest, os_name)
                } else {
                    OperationRequest::create_file(dest, os_name)
                };
                self.state.dialog = None;
                self.submit_op(req);
            }
            DialogKind::Rename {
                source,
                original,
                name,
                non_utf8,
            } => {
                if *non_utf8 && name.text.is_empty() {
                    set_error(
                        self,
                        "Enter a new UTF-8 name (the current name is not UTF-8)".to_string(),
                    );
                    return;
                }
                let os_name = OsString::from(name.text.clone());
                if let Err(err) = validate_new_name(&os_name) {
                    set_error(self, err);
                    return;
                }
                if &os_name == original {
                    set_error(self, "New name is the same as the current name".to_string());
                    return;
                }
                let req = OperationRequest::rename(source.clone(), os_name);
                self.state.dialog = None;
                self.submit_op(req);
            }
            DialogKind::BookmarkName { id, name } => {
                if let Err(err) = crate::bookmarks::Bookmarks::validate_label(&name.text) {
                    set_error(self, err);
                    return;
                }
                if let Err(err) = self.state.bookmarks.rename(*id, &name.text) {
                    set_error(self, err);
                    return;
                }
                self.state.dialog = None;
                self.save_bookmarks();
                self.state.set_transient(
                    "Bookmark renamed",
                    Duration::from_secs(2),
                    Instant::now(),
                );
                self.mark_dirty();
            }
        }
    }

    fn cancel_dialog(&mut self) {
        if self.state.dialog.take().is_some() {
            self.mark_dirty();
        }
    }

    fn copy_or_cut_selection(&mut self, copy: bool, event_loop: &dyn ActiveEventLoop) {
        if self.state.is_trash() {
            self.state.set_transient(
                "Trash items can only be restored, not cut or copied out through the clipboard",
                Duration::from_secs(2),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        let paths = self.selected_paths();
        if paths.is_empty() {
            self.state.set_transient(
                "Select an item first",
                Duration::from_secs(2),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        let count = paths.len();
        self.state.clipboard = Some(FileClipboard {
            paths: paths.clone(),
            cut: !copy,
        });
        let system_message = if copy {
            format!("Copied path of {count} item(s) to clipboard")
        } else {
            format!("Cut {count} item(s) — paste to move")
        };
        match event_loop.set_clipboard(send_data_for_paths(paths)) {
            Ok(()) => {
                self.state
                    .set_transient(system_message, Duration::from_secs(2), Instant::now())
            }
            Err(err) => self.state.set_transient(
                format!("File clipboard ready; system clipboard unavailable: {err}"),
                Duration::from_secs(3),
                Instant::now(),
            ),
        }
        self.state.menu = None;
        self.mark_dirty();
    }

    fn paste_internal_or_system(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.state.is_trash() {
            self.state.set_transient(
                "Cannot paste into Trash — navigate to a folder first",
                Duration::from_secs(2),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        if let Some(clip) = self.state.clipboard.clone()
            && !clip.paths.is_empty()
        {
            let req = if clip.cut {
                OperationRequest::move_items(
                    clip.paths.clone(),
                    self.state.dir.path.clone(),
                    ConflictPolicy::Ask,
                )
            } else {
                OperationRequest::copy(
                    clip.paths.clone(),
                    self.state.dir.path.clone(),
                    ConflictPolicy::Ask,
                )
            };
            self.submit_op(req);
            return;
        }
        self.start_file_paste_fetch(event_loop);
    }

    fn start_file_paste_fetch(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.file_paste_fetch_serial.is_some() {
            return;
        }
        let toast = |this: &mut Self, message: String| {
            this.state
                .set_transient(message, Duration::from_secs(3), Instant::now());
            this.mark_dirty();
        };
        match event_loop.clipboard() {
            Ok(Some(id)) => {
                let (has_uri, has_plain) = match event_loop.data_transfer(id) {
                    Ok(dt) => (
                        dt.has_type(&TypeHint::UriList),
                        dt.has_type(&TypeHint::Plaintext),
                    ),
                    Err(err) => {
                        toast(self, format!("Clipboard unavailable: {err}"));
                        return;
                    }
                };
                let hint = if has_uri {
                    TypeHint::UriList
                } else if has_plain {
                    TypeHint::Plaintext
                } else {
                    toast(self, "Clipboard has no files to paste".to_string());
                    return;
                };
                match event_loop.fetch_data_transfer(id, &hint) {
                    Ok(serial) => self.file_paste_fetch_serial = Some(serial),
                    Err(err) => toast(self, format!("Clipboard unavailable: {err}")),
                }
            }
            Ok(None) => toast(self, "Clipboard is empty — nothing to paste".to_string()),
            Err(err) => toast(self, format!("Clipboard unavailable: {err}")),
        }
    }

    fn move_selection_to_trash(&mut self) {
        if self.state.is_trash() {
            return;
        }
        let paths = self.selected_paths();
        if paths.is_empty() {
            self.state.set_transient(
                "Select an item first",
                Duration::from_secs(2),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        let req = OperationRequest::trash(paths, ConflictPolicy::Ask);
        self.submit_op(req);
    }

    fn restore_trash_selection(&mut self) {
        if !self.state.is_trash() {
            return;
        }
        let mut entries = self.state.selected_trash_entries();
        if entries.is_empty()
            && let Some(entry) = self.state.dir.selected_entry()
            && let Some(t) = self.state.trash_entry(&entry.name)
        {
            entries.push(t.clone());
        }
        if entries.is_empty() {
            self.state.set_transient(
                "Select a trashed item to restore",
                Duration::from_secs(2),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        self.state.menu = None;
        for entry in entries {
            let req = OperationRequest::restore(entry.files_path(), None, ConflictPolicy::Ask);
            match self.state.submit_operation(&self.ops, req) {
                Ok(_) => self.state.ops.open = true,
                Err(err) => {
                    self.state.set_transient(
                        format!("Restore not started: {err}"),
                        Duration::from_secs(3),
                        Instant::now(),
                    );
                    break;
                }
            }
        }
        self.mark_dirty();
    }

    fn resolve_conflict_button(&mut self, index: usize) {
        let Some(conflict) = self.state.conflict.clone() else {
            return;
        };
        match index {
            0 => {
                let decision = ConflictDecision {
                    choice: ConflictChoice::Replace,
                    apply_to_remaining: conflict.apply_all,
                };
                self.ops.resolve_conflict(
                    conflict.prompt.job_id,
                    conflict.prompt.conflict_id,
                    decision,
                );
            }
            1 => {
                let decision = ConflictDecision {
                    choice: ConflictChoice::Skip,
                    apply_to_remaining: conflict.apply_all,
                };
                self.ops.resolve_conflict(
                    conflict.prompt.job_id,
                    conflict.prompt.conflict_id,
                    decision,
                );
            }
            2 => {
                let decision = ConflictDecision {
                    choice: ConflictChoice::KeepBoth,
                    apply_to_remaining: conflict.apply_all,
                };
                self.ops.resolve_conflict(
                    conflict.prompt.job_id,
                    conflict.prompt.conflict_id,
                    decision,
                );
            }
            _ => {
                self.ops.cancel(conflict.prompt.job_id);
            }
        }
        self.state.conflict = None;
        self.mark_dirty();
    }

    fn process_op_events(&mut self) -> bool {
        self.ops.begin_drain();
        let mut changed = false;
        while let Some(event) = self.ops.try_recv() {
            changed = true;
            match event {
                OpEvent::JobUpdate(progress) => {
                    if let Some(existing) = self
                        .state
                        .ops
                        .active
                        .iter_mut()
                        .find(|p| p.job_id == progress.job_id)
                    {
                        *existing = progress;
                    } else {
                        self.state.ops.active.push(progress);
                    }
                }
                OpEvent::Conflict(prompt) => {
                    self.state.conflict = Some(ConflictUi {
                        prompt,
                        selected: 1,
                        apply_all: false,
                    });
                    self.state.ops.open = true;
                    self.state.menu = None;
                }
                OpEvent::JobFinished(receipt) => {
                    self.state.ops.finish_job(receipt.job_id);
                    self.state.ops.receipts.insert(0, receipt.clone());
                    self.state.ops.receipts.truncate(100);
                    if self
                        .state
                        .conflict
                        .as_ref()
                        .is_some_and(|c| c.prompt.job_id == receipt.job_id)
                    {
                        self.state.conflict = None;
                    }
                    if receipt.kind == OperationKind::Move
                        && receipt.items.iter().any(|i| i.outcome.is_success())
                        && let Some(clip) = &self.state.clipboard
                        && clip.cut
                    {
                        self.state.clipboard = None;
                    }
                    self.reconcile_after_receipt(&receipt);
                    let reconciled = self.state.collections.reconcile_receipt(&receipt);
                    if reconciled.updated_paths > 0 {
                        self.save_collections();
                    }
                    if self
                        .state
                        .power
                        .as_ref()
                        .is_some_and(|power| power.tab == PowerTab::Recovery)
                    {
                        self.request_recovery_scan();
                    } else if self
                        .state
                        .power
                        .as_ref()
                        .is_some_and(|power| power.tab == PowerTab::Collections)
                        && reconciled.updated_paths > 0
                    {
                        self.request_collection_query();
                    }
                    let summary = receipt.summary.clone();
                    self.state
                        .set_transient(summary, Duration::from_secs(4), Instant::now());
                }
                OpEvent::TrashList { request_id, result } => {
                    if request_id != self.state.trash.request_id {
                        continue;
                    }
                    self.state.trash.loading = false;
                    match result {
                        Ok(entries) => {
                            self.state.trash.entries = entries;
                            self.state.trash.error = None;
                        }
                        Err(err) => {
                            self.state.trash.entries.clear();
                            self.state.trash.error = Some(err);
                        }
                    }
                    if self.state.is_trash() {
                        self.state.populate_trash_dir();
                    }
                }
                OpEvent::Recovered(receipts) => {
                    self.state.ops.receipts = receipts.into_iter().rev().collect();
                    let interrupted = self
                        .state
                        .ops
                        .receipts
                        .iter()
                        .filter(|r| r.state == JobState::Interrupted)
                        .count();
                    if interrupted > 0 {
                        self.state.set_transient(
                            format!(
                                "Recovered {interrupted} interrupted operation(s); review Operations"
                            ),
                            Duration::from_secs(5),
                            Instant::now(),
                        );
                    }
                }
            }
        }
        changed
    }

    fn reconcile_after_receipt(&mut self, receipt: &OperationReceipt) {
        let in_trash = self.state.is_trash();
        if in_trash {
            if matches!(
                receipt.kind,
                OperationKind::Trash
                    | OperationKind::Restore
                    | OperationKind::Copy
                    | OperationKind::Move
            ) {
                self.request_trash_list();
            }
            return;
        }
        let plan = self.state.receipt_refresh_plan(receipt);
        if plan.active {
            if let Some(name) = plan.active_select {
                self.state.dir.pending_select = Some(name);
            }
            self.refresh_dir_only();
        }
        if plan.inactive {
            if let Some(name) = plan.inactive_select {
                self.state.commander.inactive.dir.pending_select = Some(name);
            }
            self.refresh_inactive_pane();
        }
        // Partial successes and failures both refresh affected panes against
        // actual filesystem state; unaffected selections are re-intersected by
        // DirState::complete and unaffected panes are not rescanned.
        // Deleting into Trash from another folder still changes Trash contents;
        // the Trash view re-lists when entered/refreshed.
    }

    fn next_power_request_id(&mut self) -> u64 {
        self.next_power_request = self.next_power_request.wrapping_add(1).max(1);
        self.next_power_request
    }

    fn save_collections(&mut self) {
        if let Err(err) = self.state.collections.save() {
            self.state.collection_warning =
                Some(format!("Could not save collections metadata: {err}"));
        }
    }

    fn setup_compare_targets_if_missing(&mut self) {
        if !self.state.commander.enabled {
            return;
        }
        let left = if self.state.commander.active == PaneSide::Left {
            self.state.dir.path.clone()
        } else {
            self.state.commander.inactive.dir.path.clone()
        };
        let right = if self.state.commander.active == PaneSide::Left {
            self.state.commander.inactive.dir.path.clone()
        } else {
            self.state.dir.path.clone()
        };
        let active_file = self
            .state
            .dir
            .selected_entry()
            .filter(|e| e.kind == EntryKind::File)
            .map(|e| e.path_in(&self.state.dir.path));
        let inactive_file = self
            .state
            .commander
            .inactive
            .dir
            .selected_entry()
            .filter(|e| e.kind == EntryKind::File)
            .map(|e| e.path_in(&self.state.commander.inactive.dir.path));
        let (file_left, file_right) = if self.state.commander.active == PaneSide::Left {
            (active_file, inactive_file)
        } else {
            (inactive_file, active_file)
        };
        let (target_left, target_right) = match (file_left, file_right) {
            (Some(l), Some(r)) => (l, r),
            _ => (left, right),
        };
        if let Some(power) = self.state.power.as_mut() {
            if power.compare.left.is_none() {
                power.compare.left = Some(target_left);
            }
            if power.compare.right.is_none() {
                power.compare.right = Some(target_right);
            }
        }
    }

    fn open_power(&mut self, tab: PowerTab) {
        let fresh = self.state.power.is_none();
        if fresh {
            let mut power = PowerUi::new(tab);
            match tab {
                PowerTab::BatchRename => {
                    let sources = self.state.commander_selected_paths();
                    power.batch = crate::power::BatchRenameUi::new(sources);
                }
                PowerTab::Duplicates => {
                    if !self.state.is_trash() {
                        power.duplicates.roots.push(self.state.dir.path.clone());
                    }
                    power.duplicates.root_input.clear();
                }
                PowerTab::Storage => {
                    power.storage.root_input = crate::fs::display_path(&self.state.dir.path, None);
                    power.storage.include_hidden = self.state.show_hidden;
                    power.storage.respect_boundaries = true;
                }
                _ => {}
            }
            self.state.power = Some(power);
        } else if let Some(power) = self.state.power.as_mut()
            && power.tab != tab
        {
            power.editing = None;
            power.edit_buffer.clear();
            power.tab = tab;
        }
        self.state.menu = None;
        self.state.path_edit = None;
        self.state.palette = None;
        self.state.navigator = None;
        match tab {
            PowerTab::BatchRename => {
                if self
                    .state
                    .power
                    .as_ref()
                    .is_some_and(|power| !power.batch.sources.is_empty())
                {
                    self.request_batch_plan();
                }
            }
            PowerTab::Compare => {
                self.setup_compare_targets_if_missing();
                self.request_compare_scan();
            }
            PowerTab::Duplicates => {}
            PowerTab::Storage => {}
            PowerTab::Collections => {
                let has_def = self
                    .state
                    .power
                    .as_ref()
                    .map(|power| {
                        let c = &power.collections;
                        match c.section {
                            CollectionSection::Collections => {
                                c.selected < self.state.collections.collections.len()
                            }
                            CollectionSection::Tags => {
                                c.selected < self.state.collections.tags.len()
                            }
                            CollectionSection::SavedSearches => {
                                c.selected < self.state.collections.saved_searches.len()
                            }
                        }
                    })
                    .unwrap_or(false);
                if has_def {
                    self.request_collection_query();
                }
            }
            PowerTab::Recovery => self.request_recovery_scan(),
        }
        self.state.bump_ui_revision();
        self.mark_dirty();
    }

    fn close_power(&mut self) {
        self.batch_planner.cancel();
        self.compare_client.cancel();
        self.duplicate_client.cancel();
        self.storage_client.cancel();
        self.collection_client.cancel();
        self.recovery_client.cancel();
        if self.state.power.take().is_some() {
            self.state.bump_ui_revision();
            self.mark_dirty();
        }
    }

    fn request_batch_plan(&mut self) {
        let request_id = self.next_power_request_id();
        let Some((sources, rules)) = self.state.power.as_ref().and_then(|power| {
            (power.tab == PowerTab::BatchRename)
                .then(|| (power.batch.sources.clone(), power.batch.rules.clone()))
        }) else {
            return;
        };
        if let Some(power) = self.state.power.as_mut() {
            power.batch.request_id = request_id;
            power.batch.loading = true;
            power.batch.error = None;
        }
        if let Err(err) = self.batch_planner.request(RenamePlanRequest {
            request_id,
            sources,
            rules,
        }) && let Some(power) = self.state.power.as_mut()
        {
            power.batch.loading = false;
            power.batch.error = Some(err);
        }
        self.mark_dirty();
    }

    fn request_compare_scan(&mut self) {
        let request_id = self.next_power_request_id();
        let Some((left, right, compare_content)) = self.state.power.as_ref().and_then(|power| {
            (power.tab == PowerTab::Compare).then(|| {
                (
                    power.compare.left.clone(),
                    power.compare.right.clone(),
                    power.compare.compare_content,
                )
            })
        }) else {
            return;
        };
        let (Some(left), Some(right)) = (left, right) else {
            if let Some(power) = self.state.power.as_mut() {
                power.compare.loading = false;
                power.compare.error = Some(
                    "Enable ZET Commander and choose its Left/Right panes to compare".to_string(),
                );
            }
            self.mark_dirty();
            return;
        };
        if let Some(power) = self.state.power.as_mut() {
            let compare = &mut power.compare;
            compare.request_id = request_id;
            compare.loading = true;
            compare.error = None;
            compare.entries.clear();
            compare.summary = crate::compare::CompareSummary::default();
            compare.selected = 0;
        }
        if let Err(err) = self.compare_client.request(CompareRequest {
            request_id,
            left,
            right,
            compare_content,
            include_hidden: self.state.show_hidden,
            test_delay_per_entry: None,
        }) && let Some(power) = self.state.power.as_mut()
        {
            power.compare.loading = false;
            power.compare.error = Some(err);
        }
        self.mark_dirty();
    }

    fn request_duplicates_scan(&mut self) {
        let request_id = self.next_power_request_id();
        let Some(roots) = self
            .state
            .power
            .as_ref()
            .filter(|power| power.tab == PowerTab::Duplicates)
            .map(|power| power.duplicates.roots.clone())
        else {
            return;
        };
        if roots.is_empty() {
            if let Some(power) = self.state.power.as_mut() {
                power.duplicates.error = Some("Add at least one explicit root folder".to_string());
            }
            self.mark_dirty();
            return;
        }
        if let Some(power) = self.state.power.as_mut() {
            let d = &mut power.duplicates;
            d.request_id = request_id;
            d.loading = true;
            d.checking = false;
            d.groups.clear();
            d.summary = Default::default();
            d.phase = "scanning".to_string();
            d.scanned_entries = 0;
            d.hashed_bytes = 0;
            d.selected_row = None;
            d.checked.clear();
            d.status = None;
            d.error = None;
            d.partial = None;
        }
        if let Err(err) = self.duplicate_client.request(DuplicateRequest {
            request_id,
            roots,
            include_hidden: self.state.show_hidden,
            max_hash_bytes: MAX_TOTAL_HASH_BYTES,
            test_delay_per_entry: None,
        }) && let Some(power) = self.state.power.as_mut()
        {
            power.duplicates.loading = false;
            power.duplicates.error = Some(err);
        }
        self.mark_dirty();
    }

    fn request_storage_scan(&mut self) {
        let request_id = self.next_power_request_id();
        let Some((root_input, include_hidden, boundaries)) =
            self.state.power.as_ref().and_then(|power| {
                (power.tab == PowerTab::Storage).then(|| {
                    (
                        power.storage.root_input.clone(),
                        power.storage.include_hidden,
                        power.storage.respect_boundaries,
                    )
                })
            })
        else {
            return;
        };
        let root_input = if root_input.trim().is_empty() {
            self.state.dir.path.clone()
        } else {
            match PathEdit::new(root_input.trim().to_string())
                .resolve(&self.state.home, &self.state.dir.path)
            {
                Ok(p) => p,
                Err(err) => {
                    if let Some(power) = self.state.power.as_mut() {
                        power.storage.error = Some(format!("Invalid scan root: {err}"));
                    }
                    self.mark_dirty();
                    return;
                }
            }
        };
        if let Some(power) = self.state.power.as_mut() {
            let s = &mut power.storage;
            s.request_id = request_id;
            s.loading = true;
            s.report = None;
            s.current_node = None;
            s.selected_node = None;
            s.scanned_entries = 0;
            s.apparent_bytes = 0;
            s.partial = None;
            s.error = None;
        }
        if let Err(err) = self.storage_client.request(StorageRequest {
            request_id,
            root: root_input,
            include_hidden,
            respect_filesystem_boundaries: boundaries,
            max_entries: MAX_STORAGE_ENTRIES,
            test_delay_per_entry: None,
        }) && let Some(power) = self.state.power.as_mut()
        {
            power.storage.loading = false;
            power.storage.error = Some(err);
        }
        self.mark_dirty();
    }

    fn request_collection_query(&mut self) {
        let request_id = self.next_power_request_id();
        let Some((section, selected)) = self.state.power.as_ref().and_then(|power| {
            (power.tab == PowerTab::Collections)
                .then_some((power.collections.section, power.collections.selected))
        }) else {
            return;
        };
        let query = collection_query_for(
            &self.state.collections,
            section,
            selected,
            request_id,
            self.state.show_hidden,
        );
        let Some(query) = query else {
            if let Some(power) = self.state.power.as_mut() {
                power.collections.request_id = request_id;
                power.collections.entries.clear();
                power.collections.loading = false;
                power.collections.selected_entry = None;
                power.collections.status = None;
            }
            self.mark_dirty();
            return;
        };
        if let Some(power) = self.state.power.as_mut() {
            let c = &mut power.collections;
            c.request_id = request_id;
            c.loading = true;
            c.entries.clear();
            c.selected_entry = None;
            c.partial = None;
            c.error = None;
            c.status = None;
        }
        if let Err(err) = self.collection_client.query(query)
            && let Some(power) = self.state.power.as_mut()
        {
            power.collections.loading = false;
            power.collections.error = Some(err);
        }
        self.mark_dirty();
    }

    fn request_recovery_scan(&mut self) {
        let request_id = self.next_power_request_id();
        if let Some(power) = self.state.power.as_mut() {
            power.recovery.request_id = request_id;
            power.recovery.loading = true;
            power.recovery.error = None;
            power.recovery.status = Some("Verifying journal receipts…".to_string());
        }
        if let Err(err) = self.recovery_client.request(RecoveryRequest {
            request_id,
            receipts: self.state.ops.receipts.clone(),
            max_verify_bytes: MAX_RECOVERY_VERIFY_BYTES,
        }) && let Some(power) = self.state.power.as_mut()
        {
            power.recovery.loading = false;
            power.recovery.error = Some(err);
        }
        self.mark_dirty();
    }

    fn reveal_power_path(&mut self, path: PathBuf, is_dir: bool, inspect_lens: bool) {
        self.close_power();
        if is_dir {
            self.navigate_to(path, true, true);
            return;
        }
        let Some(parent) = path.parent().map(Path::to_path_buf) else {
            return;
        };
        let name = path.file_name().map(OsString::from);
        self.navigate_to(parent, true, true);
        self.state.dir.pending_select = name;
        self.reveal_primary_next = true;
        if inspect_lens {
            self.open_lens_path(path, 1);
        } else {
            self.mark_dirty();
        }
    }

    fn power_selected_explorer_paths(&self) -> Vec<PathBuf> {
        self.state.commander_selected_paths()
    }

    fn handle_power_action(
        &mut self,
        _event_loop: &dyn ActiveEventLoop,
        action: PowerAction,
        _is_double: bool,
        now: Instant,
    ) {
        if self.state.power.is_none() {
            return;
        }
        match action {
            PowerAction::Close => self.close_power(),
            PowerAction::Tab(tab) => self.open_power(tab),
            PowerAction::FocusField(field) => {
                if let Some(power) = self.state.power.as_mut() {
                    if let Err(err) = power.commit_edit() {
                        power.set_status(err);
                    }
                    power.begin_edit(field);
                }
                self.mark_dirty();
            }
            PowerAction::ToggleRegex
            | PowerAction::ToggleCase
            | PowerAction::ToggleNumbering
            | PowerAction::CycleNameCase
            | PowerAction::CycleExtension
            | PowerAction::CycleNumberPosition => {
                if let Some(power) = self.state.power.as_mut() {
                    match action {
                        PowerAction::ToggleRegex => {
                            power.batch.rules.use_regex = !power.batch.rules.use_regex;
                        }
                        PowerAction::ToggleCase => {
                            power.batch.rules.match_case = !power.batch.rules.match_case;
                        }
                        PowerAction::ToggleNumbering => {
                            power.batch.rules.numbering = !power.batch.rules.numbering;
                        }
                        PowerAction::CycleNameCase => {
                            power.batch.rules.name_case = power.batch.rules.name_case.next();
                        }
                        PowerAction::CycleExtension => {
                            use crate::batch_rename::ExtensionMode;
                            power.batch.rules.extension = match &power.batch.rules.extension {
                                ExtensionMode::Keep => ExtensionMode::Lower,
                                ExtensionMode::Lower => ExtensionMode::Upper,
                                ExtensionMode::Upper => ExtensionMode::Remove,
                                ExtensionMode::Remove => ExtensionMode::Replace(String::new()),
                                ExtensionMode::Replace(ext) if ext.is_empty() => {
                                    ExtensionMode::Keep
                                }
                                ExtensionMode::Replace(_) => ExtensionMode::Keep,
                            };
                        }
                        PowerAction::CycleNumberPosition => {
                            power.batch.rules.number_position =
                                power.batch.rules.number_position.next();
                        }
                        _ => {}
                    }
                }
                self.request_batch_plan();
            }
            PowerAction::BatchApply => {
                let pairs = self
                    .state
                    .power
                    .as_ref()
                    .filter(|power| !power.batch.loading && power.batch.plan.can_apply())
                    .map(|power| power.batch.plan.ready_pairs());
                let Some(pairs) = pairs else {
                    if let Some(power) = self.state.power.as_mut() {
                        power.set_status("Plan has unresolved errors or is still being checked");
                    }
                    self.mark_dirty();
                    return;
                };
                let request = OperationRequest::batch_rename(pairs, ConflictPolicy::Ask);
                match self.state.submit_operation(&self.ops, request) {
                    Ok(_) => {
                        self.state.ops.open = true;
                        self.close_power();
                        self.mark_dirty();
                    }
                    Err(err) => {
                        if let Some(power) = self.state.power.as_mut() {
                            power.set_status(format!("Batch rename not started: {err}"));
                        }
                        self.mark_dirty();
                    }
                }
            }
            PowerAction::CompareToggleContent => {
                if let Some(power) = self.state.power.as_mut() {
                    power.compare.compare_content = !power.compare.compare_content;
                }
                self.request_compare_scan();
            }
            PowerAction::CompareRun => self.request_compare_scan(),
            PowerAction::CompareSelect(index) => {
                if let Some(power) = self.state.power.as_mut()
                    && index < power.compare.entries.len()
                {
                    power.compare.selected = index;
                }
                self.mark_dirty();
            }
            PowerAction::CompareTransfer(transfer) => {
                let Some((entry, left, right)) = self.state.power.as_ref().and_then(|power| {
                    power.compare.selected_entry().cloned().map(|entry| {
                        (
                            entry,
                            power.compare.left.clone(),
                            power.compare.right.clone(),
                        )
                    })
                }) else {
                    return;
                };
                let (Some(left_root), Some(right_root)) = (left, right) else {
                    return;
                };
                let (source, dest, move_items) = match transfer {
                    CompareTransfer::CopyLeftToRight => {
                        let Some(src) = entry.left.clone() else {
                            return;
                        };
                        let dest =
                            right_root.join(entry.relative.parent().unwrap_or(Path::new("")));
                        (src, dest, false)
                    }
                    CompareTransfer::MoveLeftToRight => {
                        let Some(src) = entry.left.clone() else {
                            return;
                        };
                        let dest =
                            right_root.join(entry.relative.parent().unwrap_or(Path::new("")));
                        (src, dest, true)
                    }
                    CompareTransfer::CopyRightToLeft => {
                        let Some(src) = entry.right.clone() else {
                            return;
                        };
                        let dest = left_root.join(entry.relative.parent().unwrap_or(Path::new("")));
                        (src, dest, false)
                    }
                    CompareTransfer::MoveRightToLeft => {
                        let Some(src) = entry.right.clone() else {
                            return;
                        };
                        let dest = left_root.join(entry.relative.parent().unwrap_or(Path::new("")));
                        (src, dest, true)
                    }
                };
                // If comparing two files directly, the destination parent is
                // the opposite file's parent folder (metadata comes from the
                // compare worker; no UI-thread filesystem stat).
                let file_pair = entry.relative.as_os_str().is_empty()
                    && entry.left_meta.as_ref().is_some_and(|m| !m.is_dir)
                    && entry.right_meta.as_ref().is_some_and(|m| !m.is_dir);
                let dest = if file_pair {
                    dest.parent().map(Path::to_path_buf).unwrap_or(dest)
                } else {
                    dest
                };
                let request = if move_items {
                    OperationRequest::move_items(vec![source], dest, ConflictPolicy::Ask)
                } else {
                    OperationRequest::copy(vec![source], dest, ConflictPolicy::Ask)
                };
                match self.state.submit_operation(&self.ops, request) {
                    Ok(_) => {
                        self.state.ops.open = true;
                        self.close_power();
                        self.mark_dirty();
                    }
                    Err(err) => {
                        if let Some(power) = self.state.power.as_mut() {
                            power.set_status(format!("Compare transfer not started: {err}"));
                        }
                        self.mark_dirty();
                    }
                }
            }
            PowerAction::DuplicatesAddRoot => {
                let input = self
                    .state
                    .power
                    .as_ref()
                    .map(|power| power.duplicates.root_input.trim().to_string())
                    .unwrap_or_default();
                if input.is_empty() {
                    if let Some(power) = self.state.power.as_mut() {
                        power.set_status("Enter an explicit folder root first");
                    }
                    self.mark_dirty();
                    return;
                }
                match PathEdit::new(input).resolve(&self.state.home, &self.state.dir.path) {
                    Ok(path) => {
                        if let Some(power) = self.state.power.as_mut() {
                            if power.duplicates.roots.contains(&path) {
                                power.set_status("Root is already listed");
                            } else {
                                power.duplicates.roots.push(path);
                                power.duplicates.root_input.clear();
                                power.set_status("Added explicit duplicate scan root");
                            }
                        }
                    }
                    Err(err) => {
                        if let Some(power) = self.state.power.as_mut() {
                            power.set_status(format!("Invalid root: {err}"));
                        }
                    }
                }
                self.mark_dirty();
            }
            PowerAction::DuplicatesRemoveRoot => {
                if let Some(power) = self.state.power.as_mut() {
                    power.duplicates.roots.pop();
                    power.set_status("Removed last duplicate scan root");
                }
                self.mark_dirty();
            }
            PowerAction::DuplicatesScan => self.request_duplicates_scan(),
            PowerAction::DuplicatesCancel => {
                self.duplicate_client.cancel();
                if let Some(power) = self.state.power.as_mut() {
                    power.duplicates.loading = false;
                    power.duplicates.checking = false;
                    power.set_status("Duplicate scan cancelled");
                }
                self.mark_dirty();
            }
            PowerAction::DuplicatesRow(row_idx) => {
                let row = self
                    .state
                    .power
                    .as_ref()
                    .and_then(|power| power.duplicates.rows().get(row_idx).copied());
                match row {
                    Some(DuplicateRow::Group(_)) => {
                        if let Some(power) = self.state.power.as_mut() {
                            power.duplicates.selected_row = Some(row_idx);
                        }
                    }
                    Some(DuplicateRow::File(gi, fi)) => {
                        let path = self.state.power.as_ref().and_then(|power| {
                            power
                                .duplicates
                                .groups
                                .get(gi)
                                .and_then(|g| g.files.get(fi))
                                .map(|f| f.path.clone())
                        });
                        if let (Some(path), Some(power)) = (path, self.state.power.as_mut()) {
                            power.duplicates.selected_row = Some(row_idx);
                            if !power.duplicates.checked.remove(&path) {
                                power.duplicates.checked.insert(path);
                            }
                        }
                    }
                    None => {}
                }
                self.mark_dirty();
            }
            PowerAction::DuplicatesInspect | PowerAction::DuplicatesReveal => {
                let path = self.state.power.as_ref().and_then(|power| {
                    power
                        .duplicates
                        .focused_file()
                        .and_then(|(gi, fi)| power.duplicates.groups.get(gi)?.files.get(fi))
                        .map(|f| f.path.clone())
                });
                if let Some(path) = path {
                    self.reveal_power_path(path, false, action == PowerAction::DuplicatesInspect);
                }
            }
            PowerAction::DuplicatesTrashSelected => {
                let Some((checked, groups)) = self.state.power.as_ref().map(|power| {
                    (
                        power.duplicates.checked.clone(),
                        power.duplicates.groups.clone(),
                    )
                }) else {
                    return;
                };
                if checked.is_empty() {
                    return;
                }
                let mut candidates = Vec::new();
                for group in &groups {
                    for file in &group.files {
                        if !checked.contains(&file.path) {
                            continue;
                        }
                        let remaining: Vec<PathBuf> = group
                            .files
                            .iter()
                            .filter(|f| !checked.contains(&f.path))
                            .map(|f| f.path.clone())
                            .collect();
                        candidates.push(VerifyCandidate {
                            group_id: group.id,
                            file: file.clone(),
                            expected_hash: group.hash,
                            remaining_group_paths: remaining,
                        });
                    }
                }
                if candidates.is_empty() {
                    if let Some(power) = self.state.power.as_mut() {
                        power.set_status("No matching duplicate rows selected");
                    }
                    self.mark_dirty();
                    return;
                }
                let request_id = self.next_power_request_id();
                if let Some(power) = self.state.power.as_mut() {
                    power.duplicates.verify_request_id = request_id;
                    power.duplicates.checking = true;
                    power.duplicates.status =
                        Some("Revalidating duplicate identity and content…".to_string());
                }
                if let Err(err) = self
                    .duplicate_client
                    .verify_for_trash(request_id, candidates)
                    && let Some(power) = self.state.power.as_mut()
                {
                    power.duplicates.checking = false;
                    power.duplicates.status = Some(format!("Verification not started: {err}"));
                }
                self.mark_dirty();
            }
            PowerAction::StorageScan => self.request_storage_scan(),
            PowerAction::StorageCancel => {
                self.storage_client.cancel();
                if let Some(power) = self.state.power.as_mut() {
                    power.storage.loading = false;
                    power.storage.error = Some("Storage scan cancelled".to_string());
                }
                self.mark_dirty();
            }
            PowerAction::StorageToggleHidden => {
                if let Some(power) = self.state.power.as_mut() {
                    power.storage.include_hidden = !power.storage.include_hidden;
                }
                self.mark_dirty();
            }
            PowerAction::StorageToggleBoundaries => {
                if let Some(power) = self.state.power.as_mut() {
                    power.storage.respect_boundaries = !power.storage.respect_boundaries;
                }
                self.mark_dirty();
            }
            PowerAction::StorageUp => {
                if let Some(power) = self.state.power.as_mut() {
                    let parent = power.storage.report.as_ref().and_then(|report| {
                        power
                            .storage
                            .current_node
                            .and_then(|id| report.node(id))
                            .and_then(|node| node.parent)
                    });
                    if let Some(parent) = parent {
                        power.storage.current_node = Some(parent);
                    }
                }
                self.mark_dirty();
            }
            PowerAction::StorageNode(id) => {
                let info = self.state.power.as_ref().and_then(|power| {
                    power
                        .storage
                        .report
                        .as_ref()
                        .and_then(|report| report.node(id).map(|n| (n.is_dir, n.path.clone())))
                });
                if let Some((is_dir, _path)) = info
                    && let Some(power) = self.state.power.as_mut()
                {
                    power.storage.selected_node = Some(id);
                    if is_dir {
                        power.storage.current_node = Some(id);
                    }
                }
                self.mark_dirty();
            }
            PowerAction::StorageReveal => {
                let info = self.state.power.as_ref().and_then(|power| {
                    let id = power.storage.selected_node?;
                    power
                        .storage
                        .report
                        .as_ref()?
                        .node(id)
                        .map(|n| (n.path.clone(), n.is_dir))
                });
                if let Some((path, is_dir)) = info {
                    self.reveal_power_path(path, is_dir, false);
                }
            }
            PowerAction::CollectionsSection(section) => {
                if let Some(power) = self.state.power.as_mut() {
                    power.collections.section = section;
                    power.collections.selected = 0;
                    power.collections.selected_entry = None;
                    power.collections.entries.clear();
                }
                self.request_collection_query();
            }
            PowerAction::CollectionsSelect(index) => {
                if let Some(power) = self.state.power.as_mut() {
                    power.collections.selected = index;
                    power.collections.selected_entry = None;
                    let section = power.collections.section;
                    let name = match section {
                        CollectionSection::Collections => self
                            .state
                            .collections
                            .collections
                            .get(index)
                            .map(|c| c.name.clone()),
                        CollectionSection::Tags => self
                            .state
                            .collections
                            .tags
                            .get(index)
                            .map(|t| t.name.clone()),
                        CollectionSection::SavedSearches => self
                            .state
                            .collections
                            .saved_searches
                            .get(index)
                            .map(|s| s.name.clone()),
                    };
                    if let Some(name) = name {
                        power.collections.name_input = name;
                    }
                }
                self.request_collection_query();
            }
            PowerAction::CollectionsSelectEntry(index) => {
                if let Some(power) = self.state.power.as_mut()
                    && index < power.collections.entries.len()
                {
                    power.collections.selected_entry = Some(index);
                }
                self.mark_dirty();
            }
            PowerAction::CollectionsNew => {
                let Some((section, name, filter_result)) = self.state.power.as_ref().map(|power| {
                    (
                        power.collections.section,
                        power.collections.name_input.trim().to_string(),
                        power.collection_filter(),
                    )
                }) else {
                    return;
                };
                if name.is_empty() {
                    if let Some(power) = self.state.power.as_mut() {
                        power.set_status("Enter a name first");
                    }
                    self.mark_dirty();
                    return;
                }
                let result: Result<usize, String> = match section {
                    CollectionSection::Collections => {
                        let paths = self.power_selected_explorer_paths();
                        if paths.is_empty() {
                            Err("Select one or more files/folders in Explorer first".to_string())
                        } else {
                            self.state.collections.add_collection(
                                &name,
                                paths,
                                Vec::new(),
                                crate::collections::FileFilter::default(),
                            )
                        }
                    }
                    CollectionSection::Tags => self.state.collections.add_tag(&name),
                    CollectionSection::SavedSearches => match filter_result {
                        Ok(filter) => self.state.collections.add_saved_search(
                            &name,
                            vec![self.state.dir.path.clone()],
                            filter,
                        ),
                        Err(err) => Err(err),
                    },
                };
                match result {
                    Ok(index) => {
                        self.save_collections();
                        if let Some(power) = self.state.power.as_mut() {
                            power.collections.selected = index;
                            power.collections.selected_entry = None;
                            power.set_status(format!("Created {name}"));
                        }
                        self.request_collection_query();
                    }
                    Err(err) => {
                        if let Some(power) = self.state.power.as_mut() {
                            power.set_status(err);
                        }
                        self.mark_dirty();
                    }
                }
            }
            PowerAction::CollectionsNewFilter => {
                let Some((name, filter_result)) = self.state.power.as_ref().map(|power| {
                    (
                        power.collections.name_input.trim().to_string(),
                        power.collection_filter(),
                    )
                }) else {
                    return;
                };
                if name.is_empty() {
                    if let Some(power) = self.state.power.as_mut() {
                        power.set_status("Enter a collection name first");
                    }
                    self.mark_dirty();
                    return;
                }
                let result = filter_result.and_then(|filter| {
                    self.state.collections.add_collection(
                        &name,
                        Vec::new(),
                        vec![self.state.dir.path.clone()],
                        filter,
                    )
                });
                match result {
                    Ok(index) => {
                        self.save_collections();
                        if let Some(power) = self.state.power.as_mut() {
                            power.collections.selected = index;
                            power.set_status(format!("Created filter collection {name}"));
                        }
                        self.request_collection_query();
                    }
                    Err(err) => {
                        if let Some(power) = self.state.power.as_mut() {
                            power.set_status(err);
                        }
                        self.mark_dirty();
                    }
                }
            }
            PowerAction::CollectionsAddSelection => {
                let Some((section, selected)) = self
                    .state
                    .power
                    .as_ref()
                    .map(|power| (power.collections.section, power.collections.selected))
                else {
                    return;
                };
                let paths = self.power_selected_explorer_paths();
                if paths.is_empty() {
                    if let Some(power) = self.state.power.as_mut() {
                        power.set_status("Select one or more Explorer items first");
                    }
                    self.mark_dirty();
                    return;
                }
                let result: Result<usize, String> = match section {
                    CollectionSection::Collections => {
                        let mut added = 0usize;
                        for path in &paths {
                            match self
                                .state
                                .collections
                                .add_path_to_collection(selected, path)
                            {
                                Ok(true) => added += 1,
                                Ok(false) => {}
                                Err(err) => {
                                    return {
                                        if let Some(power) = self.state.power.as_mut() {
                                            power.set_status(err);
                                        }
                                        self.mark_dirty();
                                    };
                                }
                            }
                        }
                        Ok(added)
                    }
                    CollectionSection::Tags => {
                        let mut added = 0usize;
                        for path in &paths {
                            match self.state.collections.set_path_tag(selected, path, true) {
                                Ok(true) => added += 1,
                                Ok(false) => {}
                                Err(err) => {
                                    return {
                                        if let Some(power) = self.state.power.as_mut() {
                                            power.set_status(err);
                                        }
                                        self.mark_dirty();
                                    };
                                }
                            }
                        }
                        Ok(added)
                    }
                    CollectionSection::SavedSearches => {
                        if let Some(search) =
                            self.state.collections.saved_searches.get_mut(selected)
                        {
                            search.set_roots(&paths);
                            Ok(paths.len())
                        } else {
                            Err("Saved search no longer exists".to_string())
                        }
                    }
                };
                match result {
                    Ok(added) => {
                        self.save_collections();
                        if let Some(power) = self.state.power.as_mut() {
                            power.set_status(format!("Added/updated {added} path reference(s)"));
                        }
                        if section != CollectionSection::SavedSearches {
                            self.request_collection_query();
                        } else {
                            self.mark_dirty();
                        }
                    }
                    Err(err) => {
                        if let Some(power) = self.state.power.as_mut() {
                            power.set_status(err);
                        }
                        self.mark_dirty();
                    }
                }
            }
            PowerAction::CollectionsRemoveEntry | PowerAction::CollectionsUnassignEntry => {
                let Some((section, selected, entry_index)) =
                    self.state.power.as_ref().map(|power| {
                        (
                            power.collections.section,
                            power.collections.selected,
                            power.collections.selected_entry,
                        )
                    })
                else {
                    return;
                };
                let Some(entry_index) = entry_index else {
                    return;
                };
                let path = self.state.power.as_ref().and_then(|power| {
                    power
                        .collections
                        .entries
                        .get(entry_index)
                        .map(|e| e.path.clone())
                });
                let Some(path) = path else {
                    return;
                };
                let changed = if section == CollectionSection::Tags
                    || action == PowerAction::CollectionsUnassignEntry
                {
                    self.state
                        .collections
                        .set_path_tag(selected, &path, false)
                        .unwrap_or(false)
                } else {
                    self.state
                        .collections
                        .remove_path_from_collection(selected, &path)
                };
                if changed {
                    self.save_collections();
                }
                if let Some(power) = self.state.power.as_mut() {
                    power.set_status(if changed {
                        "Removed path reference from metadata"
                    } else {
                        "No metadata reference removed"
                    });
                }
                self.request_collection_query();
            }
            PowerAction::CollectionsDelete => {
                let Some((section, selected)) = self
                    .state
                    .power
                    .as_ref()
                    .map(|power| (power.collections.section, power.collections.selected))
                else {
                    return;
                };
                let removed = match section {
                    CollectionSection::Collections => {
                        self.state.collections.remove_collection(selected)
                    }
                    CollectionSection::Tags => self.state.collections.remove_tag(selected),
                    CollectionSection::SavedSearches => {
                        self.state.collections.remove_saved_search(selected)
                    }
                };
                if removed {
                    self.save_collections();
                    if let Some(power) = self.state.power.as_mut() {
                        power.collections.selected = power.collections.selected.saturating_sub(1);
                        power.collections.selected_entry = None;
                        power.collections.name_input.clear();
                        power.set_status("Removed definition; files were not modified");
                    }
                    self.request_collection_query();
                }
                self.mark_dirty();
            }
            PowerAction::CollectionsRename => {
                let Some((section, selected, name)) = self.state.power.as_ref().map(|power| {
                    (
                        power.collections.section,
                        power.collections.selected,
                        power.collections.name_input.trim().to_string(),
                    )
                }) else {
                    return;
                };
                let result = match section {
                    CollectionSection::Collections => {
                        self.state.collections.rename_collection(selected, &name)
                    }
                    CollectionSection::Tags => self.state.collections.rename_tag(selected, &name),
                    CollectionSection::SavedSearches => {
                        self.state.collections.rename_saved_search(selected, &name)
                    }
                };
                match result {
                    Ok(()) => {
                        self.save_collections();
                        if let Some(power) = self.state.power.as_mut() {
                            power.set_status("Renamed definition");
                        }
                    }
                    Err(err) => {
                        if let Some(power) = self.state.power.as_mut() {
                            power.set_status(err);
                        }
                    }
                }
                self.mark_dirty();
            }
            PowerAction::CollectionsAssignTag => {
                let Some(selected) = self
                    .state
                    .power
                    .as_ref()
                    .map(|power| power.collections.selected)
                else {
                    return;
                };
                let paths = self.power_selected_explorer_paths();
                if paths.is_empty() {
                    if let Some(power) = self.state.power.as_mut() {
                        power.set_status("Select Explorer items to tag first");
                    }
                    self.mark_dirty();
                    return;
                }
                let mut added = 0usize;
                for path in &paths {
                    match self.state.collections.set_path_tag(selected, path, true) {
                        Ok(true) => added += 1,
                        Ok(false) => {}
                        Err(err) => {
                            if let Some(power) = self.state.power.as_mut() {
                                power.set_status(err);
                            }
                            break;
                        }
                    }
                }
                self.save_collections();
                if let Some(power) = self.state.power.as_mut() {
                    power.set_status(format!("Tagged {added} path(s) in app-owned metadata"));
                }
                self.request_collection_query();
            }
            PowerAction::CollectionsRunQuery => self.request_collection_query(),
            PowerAction::CollectionsInspect | PowerAction::CollectionsReveal => {
                let info = self.state.power.as_ref().and_then(|power| {
                    let idx = power.collections.selected_entry?;
                    power
                        .collections
                        .entries
                        .get(idx)
                        .map(|e| (e.path.clone(), e.is_dir, e.exists))
                });
                if let Some((path, is_dir, exists)) = info {
                    if exists {
                        self.reveal_power_path(
                            path,
                            is_dir,
                            action == PowerAction::CollectionsInspect,
                        );
                    } else if let Some(power) = self.state.power.as_mut() {
                        power.set_status("Target is missing; reveal is unavailable");
                        self.mark_dirty();
                    }
                }
            }
            PowerAction::RecoveryRefresh => self.request_recovery_scan(),
            PowerAction::RecoverySelect(index) => {
                if let Some(power) = self.state.power.as_mut()
                    && index < power.recovery.proposals.len()
                {
                    power.recovery.selected = index;
                }
                self.mark_dirty();
            }
            PowerAction::RecoveryExecute => {
                let Some(proposal) = self.state.power.as_ref().and_then(|power| {
                    power
                        .recovery
                        .proposals
                        .get(power.recovery.selected)
                        .cloned()
                }) else {
                    return;
                };
                if !proposal.available {
                    if let Some(power) = self.state.power.as_mut() {
                        power.set_status("Selected recovery proposal is unavailable");
                    }
                    self.mark_dirty();
                    return;
                }
                match proposal.action {
                    RecoveryAction::RenameBack { pairs } => {
                        let requests: Vec<OperationRequest> = pairs
                            .into_iter()
                            .filter_map(|(target, source)| {
                                source.file_name().map(|name| {
                                    OperationRequest::rename(target, name.to_os_string())
                                })
                            })
                            .collect();
                        let mut started = 0usize;
                        for request in requests {
                            if self.state.submit_operation(&self.ops, request).is_ok() {
                                started += 1;
                            }
                        }
                        if started > 0 {
                            self.state.ops.open = true;
                            self.close_power();
                        } else if let Some(power) = self.state.power.as_mut() {
                            power.set_status("Rename reversal not started");
                        }
                    }
                    RecoveryAction::MoveBack { moves } => {
                        let mut started = 0usize;
                        for (target, source) in moves {
                            if let Some(parent) = source.parent() {
                                let request = OperationRequest::move_items(
                                    vec![target],
                                    parent.to_path_buf(),
                                    ConflictPolicy::Ask,
                                );
                                if self.state.submit_operation(&self.ops, request).is_ok() {
                                    started += 1;
                                }
                            }
                        }
                        if started > 0 {
                            self.state.ops.open = true;
                            self.close_power();
                        } else if let Some(power) = self.state.power.as_mut() {
                            power.set_status("Move reversal not started");
                        }
                    }
                    RecoveryAction::BatchRenameBack { pairs } => {
                        let request = OperationRequest::batch_rename(pairs, ConflictPolicy::Ask);
                        match self.state.submit_operation(&self.ops, request) {
                            Ok(_) => {
                                self.state.ops.open = true;
                                self.close_power();
                            }
                            Err(err) => {
                                if let Some(power) = self.state.power.as_mut() {
                                    power.set_status(format!("Batch reversal not started: {err}"));
                                }
                            }
                        }
                    }
                    RecoveryAction::TrashCopiedTargets { targets } => {
                        let paths: Vec<PathBuf> = targets.into_iter().map(|(t, _)| t).collect();
                        let request = OperationRequest::trash(paths, ConflictPolicy::Ask);
                        match self.state.submit_operation(&self.ops, request) {
                            Ok(_) => {
                                self.state.ops.open = true;
                                self.close_power();
                            }
                            Err(err) => {
                                if let Some(power) = self.state.power.as_mut() {
                                    power.set_status(format!("Copy cleanup not started: {err}"));
                                }
                            }
                        }
                    }
                }
                self.mark_dirty();
            }
            PowerAction::OpenCollectionsManage => self.open_power(PowerTab::Collections),
            PowerAction::OpenCollection(index) => {
                self.open_power(PowerTab::Collections);
                if let Some(power) = self.state.power.as_mut() {
                    power.collections.section = CollectionSection::Collections;
                    power.collections.selected = index;
                }
                self.request_collection_query();
            }
            PowerAction::OpenTag(index) => {
                self.open_power(PowerTab::Collections);
                if let Some(power) = self.state.power.as_mut() {
                    power.collections.section = CollectionSection::Tags;
                    power.collections.selected = index;
                }
                self.request_collection_query();
            }
            PowerAction::OpenSavedSearch(index) => {
                self.open_power(PowerTab::Collections);
                if let Some(power) = self.state.power.as_mut() {
                    power.collections.section = CollectionSection::SavedSearches;
                    power.collections.selected = index;
                }
                self.request_collection_query();
            }
        }
        let _ = now;
    }

    fn handle_power_key(&mut self, _event_loop: &dyn ActiveEventLoop, event: &KeyEvent) -> bool {
        let Some(power) = self.state.power.as_ref() else {
            return false;
        };
        let editing = power.editing;
        let tab = power.tab;
        let ctrl = self.modifiers.control_key();
        let alt = self.modifiers.alt_key();
        if let Some(field) = editing {
            match &event.logical_key {
                Key::Named(NamedKey::Escape) if !event.repeat => {
                    if let Some(power) = self.state.power.as_mut() {
                        power.cancel_edit();
                    }
                    self.mark_dirty();
                }
                Key::Named(NamedKey::Enter) if !event.repeat => {
                    let mut err = None;
                    if let Some(power) = self.state.power.as_mut() {
                        match power.commit_edit() {
                            Ok(true) => {}
                            Ok(false) => {}
                            Err(e) => err = Some(e),
                        }
                        if let Some(e) = err {
                            power.set_status(e);
                        }
                    }
                    if field.is_batch() {
                        self.request_batch_plan();
                    }
                    self.mark_dirty();
                }
                Key::Named(NamedKey::Backspace) if !ctrl && !alt => {
                    if let Some(power) = self.state.power.as_mut() {
                        power.edit_buffer.pop();
                    }
                    self.mark_dirty();
                }
                Key::Character(text) if !ctrl && !alt => {
                    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
                    if !clean.is_empty()
                        && let Some(power) = self.state.power.as_mut()
                    {
                        power.edit_buffer.push_str(&clean);
                    }
                    self.mark_dirty();
                }
                _ => {}
            }
            return true;
        }
        match &event.logical_key {
            Key::Named(NamedKey::Escape) if !event.repeat => {
                self.close_power();
            }
            Key::Named(NamedKey::Tab) => {
                let next = if self.modifiers.shift_key() {
                    tab.prev()
                } else {
                    tab.next()
                };
                self.open_power(next);
            }
            Key::Named(NamedKey::ArrowUp) | Key::Named(NamedKey::ArrowDown) => {
                let delta: isize = if matches!(&event.logical_key, Key::Named(NamedKey::ArrowUp)) {
                    -1
                } else {
                    1
                };
                let mut query_collection = false;
                if let Some(power) = self.state.power.as_mut() {
                    match tab {
                        PowerTab::Compare => {
                            let len = power.compare.entries.len();
                            if len > 0 {
                                power.compare.selected = (power.compare.selected as isize + delta)
                                    .clamp(0, len as isize - 1)
                                    as usize;
                            }
                        }
                        PowerTab::Duplicates => {
                            let len = power.duplicates.rows().len();
                            if len > 0 {
                                let cur = power.duplicates.selected_row.unwrap_or(0) as isize;
                                power.duplicates.selected_row =
                                    Some((cur + delta).clamp(0, len as isize - 1) as usize);
                            }
                        }
                        PowerTab::Collections => {
                            let len = match power.collections.section {
                                CollectionSection::Collections => {
                                    self.state.collections.collections.len()
                                }
                                CollectionSection::Tags => self.state.collections.tags.len(),
                                CollectionSection::SavedSearches => {
                                    self.state.collections.saved_searches.len()
                                }
                            };
                            if len > 0 {
                                let next = (power.collections.selected as isize + delta)
                                    .clamp(0, len as isize - 1)
                                    as usize;
                                power.collections.selected = next;
                                power.collections.selected_entry = None;
                                let section = power.collections.section;
                                let name = match section {
                                    CollectionSection::Collections => self
                                        .state
                                        .collections
                                        .collections
                                        .get(next)
                                        .map(|c| c.name.clone()),
                                    CollectionSection::Tags => self
                                        .state
                                        .collections
                                        .tags
                                        .get(next)
                                        .map(|t| t.name.clone()),
                                    CollectionSection::SavedSearches => self
                                        .state
                                        .collections
                                        .saved_searches
                                        .get(next)
                                        .map(|s| s.name.clone()),
                                };
                                if let Some(name) = name {
                                    power.collections.name_input = name;
                                }
                                query_collection = true;
                            }
                        }
                        PowerTab::Recovery => {
                            let len = power.recovery.proposals.len();
                            if len > 0 {
                                power.recovery.selected = (power.recovery.selected as isize + delta)
                                    .clamp(0, len as isize - 1)
                                    as usize;
                            }
                        }
                        PowerTab::BatchRename | PowerTab::Storage => {}
                    }
                }
                if query_collection {
                    self.request_collection_query();
                }
                self.mark_dirty();
            }
            Key::Named(NamedKey::Enter) if !event.repeat => match tab {
                PowerTab::BatchRename => {
                    self.handle_power_action(
                        _event_loop,
                        PowerAction::BatchApply,
                        false,
                        Instant::now(),
                    );
                }
                PowerTab::Duplicates => {
                    if let Some(row) = self
                        .state
                        .power
                        .as_ref()
                        .and_then(|power| power.duplicates.selected_row)
                    {
                        self.handle_power_action(
                            _event_loop,
                            PowerAction::DuplicatesRow(row),
                            false,
                            Instant::now(),
                        );
                    }
                }
                PowerTab::Storage => {
                    if let Some(id) = self
                        .state
                        .power
                        .as_ref()
                        .and_then(|power| power.storage.selected_node)
                    {
                        self.handle_power_action(
                            _event_loop,
                            PowerAction::StorageNode(id),
                            false,
                            Instant::now(),
                        );
                    }
                }
                PowerTab::Recovery => {
                    self.handle_power_action(
                        _event_loop,
                        PowerAction::RecoveryExecute,
                        false,
                        Instant::now(),
                    );
                }
                PowerTab::Compare | PowerTab::Collections => {}
            },
            _ => {}
        }
        let _ = ctrl;
        let _ = alt;
        true
    }

    fn handle_modal_key(&mut self, event_loop: &dyn ActiveEventLoop, event: &KeyEvent) -> bool {
        if self.state.power.is_some() {
            return self.handle_power_key(event_loop, event);
        }
        if self.state.palette.is_some() {
            let ctrl = self.modifiers.control_key();
            let alt = self.modifiers.alt_key();
            match &event.logical_key {
                Key::Named(NamedKey::Escape) if !event.repeat => self.close_palette(),
                Key::Named(NamedKey::ArrowUp) => {
                    if let Some(p) = self.state.palette.as_mut() {
                        p.selected = p.selected.saturating_sub(1);
                    }
                    self.mark_dirty();
                }
                Key::Named(NamedKey::ArrowDown) => {
                    let count = self
                        .state
                        .palette
                        .as_ref()
                        .map(|p| filter_commands(&self.state, &p.query).len())
                        .unwrap_or(0);
                    if let Some(p) = self.state.palette.as_mut()
                        && count > 0
                    {
                        p.selected = (p.selected + 1).min(count - 1);
                    }
                    self.mark_dirty();
                }
                Key::Named(NamedKey::Backspace) if !ctrl && !alt => {
                    if let Some(p) = self.state.palette.as_mut() {
                        p.query.pop();
                        p.selected = 0;
                    }
                    self.mark_dirty();
                }
                Key::Named(NamedKey::Enter) if !event.repeat => {
                    let chosen = self.state.palette.as_ref().and_then(|p| {
                        let list = filter_commands(&self.state, &p.query);
                        list.get(p.selected.min(list.len().saturating_sub(1)))
                            .filter(|c| c.enabled)
                            .map(|c| c.id)
                    });
                    if let Some(id) = chosen {
                        self.execute_palette_command(event_loop, id);
                    } else {
                        let reason = self.state.palette.as_ref().and_then(|p| {
                            let list = filter_commands(&self.state, &p.query);
                            list.get(p.selected.min(list.len().saturating_sub(1)))
                                .and_then(|c| c.reason)
                        });
                        if let Some(reason) = reason {
                            self.state.set_transient(
                                format!("Command unavailable: {reason}"),
                                Duration::from_secs(2),
                                Instant::now(),
                            );
                        }
                        self.mark_dirty();
                    }
                }
                Key::Character(text) if !ctrl && !alt => {
                    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
                    if !clean.is_empty()
                        && let Some(p) = self.state.palette.as_mut()
                    {
                        if p.query.chars().count() < MAX_QUERY_CHARS {
                            p.query.push_str(&clean);
                        }
                        p.selected = 0;
                        self.mark_dirty();
                    }
                }
                _ => {}
            }
            return true;
        }
        if self.state.navigator.is_some() {
            let ctrl = self.modifiers.control_key();
            let alt = self.modifiers.alt_key();
            let mut trigger_request = false;
            match &event.logical_key {
                Key::Named(NamedKey::Escape) if !event.repeat => self.close_navigator(),
                Key::Named(NamedKey::Tab) if !event.repeat => {
                    if let Some(nav) = self.state.navigator.as_mut() {
                        nav.focus_root = !nav.focus_root;
                    }
                    self.mark_dirty();
                }
                Key::Character(text) if ctrl && text.eq_ignore_ascii_case("m") => {
                    if let Some(nav) = self.state.navigator.as_mut() {
                        nav.mode = match nav.mode {
                            NavigatorMode::Fuzzy => NavigatorMode::Content,
                            NavigatorMode::Content => NavigatorMode::Fuzzy,
                        };
                    }
                    trigger_request = true;
                }
                Key::Character(text) if ctrl && text.eq_ignore_ascii_case("h") => {
                    if let Some(nav) = self.state.navigator.as_mut() {
                        nav.include_hidden = !nav.include_hidden;
                    }
                    trigger_request = true;
                }
                Key::Named(NamedKey::ArrowUp) => {
                    if let Some(nav) = self.state.navigator.as_mut() {
                        nav.selected = nav.selected.saturating_sub(1);
                    }
                    self.state.bump_ui_revision();
                    self.mark_dirty();
                }
                Key::Named(NamedKey::ArrowDown) => {
                    if let Some(nav) = self.state.navigator.as_mut()
                        && !nav.results.is_empty()
                    {
                        nav.selected = (nav.selected + 1).min(nav.results.len() - 1);
                    }
                    self.state.bump_ui_revision();
                    self.mark_dirty();
                }
                Key::Named(NamedKey::Enter) if !event.repeat => {
                    let focus_root = self
                        .state
                        .navigator
                        .as_ref()
                        .is_some_and(|nav| nav.focus_root);
                    if focus_root {
                        let root = self.state.navigator.as_ref().and_then(|nav| {
                            nav.root_edit.as_ref().and_then(|edit| {
                                edit.resolve(&self.state.home, &self.state.dir.path).ok()
                            })
                        });
                        if let Some(root) = root {
                            if let Some(nav) = self.state.navigator.as_mut() {
                                nav.root_edit = Some(PathEdit::for_path(&root));
                                nav.root = root;
                                nav.focus_root = false;
                            }
                            trigger_request = true;
                        } else {
                            if let Some(nav) = self.state.navigator.as_mut() {
                                nav.error = Some("Enter an absolute or ~/ folder path".to_string());
                            }
                            self.mark_dirty();
                        }
                    } else {
                        self.activate_navigator_selection();
                    }
                }
                Key::Named(NamedKey::Backspace) if !ctrl && !alt => {
                    if let Some(nav) = self.state.navigator.as_mut() {
                        if nav.focus_root {
                            if let Some(edit) = nav.root_edit.as_mut() {
                                edit.backspace();
                            }
                        } else {
                            nav.query.pop();
                            trigger_request = true;
                        }
                    }
                    self.mark_dirty();
                }
                Key::Character(text) if !ctrl && !alt => {
                    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
                    if !clean.is_empty()
                        && let Some(nav) = self.state.navigator.as_mut()
                    {
                        if nav.focus_root {
                            if let Some(edit) = nav.root_edit.as_mut() {
                                edit.insert(&clean);
                            }
                        } else if nav.query.chars().count() < MAX_QUERY_CHARS {
                            nav.query.push_str(&clean);
                            trigger_request = true;
                        }
                    }
                    self.mark_dirty();
                }
                _ => {}
            }
            if trigger_request {
                self.request_navigator();
            }
            return true;
        }
        if self.state.conflict.is_some() {
            let ctrl = self.modifiers.control_key();
            let _ = ctrl;
            match &event.logical_key {
                Key::Named(NamedKey::Escape) if !event.repeat => {
                    if let Some(c) = self.state.conflict.as_ref() {
                        self.ops.cancel(c.prompt.job_id);
                    }
                    self.state.conflict = None;
                    self.mark_dirty();
                }
                Key::Named(NamedKey::ArrowLeft) | Key::Named(NamedKey::ArrowRight) => {
                    if let Some(c) = self.state.conflict.as_mut() {
                        let delta: isize =
                            if matches!(event.logical_key, Key::Named(NamedKey::ArrowLeft)) {
                                -1
                            } else {
                                1
                            };
                        c.selected = ((c.selected as isize + delta).rem_euclid(4)) as usize;
                    }
                    self.mark_dirty();
                }
                Key::Named(NamedKey::Tab) => {
                    if let Some(c) = self.state.conflict.as_mut() {
                        let delta = if self.modifiers.shift_key() { -1 } else { 1 };
                        c.selected = ((c.selected as isize + delta).rem_euclid(4)) as usize;
                    }
                    self.mark_dirty();
                }
                Key::Named(NamedKey::Enter) if !event.repeat => {
                    let idx = self
                        .state
                        .conflict
                        .as_ref()
                        .map(|c| c.selected)
                        .unwrap_or(1);
                    self.resolve_conflict_button(idx);
                }
                Key::Character(text) if text.eq_ignore_ascii_case("a") && !event.repeat => {
                    if let Some(c) = self.state.conflict.as_mut() {
                        c.apply_all = !c.apply_all;
                    }
                    self.mark_dirty();
                }
                _ => {}
            }
            return true;
        }
        if self.state.dialog.is_some() {
            let ctrl = self.modifiers.control_key();
            let alt = self.modifiers.alt_key();
            match &event.logical_key {
                Key::Named(NamedKey::Escape) if !event.repeat => {
                    self.cancel_dialog();
                    return true;
                }
                Key::Named(NamedKey::Enter) if !event.repeat => {
                    let focus = self
                        .state
                        .dialog
                        .as_ref()
                        .map(|d| d.focus_button)
                        .unwrap_or(0);
                    if focus == 1 {
                        self.cancel_dialog();
                    } else {
                        self.submit_dialog();
                    }
                    return true;
                }
                Key::Named(NamedKey::Tab) => {
                    if let Some(d) = self.state.dialog.as_mut() {
                        d.focus_button = 1 - d.focus_button.min(1);
                        d.error = None;
                    }
                    self.mark_dirty();
                    return true;
                }
                _ => {}
            }
            let mut handled = true;
            match &event.logical_key {
                Key::Named(NamedKey::Backspace) => {
                    if let Some(edit) = dialog_edit_mut(&mut self.state.dialog) {
                        edit.backspace();
                    }
                }
                Key::Named(NamedKey::Delete) => {
                    if let Some(edit) = dialog_edit_mut(&mut self.state.dialog) {
                        edit.delete();
                    }
                }
                Key::Named(NamedKey::ArrowLeft) if !alt => {
                    if let Some(edit) = dialog_edit_mut(&mut self.state.dialog) {
                        edit.left();
                    }
                }
                Key::Named(NamedKey::ArrowRight) if !alt => {
                    if let Some(edit) = dialog_edit_mut(&mut self.state.dialog) {
                        edit.right();
                    }
                }
                Key::Named(NamedKey::Home) => {
                    if let Some(edit) = dialog_edit_mut(&mut self.state.dialog) {
                        edit.home();
                    }
                }
                Key::Named(NamedKey::End) => {
                    if let Some(edit) = dialog_edit_mut(&mut self.state.dialog) {
                        edit.end();
                    }
                }
                Key::Character(text) if ctrl => {
                    for ch in text.chars() {
                        if ch.eq_ignore_ascii_case(&'a')
                            && let Some(edit) = dialog_edit_mut(&mut self.state.dialog)
                        {
                            edit.select_all();
                        }
                    }
                }
                Key::Character(_) | Key::Named(_) => {
                    if !ctrl
                        && !alt
                        && let Some(text) = &event.text
                        && let Some(edit) = dialog_edit_mut(&mut self.state.dialog)
                    {
                        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
                        if !clean.is_empty() {
                            if edit.select_all {
                                edit.text.clear();
                                edit.cursor = 0;
                                edit.select_all = false;
                            }
                            edit.insert(&clean);
                            if let Some(d) = self.state.dialog.as_mut() {
                                d.error = None;
                                d.focus_button = 0;
                            }
                        }
                    } else {
                        handled = false;
                    }
                }
                _ => handled = false,
            }
            let _ = event_loop;
            if handled {
                self.mark_dirty();
            }
            return true;
        }
        if self.state.open_with.is_some() {
            match &event.logical_key {
                Key::Named(NamedKey::Escape) if !event.repeat => self.close_open_with(),
                Key::Named(NamedKey::ArrowUp) => {
                    if let Some(ow) = self.state.open_with.as_mut()
                        && !ow.apps.is_empty()
                    {
                        ow.selected = ow.selected.saturating_sub(1);
                    }
                    self.mark_dirty();
                }
                Key::Named(NamedKey::ArrowDown) => {
                    if let Some(ow) = self.state.open_with.as_mut()
                        && !ow.apps.is_empty()
                    {
                        ow.selected = (ow.selected + 1).min(ow.apps.len() - 1);
                    }
                    self.mark_dirty();
                }
                Key::Named(NamedKey::Home) => {
                    if let Some(ow) = self.state.open_with.as_mut() {
                        ow.selected = 0;
                    }
                    self.mark_dirty();
                }
                Key::Named(NamedKey::End) => {
                    if let Some(ow) = self.state.open_with.as_mut()
                        && !ow.apps.is_empty()
                    {
                        ow.selected = ow.apps.len() - 1;
                    }
                    self.mark_dirty();
                }
                Key::Named(NamedKey::Enter) if !event.repeat => self.launch_open_with(),
                _ => {}
            }
            return true;
        }
        if self.state.properties.is_some() {
            if matches!(
                &event.logical_key,
                Key::Named(NamedKey::Escape) | Key::Named(NamedKey::Enter)
            ) && !event.repeat
            {
                self.close_properties();
            }
            return true;
        }
        if self.state.archive_browser.is_some() {
            match &event.logical_key {
                Key::Named(NamedKey::Escape) if !event.repeat => self.close_archive_browser(),
                Key::Named(NamedKey::ArrowUp) => self.archive_move_cursor(-1, None),
                Key::Named(NamedKey::ArrowDown) => self.archive_move_cursor(1, None),
                Key::Named(NamedKey::PageUp) => self.archive_move_cursor(-1, Some(10)),
                Key::Named(NamedKey::PageDown) => self.archive_move_cursor(1, Some(10)),
                Key::Named(NamedKey::Home) => {
                    if let Some(archive) = self.state.archive_browser.as_mut() {
                        archive.cursor = 0;
                        archive.scroll = 0;
                    }
                    self.mark_dirty();
                }
                Key::Named(NamedKey::End) => {
                    if let Some(archive) = self.state.archive_browser.as_mut()
                        && !archive.entries.is_empty()
                    {
                        archive.cursor = archive.entries.len() - 1;
                    }
                    self.mark_dirty();
                }
                Key::Named(NamedKey::Tab) if !event.repeat => {
                    if let Some(archive) = self.state.archive_browser.as_mut() {
                        let next = if self.modifiers.shift_key() {
                            match archive.button_focus {
                                None | Some(0) => 2,
                                Some(n) => n - 1,
                            }
                        } else {
                            match archive.button_focus {
                                None | Some(2) => 0,
                                Some(n) => n + 1,
                            }
                        };
                        archive.button_focus = Some(next);
                    }
                    self.mark_dirty();
                }
                Key::Named(NamedKey::Enter) if !event.repeat => {
                    let focus = self
                        .state
                        .archive_browser
                        .as_ref()
                        .and_then(|a| a.button_focus);
                    match focus {
                        Some(0) => self.submit_archive_extract(false),
                        Some(1) => self.submit_archive_extract(true),
                        Some(_) => self.close_archive_browser(),
                        None => self.toggle_archive_entry(),
                    }
                }
                Key::Character(t) if t == " " && !event.repeat => {
                    self.toggle_archive_entry();
                }
                Key::Character(t)
                    if self.modifiers.control_key() && t.eq_ignore_ascii_case("a") =>
                {
                    self.select_all_archive_entries();
                }
                _ => {}
            }
            return true;
        }
        false
    }

    // -----------------------------------------------------------------
    // Scan messages
    // -----------------------------------------------------------------

    fn process_async_events(&mut self) -> bool {
        let mut changed = false;
        let now = Instant::now();

        self.search_client.begin_drain();
        while let Some(result) = self.search_client.try_recv() {
            if result.request_id != self.state.search.request_id
                || result.generation != self.state.dir.generation
                || result.path != self.state.dir.path
                || result.query != self.state.search_query
            {
                continue;
            }
            changed = true;
            self.state.search.loading = false;
            if let Some(err) = result.error {
                self.state.search.error = Some(err);
                self.state.search.matches = None;
                self.state.dir.set_search_filter(None);
            } else if let Some(matches) = result.matches {
                let count = matches.len();
                self.state.search.matches = Some(count);
                self.state.search.error = None;
                self.state.dir.set_search_filter(Some(matches));
            } else {
                self.state.search.matches = None;
                self.state.search.error = None;
                self.state.dir.set_search_filter(None);
            }
        }

        self.preview_client.begin_drain();
        while let Some(event) = self.preview_client.try_recv() {
            match event {
                PreviewEvent::Loaded {
                    request_id,
                    path,
                    page: _,
                    result,
                } => {
                    if self.state.lens.accept_result(request_id, &path, result) {
                        self.lens_scroll_accum = 0.0;
                        changed = true;
                    }
                }
            }
        }

        self.navigator_client.begin_drain();
        while let Some(event) = self.navigator_client.try_recv() {
            if let Some(nav) = self.state.navigator.as_mut()
                && nav.apply_event(event)
            {
                changed = true;
            }
        }

        self.thumbnail_client.begin_drain();
        while let Some(event) = self.thumbnail_client.try_recv() {
            match event {
                ThumbnailEvent::Ready(ready) => {
                    let current_gen = self.state.dir.generation;
                    let current = self.state.thumbnails.pending.get(&ready.path).copied()
                        == Some(ready.request_id);
                    if !current {
                        continue;
                    }
                    self.state.thumbnails.pending.remove(&ready.path);
                    if ready.dir_generation == current_gen
                        || (self.state.commander.initialized
                            && self.state.commander.inactive.dir.generation == ready.dir_generation)
                    {
                        changed = true;
                        self.state.thumbnails.failed.remove(&ready.path);
                        self.state.thumbnails.insert(ready.path, ready.image);
                    }
                }
                ThumbnailEvent::Failed {
                    request_id,
                    dir_generation,
                    path,
                    name: _,
                    error,
                } => {
                    if self.state.thumbnails.pending.get(&path).copied() != Some(request_id) {
                        continue;
                    }
                    self.state.thumbnails.pending.remove(&path);
                    let current_gen = self.state.dir.generation;
                    if dir_generation == current_gen
                        || (self.state.commander.initialized
                            && self.state.commander.inactive.dir.generation == dir_generation)
                    {
                        changed = true;
                        self.state.thumbnails.failed.insert(path, error);
                    }
                }
            }
        }

        let display_item = |path: &Path| -> String {
            path.file_name()
                .map(crate::fs::sanitize_os_str)
                .unwrap_or_else(|| crate::fs::sanitize_os_str(path.as_os_str()))
        };

        self.open_client.begin_drain();
        while let Some(event) = self.open_client.try_recv() {
            changed = true;
            match event {
                OpenEvent::Opened {
                    path: _, app_name, ..
                } => {
                    self.state.set_transient(
                        format!("Opened with {app_name}"),
                        Duration::from_secs(3),
                        now,
                    );
                }
                OpenEvent::NoAssociation { path, mime, .. } => {
                    self.state.set_transient(
                        format!("No default application for {mime}; choose Open With…"),
                        Duration::from_secs(3),
                        now,
                    );
                    self.open_with_dialog(path);
                }
                OpenEvent::Failed { path, error, .. } => {
                    self.state.set_transient(
                        format!("Could not open {}: {error}", display_item(&path)),
                        Duration::from_secs(5),
                        now,
                    );
                }
                OpenEvent::Apps {
                    request_id,
                    path,
                    mime,
                    result,
                } => {
                    if let Some(ow) = self.state.open_with.as_mut()
                        && ow.request_id == request_id
                        && ow.path == path
                    {
                        ow.loading = false;
                        match result {
                            Ok(apps) => {
                                ow.mime = Some(mime);
                                ow.apps = apps;
                                ow.selected = 0;
                                ow.error = None;
                            }
                            Err(err) => {
                                ow.error = Some(err);
                            }
                        }
                    }
                }
            }
        }

        self.properties_client.begin_drain();
        while let Some(event) = self.properties_client.try_recv() {
            match event {
                PropertiesEvent::Basic {
                    request_id,
                    path,
                    result,
                } => {
                    if let Some(props) = self.state.properties.as_mut()
                        && props.request_id == request_id
                        && props.path == path
                    {
                        changed = true;
                        props.loading = false;
                        match result {
                            Ok(data) => {
                                props.data = Some(data);
                                props.error = None;
                            }
                            Err(err) => {
                                props.error = Some(err);
                            }
                        }
                    }
                }
                PropertiesEvent::Sized {
                    request_id,
                    path,
                    state,
                } => {
                    if let Some(props) = self.state.properties.as_mut()
                        && props.request_id == request_id
                        && props.path == path
                        && let Some(data) = props.data.as_mut()
                    {
                        changed = true;
                        data.dir_size = state;
                    }
                }
            }
        }

        self.archive_client.begin_drain();
        while let Some(ArchiveClientEvent::Listed {
            request_id,
            path,
            destination,
            result,
        }) = self.archive_client.try_recv()
        {
            if let Some(archive) = self.state.archive_browser.as_mut()
                && archive.request_id == request_id
                && archive.path == path
                && archive.destination == destination
            {
                changed = true;
                archive.loading = false;
                match result {
                    Ok((kind, entries)) => {
                        archive.kind = Some(kind);
                        archive.entries = entries;
                        archive.selected.clear();
                        archive.cursor = 0;
                        archive.scroll = 0;
                        archive.button_focus = None;
                        archive.error = None;
                    }
                    Err(err) => {
                        archive.error = Some(err);
                    }
                }
            }
        }

        self.devices_client.begin_drain();
        while let Some(event) = self.devices_client.try_recv() {
            match event {
                DeviceEvent::List {
                    request_id,
                    devices,
                } => {
                    if request_id == self.state.devices.request_id {
                        changed = true;
                        self.state.devices.loading = false;
                        self.state.devices.devices = devices;
                        self.state.devices.error = None;
                        self.state.bump_ui_revision();
                    }
                }
                DeviceEvent::ActionResult {
                    request_id,
                    kind,
                    device,
                    result,
                } => {
                    let was_pending = self.state.devices.finish_action(request_id);
                    if !was_pending {
                        // Stale result for an older request: never disturb the
                        // currently pending device action.
                        continue;
                    }
                    changed = true;
                    let name = display_item(&device);
                    match result {
                        Ok(msg) => {
                            self.state.set_transient(
                                format!("{} {name}: {msg}", kind.verb()),
                                Duration::from_secs(4),
                                now,
                            );
                        }
                        Err(err) => {
                            self.state.devices.error = Some(err.clone());
                            self.state.set_transient(
                                format!("{} {name} failed: {err}", kind.verb()),
                                Duration::from_secs(5),
                                now,
                            );
                        }
                    }
                    self.refresh_devices();
                }
            }
        }
        self.batch_planner.begin_drain();
        while let Some(event) = self.batch_planner.try_recv() {
            match event {
                RenamePlanEvent::Finished { request_id, plan } => {
                    if let Some(power) = self.state.power.as_mut()
                        && power.tab == PowerTab::BatchRename
                        && power.apply_batch_plan(request_id, plan)
                    {
                        changed = true;
                    }
                }
            }
        }

        self.compare_client.begin_drain();
        while let Some(event) = self.compare_client.try_recv() {
            if let Some(power) = self.state.power.as_mut()
                && power.tab == PowerTab::Compare
                && power.apply_compare_event(event)
            {
                changed = true;
            }
        }

        self.duplicate_client.begin_drain();
        while let Some(event) = self.duplicate_client.try_recv() {
            let mut submit_trash: Option<Vec<PathBuf>> = None;
            if let DuplicateEvent::Verified {
                request_id,
                verified,
                rejected,
                ..
            } = &event
                && self
                    .state
                    .power
                    .as_ref()
                    .is_some_and(|power| power.duplicates.verify_request_id == *request_id)
                && !verified.is_empty()
            {
                let _ = rejected;
                submit_trash = Some(verified.iter().map(|v| v.path.clone()).collect());
            }
            if let Some(paths) = submit_trash {
                match self.state.submit_operation(
                    &self.ops,
                    OperationRequest::trash(paths, ConflictPolicy::Ask),
                ) {
                    Ok(_) => {
                        self.state.ops.open = true;
                        if let Some(power) = self.state.power.as_mut() {
                            power.duplicates.checked.clear();
                            power.duplicates.status = Some(
                                "Copy cleanup verified; Trash job started through the operation engine"
                                    .to_string(),
                            );
                        }
                    }
                    Err(err) => {
                        if let Some(power) = self.state.power.as_mut() {
                            power.set_status(format!("Duplicate cleanup not started: {err}"));
                        }
                    }
                }
                changed = true;
            }
            if let Some(power) = self.state.power.as_mut()
                && power.tab == PowerTab::Duplicates
                && power.apply_duplicate_event(event)
            {
                changed = true;
            }
        }

        self.storage_client.begin_drain();
        while let Some(event) = self.storage_client.try_recv() {
            if let Some(power) = self.state.power.as_mut()
                && power.tab == PowerTab::Storage
                && power.apply_storage_event(event)
            {
                changed = true;
            }
        }

        self.collection_client.begin_drain();
        while let Some(event) = self.collection_client.try_recv() {
            if let Some(power) = self.state.power.as_mut()
                && power.tab == PowerTab::Collections
                && power.apply_collection_event(event)
            {
                changed = true;
            }
        }

        self.recovery_client.begin_drain();
        while let Some(event) = self.recovery_client.try_recv() {
            if let Some(power) = self.state.power.as_mut()
                && power.tab == PowerTab::Recovery
                && power.apply_recovery_event(event)
            {
                changed = true;
            }
        }
        changed
    }

    fn process_wakeups(&mut self, event_loop: &dyn ActiveEventLoop) {
        // Accessibility actions queued from another thread.
        let events = self.a11y.drain();
        if !events.is_empty() {
            for event in events {
                match event {
                    A11yEvent::RequestInitialTree => {
                        let focused = self.state.window_focused;
                        self.a11y.update(&self.state, &self.layout, focused);
                        self.mark_dirty();
                    }
                    A11yEvent::Deactivated => {}
                    A11yEvent::Action(request) => self.handle_a11y_action(event_loop, request),
                }
            }
        }
        // Scan worker batches (two independent pane clients).
        let mut received = 0usize;
        for index in 0..2 {
            self.scans[index].begin_drain();
            loop {
                let message = self.scans[index].try_recv();
                let Some(message) = message else {
                    break;
                };
                received += 1;
                self.handle_scan_message(event_loop, message);
            }
        }
        if self.process_op_events() {
            received += 1;
        }
        if self.process_async_events() {
            received += 1;
        }
        if received > 0 {
            self.mark_dirty();
        }
    }

    fn handle_scan_message(&mut self, event_loop: &dyn ActiveEventLoop, message: ScanMessage) {
        // Centralized generation routing: active/inactive ownership is checked
        // before dispatch, and stale generations can never update either pane.
        match self.state.scan_destination(message.generation()) {
            Some(ScanDestination::Inactive) => {
                let update = self.state.apply_inactive_scan_message(message);
                if update.invalidate_frame {
                    self.frames.mark_dirty();
                }
                if update.reveal_name.is_some() {
                    self.reveal_inactive_name = update.reveal_name;
                }
                return;
            }
            Some(ScanDestination::Active) => {}
            None => return,
        }
        match message {
            ScanMessage::DirMeta { meta, .. } => {
                self.state.dir.dir_meta = meta;
                self.frames.mark_dirty();
            }
            ScanMessage::Batch { entries, .. } => {
                let now = Instant::now();
                if self.first_batch_at.is_none() {
                    self.first_batch_at = Some(now);
                }
                let batch_len = entries.len();
                if let Some(bench) = self.bench.as_mut() {
                    match bench.phase {
                        BenchPhase::AwaitListing | BenchPhase::Idle | BenchPhase::Scroll => {
                            bench.batch_count += 1;
                            bench.max_batch_entries = bench.max_batch_entries.max(batch_len);
                            if bench.first_batch_ms.is_none() {
                                if let Some(t) = self.scan_requested_at {
                                    bench.first_batch_ms =
                                        Some(now.duration_since(t).as_secs_f64() * 1000.0);
                                }
                                bench.first_batch_process_ms =
                                    Some(now.duration_since(self.started).as_secs_f64() * 1000.0);
                            }
                        }
                        BenchPhase::AwaitNav => {
                            if let Some(nav) = bench.nav.as_mut() {
                                nav.listed = true;
                                if nav.first_batch_ms.is_none() {
                                    nav.first_batch_ms = Some(
                                        now.duration_since(nav.requested_at).as_secs_f64() * 1000.0,
                                    );
                                }
                            }
                        }
                        BenchPhase::Done => {}
                    }
                }
                self.state.dir.append_entries(entries);
                self.frames.mark_dirty();
            }
            ScanMessage::Sorted {
                request_id: _,
                sort: _,
                order,
                ..
            } => {
                // Responses arrive in request order and the worker updates its
                // retained keys after each one; applying every response for
                // the current generation keeps the worker keys and UI entries
                // in lockstep even when several sort clicks were queued.
                self.state.dir.apply_order(order);
                self.reveal_primary_next = true;
                self.frames.mark_dirty();
            }
            ScanMessage::Complete {
                generation,
                outcome,
                ..
            } => {
                let now = Instant::now();
                self.complete_at = Some(now);
                self.scan_complete_seen = true;
                let failed_kind = outcome.fatal.as_ref().map(|e| e.kind);
                self.scan_outcome_failed = outcome.fatal.is_some();
                let failed = outcome.fatal.is_some();
                self.state.dir.complete(outcome);
                if let Some(bench) = self.bench.as_mut() {
                    match bench.phase {
                        BenchPhase::AwaitListing | BenchPhase::Idle | BenchPhase::Scroll => {
                            bench.initial_complete = true;
                            if bench.complete_ms.is_none() {
                                if let Some(t) = self.scan_requested_at {
                                    bench.complete_ms =
                                        Some(now.duration_since(t).as_secs_f64() * 1000.0);
                                }
                                bench.complete_process_ms =
                                    Some(now.duration_since(self.started).as_secs_f64() * 1000.0);
                            }
                        }
                        BenchPhase::AwaitNav => {
                            if let Some(nav) = bench.nav.as_mut() {
                                nav.entries = self.state.dir.entries.len();
                                nav.failed = failed;
                                nav.complete_ms = Some(
                                    now.duration_since(nav.requested_at).as_secs_f64() * 1000.0,
                                );
                            }
                        }
                        BenchPhase::Done => {}
                    }
                }
                self.reveal_primary_next =
                    self.state.dir.primary_pos.is_some() || self.state.dir.pending_select.is_some();
                // Re-scan may reflect changed file identities/content metadata;
                // clear memory thumbnails so the next visible grid request
                // recomputes the metadata-keyed cache identity.
                self.thumbnail_client.cancel();
                self.state.thumbnails.cache.clear();
                self.state.thumbnails.order.clear();
                self.state.thumbnails.bytes = 0;
                self.state.thumbnails.pending.clear();
                self.state.thumbnails.failed.clear();
                self.state.thumbnails.generation = generation;
                if self.state.search.active && !self.state.search_query.trim().is_empty() {
                    self.request_search();
                }
                self.frames.mark_dirty();
                // A dropped regular file lands on NotADirectory: open its
                // parent folder and select the file, all without UI-thread IO.
                if failed_kind == Some(ScanErrorKind::NotADirectory) {
                    if let Some(drop) = self.pending_drop_path.clone()
                        && drop == self.state.dir.path
                    {
                        self.pending_drop_path = None;
                        if self.state.back.last() == Some(&drop) {
                            self.state.back.pop();
                        }
                        if let Some(parent) = drop.parent() {
                            let name = drop.file_name().map(OsString::from);
                            self.navigate_to(parent.to_path_buf(), false, true);
                            self.state.dir.pending_select = name;
                            self.mark_dirty();
                        }
                    }
                } else if self.pending_drop_path.is_some() {
                    self.pending_drop_path = None;
                }
                let _ = event_loop;
            }
        }
    }

    // -----------------------------------------------------------------
    // Pointer / keyboard input
    // -----------------------------------------------------------------

    fn logical_pointer(&self, position: PhysicalPosition<f64>) -> (f32, f32) {
        let scale = self.state.scale.max(0.1) as f64;
        ((position.x / scale) as f32, (position.y / scale) as f32)
    }

    fn handle_pointer_moved(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        position: PhysicalPosition<f64>,
    ) {
        let (x, y) = self.logical_pointer(position);
        self.state.pointer = (x, y);
        if self.commander_drag {
            self.set_commander_ratio_from_pointer(x);
            return;
        }
        if self.scroll_drag {
            self.scroll_to_pointer(y);
            return;
        }
        if self.pointer_down
            && let Some(pending) = self.state.drag_pending.clone()
        {
            let dx = x - pending.start.0;
            let dy = y - pending.start.1;
            if dx * dx + dy * dy >= 64.0 {
                self.state.drag_pending = None;
                self.start_outgoing_drag(event_loop, &pending.name);
                return;
            }
        }
        self.update_hover();
    }

    fn handle_pointer_button(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        state: ElementState,
        position: PhysicalPosition<f64>,
    ) {
        let (x, y) = self.logical_pointer(position);
        self.state.pointer = (x, y);
        match state {
            ElementState::Released => {
                self.pointer_down = false;
                self.scroll_drag = false;
                self.commander_drag = false;
                self.state.drag_pending = None;
            }
            ElementState::Pressed => {
                self.pointer_down = true;
                if self.state.path_edit.is_some() && !self.layout.breadcrumb.contains(x, y) {
                    self.cancel_path_edit();
                    self.frames.mark_dirty();
                    self.rebuild_frame();
                }
                let target = ui::hit_test(&self.layout, &self.state, x, y);
                let now = Instant::now();
                let is_double = match (self.last_click, target) {
                    (Some((t, prev)), Some(cur)) => {
                        prev == cur && now.duration_since(t) < Duration::from_millis(400)
                    }
                    _ => false,
                };
                self.last_click = target.map(|t| (now, t));
                self.state.hover = target;
                if matches!(target, Some(Target::CommanderDivider)) {
                    self.commander_drag = true;
                    self.mark_dirty();
                    return;
                }
                self.dispatch_click(event_loop, target, x, y, is_double, now);
            }
        }
    }

    fn handle_pointer_right_click(
        &mut self,
        _event_loop: &dyn ActiveEventLoop,
        position: PhysicalPosition<f64>,
    ) {
        let (x, y) = self.logical_pointer(position);
        self.state.pointer = (x, y);
        if self.state.power.is_some() {
            return;
        }
        if self.state.path_edit.is_some() {
            self.cancel_path_edit();
            self.frames.mark_dirty();
            self.rebuild_frame();
        }
        let target = {
            let saved = self.state.menu.take();
            let hit = ui::hit_test_base(&self.layout, &self.state, x, y);
            let _ = saved;
            hit
        };
        match target {
            Some(Target::Item(pos)) => {
                let Some(entry) = self.state.dir.visible_entry(pos) else {
                    return;
                };
                let name = entry.name.clone();
                if !self.state.dir.is_selected(&name) {
                    self.state.dir.select_single(Some(pos));
                }
                self.state.focus = FocusRegion::List;
                self.state.drag_pending = None;
                self.state.last_click = None;
                self.open_context_menu(x, y, MenuTarget::Entry(name));
            }
            Some(Target::Bookmark(index)) => {
                self.open_context_menu(x, y, MenuTarget::Bookmark(index));
            }
            Some(Target::Recent(index)) => {
                self.open_context_menu(x, y, MenuTarget::Recent(index));
            }
            Some(Target::Device(index)) => {
                self.open_context_menu(x, y, MenuTarget::Device(index));
            }
            None if self.layout.list_area.contains(x, y)
                && !self.layout.rail_overlay
                && !self.layout.inspector_overlay =>
            {
                self.state.dir.clear_selection();
                self.state.focus = FocusRegion::List;
                self.state.drag_pending = None;
                self.state.last_click = None;
                self.open_context_menu(x, y, MenuTarget::Empty);
            }
            _ => {
                self.state.menu = None;
                self.state.hover = None;
                self.mark_dirty();
            }
        }
    }

    fn open_context_menu(&mut self, x: f32, y: f32, target: MenuTarget) {
        let items = build_menu_items(&self.state, &target);
        if items.is_empty() {
            self.state.menu = None;
        } else {
            let revision = self.state.next_menu_revision();
            self.state.menu = Some(ContextMenuState {
                target,
                anchor: (x, y),
                items,
                hovered: None,
                revision,
            });
            self.state.hover = None;
        }
        self.mark_dirty();
    }

    fn execute_menu_action(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        action: MenuAction,
        target: &MenuTarget,
    ) {
        match action {
            MenuAction::OpenFolder => {
                if self.state.is_trash() {
                    return;
                }
                if let MenuTarget::Entry(name) = target
                    && let Some(entry) = self
                        .state
                        .dir
                        .visible_entry(
                            self.state
                                .dir
                                .visible_pos_of_name(name)
                                .unwrap_or(usize::MAX),
                        )
                        .filter(|entry| &entry.name == name)
                {
                    let kind = entry.kind;
                    if kind == EntryKind::Directory {
                        let path = self.state.dir.path.join(name);
                        self.navigate_to(path, true, true);
                    }
                }
            }
            MenuAction::Inspect => {
                self.show_inspector();
                self.state.focus = FocusRegion::List;
                self.mark_dirty();
            }
            MenuAction::CopyPath => {
                if let MenuTarget::Entry(name) = target
                    && let Some(pos) = self.state.dir.visible_pos_of_name(name)
                    && let Some(entry) = self.state.dir.visible_entry(pos)
                {
                    if self.state.is_trash() {
                        if let Some(t) = self.state.trash_entry(name) {
                            let original = t.original_path.clone();
                            let display = t.display_name();
                            self.copy_paths(
                                event_loop,
                                vec![original],
                                format!("Copied original path of {display}"),
                            );
                        }
                    } else {
                        let path = entry.path_in(&self.state.dir.path);
                        let display = self.state.display_entry_name(entry);
                        self.copy_paths(
                            event_loop,
                            vec![path],
                            format!("Copied path of {display}"),
                        );
                    }
                }
            }
            MenuAction::CopyPaths => {
                let paths = self.selected_paths();
                let count = paths.len();
                if count > 0 {
                    self.copy_paths(
                        event_loop,
                        paths,
                        if count == 1 {
                            "Copied 1 path".to_string()
                        } else {
                            format!("Copied {count} paths")
                        },
                    );
                }
            }
            MenuAction::CopyFolderPath => {
                if self.state.is_trash() {
                    return;
                }
                let path = self.state.dir.path.clone();
                let display = display_path(&path, Some(&self.state.home));
                self.copy_paths(
                    event_loop,
                    vec![path],
                    format!("Copied folder path {display}"),
                );
            }
            MenuAction::Refresh => self.refresh_all(),
            MenuAction::ToggleHidden => self.toggle_hidden(),
            MenuAction::SelectAll => {
                self.state.focus = FocusRegion::List;
                self.state.dir.select_all_visible();
                self.mark_dirty();
            }
            MenuAction::ViewList => self.set_view(ViewMode::List),
            MenuAction::ViewGrid => self.set_view(ViewMode::Grid),
            MenuAction::NewFile => self.open_new_dialog(false),
            MenuAction::NewFolder => self.open_new_dialog(true),
            MenuAction::Cut => self.copy_or_cut_selection(false, event_loop),
            MenuAction::Copy => self.copy_or_cut_selection(true, event_loop),
            MenuAction::Paste => self.paste_internal_or_system(event_loop),
            MenuAction::Rename => self.open_rename_dialog(),
            MenuAction::MoveToTrash => self.move_selection_to_trash(),
            MenuAction::Restore => {
                self.state.menu = None;
                self.restore_trash_selection();
            }
            MenuAction::Open => match target {
                MenuTarget::Entry(name) => {
                    if let Some(pos) = self.state.dir.visible_pos_of_name(name)
                        && let Some(entry) = self.state.dir.visible_entry(pos)
                    {
                        let kind = entry.kind;
                        let path = entry.path_in(&self.state.dir.path);
                        if kind == EntryKind::Directory {
                            self.navigate_to(path, true, true);
                        } else if crate::ops::archive::kind_from_extension(Path::new(name))
                            .is_some()
                        {
                            self.open_archive_browser(path);
                        } else {
                            self.open_default_path(path);
                        }
                    }
                }
                MenuTarget::Bookmark(index) => self.activate_bookmark(*index),
                MenuTarget::Recent(index) => self.activate_recent(*index),
                MenuTarget::Device(index) => self.activate_device(*index),
                MenuTarget::Empty => {}
            },
            MenuAction::OpenWith => {
                if let MenuTarget::Entry(name) = target
                    && let Some(pos) = self.state.dir.visible_pos_of_name(name)
                    && let Some(entry) = self.state.dir.visible_entry(pos)
                {
                    let path = entry.path_in(&self.state.dir.path);
                    self.open_with_dialog(path);
                }
            }
            MenuAction::Properties => match target {
                MenuTarget::Entry(name) => {
                    let path = self.state.dir.path.join(name);
                    self.open_properties_path(path);
                }
                MenuTarget::Empty => {
                    let path = self.state.dir.path.clone();
                    self.open_properties_path(path);
                }
                MenuTarget::Bookmark(index) => {
                    if let Some(b) = self.state.bookmarks.list().get(*index) {
                        self.open_properties_path(b.path.clone());
                    }
                }
                MenuTarget::Recent(index) => {
                    if let Some(p) = self.state.recent.get(*index) {
                        self.open_properties_path(p.clone());
                    }
                }
                MenuTarget::Device(_) => {}
            },
            MenuAction::BrowseArchive => {
                if let MenuTarget::Entry(name) = target {
                    let path = self.state.dir.path.join(name);
                    self.open_archive_browser(path);
                }
            }
            MenuAction::AddBookmark => match target {
                MenuTarget::Entry(name) => {
                    let path = self.state.dir.path.join(name);
                    let label = crate::fs::sanitize_os_str(name);
                    self.add_bookmark_path(path, label);
                }
                _ => self.add_bookmark_current(),
            },
            MenuAction::RemoveBookmark => {
                if let MenuTarget::Bookmark(index) = target {
                    self.remove_bookmark(*index);
                }
            }
            MenuAction::RenameBookmark => {
                if let MenuTarget::Bookmark(index) = target {
                    self.rename_bookmark_dialog(*index);
                }
            }
            MenuAction::BookmarkMoveUp => {
                if let MenuTarget::Bookmark(index) = target {
                    self.move_bookmark(*index, true);
                }
            }
            MenuAction::BookmarkMoveDown => {
                if let MenuTarget::Bookmark(index) = target {
                    self.move_bookmark(*index, false);
                }
            }
            MenuAction::RemoveRecent => {
                if let MenuTarget::Recent(index) = target {
                    self.remove_recent(*index);
                }
            }
            MenuAction::DeviceMount => {
                if let MenuTarget::Device(index) = target {
                    self.request_device_action(*index, DeviceActionKind::Mount);
                }
            }
            MenuAction::DeviceUnmount => {
                if let MenuTarget::Device(index) = target {
                    self.request_device_action(*index, DeviceActionKind::Unmount);
                }
            }
            MenuAction::DeviceEject => {
                if let MenuTarget::Device(index) = target {
                    self.request_device_action(*index, DeviceActionKind::Eject);
                }
            }
            MenuAction::Search => {
                self.state.menu = None;
                if !self.state.search.active {
                    self.toggle_search();
                }
                self.mark_dirty();
            }
            MenuAction::NewTab => self.new_tab(),
            MenuAction::DuplicateTab => self.duplicate_current_tab(),
            MenuAction::CloseTab => {
                let active = self.state.active_tab;
                self.close_tab_index(active, event_loop);
            }
            MenuAction::ReopenTab => self.reopen_closed_tab(),
            MenuAction::LensPreview => {
                if let MenuTarget::Entry(name) = target
                    && let Some(pos) = self.state.dir.visible_pos_of_name(name)
                {
                    self.state.dir.select_single(Some(pos));
                }
                self.open_lens_selected();
            }
            MenuAction::CommanderToggle => self.toggle_commander(),
            MenuAction::BatchRename => self.open_power(PowerTab::BatchRename),
            MenuAction::ComparePanes => self.open_power(PowerTab::Compare),
            MenuAction::FindDuplicates => self.open_power(PowerTab::Duplicates),
            MenuAction::AnalyzeStorage => self.open_power(PowerTab::Storage),
            MenuAction::SmartCollections => self.open_power(PowerTab::Collections),
            MenuAction::Recovery => self.open_power(PowerTab::Recovery),
            MenuAction::CommanderCopyOther => self.commander_transfer_other_pane(false),
            MenuAction::CommanderMoveOther => self.commander_transfer_other_pane(true),
            MenuAction::SwitchPane => self.switch_commander_pane(),
            MenuAction::InstantNavigator => self.open_navigator(NavigatorMode::Fuzzy),
            MenuAction::InstantNavigatorContent => self.open_navigator(NavigatorMode::Content),
            MenuAction::CommandPalette => self.open_palette(),
        }
    }

    fn selected_paths(&self) -> Vec<PathBuf> {
        let dir = &self.state.dir;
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

    fn copy_paths(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        paths: Vec<PathBuf>,
        message: String,
    ) {
        if paths.is_empty() {
            return;
        }
        match event_loop.set_clipboard(send_data_for_paths(paths)) {
            Ok(()) => self
                .state
                .set_transient(message, Duration::from_secs(2), Instant::now()),
            Err(err) => self.state.set_transient(
                format!("Clipboard unavailable: {err}"),
                Duration::from_secs(3),
                Instant::now(),
            ),
        }
        self.mark_dirty();
    }

    fn dispatch_click(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        target: Option<Target>,
        x: f32,
        y: f32,
        is_double: bool,
        now: Instant,
    ) {
        let ctrl = self.modifiers.control_key();
        let shift = self.modifiers.shift_key();
        match target {
            Some(Target::Power(action)) => {
                self.handle_power_action(event_loop, action, is_double, now);
            }
            Some(Target::CommanderDivider) => {}
            Some(Target::PaneFocus(side)) => {
                if self.state.commander.enabled && self.state.commander.active != side {
                    self.switch_commander_pane();
                }
                self.state.focus = FocusRegion::List;
                self.mark_dirty();
            }
            Some(Target::InactiveItem(pos)) => {
                if self.state.commander.enabled {
                    self.switch_commander_pane();
                    self.state.dir.select_single(Some(pos));
                    self.state.focus = FocusRegion::List;
                    self.reveal_primary_next = true;
                    self.sync_lens_selection();
                    self.mark_dirty();
                }
            }
            Some(Target::CommanderCopyOther) => self.commander_transfer_other_pane(false),
            Some(Target::CommanderMoveOther) => self.commander_transfer_other_pane(true),
            Some(Target::LensClose) => self.close_lens(),
            Some(Target::LensZoomIn) => self.lens_zoom(1.25),
            Some(Target::LensZoomOut) => self.lens_zoom(0.8),
            Some(Target::LensPagePrev) => self.lens_page_step(-1),
            Some(Target::LensPageNext) => self.lens_page_step(1),
            Some(Target::NavigatorClose) => self.close_navigator(),
            Some(Target::NavigatorField) => {
                if let Some(nav) = self.state.navigator.as_mut() {
                    nav.focus_root = false;
                }
                self.mark_dirty();
            }
            Some(Target::NavigatorRootField) => {
                if let Some(nav) = self.state.navigator.as_mut() {
                    nav.focus_root = true;
                }
                self.mark_dirty();
            }
            Some(Target::NavigatorModeToggle) => {
                if let Some(nav) = self.state.navigator.as_mut() {
                    nav.mode = match nav.mode {
                        NavigatorMode::Fuzzy => NavigatorMode::Content,
                        NavigatorMode::Content => NavigatorMode::Fuzzy,
                    };
                }
                self.request_navigator();
            }
            Some(Target::NavigatorHiddenToggle) => {
                if let Some(nav) = self.state.navigator.as_mut() {
                    nav.include_hidden = !nav.include_hidden;
                }
                self.request_navigator();
            }
            Some(Target::NavigatorItem(index)) => {
                if let Some(nav) = self.state.navigator.as_mut()
                    && index < nav.results.len()
                {
                    nav.selected = index;
                }
                if is_double {
                    self.activate_navigator_selection();
                } else {
                    self.mark_dirty();
                }
            }
            Some(Target::PaletteClose) => self.close_palette(),
            Some(Target::PaletteField) => self.mark_dirty(),
            Some(Target::PaletteItem(index)) => {
                let query = self
                    .state
                    .palette
                    .as_ref()
                    .map(|p| p.query.clone())
                    .unwrap_or_default();
                let command = filter_commands(&self.state, &query).get(index).cloned();
                if let Some(command) = command {
                    if let Some(p) = self.state.palette.as_mut() {
                        p.selected = index;
                    }
                    if command.enabled {
                        self.execute_palette_command(event_loop, command.id);
                    } else if let Some(reason) = command.reason {
                        self.state.set_transient(
                            format!("Command unavailable: {reason}"),
                            Duration::from_secs(2),
                            now,
                        );
                        self.mark_dirty();
                    }
                }
            }
            Some(Target::SearchToggle) => self.toggle_search(),
            Some(Target::SearchField) => {
                self.state.focus = FocusRegion::List;
                self.mark_dirty();
            }
            Some(Target::Tab(index)) => self.switch_tab_index(index),
            Some(Target::TabClose(index)) => {
                self.close_tab_index(index, event_loop);
            }
            Some(Target::TabNew) => self.new_tab(),
            Some(Target::Bookmark(index)) => self.activate_bookmark(index),
            Some(Target::Recent(index)) => self.activate_recent(index),
            Some(Target::Device(index)) => self.activate_device(index),
            Some(Target::PropertiesClose) => self.close_properties(),
            Some(Target::OpenWithClose) => self.close_open_with(),
            Some(Target::OpenWithItem(index)) => {
                if let Some(ow) = self.state.open_with.as_mut()
                    && index < ow.apps.len()
                {
                    ow.selected = index;
                }
                if is_double {
                    self.launch_open_with();
                } else {
                    self.mark_dirty();
                }
            }
            Some(Target::OpenWithButton(index)) => match index {
                0 => self.launch_open_with(),
                _ => self.close_open_with(),
            },
            Some(Target::ArchiveClose) => self.close_archive_browser(),
            Some(Target::ArchiveItem(index)) => {
                if let Some(archive) = self.state.archive_browser.as_mut()
                    && index < archive.entries.len()
                {
                    archive.cursor = index;
                }
                self.toggle_archive_entry();
            }
            Some(Target::ArchiveButton(index)) => match index {
                0 => self.submit_archive_extract(false),
                1 => self.submit_archive_extract(true),
                _ => self.close_archive_browser(),
            },
            Some(Target::CloseModal) => {
                if self.state.open_with.is_some() {
                    self.close_open_with();
                } else if self.state.properties.is_some() {
                    self.close_properties();
                } else if self.state.archive_browser.is_some() {
                    self.close_archive_browser();
                }
            }
            Some(Target::Back) => self.go_back(),
            Some(Target::Forward) => self.go_forward(),
            Some(Target::Up) => self.go_up(),
            Some(Target::Refresh) => self.refresh_all(),
            Some(Target::RailToggle) => self.toggle_rail(),
            Some(Target::InspectorToggle) => self.toggle_inspector(),
            Some(Target::ViewList) => self.set_view(ViewMode::List),
            Some(Target::ViewGrid) => self.set_view(ViewMode::Grid),
            Some(Target::HiddenToggle) => self.toggle_hidden(),
            Some(Target::EditPath) => self.begin_path_edit(),
            Some(Target::RailCollapse) => self.collapse_rail(),
            Some(Target::InspectorCollapse) => self.collapse_inspector(),
            Some(Target::Crumb(index)) => {
                if let Some(crumb) = self.layout.crumbs.get(index) {
                    let path = crumb.path.clone();
                    if path != self.state.dir.path {
                        self.navigate_to(path, true, true);
                    }
                }
            }
            Some(Target::Sort(column)) => {
                let spec = self.state.dir.sort.toggled(column);
                self.set_sort(spec);
            }
            Some(Target::RailItem(index)) => {
                self.activate_place(index, false);
            }
            Some(Target::Item(pos)) => {
                self.state.menu = None;
                self.state.transient = None;
                self.state.focus = FocusRegion::List;
                let Some(entry) = self.state.dir.visible_entry(pos) else {
                    return;
                };
                let name = entry.name.clone();
                let kind = entry.kind;
                if is_double && !ctrl && !shift {
                    self.state.dir.select_single(Some(pos));
                    self.state.drag_pending = None;
                    self.state.last_click = None;
                    if self.state.is_trash() {
                        self.state.set_transient(
                            "Trash items can be restored from the context menu (Shift+F10)",
                            Duration::from_secs(3),
                            now,
                        );
                        self.mark_dirty();
                    } else if kind == EntryKind::Directory {
                        let path = self.state.dir.path.join(&name);
                        self.navigate_to(path, true, true);
                    } else {
                        let path = self.state.dir.path.join(&name);
                        if crate::ops::archive::kind_from_extension(Path::new(&name)).is_some() {
                            self.open_archive_browser(path);
                        } else {
                            self.open_default_path(path);
                        }
                    }
                    return;
                }
                if ctrl {
                    self.state.dir.toggle_select(pos);
                    self.state.drag_pending = None;
                } else if shift {
                    self.state.dir.extend_select_to(pos);
                    self.state.drag_pending = None;
                } else {
                    self.state.dir.select_single(Some(pos));
                    if !self.state.is_trash() {
                        self.state.drag_pending = Some(PendingDrag {
                            name,
                            start: (x, y),
                        });
                    }
                }
                self.mark_dirty();
            }
            Some(Target::ScrollbarTrack) => {
                self.scroll_drag = true;
                self.scroll_to_pointer(y);
            }
            Some(Target::MenuItem(index)) => {
                let Some(menu) = self.state.menu.take() else {
                    return;
                };
                if let Some(item) = menu.items.get(index) {
                    let action = item.action;
                    self.execute_menu_action(event_loop, action, &menu.target);
                }
                self.mark_dirty();
            }
            Some(Target::CloseMenu) => {
                self.state.menu = None;
                self.state.hover = None;
                self.mark_dirty();
            }
            Some(Target::CloseOverlays) => self.close_overlays(),
            Some(Target::OpsToggle) => {
                self.state.ops.open = !self.state.ops.open;
                self.state.menu = None;
                self.mark_dirty();
            }
            Some(Target::OpsClose) => {
                self.state.ops.open = false;
                self.mark_dirty();
            }
            Some(Target::OpsCancel(job_id)) => {
                self.ops.cancel(job_id);
                self.state.set_transient(
                    "Cancelling operation…",
                    Duration::from_secs(2),
                    Instant::now(),
                );
                self.mark_dirty();
            }
            Some(Target::DialogButton(index)) => {
                if self.state.conflict.is_some() {
                    self.resolve_conflict_button(index);
                } else if let Some(dialog) = self.state.dialog.as_ref() {
                    let _ = dialog;
                    if index == 0 {
                        self.submit_dialog();
                    } else {
                        self.cancel_dialog();
                    }
                }
            }
            Some(Target::DialogApplyAll) => {
                if let Some(c) = self.state.conflict.as_mut() {
                    c.apply_all = !c.apply_all;
                }
                self.mark_dirty();
            }
            Some(Target::DialogField) => {
                self.state.menu = None;
                self.mark_dirty();
            }
            None => {
                if self.state.ops.open
                    || self.state.dialog.is_some()
                    || self.state.conflict.is_some()
                    || self.layout.rail_overlay
                    || self.layout.inspector_overlay
                {
                    return;
                }
                if self.layout.list_area.contains(x, y) && self.layout.content.contains(x, y) {
                    self.state.focus = FocusRegion::List;
                    self.state.transient = None;
                    self.state.drag_pending = None;
                    let had_selection = self.state.dir.selected_count() > 0;
                    if had_selection {
                        self.state.dir.clear_selection();
                    }
                    self.state.menu = None;
                    self.mark_dirty();
                } else if self.layout.content.contains(x, y) {
                    self.state.focus = FocusRegion::List;
                    self.mark_dirty();
                } else if self.layout.rail.is_some_and(|r| r.contains(x, y)) {
                    self.state.focus = FocusRegion::Rail;
                    self.mark_dirty();
                }
            }
        }
    }

    fn scroll_to_pointer(&mut self, y: f32) {
        let Some(track) = self.layout.scrollbar_track else {
            return;
        };
        let view = self.state.view;
        let cols = self.view_columns();
        let visible = self.layout.visible_rows.max(1);
        let total = self.state.dir.display_row_count(view, cols);
        let max_first = total.saturating_sub(visible);
        if max_first == 0 {
            return;
        }
        let ratio = ((y - track.y) / track.h.max(1.0)).clamp(0.0, 1.0);
        self.state.dir.scroll_row = (ratio * max_first as f32).round() as usize;
        self.mark_dirty();
    }

    fn handle_mouse_wheel(&mut self, delta: MouseScrollDelta) {
        let (dx, dy) = match delta {
            MouseScrollDelta::LineDelta(x, y) => (x, y),
            MouseScrollDelta::PixelDelta(pos) => (pos.x as f32 / 32.0, pos.y as f32 / 32.0),
            _ => (0.0, 0.0),
        };
        let _ = dx;
        if dy == 0.0 || !dy.is_finite() {
            return;
        }
        let (px, py) = self.state.pointer;
        let lens_contains = self.state.lens.open
            && self
                .layout
                .lens
                .as_ref()
                .is_some_and(|lens| lens.rect.contains(px, py));
        let rail_contains = self
            .layout
            .rail_area
            .is_some_and(|area| area.contains(px, py))
            && !self.layout.rail_overlay;
        match crate::state::wheel_target(
            self.state.modal_blocks_wheel(),
            lens_contains,
            rail_contains,
        ) {
            crate::state::WheelTarget::ModalBlocked => return,
            crate::state::WheelTarget::Lens => {}
            crate::state::WheelTarget::Rail => {
                let (next, changed) = crate::state::rail_wheel_scroll(
                    &mut self.rail_scroll_accum,
                    dy,
                    self.state.rail_scroll,
                    self.layout.rail_max_scroll(),
                );
                if changed {
                    self.state.rail_scroll = next;
                    self.mark_dirty();
                }
                // The rail consumes wheel input over its area: the explorer
                // underneath never scrolls while the pointer is over Places.
                return;
            }
            crate::state::WheelTarget::Explorer => {
                let whole = wheel_scroll_units(&mut self.scroll_accum, dy);
                if whole != 0 {
                    let view = self.state.view;
                    let cols = self.view_columns();
                    let visible = self.layout.visible_rows.max(1);
                    scroll_units(&mut self.state.dir, whole, view, cols, visible);
                    self.mark_dirty();
                }
                return;
            }
        }
        if let Some(lens) = &self.layout.lens {
            match &self.state.lens.data {
                Some(PreviewData::Image { .. }) | Some(PreviewData::Pdf { .. }) => {
                    if self.state.lens.apply_wheel_zoom(dy) {
                        self.mark_dirty();
                    }
                }
                Some(PreviewData::Text { .. }) | Some(PreviewData::Markdown { .. }) => {
                    // Match the explorer's normalized wheel direction and
                    // touchpad pixel accumulation, with bounds clamped to the
                    // preview content.
                    let inner_h = (lens.content.h - 16.0).max(0.0);
                    let visible_lines =
                        (((inner_h - 22.0).max(17.0) / 17.0).floor() as usize).max(1);
                    if self.state.lens.apply_wheel_scroll(
                        dy,
                        &mut self.lens_scroll_accum,
                        visible_lines,
                    ) {
                        self.mark_dirty();
                    }
                }
                _ => {}
            }
            // Lens consumes scroll events over its surface even at scroll/zoom
            // boundaries; the explorer underneath never scrolls.
            return;
        }
        let _ = (px, py);
    }

    fn start_path_paste(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.paste_fetch_serial.is_some() {
            return;
        }
        let set_error = |this: &mut Self, message: String| {
            if let Some(edit) = this.state.path_edit.as_mut() {
                edit.error = Some(message);
            }
            this.mark_dirty();
        };
        match event_loop.clipboard() {
            Ok(Some(id)) => {
                let (has_uri, has_plain) = match event_loop.data_transfer(id) {
                    Ok(dt) => (
                        dt.has_type(&TypeHint::UriList),
                        dt.has_type(&TypeHint::Plaintext),
                    ),
                    Err(err) => {
                        set_error(self, format!("Clipboard unavailable: {err}"));
                        return;
                    }
                };
                let hint = if has_plain {
                    TypeHint::Plaintext
                } else if has_uri {
                    TypeHint::UriList
                } else {
                    set_error(self, "Clipboard has no text".to_string());
                    return;
                };
                match event_loop.fetch_data_transfer(id, &hint) {
                    Ok(serial) => self.paste_fetch_serial = Some(serial),
                    Err(err) => set_error(self, format!("Clipboard unavailable: {err}")),
                }
            }
            Ok(None) => set_error(self, "Clipboard is empty".to_string()),
            Err(err) => set_error(self, format!("Clipboard unavailable: {err}")),
        }
    }

    fn handle_path_edit_key(&mut self, event_loop: &dyn ActiveEventLoop, event: &KeyEvent) -> bool {
        if self.state.path_edit.is_none() {
            return false;
        }
        let ctrl = self.modifiers.control_key();
        let alt = self.modifiers.alt_key();
        match &event.logical_key {
            Key::Named(NamedKey::Escape) if !event.repeat => {
                self.cancel_path_edit();
                return true;
            }
            Key::Named(NamedKey::Enter) if !event.repeat => {
                self.submit_path_edit();
                return true;
            }
            Key::Named(NamedKey::Tab) => return true,
            Key::Named(NamedKey::Backspace) => {
                if let Some(edit) = self.state.path_edit.as_mut() {
                    edit.backspace();
                }
                self.mark_dirty();
                return true;
            }
            Key::Named(NamedKey::Delete) => {
                if let Some(edit) = self.state.path_edit.as_mut() {
                    edit.delete();
                }
                self.mark_dirty();
                return true;
            }
            Key::Named(NamedKey::ArrowLeft) if !alt => {
                if let Some(edit) = self.state.path_edit.as_mut() {
                    edit.left();
                }
                self.mark_dirty();
                return true;
            }
            Key::Named(NamedKey::ArrowRight) if !alt => {
                if let Some(edit) = self.state.path_edit.as_mut() {
                    edit.right();
                }
                self.mark_dirty();
                return true;
            }
            Key::Named(NamedKey::Home) => {
                if let Some(edit) = self.state.path_edit.as_mut() {
                    edit.home();
                }
                self.mark_dirty();
                return true;
            }
            Key::Named(NamedKey::End) => {
                if let Some(edit) = self.state.path_edit.as_mut() {
                    edit.end();
                }
                self.mark_dirty();
                return true;
            }
            Key::Character(text) if ctrl => {
                for ch in text.chars() {
                    match ch.to_ascii_lowercase() {
                        'a' => {
                            if let Some(edit) = self.state.path_edit.as_mut() {
                                edit.select_all();
                            }
                            self.mark_dirty();
                        }
                        'v' => self.start_path_paste(event_loop),
                        _ => {}
                    }
                }
                return true;
            }
            _ => {}
        }
        if !ctrl
            && !alt
            && let Some(text) = &event.text
            && let Some(edit) = self.state.path_edit.as_mut()
        {
            let clean: String = text.chars().filter(|c| !c.is_control()).collect();
            if !clean.is_empty() {
                edit.insert(&clean);
                self.mark_dirty();
            }
        }
        true
    }

    fn handle_menu_key(&mut self, event_loop: &dyn ActiveEventLoop, key: &Key) -> bool {
        let Some(menu) = self.state.menu.as_mut() else {
            return false;
        };
        let len = menu.items.len();
        match key {
            Key::Named(NamedKey::Escape) => {
                self.state.menu = None;
                self.state.hover = None;
                self.mark_dirty();
                true
            }
            Key::Named(NamedKey::ArrowDown) => {
                let next = match menu.hovered {
                    Some(i) => (i + 1) % len.max(1),
                    None => 0,
                };
                menu.hovered = Some(next);
                self.mark_dirty();
                true
            }
            Key::Named(NamedKey::ArrowUp) => {
                let next = match menu.hovered {
                    Some(i) => (i + len.saturating_sub(1)) % len.max(1),
                    None => len.saturating_sub(1),
                };
                menu.hovered = Some(next);
                self.mark_dirty();
                true
            }
            Key::Named(NamedKey::Home) => {
                menu.hovered = Some(0);
                self.mark_dirty();
                true
            }
            Key::Named(NamedKey::End) => {
                menu.hovered = Some(len.saturating_sub(1));
                self.mark_dirty();
                true
            }
            Key::Named(NamedKey::Enter) => {
                let index = menu.hovered.unwrap_or(0);
                let Some(menu) = self.state.menu.take() else {
                    return true;
                };
                if let Some(item) = menu.items.get(index) {
                    let action = item.action;
                    self.execute_menu_action(event_loop, action, &menu.target);
                }
                self.mark_dirty();
                true
            }
            _ => false,
        }
    }

    fn open_context_menu_for_keyboard(&mut self) {
        if self.state.focus == FocusRegion::Rail
            && self.focusable_rail()
            && let Some(entry) = rail_entries(&self.state)
                .get(self.state.rail_cursor)
                .copied()
        {
            let target = match entry {
                RailEntry::Place(_) => None,
                RailEntry::Bookmark(index) => Some(MenuTarget::Bookmark(index)),
                RailEntry::Recent(index) => Some(MenuTarget::Recent(index)),
                RailEntry::Device(index) => Some(MenuTarget::Device(index)),
                RailEntry::CollectionsManage
                | RailEntry::Collection(_)
                | RailEntry::Tag(_)
                | RailEntry::SavedSearch(_) => None,
            };
            if let Some(target) = target {
                let rail = self.layout.rail.unwrap_or(self.layout.content);
                let anchor = (
                    rail.x + rail.w * 0.5,
                    (rail.y + 120.0 + self.state.rail_cursor as f32 * 30.0)
                        .min(rail.bottom() - 20.0),
                );
                self.open_context_menu(anchor.0, anchor.1, target);
                if let Some(menu) = self.state.menu.as_mut() {
                    menu.hovered = Some(0);
                }
                return;
            }
        }
        if let Some(pos) = self.state.dir.primary_pos
            && let Some(entry) = self.state.dir.visible_entry(pos)
        {
            let name = entry.name.clone();
            let anchor = self
                .layout
                .item_rect(&self.state, pos)
                .map(|rect| {
                    (
                        rect.x + rect.w * 0.55,
                        (rect.y + rect.h * 0.78).min(rect.bottom()),
                    )
                })
                .unwrap_or_else(|| (self.layout.content.x + 80.0, self.layout.content.y + 100.0));
            self.open_context_menu(anchor.0, anchor.1, MenuTarget::Entry(name));
        } else {
            let anchor = (
                self.layout.content.x + self.layout.content.w * 0.45,
                self.layout.content.y + (self.layout.content.h * 0.30).max(60.0),
            );
            self.open_context_menu(anchor.0, anchor.1, MenuTarget::Empty);
        }
        if let Some(menu) = self.state.menu.as_mut() {
            menu.hovered = Some(0);
        }
        self.mark_dirty();
    }

    fn handle_key(&mut self, event_loop: &dyn ActiveEventLoop, event: KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        if self.handle_modal_key(event_loop, &event) {
            return;
        }
        if self.state.ops.open {
            let ctrl = self.modifiers.control_key();
            let close = matches!(&event.logical_key, Key::Named(NamedKey::Escape))
                || (ctrl
                    && matches!(&event.logical_key, Key::Character(t) if t.eq_ignore_ascii_case("j")));
            if close {
                self.state.ops.open = false;
                self.mark_dirty();
                return;
            }
            // Non-modal overlay: other keys continue to drive navigation,
            // selection and scrolling while jobs run in the background.
        }
        if self.state.menu.is_some() {
            if self.handle_menu_key(event_loop, &event.logical_key) {
                return;
            }
            self.state.menu = None;
            self.state.hover = None;
            self.mark_dirty();
        }
        if self.handle_path_edit_key(event_loop, &event) {
            return;
        }
        if self.handle_search_key(&event) {
            return;
        }
        if self.state.lens.open {
            match &event.logical_key {
                Key::Named(NamedKey::Escape) if !event.repeat => {
                    self.close_lens();
                    return;
                }
                Key::Character(text) if text == "+" || text == "=" => {
                    self.lens_zoom(1.25);
                    return;
                }
                Key::Character(text) if text == "-" => {
                    self.lens_zoom(0.8);
                    return;
                }
                Key::Named(NamedKey::PageUp) if !event.repeat => {
                    if matches!(self.state.lens.data, Some(PreviewData::Pdf { .. })) {
                        self.lens_page_step(-1);
                        return;
                    }
                }
                Key::Named(NamedKey::PageDown) if !event.repeat => {
                    if matches!(self.state.lens.data, Some(PreviewData::Pdf { .. })) {
                        self.lens_page_step(1);
                        return;
                    }
                }
                _ => {}
            }
        }
        let mods = self.modifiers;
        let ctrl = mods.control_key();
        let alt = mods.alt_key();
        let shift = mods.shift_key();
        let repeat = event.repeat;
        let view = self.state.view;
        let cols = self.view_columns();
        let visible_rows = self.layout.visible_rows.max(1);
        let page = match view {
            ViewMode::List => visible_rows.max(1),
            ViewMode::Grid => (visible_rows * cols).max(1),
        };
        let rail_focus = self.state.focus == FocusRegion::Rail && self.focusable_rail();
        match &event.logical_key {
            Key::Named(NamedKey::ArrowDown) => {
                if rail_focus {
                    self.move_rail_cursor(1);
                } else {
                    let delta = if view == ViewMode::Grid {
                        cols as isize
                    } else {
                        1
                    };
                    move_primary(&mut self.state.dir, delta, shift, view, cols, visible_rows);
                    self.mark_dirty();
                }
            }
            Key::Named(NamedKey::ArrowUp) => {
                if alt && !repeat {
                    self.go_up();
                } else if rail_focus {
                    self.move_rail_cursor(-1);
                } else {
                    let delta = if view == ViewMode::Grid {
                        -(cols as isize)
                    } else {
                        -1
                    };
                    move_primary(&mut self.state.dir, delta, shift, view, cols, visible_rows);
                    self.mark_dirty();
                }
            }
            Key::Named(NamedKey::ArrowLeft) => {
                if alt && !repeat {
                    self.go_back();
                } else if !rail_focus && view == ViewMode::Grid {
                    move_primary(&mut self.state.dir, -1, shift, view, cols, visible_rows);
                    self.mark_dirty();
                }
            }
            Key::Named(NamedKey::ArrowRight) => {
                if alt && !repeat {
                    self.go_forward();
                } else if !rail_focus && view == ViewMode::Grid {
                    move_primary(&mut self.state.dir, 1, shift, view, cols, visible_rows);
                    self.mark_dirty();
                }
            }
            Key::Named(NamedKey::PageDown) if !rail_focus => {
                let step = if view == ViewMode::Grid {
                    page.saturating_sub(cols).max(1) as isize
                } else {
                    page.saturating_sub(1).max(1) as isize
                };
                move_primary(&mut self.state.dir, step, shift, view, cols, visible_rows);
                self.mark_dirty();
            }
            Key::Named(NamedKey::PageUp) if !rail_focus => {
                let step = if view == ViewMode::Grid {
                    page.saturating_sub(cols).max(1) as isize
                } else {
                    page.saturating_sub(1).max(1) as isize
                };
                move_primary(&mut self.state.dir, -step, shift, view, cols, visible_rows);
                self.mark_dirty();
            }
            Key::Named(NamedKey::Home) => {
                if alt && !repeat {
                    let home = self.state.home.clone();
                    self.navigate_to(home, true, true);
                } else if rail_focus {
                    self.state.rail_cursor = 0;
                    self.ensure_rail_cursor_visible();
                    self.mark_dirty();
                } else if self.state.dir.visible_len() > 0 {
                    if shift {
                        self.state.dir.extend_select_to(0);
                    } else {
                        self.state.dir.select_single(Some(0));
                    }
                    self.state.dir.reveal_pos(0, view, cols, visible_rows);
                    self.mark_dirty();
                }
            }
            Key::Named(NamedKey::End) => {
                if rail_focus {
                    self.state.rail_cursor = rail_entries(&self.state).len().saturating_sub(1);
                    self.ensure_rail_cursor_visible();
                    self.mark_dirty();
                } else {
                    let last = self.state.dir.visible_len().saturating_sub(1);
                    if self.state.dir.visible_len() > 0 {
                        if shift {
                            self.state.dir.extend_select_to(last);
                        } else {
                            self.state.dir.select_single(Some(last));
                        }
                        self.state.dir.reveal_pos(last, view, cols, visible_rows);
                        self.mark_dirty();
                    }
                }
            }
            Key::Named(NamedKey::Enter) if alt && !repeat => {
                self.open_properties_selected();
            }
            Key::Named(NamedKey::Enter) if !repeat => {
                if rail_focus {
                    let index = self.state.rail_cursor;
                    match rail_entries(&self.state).get(index).copied() {
                        Some(RailEntry::Place(i)) => self.activate_place(i, false),
                        Some(RailEntry::Bookmark(i)) => self.activate_bookmark(i),
                        Some(RailEntry::Recent(i)) => self.activate_recent(i),
                        Some(RailEntry::Device(i)) => self.activate_device(i),
                        Some(RailEntry::CollectionsManage) => {
                            self.handle_power_action(
                                event_loop,
                                PowerAction::OpenCollectionsManage,
                                false,
                                Instant::now(),
                            );
                        }
                        Some(RailEntry::Collection(i)) => {
                            self.handle_power_action(
                                event_loop,
                                PowerAction::OpenCollection(i),
                                false,
                                Instant::now(),
                            );
                        }
                        Some(RailEntry::Tag(i)) => {
                            self.handle_power_action(
                                event_loop,
                                PowerAction::OpenTag(i),
                                false,
                                Instant::now(),
                            );
                        }
                        Some(RailEntry::SavedSearch(i)) => {
                            self.handle_power_action(
                                event_loop,
                                PowerAction::OpenSavedSearch(i),
                                false,
                                Instant::now(),
                            );
                        }
                        None => {}
                    }
                } else {
                    self.activate_selected();
                }
            }
            Key::Named(NamedKey::Backspace) if !ctrl && !alt && !repeat => self.go_up(),
            Key::Named(NamedKey::Delete) if !ctrl && !alt && !repeat => {
                self.move_selection_to_trash();
            }
            Key::Named(NamedKey::F2) if !repeat => self.open_rename_dialog(),
            Key::Named(NamedKey::ContextMenu) if !repeat => {
                self.open_context_menu_for_keyboard();
            }
            Key::Named(NamedKey::F10) if shift && !repeat => {
                self.open_context_menu_for_keyboard();
            }
            Key::Named(NamedKey::Escape) if !repeat => {
                if self.state.rail_overlay || self.state.inspector_overlay {
                    self.close_overlays();
                } else if self.state.transient.is_some() {
                    self.state.transient = None;
                    self.mark_dirty();
                } else if self.state.drag_pending.is_some() {
                    self.state.drag_pending = None;
                }
            }
            Key::Named(NamedKey::Tab) if ctrl && !repeat => {
                self.cycle_tab(if shift { -1 } else { 1 });
            }
            Key::Named(NamedKey::Tab) if !repeat => {
                if self.state.commander.enabled && self.state.focus == FocusRegion::List {
                    self.switch_commander_pane();
                } else {
                    self.cycle_focus(shift);
                }
            }
            Key::Named(NamedKey::F5) if !repeat => self.refresh_all(),
            Key::Character(text) if alt && !ctrl && !repeat => {
                let mut handled = false;
                if self.state.commander.enabled {
                    if text.eq_ignore_ascii_case("c") {
                        self.commander_transfer_other_pane(false);
                        handled = true;
                    } else if text.eq_ignore_ascii_case("m") {
                        self.commander_transfer_other_pane(true);
                        handled = true;
                    }
                }
                if !handled
                    && let Some(ch) = text.chars().next()
                    && let Some(digit) = ch.to_digit(10)
                    && (1..=9).contains(&digit)
                {
                    let idx = (digit - 1) as usize;
                    if idx < self.state.tabs.len() {
                        self.switch_tab_index(idx);
                    }
                }
            }
            Key::Character(text)
                if !ctrl && !alt && text == " " && !rail_focus && self.modifiers.shift_key() =>
            {
                if let Some(pos) = self.state.dir.primary_pos {
                    self.state.dir.toggle_select(pos);
                    self.mark_dirty();
                }
            }
            Key::Character(text) if !ctrl && !alt && text == " " && !rail_focus => {
                self.toggle_lens();
            }
            Key::Character(text) if ctrl && !repeat => {
                for ch in text.chars() {
                    match ch.to_ascii_lowercase() {
                        'c' => self.copy_or_cut_selection(true, event_loop),
                        'x' => self.copy_or_cut_selection(false, event_loop),
                        'v' => self.paste_internal_or_system(event_loop),
                        'i' => self.toggle_inspector(),
                        'b' => self.toggle_rail(),
                        'h' => self.toggle_hidden(),
                        'l' => self.begin_path_edit(),
                        'r' => self.refresh_all(),
                        'j' => {
                            self.state.ops.open = true;
                            self.mark_dirty();
                        }
                        'n' if shift => self.open_new_dialog(true),
                        'n' if alt => self.open_new_dialog(false),
                        'a' => {
                            self.state.focus = FocusRegion::List;
                            self.state.dir.select_all_visible();
                            self.mark_dirty();
                        }
                        'f' if shift => self.open_navigator(NavigatorMode::Content),
                        'f' => self.toggle_search(),
                        'p' if shift => self.open_palette(),
                        'p' => self.open_navigator(NavigatorMode::Fuzzy),
                        '\\' => self.toggle_commander(),
                        'd' if shift => self.duplicate_current_tab(),
                        'd' => self.add_bookmark_current(),
                        't' if shift => self.reopen_closed_tab(),
                        't' => self.new_tab(),
                        'w' => {
                            let active = self.state.active_tab;
                            self.close_tab_index(active, event_loop);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    // -----------------------------------------------------------------
    // Clipboard / drag-and-drop
    // -----------------------------------------------------------------

    fn start_outgoing_drag(&mut self, event_loop: &dyn ActiveEventLoop, name: &OsStr) {
        let Some(window) = &self.window else {
            return;
        };
        let mut paths = Vec::new();
        if self.state.dir.is_selected(name) {
            paths = self.selected_paths();
        }
        if paths.is_empty() {
            paths.push(self.state.dir.path.join(name));
        }
        let count = paths.len();
        let display = if count == 1 {
            crate::fs::sanitize_os_str(name)
        } else {
            format!("{count} items")
        };
        let send_data = send_data_for_paths(paths);
        match event_loop.start_drag(window.window.id(), send_data, &[DndAction::Copy], None) {
            Ok(id) => {
                self.outgoing_drag = Some((id, vec![name.to_os_string()]));
                self.state.set_transient(
                    format!("Dragging {display} (read-only source)"),
                    Duration::from_secs(2),
                    Instant::now(),
                );
            }
            Err(err) => {
                self.state.set_transient(
                    format!("Drag unavailable: {err}"),
                    Duration::from_secs(3),
                    Instant::now(),
                );
            }
        }
        self.mark_dirty();
    }

    fn handle_drag_entered(&mut self, event_loop: &dyn ActiveEventLoop, id: DataTransferId) {
        let (has_uri, has_plain) = match event_loop.data_transfer(id) {
            Ok(dt) => (
                dt.has_type(&TypeHint::UriList),
                dt.has_type(&TypeHint::Plaintext),
            ),
            Err(_) => (false, false),
        };
        if !has_uri && !has_plain {
            let _ = event_loop.set_valid_dnd_actions(id, &[]);
            return;
        }
        if event_loop
            .set_valid_dnd_actions(id, &[DndAction::Copy])
            .is_err()
        {
            return;
        }
        let hint = if has_uri {
            TypeHint::UriList
        } else {
            TypeHint::Plaintext
        };
        if let Ok(serial) = event_loop.fetch_data_transfer(id, &hint) {
            self.dnd_fetch = Some(DndFetch { id, serial });
            self.dnd_active_id = Some(id);
            self.dnd_paths = None;
            self.dnd_drop_pending = false;
            self.state.dnd_hover = true;
            self.mark_dirty();
        }
    }

    fn handle_data_received(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: DataTransferId,
        serial: AsyncRequestSerial,
        value: Arc<dyn winit::data_transfer::TypedData>,
    ) {
        // File paste from the system clipboard (external clients): bounded
        // URI-list/plain-text read, then Copy through the shared engine.
        if self.file_paste_fetch_serial == Some(serial) {
            self.file_paste_fetch_serial = None;
            if self.state.is_trash() {
                self.state.set_transient(
                    "Cannot paste into Trash",
                    Duration::from_secs(2),
                    Instant::now(),
                );
                self.mark_dirty();
                return;
            }
            let hint = value.type_().hint();
            let result: Result<Vec<PathBuf>, String> = match value.try_read() {
                Some(reader) => match read_bounded_io(reader, MAX_PAYLOAD_BYTES) {
                    Ok(bytes) => match hint {
                        Some(TypeHint::UriList) => {
                            parse_uri_list_bytes(&bytes).map_err(|e| e.to_string())
                        }
                        Some(TypeHint::Plaintext) => {
                            parse_plain_paths_bytes(&bytes).map_err(|e| e.to_string())
                        }
                        _ => Err("unsupported clipboard payload".to_string()),
                    },
                    Err(err) => Err(err.to_string()),
                },
                None => Err("clipboard data is not readable".to_string()),
            };
            match result {
                Ok(paths) if !paths.is_empty() => {
                    let req = OperationRequest::copy(
                        paths,
                        self.state.dir.path.clone(),
                        ConflictPolicy::Ask,
                    );
                    self.submit_op(req);
                }
                Ok(_) => {
                    self.state.set_transient(
                        "Clipboard has no local file paths to paste",
                        Duration::from_secs(3),
                        Instant::now(),
                    );
                    self.mark_dirty();
                }
                Err(err) => {
                    self.state.set_transient(
                        format!("Paste ignored: {err}"),
                        Duration::from_secs(3),
                        Instant::now(),
                    );
                    self.mark_dirty();
                }
            }
            return;
        }
        // Path-bar paste: read a bounded plaintext/URI-list payload and insert
        // it into the editable path field.
        if self.paste_fetch_serial == Some(serial) {
            self.paste_fetch_serial = None;
            let hint = value.type_().hint();
            let result: Result<String, String> = match value.try_read() {
                Some(reader) => match read_bounded_io(reader, MAX_PATH_PASTE_BYTES) {
                    Ok(bytes) => match hint {
                        Some(TypeHint::Plaintext) => match String::from_utf8(bytes) {
                            Ok(text) => {
                                let trimmed = text.trim_end_matches(['\r', '\n']);
                                if trimmed.contains(['\r', '\n', '\0']) {
                                    Err("Clipboard text is not a single path".to_string())
                                } else if trimmed.is_empty() {
                                    Err("Clipboard is empty".to_string())
                                } else {
                                    Ok(trimmed.to_string())
                                }
                            }
                            Err(_) => Err("Clipboard text is not valid UTF-8".to_string()),
                        },
                        Some(TypeHint::UriList) => match parse_uri_list_bytes(&bytes) {
                            Ok(paths) => match paths.first() {
                                Some(path) => match path.to_str() {
                                    Some(text) => Ok(text.to_string()),
                                    None => {
                                        Err("Clipboard path contains non-UTF-8 bytes".to_string())
                                    }
                                },
                                None => Err("Clipboard has no local file path".to_string()),
                            },
                            Err(err) => Err(err.to_string()),
                        },
                        _ => Err("Clipboard has no text".to_string()),
                    },
                    Err(err) => Err(err.to_string()),
                },
                None => Err("Clipboard data is not readable".to_string()),
            };
            if let Some(edit) = self.state.path_edit.as_mut() {
                match result {
                    Ok(text) => {
                        edit.error = None;
                        edit.insert(&text);
                    }
                    Err(message) => edit.error = Some(message),
                }
            }
            self.mark_dirty();
            return;
        }
        // Clipboard diagnostic probe (bounded read).
        if self.clipboard_probe_serial == Some(serial) {
            let hint = value.type_().hint();
            let output = match value.try_read() {
                Some(reader) => match read_bounded_io(reader, MAX_PAYLOAD_BYTES) {
                    Ok(bytes) => match hint {
                        Some(TypeHint::UriList) => match parse_uri_list_bytes(&bytes) {
                            Ok(paths) => {
                                let listed: Vec<String> = String::from_utf8_lossy(&bytes)
                                    .lines()
                                    .map(str::trim)
                                    .filter(|l| !l.is_empty() && !l.starts_with('#'))
                                    .map(str::to_string)
                                    .collect();
                                format!(
                                    "CLIPBOARD type=uri-list count={} uris={:?}",
                                    paths.len(),
                                    listed
                                )
                            }
                            Err(err) => format!("CLIPBOARD error reading uri-list: {err}"),
                        },
                        Some(TypeHint::Plaintext) => match String::from_utf8(bytes) {
                            Ok(text) => format!("CLIPBOARD type=plaintext value={text:?}"),
                            Err(_) => "CLIPBOARD error reading plaintext: not UTF-8".to_string(),
                        },
                        other => format!("CLIPBOARD unexpected type {other:?}"),
                    },
                    Err(err) => format!("CLIPBOARD error reading payload: {err}"),
                },
                None => "CLIPBOARD error: payload is not readable".to_string(),
            };
            println!("{output}");
            self.clipboard_probe_serial = None;
            event_loop.exit();
            return;
        }
        let Some(fetch) = &self.dnd_fetch else {
            return;
        };
        if fetch.serial != serial || fetch.id != id {
            return;
        }
        let hint = value.type_().hint();
        // Incoming drag-and-drop payloads are read with a hard byte cap and
        // URI-entry cap; winit's unbounded helpers are never used.
        self.dnd_error = None;
        let paths: Vec<PathBuf> = match value.try_read() {
            Some(reader) => match read_bounded_io(reader, MAX_PAYLOAD_BYTES) {
                Ok(bytes) => match hint {
                    Some(TypeHint::UriList) => match parse_uri_list_bytes(&bytes) {
                        Ok(paths) => paths,
                        Err(err) => {
                            self.dnd_error = Some(err.to_string());
                            Vec::new()
                        }
                    },
                    Some(TypeHint::Plaintext) => match parse_plain_paths_bytes(&bytes) {
                        Ok(paths) => paths,
                        Err(err) => {
                            self.dnd_error = Some(err.to_string());
                            Vec::new()
                        }
                    },
                    _ => {
                        self.dnd_error = Some("unsupported drag payload type".to_string());
                        Vec::new()
                    }
                },
                Err(err) => {
                    self.dnd_error = Some(err.to_string());
                    Vec::new()
                }
            },
            None => {
                self.dnd_error = Some("drag payload is not readable".to_string());
                Vec::new()
            }
        };
        self.dnd_paths = Some(paths);
        self.dnd_fetch = None;
        if self.dnd_drop_pending {
            self.dnd_drop_pending = false;
            self.apply_drop(event_loop);
        }
        self.mark_dirty();
    }

    fn apply_drop(&mut self, _event_loop: &dyn ActiveEventLoop) {
        let paths = self.dnd_paths.take().unwrap_or_default();
        let error = self.dnd_error.take();
        self.dnd_active_id = None;
        self.dnd_fetch = None;
        self.state.dnd_hover = false;
        if paths.is_empty() {
            let message = match error {
                Some(reason) => format!("Drop ignored: {reason}"),
                None => "Drop ignored: no local file path in the dragged data".to_string(),
            };
            self.state
                .set_transient(message, Duration::from_secs(3), Instant::now());
            self.mark_dirty();
            return;
        }
        if self.state.is_trash() {
            self.state.set_transient(
                "Cannot copy dropped items into Trash — navigate to a folder first",
                Duration::from_secs(3),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| p.is_absolute()).collect();
        if paths.is_empty() {
            self.state.set_transient(
                "Drop ignored: no absolute local file path in the dragged data",
                Duration::from_secs(3),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        }
        let count = paths.len();
        let req = OperationRequest::copy(paths, self.state.dir.path.clone(), ConflictPolicy::Ask);
        self.submit_op(req);
        self.state.set_transient(
            format!("Copying {count} dropped item(s) here (conflict-safe)…"),
            Duration::from_secs(3),
            Instant::now(),
        );
        self.mark_dirty();
    }

    fn clear_dnd(&mut self, id: DataTransferId) {
        if self.dnd_active_id == Some(id) {
            self.dnd_active_id = None;
            self.dnd_fetch = None;
            self.dnd_paths = None;
            self.dnd_error = None;
            self.dnd_drop_pending = false;
            self.state.dnd_hover = false;
            self.mark_dirty();
        }
    }

    fn start_clipboard_probe(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.clipboard_probe_started {
            return;
        }
        self.clipboard_probe_started = true;
        match event_loop.clipboard() {
            Ok(Some(id)) => {
                let (has_uri, has_plain) = match event_loop.data_transfer(id) {
                    Ok(dt) => (
                        dt.has_type(&TypeHint::UriList),
                        dt.has_type(&TypeHint::Plaintext),
                    ),
                    Err(err) => {
                        println!("CLIPBOARD error inspecting clipboard: {err}");
                        event_loop.exit();
                        return;
                    }
                };
                let hint = if has_uri {
                    TypeHint::UriList
                } else if has_plain {
                    TypeHint::Plaintext
                } else {
                    println!("CLIPBOARD error: no text or uri-list type available");
                    event_loop.exit();
                    return;
                };
                match event_loop.fetch_data_transfer(id, &hint) {
                    Ok(serial) => self.clipboard_probe_serial = Some(serial),
                    Err(err) => {
                        println!("CLIPBOARD error fetching data: {err}");
                        event_loop.exit();
                    }
                }
            }
            Ok(None) => {
                println!("CLIPBOARD empty");
                event_loop.exit();
            }
            Err(err) => {
                println!("CLIPBOARD error: {err}");
                event_loop.exit();
            }
        }
    }

    // -----------------------------------------------------------------
    // Accessibility actions
    // -----------------------------------------------------------------

    fn handle_a11y_action(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        request: accesskit::ActionRequest,
    ) {
        let id = request.target_node.0;
        if request.action != Action::Click {
            if request.target_node == crate::platform::a11y::COMMANDER_DIVIDER {
                match request.action {
                    Action::Increment => {
                        let ratio = self.state.commander.ratio + 0.05;
                        self.state.set_commander_ratio(ratio);
                        self.persist_session();
                        self.mark_dirty();
                    }
                    Action::Decrement => {
                        let ratio = self.state.commander.ratio - 0.05;
                        self.state.set_commander_ratio(ratio);
                        self.persist_session();
                        self.mark_dirty();
                    }
                    _ => {}
                }
            }
            return;
        }
        match request.target_node {
            crate::platform::a11y::COMMANDER_LEFT => {
                if self.state.commander.enabled && self.state.commander.active != PaneSide::Left {
                    self.switch_commander_pane();
                }
                self.state.focus = FocusRegion::List;
                self.mark_dirty();
            }
            crate::platform::a11y::COMMANDER_RIGHT => {
                if self.state.commander.enabled && self.state.commander.active != PaneSide::Right {
                    self.switch_commander_pane();
                }
                self.state.focus = FocusRegion::List;
                self.mark_dirty();
            }
            crate::platform::a11y::COMMANDER_DIVIDER => self.mark_dirty(),
            crate::platform::a11y::COMMANDER_COPY_OTHER => {
                self.commander_transfer_other_pane(false);
            }
            crate::platform::a11y::COMMANDER_MOVE_OTHER => {
                self.commander_transfer_other_pane(true);
            }
            crate::platform::a11y::LENS_CLOSE => self.close_lens(),
            crate::platform::a11y::LENS_ZOOM_IN => self.lens_zoom(1.25),
            crate::platform::a11y::LENS_ZOOM_OUT => self.lens_zoom(0.8),
            crate::platform::a11y::LENS_PAGE_PREV => self.lens_page_step(-1),
            crate::platform::a11y::LENS_PAGE_NEXT => self.lens_page_step(1),
            crate::platform::a11y::NAVIGATOR_CLOSE => self.close_navigator(),
            crate::platform::a11y::NAVIGATOR_FIELD => {
                if let Some(nav) = self.state.navigator.as_mut() {
                    nav.focus_root = false;
                }
                self.mark_dirty();
            }
            crate::platform::a11y::NAVIGATOR_ROOT_FIELD => {
                if let Some(nav) = self.state.navigator.as_mut() {
                    nav.focus_root = true;
                }
                self.mark_dirty();
            }
            crate::platform::a11y::NAVIGATOR_MODE => {
                if let Some(nav) = self.state.navigator.as_mut() {
                    nav.mode = match nav.mode {
                        NavigatorMode::Fuzzy => NavigatorMode::Content,
                        NavigatorMode::Content => NavigatorMode::Fuzzy,
                    };
                }
                self.request_navigator();
            }
            crate::platform::a11y::NAVIGATOR_HIDDEN => {
                if let Some(nav) = self.state.navigator.as_mut() {
                    nav.include_hidden = !nav.include_hidden;
                }
                self.request_navigator();
            }
            crate::platform::a11y::PALETTE_CLOSE => self.close_palette(),
            crate::platform::a11y::PALETTE_FIELD => self.mark_dirty(),
            SEARCH_TOGGLE => self.toggle_search(),
            SEARCH_FIELD => self.mark_dirty(),
            TAB_NEW => self.new_tab(),
            OPENWITH_CLOSE => self.close_open_with(),
            PROPERTIES_CLOSE => self.close_properties(),
            ARCHIVE_CLOSE => self.close_archive_browser(),
            _ if (OPENWITH_BUTTON_BASE..OPENWITH_BUTTON_BASE + 4).contains(&id) => {
                if id == OPENWITH_BUTTON_BASE {
                    self.launch_open_with();
                } else {
                    self.close_open_with();
                }
            }
            _ if (ARCHIVE_BUTTON_BASE..ARCHIVE_BUTTON_BASE + 4).contains(&id) => {
                match id - ARCHIVE_BUTTON_BASE {
                    0 => self.submit_archive_extract(false),
                    1 => self.submit_archive_extract(true),
                    _ => self.close_archive_browser(),
                }
            }
            _ if (UI_COLLECTION_BASE..UI_COLLECTION_BASE + 10 * UI_COLLECTION_STRIDE)
                .contains(&id) =>
            {
                if let Some(index) =
                    crate::platform::a11y::resolve_tab_action(&self.state, request.target_node)
                {
                    self.switch_tab_index(index);
                } else if let Some(index) = crate::platform::a11y::resolve_tab_close_action(
                    &self.state,
                    request.target_node,
                ) {
                    self.close_tab_index(index, event_loop);
                } else if let Some(index) =
                    crate::platform::a11y::resolve_bookmark_action(&self.state, request.target_node)
                {
                    self.activate_bookmark(index);
                } else if let Some(index) =
                    crate::platform::a11y::resolve_recent_action(&self.state, request.target_node)
                {
                    self.activate_recent(index);
                } else if let Some(index) =
                    crate::platform::a11y::resolve_device_action(&self.state, request.target_node)
                {
                    self.activate_device(index);
                } else if let Some(index) =
                    crate::platform::a11y::resolve_openwith_action(&self.state, request.target_node)
                {
                    if let Some(ow) = self.state.open_with.as_mut()
                        && index < ow.apps.len()
                    {
                        ow.selected = index;
                    }
                    self.mark_dirty();
                } else if let Some(index) =
                    crate::platform::a11y::resolve_archive_action(&self.state, request.target_node)
                {
                    if let Some(archive) = self.state.archive_browser.as_mut()
                        && index < archive.entries.len()
                    {
                        archive.cursor = index;
                    }
                    self.toggle_archive_entry();
                } else if let Some(index) = crate::platform::a11y::resolve_navigator_action(
                    &self.state,
                    request.target_node,
                ) {
                    if let Some(nav) = self.state.navigator.as_mut()
                        && index < nav.results.len()
                    {
                        nav.selected = index;
                    }
                    self.activate_navigator_selection();
                } else if let Some(index) =
                    crate::platform::a11y::resolve_inactive_action(&self.state, request.target_node)
                {
                    if self.state.commander.enabled {
                        self.switch_commander_pane();
                        self.state.dir.select_single(Some(index));
                        self.state.focus = FocusRegion::List;
                        self.reveal_primary_next = true;
                        self.mark_dirty();
                    }
                } else if let Some(index) =
                    crate::platform::a11y::resolve_palette_action(&self.state, request.target_node)
                {
                    let query = self
                        .state
                        .palette
                        .as_ref()
                        .map(|p| p.query.clone())
                        .unwrap_or_default();
                    let command = filter_commands(&self.state, &query).get(index).cloned();
                    if let Some(command) = command {
                        if let Some(p) = self.state.palette.as_mut() {
                            p.selected = index;
                        }
                        if command.enabled {
                            self.execute_palette_command(event_loop, command.id);
                        } else if let Some(reason) = command.reason {
                            self.state.set_transient(
                                format!("Command unavailable: {reason}"),
                                Duration::from_secs(2),
                                Instant::now(),
                            );
                            self.mark_dirty();
                        }
                    }
                } else {
                    self.mark_dirty();
                }
            }
            BACK => self.go_back(),
            FORWARD => self.go_forward(),
            UP => self.go_up(),
            REFRESH => self.refresh_all(),
            RAIL_TOGGLE => self.toggle_rail(),
            INSPECTOR_TOGGLE => self.toggle_inspector(),
            RAIL_COLLAPSE => self.collapse_rail(),
            INSPECTOR_COLLAPSE => self.collapse_inspector(),
            VIEW_LIST => self.set_view(ViewMode::List),
            VIEW_GRID => self.set_view(ViewMode::Grid),
            HIDDEN_TOGGLE => self.toggle_hidden(),
            EDIT_PATH => self.begin_path_edit(),
            OPS_TOGGLE => {
                self.state.ops.open = !self.state.ops.open;
                self.state.menu = None;
                self.mark_dirty();
            }
            OPS_CLOSE => {
                self.state.ops.open = false;
                self.mark_dirty();
            }
            DIALOG_FIELD => {
                self.mark_dirty();
            }
            DIALOG_APPLY_ALL => {
                if let Some(c) = self.state.conflict.as_mut() {
                    c.apply_all = !c.apply_all;
                }
                self.mark_dirty();
            }
            _ if (DIALOG_BUTTON_BASE..DIALOG_BUTTON_BASE + DIALOG_BUTTON_SLOTS).contains(&id) => {
                let index = (id - DIALOG_BUTTON_BASE) as usize;
                if self.state.conflict.is_some() {
                    self.resolve_conflict_button(index);
                } else if index == 0 {
                    self.submit_dialog();
                } else {
                    self.cancel_dialog();
                }
            }
            _ if (OPS_CANCEL_BASE..OPS_CANCEL_BASE + OPS_CANCEL_SLOTS).contains(&id) => {
                let index = (id - OPS_CANCEL_BASE) as usize;
                if let Some((job_id, _)) = self
                    .layout
                    .ops
                    .as_ref()
                    .and_then(|ops| ops.cancel_buttons.get(index))
                {
                    self.ops.cancel(*job_id);
                    self.mark_dirty();
                }
            }
            crate::platform::a11y::LIST => {
                self.state.focus = FocusRegion::List;
                self.mark_dirty();
            }
            crate::platform::a11y::RAIL if self.focusable_rail() => {
                self.state.focus = FocusRegion::Rail;
                self.mark_dirty();
            }
            _ if id >= CRUMB_BASE
                && id < CRUMB_BASE + CRUMB_SLOTS.saturating_mul(A11Y_TOKEN_SLOTS) =>
            {
                if let Some(index) = crate::platform::a11y::resolve_crumb_action(
                    &self.state,
                    &self.layout,
                    request.target_node,
                ) && let Some(crumb) = self.layout.crumbs.get(index)
                {
                    let path = crumb.path.clone();
                    if path != self.state.dir.path {
                        self.navigate_to(path, true, true);
                    }
                } else {
                    self.mark_dirty();
                }
            }
            _ if (RAIL_ITEM_BASE..RAIL_ITEM_BASE + RAIL_ITEM_SLOTS).contains(&id) => {
                let index = (id - RAIL_ITEM_BASE) as usize;
                self.activate_place(index, false);
            }
            _ if id >= MENU_ITEM_BASE
                && id < MENU_ITEM_BASE + MENU_ITEM_SLOTS.saturating_mul(A11Y_TOKEN_SLOTS) =>
            {
                if let Some(index) =
                    crate::platform::a11y::resolve_menu_action(&self.state, request.target_node)
                    && let Some(menu) = self.state.menu.take()
                    && let Some(item) = menu.items.get(index)
                {
                    let action = item.action;
                    self.execute_menu_action(event_loop, action, &menu.target);
                } else {
                    self.mark_dirty();
                }
            }
            _ if (crate::platform::a11y::LIST_ITEM_BASE
                ..crate::platform::a11y::POWER_ACTION_BASE)
                .contains(&id) =>
            {
                if let Some(pos) =
                    crate::platform::a11y::resolve_row_action(&self.state, request.target_node)
                {
                    self.state.focus = FocusRegion::List;
                    self.state.dir.select_single(Some(pos));
                    let view = self.state.view;
                    let cols = self.view_columns();
                    let rows = self.layout.visible_rows.max(1);
                    self.state.dir.reveal_pos(pos, view, cols, rows);
                    self.mark_dirty();
                }
            }
            _ if (crate::platform::a11y::POWER_ACTION_BASE
                ..crate::platform::a11y::POWER_ACTION_BASE
                    + crate::platform::a11y::POWER_ACTION_SLOTS)
                .contains(&id) =>
            {
                let idx = (id - crate::platform::a11y::POWER_ACTION_BASE) as usize;
                if let Some((action, _)) = self
                    .layout
                    .power
                    .as_ref()
                    .and_then(|power| power.controls.get(idx))
                    .copied()
                {
                    self.handle_power_action(event_loop, action, false, Instant::now());
                }
            }
            _ if (crate::platform::a11y::POWER_FIELD_BASE
                ..crate::platform::a11y::POWER_FIELD_BASE
                    + crate::platform::a11y::POWER_FIELD_SLOTS)
                .contains(&id) =>
            {
                let idx = (id - crate::platform::a11y::POWER_FIELD_BASE) as usize;
                if let Some((field, _)) = self
                    .layout
                    .power
                    .as_ref()
                    .and_then(|power| power.fields.get(idx))
                    .copied()
                    && let Some(power) = self.state.power.as_mut()
                {
                    power.begin_edit(field);
                    self.mark_dirty();
                }
            }
            _ if (crate::platform::a11y::POWER_ROW_BASE
                ..crate::platform::a11y::POWER_ROW_BASE
                    + crate::platform::a11y::POWER_ROW_SLOTS)
                .contains(&id) =>
            {
                let idx = (id - crate::platform::a11y::POWER_ROW_BASE) as usize;
                if let Some((action, _)) = self
                    .layout
                    .power
                    .as_ref()
                    .and_then(|power| power.rows.get(idx))
                    .copied()
                {
                    self.handle_power_action(event_loop, action, false, Instant::now());
                }
            }
            _ if (crate::platform::a11y::POWER_TILE_BASE
                ..crate::platform::a11y::POWER_TILE_BASE
                    + crate::platform::a11y::POWER_TILE_SLOTS)
                .contains(&id) =>
            {
                let idx = (id - crate::platform::a11y::POWER_TILE_BASE) as usize;
                if let Some((node_id, _)) = self
                    .layout
                    .power
                    .as_ref()
                    .and_then(|power| power.storage_tiles.get(idx))
                    .copied()
                {
                    self.handle_power_action(
                        event_loop,
                        PowerAction::StorageNode(node_id),
                        false,
                        Instant::now(),
                    );
                }
            }
            _ if (crate::platform::a11y::POWER_RAIL_BASE
                ..crate::platform::a11y::POWER_RAIL_BASE
                    + crate::platform::a11y::POWER_RAIL_SLOTS)
                .contains(&id) =>
            {
                let idx = (id - crate::platform::a11y::POWER_RAIL_BASE) as usize;
                if let Some((action, _)) = self.layout.rail_power.get(idx).copied() {
                    self.handle_power_action(event_loop, action, false, Instant::now());
                }
            }
            _ => {}
        }
    }

    // -----------------------------------------------------------------
    // Capture mode
    // -----------------------------------------------------------------

    fn maybe_capture(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.capture_done || self.options.capture.is_none() {
            return;
        }
        if !self.scan_complete_seen {
            return;
        }
        let Some(capture) = self.options.capture.clone() else {
            return;
        };
        if self.state.devices.loading {
            return;
        }
        if capture.search.is_some() && self.state.search.loading {
            return;
        }
        if capture.properties {
            if self.state.properties.is_none() {
                self.open_properties_selected();
                return;
            }
            if let Some(props) = &self.state.properties {
                if props.loading {
                    return;
                }
                if let Some(data) = &props.data
                    && matches!(
                        data.dir_size,
                        crate::fs::properties::DirSizeState::Calculating
                    )
                {
                    return;
                }
            }
        }
        if let Some(path) = &capture.archive {
            if self.state.archive_browser.is_none() {
                self.open_archive_browser(path.clone());
                return;
            }
            if self
                .state
                .archive_browser
                .as_ref()
                .is_some_and(|a| a.loading)
            {
                return;
            }
        }
        if let Some(path) = &capture.open_with {
            if self.state.open_with.is_none() {
                self.open_with_dialog(path.clone());
                return;
            }
            if self.state.open_with.as_ref().is_some_and(|o| o.loading) {
                return;
            }
        }
        // Apply capture selection before feature-specific waits (Lens needs
        // the primary selection to choose its preview target).
        let visible_len = self.state.dir.visible_len();
        if capture.select_all {
            self.state.dir.select_all_visible();
        } else if !capture.select_indices.is_empty() {
            let mut seen = HashSet::new();
            let mut indices = Vec::new();
            for &i in &capture.select_indices {
                if i < visible_len && seen.insert(i) {
                    indices.push(i);
                }
            }
            self.state.dir.clear_selection();
            if let Some(&first) = indices.first() {
                self.state.dir.select_single(Some(first));
                for &i in indices.iter().skip(1) {
                    self.state.dir.toggle_select(i);
                }
            }
        } else if let Some(index) = capture.select_index
            && index < visible_len
        {
            self.state.dir.select_single(Some(index));
        }
        if capture.commander {
            if !self.state.commander.enabled {
                self.toggle_commander();
                return;
            }
            if let Some(right) = &capture.commander_right {
                let inactive_path = self.state.commander.inactive.dir.path.clone();
                if inactive_path != *right {
                    let generation = self.state.next_generation();
                    let sort = self.state.dir.sort;
                    let show_hidden = self.state.show_hidden;
                    let mut dir = DirState::new(right.clone());
                    dir.generation = generation;
                    dir.sort = sort;
                    dir.show_hidden = show_hidden;
                    self.state.commander.inactive.dir = dir;
                    self.state.commander.inactive.back.clear();
                    self.state.commander.inactive.forward.clear();
                    self.state.commander.inactive.search_query.clear();
                    self.state.commander.inactive.show_hidden = show_hidden;
                    self.state.commander.inactive.view = ViewMode::List;
                    self.request_scan_inactive(generation, right.clone(), sort);
                    return;
                }
                if self.state.commander.inactive.dir.is_loading() {
                    return;
                }
            }
        }
        if let Some(tab) = capture.power {
            if self.state.power.is_none() {
                self.open_power(tab);
                return;
            }
            match tab {
                PowerTab::BatchRename => {
                    let loading = self
                        .state
                        .power
                        .as_ref()
                        .is_some_and(|power| power.batch.loading);
                    if loading {
                        return;
                    }
                    if self.state.power.as_ref().is_some_and(|power| {
                        power.batch.request_id == 0 && !power.batch.sources.is_empty()
                    }) {
                        self.request_batch_plan();
                        return;
                    }
                }
                PowerTab::Compare => {
                    let (loading, request_id, has_targets) =
                        self.state
                            .power
                            .as_ref()
                            .map_or((false, 0, false), |power| {
                                (
                                    power.compare.loading,
                                    power.compare.request_id,
                                    power.compare.left.is_some() && power.compare.right.is_some(),
                                )
                            });
                    if loading {
                        return;
                    }
                    if request_id == 0 && has_targets {
                        self.request_compare_scan();
                        return;
                    }
                }
                PowerTab::Duplicates => {
                    let (loading, request_id) =
                        self.state.power.as_ref().map_or((false, 0), |power| {
                            (power.duplicates.loading, power.duplicates.request_id)
                        });
                    if loading {
                        return;
                    }
                    if request_id == 0 {
                        self.request_duplicates_scan();
                        return;
                    }
                }
                PowerTab::Storage => {
                    let (loading, request_id, has_report) =
                        self.state
                            .power
                            .as_ref()
                            .map_or((false, 0, false), |power| {
                                (
                                    power.storage.loading,
                                    power.storage.request_id,
                                    power.storage.report.is_some(),
                                )
                            });
                    if loading {
                        return;
                    }
                    if request_id == 0 && !has_report {
                        self.request_storage_scan();
                        return;
                    }
                }
                PowerTab::Collections => {
                    let (loading, request_id, has_def) =
                        self.state
                            .power
                            .as_ref()
                            .map_or((false, 0, false), |power| {
                                let c = &power.collections;
                                let has = match c.section {
                                    CollectionSection::Collections => {
                                        c.selected < self.state.collections.collections.len()
                                    }
                                    CollectionSection::Tags => {
                                        c.selected < self.state.collections.tags.len()
                                    }
                                    CollectionSection::SavedSearches => {
                                        c.selected < self.state.collections.saved_searches.len()
                                    }
                                };
                                (c.loading, c.request_id, has)
                            });
                    if loading {
                        return;
                    }
                    if request_id == 0 && has_def {
                        self.request_collection_query();
                        return;
                    }
                }
                PowerTab::Recovery => {
                    let loading = self
                        .state
                        .power
                        .as_ref()
                        .is_some_and(|power| power.recovery.loading);
                    if loading {
                        return;
                    }
                }
            }
        }
        if capture.lens {
            if !self.state.lens.open {
                self.open_lens_selected();
                return;
            }
            if self.state.lens.loading {
                return;
            }
            if capture.lens_page > 1
                && let Some(PreviewData::Pdf { page_count, .. }) = &self.state.lens.data
                && capture.lens_page <= *page_count
                && self.state.lens.page != capture.lens_page
            {
                self.lens_request_page(capture.lens_page);
                return;
            }
        }
        if let Some(query) = &capture.navigator_query {
            if self.state.navigator.is_none() {
                let mode = if capture.navigator_content {
                    NavigatorMode::Content
                } else {
                    NavigatorMode::Fuzzy
                };
                self.open_navigator(mode);
                if let Some(nav) = self.state.navigator.as_mut() {
                    nav.query = query.clone();
                    nav.include_hidden = self.state.show_hidden;
                    if let Some(root) = &capture.navigator_root {
                        nav.root = root.clone();
                        nav.root_edit = Some(PathEdit::for_path(root));
                    }
                }
                self.request_navigator();
                return;
            }
            if let Some(nav) = self.state.navigator.as_ref() {
                if nav.request_id == 0 && !query.trim().is_empty() {
                    if let Some(nav) = self.state.navigator.as_mut() {
                        nav.query = query.clone();
                    }
                    self.request_navigator();
                    return;
                }
                if nav.loading {
                    return;
                }
            }
        }
        if let Some(query) = &capture.palette_query
            && self.state.palette.is_none()
        {
            self.open_palette();
            if let Some(palette) = self.state.palette.as_mut() {
                palette.query = query.clone();
                palette.selected = 0;
            }
            return;
        }
        if capture.wait_thumbnails
            && self.state.view == ViewMode::Grid
            && !self.state.thumbnails.pending.is_empty()
        {
            return;
        }
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        match capture.overlay {
            OverlayChoice::None => {
                self.state.rail_overlay = false;
                self.state.inspector_overlay = false;
            }
            OverlayChoice::Rail => {
                self.state.rail_overlay = true;
                self.state.focus = FocusRegion::Rail;
            }
            OverlayChoice::Inspector => {
                self.state.inspector_overlay = true;
            }
        }
        let viewport = (capture.width as f32, capture.height as f32);
        let pixel_w = (capture.width as f32 * capture.scale).round() as u32;
        let pixel_h = (capture.height as f32 * capture.scale).round() as u32;
        let mut frame = build_frame(&self.state, &mut self.text, viewport);
        // Keep the primary selection visible in the capture geometry.
        let before = self.state.dir.scroll_row;
        self.state.dir.reveal_primary(
            self.state.view,
            frame.layout.grid_cols.max(1),
            frame.layout.visible_rows.max(1),
        );
        if self.state.dir.scroll_row != before {
            frame = build_frame(&self.state, &mut self.text, viewport);
        }
        if let Some(menu_kind) = capture.menu {
            let (target, anchor) = match menu_kind {
                CaptureMenu::Entry => {
                    let pos = self.state.dir.primary_pos.unwrap_or(0);
                    let Some(entry) = self.state.dir.visible_entry(pos) else {
                        return;
                    };
                    let name = entry.name.clone();
                    let rect = frame.layout.item_rect(&self.state, pos);
                    let anchor = match rect {
                        Some(rect) => (
                            rect.x + rect.w * 0.55,
                            (rect.y + rect.h * 0.78).min(rect.bottom()),
                        ),
                        None => (
                            frame.layout.content.x + 80.0,
                            frame.layout.content.y + 100.0,
                        ),
                    };
                    (MenuTarget::Entry(name), anchor)
                }
                CaptureMenu::Empty => (
                    MenuTarget::Empty,
                    (
                        frame.layout.content.x + frame.layout.content.w * 0.55,
                        frame.layout.content.y + frame.layout.content.h * 0.42,
                    ),
                ),
            };
            let items = build_menu_items(&self.state, &target);
            if !items.is_empty() {
                let revision = self.state.next_menu_revision();
                self.state.menu = Some(ContextMenuState {
                    target,
                    anchor,
                    items,
                    hovered: None,
                    revision,
                });
                frame = build_frame(&self.state, &mut self.text, viewport);
            }
        }
        match renderer.capture(
            &frame.scene,
            capture.scale,
            &mut self.text,
            pixel_w,
            pixel_h,
        ) {
            Ok(pixels) => {
                let image = match image::RgbaImage::from_raw(pixel_w, pixel_h, pixels) {
                    Some(image) => image,
                    None => {
                        eprintln!("CAPTURE error: pixel buffer size mismatch");
                        self.exit_code = 1;
                        event_loop.exit();
                        return;
                    }
                };
                if let Some(parent) = capture.path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                match image.save(&capture.path) {
                    Ok(()) => {
                        println!(
                            "CAPTURE ok path={} logical={}x{} scale={} pixels={}x{} theme={} view={} adapter=\"{}\" entries={}",
                            capture.path.display(),
                            capture.width,
                            capture.height,
                            capture.scale,
                            pixel_w,
                            pixel_h,
                            self.state.theme.label(),
                            self.state.view.as_str(),
                            renderer.adapter_summary(),
                            self.state.dir.entries.len()
                        );
                    }
                    Err(err) => {
                        eprintln!("CAPTURE error saving {}: {err}", capture.path.display());
                        self.exit_code = 1;
                    }
                }
            }
            Err(err) => {
                eprintln!("CAPTURE error: {err}");
                self.exit_code = 1;
            }
        }
        self.capture_done = true;
        event_loop.exit();
    }

    // -----------------------------------------------------------------
    // Draw
    // -----------------------------------------------------------------

    fn draw(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.window.is_none() || self.renderer.is_none() {
            return;
        }
        if !self.frames.is_dirty() {
            self.maybe_capture(event_loop);
            if self.pending_exit {
                event_loop.exit();
            }
            return;
        }
        self.rebuild_frame();
        let scale = self.state.scale.max(0.1);
        let (outcome, timing) = match (self.renderer.as_mut(), self.window.as_ref()) {
            (Some(renderer), Some(_)) => {
                renderer.render_surface(&self.scene, scale, &mut self.text)
            }
            _ => return,
        };
        match outcome {
            RenderOutcome::Presented => {
                self.frames.mark_presented();
                let now = Instant::now();
                self.last_present_at = Some(now);
                if self.first_frame_at.is_none() {
                    self.first_frame_at = Some(now);
                    let startup_ms = now.duration_since(self.started).as_secs_f64() * 1000.0;
                    let scan_ms = self
                        .scan_requested_at
                        .map(|t| now.duration_since(t).as_secs_f64() * 1000.0)
                        .unwrap_or(0.0);
                    eprintln!(
                        "zet-files: first frame presented: startup={startup_ms:.1}ms scan_so_far={scan_ms:.1}ms entries={} theme={}",
                        self.state.dir.entries.len(),
                        self.state.theme.label()
                    );
                    if let Some(bench) = self.bench.as_mut() {
                        bench.first_frame_ms = Some(startup_ms);
                        if let Some(renderer) = &self.renderer {
                            let (w, h) = renderer.surface_size();
                            bench.window_px = (w, h);
                        }
                        bench.logical_size = self.state.viewport;
                    }
                }
                if self.scene_has_rows {
                    let scan_requested = self.scan_requested_at;
                    let started = self.started;
                    if let Some(bench) = self.bench.as_mut()
                        && bench.phase == BenchPhase::AwaitListing
                        && bench.first_rows_ms.is_none()
                    {
                        if let Some(t) = scan_requested {
                            bench.first_rows_ms =
                                Some(now.duration_since(t).as_secs_f64() * 1000.0);
                        }
                        bench.first_rows_process_ms =
                            Some(now.duration_since(started).as_secs_f64() * 1000.0);
                    }
                }
                self.bench_after_present(now, timing);
            }
            RenderOutcome::Reconfigured => {
                self.frames.retry_after_missed_present();
                if let Some(window) = &self.window {
                    window.window.request_redraw();
                }
            }
            RenderOutcome::Skipped => {
                self.frames.retry_after_missed_present();
            }
        }
        self.maybe_capture(event_loop);
        if self.pending_exit {
            event_loop.exit();
        }
    }

    // -----------------------------------------------------------------
    // Reproducible benchmark mode (--benchmark-json)
    // -----------------------------------------------------------------

    fn bench_after_present(&mut self, now: Instant, timing: RenderTiming) {
        let Some(bench) = self.bench.as_mut() else {
            return;
        };
        match bench.phase {
            BenchPhase::AwaitListing => {
                if bench.initial_complete
                    && bench.first_frame_ms.is_some()
                    && self.first_frame_at.is_some()
                    && !self.state.dir.is_loading()
                {
                    bench.entries = self.state.dir.entries.len();
                    // Begin the idle window once the complete listing has been presented.
                    let target = self.state.dir.path.join("sub");
                    bench.nav = Some(NavBench {
                        target,
                        requested_at: now,
                        first_batch_ms: None,
                        first_rows_ms: None,
                        complete_ms: None,
                        entries: 0,
                        failed: false,
                        listed: false,
                    });
                    bench.phase = BenchPhase::Idle;
                    // Settle briefly so one-time GPU/driver pipeline completion
                    // from startup is finished before the idle CPU window starts.
                    bench.idle_end_at = Some(now + Duration::from_millis(BENCH_IDLE_SETTLE_MS));
                    bench.idle_started_at = None;
                    bench.idle_cpu_start = 0.0;
                    let _ = &bench.idle_marker_printed;
                }
            }
            BenchPhase::AwaitNav => {
                let mut should_finish = false;
                if let Some(nav) = bench.nav.as_mut() {
                    if nav.listed && nav.first_rows_ms.is_none() {
                        nav.first_rows_ms =
                            Some(now.duration_since(nav.requested_at).as_secs_f64() * 1000.0);
                    }
                    if nav.complete_ms.is_some() {
                        if nav.first_rows_ms.is_none() {
                            nav.first_rows_ms = nav.complete_ms;
                        }
                        should_finish = true;
                    }
                }
                if should_finish {
                    self.finish_benchmark();
                }
            }
            _ => {
                let _ = timing;
            }
        }
    }

    fn run_benchmark_scroll(&mut self) {
        if self.bench.is_none() {
            return;
        }
        let scale = self.state.scale.max(0.1);
        let mut presented = 0usize;
        let mut total = Vec::with_capacity(BENCH_SCROLL_STEPS);
        let mut cpu = Vec::with_capacity(BENCH_SCROLL_STEPS);
        let mut acquire = Vec::with_capacity(BENCH_SCROLL_STEPS);
        let mut prepare = Vec::with_capacity(BENCH_SCROLL_STEPS);
        let mut submit = Vec::with_capacity(BENCH_SCROLL_STEPS);
        let mut rebuild = Vec::with_capacity(BENCH_SCROLL_STEPS);
        for step in 0..BENCH_SCROLL_STEPS {
            let page = self.layout.visible_rows.max(1) as isize;
            let forward = (step / BENCH_SCROLL_PAGE_FLIP).is_multiple_of(2);
            let view = self.state.view;
            let cols = if view == ViewMode::Grid {
                self.layout.grid_cols.max(1)
            } else {
                1
            };
            scroll_units(
                &mut self.state.dir,
                if forward { page } else { -page },
                view,
                cols,
                self.layout.visible_rows.max(1),
            );
            self.frames.mark_dirty();
            let step_start = Instant::now();
            let rebuild_start = Instant::now();
            self.rebuild_frame();
            let rebuild_ms = rebuild_start.elapsed().as_secs_f64() * 1000.0;
            let (outcome, timing) = match (self.renderer.as_mut(), self.window.as_ref()) {
                (Some(renderer), Some(_)) => {
                    renderer.render_surface(&self.scene, scale, &mut self.text)
                }
                _ => break,
            };
            let elapsed_ms = step_start.elapsed().as_secs_f64() * 1000.0;
            if outcome == RenderOutcome::Presented {
                self.frames.mark_presented();
                presented += 1;
                total.push(elapsed_ms);
                cpu.push(rebuild_ms + timing.cpu_ms());
                acquire.push(timing.acquire_ms);
                prepare.push(timing.prepare_ms);
                submit.push(timing.submit_ms);
                rebuild.push(rebuild_ms);
            }
        }
        if let Some(bench) = self.bench.as_mut() {
            bench.scroll_presented = presented;
            bench.scroll_total_ms = total;
            bench.scroll_cpu_ms = cpu;
            bench.scroll_acquire_ms = acquire;
            bench.scroll_prepare_ms = prepare;
            bench.scroll_submit_ms = submit;
            bench.scroll_rebuild_ms = rebuild;
        }
        eprintln!(
            "BENCH scroll_done steps={} presented={}",
            BENCH_SCROLL_STEPS, presented
        );
    }

    fn finish_benchmark(&mut self) {
        let Some(bench) = self.bench.as_mut() else {
            return;
        };
        if bench.finished {
            return;
        }
        bench.finished = true;
        bench.phase = BenchPhase::Done;
        let out = bench.json_out.clone();
        let entries = bench.entries;
        let json = self.benchmark_json();
        if let Some(parent) = out.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::write(&out, json) {
            Ok(()) => {
                println!("BENCH_JSON {}", out.display());
                eprintln!("BENCH done json={} entries={}", out.display(), entries);
            }
            Err(err) => {
                eprintln!("BENCH error writing {}: {err}", out.display());
                self.exit_code = 1;
            }
        }
        self.pending_exit = true;
    }

    fn benchmark_json(&self) -> String {
        let Some(bench) = self.bench.as_ref() else {
            return "{}".to_string();
        };
        let p = &self.state.theme.palette;
        let mut out = String::new();
        out.push_str("{\n");
        out.push_str("  \"schema\": \"zet-files-benchmark-v1\",\n");
        out.push_str(&format!("  \"started_unix\": {},\n", bench.started_unix));
        out.push_str(&format!("  \"pid\": {},\n", std::process::id()));
        out.push_str(&format!(
            "  \"directory\": \"{}\",\n",
            json_escape(&bench.initial_dir)
        ));
        out.push_str(&format!("  \"entries\": {},\n", bench.entries));
        out.push_str(&format!(
            "  \"batch_size_max\": {},\n",
            crate::fs::scan::BATCH_SIZE
        ));
        out.push_str(&format!("  \"batches\": {},\n", bench.batch_count));
        out.push_str(&format!(
            "  \"max_batch_entries\": {},\n",
            bench.max_batch_entries
        ));
        out.push_str(&format!(
            "  \"result_queue_capacity\": {},\n",
            crate::fs::scan::RESULT_QUEUE_CAPACITY
        ));
        out.push_str("  \"worker_threads\": 1,\n");
        out.push_str(&format!(
            "  \"theme\": \"{}\",\n",
            json_escape(&self.state.theme.label())
        ));
        out.push_str(&format!(
            "  \"theme_palette\": \"{}\",\n",
            if p.is_light { "light" } else { "dark" }
        ));
        out.push_str(&format!("  \"view\": \"{}\",\n", self.state.view.as_str()));
        out.push_str(&format!("  \"show_hidden\": {},\n", self.state.show_hidden));
        out.push_str(&format!(
            "  \"surface_format\": \"{:?}\",\n",
            self.renderer.as_ref().map(|r| r.surface_format())
        ));
        out.push_str(&format!(
            "  \"adapter\": \"{}\",\n",
            json_escape(
                self.renderer
                    .as_ref()
                    .map(|r| r.adapter_summary())
                    .unwrap_or("")
            )
        ));
        out.push_str(&format!(
            "  \"present_mode\": \"{:?}\",\n",
            self.renderer.as_ref().map(|r| r.present_mode())
        ));
        out.push_str(&format!(
            "  \"window_px\": [{}, {}],\n",
            bench.window_px.0, bench.window_px.1
        ));
        out.push_str(&format!(
            "  \"logical_size\": [{:.1}, {:.1}],\n",
            bench.logical_size.0, bench.logical_size.1
        ));
        out.push_str(&format!("  \"scale\": {:.3},\n", self.state.scale));
        out.push_str(&format!(
            "  \"startup\": {{\"first_frame_ms\": {}}},\n",
            bench
                .first_frame_ms
                .map(|v| format!("{v:.3}"))
                .unwrap_or_else(|| "null".to_string())
        ));
        let opt = |v: Option<f64>| {
            v.map(|x| format!("{x:.3}"))
                .unwrap_or_else(|| "null".to_string())
        };
        out.push_str(&format!(
            "  \"listing\": {{\"first_batch_ms\": {}, \"first_rows_presented_ms\": {}, \"complete_ms\": {}, \"first_batch_from_process_ms\": {}, \"first_rows_from_process_ms\": {}, \"complete_from_process_ms\": {}}},\n",
            opt(bench.first_batch_ms),
            opt(bench.first_rows_ms),
            opt(bench.complete_ms),
            opt(bench.first_batch_process_ms),
            opt(bench.first_rows_process_ms),
            opt(bench.complete_process_ms)
        ));
        out.push_str(&format!(
            "  \"idle\": {{\"wall_ms\": {:.3}, \"in_app_cpu_ms\": {:.3}, \"in_app_cpu_percent\": {:.4}}},\n",
            bench.idle_wall_ms,
            bench.idle_cpu_ms,
            if bench.idle_wall_ms > 0.0 { bench.idle_cpu_ms / bench.idle_wall_ms * 100.0 } else { 0.0 }
        ));
        out.push_str(&format!(
            "  \"scroll\": {{\"requested_steps\": {}, \"presented\": {}, \"page_flip_steps\": {}, \"total_ms\": {}, \"cpu_input_to_submit_ms\": {}, \"rebuild_scene_ms\": {}, \"renderer_prepare_ms\": {}, \"renderer_submit_ms\": {}, \"acquire_wait_ms\": {}}},\n",
            BENCH_SCROLL_STEPS,
            bench.scroll_presented,
            BENCH_SCROLL_PAGE_FLIP,
            stats_json(&bench.scroll_total_ms),
            stats_json(&bench.scroll_cpu_ms),
            stats_json(&bench.scroll_rebuild_ms),
            stats_json(&bench.scroll_prepare_ms),
            stats_json(&bench.scroll_submit_ms),
            stats_json(&bench.scroll_acquire_ms)
        ));
        if let Some(nav) = &bench.nav {
            out.push_str(&format!(
                "  \"navigation\": {{\"target\": \"{}\", \"entries\": {}, \"failed\": {}, \"first_batch_ms\": {}, \"first_rows_presented_ms\": {}, \"complete_ms\": {}}},\n",
                json_escape(&nav.target.to_string_lossy()),
                nav.entries,
                nav.failed,
                opt(nav.first_batch_ms),
                opt(nav.first_rows_ms),
                opt(nav.complete_ms)
            ));
        } else {
            out.push_str("  \"navigation\": null,\n");
        }
        out.push_str("  \"read_only\": true\n");
        out.push_str("}\n");
        out
    }

    fn benchmark_tick(&mut self, event_loop: &dyn ActiveEventLoop, now: Instant) {
        enum Tick {
            None,
            StartIdle,
            EndIdle,
        }
        let action = match self.bench.as_ref() {
            Some(bench) if bench.phase == BenchPhase::Idle => match bench.idle_end_at {
                Some(end) if now >= end => {
                    if bench.idle_started_at.is_none() {
                        Tick::StartIdle
                    } else {
                        Tick::EndIdle
                    }
                }
                _ => Tick::None,
            },
            _ => Tick::None,
        };
        match action {
            Tick::None => return,
            Tick::StartIdle => {
                if let Some(bench) = self.bench.as_mut() {
                    bench.idle_started_at = Some(now);
                    bench.idle_cpu_start = self_cpu_ms();
                    bench.idle_end_at = Some(now + Duration::from_millis(BENCH_IDLE_MS));
                    if !bench.idle_marker_printed {
                        bench.idle_marker_printed = true;
                        eprintln!(
                            "BENCH idle_start pid={} entries={} window_px={}x{} startup_ms={:.3} elapsed_ms={:.3}",
                            std::process::id(),
                            bench.entries,
                            bench.window_px.0,
                            bench.window_px.1,
                            bench.first_frame_ms.unwrap_or(0.0),
                            now.duration_since(self.started).as_secs_f64() * 1000.0
                        );
                    }
                }
                return;
            }
            Tick::EndIdle => {}
        }
        if let Some(bench) = self.bench.as_mut() {
            let start = bench.idle_started_at.unwrap_or(now);
            bench.idle_wall_ms = now.duration_since(start).as_secs_f64() * 1000.0;
            bench.idle_cpu_ms = (self_cpu_ms() - bench.idle_cpu_start).max(0.0);
            bench.phase = BenchPhase::Scroll;
            eprintln!(
                "BENCH idle_end pid={} wall_ms={:.3} cpu_ms={:.3} cpu_percent={:.4}",
                std::process::id(),
                bench.idle_wall_ms,
                bench.idle_cpu_ms,
                bench.idle_cpu_ms / bench.idle_wall_ms.max(0.001) * 100.0
            );
        }
        self.run_benchmark_scroll();
        // Navigate to the fixture's nested `sub` directory and measure the
        // generation-tagged navigation path end to end.
        let target = match self.bench.as_ref().and_then(|b| b.nav.as_ref()) {
            Some(nav) => nav.target.clone(),
            None => return,
        };
        self.navigate_to(target.clone(), true, true);
        let requested_at = self.scan_requested_at.unwrap_or_else(Instant::now);
        if let Some(bench) = self.bench.as_mut() {
            bench.phase = BenchPhase::AwaitNav;
            if let Some(nav) = bench.nav.as_mut() {
                nav.requested_at = requested_at;
                nav.first_batch_ms = None;
                nav.first_rows_ms = None;
                nav.complete_ms = None;
                nav.entries = 0;
                nav.failed = false;
                nav.listed = false;
            }
        }
        if let Some(window) = &self.window {
            window.window.request_redraw();
        }
        let _ = event_loop;
    }

    fn update_status_log(&mut self) {
        let text = format!(
            "{} | {} entries | theme {}",
            self.layout.status_text,
            self.state.dir.entries.len(),
            self.state.theme.label()
        );
        if text != self.last_status_print {
            self.last_status_print = text.clone();
            eprintln!("zet-files: status: {text}");
        }
    }
}

impl ApplicationHandler for App {
    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let (w, h) = self.options.window_logical_size.unwrap_or((1280.0, 800.0));
        let mut attrs = winit::window::WindowAttributes::default()
            .with_title("ZET Files")
            .with_decorations(false)
            .with_surface_size(LogicalSize::new(w, h))
            .with_min_surface_size(LogicalSize::new(MIN_WINDOW_W, MIN_WINDOW_H));
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            use winit::platform::wayland::WindowAttributesWayland;
            attrs = attrs.with_platform_attributes(Box::new(
                WindowAttributesWayland::default()
                    .with_name("org.zetfiles.ZetFiles", "org.zetfiles.ZetFiles")
                    .with_prefer_csd(false),
            ));
        }
        let window = match event_loop.create_window(attrs) {
            Ok(window) => window,
            Err(err) => {
                eprintln!("zet-files: failed to create window: {err}");
                self.exit_code = 1;
                event_loop.exit();
                return;
            }
        };
        let window = Arc::new(WindowShell { window });
        self.window_created_at = Some(Instant::now());
        let physical = window.window.surface_size();
        let scale = window.window.scale_factor() as f32;
        self.state.scale = scale;
        self.state.viewport = (
            (physical.width as f32 / scale).max(1.0),
            (physical.height as f32 / scale).max(1.0),
        );
        let mut renderer = match Renderer::new(window.clone()) {
            Ok(renderer) => renderer,
            Err(err) => {
                eprintln!("zet-files: native renderer unavailable: {err}");
                self.exit_code = 1;
                event_loop.exit();
                return;
            }
        };
        let palette = self.state.theme.palette.clone();
        renderer.set_icon_atlas(&IconAtlas::build(&palette));
        eprintln!(
            "zet-files: renderer ready: {} (surface {:?}, {}x{} px, scale {scale})",
            renderer.adapter_summary(),
            renderer.surface_format(),
            physical.width,
            physical.height
        );
        self.renderer = Some(renderer);
        self.renderer_ready_at = Some(Instant::now());
        self.window = Some(window.clone());
        self.frames.mark_dirty();
        self.rebuild_frame();
        window.window.request_redraw();
    }

    fn window_event(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some(window) = self.window.clone() else {
            return;
        };
        if window.window.id() != window_id {
            return;
        }
        match event {
            WindowEvent::CloseRequested => {
                self.persist_session();
                event_loop.exit();
            }
            WindowEvent::RedrawRequested => self.draw(event_loop),
            WindowEvent::SurfaceResized(size) => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize(size.width, size.height);
                }
                let scale = window.window.scale_factor() as f32;
                self.state.scale = scale;
                self.state.viewport = (
                    (size.width as f32 / scale).max(1.0),
                    (size.height as f32 / scale).max(1.0),
                );
                self.frames.mark_dirty();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.state.scale = scale_factor as f32;
                let size = window.window.surface_size();
                self.state.viewport = (
                    (size.width as f32 / self.state.scale).max(1.0),
                    (size.height as f32 / self.state.scale).max(1.0),
                );
                self.frames.mark_dirty();
            }
            WindowEvent::Focused(focused) => {
                self.state.window_focused = focused;
                self.a11y.update_focus(&self.state, &self.layout, focused);
                if focused && self.options.probe_clipboard_read {
                    self.start_clipboard_probe(event_loop);
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
            }
            WindowEvent::KeyboardInput { event, .. } => self.handle_key(event_loop, event),
            WindowEvent::PointerMoved { position, .. } => {
                self.handle_pointer_moved(event_loop, position)
            }
            WindowEvent::PointerLeft { .. } => {
                self.state.pointer = (-1.0, -1.0);
                if self.state.hover.is_some() {
                    self.state.hover = None;
                    self.mark_dirty();
                }
            }
            WindowEvent::PointerButton {
                state,
                position,
                button: ButtonSource::Mouse(MouseButton::Left),
                ..
            } => {
                self.handle_pointer_button(event_loop, state, position);
            }
            WindowEvent::PointerButton {
                state: ElementState::Pressed,
                position,
                button: ButtonSource::Mouse(MouseButton::Right),
                ..
            } => {
                self.handle_pointer_right_click(event_loop, position);
            }
            WindowEvent::MouseWheel { delta, .. } => self.handle_mouse_wheel(delta),
            WindowEvent::DragEntered { id, .. } => self.handle_drag_entered(event_loop, id),
            WindowEvent::DragPosition { id, .. } => {
                if self.dnd_active_id == Some(id) && !self.state.dnd_hover {
                    self.state.dnd_hover = true;
                    self.mark_dirty();
                }
            }
            WindowEvent::DragDropped { id, .. } => {
                if self.dnd_active_id == Some(id) {
                    self.state.dnd_hover = false;
                    if self.dnd_paths.is_some() {
                        self.apply_drop(event_loop);
                    } else {
                        self.dnd_drop_pending = true;
                    }
                    self.mark_dirty();
                }
            }
            WindowEvent::DragLeft { id } => self.clear_dnd(id),
            WindowEvent::DataTransferReceived { id, serial, value } => {
                self.handle_data_received(event_loop, id, serial, value);
            }
            WindowEvent::OutgoingDragDropped { id, action } => {
                if let Some((drag_id, _names)) = &self.outgoing_drag
                    && *drag_id == id
                {
                    let action_text = match action {
                        Some(DndAction::Copy) => Some("copy"),
                        Some(DndAction::Move) => Some("move"),
                        Some(DndAction::Link) => Some("link"),
                        Some(DndAction::Ask) => Some("ask"),
                        Some(_) => Some("other"),
                        None => None,
                    };
                    let message = match action_text {
                        Some(action) => {
                            format!("Drag finished ({action}); ZET Files wrote nothing")
                        }
                        None => "Drag finished; ZET Files wrote nothing".to_string(),
                    };
                    self.state
                        .set_transient(message, Duration::from_secs(2), Instant::now());
                    self.outgoing_drag = None;
                    self.mark_dirty();
                }
            }
            WindowEvent::OutgoingDragCanceled { id } => {
                if let Some((drag_id, _)) = &self.outgoing_drag
                    && *drag_id == id
                {
                    self.outgoing_drag = None;
                    self.state.transient = None;
                    self.mark_dirty();
                }
            }
            _ => {}
        }
    }

    fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.process_wakeups(event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.pending_exit {
            event_loop.exit();
            return;
        }
        self.process_wakeups(event_loop);
        let now = Instant::now();
        self.sync_lens_selection();
        if self.state.expire_transient(now) {
            self.frames.mark_dirty();
        }
        if self.options.probe_clipboard_read
            && !self.clipboard_probe_started
            && self
                .window_created_at
                .is_some_and(|t| now.duration_since(t) > Duration::from_millis(250))
        {
            self.start_clipboard_probe(event_loop);
        }
        self.update_status_log();
        self.benchmark_tick(event_loop, now);
        // Present any dirty state from the event loop turn instead of waiting
        // for a winit frame callback (which can stall when updates originate
        // from the scan worker while the window is idle). While a directory is
        // still loading, coalesce bursts of batches to one frame per 40 ms so
        // counting 100k entries does not pace progress on presentation; the
        // completed listing is always drawn immediately.
        let mut passes = 0;
        let mut throttle_until: Option<Instant> = None;
        while self.frames.is_dirty() && !self.capture_done && passes < 3 {
            if self.state.dir.is_loading()
                && let Some(last) = self.last_present_at
            {
                let next = last + Duration::from_millis(40);
                if Instant::now() < next {
                    throttle_until = Some(next);
                    break;
                }
            }
            self.draw(event_loop);
            passes += 1;
        }
        if self.pending_exit {
            event_loop.exit();
            return;
        }
        self.maybe_capture(event_loop);
        // Idle: sleep until a transient expires, a probe should start, or an
        // event arrives. No polling, no continuous redraw.
        let mut wake_at: Option<Instant> = None;
        if let Some(transient) = &self.state.transient {
            wake_at = Some(wake_at.map_or(transient.until, |t: Instant| t.min(transient.until)));
        }
        if self.options.probe_clipboard_read
            && !self.clipboard_probe_started
            && let Some(created) = self.window_created_at
        {
            let deadline = created + Duration::from_millis(250);
            wake_at = Some(wake_at.map_or(deadline, |t: Instant| t.min(deadline)));
        }
        if let Some(bench) = &self.bench
            && bench.phase == BenchPhase::Idle
            && let Some(deadline) = bench.idle_end_at
        {
            wake_at = Some(wake_at.map_or(deadline, |t: Instant| t.min(deadline)));
        }
        if let Some(deadline) = throttle_until {
            wake_at = Some(wake_at.map_or(deadline, |t: Instant| t.min(deadline)));
        }
        match wake_at {
            Some(deadline) if deadline > now => {
                event_loop.set_control_flow(ControlFlow::WaitUntil(deadline))
            }
            _ => event_loop.set_control_flow(ControlFlow::Wait),
        }
    }
}

fn dialog_edit_mut(dialog: &mut Option<DialogState>) -> Option<&mut PathEdit> {
    match &mut dialog.as_mut()?.kind {
        DialogKind::NewFile { name }
        | DialogKind::NewFolder { name }
        | DialogKind::Rename { name, .. }
        | DialogKind::BookmarkName { name, .. } => Some(name),
    }
}

fn absolutize(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(path),
            Err(_) => path.to_path_buf(),
        }
    }
}

/// Display helper used in diagnostics.
pub fn describe_state(state: &AppState) -> String {
    let theme_label = state.theme.label();
    let status = match &state.dir.status {
        DirStatus::Loading => "loading",
        DirStatus::Loaded => "loaded",
        DirStatus::Failed(_) => "failed",
    };
    format!(
        "path={} status={} entries={} visible={} selected={} theme={} view={} hidden={}",
        display_path(&state.dir.path, Some(&state.home)),
        status,
        state.dir.entries.len(),
        state.dir.visible_len(),
        state.dir.selected_count(),
        theme_label,
        state.view.as_str(),
        state.show_hidden
    )
}
