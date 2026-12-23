//! Accessibility through AccessKit's Unix AT-SPI adapter.
//!
//! The accessibility tree mirrors the visible Signature shell: navigation
//! buttons, breadcrumbs/path editor, places rail, the virtualized visible rows
//! of the list or grid, inspector metadata, context menu and status bar.
//! Row nodes encode the directory's content revision so an action queued for
//! an older listing/filter/sort is rejected instead of selecting a different
//! entry.

use std::os::unix::ffi::OsStrExt;
use std::sync::{Arc, Mutex};

use accesskit::{
    Action, ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, Node, NodeId,
    Rect as AkRect, Role, Toggled, TreeId, TreeInfo, TreeUpdate,
};
use accesskit_unix::Adapter;
use winit::event_loop::EventLoopProxy;

use crate::commands;
use crate::fs::{
    Entry, EntryKind, display_path, format_modified, format_permissions, format_size_detail,
};
use crate::preview::PreviewData;
use crate::state::{
    AppState, DialogKind, DirStatus, FocusRegion, PaneSide, ViewMode, active_place_index,
};
use crate::ui::Layout;

pub const ROOT: NodeId = NodeId(1);
pub const TOPBAR: NodeId = NodeId(2);
pub const BACK: NodeId = NodeId(3);
pub const UP: NodeId = NodeId(4);
pub const REFRESH: NodeId = NodeId(5);
pub const RAIL_TOGGLE: NodeId = NodeId(6);
pub const INSPECTOR_TOGGLE: NodeId = NodeId(7);
pub const FORWARD: NodeId = NodeId(8);
pub const VIEW_LIST: NodeId = NodeId(9);
pub const VIEW_GRID: NodeId = NodeId(10);
pub const HIDDEN_TOGGLE: NodeId = NodeId(11);
pub const EDIT_PATH: NodeId = NodeId(12);
pub const PATH_EDIT: NodeId = NodeId(13);
/// Shared token space for revision-aware crumb/menu node ids.
pub const A11Y_TOKEN_SLOTS: u64 = 1 << 32;
pub const CRUMB_BASE: u64 = 1 << 61;
pub const CRUMB_SLOTS: u64 = 256;
pub const RAIL: NodeId = NodeId(200);
pub const RAIL_COLLAPSE: NodeId = NodeId(201);
pub const RAIL_ITEM_BASE: u64 = 1000;
pub const RAIL_ITEM_SLOTS: u64 = 512;
pub const MENU_ITEM_BASE: u64 = 1 << 60;
pub const MENU_ITEM_SLOTS: u64 = 512;
pub const LIST: NodeId = NodeId(300);
pub const LIST_STATE: NodeId = NodeId(301);
pub const INSPECTOR: NodeId = NodeId(400);
pub const INSPECTOR_COLLAPSE: NodeId = NodeId(401);
pub const INSPECTOR_LABEL_BASE: u64 = 410;
pub const STATUS: NodeId = NodeId(500);
pub const TOAST: NodeId = NodeId(510);
pub const MENU: NodeId = NodeId(600);
pub const OPS_TOGGLE: NodeId = NodeId(14);
pub const OPS_PANEL: NodeId = NodeId(700);
pub const OPS_CLOSE: NodeId = NodeId(701);
pub const OPS_CANCEL_BASE: u64 = 7000;
pub const OPS_CANCEL_SLOTS: u64 = 128;
pub const DIALOG: NodeId = NodeId(800);
pub const DIALOG_FIELD: NodeId = NodeId(801);
pub const DIALOG_APPLY_ALL: NodeId = NodeId(802);
pub const DIALOG_BUTTON_BASE: u64 = 8000;
pub const DIALOG_BUTTON_SLOTS: u64 = 16;
pub const SEARCH_TOGGLE: NodeId = NodeId(15);
pub const TAB_NEW: NodeId = NodeId(16);
pub const SEARCH_FIELD: NodeId = NodeId(18);
pub const TABBAR: NodeId = NodeId(900);
pub const OPENWITH_DIALOG: NodeId = NodeId(850);
pub const OPENWITH_CLOSE: NodeId = NodeId(8302);
pub const OPENWITH_BUTTON_BASE: u64 = 8200;
pub const PROPERTIES_DIALOG: NodeId = NodeId(851);
pub const PROPERTIES_CLOSE: NodeId = NodeId(8300);
pub const ARCHIVE_DIALOG: NodeId = NodeId(852);
pub const ARCHIVE_CLOSE: NodeId = NodeId(8301);
pub const ARCHIVE_BUTTON_BASE: u64 = 8400;
pub const UI_COLLECTION_BASE: u64 = 1 << 59;
pub const UI_COLLECTION_STRIDE: u64 = 1 << 42;
pub const UI_TOKEN_SLOTS: u64 = 1 << 20;
pub const TAB_BASE: u64 = UI_COLLECTION_BASE;
pub const TAB_CLOSE_BASE: u64 = UI_COLLECTION_BASE + UI_COLLECTION_STRIDE;
pub const TAB_SLOTS: u64 = 64;
pub const TAB_CLOSE_SLOTS: u64 = 64;
pub const BOOKMARK_BASE: u64 = UI_COLLECTION_BASE + 2 * UI_COLLECTION_STRIDE;
pub const BOOKMARK_SLOTS: u64 = 128;
pub const RECENT_BASE: u64 = UI_COLLECTION_BASE + 3 * UI_COLLECTION_STRIDE;
pub const RECENT_SLOTS: u64 = 32;
pub const DEVICE_BASE: u64 = UI_COLLECTION_BASE + 4 * UI_COLLECTION_STRIDE;
pub const DEVICE_SLOTS: u64 = 64;
pub const OPENWITH_ITEM_BASE: u64 = UI_COLLECTION_BASE + 5 * UI_COLLECTION_STRIDE;
pub const OPENWITH_SLOTS: u64 = 128;
pub const ARCHIVE_ITEM_BASE: u64 = UI_COLLECTION_BASE + 6 * UI_COLLECTION_STRIDE;
pub const ARCHIVE_SLOTS: u64 = 4096;
pub const NAVIGATOR_ITEM_BASE: u64 = UI_COLLECTION_BASE + 7 * UI_COLLECTION_STRIDE;
pub const NAVIGATOR_SLOTS: u64 = 512;
pub const PALETTE_ITEM_BASE: u64 = UI_COLLECTION_BASE + 8 * UI_COLLECTION_STRIDE;
pub const PALETTE_SLOTS: u64 = 256;
pub const INACTIVE_ITEM_BASE: u64 = UI_COLLECTION_BASE + 9 * UI_COLLECTION_STRIDE;
pub const INACTIVE_SLOTS: u64 = 1024;
pub const COMMANDER_GROUP: NodeId = NodeId(860);
pub const COMMANDER_LEFT: NodeId = NodeId(861);
pub const COMMANDER_RIGHT: NodeId = NodeId(862);
pub const COMMANDER_DIVIDER: NodeId = NodeId(863);
pub const COMMANDER_COPY_OTHER: NodeId = NodeId(864);
pub const COMMANDER_MOVE_OTHER: NodeId = NodeId(865);
pub const LENS_PANEL: NodeId = NodeId(870);
pub const LENS_CLOSE: NodeId = NodeId(871);
pub const LENS_ZOOM_IN: NodeId = NodeId(872);
pub const LENS_ZOOM_OUT: NodeId = NodeId(873);
pub const LENS_PAGE_PREV: NodeId = NodeId(874);
pub const LENS_PAGE_NEXT: NodeId = NodeId(875);
pub const NAVIGATOR_PANEL: NodeId = NodeId(880);
pub const NAVIGATOR_CLOSE: NodeId = NodeId(881);
pub const NAVIGATOR_FIELD: NodeId = NodeId(882);
pub const NAVIGATOR_ROOT_FIELD: NodeId = NodeId(883);
pub const NAVIGATOR_MODE: NodeId = NodeId(884);
pub const NAVIGATOR_HIDDEN: NodeId = NodeId(885);
pub const POWER_PANEL: NodeId = NodeId(895);
pub const POWER_ACTION_BASE: u64 = 1 << 57;
pub const POWER_ACTION_SLOTS: u64 = 256;
pub const POWER_FIELD_BASE: u64 = (1 << 57) + 1024;
pub const POWER_FIELD_SLOTS: u64 = 128;
pub const POWER_ROW_BASE: u64 = (1 << 57) + 2048;
pub const POWER_ROW_SLOTS: u64 = 512;
pub const POWER_TILE_BASE: u64 = (1 << 57) + 4096;
pub const POWER_TILE_SLOTS: u64 = 512;
pub const POWER_RAIL_BASE: u64 = (1 << 57) + 8192;
pub const POWER_RAIL_SLOTS: u64 = 256;
pub const PALETTE_PANEL: NodeId = NodeId(890);
pub const PALETTE_CLOSE: NodeId = NodeId(891);
pub const PALETTE_FIELD: NodeId = NodeId(892);

/// Base and strides for generation + content-revision encoded item nodes.
///
/// A node id is
/// `LIST_ITEM_BASE + ((generation % GEN_SLOTS * CONTENT_SLOTS + revision % CONTENT_SLOTS) * POSITION_SLOTS + pos)`.
/// Encoding both the navigation generation and the directory content revision
/// rejects actions queued for an earlier directory (even when the new
/// directory's local revision starts at 1) as well as stale filter/sort/scan
/// revisions. Position covers a million visible entries, comfortably above
/// the 100k target.
pub const LIST_ITEM_BASE: u64 = 1_000_000_000_000;
pub const POSITION_SLOTS: u64 = 1_000_000;
pub const CONTENT_SLOTS: u64 = 1 << 20;
pub const GENERATION_SLOTS: u64 = 1 << 16;

