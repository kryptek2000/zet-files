//! Native winit 0.31 event loop and application controller.
//!
//! Filesystem work is performed exclusively by the scan worker in
//! [`crate::fs::scan`]. The UI thread handles input, updates pure state,
//! rebuilds a virtualized scene, and submits wgpu frames.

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

use crate::fs::places::discover_places;
use crate::fs::scan::{ScanClient, ScanMessage};
use crate::fs::{EntryKind, ScanErrorKind, SortSpec, display_path};
use crate::icons::IconAtlas;
use crate::platform::a11y::{
    A11yBridge, A11yEvent, BACK, CRUMB_BASE, INSPECTOR_COLLAPSE, INSPECTOR_TOGGLE, RAIL_COLLAPSE,
    RAIL_ITEM_BASE, RAIL_TOGGLE, REFRESH, UP,
};
use crate::platform::data::{parse_plain_paths, path_from_file_uri, send_data_for_paths};
use crate::render::{RenderOutcome, RenderTiming, Renderer, WindowShell};
use crate::scene::Scene;
use crate::state::{
    AppState, DirState, DirStatus, FocusRegion, MIN_WINDOW_H, MIN_WINDOW_W, PendingDrag, Target,
    move_selection, scroll_rows,
};
use crate::text::TextEngine;
use crate::theme::load_current_theme;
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

#[derive(Debug, Clone)]
pub struct CaptureOptions {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub select_index: Option<usize>,
    pub overlay: OverlayChoice,
}

#[derive(Debug, Clone, Default)]
pub struct AppOptions {
    pub start_dir: Option<PathBuf>,
    pub capture: Option<CaptureOptions>,
    pub benchmark_json: Option<PathBuf>,
    pub probe_clipboard_read: bool,
    pub window_logical_size: Option<(f64, f64)>,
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

pub struct App {
    state: AppState,
    text: TextEngine,
    scene: Scene,
    layout: Layout,
    options: AppOptions,
    started: Instant,
    scans: ScanClient,
    a11y: A11yBridge,
    window: Option<Arc<WindowShell>>,
    renderer: Option<Renderer>,
    frame_dirty: bool,
    modifiers: ModifiersState,
    pointer_down: bool,
    scroll_drag: bool,
    scroll_accum: f32,
    last_click: Option<(Instant, Target)>,
    // Clipboard / drag-and-drop.
    dnd_fetch: Option<DndFetch>,
    dnd_active_id: Option<DataTransferId>,
    dnd_paths: Option<Vec<PathBuf>>,
    dnd_drop_pending: bool,
    outgoing_drag: Option<(DataTransferId, OsString)>,
    pending_drop_path: Option<PathBuf>,
    clipboard_probe_started: bool,
    clipboard_probe_serial: Option<AsyncRequestSerial>,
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
        let places = discover_places();
        let theme = load_current_theme();
        let start_dir = match &options.start_dir {
            Some(path) => absolutize(path),
            None => home.clone(),
        };
        let mut state = AppState::new(home, places, theme.clone(), start_dir.clone());
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, state.viewport);
        let scans = ScanClient::spawn({
            let proxy = proxy.clone();
            move || proxy.wake_up()
        });
        state.dir.generation = 1;
        let now = Instant::now();
        scans.request(state.dir.generation, start_dir.clone());
        let a11y = A11yBridge::new(proxy);
        let bench = options
            .benchmark_json
            .clone()
            .map(|path| BenchState::new(path, start_dir.to_string_lossy().to_string()));
        Self {
            state,
            text,
            scene: frame.scene,
            layout: frame.layout,
            options,
            started,
            scans,
            a11y,
            window: None,
            renderer: None,
            frame_dirty: true,
            modifiers: ModifiersState::empty(),
            pointer_down: false,
            scroll_drag: false,
            scroll_accum: 0.0,
            last_click: None,
            dnd_fetch: None,
            dnd_active_id: None,
            dnd_paths: None,
            dnd_drop_pending: false,
            outgoing_drag: None,
            pending_drop_path: None,
            clipboard_probe_started: false,
            clipboard_probe_serial: None,
            window_created_at: None,
            renderer_ready_at: None,
            first_frame_at: None,
            scan_requested_at: Some(now),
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
        }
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
        self.frame_dirty = true;
    }

    fn rebuild_frame(&mut self) {
        // Clamp scroll against the geometry that the previous frame exposed.
        let visible = self.layout.visible_rows.max(1);
        self.state.dir.clamp_scroll(visible);
        let frame = build_frame(&self.state, &mut self.text, self.state.viewport);
        self.scene = frame.scene;
        self.layout = frame.layout;
        self.scene_has_rows = !self.state.dir.entries.is_empty()
            && !matches!(self.state.dir.status, DirStatus::Failed(_));
        self.frame_dirty = false;
        self.state.rail_scroll = self
            .state
            .rail_scroll
            .clamp(0.0, self.layout.rail_max_scroll());
        let focused = self.state.window_focused;
        self.a11y.update(&self.state, &self.layout, focused);
        // Pointer hover may refer to geometry that just changed.
        let (x, y) = self.state.pointer;
        let hover = ui::hit_test(&self.layout, &self.state, x, y);
        if hover != self.state.hover {
            self.state.hover = hover;
            self.frame_dirty = true;
        }
        self.update_cursor();
    }

    fn update_hover(&mut self) {
        let (x, y) = self.state.pointer;
        let hover = ui::hit_test(&self.layout, &self.state, x, y);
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
        let path = absolutize(&path);
        if path == self.state.dir.path {
            self.refresh_dir_only();
            return;
        }
        if push_history {
            if self.state.back.len() >= 256 {
                self.state.back.remove(0);
            }
            self.state.back.push(self.state.dir.path.clone());
        }
        let sort = self.state.dir.sort;
        let generation = self.state.dir.generation + 1;
        let mut new_dir = DirState::new(path.clone());
        new_dir.generation = generation;
        new_dir.sort = sort;
        self.state.dir = new_dir;
        self.state.drag_pending = None;
        self.state.dnd_hover = false;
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
        self.scans.request(generation, path);
        self.mark_dirty();
    }

    fn go_back(&mut self) {
        let Some(previous) = self.state.back.pop() else {
            return;
        };
        self.navigate_to(previous, false, true);
    }

    fn go_up(&mut self) {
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
        let saved_selection = self.state.dir.selected.clone();
        let generation = self.state.dir.generation + 1;
        self.state.dir.generation = generation;
        self.state.dir.entries.clear();
        self.state.dir.status = DirStatus::Loading;
        self.state.dir.partial_error = None;
        self.state.dir.dir_meta = None;
        self.state.dir.selected = None;
        self.state.dir.selected_index = None;
        self.state.dir.pending_select = saved_selection;
        let path = self.state.dir.path.clone();
        let now = Instant::now();
        self.scan_requested_at = Some(now);
        self.first_batch_at = None;
        self.complete_at = None;
        self.scan_complete_seen = false;
        self.scan_outcome_failed = false;
        self.scans.request(generation, path);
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
        self.refresh_dir_only();
    }

    fn activate_selected(&mut self) {
        let Some(entry) = self.state.dir.selected_entry() else {
            return;
        };
        let name = entry.name.clone();
        let kind = entry.kind;
        if kind == EntryKind::Directory {
            let path = self.state.dir.path.join(&name);
            self.navigate_to(path, true, true);
        } else {
            self.state.set_transient(
                "Only folders open in this read-only foundation",
                Duration::from_secs(3),
                Instant::now(),
            );
            self.mark_dirty();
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
        } else if self.state.rail_overlay_at(w) {
            self.state.rail_overlay = false;
            if self.state.focus == FocusRegion::Rail {
                self.state.focus = FocusRegion::List;
            }
        } else if w >= ui::RAIL_DOCK_MIN_WIDTH {
            self.state.rail_docked = true;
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
        }
        self.mark_dirty();
    }

    fn toggle_inspector(&mut self) {
        let w = self.state.viewport.0;
        if self.state.inspector_docked_at(w) {
            self.state.inspector_docked = false;
            self.layout.inspector_docked = false;
        } else if self.state.inspector_overlay_at(w) {
            self.state.inspector_overlay = false;
        } else if w >= ui::INSPECTOR_DOCK_MIN_WIDTH {
            self.state.inspector_docked = true;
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
        if self.state.dir.is_loading() && self.state.dir.entries.is_empty() {
            self.state.dir.sort = spec;
        } else {
            self.state.dir.sort_in_place(spec);
            let visible = self.layout.visible_rows.max(1);
            self.state.dir.clamp_scroll(visible);
            self.state.dir.reveal_selection(visible);
        }
        self.mark_dirty();
    }

    fn ensure_rail_cursor_visible(&mut self) {
        let Some(area) = self.layout.rail_area else {
            return;
        };
        let split = self
            .state
            .places
            .iter()
            .position(|p| p.id == crate::fs::places::PlaceId::FileSystem)
            .unwrap_or(self.state.places.len());
        let cursor = self
            .state
            .rail_cursor
            .min(self.state.places.len().saturating_sub(1));
        let row_top = if cursor < split {
            cursor as f32 * 38.0
        } else {
            split as f32 * 38.0 + 14.0 + 26.0 + (cursor - split) as f32 * 38.0
        };
        let row_bottom = row_top + 38.0;
        if row_top < self.state.rail_scroll {
            self.state.rail_scroll = row_top;
        } else if row_bottom > self.state.rail_scroll + area.h {
            self.state.rail_scroll = row_bottom - area.h;
        }
        self.state.rail_scroll = self
            .state
            .rail_scroll
            .clamp(0.0, self.layout.rail_max_scroll());
    }

    fn move_rail_cursor(&mut self, delta: isize) {
        if self.state.places.is_empty() {
            return;
        }
        let max = self.state.places.len() as isize - 1;
        let next = (self.state.rail_cursor as isize + delta).clamp(0, max) as usize;
        self.state.rail_cursor = next;
        self.ensure_rail_cursor_visible();
        self.mark_dirty();
    }

    // -----------------------------------------------------------------
    // Scan messages
    // -----------------------------------------------------------------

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
        // Scan worker batches.
        self.scans.begin_drain();
        let mut received = 0usize;
        while let Some(message) = self.scans.try_recv() {
            received += 1;
            self.handle_scan_message(event_loop, message);
        }
        if received > 0 {
            self.mark_dirty();
        }
    }

    fn handle_scan_message(&mut self, event_loop: &dyn ActiveEventLoop, message: ScanMessage) {
        match message {
            ScanMessage::DirMeta { generation, meta } => {
                if generation != self.state.dir.generation {
                    return;
                }
                self.state.dir.dir_meta = meta;
                self.frame_dirty = true;
            }
            ScanMessage::Batch {
                generation,
                entries,
            } => {
                if generation != self.state.dir.generation {
                    return;
                }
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
                self.state.dir.entries.extend(entries);
                if let Some(pending) = self.state.dir.pending_select.clone()
                    && let Some(index) = self
                        .state
                        .dir
                        .entries
                        .iter()
                        .position(|e| e.name == pending)
                {
                    self.state.dir.selected = Some(pending);
                    self.state.dir.selected_index = Some(index);
                    self.state.dir.pending_select = None;
                }
                self.state.dir.resolve_selection();
                let visible = self.layout.visible_rows.max(1);
                if self.state.dir.selected_index.is_some() {
                    self.state.dir.reveal_selection(visible);
                }
                self.frame_dirty = true;
            }
            ScanMessage::Complete {
                generation,
                outcome,
            } => {
                if generation != self.state.dir.generation {
                    return;
                }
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
                let visible = self.layout.visible_rows.max(1);
                self.state.dir.clamp_scroll(visible);
                if self.state.dir.selected_index.is_some() {
                    self.state.dir.reveal_selection(visible);
                }
                self.frame_dirty = true;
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
                self.state.drag_pending = None;
            }
            ElementState::Pressed => {
                self.pointer_down = true;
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
                self.dispatch_click(event_loop, target, x, y, is_double, now);
            }
        }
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
        match target {
            Some(Target::Back) => self.go_back(),
            Some(Target::Up) => self.go_up(),
            Some(Target::Refresh) => self.refresh_all(),
            Some(Target::RailToggle) => self.toggle_rail(),
            Some(Target::InspectorToggle) => self.toggle_inspector(),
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
            Some(Target::Row(index)) => {
                self.state.transient = None;
                self.state.focus = FocusRegion::List;
                if index < self.state.dir.entries.len() {
                    self.state.dir.select_index(Some(index));
                    let kind = self.state.dir.entries[index].kind;
                    let name = self.state.dir.entries[index].name.clone();
                    if is_double && kind == EntryKind::Directory {
                        self.state.drag_pending = None;
                        let path = self.state.dir.path.join(name);
                        self.navigate_to(path, true, true);
                    } else if is_double {
                        self.state.drag_pending = None;
                        self.state.set_transient(
                            "Only folders open in this read-only foundation",
                            Duration::from_secs(3),
                            now,
                        );
                        self.mark_dirty();
                    } else {
                        self.state.drag_pending = Some(PendingDrag {
                            name,
                            start: (x, y),
                        });
                        self.mark_dirty();
                    }
                }
            }
            Some(Target::ScrollbarTrack) => {
                self.scroll_drag = true;
                self.scroll_to_pointer(y);
            }
            Some(Target::CloseOverlays) => self.close_overlays(),
            None => {
                if !self.layout.rail_overlay && !self.layout.inspector_overlay {
                    if self.layout.content.contains(x, y) {
                        self.state.focus = FocusRegion::List;
                        self.mark_dirty();
                    } else if self.layout.rail.is_some_and(|r| r.contains(x, y)) {
                        self.state.focus = FocusRegion::Rail;
                        self.mark_dirty();
                    }
                }
            }
        }
        let _ = event_loop;
    }

    fn scroll_to_pointer(&mut self, y: f32) {
        let Some(track) = self.layout.scrollbar_track else {
            return;
        };
        let n = self.state.dir.entries.len();
        let visible = self.layout.visible_rows.max(1);
        if n <= visible {
            return;
        }
        let ratio = ((y - track.y) / track.h.max(1.0)).clamp(0.0, 1.0);
        let max_first = n - visible;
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
        if dy == 0.0 {
            return;
        }
        let (px, py) = self.state.pointer;
        if let Some(area) = self.layout.rail_area
            && !self.layout.rail_overlay
            && area.contains(px, py)
        {
            let step = if dy < 0.0 { -38.0 } else { 38.0 };
            self.state.rail_scroll =
                (self.state.rail_scroll + step).clamp(0.0, self.layout.rail_max_scroll());
            self.mark_dirty();
            return;
        }
        self.scroll_accum += -dy * 3.0;
        let whole = self.scroll_accum.trunc();
        if whole.abs() >= 1.0 {
            self.scroll_accum -= whole;
            let visible = self.layout.visible_rows.max(1);
            scroll_rows(&mut self.state.dir, whole as isize, visible);
            self.mark_dirty();
        }
    }

    fn handle_key(&mut self, event_loop: &dyn ActiveEventLoop, event: KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        let mods = self.modifiers;
        let ctrl = mods.control_key();
        let alt = mods.alt_key();
        let shift = mods.shift_key();
        let repeat = event.repeat;
        let visible_rows = self.layout.visible_rows.max(1);
        let rail_focus = self.state.focus == FocusRegion::Rail && self.focusable_rail();
        match &event.logical_key {
            Key::Named(NamedKey::ArrowDown) => {
                if rail_focus {
                    self.move_rail_cursor(1);
                } else {
                    move_selection(&mut self.state.dir, 1, visible_rows);
                    self.mark_dirty();
                }
            }
            Key::Named(NamedKey::ArrowUp) => {
                if alt && !repeat {
                    self.go_up();
                } else if rail_focus {
                    self.move_rail_cursor(-1);
                } else {
                    move_selection(&mut self.state.dir, -1, visible_rows);
                    self.mark_dirty();
                }
            }
            Key::Named(NamedKey::PageDown) if !rail_focus => {
                let step = (visible_rows.saturating_sub(1)).max(1) as isize;
                move_selection(&mut self.state.dir, step, visible_rows);
                self.mark_dirty();
            }
            Key::Named(NamedKey::PageUp) if !rail_focus => {
                let step = (visible_rows.saturating_sub(1)).max(1) as isize;
                move_selection(&mut self.state.dir, -step, visible_rows);
                self.mark_dirty();
            }
            Key::Named(NamedKey::Home) => {
                if rail_focus {
                    self.state.rail_cursor = 0;
                    self.ensure_rail_cursor_visible();
                    self.mark_dirty();
                } else if !self.state.dir.entries.is_empty() {
                    self.state.dir.select_index(Some(0));
                    self.state.dir.reveal_selection(visible_rows);
                    self.mark_dirty();
                }
            }
            Key::Named(NamedKey::End) => {
                if rail_focus {
                    self.state.rail_cursor = self.state.places.len().saturating_sub(1);
                    self.ensure_rail_cursor_visible();
                    self.mark_dirty();
                } else if !self.state.dir.entries.is_empty() {
                    self.state
                        .dir
                        .select_index(Some(self.state.dir.entries.len() - 1));
                    self.state.dir.reveal_selection(visible_rows);
                    self.mark_dirty();
                }
            }
            Key::Named(NamedKey::Enter) if !repeat => {
                if rail_focus {
                    let index = self.state.rail_cursor;
                    self.activate_place(index, false);
                } else {
                    self.activate_selected();
                }
            }
            Key::Named(NamedKey::Backspace) if !ctrl && !alt && !repeat => self.go_up(),
            Key::Named(NamedKey::ArrowLeft) if alt && !repeat => self.go_back(),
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
            Key::Named(NamedKey::Tab) if !repeat => self.cycle_focus(shift),
            Key::Named(NamedKey::F5) if !repeat => self.refresh_all(),
            Key::Character(text) if ctrl && !repeat => {
                for ch in text.chars() {
                    match ch.to_ascii_lowercase() {
                        'c' => self.copy_selected(event_loop),
                        'i' => self.toggle_inspector(),
                        'b' => self.toggle_rail(),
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

    fn copy_selected(&mut self, event_loop: &dyn ActiveEventLoop) {
        let Some(entry) = self.state.dir.selected_entry() else {
            return;
        };
        let path = entry.path_in(&self.state.dir.path);
        let name = entry.display_name();
        match event_loop.set_clipboard(send_data_for_paths(vec![path])) {
            Ok(()) => self.state.set_transient(
                format!("Copied path of {name}"),
                Duration::from_secs(2),
                Instant::now(),
            ),
            Err(err) => self.state.set_transient(
                format!("Clipboard unavailable: {err}"),
                Duration::from_secs(3),
                Instant::now(),
            ),
        }
        self.mark_dirty();
    }

    fn start_outgoing_drag(&mut self, event_loop: &dyn ActiveEventLoop, name: &OsStr) {
        let Some(window) = &self.window else {
            return;
        };
        let path = self.state.dir.path.join(name);
        let display = crate::fs::sanitize_os_str(name);
        let send_data = send_data_for_paths(vec![path]);
        match event_loop.start_drag(window.window.id(), send_data, &[DndAction::Copy], None) {
            Ok(id) => {
                self.outgoing_drag = Some((id, name.to_os_string()));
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
        // Clipboard diagnostic probe.
        if self.clipboard_probe_serial == Some(serial) {
            let hint = value.type_().hint();
            let output = match hint {
                Some(TypeHint::UriList) => match value.try_as_uris() {
                    Ok(uris) => format!(
                        "CLIPBOARD type=uri-list count={} uris={:?}",
                        uris.len(),
                        uris
                    ),
                    Err(err) => format!("CLIPBOARD error reading uri-list: {err}"),
                },
                Some(TypeHint::Plaintext) => match value.try_as_string() {
                    Ok(text) => format!("CLIPBOARD type=plaintext value={text:?}"),
                    Err(err) => format!("CLIPBOARD error reading plaintext: {err}"),
                },
                other => format!("CLIPBOARD unexpected type {other:?}"),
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
        let paths: Vec<PathBuf> = match hint {
            Some(TypeHint::UriList) => match value.try_as_uris() {
                Ok(uris) => uris.iter().filter_map(|u| path_from_file_uri(u)).collect(),
                Err(_) => Vec::new(),
            },
            Some(TypeHint::Plaintext) => match value.try_as_string() {
                Ok(text) => parse_plain_paths(&text),
                Err(_) => Vec::new(),
            },
            _ => Vec::new(),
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
        self.dnd_active_id = None;
        self.dnd_fetch = None;
        self.state.dnd_hover = false;
        let Some(path) = paths.into_iter().next() else {
            self.state.set_transient(
                "Drop ignored: no local file path in the dragged data",
                Duration::from_secs(3),
                Instant::now(),
            );
            self.mark_dirty();
            return;
        };
        if !path.is_absolute() {
            return;
        }
        let display = crate::fs::sanitize_os_str(path.as_os_str());
        self.state.set_transient(
            format!("Opened dropped location {display} (read-only)"),
            Duration::from_secs(3),
            Instant::now(),
        );
        self.navigate_to(path.clone(), true, true);
        self.pending_drop_path = Some(path);
        self.mark_dirty();
    }

    fn clear_dnd(&mut self, id: DataTransferId) {
        if self.dnd_active_id == Some(id) {
            self.dnd_active_id = None;
            self.dnd_fetch = None;
            self.dnd_paths = None;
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
        _event_loop: &dyn ActiveEventLoop,
        request: accesskit::ActionRequest,
    ) {
        if request.action != Action::Click {
            return;
        }
        let id = request.target_node.0;
        match request.target_node {
            BACK => self.go_back(),
            UP => self.go_up(),
            REFRESH => self.refresh_all(),
            RAIL_TOGGLE => self.toggle_rail(),
            INSPECTOR_TOGGLE => self.toggle_inspector(),
            RAIL_COLLAPSE => self.collapse_rail(),
            INSPECTOR_COLLAPSE => self.collapse_inspector(),
            _ if (CRUMB_BASE..CRUMB_BASE + 1000).contains(&id) => {
                let index = (id - CRUMB_BASE) as usize;
                if let Some(crumb) = self.layout.crumbs.get(index) {
                    let path = crumb.path.clone();
                    if path != self.state.dir.path {
                        self.navigate_to(path, true, true);
                    }
                }
            }
            _ if (RAIL_ITEM_BASE..RAIL_ITEM_BASE + 1000).contains(&id) => {
                let index = (id - RAIL_ITEM_BASE) as usize;
                self.activate_place(index, false);
            }
            _ if (crate::platform::a11y::LIST_ITEM_BASE
                ..crate::platform::a11y::LIST_ITEM_BASE + 5_000_000)
                .contains(&id) =>
            {
                let index = (id - crate::platform::a11y::LIST_ITEM_BASE) as usize;
                if index < self.state.dir.entries.len() {
                    self.state.focus = FocusRegion::List;
                    self.state.dir.select_index(Some(index));
                    self.state
                        .dir
                        .reveal_selection(self.layout.visible_rows.max(1));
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
        let Some(renderer) = &mut self.renderer else {
            return;
        };
        // Apply requested setup to the model before building the capture scene.
        if let Some(index) = capture.select_index
            && index < self.state.dir.entries.len()
        {
            self.state.dir.select_index(Some(index));
            self.state
                .dir
                .reveal_selection(self.layout.visible_rows.max(1));
        }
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
        let frame = build_frame(&self.state, &mut self.text, viewport);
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
                            "CAPTURE ok path={} logical={}x{} scale={} pixels={}x{} theme={} adapter=\"{}\" entries={}",
                            capture.path.display(),
                            capture.width,
                            capture.height,
                            capture.scale,
                            pixel_w,
                            pixel_h,
                            self.state.theme.label(),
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
        if !self.frame_dirty {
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
                if let Some(window) = &self.window {
                    window.window.request_redraw();
                }
            }
            RenderOutcome::Skipped => {}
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
            scroll_rows(
                &mut self.state.dir,
                if forward { page } else { -page },
                self.layout.visible_rows.max(1),
            );
            self.frame_dirty = true;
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
                    .with_name("zet-files", "zet-files")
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
        self.frame_dirty = true;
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
            WindowEvent::CloseRequested => event_loop.exit(),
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
                self.frame_dirty = true;
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.state.scale = scale_factor as f32;
                let size = window.window.surface_size();
                self.state.viewport = (
                    (size.width as f32 / self.state.scale).max(1.0),
                    (size.height as f32 / self.state.scale).max(1.0),
                );
                self.frame_dirty = true;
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
                if let Some((drag_id, _name)) = &self.outgoing_drag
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
        if self.state.expire_transient(now) {
            self.frame_dirty = true;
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
        while self.frame_dirty && !self.capture_done && passes < 3 {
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
        "path={} status={} entries={} selected={:?} theme={}",
        display_path(&state.dir.path, Some(&state.home)),
        status,
        state.dir.entries.len(),
        state.dir.selected_index,
        theme_label
    )
}