fn mix64(mut value: u64) -> u64 {
    value ^= value >> 30;
    value = value.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value ^= value >> 27;
    value = value.wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

fn token_from_parts(parts: &[u64]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &part in parts {
        hash ^= mix64(part);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        hash ^= hash >> 29;
    }
    hash & (A11Y_TOKEN_SLOTS - 1)
}

fn menu_token(state: &AppState, revision: u64) -> u64 {
    token_from_parts(&[
        0x6d65_6e75,
        revision,
        state.dir.generation,
        state.dir.content_revision,
    ])
}

fn crumb_token(state: &AppState, layout: &Layout) -> u64 {
    let mut crumb_hash = 0xcbf2_9ce4_8422_2325u64;
    for crumb in &layout.crumbs {
        for &byte in crumb.path.as_os_str().as_bytes() {
            crumb_hash ^= byte as u64;
            crumb_hash = crumb_hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        crumb_hash ^= 0xff;
        crumb_hash = crumb_hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    token_from_parts(&[
        0x6372_756d_6273,
        state.dir.generation,
        layout.crumbs.len() as u64,
        crumb_hash,
    ])
}

pub fn crumb_node(state: &AppState, layout: &Layout, index: usize) -> NodeId {
    let token = crumb_token(state, layout);
    NodeId(CRUMB_BASE + token.saturating_mul(CRUMB_SLOTS) + index as u64)
}

pub fn rail_item_node(index: usize) -> NodeId {
    NodeId(RAIL_ITEM_BASE + index as u64)
}

pub fn menu_item_node(state: &AppState, index: usize) -> NodeId {
    let revision = state.menu.as_ref().map(|menu| menu.revision).unwrap_or(0);
    let token = menu_token(state, revision);
    NodeId(MENU_ITEM_BASE + token.saturating_mul(MENU_ITEM_SLOTS) + index as u64)
}

fn ui_token(state: &AppState, kind: u64, extra: &[u64]) -> u64 {
    let mut parts = vec![kind, state.ui_revision];
    parts.extend_from_slice(extra);
    token_from_parts(&parts) & (UI_TOKEN_SLOTS - 1)
}

fn collection_node(base: u64, token: u64, slots: u64, index: usize) -> NodeId {
    NodeId(base + token.saturating_mul(slots) + index as u64)
}

fn resolve_collection(id: NodeId, base: u64, slots: u64, token: u64, len: usize) -> Option<usize> {
    let offset = id.0.checked_sub(base)?;
    if offset >= UI_TOKEN_SLOTS.saturating_mul(slots) {
        return None;
    }
    let got_token = offset / slots;
    let index = (offset % slots) as usize;
    (got_token == token && index < len).then_some(index)
}

pub fn tab_node(state: &AppState, index: usize) -> NodeId {
    let token = ui_token(
        state,
        0x74616273,
        &[state.tabs.len() as u64, state.active_tab as u64],
    );
    collection_node(TAB_BASE, token, TAB_SLOTS, index)
}

pub fn resolve_tab_action(state: &AppState, id: NodeId) -> Option<usize> {
    let token = ui_token(
        state,
        0x74616273,
        &[state.tabs.len() as u64, state.active_tab as u64],
    );
    resolve_collection(id, TAB_BASE, TAB_SLOTS, token, state.tabs.len())
}

pub fn tab_close_node(state: &AppState, index: usize) -> NodeId {
    let token = ui_token(
        state,
        0x74616263,
        &[state.tabs.len() as u64, state.active_tab as u64],
    );
    collection_node(TAB_CLOSE_BASE, token, TAB_CLOSE_SLOTS, index)
}

pub fn resolve_tab_close_action(state: &AppState, id: NodeId) -> Option<usize> {
    let token = ui_token(
        state,
        0x74616263,
        &[state.tabs.len() as u64, state.active_tab as u64],
    );
    resolve_collection(id, TAB_CLOSE_BASE, TAB_CLOSE_SLOTS, token, state.tabs.len())
}

pub fn bookmark_node(state: &AppState, index: usize) -> NodeId {
    let token = ui_token(state, 0x626d6172, &[state.bookmarks.len() as u64]);
    collection_node(BOOKMARK_BASE, token, BOOKMARK_SLOTS, index)
}

pub fn resolve_bookmark_action(state: &AppState, id: NodeId) -> Option<usize> {
    let token = ui_token(state, 0x626d6172, &[state.bookmarks.len() as u64]);
    resolve_collection(
        id,
        BOOKMARK_BASE,
        BOOKMARK_SLOTS,
        token,
        state.bookmarks.len(),
    )
}

pub fn recent_node(state: &AppState, index: usize) -> NodeId {
    let len = state.recent.len().min(crate::state::RECENT_RAIL_LIMIT);
    let token = ui_token(state, 0x7265636e, &[len as u64]);
    collection_node(RECENT_BASE, token, RECENT_SLOTS, index)
}

pub fn resolve_recent_action(state: &AppState, id: NodeId) -> Option<usize> {
    let len = state.recent.len().min(crate::state::RECENT_RAIL_LIMIT);
    let token = ui_token(state, 0x7265636e, &[len as u64]);
    resolve_collection(id, RECENT_BASE, RECENT_SLOTS, token, len)
}

pub fn device_node(state: &AppState, index: usize) -> NodeId {
    let len = state
        .devices
        .devices
        .len()
        .min(crate::state::DEVICE_RAIL_LIMIT);
    let token = ui_token(state, 0x64657669, &[len as u64]);
    collection_node(DEVICE_BASE, token, DEVICE_SLOTS, index)
}

pub fn resolve_device_action(state: &AppState, id: NodeId) -> Option<usize> {
    let len = state
        .devices
        .devices
        .len()
        .min(crate::state::DEVICE_RAIL_LIMIT);
    let token = ui_token(state, 0x64657669, &[len as u64]);
    resolve_collection(id, DEVICE_BASE, DEVICE_SLOTS, token, len)
}

pub fn openwith_item_node(state: &AppState, index: usize) -> NodeId {
    let Some(ow) = state.open_with.as_ref() else {
        return NodeId(0);
    };
    let token = ui_token(state, 0x6f776974, &[ow.request_id, ow.apps.len() as u64]);
    collection_node(OPENWITH_ITEM_BASE, token, OPENWITH_SLOTS, index)
}

pub fn resolve_openwith_action(state: &AppState, id: NodeId) -> Option<usize> {
    let ow = state.open_with.as_ref()?;
    let token = ui_token(state, 0x6f776974, &[ow.request_id, ow.apps.len() as u64]);
    resolve_collection(id, OPENWITH_ITEM_BASE, OPENWITH_SLOTS, token, ow.apps.len())
}

pub fn archive_item_node(state: &AppState, index: usize) -> NodeId {
    let Some(archive) = state.archive_browser.as_ref() else {
        return NodeId(0);
    };
    let token = ui_token(
        state,
        0x61726368,
        &[archive.request_id, archive.entries.len() as u64],
    );
    collection_node(ARCHIVE_ITEM_BASE, token, ARCHIVE_SLOTS, index)
}

pub fn resolve_archive_action(state: &AppState, id: NodeId) -> Option<usize> {
    let archive = state.archive_browser.as_ref()?;
    let token = ui_token(
        state,
        0x61726368,
        &[archive.request_id, archive.entries.len() as u64],
    );
    resolve_collection(
        id,
        ARCHIVE_ITEM_BASE,
        ARCHIVE_SLOTS,
        token,
        archive.entries.len(),
    )
}

fn navigator_token(state: &AppState, len: usize) -> u64 {
    let request_id = state.navigator.as_ref().map(|n| n.request_id).unwrap_or(0);
    ui_token(state, 0x6e617669, &[request_id, len as u64])
}

pub fn navigator_item_node(state: &AppState, index: usize) -> NodeId {
    let len = state
        .navigator
        .as_ref()
        .map(|n| n.results.len())
        .unwrap_or(0);
    collection_node(
        NAVIGATOR_ITEM_BASE,
        navigator_token(state, len),
        NAVIGATOR_SLOTS,
        index,
    )
}

pub fn resolve_navigator_action(state: &AppState, id: NodeId) -> Option<usize> {
    let nav = state.navigator.as_ref()?;
    resolve_collection(
        id,
        NAVIGATOR_ITEM_BASE,
        NAVIGATOR_SLOTS,
        navigator_token(state, nav.results.len()),
        nav.results.len(),
    )
}

fn palette_token(state: &AppState, query: &str, list: &[commands::PaletteCommand]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in query.as_bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut signature = 0x9e37_79b9_7f4a_7c15u64;
    for command in list {
        let id = command.id as u64;
        signature ^= id ^ (u64::from(command.enabled) << 32);
        signature = signature.wrapping_mul(0x0000_0100_0000_01b3);
    }
    ui_token(state, 0x70616c74, &[hash, list.len() as u64, signature])
}

pub fn palette_item_node(state: &AppState, index: usize) -> NodeId {
    let query = state
        .palette
        .as_ref()
        .map(|p| p.query.as_str())
        .unwrap_or("");
    let list = commands::filter_commands(state, query);
    collection_node(
        PALETTE_ITEM_BASE,
        palette_token(state, query, &list),
        PALETTE_SLOTS,
        index,
    )
}

pub fn resolve_palette_action(state: &AppState, id: NodeId) -> Option<usize> {
    let palette = state.palette.as_ref()?;
    let list = commands::filter_commands(state, &palette.query);
    resolve_collection(
        id,
        PALETTE_ITEM_BASE,
        PALETTE_SLOTS,
        palette_token(state, &palette.query, &list),
        list.len(),
    )
}

fn inactive_token(state: &AppState) -> u64 {
    let dir = &state.commander.inactive.dir;
    let token = (dir.generation % GENERATION_SLOTS) * CONTENT_SLOTS
        + (dir.content_revision % CONTENT_SLOTS);
    mix64(token) & (UI_TOKEN_SLOTS - 1)
}

pub fn inactive_item_node(state: &AppState, pos: usize) -> NodeId {
    collection_node(
        INACTIVE_ITEM_BASE,
        inactive_token(state),
        INACTIVE_SLOTS,
        pos,
    )
}

pub fn resolve_inactive_action(state: &AppState, id: NodeId) -> Option<usize> {
    if !state.commander.enabled {
        return None;
    }
    resolve_collection(
        id,
        INACTIVE_ITEM_BASE,
        INACTIVE_SLOTS,
        inactive_token(state),
        state.commander.inactive.dir.visible_len(),
    )
}

pub fn ops_cancel_node(index: usize) -> NodeId {
    NodeId(OPS_CANCEL_BASE + index as u64)
}

pub fn dialog_button_node(index: usize) -> NodeId {
    NodeId(DIALOG_BUTTON_BASE + index as u64)
}

/// Generation- and revision-encoded row node for a visible position.
pub fn row_node(generation: u64, content_revision: u64, pos: usize) -> NodeId {
    let token =
        (generation % GENERATION_SLOTS) * CONTENT_SLOTS + (content_revision % CONTENT_SLOTS);
    NodeId(LIST_ITEM_BASE + token * POSITION_SLOTS + pos as u64)
}

/// Resolve a row action against the current directory. Returns `None` when
/// the encoded generation/content revision is stale or the position is out of
/// range.
pub fn resolve_row_action(state: &AppState, id: NodeId) -> Option<usize> {
    let offset = id.0.checked_sub(LIST_ITEM_BASE)?;
    let token = offset / POSITION_SLOTS;
    let pos = (offset % POSITION_SLOTS) as usize;
    let generation = token / CONTENT_SLOTS;
    let revision = token % CONTENT_SLOTS;
    if generation != state.dir.generation % GENERATION_SLOTS
        || revision != state.dir.content_revision % CONTENT_SLOTS
    {
        return None;
    }
    (pos < state.dir.visible_len()).then_some(pos)
}

/// Resolve a context-menu item action against the currently open menu,
/// rejecting stale actions from an earlier menu open or content revision.
pub fn resolve_menu_action(state: &AppState, id: NodeId) -> Option<usize> {
    let offset = id.0.checked_sub(MENU_ITEM_BASE)?;
    if offset >= A11Y_TOKEN_SLOTS.saturating_mul(MENU_ITEM_SLOTS) {
        return None;
    }
    let token = offset / MENU_ITEM_SLOTS;
    let index = (offset % MENU_ITEM_SLOTS) as usize;
    let menu = state.menu.as_ref()?;
    if token != menu_token(state, menu.revision) || index >= menu.items.len() {
        return None;
    }
    Some(index)
}

/// Resolve a breadcrumb action against the current generation, crumb set and
/// layout; stale breadcrumb nodes from earlier directories/resizes are
/// rejected instead of navigating to a different location.
pub fn resolve_crumb_action(state: &AppState, layout: &Layout, id: NodeId) -> Option<usize> {
    let offset = id.0.checked_sub(CRUMB_BASE)?;
    if offset >= A11Y_TOKEN_SLOTS.saturating_mul(CRUMB_SLOTS) {
        return None;
    }
    let token = offset / CRUMB_SLOTS;
    let index = (offset % CRUMB_SLOTS) as usize;
    if index >= layout.crumbs.len() || token != crumb_token(state, layout) {
        return None;
    }
    Some(index)
}

pub fn inspector_label_node(index: usize) -> NodeId {
    NodeId(INSPECTOR_LABEL_BASE + index as u64)
}

#[derive(Debug)]
pub enum A11yEvent {
    RequestInitialTree,
    Action(ActionRequest),
    Deactivated,
}

struct ActivationSink {
    queue: Arc<Mutex<Vec<A11yEvent>>>,
    proxy: EventLoopProxy,
}

impl ActivationHandler for ActivationSink {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        if let Ok(mut queue) = self.queue.lock() {
            queue.push(A11yEvent::RequestInitialTree);
        }
        self.proxy.wake_up();
        None
    }
}

struct ActionSink {
    queue: Arc<Mutex<Vec<A11yEvent>>>,
    proxy: EventLoopProxy,
}

impl ActionHandler for ActionSink {
    fn do_action(&mut self, request: ActionRequest) {
        if let Ok(mut queue) = self.queue.lock() {
            queue.push(A11yEvent::Action(request));
        }
        self.proxy.wake_up();
    }
}

struct DeactivationSink {
    queue: Arc<Mutex<Vec<A11yEvent>>>,
    proxy: EventLoopProxy,
}

impl DeactivationHandler for DeactivationSink {
    fn deactivate_accessibility(&mut self) {
        if let Ok(mut queue) = self.queue.lock() {
            queue.push(A11yEvent::Deactivated);
        }
        self.proxy.wake_up();
    }
}

pub struct A11yBridge {
    adapter: Adapter,
    queue: Arc<Mutex<Vec<A11yEvent>>>,
}

impl A11yBridge {
    pub fn new(proxy: EventLoopProxy) -> Self {
        let queue = Arc::new(Mutex::new(Vec::new()));
        let adapter = Adapter::new(
            ActivationSink {
                queue: Arc::clone(&queue),
                proxy: proxy.clone(),
            },
            ActionSink {
                queue: Arc::clone(&queue),
                proxy: proxy.clone(),
            },
            DeactivationSink {
                queue: Arc::clone(&queue),
                proxy,
            },
        );
        Self { adapter, queue }
    }

    pub fn drain(&mut self) -> Vec<A11yEvent> {
        match self.queue.lock() {
            Ok(mut queue) => std::mem::take(&mut *queue),
            Err(_) => Vec::new(),
        }
    }

    /// Push the current tree to AT-SPI if an assistive technology has
    /// accessibility enabled. No-op otherwise.
    pub fn update(&mut self, state: &AppState, layout: &Layout, focused: bool) {
        let scale = state.scale.max(0.5) as f64;
        let viewport = layout.viewport;
        self.adapter.set_root_window_bounds(
            AkRect {
                x0: 0.0,
                y0: 0.0,
                x1: viewport.0 as f64 * scale,
                y1: viewport.1 as f64 * scale,
            },
            AkRect {
                x0: 0.0,
                y0: 0.0,
                x1: viewport.0 as f64 * scale,
                y1: viewport.1 as f64 * scale,
            },
        );
        self.adapter.update_window_focus_state(focused);
        self.adapter
            .update_if_active(|| build_tree_update(state, layout));
    }

    pub fn update_focus(&mut self, state: &AppState, layout: &Layout, focused: bool) {
        self.adapter.update_window_focus_state(focused);
        let _ = (state, layout);
    }
}

fn scaled(rect: crate::scene::Rect, scale: f64) -> AkRect {
    AkRect {
        x0: rect.x as f64 * scale,
        y0: rect.y as f64 * scale,
        x1: rect.right() as f64 * scale,
        y1: rect.bottom() as f64 * scale,
    }
}

fn entry_summary(entry: &Entry) -> String {
    let size = match entry.kind {
        EntryKind::Directory | EntryKind::Symlink => "not applicable".to_string(),
        _ => match entry.meta {
            Some(meta) => format_size_detail(meta.len),
            None => "size unknown".to_string(),
        },
    };
    let modified = entry
        .meta
        .and_then(|meta| format_modified(meta.modified))
        .unwrap_or_else(|| "modified unknown".to_string());
    let perms = entry
        .meta
        .map(|meta| format_permissions(meta.mode))
        .unwrap_or_else(|| "permissions unknown".to_string());
    format!(
        "{}, {}, modified {}, permissions {}",
        entry.kind_label, size, modified, perms
    )
}

pub fn build_tree_update(state: &AppState, layout: &Layout) -> TreeUpdate {
    let scale = state.scale.max(0.5) as f64;
    let mut nodes: Vec<(NodeId, Node)> = Vec::new();
    let window_bounds = AkRect {
        x0: 0.0,
        y0: 0.0,
        x1: layout.viewport.0 as f64 * scale,
        y1: layout.viewport.1 as f64 * scale,
    };
    let folder = state
        .dir
        .path
        .file_name()
        .map(crate::fs::sanitize_os_str)
        .unwrap_or_else(|| "/".to_string());

    // ---- Top bar ----
    let mut top_children = Vec::new();
    let push_button = |nodes: &mut Vec<(NodeId, Node)>,
                       children: &mut Vec<NodeId>,
                       id: NodeId,
                       label: &str,
                       rect: crate::scene::Rect,
                       enabled: bool,
                       selected: Option<bool>| {
        let mut node = Node::new(Role::Button);
        node.set_label(label);
        node.set_bounds(scaled(rect, scale));
        if enabled {
            node.add_action(Action::Click);
        } else {
            node.set_disabled();
        }
        if let Some(selected) = selected {
            node.set_toggled(if selected {
                Toggled::True
            } else {
                Toggled::False
            });
        }
        nodes.push((id, node));
        children.push(id);
    };
    push_button(
        &mut nodes,
        &mut top_children,
        BACK,
        "Back",
        layout.back,
        !state.back.is_empty(),
        None,
    );
    push_button(
        &mut nodes,
        &mut top_children,
        FORWARD,
        "Forward",
        layout.forward,
        !state.forward.is_empty(),
        None,
    );
    push_button(
        &mut nodes,
        &mut top_children,
        UP,
        "Up",
        layout.up,
        state.dir.path.parent().is_some(),
        None,
    );
    push_button(
        &mut nodes,
        &mut top_children,
        SEARCH_TOGGLE,
        if state.search.active {
            "Close quick search"
        } else {
            "Search this folder"
        },
        layout.search_toggle,
        true,
        Some(state.search.active),
    );
    if let Some(rect) = layout.refresh {
        push_button(
            &mut nodes,
            &mut top_children,
            REFRESH,
            "Refresh folder and theme",
            rect,
            true,
            None,
        );
    }
    if let Some(rect) = layout.rail_toggle {
        let label = if state.rail_visible() {
            "Hide places rail"
        } else {
            "Show places rail"
        };
        let mut node = Node::new(Role::Button);
        node.set_label(label);
        node.set_bounds(scaled(rect, scale));
        node.add_action(Action::Click);
        nodes.push((RAIL_TOGGLE, node));
        top_children.push(RAIL_TOGGLE);
    }
    {
        let label = if state.inspector_visible() {
            "Hide inspector"
        } else {
            "Show inspector"
        };
        let mut node = Node::new(Role::Button);
        node.set_label(label);
        node.set_bounds(scaled(layout.inspector_toggle, scale));
        node.add_action(Action::Click);
        if state.inspector_visible() {
            node.set_expanded(true);
        }
        nodes.push((INSPECTOR_TOGGLE, node));
        top_children.push(INSPECTOR_TOGGLE);
    }
    push_button(
        &mut nodes,
        &mut top_children,
        VIEW_LIST,
        "List view",
        layout.view_list,
        true,
        Some(state.view == ViewMode::List),
    );
    push_button(
        &mut nodes,
        &mut top_children,
        VIEW_GRID,
        "Grid view",
        layout.view_grid,
        true,
        Some(state.view == ViewMode::Grid),
    );
    {
        let label = if state.show_hidden {
            "Hide hidden files"
        } else {
            "Show hidden files"
        };
        let mut node = Node::new(Role::Button);
        node.set_label(label);
        node.set_description(if state.show_hidden {
            "Hidden files are visible".to_string()
        } else {
            format!(
                "{} hidden {} in this folder",
                state.dir.hidden_count,
                if state.dir.hidden_count == 1 {
                    "entry"
                } else {
                    "entries"
                }
            )
        });
        node.set_bounds(scaled(layout.hidden_toggle, scale));
        node.add_action(Action::Click);
        node.set_toggled(if state.show_hidden {
            Toggled::True
        } else {
            Toggled::False
        });
        nodes.push((HIDDEN_TOGGLE, node));
        top_children.push(HIDDEN_TOGGLE);
    }
    if state.search.active {
        let mut node = Node::new(Role::TextInput);
        node.set_label("Search this folder");
        node.set_value(state.search_query.clone());
        let mut desc = if let Some(err) = &state.search.error {
            format!("Search error: {err}")
        } else if state.search.loading {
            "Searching this folder".to_string()
        } else if let Some(n) = state.search.matches {
            format!("{n} matching filenames")
        } else {
            "Type to filter visible filenames in this folder".to_string()
        };
        desc.push_str("; results filter existing entries and never create mutation targets");
        node.set_description(desc);
        node.set_bounds(scaled(layout.breadcrumb, scale));
        nodes.push((SEARCH_FIELD, node));
        top_children.push(SEARCH_FIELD);
    } else if layout.path_edit_active {
        if let Some(edit) = &state.path_edit {
            let mut node = Node::new(Role::TextInput);
            node.set_label("Folder path");
            node.set_value(edit.text.clone());
            if let Some(err) = &edit.error {
                node.set_description(err.clone());
            }
            node.set_bounds(scaled(layout.breadcrumb, scale));
            nodes.push((PATH_EDIT, node));
            top_children.push(PATH_EDIT);
        }
    } else {
        for (index, crumb) in layout.crumbs.iter().enumerate() {
            let mut node = Node::new(Role::Link);
            let is_current = index + 1 == layout.crumbs.len();
            node.set_label(if is_current {
                format!("Current location: {}", crumb.label)
            } else {
                format!("Go to {}", crumb.label)
            });
            node.set_bounds(scaled(crumb.rect, scale));
            if !is_current {
                node.add_action(Action::Click);
            } else {
                node.set_selected(true);
            }
            nodes.push((crumb_node(state, layout, index), node));
            top_children.push(crumb_node(state, layout, index));
        }
        let mut edit = Node::new(Role::Button);
        edit.set_label("Edit folder path");
        edit.set_description(display_path(&state.dir.path, Some(&state.home)));
        edit.set_bounds(scaled(layout.breadcrumb, scale));
        edit.add_action(Action::Click);
        nodes.push((EDIT_PATH, edit));
        top_children.push(EDIT_PATH);
    }
    let mut topbar = Node::new(Role::Toolbar);
    topbar.set_label("Navigation");
    topbar.set_bounds(scaled(layout.topbar, scale));
    topbar.set_children(top_children);
    nodes.push((TOPBAR, topbar));

    // ---- Tab bar ----
    let mut tabbar_child = None;
    if layout.tab_bar.w > 0.0 && !state.tabs.is_empty() {
        let mut tab_children = Vec::new();
        for (index, tab) in state.tabs.iter().enumerate() {
            let Some(rect) = layout
                .tabs
                .iter()
                .find(|(i, _)| *i == index)
                .map(|(_, r)| *r)
            else {
                continue;
            };
            let mut node = Node::new(Role::Tab);
            let title = state.tab_label(index);
            node.set_label(format!("Tab {}: {title}", index + 1));
            let location = if crate::state::is_trash_path(&tab.path) {
                "Trash".to_string()
            } else {
                display_path(&tab.path, Some(&state.home))
            };
            node.set_description(format!(
                "{}{}",
                location,
                if index == state.active_tab {
                    " (active tab)"
                } else {
                    ""
                }
            ));
            node.set_bounds(scaled(rect, scale));
            node.add_action(Action::Click);
            if index == state.active_tab {
                node.set_selected(true);
            }
            let id = tab_node(state, index);
            nodes.push((id, node));
            tab_children.push(id);
        }
        for (index, rect) in &layout.tab_closes {
            let mut node = Node::new(Role::Button);
            node.set_label(format!("Close tab {}", index + 1));
            node.set_bounds(scaled(*rect, scale));
            node.add_action(Action::Click);
            let id = tab_close_node(state, *index);
            nodes.push((id, node));
            tab_children.push(id);
        }
        let mut add = Node::new(Role::Button);
        add.set_label("New tab");
        add.set_bounds(scaled(layout.tab_new, scale));
        add.add_action(Action::Click);
        nodes.push((TAB_NEW, add));
        tab_children.push(TAB_NEW);
        let mut tabbar = Node::new(Role::TabList);
        tabbar.set_label("Tabs");
        tabbar.set_bounds(scaled(layout.tab_bar, scale));
        tabbar.set_children(tab_children);
        nodes.push((TABBAR, tabbar));
        tabbar_child = Some(TABBAR);
    }

    // ---- Places rail ----
    if let Some(rail_rect) = layout.rail {
        let mut rail_children = vec![RAIL_COLLAPSE];
        let collapse_label = if layout.rail_overlay {
            "Close places"
        } else {
            "Collapse places rail"
        };
        let mut collapse = Node::new(Role::Button);
        collapse.set_label(collapse_label);
        collapse.set_bounds(
            layout
                .rail_collapse
                .map(|r| scaled(r, scale))
                .unwrap_or(scaled(rail_rect, scale)),
        );
        collapse.add_action(Action::Click);
        nodes.push((RAIL_COLLAPSE, collapse));

        for (index, place) in state.places.iter().enumerate() {
            let mut node = Node::new(Role::Button);
            let active = active_place_index(&state.places, &state.dir.path) == Some(index);
            let location = if crate::state::is_trash_path(&place.path) {
                "Trash".to_string()
            } else {
                display_path(&place.path, Some(&state.home))
            };
            node.set_label(format!("{}: {}", place.label, location));
            node.set_description(if crate::state::is_trash_path(&place.path) {
                "Deleted items (restore-only; nothing permanently deleted here)".to_string()
            } else if active {
                format!("Current folder. {location}")
            } else {
                location
            });
            node.add_action(Action::Click);
            if active {
                node.set_selected(true);
            }
            if let Some((_, rect)) = layout.rail_items.iter().find(|(i, _)| *i == index) {
                node.set_bounds(scaled(*rect, scale));
            }
            nodes.push((rail_item_node(index), node));
            rail_children.push(rail_item_node(index));
        }
        for (index, bookmark) in state.bookmarks.list().iter().enumerate() {
            let mut node = Node::new(Role::Button);
            let state_label = if bookmark.available {
                "available"
            } else {
                "unavailable"
            };
            node.set_label(format!("Bookmark {}: {}", bookmark.label, state_label));
            node.set_description(if bookmark.available {
                format!(
                    "Bookmarked folder {}",
                    display_path(&bookmark.path, Some(&state.home))
                )
            } else {
                format!(
                    "Bookmark unavailable: {} is missing or unreadable",
                    display_path(&bookmark.path, Some(&state.home))
                )
            });
            node.add_action(Action::Click);
            if bookmark.available && state.dir.path == bookmark.path {
                node.set_selected(true);
            }
            if let Some((_, rect)) = layout.rail_bookmarks.iter().find(|(i, _)| *i == index) {
                node.set_bounds(scaled(*rect, scale));
            }
            let id = bookmark_node(state, index);
            nodes.push((id, node));
            rail_children.push(id);
        }
        for index in 0..state.recent.len().min(crate::state::RECENT_RAIL_LIMIT) {
            let path = &state.recent[index];
            let mut node = Node::new(Role::Button);
            node.set_label(format!("Recent: {}", display_path(path, Some(&state.home))));
            node.add_action(Action::Click);
            if state.dir.path == *path {
                node.set_selected(true);
            }
            if let Some((_, rect)) = layout.rail_recents.iter().find(|(i, _)| *i == index) {
                node.set_bounds(scaled(*rect, scale));
            }
            let id = recent_node(state, index);
            nodes.push((id, node));
            rail_children.push(id);
        }
        for index in 0..state
            .devices
            .devices
            .len()
            .min(crate::state::DEVICE_RAIL_LIMIT)
        {
            let device = &state.devices.devices[index];
            let mut node = Node::new(Role::Button);
            let mount = device
                .mount_point
                .as_ref()
                .map(|p| display_path(p, Some(&state.home)))
                .unwrap_or_else(|| "not mounted".to_string());
            node.set_label(format!("Device {}: {}", device.display_name(), mount));
            node.set_description(format!(
                "{}; {}; {}",
                crate::fs::sanitize_os_str(device.device.as_os_str()),
                device.capacity_summary(),
                if device.removable {
                    "removable storage"
                } else {
                    "filesystem device"
                }
            ));
            node.add_action(Action::Click);
            if let Some((_, rect)) = layout.rail_devices.iter().find(|(i, _)| *i == index) {
                node.set_bounds(scaled(*rect, scale));
            }
            let id = device_node(state, index);
            nodes.push((id, node));
            rail_children.push(id);
        }
        for (idx, (action, rect)) in layout.rail_power.iter().enumerate() {
            let (label, detail) = match action {
                crate::power::PowerAction::OpenCollectionsManage => (
                    "Smart Collections".to_string(),
                    "Manage collections, tags, saved searches and filters".to_string(),
                ),
                crate::power::PowerAction::OpenCollection(i) => state
                    .collections
                    .collections
                    .get(*i)
                    .map(|c| {
                        (
                            c.name.clone(),
                            if c.is_filter() {
                                format!("filter collection: {}", c.filter.summary())
                            } else {
                                format!("collection with {} path reference(s)", c.paths.len())
                            },
                        )
                    })
                    .unwrap_or_else(|| ("Collection".to_string(), String::new())),
                crate::power::PowerAction::OpenTag(i) => state
                    .collections
                    .tags
                    .get(*i)
                    .map(|t| {
                        (
                            format!("#{}", t.name),
                            format!("tag with {} path reference(s)", t.paths.len()),
                        )
                    })
                    .unwrap_or_else(|| ("Tag".to_string(), String::new())),
                crate::power::PowerAction::OpenSavedSearch(i) => state
                    .collections
                    .saved_searches
                    .get(*i)
                    .map(|s| {
                        (
                            s.name.clone(),
                            format!("saved search: {}", s.filter.summary()),
                        )
                    })
                    .unwrap_or_else(|| ("Saved search".to_string(), String::new())),
                _ => ("Smart Collections".to_string(), String::new()),
            };
            let mut node = Node::new(Role::Button);
            node.set_label(label);
            if !detail.is_empty() {
                node.set_description(detail);
            }
            node.add_action(Action::Click);
            node.set_bounds(scaled(*rect, scale));
            let id = NodeId(POWER_RAIL_BASE + idx as u64);
            nodes.push((id, node));
            rail_children.push(id);
        }
        let mut rail = Node::new(Role::Navigation);
        rail.set_label("Places");
        rail.set_bounds(scaled(rail_rect, scale));
        rail.set_children(rail_children);
        nodes.push((RAIL, rail));
    }

    // ---- File list / grid ----
    let list_rect = layout.list_area;
    let mut list = Node::new(Role::ListBox);
    let visible_n = state.dir.visible_len();
    let hidden_n = state.dir.hidden_count;
    let mut list_label = if state.is_trash() {
        format!(
            "Trash — {}",
            if visible_n == 1 {
                "1 item".to_string()
            } else {
                format!("{visible_n} items")
            }
        )
    } else {
        format!(
            "Files in {} — {}",
            display_path(&state.dir.path, Some(&state.home)),
            if visible_n == 1 {
                "1 item".to_string()
            } else {
                format!("{visible_n} items")
            }
        )
    };
    if !state.is_trash() && !state.show_hidden && hidden_n > 0 {
        list_label.push_str(&format!(
            ", {hidden_n} hidden {}",
            if hidden_n == 1 { "item" } else { "items" }
        ));
    }
    list.set_label(list_label);
    list.set_bounds(scaled(list_rect, scale));
    let mut list_children = Vec::new();
    let failed = matches!(state.dir.status, DirStatus::Failed(_));
    if visible_n > 0 && !failed {
        let cols = layout.grid_cols.max(1);
        let (first_pos, end_pos) = match state.view {
            ViewMode::List => {
                let first = layout.row_first.min(visible_n);
                (first, (first + layout.visible_rows).min(visible_n))
            }
            ViewMode::Grid => {
                let first = layout.row_first * cols;
                let end = ((layout.row_first + layout.visible_rows) * cols).min(visible_n);
                (first.min(visible_n), end)
            }
        };
        for pos in first_pos..end_pos {
            let Some(entry) = state.dir.visible_entry(pos) else {
                continue;
            };
            let mut item = Node::new(Role::ListItem);
            item.set_label(state.display_entry_name(entry));
            let selected = state.dir.is_selected(&entry.name);
            let primary = state.dir.is_primary(&entry.name);
            let base_desc = if state.is_trash() {
                if let Some(t) = state.trash_entry(&entry.name) {
                    format!(
                        "Trashed {}; original location {}; deleted {}",
                        match t.kind {
                            EntryKind::Directory => "folder",
                            EntryKind::Symlink => "symlink",
                            _ => "file",
                        },
                        display_path(&t.original_path, Some(&state.home)),
                        t.deletion_date
                    )
                } else {
                    "Trashed item".to_string()
                }
            } else {
                entry_summary(entry)
            };
            item.set_description(if primary && selected {
                format!("{base_desc}; primary selection")
            } else {
                base_desc
            });
            if selected {
                item.set_selected(true);
            }
            item.add_action(Action::Click);
            if let Some(rect) = layout.item_rect(state, pos) {
                item.set_bounds(scaled(rect, scale));
            }
            let id = row_node(state.dir.generation, state.dir.content_revision, pos);
            nodes.push((id, item));
            list_children.push(id);
        }
    } else {
        let mut state_node = Node::new(Role::Label);
        let state_text = if layout.status_text.is_empty() {
            "Empty folder".to_string()
        } else {
            layout.status_text.clone()
        };
        state_node.set_label(state_text.clone());
        state_node.set_value(state_text);
        state_node.set_bounds(scaled(
            crate::scene::Rect::new(
                layout.content.x,
                layout.list_area.y,
                layout.content.w,
                (layout.content.bottom() - layout.list_area.y).max(40.0),
            ),
            scale,
        ));
        nodes.push((LIST_STATE, state_node));
        list_children.push(LIST_STATE);
    }
    list.set_children(list_children);
    nodes.push((LIST, list));

    // ---- Inspector ----
    if let Some(inspector_rect) = layout.inspector {
        let mut children = vec![INSPECTOR_COLLAPSE];
        let mut collapse = Node::new(Role::Button);
        collapse.set_label(if layout.inspector_overlay {
            "Close inspector"
        } else {
            "Collapse inspector"
        });
        collapse.set_bounds(
            layout
                .inspector_collapse
                .map(|r| scaled(r, scale))
                .unwrap_or(scaled(inspector_rect, scale)),
        );
        collapse.add_action(Action::Click);
        nodes.push((INSPECTOR_COLLAPSE, collapse));

        let labels = inspector_a11y_labels(state);
        for (i, text) in labels.into_iter().enumerate() {
            let mut node = Node::new(Role::Label);
            node.set_label(text.clone());
            node.set_value(text);
            nodes.push((inspector_label_node(i), node));
            children.push(inspector_label_node(i));
        }
        let mut inspector = Node::new(Role::Group);
        inspector.set_label("Inspector");
        inspector.set_bounds(scaled(inspector_rect, scale));
        inspector.set_children(children);
        nodes.push((INSPECTOR, inspector));
    }

    // ---- Status bar ----
    {
        let mut node = Node::new(Role::Status);
        node.set_label(layout.status_text.clone());
        node.set_bounds(scaled(layout.status, scale));
        nodes.push((STATUS, node));
    }
    if let Some(transient) = &state.transient {
        let mut node = Node::new(Role::Status);
        node.set_label(transient.text.clone());
        nodes.push((TOAST, node));
    }

    // ---- Context menu ----
    let mut menu_child = None;
    if let (Some(menu), Some(menu_layout)) = (&state.menu, &layout.menu)
        && !menu.items.is_empty()
    {
        let mut menu_children = Vec::new();
        for (index, item) in menu.items.iter().enumerate() {
            let Some(rect) = menu_layout.items.get(index) else {
                continue;
            };
            let mut node = Node::new(Role::MenuItem);
            node.set_label(item.label.clone());
            node.set_bounds(scaled(*rect, scale));
            node.add_action(Action::Click);
            let id = menu_item_node(state, index);
            nodes.push((id, node));
            menu_children.push(id);
        }
        let mut node = Node::new(Role::Menu);
        node.set_label("Context menu");
        node.set_bounds(scaled(menu_layout.rect, scale));
        node.set_children(menu_children);
        nodes.push((MENU, node));
        menu_child = Some(MENU);
    }

    // ---- Operations button + panel ----
    let mut ops_panel_child = None;
    {
        let mut node = Node::new(Role::Button);
        let label = if state.ops.active.is_empty() {
            "Operations".to_string()
        } else {
            format!("Operations, {} active", state.ops.active.len())
        };
        node.set_label(label);
        node.set_bounds(scaled(layout.ops_button, scale));
        node.add_action(Action::Click);
        if state.ops.open {
            node.set_expanded(true);
        }
        nodes.push((OPS_TOGGLE, node));
    }
    if state.ops.open
        && let Some(ops_layout) = &layout.ops
    {
        let mut children = vec![OPS_CLOSE];
        let mut close = Node::new(Role::Button);
        close.set_label("Close operations center");
        close.set_bounds(scaled(ops_layout.close, scale));
        close.add_action(Action::Click);
        nodes.push((OPS_CLOSE, close));
        for (index, (job_id, rect)) in ops_layout.cancel_buttons.iter().enumerate() {
            let mut node = Node::new(Role::Button);
            let kind = state
                .ops
                .active
                .iter()
                .find(|p| p.job_id == *job_id)
                .map(|p| p.kind.label())
                .unwrap_or("operation");
            node.set_label(format!("Cancel {kind}"));
            node.set_bounds(scaled(*rect, scale));
            node.add_action(Action::Click);
            let id = ops_cancel_node(index);
            nodes.push((id, node));
            children.push(id);
        }
        for (index, job) in state.ops.active.iter().enumerate() {
            let mut node = Node::new(Role::Label);
            node.set_label(format!(
                "{} {}: {} of {} items, {} of {}",
                job.kind.label(),
                job.state.label(),
                job.completed_items,
                job.total_items,
                format_size_detail(job.done_bytes),
                format_size_detail(job.total_bytes)
            ));
            let id = NodeId(7200 + index as u64);
            nodes.push((id, node));
            children.push(id);
        }
        for (index, receipt) in state.ops.receipts.iter().take(12).enumerate() {
            let mut node = Node::new(Role::Label);
            node.set_label(receipt.summary.clone());
            let id = NodeId(7300 + index as u64);
            nodes.push((id, node));
            children.push(id);
        }
        let mut panel = Node::new(Role::Group);
        panel.set_label("Operations center");
        panel.set_bounds(scaled(ops_layout.rect, scale));
        panel.set_children(children);
        nodes.push((OPS_PANEL, panel));
        ops_panel_child = Some(OPS_PANEL);
    }

    // ---- ZF-03 modal panels ----
    let mut openwith_child = None;
    if let (Some(ow), Some(ow_layout)) = (&state.open_with, &layout.open_with) {
        let mut children = Vec::new();
        let mut close = Node::new(Role::Button);
        close.set_label("Close Open With");
        close.set_bounds(scaled(ow_layout.close, scale));
        close.add_action(Action::Click);
        nodes.push((OPENWITH_CLOSE, close));
        children.push(OPENWITH_CLOSE);
        for (index, rect) in &ow_layout.items {
            let Some(app) = ow.apps.get(*index) else {
                continue;
            };
            let mut item = Node::new(Role::ListItem);
            item.set_label(if app.is_default {
                format!("{} (default)", app.name)
            } else {
                app.name.clone()
            });
            item.set_description(format!(
                "{}; {}{}",
                app.desktop_id,
                if app.terminal {
                    "requires a terminal; "
                } else {
                    ""
                },
                if ow.mime.is_some() {
                    "installed XDG application"
                } else {
                    "application"
                }
            ));
            item.set_bounds(scaled(*rect, scale));
            item.add_action(Action::Click);
            if *index == ow.selected {
                item.set_selected(true);
            }
            let id = openwith_item_node(state, *index);
            nodes.push((id, item));
            children.push(id);
        }
        for (index, label) in ["Open", "Cancel"].iter().enumerate() {
            if let Some(rect) = ow_layout.buttons.get(index) {
                let mut button = Node::new(Role::Button);
                button.set_label(*label);
                button.set_bounds(scaled(*rect, scale));
                if !(index == 0 && (ow.loading || ow.error.is_some() || ow.apps.is_empty())) {
                    button.add_action(Action::Click);
                } else {
                    button.set_disabled();
                }
                let id = NodeId(OPENWITH_BUTTON_BASE + index as u64);
                nodes.push((id, button));
                children.push(id);
            }
        }
        let mut dialog = Node::new(Role::Dialog);
        dialog.set_label("Open With");
        let mut desc = display_path(&ow.path, Some(&state.home));
        if let Some(mime) = &ow.mime {
            desc.push_str(&format!("; MIME type {mime}"));
        }
        if ow.loading {
            desc.push_str("; loading installed applications");
        }
        if let Some(err) = &ow.error {
            desc.push_str(&format!("; {err}"));
        }
        dialog.set_description(desc);
        dialog.set_bounds(scaled(ow_layout.rect, scale));
        dialog.set_children(children);
        nodes.push((OPENWITH_DIALOG, dialog));
        openwith_child = Some(OPENWITH_DIALOG);
    }
    let mut properties_child = None;
    if let (Some(props), Some(props_layout)) = (&state.properties, &layout.properties) {
        let mut children = Vec::new();
        let mut close = Node::new(Role::Button);
        close.set_label("Close properties");
        close.set_bounds(scaled(props_layout.close, scale));
        close.add_action(Action::Click);
        nodes.push((PROPERTIES_CLOSE, close));
        children.push(PROPERTIES_CLOSE);
        let mut labels: Vec<String> = Vec::new();
        if let Some(data) = &props.data {
            labels.push(format!("Name: {}", data.display_name()));
            labels.push(format!("Type: {}", data.kind_label));
            labels.push(format!(
                "Original path: {}",
                display_path(&data.original_path, Some(&state.home))
            ));
            match &data.dir_size {
                crate::fs::properties::DirSizeState::NotDirectory => {
                    labels.push(format!("Size: {}", format_size_detail(data.logical_size)))
                }
                crate::fs::properties::DirSizeState::Calculating => {
                    labels.push("Size: calculating…".into())
                }
                crate::fs::properties::DirSizeState::Complete {
                    bytes,
                    files,
                    folders,
                    inaccessible,
                    ..
                } => {
                    labels.push(format!("Size: {}", format_size_detail(*bytes)));
                    labels.push(format!(
                        "Contents: {files} {}, {folders} {}, {inaccessible} inaccessible",
                        if *files == 1 { "file" } else { "files" },
                        if *folders == 1 { "folder" } else { "folders" }
                    ));
                }
                crate::fs::properties::DirSizeState::Incomplete {
                    bytes,
                    inaccessible,
                    reason,
                    ..
                } => {
                    labels.push(format!("Size: {} (partial)", format_size_detail(*bytes)));
                    labels.push(format!("Incomplete: {reason}; {inaccessible} inaccessible"));
                }
            }
            labels.push(format!(
                "Modified: {}",
                format_modified(data.modified).unwrap_or_else(|| "Unknown".into())
            ));
            labels.push(format!(
                "Accessed: {}",
                format_modified(data.accessed).unwrap_or_else(|| "Unknown".into())
            ));
            labels.push(format!(
                "Changed: {}",
                format_modified(data.changed).unwrap_or_else(|| "Unknown".into())
            ));
            labels.push(format!("Permissions: {}", format_permissions(data.mode)));
            labels.push(format!("Owner: {}", data.owner));
            labels.push(format!("Group: {}", data.group));
            labels.push(format!(
                "Identity: device {}, inode {}, {} links",
                data.dev, data.inode, data.nlink
            ));
            if let Some(target) = &data.symlink_target {
                labels.push(format!(
                    "Symlink target: {} ({})",
                    crate::fs::sanitize_os_str(target),
                    if data.symlink_target_exists == Some(true) {
                        "target exists"
                    } else {
                        "dangling"
                    }
                ));
            }
        } else if props.loading {
            labels.push("Reading properties…".into());
        }
        if let Some(err) = &props.error {
            labels.push(format!("Error: {err}"));
        }
        for (index, text) in labels.into_iter().enumerate() {
            let mut node = Node::new(Role::Label);
            node.set_label(text.clone());
            node.set_value(text);
            let id = NodeId(12000 + index as u64);
            nodes.push((id, node));
            children.push(id);
        }
        let mut dialog = Node::new(Role::Dialog);
        dialog.set_label("Properties");
        dialog.set_description(display_path(&props.path, Some(&state.home)));
        dialog.set_bounds(scaled(props_layout.rect, scale));
        dialog.set_children(children);
        nodes.push((PROPERTIES_DIALOG, dialog));
        properties_child = Some(PROPERTIES_DIALOG);
    }
    let mut archive_child = None;
    if let (Some(archive), Some(archive_layout)) = (&state.archive_browser, &layout.archive) {
        let mut children = Vec::new();
        let mut close = Node::new(Role::Button);
        close.set_label("Close archive browser");
        close.set_bounds(scaled(archive_layout.close, scale));
        close.add_action(Action::Click);
        nodes.push((ARCHIVE_CLOSE, close));
        children.push(ARCHIVE_CLOSE);
        for (index, rect) in &archive_layout.items {
            let Some(entry) = archive.entries.get(*index) else {
                continue;
            };
            let mut item = Node::new(Role::ListItem);
            item.set_label(format!("{} ({})", entry.display_name(), entry.kind.label()));
            let desc = if let Some(reason) = &entry.unsafe_reason {
                format!("Unsafe archive entry: {reason}")
            } else {
                format!(
                    "{}; {} bytes; {}",
                    entry.kind.label(),
                    entry.size,
                    if archive.selected.contains(&entry.index) {
                        "selected for extraction"
                    } else {
                        "not selected"
                    }
                )
            };
            item.set_description(desc);
            item.set_bounds(scaled(*rect, scale));
            item.add_action(Action::Click);
            if *index == archive.cursor {
                item.set_selected(true);
            }
            let id = archive_item_node(state, *index);
            nodes.push((id, item));
            children.push(id);
        }
        for (index, label) in ["Extract All", "Extract Selected", "Close"]
            .iter()
            .enumerate()
        {
            if let Some(rect) = archive_layout.buttons.get(index) {
                let mut button = Node::new(Role::Button);
                button.set_label(*label);
                button.set_bounds(scaled(*rect, scale));
                let enabled = if index == 0 {
                    !archive.loading
                        && archive.error.is_none()
                        && !archive.entries.is_empty()
                        && archive.entries.iter().all(|e| e.is_extractable())
                } else if index == 1 {
                    !archive.loading
                        && archive.error.is_none()
                        && !archive.selected.is_empty()
                        && archive
                            .entries
                            .iter()
                            .any(|e| archive.selected.contains(&e.index) && e.is_extractable())
                } else {
                    true
                };
                if enabled {
                    button.add_action(Action::Click);
                } else {
                    button.set_disabled();
                }
                let id = NodeId(ARCHIVE_BUTTON_BASE + index as u64);
                nodes.push((id, button));
                children.push(id);
            }
        }
        let mut dialog = Node::new(Role::Dialog);
        dialog.set_label("Archive contents");
        let mut desc = display_path(&archive.path, Some(&state.home));
        if let Some(kind) = archive.kind {
            desc.push_str(&format!("; {} archive", kind.label()));
        }
        desc.push_str(&format!(
            "; extract to {}",
            display_path(&archive.destination, Some(&state.home))
        ));
        if archive.loading {
            desc.push_str("; loading archive contents");
        }
        if let Some(err) = &archive.error {
            desc.push_str(&format!("; {err}"));
        }
        dialog.set_description(desc);
        dialog.set_bounds(scaled(archive_layout.rect, scale));
        dialog.set_children(children);
        nodes.push((ARCHIVE_DIALOG, dialog));
        archive_child = Some(ARCHIVE_DIALOG);
    }

    // ---- Modal dialog / conflict resolution ----
    let mut dialog_child = None;
    if (state.dialog.is_some() || state.conflict.is_some())
        && let Some(dialog_layout) = &layout.dialog
    {
        let mut children = Vec::new();
        let mut dialog = Node::new(Role::Dialog);
        if let Some(conflict) = &state.conflict {
            dialog.set_label("Destination already exists");
            dialog.set_description(format!(
                "{} already exists. Source {}.",
                conflict.prompt.target_label, conflict.prompt.source_label
            ));
            if let Some(apply) = dialog_layout.apply_all {
                let mut node = Node::new(Role::CheckBox);
                node.set_label("Apply this choice to remaining conflicts");
                node.set_toggled(if conflict.apply_all {
                    Toggled::True
                } else {
                    Toggled::False
                });
                node.set_bounds(scaled(apply, scale));
                node.add_action(Action::Click);
                nodes.push((DIALOG_APPLY_ALL, node));
                children.push(DIALOG_APPLY_ALL);
            }
            let labels = ["Replace", "Skip", "Keep Both", "Cancel Job"];
            for (index, label) in labels.iter().enumerate() {
                if let Some(rect) = dialog_layout.buttons.get(index) {
                    let mut node = Node::new(Role::Button);
                    node.set_label(*label);
                    node.set_bounds(scaled(*rect, scale));
                    node.add_action(Action::Click);
                    let id = dialog_button_node(index);
                    nodes.push((id, node));
                    children.push(id);
                }
            }
        } else if let Some(d) = &state.dialog {
            let (title, confirm_label, edit) = match &d.kind {
                DialogKind::NewFile { name } => ("New File", "Create File", name),
                DialogKind::NewFolder { name } => ("New Folder", "Create Folder", name),
                DialogKind::Rename { name, .. } => ("Rename", "Rename", name),
                DialogKind::BookmarkName { name, .. } => ("Rename Bookmark", "Rename", name),
            };
            dialog.set_label(title);
            if let Some(field) = dialog_layout.field {
                let mut node = Node::new(Role::TextInput);
                node.set_label(title);
                node.set_value(edit.text.clone());
                if let Some(err) = &d.error {
                    node.set_description(err.clone());
                }
                node.set_bounds(scaled(field, scale));
                nodes.push((DIALOG_FIELD, node));
                children.push(DIALOG_FIELD);
            }
            for (index, label) in [confirm_label, "Cancel"].iter().enumerate() {
                if let Some(rect) = dialog_layout.buttons.get(index) {
                    let mut node = Node::new(Role::Button);
                    node.set_label(*label);
                    node.set_bounds(scaled(*rect, scale));
                    node.add_action(Action::Click);
                    let id = dialog_button_node(index);
                    nodes.push((id, node));
                    children.push(id);
                }
            }
        }
        dialog.set_bounds(scaled(dialog_layout.rect, scale));
        dialog.set_children(children);
        nodes.push((DIALOG, dialog));
        dialog_child = Some(DIALOG);
    }

    // ---- ZF-04 Commander / Lens / Navigator / Command Palette ----
    let mut commander_child = None;
    if state.commander.enabled
        && let Some((_, left_rect)) = layout.commander_panes.first()
        && let Some((_, right_rect)) = layout.commander_panes.get(1)
    {
        let mut children = Vec::new();
        let active = state.commander.active;
        for (side, id, rect, path) in [
            (PaneSide::Left, COMMANDER_LEFT, *left_rect, &state.dir.path),
            (
                PaneSide::Right,
                COMMANDER_RIGHT,
                *right_rect,
                &state.dir.path,
            ),
        ] {
            // The canonical path applies only to the active side; the other
            // pane path comes from the inactive pane state.
            let path = if side == active {
                path
            } else {
                &state.commander.inactive.dir.path
            };
            let mut node = Node::new(Role::Button);
            node.set_label(format!(
                "{} pane{}",
                side.label(),
                if side == active { " (active)" } else { "" }
            ));
            node.set_description(format!(
                "{}; {} entries",
                display_path(path, Some(&state.home)),
                if side == active {
                    state.dir.visible_len()
                } else {
                    state.commander.inactive.dir.visible_len()
                }
            ));
            node.set_bounds(scaled(rect, scale));
            if side != active {
                node.add_action(Action::Click);
            }
            if side == active {
                node.set_selected(true);
            }
            nodes.push((id, node));
            children.push(id);
            let _ = PaneSide::Left;
        }
        if let Some(divider) = layout.commander_divider {
            let mut node = Node::new(Role::Slider);
            node.set_label("Commander divider");
            node.set_description(format!(
                "Adjustable pane split at {:.0}%",
                state.commander.ratio * 100.0
            ));
            node.set_bounds(scaled(divider, scale));
            node.add_action(Action::Increment);
            node.add_action(Action::Decrement);
            nodes.push((COMMANDER_DIVIDER, node));
            children.push(COMMANDER_DIVIDER);
        }
        let destination = active.other();
        let copy_label = format!(
            "Copy selection to {} pane",
            destination.label().to_lowercase()
        );
        let move_label = format!(
            "Move selection to {} pane",
            destination.label().to_lowercase()
        );
        for (id, label, rect) in [
            (
                COMMANDER_COPY_OTHER,
                copy_label.as_str(),
                layout.commander_copy_other,
            ),
            (
                COMMANDER_MOVE_OTHER,
                move_label.as_str(),
                layout.commander_move_other,
            ),
        ] {
            if let Some(rect) = rect {
                let mut node = Node::new(Role::Button);
                node.set_label(label);
                node.set_bounds(scaled(rect, scale));
                if state.dir.selected_count() > 0 {
                    node.add_action(Action::Click);
                } else {
                    node.set_disabled();
                }
                nodes.push((id, node));
                children.push(id);
            }
        }
        for (pos, rect) in &layout.commander_inactive_items {
            let Some(entry) = state.commander.inactive.dir.visible_entry(*pos) else {
                continue;
            };
            let mut node = Node::new(Role::ListItem);
            node.set_label(entry.display_name());
            node.set_description(entry_summary(entry));
            node.set_bounds(scaled(*rect, scale));
            node.add_action(Action::Click);
            if state.commander.inactive.dir.is_selected(&entry.name) {
                node.set_selected(true);
            }
            let id = inactive_item_node(state, *pos);
            nodes.push((id, node));
            children.push(id);
        }
        let mut group = Node::new(Role::Group);
        group.set_label(format!("ZET Commander — {} pane active", active.label()));
        group.set_children(children);
        nodes.push((COMMANDER_GROUP, group));
        commander_child = Some(COMMANDER_GROUP);
    }

    let mut lens_child = None;
    if state.lens.open
        && let Some(lens_layout) = &layout.lens
    {
        let mut children = Vec::new();
        let mut close = Node::new(Role::Button);
        close.set_label("Close ZET Lens");
        close.set_bounds(scaled(lens_layout.close, scale));
        close.add_action(Action::Click);
        nodes.push((LENS_CLOSE, close));
        children.push(LENS_CLOSE);
        for (id, label, rect) in [
            (LENS_ZOOM_IN, "Zoom in", lens_layout.zoom_in),
            (LENS_ZOOM_OUT, "Zoom out", lens_layout.zoom_out),
            (LENS_PAGE_PREV, "Previous PDF page", lens_layout.page_prev),
            (LENS_PAGE_NEXT, "Next PDF page", lens_layout.page_next),
        ] {
            if let Some(rect) = rect {
                let mut node = Node::new(Role::Button);
                node.set_label(label);
                node.set_bounds(scaled(rect, scale));
                node.add_action(Action::Click);
                nodes.push((id, node));
                children.push(id);
            }
        }
        let mut panel = Node::new(Role::Dialog);
        let kind =
            state
                .lens
                .data
                .as_ref()
                .map(|d| d.kind_label())
                .unwrap_or(if state.lens.loading {
                    "Loading"
                } else {
                    "Preview"
                });
        panel.set_label(format!("ZET Lens — {kind}"));
        let mut desc = state
            .lens
            .path
            .as_ref()
            .map(|p| display_path(p, Some(&state.home)))
            .unwrap_or_default();
        desc.push_str("; read-only preview in isolated worker");
        if state.lens.loading {
            desc.push_str("; loading");
        }
        if let Some(err) = &state.lens.error {
            desc.push_str(&format!("; {err}"));
        }
        if let Some(PreviewData::Pdf {
            page, page_count, ..
        }) = &state.lens.data
        {
            desc.push_str(&format!("; page {page} of {page_count}"));
        }
        if let Some(PreviewData::Text { lines, .. }) = &state.lens.data
            && !lines.is_empty()
        {
            let inner_h = (lens_layout.content.h - 16.0).max(0.0);
            let visible = (((inner_h - 22.0).max(17.0) / 17.0).floor() as usize).max(1);
            let start = state.lens.scroll.min(lines.len().saturating_sub(1));
            let end = (start + visible).min(lines.len());
            desc.push_str(&format!("; lines {}-{} of {}", start + 1, end, lines.len()));
        } else if let Some(PreviewData::Markdown { blocks, .. }) = &state.lens.data
            && !blocks.is_empty()
        {
            desc.push_str(&format!(
                "; scroll {} of {} blocks",
                state.lens.scroll.min(state.lens.max_scroll(1)),
                blocks.len()
            ));
        }
        panel.set_description(desc);
        panel.set_bounds(scaled(lens_layout.rect, scale));
        panel.set_children(children);
        nodes.push((LENS_PANEL, panel));
        lens_child = Some(LENS_PANEL);
    }

    let mut navigator_child = None;
    if let (Some(nav), Some(nav_layout)) = (&state.navigator, &layout.navigator) {
        let mut children = Vec::new();
        let mut close = Node::new(Role::Button);
        close.set_label("Close Instant Navigator");
        close.set_bounds(scaled(nav_layout.close, scale));
        close.add_action(Action::Click);
        nodes.push((NAVIGATOR_CLOSE, close));
        children.push(NAVIGATOR_CLOSE);
        let mut field = Node::new(Role::TextInput);
        field.set_label("Navigator search query");
        field.set_value(nav.query.clone());
        field.set_bounds(scaled(nav_layout.field, scale));
        nodes.push((NAVIGATOR_FIELD, field));
        children.push(NAVIGATOR_FIELD);
        let mut root_field = Node::new(Role::TextInput);
        root_field.set_label("Navigator search root");
        root_field.set_value(
            nav.root_edit
                .as_ref()
                .map(|e| e.text.clone())
                .unwrap_or_else(|| display_path(&nav.root, Some(&state.home))),
        );
        root_field.set_bounds(scaled(nav_layout.root_field, scale));
        nodes.push((NAVIGATOR_ROOT_FIELD, root_field));
        children.push(NAVIGATOR_ROOT_FIELD);
        let mut mode = Node::new(Role::Switch);
        mode.set_label(format!("Search mode: {}", nav.mode.label()));
        mode.set_bounds(scaled(nav_layout.mode_toggle, scale));
        mode.add_action(Action::Click);
        nodes.push((NAVIGATOR_MODE, mode));
        children.push(NAVIGATOR_MODE);
        let mut hidden = Node::new(Role::Switch);
        hidden.set_label(if nav.include_hidden {
            "Hidden files included"
        } else {
            "Hidden files skipped"
        });
        hidden.set_toggled(if nav.include_hidden {
            Toggled::True
        } else {
            Toggled::False
        });
        hidden.set_bounds(scaled(nav_layout.hidden_toggle, scale));
        hidden.add_action(Action::Click);
        nodes.push((NAVIGATOR_HIDDEN, hidden));
        children.push(NAVIGATOR_HIDDEN);
        for (index, rect) in &nav_layout.items {
            let Some(result) = nav.results.get(*index) else {
                continue;
            };
            let mut node = Node::new(Role::ListItem);
            let rel = result.path.strip_prefix(&nav.root).unwrap_or(&result.path);
            node.set_label(crate::fs::sanitize_os_str(rel.as_os_str()));
            let mut desc = match result.match_kind {
                crate::navigator::NavigatorMatch::Name => "filename match".to_string(),
                crate::navigator::NavigatorMatch::Content => {
                    format!("content match line {}", result.line.unwrap_or(0))
                }
            };
            if let Some(snippet) = &result.snippet {
                desc.push_str(": ");
                desc.push_str(snippet);
            }
            node.set_description(desc);
            node.set_bounds(scaled(*rect, scale));
            node.add_action(Action::Click);
            if *index == nav.selected {
                node.set_selected(true);
            }
            let id = navigator_item_node(state, *index);
            nodes.push((id, node));
            children.push(id);
        }
        let mut panel = Node::new(Role::Dialog);
        panel.set_label("Instant Navigator");
        panel.set_description(format!(
            "{} entries scanned, {} results{}",
            nav.scanned_entries,
            nav.results.len(),
            nav.truncated
                .as_ref()
                .map(|t| format!("; {t}"))
                .unwrap_or_default()
        ));
        panel.set_bounds(scaled(nav_layout.rect, scale));
        panel.set_children(children);
        nodes.push((NAVIGATOR_PANEL, panel));
        navigator_child = Some(NAVIGATOR_PANEL);
    }

    let mut palette_child = None;
    if let (Some(palette), Some(palette_layout)) = (&state.palette, &layout.palette) {
        let list = commands::filter_commands(state, &palette.query);
        let mut children = Vec::new();
        let mut close = Node::new(Role::Button);
        close.set_label("Close Command Palette");
        close.set_bounds(scaled(palette_layout.close, scale));
        close.add_action(Action::Click);
        nodes.push((PALETTE_CLOSE, close));
        children.push(PALETTE_CLOSE);
        let mut field = Node::new(Role::TextInput);
        field.set_label("Command palette search");
        field.set_value(palette.query.clone());
        field.set_bounds(scaled(palette_layout.field, scale));
        nodes.push((PALETTE_FIELD, field));
        children.push(PALETTE_FIELD);
        for (index, rect) in &palette_layout.items {
            let Some(command) = list.get(*index) else {
                continue;
            };
            let mut node = Node::new(Role::ListItem);
            node.set_label(command.label);
            node.set_description(format!(
                "{}; shortcut {}{}",
                command.category,
                command.shortcut,
                command
                    .reason
                    .map(|r| format!("; unavailable: {r}"))
                    .unwrap_or_default()
            ));
            node.set_bounds(scaled(*rect, scale));
            if command.enabled {
                node.add_action(Action::Click);
            } else {
                node.set_disabled();
            }
            if *index == palette.selected {
                node.set_selected(true);
            }
            let id = palette_item_node(state, *index);
            nodes.push((id, node));
            children.push(id);
        }
        let mut panel = Node::new(Role::Dialog);
        panel.set_label("Command Palette");
        panel.set_bounds(scaled(palette_layout.rect, scale));
        panel.set_children(children);
        nodes.push((PALETTE_PANEL, panel));
        palette_child = Some(PALETTE_PANEL);
    }

    let mut power_child = None;
    if let (Some(power), Some(power_layout)) = (&state.power, &layout.power) {
        let mut children = Vec::new();
        for (idx, (action, rect)) in power_layout.controls.iter().enumerate() {
            let label = power_layout
                .control_labels
                .get(idx)
                .cloned()
                .unwrap_or_else(|| format!("{action:?}"));
            let mut node = Node::new(Role::Button);
            node.set_label(label);
            node.set_bounds(scaled(*rect, scale));
            node.add_action(Action::Click);
            let id = NodeId(POWER_ACTION_BASE + idx as u64);
            nodes.push((id, node));
            children.push(id);
        }
        for (idx, (field, rect)) in power_layout.fields.iter().enumerate() {
            let mut node = Node::new(Role::TextInput);
            node.set_label(field.label());
            node.set_value(power.field_value(*field));
            node.set_bounds(scaled(*rect, scale));
            node.add_action(Action::Click);
            let id = NodeId(POWER_FIELD_BASE + idx as u64);
            nodes.push((id, node));
            children.push(id);
        }
        for (idx, (action, rect)) in power_layout.rows.iter().enumerate() {
            let label = match action {
                crate::power::PowerAction::CompareSelect(i) => power
                    .compare
                    .entries
                    .get(*i)
                    .map(|e| crate::fs::sanitize_os_str(e.relative.as_os_str()))
                    .unwrap_or_else(|| "Compare row".to_string()),
                crate::power::PowerAction::DuplicatesRow(i) => {
                    match power.duplicates.rows().get(*i).copied() {
                        Some(crate::power::DuplicateRow::Group(gi)) => {
                            format!("Duplicate group {}", gi + 1)
                        }
                        Some(crate::power::DuplicateRow::File(gi, fi)) => power
                            .duplicates
                            .groups
                            .get(gi)
                            .and_then(|g| g.files.get(fi))
                            .map(|f| crate::fs::display_path(&f.path, Some(&state.home)))
                            .unwrap_or_else(|| "Duplicate file".to_string()),
                        None => "Duplicate row".to_string(),
                    }
                }
                crate::power::PowerAction::StorageNode(i) => power
                    .storage
                    .report
                    .as_ref()
                    .and_then(|r| r.node(*i))
                    .map(|n| n.display_name())
                    .unwrap_or_else(|| "Storage node".to_string()),
                crate::power::PowerAction::CollectionsSelect(i) => {
                    match power.collections.section {
                        crate::power::CollectionSection::Collections => state
                            .collections
                            .collections
                            .get(*i)
                            .map(|c| c.name.clone())
                            .unwrap_or_else(|| "Collection".to_string()),
                        crate::power::CollectionSection::Tags => state
                            .collections
                            .tags
                            .get(*i)
                            .map(|t| t.name.clone())
                            .unwrap_or_else(|| "Tag".to_string()),
                        crate::power::CollectionSection::SavedSearches => state
                            .collections
                            .saved_searches
                            .get(*i)
                            .map(|s| s.name.clone())
                            .unwrap_or_else(|| "Saved search".to_string()),
                    }
                }
                crate::power::PowerAction::CollectionsSelectEntry(i) => power
                    .collections
                    .entries
                    .get(*i)
                    .map(|e| crate::fs::display_path(&e.path, Some(&state.home)))
                    .unwrap_or_else(|| "Collection entry".to_string()),
                crate::power::PowerAction::RecoverySelect(i) => power
                    .recovery
                    .proposals
                    .get(*i)
                    .map(|p| {
                        let direction = p.items.first().map(|item| {
                            let (from, to) = p.reversal_direction(item);
                            let from = crate::fs::display_path(&from, Some(&state.home));
                            match to {
                                Some(to) => format!(
                                    "reverse {} to {}",
                                    from,
                                    crate::fs::display_path(&to, Some(&state.home))
                                ),
                                None => format!(
                                    "trash copied target {}; retained original {}",
                                    from,
                                    crate::fs::display_path(&item.source, Some(&state.home))
                                ),
                            }
                        });
                        match direction {
                            Some(direction) => {
                                format!("{} {} — {}", p.action.label(), p.summary, direction)
                            }
                            None => format!("{} {}", p.action.label(), p.summary),
                        }
                    })
                    .unwrap_or_else(|| "Recovery proposal".to_string()),
                _ => format!("{action:?}"),
            };
            let mut node = Node::new(Role::ListItem);
            node.set_label(label);
            node.set_bounds(scaled(*rect, scale));
            node.add_action(Action::Click);
            let id = NodeId(POWER_ROW_BASE + idx as u64);
            nodes.push((id, node));
            children.push(id);
        }
        for (idx, (node_id, rect)) in power_layout.storage_tiles.iter().enumerate() {
            let label = power
                .storage
                .report
                .as_ref()
                .and_then(|r| r.node(*node_id))
                .map(|n| {
                    format!(
                        "{} ({})",
                        n.display_name(),
                        crate::fs::format_size_detail(n.logical_bytes)
                    )
                })
                .unwrap_or_else(|| "Treemap tile".to_string());
            let mut node = Node::new(Role::Button);
            node.set_label(label);
            node.set_bounds(scaled(*rect, scale));
            node.add_action(Action::Click);
            let id = NodeId(POWER_TILE_BASE + idx as u64);
            nodes.push((id, node));
            children.push(id);
        }
        let mut panel = Node::new(Role::Dialog);
        panel.set_label(format!("Power Organization — {}", power.tab.label()));
        panel.set_description(format!(
            "{}{}",
            power.tab.subtitle(),
            power
                .status
                .as_ref()
                .map(|s| format!("; {s}"))
                .unwrap_or_default()
        ));
        panel.set_bounds(scaled(power_layout.rect, scale));
        panel.set_children(children);
        nodes.push((POWER_PANEL, panel));
        power_child = Some(POWER_PANEL);
    }

    // ---- Window root (assembled after children exist) ----
    let mut root_children: Vec<NodeId> = vec![TOPBAR];
    if let Some(tabbar) = tabbar_child {
        root_children.push(tabbar);
    }
    if layout.rail.is_some() {
        root_children.push(RAIL);
    }
    root_children.push(LIST);
    if layout.inspector.is_some() {
        root_children.push(INSPECTOR);
    }
    root_children.push(STATUS);
    root_children.push(OPS_TOGGLE);
    if let Some(commander) = commander_child {
        root_children.push(commander);
    }
    if let Some(lens) = lens_child {
        root_children.push(lens);
    }
    if let Some(navigator) = navigator_child {
        root_children.push(navigator);
    }
    if let Some(palette) = palette_child {
        root_children.push(palette);
    }
    if let Some(power) = power_child {
        root_children.push(power);
    }
    if let Some(menu) = menu_child {
        root_children.push(menu);
    }
    if let Some(ops) = ops_panel_child {
        root_children.push(ops);
    }
    if let Some(openwith) = openwith_child {
        root_children.push(openwith);
    }
    if let Some(properties) = properties_child {
        root_children.push(properties);
    }
    if let Some(archive) = archive_child {
        root_children.push(archive);
    }
    if let Some(dialog) = dialog_child {
        root_children.push(dialog);
    }
    if state.transient.is_some() {
        root_children.push(TOAST);
    }
    let mut root = Node::new(Role::Window);
    root.set_label(format!("ZET Files — {folder}"));
    root.set_description(if state.is_trash() {
        "Trash".to_string()
    } else {
        display_path(&state.dir.path, Some(&state.home))
    });
    root.set_bounds(window_bounds);
    root.set_children(root_children);
    nodes.insert(0, (ROOT, root));

    // ---- Focus ----
    let focus = if state.palette.is_some() && layout.palette.is_some() {
        PALETTE_FIELD
    } else if state.navigator.is_some() && layout.navigator.is_some() {
        NAVIGATOR_FIELD
    } else if state.open_with.is_some() && layout.open_with.is_some() {
        if let Some(ow) = &state.open_with
            && let Some((index, _)) = layout.open_with.as_ref().and_then(|l| l.items.first())
        {
            let _ = ow;
            openwith_item_node(state, *index)
        } else {
            OPENWITH_CLOSE
        }
    } else if state.properties.is_some() && layout.properties.is_some() {
        PROPERTIES_CLOSE
    } else if state.archive_browser.is_some() && layout.archive.is_some() {
        if let Some((index, _)) = layout.archive.as_ref().and_then(|l| l.items.first()) {
            archive_item_node(state, *index)
        } else {
            ARCHIVE_CLOSE
        }
    } else if state.conflict.is_some() {
        let idx = state
            .conflict
            .as_ref()
            .map(|c| c.selected)
            .unwrap_or(1)
            .min(3);
        dialog_button_node(idx)
    } else if state.dialog.is_some() {
        if layout.dialog.as_ref().and_then(|d| d.field).is_some() {
            DIALOG_FIELD
        } else {
            dialog_button_node(0)
        }
    } else if state.ops.open {
        OPS_CLOSE
    } else if state.search.active {
        SEARCH_FIELD
    } else if layout.path_edit_active && state.path_edit.is_some() {
        PATH_EDIT
    } else {
        match state.focus {
            FocusRegion::Rail if layout.rail.is_some() => {
                let cursor = state.rail_cursor.min(state.places.len().saturating_sub(1));
                rail_item_node(cursor)
            }
            _ => {
                if let Some(pos) = state.dir.primary_pos
                    && layout.item_rect(state, pos).is_some()
                {
                    row_node(state.dir.generation, state.dir.content_revision, pos)
                } else {
                    LIST
                }
            }
        }
    };

    TreeUpdate {
        tree: Some(TreeInfo::new(ROOT)),
        tree_id: TreeId::ROOT,
        focus,
        nodes,
    }
}

fn inspector_a11y_labels(state: &AppState) -> Vec<String> {
    let mut labels = Vec::new();
    if state.is_trash() {
        if let Some(entry) = state.dir.selected_entry()
            && let Some(t) = state.trash_entry(&entry.name)
        {
            labels.push(format!("Name: {}", t.display_name()));
            labels.push("Location: Trash".to_string());
            labels.push(format!(
                "Original location: {}",
                display_path(&t.original_path, Some(&state.home))
            ));
            labels.push(format!("Deleted: {}", t.deletion_date));
            return labels;
        }
        labels.push("Trash".to_string());
        labels.push(format!("Items: {}", state.dir.visible_len()));
        labels.push(
            "Deleted items can be restored; nothing is permanently deleted here.".to_string(),
        );
        return labels;
    }
    let summary = state.dir.selection_summary;
    if summary.count > 1 {
        labels.push(format!("{} items selected", summary.count));
        let mut kinds = Vec::new();
        if summary.directories > 0 {
            kinds.push(format!(
                "{} {}",
                summary.directories,
                if summary.directories == 1 {
                    "folder"
                } else {
                    "folders"
                }
            ));
        }
        if summary.files > 0 {
            kinds.push(format!(
                "{} {}",
                summary.files,
                if summary.files == 1 { "file" } else { "files" }
            ));
        }
        if summary.symlinks > 0 {
            kinds.push(format!(
                "{} {}",
                summary.symlinks,
                if summary.symlinks == 1 {
                    "symlink"
                } else {
                    "symlinks"
                }
            ));
        }
        if summary.others > 0 {
            kinds.push(format!(
                "{} {}",
                summary.others,
                if summary.others == 1 {
                    "other"
                } else {
                    "others"
                }
            ));
        }
        labels.push(format!("Kinds: {}", kinds.join(" · ")));
        labels.push(format!(
            "Location: {}",
            display_path(&state.dir.path, Some(&state.home))
        ));
        let size = if summary.files == 0 {
            "—".to_string()
        } else {
            let mut text = format_size_detail(summary.file_bytes);
            if summary.unknown_files > 0 {
                text.push_str(&format!(" + {} unknown", summary.unknown_files));
            }
            text
        };
        labels.push(format!("Size: {size}"));
        labels.push(format!(
            "Selected: {} of {} visible",
            summary.count,
            state.dir.visible_len()
        ));
        return labels;
    }
    match state.dir.selected_entry() {
        Some(entry) => {
            labels.push(format!("Name: {}", entry.display_name()));
            labels.push(format!("Kind: {}", entry.kind_label));
            labels.push(format!(
                "Location: {}",
                display_path(&state.dir.path, Some(&state.home))
            ));
            let size = match entry.kind {
                EntryKind::Directory | EntryKind::Symlink => "not applicable".to_string(),
                _ => entry
                    .meta
                    .map(|m| format_size_detail(m.len))
                    .unwrap_or_else(|| "Unknown".to_string()),
            };
            labels.push(format!("Size: {size}"));
            labels.push(format!(
                "Modified: {}",
                entry
                    .meta
                    .and_then(|m| format_modified(m.modified))
                    .unwrap_or_else(|| "Unknown".to_string())
            ));
            labels.push(format!(
                "Permissions: {}",
                entry
                    .meta
                    .map(|m| format_permissions(m.mode))
                    .unwrap_or_else(|| "Unknown".to_string())
            ));
            if entry.kind == EntryKind::Symlink {
                labels.push(format!(
                    "Target: {}",
                    entry
                        .link_target
                        .as_ref()
                        .map(|target| crate::fs::sanitize_os_str(target))
                        .unwrap_or_else(|| "Unknown".to_string())
                ));
            }
            if entry.meta.is_none() {
                labels.push("Metadata unavailable — entry changed or unreadable".to_string());
            }
        }
        None => {
            labels.push("No item selected".to_string());
            labels.push(format!(
                "Folder: {}",
                display_path(&state.dir.path, Some(&state.home))
            ));
            labels.push(match &state.dir.status {
                DirStatus::Loading => "Items: counting…".to_string(),
                DirStatus::Failed(err) => format!("Unavailable: {}", err.title()),
                DirStatus::Loaded => {
                    let n = state.dir.visible_len();
                    let hidden = state.dir.hidden_count;
                    let mut items = if n == 1 {
                        "1 item".to_string()
                    } else {
                        format!("{n} items")
                    };
                    if !state.show_hidden && hidden > 0 {
                        items.push_str(&format!(" ({hidden} hidden)"));
                    }
                    format!("Items: {items}")
                }
            });
        }
    }
    labels
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::places::{Place, PlaceId};
    use crate::fs::scan::ScanOutcome;
    use crate::fs::{Entry, EntryMeta};
    use crate::state::{AppState, ContextMenuState, MenuTarget, build_menu_items};
    use crate::text::TextEngine;
    use crate::theme::Palette;
    use crate::ui::build_frame;
    use std::ffi::OsString;
    use std::path::PathBuf;

    fn test_state() -> AppState {
        let places = vec![
            Place {
                id: PlaceId::Home,
                label: "Home".into(),
                path: PathBuf::from("/home/t"),
            },
            Place {
                id: PlaceId::Documents,
                label: "Documents".into(),
                path: PathBuf::from("/home/t/Documents"),
            },
            Place {
                id: PlaceId::FileSystem,
                label: "File System".into(),
                path: PathBuf::from("/"),
            },
        ];
        let theme = crate::theme::Theme {
            palette: Palette::signature_dark(),
            origin: crate::theme::ThemeOrigin::Fallback {
                reason: "test".into(),
            },
        };
        let mut state = AppState::new(
            PathBuf::from("/home/t"),
            places,
            theme,
            PathBuf::from("/home/t/Documents"),
        );
        state.viewport = (1440.0, 900.0);
        state.dir.append_entries(vec![
            Entry {
                name: OsString::from("alpha.txt"),
                kind: EntryKind::File,
                meta: Some(EntryMeta {
                    len: 12,
                    modified: None,
                    mode: 0o644,
                }),
                kind_label: "Text document",
                link_target: None,
            },
            Entry {
                name: OsString::from("docs"),
                kind: EntryKind::Directory,
                meta: Some(EntryMeta {
                    len: 4096,
                    modified: None,
                    mode: 0o755,
                }),
                kind_label: "Folder",
                link_target: None,
            },
        ]);
        state.dir.complete(ScanOutcome {
            fatal: None,
            partial: None,
            order: Some(vec![0, 1]),
        });
        state.dir.select_single(Some(0));
        state
    }

    #[test]
    fn tree_exposes_roles_names_selection_and_focus() {
        let state = test_state();
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let update = build_tree_update(&state, &frame.layout);
        let row_id = row_node(state.dir.generation, state.dir.content_revision, 0);
        assert_eq!(update.focus, row_id, "primary row holds focus");
        let find = |id: NodeId| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
        let root = find(ROOT).expect("root");
        assert_eq!(root.role(), Role::Window);
        assert!(root.label().unwrap_or("").starts_with("ZET Files"));
        let list = find(LIST).expect("list");
        assert_eq!(list.role(), Role::ListBox);
        assert!(list.label().unwrap_or("").contains("2 items"));
        let row = find(row_id).expect("row 0");
        assert_eq!(row.role(), Role::ListItem);
        assert_eq!(row.label(), Some("alpha.txt"));
        assert_eq!(row.is_selected(), Some(true));
        let doc = find(row_node(
            state.dir.generation,
            state.dir.content_revision,
            1,
        ))
        .expect("row 1");
        assert_eq!(doc.label(), Some("docs"));
        assert_ne!(doc.is_selected(), Some(true));
        assert!(doc.supports_action(Action::Click));
        let back = find(BACK).expect("back");
        assert!(back.is_disabled(), "back disabled without history");
        let forward = find(FORWARD).expect("forward");
        assert!(forward.is_disabled(), "forward disabled without history");
        assert_eq!(back.role(), Role::Button);
        let view_grid = find(VIEW_GRID).expect("view grid");
        assert_eq!(view_grid.toggled(), Some(Toggled::False));
        let hidden = find(HIDDEN_TOGGLE).expect("hidden toggle");
        assert_eq!(hidden.toggled(), Some(Toggled::False));
        let edit = find(EDIT_PATH).expect("edit path");
        assert_eq!(edit.role(), Role::Button);
        let inspector = find(INSPECTOR).expect("inspector");
        assert_eq!(inspector.role(), Role::Group);
        let status = find(STATUS).expect("status");
        assert_eq!(status.role(), Role::Status);
        assert!(status.label().unwrap_or("").contains("2 items"));
        // Inspector labels include actual metadata.
        let labels: Vec<String> = (0..8)
            .filter_map(|i| find(inspector_label_node(i)))
            .filter_map(|n| n.label().map(|s| s.to_string()))
            .collect();
        assert!(labels.iter().any(|l| l.contains("alpha.txt")));
        assert!(labels.iter().any(|l| l.contains("Text document")));
        assert!(labels.iter().any(|l| l.contains("12 bytes")));
        assert!(
            labels
                .iter()
                .any(|l| l.contains("Permissions: rw-r--r-- (644)"))
        );
    }

    #[test]
    fn tree_tracks_navigation_state_changes() {
        let mut state = test_state();
        state.back.push(PathBuf::from("/home/t"));
        state.dir.clear_selection();
        state.focus = FocusRegion::Rail;
        state.rail_cursor = 1;
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let update = build_tree_update(&state, &frame.layout);
        assert_eq!(update.focus, rail_item_node(1));
        let find = |id: NodeId| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
        assert!(!find(BACK).unwrap().is_disabled());
        assert!(find(FORWARD).unwrap().is_disabled());
        let rail = find(RAIL).expect("rail");
        assert_eq!(rail.role(), Role::Navigation);
        assert_eq!(find(rail_item_node(1)).unwrap().is_selected(), Some(true));
        assert_eq!(
            find(LIST).unwrap().label(),
            Some("Files in ~/Documents — 2 items")
        );
        assert_ne!(
            find(row_node(
                state.dir.generation,
                state.dir.content_revision,
                0
            ))
            .unwrap()
            .is_selected(),
            Some(true)
        );
    }

    #[test]
    fn error_state_is_exposed_not_as_empty() {
        let mut state = test_state();
        state.dir.entries.clear();
        state.dir.visible.clear();
        state.dir.status = DirStatus::Failed(crate::fs::ScanError {
            kind: crate::fs::ScanErrorKind::PermissionDenied,
            message: "Permission denied (os error 13)".into(),
        });
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let update = build_tree_update(&state, &frame.layout);
        let state_node = update
            .nodes
            .iter()
            .find(|(id, _)| *id == LIST_STATE)
            .map(|(_, n)| n)
            .expect("state node");
        assert!(
            state_node
                .label()
                .unwrap_or("")
                .contains("Permission denied")
        );
    }

    #[test]
    fn hidden_filter_updates_counts_and_stales_old_row_actions() {
        let mut state = test_state();
        state.dir.append_entries(vec![Entry {
            name: OsString::from(".dot"),
            kind: EntryKind::File,
            meta: None,
            kind_label: "File",
            link_target: None,
        }]);
        state.dir.complete(ScanOutcome {
            fatal: None,
            partial: None,
            order: Some(vec![0, 1, 2]),
        });
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let update = build_tree_update(&state, &frame.layout);
        let find = |id: NodeId| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
        let list = find(LIST).unwrap();
        assert!(list.label().unwrap().contains("2 items"));
        assert!(list.label().unwrap().contains("1 hidden"));
        assert!(
            find(row_node(
                state.dir.generation,
                state.dir.content_revision,
                2
            ))
            .is_none()
        );
        let old_action = row_node(state.dir.generation, state.dir.content_revision, 0);
        assert_eq!(resolve_row_action(&state, old_action), Some(0));

        assert!(state.set_show_hidden(true));
        assert_eq!(
            resolve_row_action(&state, old_action),
            None,
            "stale row action rejected after filter change"
        );
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let update = build_tree_update(&state, &frame.layout);
        let find = |id: NodeId| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
        assert!(find(LIST).unwrap().label().unwrap().contains("3 items"));
        assert!(
            resolve_row_action(
                &state,
                row_node(state.dir.generation, state.dir.content_revision, 2)
            )
            .is_some()
        );

        // Navigating to a fresh directory with the same local revision still
        // rejects the previous directory's queued row action.
        let mut other = test_state();
        other.dir = crate::state::DirState::new(PathBuf::from("/home/t/other"));
        other.dir.generation = 2;
        other.dir.append_entries(vec![Entry {
            name: OsString::from("x"),
            kind: EntryKind::File,
            meta: None,
            kind_label: "File",
            link_target: None,
        }]);
        assert_eq!(resolve_row_action(&other, old_action), None);
        let new_action = row_node(other.dir.generation, other.dir.content_revision, 0);
        assert_eq!(resolve_row_action(&other, new_action), Some(0));
    }

    #[test]
    fn multi_selection_and_grid_rows_are_exposed() {
        let mut state = test_state();
        state.dir.select_all_visible();
        state.view = ViewMode::Grid;
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let update = build_tree_update(&state, &frame.layout);
        let find = |id: NodeId| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
        assert_eq!(
            find(row_node(
                state.dir.generation,
                state.dir.content_revision,
                0
            ))
            .unwrap()
            .is_selected(),
            Some(true)
        );
        assert_eq!(
            find(row_node(
                state.dir.generation,
                state.dir.content_revision,
                1
            ))
            .unwrap()
            .is_selected(),
            Some(true)
        );
        let labels: Vec<String> = (0..8)
            .filter_map(|i| find(inspector_label_node(i)))
            .filter_map(|n| n.label().map(|s| s.to_string()))
            .collect();
        assert!(labels.iter().any(|l| l.contains("2 items selected")));
        assert!(labels.iter().any(|l| l.contains("1 folder")));
        assert!(labels.iter().any(|l| l.contains("1 file")));
    }

    #[test]
    fn context_menu_nodes_expose_actions_and_validate_current_menu() {
        let mut state = test_state();
        let target = MenuTarget::Entry(OsString::from("docs"));
        let items = build_menu_items(&state, &target);
        assert!(!items.is_empty());
        state.menu = Some(ContextMenuState {
            target,
            anchor: (300.0, 200.0),
            items,
            hovered: None,
            revision: 1,
        });
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let update = build_tree_update(&state, &frame.layout);
        let find = |id: NodeId| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
        let menu = find(MENU).expect("menu node");
        assert_eq!(menu.role(), Role::Menu);
        let first = find(menu_item_node(&state, 0)).expect("menu item 0");
        assert_eq!(first.role(), Role::MenuItem);
        assert!(first.supports_action(Action::Click));
        assert_eq!(
            resolve_menu_action(&state, menu_item_node(&state, 0)),
            Some(0)
        );
        let count = state.menu.as_ref().unwrap().items.len();
        assert_eq!(
            resolve_menu_action(&state, menu_item_node(&state, count)),
            None
        );

        // A stale item node from an earlier menu open is rejected even if the
        // new menu is at the same index and item count.
        let old_menu_node = menu_item_node(&state, 0);
        state.menu.as_mut().unwrap().revision = 2;
        assert_eq!(resolve_menu_action(&state, old_menu_node), None);
        assert_eq!(
            resolve_menu_action(&state, menu_item_node(&state, 0)),
            Some(0)
        );
        // Directory content changes also invalidate queued menu actions.
        let current_menu_node = menu_item_node(&state, 0);
        state.dir.content_revision = state.dir.content_revision.wrapping_add(1);
        assert_eq!(
            resolve_menu_action(&state, current_menu_node),
            None,
            "stale menu action after content revision change"
        );
        state.menu = None;
        assert_eq!(resolve_menu_action(&state, menu_item_node(&state, 0)), None);
    }

    #[test]
    fn stale_breadcrumb_actions_are_rejected_by_revision_and_layout() {
        let mut state = test_state();
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        assert!(!frame.layout.crumbs.is_empty());
        let old_crumb = crumb_node(&state, &frame.layout, 0);
        assert_eq!(
            resolve_crumb_action(&state, &frame.layout, old_crumb),
            Some(0)
        );
        assert_eq!(
            resolve_crumb_action(
                &state,
                &frame.layout,
                crumb_node(&state, &frame.layout, frame.layout.crumbs.len())
            ),
            None
        );

        // Navigation generation change invalidates the old breadcrumb node.
        state.dir.generation = state.dir.generation.wrapping_add(1);
        let frame_nav = build_frame(&state, &mut text, (1440.0, 900.0));
        assert_eq!(
            resolve_crumb_action(&state, &frame_nav.layout, old_crumb),
            None
        );

        // A different path/crumb set at the same generation invalidates old
        // nodes instead of navigating to whichever crumb now sits at index 0.
        let mut other = test_state();
        let frame_before = build_frame(&other, &mut text, (1440.0, 900.0));
        let stale_crumb = crumb_node(&other, &frame_before.layout, 0);
        other.dir.path = PathBuf::from("/home/t/Documents/deep/nested/project");
        let frame_after = build_frame(&other, &mut text, (1440.0, 900.0));
        assert_eq!(
            resolve_crumb_action(&other, &frame_after.layout, stale_crumb),
            None
        );
        let fresh_crumb = crumb_node(&other, &frame_after.layout, 0);
        assert_eq!(
            resolve_crumb_action(&other, &frame_after.layout, fresh_crumb),
            Some(0)
        );
    }

    #[test]
    fn path_editor_is_exposed_as_text_input() {
        let mut state = test_state();
        state.path_edit = Some(crate::state::PathEdit::new("/home/t/Documents".into()));
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let update = build_tree_update(&state, &frame.layout);
        let find = |id: NodeId| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
        let edit = find(PATH_EDIT).expect("path edit node");
        assert_eq!(edit.role(), Role::TextInput);
        assert_eq!(edit.value(), Some("/home/t/Documents"));
        assert_eq!(update.focus, PATH_EDIT);
        assert!(find(EDIT_PATH).is_none());
    }
}
