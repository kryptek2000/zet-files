//! Signature Edition Explorer shell built as a resolution-independent scene
//! plus a hit-test layout snapshot. Pure function of `AppState` + `TextEngine`:
//! no filesystem access, no windowing calls, no timers.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use crate::commands;
use crate::fs::places::PlaceId;
use crate::fs::{
    EntryKind, ScanError, SortColumn, display_path, format_modified, format_permissions,
    format_size_column, format_size_detail, sanitize_os_str,
};
use crate::icons::IconId;
use crate::navigator::NavigatorMatch;
use crate::power::{
    CollectionSection, CompareTransfer, DuplicateRow, PowerAction, PowerField, PowerTab,
};
use crate::preview::{MdBlockKind, PreviewData, SyntaxClass};
use crate::scene::{Fill, Layer, Rect, RectPrim, Rgba, Scene};
use crate::state::{
    AppState, DialogKind, DirStatus, FocusRegion, GRID_CARD_H, GRID_GAP, GRID_ROW_HEIGHT, PaneSide,
    PathEdit, ROW_HEIGHT, RailEntry, RailRow, SelectionSummary, Target, ViewMode,
    active_place_index, is_trash_path, rail_row_height, rail_rows,
};
use crate::text::{ShapedText, TextAlign, TextEngine, TextStyle};
use crate::theme::{Palette, Rgb};

pub const RAIL_DOCK_MIN_WIDTH: f32 = 960.0;
pub const INSPECTOR_DOCK_MIN_WIDTH: f32 = 1080.0;

const OUTER: f32 = 12.0;
const TOP_MARGIN: f32 = 10.0;
const BOTTOM_MARGIN: f32 = 10.0;
const TOPBAR_H: f32 = 62.0;
const TABBAR_H: f32 = 36.0;
const STATUS_H: f32 = 40.0;
const GAP: f32 = 12.0;
const PANEL_RADIUS: f32 = 14.0;
const RAIL_W: f32 = 236.0;
const INSPECTOR_W: f32 = 304.0;
const CONTENT_HEADER_H: f32 = 36.0;
const MENU_ITEM_H: f32 = 30.0;
const MENU_PAD: f32 = 6.0;
const TIGHT_BELOW: f32 = 640.0;
const COMPACT_BELOW: f32 = 720.0;
const BRAND_TEXT_MIN: f32 = 800.0;
const REFRESH_BUTTON_MIN: f32 = 900.0;
const WHITE: Rgb = Rgb::new(255, 255, 255);

const COMMANDER_INACTIVE_PAD: f32 = 6.0;
const COMMANDER_INACTIVE_TOP: f32 = 40.0;
const COMMANDER_LIST_HEADER_H: f32 = 26.0;
const COMMANDER_LIST_TOP_GAP: f32 = 3.0;
const COMMANDER_LIST_ROW_H: f32 = 32.0;
const COMMANDER_GRID_MIN_W: f32 = 136.0;
const COMMANDER_GRID_MAX_COLS: usize = 5;
const COMMANDER_GRID_GAP: f32 = 8.0;
const COMMANDER_GRID_CARD_H: f32 = 112.0;

/// Body rectangle inside an inactive Commander pane (below its header).
pub fn commander_inactive_body(rect: Rect) -> Rect {
    Rect::new(
        rect.x + COMMANDER_INACTIVE_PAD,
        rect.y + COMMANDER_INACTIVE_TOP,
        (rect.w - COMMANDER_INACTIVE_PAD * 2.0).max(20.0),
        (rect.h - COMMANDER_INACTIVE_TOP - COMMANDER_INACTIVE_PAD).max(20.0),
    )
}

/// Visible grid/list viewport `(cols, rows)` of the inactive Commander pane.
/// Shared by rendering and automatic target reveal so both use identical
/// geometry.
pub fn commander_inactive_viewport(rect: Rect, view: ViewMode) -> (usize, usize) {
    let body = commander_inactive_body(rect);
    match view {
        ViewMode::List => {
            let list_y = body.y + COMMANDER_LIST_HEADER_H + COMMANDER_LIST_TOP_GAP;
            let list_h = (body.bottom() - list_y).max(1.0);
            let rows = ((list_h / COMMANDER_LIST_ROW_H).floor() as usize).max(1);
            (1, rows)
        }
        ViewMode::Grid => {
            let cols = (((body.w + 10.0) / COMMANDER_GRID_MIN_W).floor() as usize)
                .clamp(1, COMMANDER_GRID_MAX_COLS);
            let rows =
                ((body.h / (COMMANDER_GRID_CARD_H + COMMANDER_GRID_GAP)).floor() as usize).max(1);
            (cols, rows)
        }
    }
}

#[derive(Debug, Clone)]
pub struct Crumb {
    pub rect: Rect,
    pub path: PathBuf,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct MenuLayout {
    pub rect: Rect,
    pub items: Vec<Rect>,
}

#[derive(Debug, Clone)]
pub struct DialogLayout {
    pub rect: Rect,
    pub field: Option<Rect>,
    pub buttons: Vec<Rect>,
    pub apply_all: Option<Rect>,
}

#[derive(Debug, Clone)]
pub struct OpsLayout {
    pub rect: Rect,
    pub close: Rect,
    pub cancel_buttons: Vec<(u64, Rect)>,
}

#[derive(Debug, Clone)]
pub struct OpenWithLayout {
    pub rect: Rect,
    pub close: Rect,
    pub items: Vec<(usize, Rect)>,
    pub buttons: Vec<Rect>,
}

#[derive(Debug, Clone)]
pub struct PropertiesLayout {
    pub rect: Rect,
    pub close: Rect,
}

#[derive(Debug, Clone)]
pub struct ArchiveLayout {
    pub rect: Rect,
    pub close: Rect,
    pub items: Vec<(usize, Rect)>,
    pub buttons: Vec<Rect>,
}

#[derive(Debug, Clone)]
pub struct LensLayout {
    pub rect: Rect,
    pub close: Rect,
    pub zoom_in: Option<Rect>,
    pub zoom_out: Option<Rect>,
    pub page_prev: Option<Rect>,
    pub page_next: Option<Rect>,
    pub content: Rect,
}

#[derive(Debug, Clone)]
pub struct NavigatorLayout {
    pub rect: Rect,
    pub close: Rect,
    pub field: Rect,
    pub root_field: Rect,
    pub mode_toggle: Rect,
    pub hidden_toggle: Rect,
    pub items: Vec<(usize, Rect)>,
}

#[derive(Debug, Clone)]
pub struct PaletteLayout {
    pub rect: Rect,
    pub close: Rect,
    pub field: Rect,
    pub items: Vec<(usize, Rect)>,
}

#[derive(Debug, Clone)]
pub struct PowerLayout {
    pub rect: Rect,
    pub fields: Vec<(PowerField, Rect)>,
    pub controls: Vec<(PowerAction, Rect)>,
    pub control_labels: Vec<String>,
    pub rows: Vec<(PowerAction, Rect)>,
    pub storage_tiles: Vec<(usize, Rect)>,
}

pub struct Layout {
    pub viewport: (f32, f32),
    pub topbar: Rect,
    pub tab_bar: Rect,
    pub tabs: Vec<(usize, Rect)>,
    pub tab_closes: Vec<(usize, Rect)>,
    pub tab_new: Rect,
    pub search_toggle: Rect,
    pub search_active: bool,
    pub back: Rect,
    pub forward: Rect,
    pub up: Rect,
    pub refresh: Option<Rect>,
    pub rail_toggle: Option<Rect>,
    pub inspector_toggle: Rect,
    pub view_list: Rect,
    pub view_grid: Rect,
    pub hidden_toggle: Rect,
    pub breadcrumb: Rect,
    pub path_edit_active: bool,
    pub crumbs: Vec<Crumb>,
    pub rail: Option<Rect>,
    pub rail_collapse: Option<Rect>,
    pub rail_items: Vec<(usize, Rect)>,
    pub rail_bookmarks: Vec<(usize, Rect)>,
    pub rail_recents: Vec<(usize, Rect)>,
    pub rail_devices: Vec<(usize, Rect)>,
    pub rail_power: Vec<(PowerAction, Rect)>,
    pub rail_area: Option<Rect>,
    pub rail_content_h: f32,
    pub rail_scroll_used: f32,
    pub content: Rect,
    pub list_header_hits: Vec<(SortColumn, Rect)>,
    /// Items viewport for the active view (list rows or grid cells area).
    pub list_area: Rect,
    pub row_first: usize,
    /// Number of visible list rows or grid rows.
    pub visible_rows: usize,
    /// Grid column count (1 in list view).
    pub grid_cols: usize,
    pub grid_cell_w: f32,
    pub scrollbar_track: Option<Rect>,
    pub scrollbar_thumb: Option<Rect>,
    pub inspector: Option<Rect>,
    pub inspector_collapse: Option<Rect>,
    pub status: Rect,
    pub status_text: String,
    pub scrim: Option<Rect>,
    pub rail_overlay: bool,
    pub inspector_overlay: bool,
    pub rail_docked: bool,
    pub inspector_docked: bool,
    pub menu: Option<MenuLayout>,
    pub dialog: Option<DialogLayout>,
    pub open_with: Option<OpenWithLayout>,
    pub properties: Option<PropertiesLayout>,
    pub archive: Option<ArchiveLayout>,
    pub ops: Option<OpsLayout>,
    pub ops_button: Rect,
    pub lens: Option<LensLayout>,
    pub navigator: Option<NavigatorLayout>,
    pub palette: Option<PaletteLayout>,
    pub commander_panes: Vec<(PaneSide, Rect)>,
    pub commander_divider: Option<Rect>,
    pub commander_copy_other: Option<Rect>,
    pub commander_move_other: Option<Rect>,
    pub commander_inactive_items: Vec<(usize, Rect)>,
    pub power: Option<PowerLayout>,
}

pub struct Frame {
    pub scene: Scene,
    pub layout: Layout,
}

impl Layout {
    fn new(viewport: (f32, f32)) -> Self {
        Self {
            viewport,
            topbar: Rect::new(0.0, 0.0, 0.0, 0.0),
            tab_bar: Rect::new(0.0, 0.0, 0.0, 0.0),
            tabs: Vec::new(),
            tab_closes: Vec::new(),
            tab_new: Rect::new(0.0, 0.0, 0.0, 0.0),
            search_toggle: Rect::new(0.0, 0.0, 0.0, 0.0),
            search_active: false,
            back: Rect::new(0.0, 0.0, 0.0, 0.0),
            forward: Rect::new(0.0, 0.0, 0.0, 0.0),
            up: Rect::new(0.0, 0.0, 0.0, 0.0),
            refresh: None,
            rail_toggle: None,
            inspector_toggle: Rect::new(0.0, 0.0, 0.0, 0.0),
            view_list: Rect::new(0.0, 0.0, 0.0, 0.0),
            view_grid: Rect::new(0.0, 0.0, 0.0, 0.0),
            hidden_toggle: Rect::new(0.0, 0.0, 0.0, 0.0),
            breadcrumb: Rect::new(0.0, 0.0, 0.0, 0.0),
            path_edit_active: false,
            crumbs: Vec::new(),
            rail: None,
            rail_collapse: None,
            rail_items: Vec::new(),
            rail_bookmarks: Vec::new(),
            rail_recents: Vec::new(),
            rail_devices: Vec::new(),
            rail_power: Vec::new(),
            rail_area: None,
            rail_content_h: 0.0,
            rail_scroll_used: 0.0,
            content: Rect::new(0.0, 0.0, 0.0, 0.0),
            list_header_hits: Vec::new(),
            list_area: Rect::new(0.0, 0.0, 0.0, 0.0),
            row_first: 0,
            visible_rows: 1,
            grid_cols: 1,
            grid_cell_w: 180.0,
            scrollbar_track: None,
            scrollbar_thumb: None,
            inspector: None,
            inspector_collapse: None,
            status: Rect::new(0.0, 0.0, 0.0, 0.0),
            status_text: String::new(),
            scrim: None,
            rail_overlay: false,
            inspector_overlay: false,
            rail_docked: false,
            inspector_docked: false,
            menu: None,
            dialog: None,
            open_with: None,
            properties: None,
            archive: None,
            ops: None,
            ops_button: Rect::new(0.0, 0.0, 0.0, 0.0),
            lens: None,
            navigator: None,
            palette: None,
            commander_panes: Vec::new(),
            commander_divider: None,
            commander_copy_other: None,
            commander_move_other: None,
            commander_inactive_items: Vec::new(),
            power: None,
        }
    }

    /// Maximum number of items visible at once in the current view.
    pub fn visible_item_capacity(&self, state: &AppState) -> usize {
        match state.view {
            ViewMode::List => self.visible_rows,
            ViewMode::Grid => self.visible_rows.max(1) * self.grid_cols.max(1),
        }
    }

    /// Visible position under a logical point in the items area.
    pub fn item_at(&self, state: &AppState, x: f32, y: f32) -> Option<usize> {
        let visible_len = state.dir.visible_len();
        if visible_len == 0 || !self.list_area.contains(x, y) {
            return None;
        }
        let offset_y = y - self.list_area.y;
        if offset_y < 0.0 {
            return None;
        }
        match state.view {
            ViewMode::List => {
                let row = (offset_y / ROW_HEIGHT).floor() as usize;
                if row >= self.visible_rows {
                    return None;
                }
                let pos = self.row_first + row;
                (pos < visible_len).then_some(pos)
            }
            ViewMode::Grid => {
                let row = (offset_y / GRID_ROW_HEIGHT).floor() as usize;
                if row >= self.visible_rows {
                    return None;
                }
                if offset_y - row as f32 * GRID_ROW_HEIGHT > GRID_CARD_H {
                    return None;
                }
                let pitch = self.grid_cell_w + GRID_GAP;
                let col = ((x - self.list_area.x) / pitch).floor();
                if col < 0.0 || col as usize >= self.grid_cols {
                    return None;
                }
                let col = col as usize;
                let left = self.list_area.x + col as f32 * pitch;
                if x > left + self.grid_cell_w {
                    return None;
                }
                let pos = (self.row_first + row) * self.grid_cols + col;
                (pos < visible_len).then_some(pos)
            }
        }
    }

    /// Slot rectangle (logical) for a visible position in the current view.
    pub fn item_rect(&self, state: &AppState, pos: usize) -> Option<Rect> {
        if pos >= state.dir.visible_len() {
            return None;
        }
        match state.view {
            ViewMode::List => {
                let row = pos.checked_sub(self.row_first)?;
                if row >= self.visible_rows {
                    return None;
                }
                Some(Rect::new(
                    self.list_area.x,
                    self.list_area.y + row as f32 * ROW_HEIGHT,
                    self.list_area.w,
                    ROW_HEIGHT,
                ))
            }
            ViewMode::Grid => {
                let cols = self.grid_cols.max(1);
                let row = pos / cols;
                let col = pos % cols;
                if row < self.row_first || row >= self.row_first + self.visible_rows {
                    return None;
                }
                Some(Rect::new(
                    self.list_area.x + col as f32 * (self.grid_cell_w + GRID_GAP),
                    self.list_area.y + (row - self.row_first) as f32 * GRID_ROW_HEIGHT,
                    self.grid_cell_w,
                    GRID_CARD_H,
                ))
            }
        }
    }

    pub fn rail_max_scroll(&self) -> f32 {
        match self.rail_area {
            Some(area) => (self.rail_content_h - area.h).max(0.0),
            None => 0.0,
        }
    }
}

// ---------------------------------------------------------------------------
// Pure entry helpers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct CrumbDef {
    label: String,
    path: PathBuf,
    is_home: bool,
}

fn build_crumb_defs(home: &Path, current: &Path) -> Vec<CrumbDef> {
    let mut defs = Vec::new();
    if is_trash_path(current) {
        defs.push(CrumbDef {
            label: "Trash".to_string(),
            path: current.to_path_buf(),
            is_home: false,
        });
        return defs;
    }
    if current == home {
        defs.push(CrumbDef {
            label: "Home".to_string(),
            path: home.to_path_buf(),
            is_home: true,
        });
        return defs;
    }
    if let Ok(rest) = current.strip_prefix(home) {
        defs.push(CrumbDef {
            label: "Home".to_string(),
            path: home.to_path_buf(),
            is_home: true,
        });
        let mut acc = home.to_path_buf();
        for component in rest.components() {
            if let Component::Normal(name) = component {
                acc.push(name);
                defs.push(CrumbDef {
                    label: sanitize_os_str(name),
                    path: acc.clone(),
                    is_home: false,
                });
            }
        }
        return defs;
    }
    // Outside the home directory: start at the filesystem root.
    defs.push(CrumbDef {
        label: "Root".to_string(),
        path: PathBuf::from("/"),
        is_home: false,
    });
    let mut acc = PathBuf::from("/");
    for component in current.components() {
        if let Component::Normal(name) = component {
            acc.push(name);
            defs.push(CrumbDef {
                label: sanitize_os_str(name),
                path: acc.clone(),
                is_home: false,
            });
        }
    }
    defs
}

pub fn parent_path(path: &Path) -> Option<&Path> {
    path.parent()
}

// ---------------------------------------------------------------------------
// Hit testing
// ---------------------------------------------------------------------------

/// Resolve a logical position to an interactive target using the layout from
/// the last built frame. An open context menu is modal for left clicks.
pub fn hit_test(layout: &Layout, state: &AppState, x: f32, y: f32) -> Option<Target> {
    hit_test_inner(layout, state, x, y, true)
}

/// Hit test ignoring an open menu (used for right-click retargeting).
pub fn hit_test_base(layout: &Layout, state: &AppState, x: f32, y: f32) -> Option<Target> {
    hit_test_inner(layout, state, x, y, false)
}

fn hit_test_inner(
    layout: &Layout,
    state: &AppState,
    x: f32,
    y: f32,
    include_menu: bool,
) -> Option<Target> {
    if state.power.is_some()
        && let Some(power) = &layout.power
    {
        for (field, rect) in &power.fields {
            if rect.contains(x, y) {
                return Some(Target::Power(PowerAction::FocusField(*field)));
            }
        }
        for (action, rect) in &power.rows {
            if rect.contains(x, y) {
                return Some(Target::Power(*action));
            }
        }
        for (action, rect) in &power.controls {
            if rect.contains(x, y) {
                return Some(Target::Power(*action));
            }
        }
        for (id, rect) in &power.storage_tiles {
            if rect.contains(x, y) {
                return Some(Target::Power(PowerAction::StorageNode(*id)));
            }
        }
        if power.rect.contains(x, y) {
            return None;
        }
        return Some(Target::Power(PowerAction::Close));
    }
    if state.palette.is_some()
        && let Some(palette) = &layout.palette
    {
        if palette.field.contains(x, y) {
            return Some(Target::PaletteField);
        }
        for (index, rect) in &palette.items {
            if rect.contains(x, y) {
                return Some(Target::PaletteItem(*index));
            }
        }
        return Some(Target::PaletteClose);
    }
    if state.navigator.is_some()
        && let Some(nav) = &layout.navigator
    {
        if nav.close.contains(x, y) {
            return Some(Target::NavigatorClose);
        }
        if nav.field.contains(x, y) {
            return Some(Target::NavigatorField);
        }
        if nav.root_field.contains(x, y) {
            return Some(Target::NavigatorRootField);
        }
        if nav.mode_toggle.contains(x, y) {
            return Some(Target::NavigatorModeToggle);
        }
        if nav.hidden_toggle.contains(x, y) {
            return Some(Target::NavigatorHiddenToggle);
        }
        for (index, rect) in &nav.items {
            if rect.contains(x, y) {
                return Some(Target::NavigatorItem(*index));
            }
        }
        if nav.rect.contains(x, y) {
            return None;
        }
        return Some(Target::NavigatorClose);
    }

    // Modal dialogs (including conflict resolution) capture all pointer input.
    if state.dialog.is_some() || state.conflict.is_some() {
        if let Some(dialog) = &layout.dialog {
            for (index, rect) in dialog.buttons.iter().enumerate() {
                if rect.contains(x, y) {
                    return Some(Target::DialogButton(index));
                }
            }
            if let Some(apply) = dialog.apply_all
                && apply.contains(x, y)
            {
                return Some(Target::DialogApplyAll);
            }
            if let Some(field) = dialog.field
                && field.contains(x, y)
            {
                return Some(Target::DialogField);
            }
        }
        return Some(Target::CloseMenu);
    }
    if state.open_with.is_some()
        && let Some(ow) = &layout.open_with
    {
        if ow.close.contains(x, y) {
            return Some(Target::OpenWithClose);
        }
        for (index, rect) in &ow.items {
            if rect.contains(x, y) {
                return Some(Target::OpenWithItem(*index));
            }
        }
        for (index, rect) in ow.buttons.iter().enumerate() {
            if rect.contains(x, y) {
                return Some(Target::OpenWithButton(index));
            }
        }
        if ow.rect.contains(x, y) {
            return None;
        }
        return Some(Target::CloseModal);
    }
    if state.properties.is_some()
        && let Some(props) = &layout.properties
    {
        if props.close.contains(x, y) {
            return Some(Target::PropertiesClose);
        }
        if props.rect.contains(x, y) {
            return None;
        }
        return Some(Target::CloseModal);
    }
    if state.archive_browser.is_some()
        && let Some(archive) = &layout.archive
    {
        if archive.close.contains(x, y) {
            return Some(Target::ArchiveClose);
        }
        for (index, rect) in &archive.items {
            if rect.contains(x, y) {
                return Some(Target::ArchiveItem(*index));
            }
        }
        for (index, rect) in archive.buttons.iter().enumerate() {
            if rect.contains(x, y) {
                return Some(Target::ArchiveButton(index));
            }
        }
        if archive.rect.contains(x, y) {
            return None;
        }
        return Some(Target::CloseModal);
    }
    if state.ops.open
        && let Some(ops) = &layout.ops
    {
        if ops.close.contains(x, y) {
            return Some(Target::OpsClose);
        }
        for (job_id, rect) in &ops.cancel_buttons {
            if rect.contains(x, y) {
                return Some(Target::OpsCancel(*job_id));
            }
        }
        if ops.rect.contains(x, y) {
            return Some(Target::CloseMenu);
        }
        // Non-modal progress center: clicks outside the panel reach the
        // explorer underneath so navigation/selection continue during jobs.
    }
    if include_menu && let Some(menu) = &layout.menu {
        for (index, rect) in menu.items.iter().enumerate() {
            if rect.contains(x, y) {
                return Some(Target::MenuItem(index));
            }
        }
        return Some(Target::CloseMenu);
    }

    if state.lens.open
        && let Some(lens) = &layout.lens
        && lens.rect.contains(x, y)
    {
        if lens.close.contains(x, y) {
            return Some(Target::LensClose);
        }
        if lens.zoom_in.is_some_and(|r| r.contains(x, y)) {
            return Some(Target::LensZoomIn);
        }
        if lens.zoom_out.is_some_and(|r| r.contains(x, y)) {
            return Some(Target::LensZoomOut);
        }
        if lens.page_prev.is_some_and(|r| r.contains(x, y)) {
            return Some(Target::LensPagePrev);
        }
        if lens.page_next.is_some_and(|r| r.contains(x, y)) {
            return Some(Target::LensPageNext);
        }
        return None;
    }

    if state.commander.enabled {
        if layout.commander_divider.is_some_and(|r| r.contains(x, y)) {
            return Some(Target::CommanderDivider);
        }
        if layout
            .commander_copy_other
            .is_some_and(|r| r.contains(x, y))
        {
            return Some(Target::CommanderCopyOther);
        }
        if layout
            .commander_move_other
            .is_some_and(|r| r.contains(x, y))
        {
            return Some(Target::CommanderMoveOther);
        }
        for (pos, rect) in &layout.commander_inactive_items {
            if rect.contains(x, y) {
                return Some(Target::InactiveItem(*pos));
            }
        }
        let active = state.commander.active;
        for (side, rect) in &layout.commander_panes {
            if *side != active && rect.contains(x, y) {
                return Some(Target::PaneFocus(*side));
            }
        }
    }

    // Top bar controls remain active even while a drawer is open.
    if layout.inspector_toggle.contains(x, y) {
        return Some(Target::InspectorToggle);
    }
    if layout.hidden_toggle.contains(x, y) {
        return Some(Target::HiddenToggle);
    }
    if let Some(rect) = layout.refresh
        && rect.contains(x, y)
    {
        return Some(Target::Refresh);
    }
    if layout.view_list.contains(x, y) {
        return Some(Target::ViewList);
    }
    if layout.view_grid.contains(x, y) {
        return Some(Target::ViewGrid);
    }
    if let Some(rect) = layout.rail_toggle
        && rect.contains(x, y)
    {
        return Some(Target::RailToggle);
    }
    if layout.search_toggle.contains(x, y) {
        return Some(Target::SearchToggle);
    }
    if layout.back.contains(x, y) && !state.back.is_empty() {
        return Some(Target::Back);
    }
    if layout.forward.contains(x, y) && !state.forward.is_empty() {
        return Some(Target::Forward);
    }
    if layout.up.contains(x, y) && state.dir.path.parent().is_some() {
        return Some(Target::Up);
    }
    if layout.ops_button.contains(x, y) {
        return Some(Target::OpsToggle);
    }
    for (index, rect) in &layout.tab_closes {
        if rect.contains(x, y) {
            return Some(Target::TabClose(*index));
        }
    }
    for (index, rect) in &layout.tabs {
        if rect.contains(x, y) {
            return Some(Target::Tab(*index));
        }
    }
    if layout.tab_new.contains(x, y) {
        return Some(Target::TabNew);
    }
    for (index, crumb) in layout.crumbs.iter().enumerate() {
        if crumb.rect.contains(x, y) {
            return Some(Target::Crumb(index));
        }
    }
    if !layout.path_edit_active && layout.breadcrumb.contains(x, y) {
        if state.search.active {
            return Some(Target::SearchField);
        }
        return Some(Target::EditPath);
    }

    let any_overlay = layout.rail_overlay || layout.inspector_overlay;
    if any_overlay {
        if let Some(inspector) = layout.inspector
            && inspector.contains(x, y)
        {
            if let Some(btn) = layout.inspector_collapse
                && btn.contains(x, y)
            {
                return Some(Target::InspectorCollapse);
            }
            return None;
        }
        if let Some(rect) = layout.rail
            && rect.contains(x, y)
        {
            if let Some(btn) = layout.rail_collapse
                && btn.contains(x, y)
            {
                return Some(Target::RailCollapse);
            }
            for (index, item) in &layout.rail_items {
                if item.contains(x, y) {
                    return Some(Target::RailItem(*index));
                }
            }
            for (index, item) in &layout.rail_bookmarks {
                if item.contains(x, y) {
                    return Some(Target::Bookmark(*index));
                }
            }
            for (index, item) in &layout.rail_recents {
                if item.contains(x, y) {
                    return Some(Target::Recent(*index));
                }
            }
            for (index, item) in &layout.rail_devices {
                if item.contains(x, y) {
                    return Some(Target::Device(*index));
                }
            }
            for (action, item) in &layout.rail_power {
                if item.contains(x, y) {
                    return Some(Target::Power(*action));
                }
            }
            return None;
        }
        if let Some(scrim) = layout.scrim
            && scrim.contains(x, y)
        {
            return Some(Target::CloseOverlays);
        }
        return None;
    }

    // Docked rail.
    if let Some(rect) = layout.rail
        && rect.contains(x, y)
    {
        if let Some(btn) = layout.rail_collapse
            && btn.contains(x, y)
        {
            return Some(Target::RailCollapse);
        }
        for (index, item) in &layout.rail_items {
            if item.contains(x, y) {
                return Some(Target::RailItem(*index));
            }
        }
        for (index, item) in &layout.rail_bookmarks {
            if item.contains(x, y) {
                return Some(Target::Bookmark(*index));
            }
        }
        for (index, item) in &layout.rail_recents {
            if item.contains(x, y) {
                return Some(Target::Recent(*index));
            }
        }
        for (index, item) in &layout.rail_devices {
            if item.contains(x, y) {
                return Some(Target::Device(*index));
            }
        }
        for (action, item) in &layout.rail_power {
            if item.contains(x, y) {
                return Some(Target::Power(*action));
            }
        }
        return None;
    }
    // Docked inspector.
    if let Some(rect) = layout.inspector
        && rect.contains(x, y)
    {
        if let Some(btn) = layout.inspector_collapse
            && btn.contains(x, y)
        {
            return Some(Target::InspectorCollapse);
        }
        return None;
    }
    // List sort headers.
    for (col, rect) in &layout.list_header_hits {
        if rect.contains(x, y) {
            return Some(Target::Sort(*col));
        }
    }
    // Scrollbar track takes precedence over the item beneath it.
    if let Some(track) = layout.scrollbar_track
        && track.contains(x, y)
    {
        return Some(Target::ScrollbarTrack);
    }
    if let Some(pos) = layout.item_at(state, x, y) {
        return Some(Target::Item(pos));
    }
    None
}

// ---------------------------------------------------------------------------
// Builder
// ---------------------------------------------------------------------------

struct Builder<'a> {
    state: &'a AppState,
    p: &'a Palette,
    text: &'a mut TextEngine,
}

impl<'a> Builder<'a> {
    fn shape(&mut self, text: &str, style: TextStyle) -> Arc<ShapedText> {
        self.text.shape(text, style)
    }

    fn draw_text_centered(
        &mut self,
        layer: &mut Layer,
        text: &str,
        style: TextStyle,
        color: Rgba,
        center_x: f32,
        top: f32,
    ) -> (f32, f32) {
        let shaped = self.text.shape(text, style);
        let w = shaped.width;
        let h = shaped.height;
        layer.text(shaped, center_x - w * 0.5, top, color);
        (w, h)
    }

    #[allow(clippy::too_many_arguments)]
    fn button(
        &mut self,
        layer: &mut Layer,
        rect: Rect,
        icon: IconId,
        icon_size: f32,
        enabled: bool,
        active: bool,
        hovered: bool,
    ) {
        let p = self.p;
        let hovered = hovered && enabled;
        let fill = if !enabled {
            p.button
        } else if hovered {
            p.button_hover
        } else if active {
            p.panel.mix(p.accent, 0.22)
        } else {
            p.button
        };
        let border = if !enabled {
            p.panel_border
        } else if active {
            p.selection_border
        } else if hovered {
            p.accent_bright
        } else {
            p.panel_border
        };
        let mut prim = RectPrim::solid(rect, 10.0, fill).border(1.0, border);
        if active {
            prim = prim.glow(3.0, p.selection_glow, 0.25);
        }
        layer.rect(prim);
        let tint = if !enabled {
            Rgba::new(p.text_faint, 0.75)
        } else if active {
            Rgba::opaque(p.accent_bright)
        } else if hovered {
            Rgba::opaque(p.text)
        } else {
            Rgba::opaque(p.text_secondary)
        };
        layer.icon(
            Rect::new(
                rect.center_x() - icon_size * 0.5,
                rect.center_y() - icon_size * 0.5,
                icon_size,
                icon_size,
            ),
            icon,
            tint,
        );
    }

    fn draw_topbar(&mut self, layer: &mut Layer, layout: &mut Layout) {
        let s = self.state;
        let p = self.p;
        let w = layout.viewport.0;
        let topbar = layout.topbar;
        let tight = w < TIGHT_BELOW;
        let compact = w < COMPACT_BELOW;
        let (btn_w, btn_h, gap, icon_size) = if tight {
            (32.0, 32.0, 4.0, 16.0)
        } else if compact {
            (36.0, 34.0, 6.0, 18.0)
        } else {
            (42.0, 40.0, 8.0, 20.0)
        };
        let btn_y = topbar.center_y() - btn_h * 0.5;

        let logo_rect = Rect::new(topbar.x + 6.0, topbar.center_y() - 17.0, 34.0, 34.0);
        layer.icon(logo_rect, IconId::Logo, Rgba::opaque(WHITE));
        let show_brand_text = w >= BRAND_TEXT_MIN;
        let mut brand_right = logo_rect.right();
        if show_brand_text {
            let style = TextStyle::sans(19.5, 700).tracked(0.085);
            let shaped = self.shape("ZET FILES", style);
            let bx = logo_rect.right() + 10.0;
            let by = topbar.center_y() - shaped.height * 0.5 - 0.5;
            brand_right = bx + shaped.width;
            layer.text(shaped, bx, by, Rgba::opaque(p.text));
        }
        let divider_x = brand_right + 14.0;
        layer.rect(
            RectPrim::solid(
                Rect::new(divider_x, topbar.center_y() - 13.0, 1.0, 26.0),
                0.5,
                p.panel_border,
            )
            .fill_alpha(0.8),
        );

        let mut x = divider_x + 12.0;
        let rail_docked = layout.rail_docked;
        if !rail_docked {
            let r = Rect::new(x, btn_y, btn_w, btn_h);
            layout.rail_toggle = Some(r);
            self.button(
                layer,
                r,
                IconId::PanelLeft,
                icon_size,
                true,
                layout.rail_docked || layout.rail_overlay,
                s.hover == Some(Target::RailToggle),
            );
            x = r.right() + gap;
        } else {
            layout.rail_toggle = None;
        }
        layout.back = Rect::new(x, btn_y, btn_w, btn_h);
        self.button(
            layer,
            layout.back,
            IconId::ArrowLeft,
            icon_size,
            !s.back.is_empty(),
            false,
            s.hover == Some(Target::Back),
        );
        x = layout.back.right() + gap;
        layout.forward = Rect::new(x, btn_y, btn_w, btn_h);
        self.button(
            layer,
            layout.forward,
            IconId::ArrowRight,
            icon_size,
            !s.forward.is_empty(),
            false,
            s.hover == Some(Target::Forward),
        );
        x = layout.forward.right() + gap;
        layout.up = Rect::new(x, btn_y, btn_w, btn_h);
        self.button(
            layer,
            layout.up,
            IconId::ArrowUp,
            icon_size,
            s.dir.path.parent().is_some(),
            false,
            s.hover == Some(Target::Up),
        );
        x = layout.up.right() + gap;
        layout.search_toggle = Rect::new(x, btn_y, btn_w, btn_h);
        self.button(
            layer,
            layout.search_toggle,
            IconId::Search,
            icon_size,
            true,
            s.search.active,
            s.hover == Some(Target::SearchToggle),
        );
        x = layout.search_toggle.right() + 8.0;

        // Right-aligned controls, laid out from the right edge inwards.
        let mut right = topbar.right() - 8.0;
        let inspector_rect = Rect::new(right - btn_w, btn_y, btn_w, btn_h);
        layout.inspector_toggle = inspector_rect;
        self.button(
            layer,
            inspector_rect,
            IconId::PanelRight,
            icon_size,
            true,
            layout.inspector_docked || layout.inspector_overlay,
            s.hover == Some(Target::InspectorToggle),
        );
        right = inspector_rect.x - gap;

        let hidden_rect = Rect::new(right - btn_w, btn_y, btn_w, btn_h);
        layout.hidden_toggle = hidden_rect;
        self.button(
            layer,
            hidden_rect,
            if s.show_hidden {
                IconId::Eye
            } else {
                IconId::EyeOff
            },
            icon_size,
            true,
            s.show_hidden,
            s.hover == Some(Target::HiddenToggle),
        );
        right = hidden_rect.x - gap;

        if w >= REFRESH_BUTTON_MIN {
            let refresh_rect = Rect::new(right - btn_w, btn_y, btn_w, btn_h);
            layout.refresh = Some(refresh_rect);
            self.button(
                layer,
                refresh_rect,
                IconId::Refresh,
                icon_size,
                true,
                false,
                s.hover == Some(Target::Refresh),
            );
            right = refresh_rect.x - gap;
        } else {
            layout.refresh = None;
        }

        // Functional list/grid toggle group.
        let grid_rect = Rect::new(right - btn_w, btn_y, btn_w, btn_h);
        let list_rect = Rect::new(grid_rect.x - 4.0 - btn_w, btn_y, btn_w, btn_h);
        layout.view_list = list_rect;
        layout.view_grid = grid_rect;
        self.button(
            layer,
            list_rect,
            IconId::List,
            icon_size,
            true,
            s.view == ViewMode::List,
            s.hover == Some(Target::ViewList),
        );
        self.button(
            layer,
            grid_rect,
            IconId::Grid,
            icon_size,
            true,
            s.view == ViewMode::Grid,
            s.hover == Some(Target::ViewGrid),
        );
        right = list_rect.x - gap;

        let pill_w = (right - 12.0 - x).max(40.0);
        let pill = Rect::new(x, topbar.center_y() - 22.0, pill_w, 44.0);
        layout.breadcrumb = pill;
        layout.search_active = s.search.active;
        if s.search.active {
            layout.path_edit_active = false;
            self.draw_search_editor(layer, pill);
        } else if s.path_edit.is_some() {
            layout.path_edit_active = true;
            self.draw_path_editor(layer, pill);
        } else {
            layout.path_edit_active = false;
            layer.rect(
                RectPrim::vertical(pill, 11.0, p.chip, p.chip.mix(p.panel, 0.55))
                    .border(1.0, p.panel_border),
            );
            self.draw_crumbs(layer, layout);
        }
    }

    fn draw_search_editor(&mut self, layer: &mut Layer, pill: Rect) {
        let s = self.state;
        let p = self.p;
        let border = if s.search.error.is_some() {
            p.error
        } else {
            p.accent_bright
        };
        layer.rect(
            RectPrim::vertical(pill, 11.0, p.chip, p.chip.mix(p.panel, 0.35))
                .border(1.4, border)
                .glow(3.0, p.selection_glow, 0.18),
        );
        let inner = pill.inset(10.0, 4.0);
        let icon = Rect::new(inner.x, pill.center_y() - 8.0, 16.0, 16.0);
        layer.icon(icon, IconId::Search, Rgba::opaque(p.accent_bright));
        let text_x = icon.right() + 8.0;
        let base_avail = (inner.right() - text_x).max(20.0);
        let status_style = TextStyle::mono(10.5, 500);
        let status: Option<(String, Rgba)> = if s.search.loading {
            Some(("Searching…".to_string(), Rgba::opaque(p.accent_bright)))
        } else if let Some(err) = &s.search.error {
            Some((err.clone(), Rgba::opaque(p.error)))
        } else {
            s.search.matches.map(|n| {
                (
                    if n == 1 {
                        "1 match".to_string()
                    } else {
                        format!("{n} matches")
                    },
                    Rgba::opaque(p.text_secondary),
                )
            })
        };
        // On narrow widths, keep enough room for the actual query instead of
        // squeezing it to an ellipsis behind the match count (the status bar
        // still reports search progress/counts).
        let status_fitted = status.and_then(|(label, color)| {
            let shaped = self
                .text
                .fit_line(&label, status_style, (inner.w * 0.55).max(40.0));
            let width = shaped.width + 8.0;
            (base_avail - width >= 60.0).then_some((shaped, color, width))
        });
        let right_reserve = status_fitted
            .as_ref()
            .map(|(_, _, width)| *width)
            .unwrap_or(0.0);
        let avail = (base_avail - right_reserve).max(20.0);
        let style = TextStyle::mono(13.0, 500);
        let query = s.search_query.as_str();
        if query.is_empty() {
            let placeholder = self.shape("Search this folder…", TextStyle::sans(13.0, 400));
            layer.text(
                placeholder,
                text_x,
                pill.center_y() - 9.0,
                Rgba::opaque(p.text_muted),
            );
        } else {
            let shaped = self.text.fit_line(query, style, avail);
            layer.text(shaped, text_x, pill.center_y() - 9.0, Rgba::opaque(p.text));
        }
        if let Some((st, color, _)) = status_fitted {
            layer.text(
                st.clone(),
                inner.right() - st.width,
                pill.center_y() - 7.0,
                color,
            );
        }
    }

    fn draw_tabbar(&mut self, layer: &mut Layer, layout: &mut Layout) {
        let s = self.state;
        let p = self.p;
        let bar = layout.tab_bar;
        layer.rect(
            RectPrim::horizontal(bar, 9.0, p.panel_bottom.mix(p.panel, 0.55), p.panel_bottom)
                .border(1.0, p.panel_border)
                .fill_alpha(0.86),
        );
        let plus_w = 32.0;
        let new_rect = Rect::new(bar.right() - plus_w - 5.0, bar.y + 4.0, plus_w, bar.h - 8.0);
        layout.tab_new = new_rect;
        let plus_hover = s.hover == Some(Target::TabNew);
        if plus_hover {
            layer.rect(RectPrim::solid(new_rect, 7.0, p.button_hover));
        }
        layer.icon(
            Rect::new(
                new_rect.center_x() - 8.0,
                new_rect.center_y() - 8.0,
                16.0,
                16.0,
            ),
            IconId::Plus,
            Rgba::opaque(if plus_hover { p.text } else { p.text_secondary }),
        );
        let n = s.tabs.len().max(1);
        let avail = (bar.w - plus_w - 18.0).max(40.0);
        let gap = 4.0;
        let min_w = 82.0;
        let max_w = 196.0;
        let max_visible = ((avail + gap) / (min_w + gap)).floor().max(1.0) as usize;
        let visible_tabs = n.min(max_visible).max(1);
        let active = s.active_tab.min(n - 1);
        let mut start = 0usize;
        if n > visible_tabs {
            start = active.saturating_sub(visible_tabs - 1);
            if start + visible_tabs > n {
                start = n - visible_tabs;
            }
        }
        let w = ((avail - gap * (visible_tabs.saturating_sub(1)) as f32) / visible_tabs as f32)
            .clamp(48.0, max_w);
        let mut x = bar.x + 6.0;
        for index in start..(start + visible_tabs).min(n) {
            let rect = Rect::new(x, bar.y + 4.0, w, bar.h - 8.0);
            let is_active = index == active;
            let hovered = s.hover == Some(Target::Tab(index));
            let close = Rect::new(rect.right() - 24.0, rect.center_y() - 10.0, 20.0, 20.0);
            let close_hover = s.hover == Some(Target::TabClose(index));
            if is_active {
                layer.rect(
                    RectPrim::filled(
                        rect,
                        8.0,
                        Fill::Horizontal(
                            Rgba::opaque(p.selection_left),
                            Rgba::opaque(p.selection_right),
                        ),
                    )
                    .border(1.0, p.selection_border),
                );
            } else if hovered || close_hover {
                layer.rect(RectPrim::solid(rect, 8.0, p.button_hover));
            }
            let icon_rect = Rect::new(rect.x + 9.0, rect.center_y() - 8.0, 16.0, 16.0);
            layer.icon(
                icon_rect,
                if is_trash_path(
                    &s.tabs
                        .get(index)
                        .map(|t| t.path.clone())
                        .unwrap_or_default(),
                ) {
                    IconId::Trash
                } else {
                    IconId::FolderLine
                },
                Rgba::opaque(if is_active {
                    p.selection_text
                } else {
                    p.text_secondary
                }),
            );
            let label = s.tab_label(index);
            let style = TextStyle::sans(12.5, if is_active { 600 } else { 500 });
            let label_w = (close.x - 4.0) - (icon_rect.right() + 6.0);
            let shaped = self.text.fit_line(&label, style, label_w.max(16.0));
            layer.text(
                shaped,
                icon_rect.right() + 6.0,
                rect.center_y() - 9.5,
                Rgba::opaque(if is_active { p.selection_text } else { p.text }),
            );
            layer.icon(
                Rect::new(close.x + 3.0, close.y + 3.0, 14.0, 14.0),
                IconId::X,
                Rgba::opaque(if close_hover {
                    p.error
                } else if is_active {
                    p.selection_text
                } else {
                    p.text_muted
                }),
            );
            layout.tabs.push((index, rect));
            layout.tab_closes.push((index, close));
            x += w + gap;
        }
    }

    fn draw_path_editor(&mut self, layer: &mut Layer, pill: Rect) {
        let s = self.state;
        let p = self.p;
        let Some(edit) = &s.path_edit else {
            return;
        };
        let border = if edit.error.is_some() {
            p.error
        } else {
            p.accent_bright
        };
        layer.rect(
            RectPrim::vertical(pill, 11.0, p.chip, p.chip.mix(p.panel, 0.35))
                .border(1.4, border)
                .glow(
                    3.0,
                    if edit.error.is_some() {
                        p.error
                    } else {
                        p.selection_glow
                    },
                    0.22,
                ),
        );
        let style = TextStyle::mono(13.0, 500);
        let shaped = self.shape(&edit.text, style);
        let inner = pill.inset(8.0, 4.0);
        let full_w = shaped.width;
        let prefix_w = if edit.cursor == 0 {
            0.0
        } else {
            self.text.shape(&edit.text[..edit.cursor], style).width
        };
        let caret_w = 1.5;
        let mut scroll = 0.0;
        if prefix_w + caret_w + 6.0 > inner.w {
            scroll = prefix_w + caret_w + 6.0 - inner.w;
        }
        if scroll > 0.0 {
            let max_scroll = (full_w + 12.0 - inner.w).max(0.0);
            scroll = scroll.min(max_scroll);
        }
        let ty = pill.center_y() - shaped.height * 0.5;
        if edit.select_all && full_w > 0.0 {
            let highlight = Rect::new(
                (inner.x - scroll).max(inner.x),
                pill.center_y() - 11.0,
                (full_w + 4.0).min(inner.w),
                22.0,
            );
            layer.rect(RectPrim::solid(highlight, 5.0, p.selection_left).fill_alpha(0.9));
        }
        let tx = inner.x - scroll;
        layer.text_clipped(Arc::clone(&shaped), tx, ty, Rgba::opaque(p.text), inner);
        let caret_x = tx + prefix_w;
        if caret_x >= inner.x - 0.5 && caret_x <= inner.right() + 0.5 {
            let cx = caret_x.clamp(inner.x, inner.right() - caret_w);
            layer.rect(RectPrim::solid(
                Rect::new(cx, pill.center_y() - 9.0, caret_w, 18.0),
                0.75,
                if edit.error.is_some() {
                    p.error
                } else {
                    p.accent_bright
                },
            ));
        }
    }

    fn draw_crumbs(&mut self, layer: &mut Layer, layout: &mut Layout) {
        let s = self.state;
        let p = self.p;
        let pill = layout.breadcrumb;
        let defs = build_crumb_defs(&s.home, &s.dir.path);
        let style = TextStyle::mono(13.0, 500);
        let pad = 9.0;
        let home_icon = 15.0;
        let icon_gap = 6.0;
        let avail = (pill.w - 16.0).max(0.0);
        let n = defs.len();

        let mut widths = Vec::with_capacity(n);
        let mut shaped_labels: Vec<Arc<ShapedText>> = Vec::with_capacity(n);
        for def in &defs {
            let shaped = self.text.shape(&def.label, style);
            let mut w = pad * 2.0 + shaped.width;
            if def.is_home {
                w += home_icon + icon_gap;
            }
            widths.push(w);
            shaped_labels.push(shaped);
        }
        let slash = self.text.shape("/", style);
        let sep_w = slash.width + 14.0;
        let ell = self.text.shape("…", style);
        let ell_w = ell.width + 6.0;
        let full_w: f32 = widths.iter().sum::<f32>() + sep_w * (n.saturating_sub(1)) as f32;

        let mut kept: Vec<usize> = (0..n).collect();
        let mut show_ellipsis = false;
        let active_index = n - 1;
        if full_w > avail && n > 1 {
            if n > 2 && avail > widths[0] + ell_w + sep_w {
                let mut chosen: Option<Vec<usize>> = None;
                for k in (1..=n - 1).rev() {
                    let mut idxs = vec![0usize];
                    idxs.extend((n - k)..n);
                    let total: f32 = idxs.iter().map(|&i| widths[i]).sum::<f32>()
                        + (idxs.len() - 1) as f32 * sep_w
                        + sep_w
                        + ell_w;
                    if total <= avail {
                        chosen = Some(idxs);
                        break;
                    }
                }
                if let Some(idxs) = chosen {
                    show_ellipsis = idxs.len() < n;
                    kept = idxs;
                } else {
                    kept = vec![0, active_index];
                    show_ellipsis = true;
                }
            } else {
                kept = if n == 2 {
                    vec![0, 1]
                } else {
                    vec![0, active_index]
                };
                show_ellipsis = n > 2;
            }
        }

        #[derive(Clone, Copy)]
        enum Item {
            Crumb(usize),
            Sep,
            Ellipsis,
        }
        let mut items: Vec<Item> = Vec::new();
        if show_ellipsis {
            items.push(Item::Crumb(kept[0]));
            items.push(Item::Sep);
            items.push(Item::Ellipsis);
            items.push(Item::Sep);
            for (j, &idx) in kept.iter().enumerate().skip(1) {
                if j > 1 {
                    items.push(Item::Sep);
                }
                items.push(Item::Crumb(idx));
            }
        } else {
            for (j, &idx) in kept.iter().enumerate() {
                if j > 0 {
                    items.push(Item::Sep);
                }
                items.push(Item::Crumb(idx));
            }
        }

        let fixed_w: f32 = items
            .iter()
            .map(|item| match item {
                Item::Crumb(i) if *i == active_index => 0.0,
                Item::Crumb(i) => widths[*i],
                Item::Sep => sep_w,
                Item::Ellipsis => ell_w,
            })
            .sum();
        let has_active = items
            .iter()
            .any(|i| matches!(i, Item::Crumb(c) if *c == active_index));
        let mut active_override: Option<(Arc<ShapedText>, f32)> = None;
        if has_active {
            let allowed = avail - fixed_w;
            let def = &defs[active_index];
            let extras = pad * 2.0
                + if def.is_home {
                    home_icon + icon_gap
                } else {
                    0.0
                };
            if widths[active_index] > allowed && allowed > 4.0 {
                let max_text = (allowed - extras).max(4.0);
                let shaped = self.text.fit_line(&def.label, style, max_text);
                let w = extras + shaped.width;
                active_override = Some((shaped, w));
            }
        }

        let mut x = pill.x + 8.0;
        let top = pill.center_y() - 15.0;
        let cy = pill.center_y();
        for item in items {
            match item {
                Item::Sep => {
                    let sw = slash.width;
                    layer.text(
                        Arc::clone(&slash),
                        x + (sep_w - sw) * 0.5,
                        cy - slash.height * 0.5,
                        Rgba::opaque(p.text_faint),
                    );
                    x += sep_w;
                }
                Item::Ellipsis => {
                    let ew = ell.width;
                    layer.text(
                        Arc::clone(&ell),
                        x + (ell_w - ew) * 0.5,
                        cy - ell.height * 0.5,
                        Rgba::opaque(p.text_muted),
                    );
                    x += ell_w;
                }
                Item::Crumb(index) => {
                    let def = &defs[index];
                    let is_active = index == active_index;
                    let (shaped, w) = if is_active {
                        if let Some((shaped, w)) = &active_override {
                            (Arc::clone(shaped), *w)
                        } else {
                            (Arc::clone(&shaped_labels[index]), widths[index])
                        }
                    } else {
                        (Arc::clone(&shaped_labels[index]), widths[index])
                    };
                    let rect = Rect::new(x, top, w, 30.0);
                    let hovered = s.hover == Some(Target::Crumb(index));
                    if is_active {
                        layer.rect(
                            RectPrim::filled(
                                rect,
                                8.0,
                                Fill::Horizontal(
                                    Rgba::opaque(p.selection_left),
                                    Rgba::opaque(p.selection_right),
                                ),
                            )
                            .border(1.0, p.selection_border),
                        );
                    } else if hovered {
                        layer.rect(RectPrim::solid(rect, 8.0, p.button_hover));
                    }
                    let mut tx = rect.x + pad;
                    let color = if is_active {
                        Rgba::opaque(p.selection_text)
                    } else if hovered {
                        Rgba::opaque(p.text)
                    } else {
                        Rgba::opaque(p.text_secondary)
                    };
                    if def.is_home {
                        let icon_rect = Rect::new(tx, cy - home_icon * 0.5, home_icon, home_icon);
                        layer.icon(
                            icon_rect,
                            IconId::Home,
                            if is_active {
                                Rgba::opaque(p.selection_text)
                            } else {
                                Rgba::opaque(p.text_secondary)
                            },
                        );
                        tx += home_icon + icon_gap;
                    }
                    let ty = rect.center_y() - shaped.height * 0.5;
                    layer.text(shaped, tx, ty, color);
                    layout.crumbs.push(Crumb {
                        rect,
                        path: def.path.clone(),
                        label: def.label.clone(),
                    });
                    x += w;
                }
            }
        }
    }

    fn draw_status(&mut self, layer: &mut Layer, layout: &mut Layout) {
        let s = self.state;
        let p = self.p;
        let rect = layout.status;
        layer.rect(
            RectPrim::vertical(
                rect,
                11.0,
                p.status_bg,
                p.status_bg.mix(p.panel_bottom, 0.5),
            )
            .border(1.0, p.panel_border),
        );
        let (text, tone) = status_summary(s);
        layout.status_text = text.clone();
        let color = match tone {
            StatusTone::Normal => p.text_secondary,
            StatusTone::Warning => p.warning,
            StatusTone::Error => p.error,
        };
        let icon = match tone {
            StatusTone::Normal if s.is_trash() => IconId::Trash,
            StatusTone::Normal => IconId::FolderLine,
            _ => IconId::Alert,
        };
        let icon_size = 17.0;
        layer.icon(
            Rect::new(
                rect.x + 16.0,
                rect.center_y() - icon_size * 0.5,
                icon_size,
                icon_size,
            ),
            icon,
            Rgba::opaque(color),
        );
        let right_text = if layout.viewport.0 >= 700.0 {
            let mut parts: Vec<String> = Vec::new();
            if s.commander.enabled {
                parts.push(format!("Commander · {} active", s.commander.active.label()));
            }
            if s.lens.open {
                parts.push("ZET Lens".to_string());
            }
            parts.push("Safe file ops".to_string());
            parts.push(format!("theme: {}", s.theme.label()));
            parts.join(" · ")
        } else {
            "Safe file ops".to_string()
        };
        let right_style = TextStyle::mono(11.5, 500);
        let right_shaped = self.shape(&right_text, right_style);
        let rx = rect.right() - 16.0 - right_shaped.width;
        let rty = rect.center_y() - right_shaped.height * 0.5;
        layer.text(right_shaped, rx, rty, Rgba::opaque(p.text_muted));

        // Operations / transfer center button lives in the status bar so the
        // compact top bar stays uncluttered even at minimum width.
        let active = s.ops.active.len();
        let label = if active > 0 {
            format!("Operations ({active})")
        } else {
            "Operations".to_string()
        };
        let style = TextStyle::sans(12.0, 500);
        let shaped = self.shape(&label, style);
        let ops_w = (shaped.width + 42.0).clamp(96.0, 152.0);
        let ops_rect = Rect::new(rx - 12.0 - ops_w, rect.y + 6.0, ops_w, 28.0);
        layout.ops_button = ops_rect;
        let hovered = s.hover == Some(Target::OpsToggle) || s.ops.open;
        let ops_fill = if active > 0 || s.ops.open {
            p.panel.mix(p.accent, 0.24)
        } else {
            p.button
        };
        let ops_border = if active > 0 || s.ops.open {
            p.accent_bright
        } else {
            p.panel_border
        };
        layer.rect(
            RectPrim::solid(ops_rect, 8.0, ops_fill)
                .border(1.0, ops_border)
                .fill_alpha(if hovered { 0.98 } else { 0.8 }),
        );
        layer.icon(
            Rect::new(ops_rect.x + 8.0, ops_rect.center_y() - 8.0, 16.0, 16.0),
            IconId::Activity,
            Rgba::opaque(if active > 0 || s.ops.open {
                p.accent_bright
            } else {
                p.text_secondary
            }),
        );
        let text_x = ops_rect.x + 30.0;
        let fitted = self
            .text
            .fit_line(&label, style, (ops_rect.right() - 8.0 - text_x).max(10.0));
        layer.text(
            fitted,
            text_x,
            ops_rect.center_y() - shaped.height * 0.5,
            Rgba::opaque(if hovered { p.text } else { p.text_secondary }),
        );

        let left_style = TextStyle::sans(13.0, 500);
        let max_left = (ops_rect.x - 12.0) - (rect.x + 42.0);
        let shaped = self.text.fit_line(&text, left_style, max_left.max(20.0));
        let lty = rect.center_y() - shaped.height * 0.5;
        layer.text(shaped, rect.x + 42.0, lty, Rgba::opaque(color));
    }

    fn panel_base(&self, rect: Rect, overlay: bool, focused: bool) -> RectPrim {
        let p = self.p;
        let mut prim = RectPrim::vertical(rect, PANEL_RADIUS, p.panel, p.panel_bottom);
        if overlay {
            prim = prim
                .border(1.0, p.panel_border_strong)
                .glow(28.0, p.shadow, 0.62);
        } else if focused {
            prim = prim.border(1.4, p.focus_ring).glow(3.5, p.focus_ring, 0.22);
        } else {
            prim = prim.border(1.0, p.panel_border);
        }
        prim
    }

    fn draw_rail(&mut self, layer: &mut Layer, layout: &mut Layout, rect: Rect, overlay: bool) {
        let s = self.state;
        let p = self.p;
        let focused = s.focus == FocusRegion::Rail;
        layer.rect(self.panel_base(rect, overlay, focused));
        layout.rail = Some(rect);

        // Header.
        let title_style = TextStyle::sans(16.0, 700);
        let shaped = self.shape("Places", title_style);
        layer.text(shaped, rect.x + 18.0, rect.y + 14.0, Rgba::opaque(p.text));
        let collapse = Rect::new(rect.right() - 38.0, rect.y + 9.0, 28.0, 28.0);
        layout.rail_collapse = Some(collapse);
        let hovered = s.hover == Some(Target::RailCollapse);
        if hovered {
            layer.rect(RectPrim::solid(collapse, 8.0, p.button_hover));
        }
        layer.icon(
            Rect::new(
                collapse.center_x() - 8.0,
                collapse.center_y() - 8.0,
                16.0,
                16.0,
            ),
            if overlay {
                IconId::X
            } else {
                IconId::ChevronDown
            },
            Rgba::opaque(if hovered { p.text } else { p.text_secondary }),
        );

        let rows = rail_rows(s);
        let content_h: f32 = rows.iter().map(|row| rail_row_height(*row)).sum();
        let area_y = rect.y + 50.0;
        let area_h = (rect.bottom() - 8.0 - area_y).max(0.0);
        let max_scroll = (content_h - area_h).max(0.0);
        let scroll = s.rail_scroll.clamp(0.0, max_scroll);
        layout.rail_area = Some(Rect::new(rect.x, area_y, rect.w, area_h));
        layout.rail_content_h = content_h;
        layout.rail_scroll_used = scroll;

        let active_place = active_place_index(&s.places, &s.dir.path);
        let entries = crate::state::rail_entries(s);
        let mut y = area_y - scroll;
        for row in rows {
            let h = rail_row_height(row);
            let visible = y + h > area_y && y < area_y + area_h;
            match row {
                RailRow::Section(label) => {
                    if visible {
                        let style = TextStyle::sans(10.5, 700).tracked(0.06);
                        let shaped = self.shape(label, style);
                        let ty = (y + 7.0).max(area_y + 2.0);
                        if ty + shaped.height <= area_y + area_h + 0.5 {
                            layer.text(shaped, rect.x + 18.0, ty, Rgba::opaque(p.text_muted));
                        }
                    }
                }
                RailRow::Divider => {
                    if visible {
                        let ly = (y + 6.0).max(area_y + 1.0);
                        layer.rect(
                            RectPrim::solid(
                                Rect::new(rect.x + 14.0, ly, rect.w - 28.0, 1.0),
                                0.5,
                                p.row_separator,
                            )
                            .fill_alpha(0.8),
                        );
                    }
                }
                RailRow::Entry(entry) => {
                    let cursor = entries.get(s.rail_cursor) == Some(&entry);
                    let row_h = match entry {
                        RailEntry::Device(_) => 50.0,
                        _ => 34.0,
                    };
                    let item = Rect::new(rect.x + 8.0, y + 2.0, rect.w - 16.0, row_h);
                    let drawable =
                        visible && item.y >= area_y - 0.5 && item.bottom() <= area_y + area_h + 0.5;
                    match entry {
                        RailEntry::Place(index) => {
                            if drawable && let Some(place) = s.places.get(index) {
                                let active = active_place == Some(index);
                                let hovered = s.hover == Some(Target::RailItem(index));
                                self.draw_rail_row(
                                    layer,
                                    item,
                                    active,
                                    hovered,
                                    cursor,
                                    place_icon(place.id),
                                    &place.label,
                                    None,
                                    false,
                                );
                                layout.rail_items.push((index, item));
                            }
                        }
                        RailEntry::Bookmark(index) => {
                            if drawable && let Some(bookmark) = s.bookmarks.list().get(index) {
                                let active = bookmark.available && s.dir.path == bookmark.path;
                                let hovered = s.hover == Some(Target::Bookmark(index));
                                let label = if bookmark.available {
                                    bookmark.label.clone()
                                } else {
                                    format!("{} (unavailable)", bookmark.label)
                                };
                                self.draw_rail_row(
                                    layer,
                                    item,
                                    active,
                                    hovered,
                                    cursor,
                                    if bookmark.available {
                                        IconId::Star
                                    } else {
                                        IconId::Alert
                                    },
                                    &label,
                                    None,
                                    !bookmark.available,
                                );
                                layout.rail_bookmarks.push((index, item));
                            }
                        }
                        RailEntry::Recent(index) => {
                            if drawable && let Some(path) = s.recent.get(index) {
                                let active = s.dir.path == *path;
                                let hovered = s.hover == Some(Target::Recent(index));
                                let label = display_path(path, Some(&s.home));
                                self.draw_rail_row(
                                    layer,
                                    item,
                                    active,
                                    hovered,
                                    cursor,
                                    IconId::FolderLine,
                                    &label,
                                    None,
                                    false,
                                );
                                layout.rail_recents.push((index, item));
                            }
                        }
                        RailEntry::Device(index) => {
                            if drawable && let Some(device) = s.devices.devices.get(index) {
                                let active = device.is_mounted
                                    && device.mount_point.as_ref().is_some_and(|mount| {
                                        s.dir.path == *mount || s.dir.path.starts_with(mount)
                                    });
                                let hovered = s.hover == Some(Target::Device(index));
                                let detail = if let Some(mount) = &device.mount_point {
                                    format!(
                                        "{} · at {}",
                                        device.capacity_summary(),
                                        display_path(mount, Some(&s.home))
                                    )
                                } else {
                                    format!("{} · not mounted", device.capacity_summary())
                                };
                                self.draw_rail_row(
                                    layer,
                                    item,
                                    active,
                                    hovered,
                                    cursor,
                                    IconId::Drive,
                                    &device.display_name(),
                                    Some(&detail),
                                    !device.is_mounted,
                                );
                                layout.rail_devices.push((index, item));
                            }
                        }
                        RailEntry::CollectionsManage => {
                            if drawable {
                                let active = s
                                    .power
                                    .as_ref()
                                    .is_some_and(|p| p.tab == PowerTab::Collections);
                                let action = PowerAction::OpenCollectionsManage;
                                let hovered = s.hover == Some(Target::Power(action));
                                self.draw_rail_row(
                                    layer,
                                    item,
                                    active,
                                    hovered,
                                    cursor,
                                    IconId::Layers,
                                    "Smart Collections…",
                                    None,
                                    false,
                                );
                                layout.rail_power.push((action, item));
                            }
                        }
                        RailEntry::Collection(index) => {
                            if drawable
                                && let Some(collection) = s.collections.collections.get(index)
                            {
                                let action = PowerAction::OpenCollection(index);
                                let active = s.power.as_ref().is_some_and(|p| {
                                    p.tab == PowerTab::Collections
                                        && p.collections.section == CollectionSection::Collections
                                        && p.collections.selected == index
                                });
                                let hovered = s.hover == Some(Target::Power(action));
                                let detail = if collection.is_filter() {
                                    format!("filter · {}", collection.filter.summary())
                                } else {
                                    format!("{} path(s)", collection.paths.len())
                                };
                                self.draw_rail_row(
                                    layer,
                                    item,
                                    active,
                                    hovered,
                                    cursor,
                                    IconId::Star,
                                    &collection.name,
                                    Some(&detail),
                                    false,
                                );
                                layout.rail_power.push((action, item));
                            }
                        }
                        RailEntry::Tag(index) => {
                            if drawable && let Some(tag) = s.collections.tags.get(index) {
                                let action = PowerAction::OpenTag(index);
                                let active = s.power.as_ref().is_some_and(|p| {
                                    p.tab == PowerTab::Collections
                                        && p.collections.section == CollectionSection::Tags
                                        && p.collections.selected == index
                                });
                                let hovered = s.hover == Some(Target::Power(action));
                                let detail = format!("{} path(s)", tag.paths.len());
                                self.draw_rail_row(
                                    layer,
                                    item,
                                    active,
                                    hovered,
                                    cursor,
                                    IconId::FolderLine,
                                    &format!("#{}", tag.name),
                                    Some(&detail),
                                    false,
                                );
                                layout.rail_power.push((action, item));
                            }
                        }
                        RailEntry::SavedSearch(index) => {
                            if drawable
                                && let Some(search) = s.collections.saved_searches.get(index)
                            {
                                let action = PowerAction::OpenSavedSearch(index);
                                let active = s.power.as_ref().is_some_and(|p| {
                                    p.tab == PowerTab::Collections
                                        && p.collections.section == CollectionSection::SavedSearches
                                        && p.collections.selected == index
                                });
                                let hovered = s.hover == Some(Target::Power(action));
                                let detail = search.filter.summary();
                                self.draw_rail_row(
                                    layer,
                                    item,
                                    active,
                                    hovered,
                                    cursor,
                                    IconId::Search,
                                    &search.name,
                                    Some(&detail),
                                    false,
                                );
                                layout.rail_power.push((action, item));
                            }
                        }
                    }
                }
            }
            y += h;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_rail_row(
        &mut self,
        layer: &mut Layer,
        item: Rect,
        active: bool,
        hovered: bool,
        cursor: bool,
        icon: IconId,
        label: &str,
        detail: Option<&str>,
        muted: bool,
    ) {
        let p = self.p;
        if active {
            layer.rect(
                RectPrim::filled(
                    item,
                    9.0,
                    Fill::Horizontal(
                        Rgba::opaque(p.selection_left),
                        Rgba::opaque(p.selection_right),
                    ),
                )
                .border(1.0, p.selection_border)
                .glow(2.5, p.selection_glow, 0.22),
            );
        } else if hovered || cursor {
            let mut prim = RectPrim::solid(item, 9.0, p.row_hover);
            if cursor {
                prim = prim.border(1.0, p.accent_bright);
            }
            layer.rect(prim);
        }
        layer.icon(
            Rect::new(item.x + 10.0, item.y + 8.0, 18.0, 18.0),
            icon,
            if active {
                Rgba::opaque(p.selection_text)
            } else if muted {
                Rgba::opaque(p.warning)
            } else if cursor || hovered {
                Rgba::opaque(p.accent_bright)
            } else {
                Rgba::opaque(p.text_secondary)
            },
        );
        let label_style = TextStyle::sans(if detail.is_some() { 13.0 } else { 14.0 }, 500);
        let label_w = (item.w - 52.0).max(24.0);
        let fitted = self.text.fit_line(label, label_style, label_w);
        let color = if active {
            Rgba::opaque(p.selection_text)
        } else if muted {
            Rgba::opaque(p.text_muted)
        } else {
            Rgba::opaque(p.text)
        };
        let label_y = if detail.is_some() {
            item.y + 4.0
        } else {
            item.center_y() - 10.0
        };
        layer.text(fitted, item.x + 36.0, label_y, color);
        if let Some(detail) = detail {
            let detail_shaped = self.text.fit_line(
                detail,
                TextStyle::mono(10.0, 500),
                (item.w - 48.0).max(20.0),
            );
            layer.text(
                detail_shaped,
                item.x + 36.0,
                item.y + 24.0,
                Rgba::opaque(if active {
                    p.selection_text
                } else {
                    p.text_muted
                }),
            );
        }
    }

    fn draw_inspector(
        &mut self,
        layer: &mut Layer,
        layout: &mut Layout,
        rect: Rect,
        overlay: bool,
    ) {
        let s = self.state;
        let p = self.p;
        layer.rect(self.panel_base(rect, overlay, false));
        layout.inspector = Some(rect);

        let btn = Rect::new(rect.right() - 40.0, rect.y + 9.0, 30.0, 30.0);
        layout.inspector_collapse = Some(btn);
        let hovered = s.hover == Some(Target::InspectorCollapse);
        if hovered {
            layer.rect(RectPrim::solid(btn, 8.0, p.button_hover));
        }
        layer.icon(
            Rect::new(btn.center_x() - 8.0, btn.center_y() - 8.0, 16.0, 16.0),
            if overlay {
                IconId::X
            } else {
                IconId::ChevronRight
            },
            Rgba::opaque(if hovered { p.text } else { p.text_secondary }),
        );

        let px = rect.x + 16.0;
        let content_w = rect.w - 32.0;
        if s.is_trash() {
            self.draw_inspector_trash(layer, rect, px, content_w);
            return;
        }
        let summary = s.dir.selection_summary;
        let selected = s.dir.selected_entry();

        if summary.count > 1 {
            self.draw_inspector_multi(layer, rect, px, content_w, summary);
            return;
        }

        // Large dimensional icon.
        let icon_size = 84.0;
        let icon_rect = Rect::new(
            rect.center_x() - icon_size * 0.5,
            rect.y + 40.0,
            icon_size,
            icon_size,
        );
        let (icon, faded) = match selected {
            Some(entry) if entry.kind == EntryKind::Directory => (IconId::Folder, false),
            Some(entry) => (
                IconId::File,
                entry.meta.is_none() && entry.kind != EntryKind::Symlink,
            ),
            None => (IconId::Folder, false),
        };
        layer.icon(
            icon_rect,
            icon,
            Rgba::new(WHITE, if faded { 0.62 } else { 1.0 }),
        );
        if let Some(entry) = selected
            && entry.kind == EntryKind::Symlink
        {
            let badge = Rect::new(
                icon_rect.right() - 28.0,
                icon_rect.bottom() - 26.0,
                24.0,
                24.0,
            );
            layer.rect(RectPrim::solid(badge, 12.0, p.panel).border(1.0, p.panel_border_strong));
            layer.icon(
                Rect::new(badge.x + 5.0, badge.y + 5.0, 14.0, 14.0),
                IconId::Symlink,
                Rgba::opaque(p.accent_bright),
            );
        }

        // Title and subtitle.
        let (title, subtitle) = match selected {
            Some(entry) => (entry.display_name(), entry.kind_label.to_string()),
            None => (folder_title(&s.dir.path, &s.home), "Folder".to_string()),
        };
        let title_style = TextStyle::sans(17.0, 700);
        let title_shaped =
            self.text
                .shape_in_width(&title, title_style, content_w, TextAlign::Center, 2);
        let mut y = icon_rect.bottom() + 12.0;
        let title_h = title_shaped.height;
        layer.text(title_shaped, px, y, Rgba::opaque(p.text));
        y += title_h + 3.0;
        let sub_style = TextStyle::sans(13.0, 500);
        let (_sw, sub_h) = self.draw_text_centered(
            layer,
            &subtitle,
            sub_style,
            Rgba::opaque(p.text_secondary),
            rect.center_x(),
            y,
        );
        y += sub_h + 14.0;
        layer.rect(
            RectPrim::solid(Rect::new(px, y, content_w, 1.0), 0.5, p.row_separator)
                .fill_alpha(0.95),
        );
        y += 11.0;

        // Metadata rows.
        let rows: Vec<(String, String, Rgba)> = self.inspector_rows(selected);
        let label_style = TextStyle::sans(12.5, 500);
        let value_style = TextStyle::mono(12.0, 500);
        let value_x = px + 92.0;
        let value_w = (px + content_w - value_x).max(40.0);
        for (label, value, color) in rows {
            if y + 26.0 > rect.bottom() - 8.0 {
                break;
            }
            let lshaped = self.shape(&label, label_style);
            let vshaped =
                self.text
                    .shape_in_width(&value, value_style, value_w, TextAlign::Left, 2);
            let row_h = lshaped.height.max(vshaped.height) + 12.0;
            if y + row_h > rect.bottom() - 8.0 {
                break;
            }
            layer.text(lshaped, px, y + 1.0, Rgba::opaque(p.text_muted));
            layer.text(vshaped, value_x, y, color);
            layer.rect(
                RectPrim::solid(
                    Rect::new(px, y + row_h - 4.0, content_w, 1.0),
                    0.5,
                    p.row_separator,
                )
                .fill_alpha(0.4),
            );
            y += row_h;
        }

        if selected.is_none() {
            let hint_style = TextStyle::sans(12.0, 400);
            let hint = "Select an item to inspect its metadata.";
            let shaped = self.text.fit_line(hint, hint_style, content_w);
            if y + shaped.height + 8.0 < rect.bottom() - 10.0 {
                layer.text(shaped, px, y + 8.0, Rgba::opaque(p.text_muted));
            }
        }
    }

    fn draw_inspector_trash(&mut self, layer: &mut Layer, rect: Rect, px: f32, content_w: f32) {
        let s = self.state;
        let p = self.p;
        let selected_name = s.dir.selected_entry().map(|e| e.name.clone());
        if let Some(entry) = s.dir.selected_entry()
            && let Some(t) = s.trash_entry(&entry.name)
        {
            let icon_size = 78.0;
            let icon_rect = Rect::new(
                rect.center_x() - icon_size * 0.5,
                rect.y + 42.0,
                icon_size,
                icon_size,
            );
            layer.icon(
                icon_rect,
                IconId::Trash,
                Rgba::opaque(if t.kind == EntryKind::Directory {
                    p.accent_bright
                } else {
                    p.text_secondary
                }),
            );
            let title = t.display_name();
            let title_style = TextStyle::sans(17.0, 700);
            let title_shaped =
                self.text
                    .shape_in_width(&title, title_style, content_w, TextAlign::Center, 2);
            let mut y = icon_rect.bottom() + 12.0;
            let title_h = title_shaped.height;
            layer.text(title_shaped, px, y, Rgba::opaque(p.text));
            y += title_h + 3.0;
            let sub_style = TextStyle::sans(13.0, 500);
            let (_sw, sub_h) = self.draw_text_centered(
                layer,
                "In Trash",
                sub_style,
                Rgba::opaque(p.accent_bright),
                rect.center_x(),
                y,
            );
            y += sub_h + 14.0;
            layer.rect(
                RectPrim::solid(Rect::new(px, y, content_w, 1.0), 0.5, p.row_separator)
                    .fill_alpha(0.95),
            );
            y += 11.0;
            let kind = match t.kind {
                EntryKind::Directory => "Folder (in Trash)",
                EntryKind::Symlink => "Symlink (in Trash)",
                _ => "File (in Trash)",
            };
            let size = if t.kind == EntryKind::File {
                format_size_detail(t.size)
            } else {
                "—".to_string()
            };
            let parent = t
                .original_path
                .parent()
                .map(|p| display_path(p, Some(&s.home)))
                .unwrap_or_else(|| "Unknown".to_string());
            let rows = vec![
                (
                    "Original name".to_string(),
                    t.display_name(),
                    Rgba::opaque(p.text),
                ),
                (
                    "Original location".to_string(),
                    parent,
                    Rgba::opaque(p.text),
                ),
                (
                    "Deleted".to_string(),
                    t.deletion_date.clone(),
                    Rgba::opaque(p.text_secondary),
                ),
                ("Kind".to_string(), kind.to_string(), Rgba::opaque(p.text)),
                ("Size".to_string(), size, Rgba::opaque(p.text_secondary)),
            ];
            let label_style = TextStyle::sans(12.5, 500);
            let value_style = TextStyle::mono(12.0, 500);
            let value_x = px + 122.0;
            let value_w = (px + content_w - value_x).max(40.0);
            for (label, value, color) in rows {
                if y + 26.0 > rect.bottom() - 8.0 {
                    break;
                }
                let lshaped = self.shape(&label, label_style);
                let vshaped =
                    self.text
                        .shape_in_width(&value, value_style, value_w, TextAlign::Left, 2);
                let row_h = lshaped.height.max(vshaped.height) + 12.0;
                if y + row_h > rect.bottom() - 8.0 {
                    break;
                }
                layer.text(lshaped, px, y + 1.0, Rgba::opaque(p.text_muted));
                layer.text(vshaped, value_x, y, color);
                layer.rect(
                    RectPrim::solid(
                        Rect::new(px, y + row_h - 4.0, content_w, 1.0),
                        0.5,
                        p.row_separator,
                    )
                    .fill_alpha(0.4),
                );
                y += row_h;
            }
            let hint = "Right-click or use the menu to Restore.";
            let hint_shaped = self
                .text
                .fit_line(hint, TextStyle::sans(12.0, 400), content_w);
            if y + hint_shaped.height + 6.0 < rect.bottom() - 10.0 {
                layer.text(hint_shaped, px, y + 8.0, Rgba::opaque(p.text_muted));
            }
            let _ = selected_name;
            return;
        }
        let icon_size = 76.0;
        let icon_rect = Rect::new(
            rect.center_x() - icon_size * 0.5,
            rect.y + 44.0,
            icon_size,
            icon_size,
        );
        layer.icon(icon_rect, IconId::Trash, Rgba::new(p.accent_bright, 0.9));
        let title_style = TextStyle::sans(18.0, 700);
        let title_shaped =
            self.text
                .shape_in_width("Trash", title_style, content_w, TextAlign::Center, 1);
        let mut y = icon_rect.bottom() + 12.0;
        layer.text(title_shaped.clone(), px, y, Rgba::opaque(p.text));
        y += title_shaped.height + 4.0;
        let sub = if s.trash.loading {
            "Loading deleted items…"
        } else {
            "Deleted items"
        };
        let (_sw, sub_h) = self.draw_text_centered(
            layer,
            sub,
            TextStyle::sans(13.0, 500),
            Rgba::opaque(p.text_secondary),
            rect.center_x(),
            y,
        );
        y += sub_h + 14.0;
        layer.rect(
            RectPrim::solid(Rect::new(px, y, content_w, 1.0), 0.5, p.row_separator)
                .fill_alpha(0.95),
        );
        y += 11.0;
        let n = s.dir.visible_len();
        let rows = vec![
            ("Location", "Trash".to_string()),
            (
                "Items",
                if n == 1 {
                    "1 item".to_string()
                } else {
                    format!("{n} items")
                },
            ),
            (
                "Selection",
                if s.dir.selected_count() > 0 {
                    format!("{} selected", s.dir.selected_count())
                } else {
                    "None".to_string()
                },
            ),
        ];
        let label_style = TextStyle::sans(12.5, 500);
        let value_style = TextStyle::mono(12.0, 500);
        let value_x = px + 98.0;
        let value_w = (px + content_w - value_x).max(40.0);
        for (label, value) in rows {
            if y + 26.0 > rect.bottom() - 8.0 {
                break;
            }
            let lshaped = self.shape(label, label_style);
            let vshaped =
                self.text
                    .shape_in_width(&value, value_style, value_w, TextAlign::Left, 2);
            let row_h = lshaped.height.max(vshaped.height) + 12.0;
            if y + row_h > rect.bottom() - 8.0 {
                break;
            }
            layer.text(lshaped, px, y + 1.0, Rgba::opaque(p.text_muted));
            layer.text(vshaped, value_x, y, Rgba::opaque(p.text));
            layer.rect(
                RectPrim::solid(
                    Rect::new(px, y + row_h - 4.0, content_w, 1.0),
                    0.5,
                    p.row_separator,
                )
                .fill_alpha(0.4),
            );
            y += row_h;
        }
        let hint =
            "Select a trashed item to inspect or restore it. Nothing is permanently deleted here.";
        let hint_shaped = self.text.shape_in_width(
            hint,
            TextStyle::sans(12.0, 400),
            content_w,
            TextAlign::Left,
            3,
        );
        if y + hint_shaped.height + 6.0 < rect.bottom() - 10.0 {
            layer.text(hint_shaped, px, y + 8.0, Rgba::opaque(p.text_muted));
        }
    }

    fn draw_inspector_multi(
        &mut self,
        layer: &mut Layer,
        rect: Rect,
        px: f32,
        content_w: f32,
        summary: SelectionSummary,
    ) {
        let s = self.state;
        let p = self.p;
        let icon_size = 64.0;
        let icon_rect = Rect::new(
            rect.center_x() - icon_size * 0.5,
            rect.y + 46.0,
            icon_size,
            icon_size,
        );
        layer.icon(icon_rect, IconId::Layers, Rgba::opaque(p.accent_bright));
        let title = format!(
            "{} {} selected",
            summary.count,
            if summary.count == 1 { "item" } else { "items" }
        );
        let title_style = TextStyle::sans(17.0, 700);
        let title_shaped =
            self.text
                .shape_in_width(&title, title_style, content_w, TextAlign::Center, 2);
        let mut y = icon_rect.bottom() + 12.0;
        let title_h = title_shaped.height;
        layer.text(title_shaped, px, y, Rgba::opaque(p.text));
        y += title_h + 3.0;
        let sub_style = TextStyle::sans(13.0, 500);
        let (_sw, sub_h) = self.draw_text_centered(
            layer,
            "Multiple selection",
            sub_style,
            Rgba::opaque(p.text_secondary),
            rect.center_x(),
            y,
        );
        y += sub_h + 14.0;
        layer.rect(
            RectPrim::solid(Rect::new(px, y, content_w, 1.0), 0.5, p.row_separator)
                .fill_alpha(0.95),
        );
        y += 11.0;

        let normal = Rgba::opaque(p.text);
        let muted = Rgba::opaque(p.text_secondary);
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
        let size = if summary.files == 0 {
            ("—".to_string(), muted)
        } else {
            let mut text = format_size_detail(summary.file_bytes);
            if summary.unknown_files > 0 {
                text.push_str(&format!(" + {} unknown", summary.unknown_files));
            }
            (text, normal)
        };
        let rows: Vec<(String, String, Rgba)> = vec![
            ("Kinds".to_string(), kinds.join(" · "), normal),
            (
                "Location".to_string(),
                display_path(&s.dir.path, Some(&s.home)),
                normal,
            ),
            ("File size".to_string(), size.0, size.1),
            (
                "Selected".to_string(),
                format!("{} of {} visible", summary.count, s.dir.visible_len()),
                normal,
            ),
        ];
        let label_style = TextStyle::sans(12.5, 500);
        let value_style = TextStyle::mono(12.0, 500);
        let value_x = px + 92.0;
        let value_w = (px + content_w - value_x).max(40.0);
        for (label, value, color) in rows {
            if y + 26.0 > rect.bottom() - 8.0 {
                break;
            }
            let lshaped = self.shape(&label, label_style);
            let vshaped =
                self.text
                    .shape_in_width(&value, value_style, value_w, TextAlign::Left, 2);
            let row_h = lshaped.height.max(vshaped.height) + 12.0;
            if y + row_h > rect.bottom() - 8.0 {
                break;
            }
            layer.text(lshaped, px, y + 1.0, Rgba::opaque(p.text_muted));
            layer.text(vshaped, value_x, y, color);
            layer.rect(
                RectPrim::solid(
                    Rect::new(px, y + row_h - 4.0, content_w, 1.0),
                    0.5,
                    p.row_separator,
                )
                .fill_alpha(0.4),
            );
            y += row_h;
        }
    }

    fn inspector_rows(
        &mut self,
        selected: Option<&crate::fs::Entry>,
    ) -> Vec<(String, String, Rgba)> {
        let s = self.state;
        let p = self.p;
        let normal = Rgba::opaque(p.text);
        let muted = Rgba::opaque(p.text_secondary);
        let warn = Rgba::opaque(p.warning);
        let mut rows = Vec::new();
        match selected {
            Some(entry) => {
                rows.push(("Kind".to_string(), entry.kind_label.to_string(), normal));
                rows.push((
                    "Location".to_string(),
                    display_path(&s.dir.path, Some(&s.home)),
                    normal,
                ));
                let size = match entry.kind {
                    EntryKind::Directory | EntryKind::Symlink => ("—".to_string(), muted),
                    _ => match entry.meta {
                        Some(meta) => (format_size_detail(meta.len), normal),
                        None => ("Unknown".to_string(), muted),
                    },
                };
                rows.push(("Size".to_string(), size.0, size.1));
                let modified = match entry.meta.and_then(|m| format_modified(m.modified)) {
                    Some(text) => (text, normal),
                    None => ("Unknown".to_string(), muted),
                };
                rows.push(("Modified".to_string(), modified.0, modified.1));
                let perms = match entry.meta {
                    Some(meta) => (format_permissions(meta.mode), normal),
                    None => ("Unknown".to_string(), muted),
                };
                rows.push(("Permissions".to_string(), perms.0, perms.1));
                if entry.kind == EntryKind::Symlink {
                    let target = match &entry.link_target {
                        Some(target) => (sanitize_os_str(target), normal),
                        None => ("Unknown".to_string(), muted),
                    };
                    rows.push(("Target".to_string(), target.0, target.1));
                }
                if entry.meta.is_none() {
                    rows.push((
                        "Metadata".to_string(),
                        "Unavailable — entry changed or unreadable".to_string(),
                        warn,
                    ));
                }
            }
            None => {
                rows.push(("Kind".to_string(), "Folder".to_string(), normal));
                let parent = s
                    .dir
                    .path
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| PathBuf::from("/"));
                rows.push((
                    "Location".to_string(),
                    display_path(&parent, Some(&s.home)),
                    normal,
                ));
                rows.push(("Size".to_string(), "—".to_string(), muted));
                let modified = match s.dir.dir_meta.and_then(|m| format_modified(m.modified)) {
                    Some(text) => (text, normal),
                    None => ("Unknown".to_string(), muted),
                };
                rows.push(("Modified".to_string(), modified.0, modified.1));
                let perms = match s.dir.dir_meta {
                    Some(meta) => (format_permissions(meta.mode), normal),
                    None => ("Unknown".to_string(), muted),
                };
                rows.push(("Permissions".to_string(), perms.0, perms.1));
                let items = match &s.dir.status {
                    DirStatus::Loading => {
                        if s.dir.entries.is_empty() {
                            ("Counting…".to_string(), muted)
                        } else {
                            (format!("{} items (counting…)", s.dir.visible_len()), muted)
                        }
                    }
                    DirStatus::Failed(_) => ("Unavailable".to_string(), muted),
                    DirStatus::Loaded => {
                        let visible = s.dir.visible_len();
                        let hidden = s.dir.hidden_count;
                        let word = if visible == 1 {
                            "1 item".to_string()
                        } else {
                            format!("{visible} items")
                        };
                        if !s.show_hidden && hidden > 0 {
                            (format!("{word} · {hidden} hidden"), normal)
                        } else {
                            (word, normal)
                        }
                    }
                };
                rows.push(("Items".to_string(), items.0, items.1));
            }
        }
        rows
    }

    fn draw_content(&mut self, layer: &mut Layer, layout: &mut Layout, rect: Rect) {
        let s = self.state;
        let focused = s.focus == FocusRegion::List;
        layer.rect(self.panel_base(rect, false, focused));

        let visible_len = s.dir.visible_len();
        match s.view {
            ViewMode::List => self.draw_list_content(layer, layout, rect, visible_len),
            ViewMode::Grid => self.draw_grid_content(layer, layout, rect, visible_len),
        }

        // Empty/loading/error/hidden-only states share one presentation.
        let show_state = match &s.dir.status {
            DirStatus::Failed(_) => true,
            DirStatus::Loading => s.dir.entries.is_empty() || visible_len == 0,
            DirStatus::Loaded => visible_len == 0,
        };
        if show_state {
            layout.row_first = 0;
            layout.visible_rows = 1;
            layout.grid_cols = 1;
            layout.scrollbar_track = None;
            layout.scrollbar_thumb = None;
            let top = match s.view {
                ViewMode::List => rect.y + CONTENT_HEADER_H + 4.0,
                ViewMode::Grid => rect.y + 12.0,
            };
            let bottom = rect.bottom() - 6.0;
            self.draw_list_state(layer, rect, top, bottom);
        }
        // Silence unused warning when list header path not built in grid tests.
        let _ = focused;
    }

    fn partial_banner(&mut self, layer: &mut Layer, rect: Rect, list_bottom: &mut f32) {
        let Some(err) = &self.state.dir.partial_error else {
            return;
        };
        let banner_h = 28.0;
        let banner_y = *list_bottom - banner_h;
        let banner = Rect::new(rect.x + 10.0, banner_y, rect.w - 20.0, banner_h);
        let p = self.p;
        layer.rect(
            RectPrim::solid(banner, 8.0, p.error)
                .fill_alpha(0.12)
                .border_rgba(1.0, Rgba::new(p.error, 0.5)),
        );
        layer.icon(
            Rect::new(banner.x + 9.0, banner.center_y() - 7.5, 15.0, 15.0),
            IconId::Alert,
            Rgba::opaque(p.error),
        );
        let style = TextStyle::sans(12.5, 500);
        let text = format!("Stopped early: {}", err.message);
        let shaped = self
            .text
            .fit_line(&text, style, (banner.w - 40.0).max(20.0));
        let ty = banner.center_y() - shaped.height * 0.5;
        layer.text(shaped, banner.x + 30.0, ty, Rgba::opaque(p.error));
        *list_bottom = banner_y - 4.0;
    }

    fn draw_list_content(
        &mut self,
        layer: &mut Layer,
        layout: &mut Layout,
        rect: Rect,
        visible_len: usize,
    ) {
        let s = self.state;
        let p = self.p;
        let inner_x = rect.x + 8.0;
        let inner_w = (rect.w - 24.0).max(120.0);

        let show_modified = inner_w >= 600.0;
        let show_size = inner_w >= 460.0;
        let show_type = inner_w >= 340.0;
        let type_w = if show_type { 164.0 } else { 0.0 };
        let mod_w = if show_modified { 148.0 } else { 0.0 };
        let size_w = if show_size { 74.0 } else { 0.0 };
        let type_x = inner_x + inner_w - type_w;
        let mod_x = if show_size { type_x - mod_w } else { type_x };
        let size_x = inner_x + inner_w - type_w - mod_w - size_w;
        let name_w = (inner_w - type_w - mod_w - size_w).max(120.0);
        let name_end = if show_size {
            size_x
        } else if show_modified {
            mod_x
        } else if show_type {
            type_x
        } else {
            inner_x + inner_w
        };

        // Column headers.
        let mut header_cols: Vec<(SortColumn, &'static str, f32, f32, f32)> = Vec::new();
        header_cols.push((
            SortColumn::Name,
            "Name",
            inner_x + 40.0,
            name_w - 40.0,
            inner_x,
        ));
        if show_size {
            header_cols.push((SortColumn::Size, "Size", size_x + 8.0, size_w - 8.0, size_x));
        }
        if show_modified {
            header_cols.push((
                SortColumn::Modified,
                "Modified",
                mod_x + 8.0,
                mod_w - 8.0,
                mod_x,
            ));
        }
        if show_type {
            header_cols.push((SortColumn::Type, "Type", type_x + 8.0, type_w - 8.0, type_x));
        }
        // Subtle vertical separators in the header echo the Signature list
        // mockup and keep the columns readable without heavy rules.
        for sep_x in [size_x, mod_x, type_x] {
            if sep_x > inner_x + 80.0 && sep_x < inner_x + inner_w - 20.0 {
                layer.rect(
                    RectPrim::solid(
                        Rect::new(sep_x, rect.y + 10.0, 1.0, CONTENT_HEADER_H - 20.0),
                        0.5,
                        p.row_separator,
                    )
                    .fill_alpha(0.75),
                );
            }
        }
        let header_cy = rect.y + CONTENT_HEADER_H * 0.5;
        for (col, label, text_x, text_w, hit_x) in &header_cols {
            let active = s.dir.sort.column == *col;
            let style = TextStyle::sans(12.5, if active { 700 } else { 500 });
            let shaped = self.text.fit_line(label, style, (*text_w).max(20.0));
            let color = if active {
                Rgba::opaque(p.text)
            } else {
                Rgba::opaque(p.text_muted)
            };
            let tx = *text_x;
            let ty = header_cy - shaped.height * 0.5;
            let w = shaped.width;
            layer.text(shaped, tx, ty, color);
            if active {
                let icon = if s.dir.sort.descending {
                    IconId::ChevronDown
                } else {
                    IconId::ChevronUp
                };
                layer.icon(
                    Rect::new(tx + w + 3.0, header_cy - 6.0, 12.0, 12.0),
                    icon,
                    Rgba::opaque(p.accent_bright),
                );
            }
            let hit_w = if *col == SortColumn::Name {
                name_w
            } else {
                *text_w
            };
            layout
                .list_header_hits
                .push((*col, Rect::new(*hit_x, rect.y, hit_w, CONTENT_HEADER_H)));
        }
        layer.rect(
            RectPrim::solid(
                Rect::new(rect.x + 8.0, rect.y + CONTENT_HEADER_H, rect.w - 16.0, 1.0),
                0.5,
                p.row_separator,
            )
            .fill_alpha(0.85),
        );

        let list_y = rect.y + CONTENT_HEADER_H + 4.0;
        let mut list_bottom = rect.bottom() - 6.0;
        self.partial_banner(layer, rect, &mut list_bottom);
        let list_h = (list_bottom - list_y).max(1.0);
        let visible_rows = ((list_h / ROW_HEIGHT).floor() as usize).max(1);
        layout.list_area = Rect::new(inner_x, list_y, inner_w, list_h);
        layout.visible_rows = visible_rows;
        layout.grid_cols = 1;
        layout.grid_cell_w = inner_w;

        if visible_len > 0 && !matches!(s.dir.status, DirStatus::Failed(_)) {
            let max_first = visible_len.saturating_sub(visible_rows);
            let first = s.dir.scroll_row.min(max_first);
            layout.row_first = first;
            let end = (first + visible_rows).min(visible_len);
            for pos in first..end {
                let y = list_y + (pos - first) as f32 * ROW_HEIGHT;
                let columns = RowColumns {
                    name_end,
                    show_size,
                    size_x,
                    size_w,
                    show_modified,
                    mod_x,
                    mod_w,
                    show_type,
                    type_x,
                    type_w,
                };
                self.draw_list_row(
                    layer,
                    pos,
                    Rect::new(inner_x, y, inner_w, ROW_HEIGHT),
                    &columns,
                );
            }
            if visible_len > visible_rows {
                self.draw_scrollbar(
                    layer,
                    layout,
                    rect.right() - 13.0,
                    list_y + 2.0,
                    (list_h - 4.0).max(10.0),
                    first,
                    visible_rows,
                    visible_len,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_scrollbar(
        &mut self,
        layer: &mut Layer,
        layout: &mut Layout,
        x: f32,
        y: f32,
        h: f32,
        first: usize,
        visible: usize,
        total: usize,
    ) {
        let p = self.p;
        let track = Rect::new(x, y, 4.0, h);
        let max_first = total.saturating_sub(visible);
        let ratio = visible as f32 / total.max(1) as f32;
        let thumb_h = (track.h * ratio).max(28.0).min(track.h);
        let travel = (track.h - thumb_h).max(0.0);
        let pos = if max_first > 0 {
            first as f32 / max_first as f32
        } else {
            0.0
        };
        let thumb = Rect::new(track.x, track.y + travel * pos, track.w, thumb_h);
        let hovered = self.state.hover == Some(Target::ScrollbarTrack);
        layer.rect(RectPrim::solid(track, 2.0, p.scrollbar).fill_alpha(0.30));
        layer.rect(RectPrim::solid(
            thumb,
            2.0,
            if hovered {
                p.scrollbar_hover
            } else {
                p.scrollbar
            },
        ));
        layout.scrollbar_track = Some(Rect::new(track.x - 5.0, track.y, 14.0, track.h));
        layout.scrollbar_thumb = Some(thumb);
    }

    fn draw_grid_content(
        &mut self,
        layer: &mut Layer,
        layout: &mut Layout,
        rect: Rect,
        visible_len: usize,
    ) {
        let s = self.state;
        let grid_y = rect.y + 12.0;
        let mut grid_bottom = rect.bottom() - 6.0;
        self.partial_banner(layer, rect, &mut grid_bottom);
        let grid_x = rect.x + 14.0;
        let avail_w = (rect.w - 36.0).max(120.0);
        let cols = (((avail_w + GRID_GAP) / (crate::state::GRID_MIN_CELL_W + GRID_GAP)).floor()
            as usize)
            .clamp(1, 8);
        let cell_w = (avail_w - GRID_GAP * (cols.saturating_sub(1)) as f32) / cols as f32;
        let grid_h = (grid_bottom - grid_y).max(1.0);
        let visible_rows = ((grid_h / GRID_ROW_HEIGHT).floor() as usize).max(1);
        layout.list_area = Rect::new(grid_x, grid_y, avail_w, grid_h);
        layout.grid_cols = cols;
        layout.grid_cell_w = cell_w;
        layout.visible_rows = visible_rows;
        layout.list_header_hits.clear();

        if visible_len == 0 || matches!(s.dir.status, DirStatus::Failed(_)) {
            return;
        }
        let total_rows = visible_len.div_ceil(cols);
        let max_first = total_rows.saturating_sub(visible_rows);
        let first = s.dir.scroll_row.min(max_first);
        layout.row_first = first;
        for row_off in 0..visible_rows {
            let row = first + row_off;
            if row >= total_rows {
                break;
            }
            for col in 0..cols {
                let pos = row * cols + col;
                if pos >= visible_len {
                    break;
                }
                let slot = Rect::new(
                    grid_x + col as f32 * (cell_w + GRID_GAP),
                    grid_y + row_off as f32 * GRID_ROW_HEIGHT,
                    cell_w,
                    GRID_CARD_H,
                );
                self.draw_grid_card(layer, pos, slot);
            }
        }
        if total_rows > visible_rows {
            self.draw_scrollbar(
                layer,
                layout,
                rect.right() - 13.0,
                grid_y + 2.0,
                (grid_h - 4.0).max(10.0),
                first,
                visible_rows,
                total_rows,
            );
        }
    }

    fn draw_grid_card(&mut self, layer: &mut Layer, pos: usize, slot: Rect) {
        let s = self.state;
        let p = self.p;
        let Some(entry) = s.dir.visible_entry(pos) else {
            return;
        };
        let selected = s.dir.is_selected(&entry.name);
        let primary = s.dir.is_primary(&entry.name);
        let hovered = s.hover == Some(Target::Item(pos));
        let card = slot.inset(2.0, 2.0);
        if primary {
            layer.rect(
                RectPrim::filled(
                    card,
                    12.0,
                    Fill::Horizontal(
                        Rgba::new(p.selection_left, 0.88),
                        Rgba::new(p.selection_right, 0.82),
                    ),
                )
                .border(1.4, p.selection_border)
                .glow(4.0, p.selection_glow, 0.38),
            );
        } else if selected {
            layer.rect(
                RectPrim::filled(
                    card,
                    12.0,
                    Fill::Horizontal(
                        Rgba::new(p.selection_left, 0.72),
                        Rgba::new(p.selection_right, 0.62),
                    ),
                )
                .border_rgba(1.3, Rgba::new(p.selection_border, 0.92)),
            );
        } else if hovered {
            layer.rect(RectPrim::solid(card, 12.0, p.row_hover));
        }

        let icon_size = 88.0;
        let icon_rect = Rect::new(
            slot.center_x() - icon_size * 0.5,
            slot.y + 14.0,
            icon_size,
            icon_size,
        );
        let full_path = entry.path_in(&s.dir.path);
        let thumbnail = s.thumbnails.cache.get(&full_path).filter(|_| !s.is_trash());
        if let Some(tex) = thumbnail {
            let (w, h) = (tex.width.max(1) as f32, tex.height.max(1) as f32);
            let scale = (icon_rect.w / w).min(icon_rect.h / h);
            let iw = w * scale;
            let ih = h * scale;
            layer.image(
                Rect::new(
                    icon_rect.center_x() - iw * 0.5,
                    icon_rect.center_y() - ih * 0.5,
                    iw,
                    ih,
                ),
                tex.clone(),
                Some(icon_rect),
                1.0,
            );
        } else {
            let icon = if s.is_trash() {
                IconId::Trash
            } else if entry.kind == EntryKind::Directory {
                IconId::Folder
            } else {
                IconId::File
            };
            let tint = if s.is_trash() {
                Rgba::opaque(p.accent_bright)
            } else if entry.kind == EntryKind::Other {
                Rgba::new(p.text_muted, 1.0)
            } else if entry.meta.is_none() && entry.kind != EntryKind::Directory {
                Rgba::new(WHITE, 0.58)
            } else {
                Rgba::opaque(WHITE)
            };
            layer.icon(icon_rect, icon, tint);
        }
        if entry.kind == EntryKind::Symlink {
            let badge = Rect::new(
                icon_rect.right() - 24.0,
                icon_rect.bottom() - 24.0,
                26.0,
                26.0,
            );
            layer.rect(RectPrim::solid(badge, 13.0, p.panel).border(1.0, p.panel_border_strong));
            layer.icon(
                Rect::new(badge.x + 6.0, badge.y + 6.0, 14.0, 14.0),
                IconId::Symlink,
                Rgba::opaque(if selected {
                    p.selection_text
                } else {
                    p.accent_bright
                }),
            );
        }

        let name_style = TextStyle::sans(13.5, if primary { 500 } else { 400 });
        let name = s.display_entry_name(entry);
        let max_w = (slot.w - 20.0).max(24.0);
        let shaped = self
            .text
            .shape_in_width(&name, name_style, max_w, TextAlign::Center, 2);
        let name_y = icon_rect.bottom() + 9.0;
        let color = if selected {
            Rgba::opaque(p.selection_text)
        } else {
            Rgba::opaque(p.text)
        };
        layer.text(shaped, slot.x + 10.0, name_y, color);
        if selected && s.dir.selected_count() > 1 {
            let badge = Rect::new(card.right() - 24.0, card.y + 8.0, 18.0, 18.0);
            layer.rect(RectPrim::solid(badge, 9.0, p.selection_left));
            layer.icon(
                Rect::new(badge.x + 3.5, badge.y + 3.5, 11.0, 11.0),
                IconId::Check,
                Rgba::opaque(p.selection_text),
            );
        }
    }

    fn draw_list_row(&mut self, layer: &mut Layer, pos: usize, slot: Rect, columns: &RowColumns) {
        let s = self.state;
        let p = self.p;
        let Some(entry) = s.dir.visible_entry(pos) else {
            return;
        };
        let row = Rect::new(slot.x, slot.y + 1.0, slot.w, ROW_HEIGHT - 2.0);
        let selected = s.dir.is_selected(&entry.name);
        let primary = s.dir.is_primary(&entry.name);
        let hovered = s.hover == Some(Target::Item(pos));
        if primary {
            layer.rect(
                RectPrim::filled(
                    row,
                    8.0,
                    Fill::Horizontal(
                        Rgba::opaque(p.selection_left),
                        Rgba::opaque(p.selection_right),
                    ),
                )
                .border(1.0, p.selection_border)
                .glow(2.5, p.selection_glow, 0.28),
            );
        } else if selected {
            layer.rect(
                RectPrim::filled(
                    row,
                    8.0,
                    Fill::Horizontal(
                        Rgba::new(p.selection_left, 0.86),
                        Rgba::new(p.selection_right, 0.78),
                    ),
                )
                .border_rgba(1.2, Rgba::new(p.selection_border, 0.82)),
            );
        } else if hovered {
            layer.rect(RectPrim::solid(row, 8.0, p.row_hover));
        }

        let icon = if s.is_trash() {
            IconId::Trash
        } else if entry.kind == EntryKind::Directory {
            IconId::Folder
        } else {
            IconId::File
        };
        let icon_size = 24.0;
        let icon_rect = Rect::new(
            row.x + 8.0,
            row.center_y() - icon_size * 0.5,
            icon_size,
            icon_size,
        );
        let tint = if s.is_trash() {
            Rgba::opaque(p.accent_bright)
        } else if entry.kind == EntryKind::Other {
            Rgba::new(p.text_muted, 1.0)
        } else if entry.meta.is_none() && entry.kind != EntryKind::Directory {
            Rgba::new(WHITE, 0.58)
        } else {
            Rgba::opaque(WHITE)
        };
        layer.icon(icon_rect, icon, tint);
        if entry.kind == EntryKind::Symlink {
            let badge = Rect::new(
                icon_rect.right() - 10.0,
                icon_rect.bottom() - 10.0,
                13.0,
                13.0,
            );
            layer.icon(
                badge,
                IconId::Symlink,
                Rgba::opaque(if selected {
                    p.selection_text
                } else {
                    p.accent_bright
                }),
            );
        }

        // Name.
        let name_style = TextStyle::sans(14.5, if primary { 500 } else { 400 });
        let name = s.display_entry_name(entry);
        let name_x = row.x + 40.0;
        let name_max = (columns.name_end - 10.0) - name_x;
        let shaped = self.text.fit_line(&name, name_style, name_max.max(12.0));
        let name_color = if selected {
            Rgba::opaque(p.selection_text)
        } else {
            Rgba::opaque(p.text)
        };
        let nty = row.center_y() - shaped.height * 0.5;
        layer.text(shaped, name_x, nty, name_color);

        let meta_color = |unknown: bool| -> Rgba {
            if selected {
                Rgba::new(p.selection_text, 0.94)
            } else if unknown {
                Rgba::opaque(p.text_muted)
            } else {
                Rgba::opaque(p.text_secondary)
            }
        };

        // Size.
        if columns.show_size {
            let (text, unknown) = match entry.kind {
                EntryKind::Directory | EntryKind::Symlink => ("—".to_string(), false),
                _ => match entry.meta {
                    Some(meta) => (format_size_column(meta.len), false),
                    None => ("Unknown".to_string(), true),
                },
            };
            let style = TextStyle::mono(12.5, 500);
            let shaped = self.text.fit_line(&text, style, columns.size_w - 12.0);
            let x = columns.size_x + columns.size_w - shaped.width - 10.0;
            let sty = row.center_y() - shaped.height * 0.5;
            layer.text(shaped, x, sty, meta_color(unknown));
        }

        // Modified.
        if columns.show_modified {
            let (text, unknown) = match entry.meta.and_then(|m| format_modified(m.modified)) {
                Some(text) => (text, false),
                None => ("Unknown".to_string(), true),
            };
            let style = TextStyle::mono(12.0, 500);
            let shaped = self.text.fit_line(&text, style, columns.mod_w - 16.0);
            let mty = row.center_y() - shaped.height * 0.5;
            layer.text(shaped, columns.mod_x + 8.0, mty, meta_color(unknown));
        }

        // Type / kind.
        if columns.show_type {
            let style = TextStyle::sans(13.0, 400);
            let shaped = self
                .text
                .fit_line(entry.kind_label, style, columns.type_w - 16.0);
            let tty = row.center_y() - shaped.height * 0.5;
            layer.text(shaped, columns.type_x + 8.0, tty, meta_color(false));
        }

        if !selected {
            layer.rect(
                RectPrim::solid(
                    Rect::new(row.x + 12.0, slot.bottom() - 0.5, row.w - 24.0, 1.0),
                    0.5,
                    p.row_separator,
                )
                .fill_alpha(0.45),
            );
        }
    }

    fn draw_list_state(&mut self, layer: &mut Layer, panel: Rect, top: f32, bottom: f32) {
        let s = self.state;
        let p = self.p;
        let area_x = panel.x + 8.0;
        let area_w = (panel.w - 24.0).max(80.0);
        let center_x = area_x + area_w * 0.5;
        let center_y = (top + bottom) * 0.5;

        enum Kind<'a> {
            Loading,
            Error(&'a ScanError),
            HiddenOnly,
            Empty,
        }
        let kind = match &s.dir.status {
            DirStatus::Failed(err) => Kind::Error(err),
            DirStatus::Loading => Kind::Loading,
            DirStatus::Loaded => match (&s.dir.partial_error, s.dir.entries.is_empty()) {
                (Some(err), true) => Kind::Error(err),
                _ if s.dir.entries.is_empty() => Kind::Empty,
                _ => Kind::HiddenOnly,
            },
        };

        let title_style = TextStyle::sans(17.0, 700);
        let body_style = TextStyle::sans(13.0, 400);
        let mono_style = TextStyle::mono(12.0, 500);
        let detail_style = TextStyle::mono(11.5, 400);

        match kind {
            Kind::Loading => {
                let icon_size = 54.0;
                let gap = 12.0;
                let t_style = TextStyle::sans(15.5, 500);
                let b_style = TextStyle::mono(11.5, 500);
                let title_shaped = self.shape("Loading folder…", t_style);
                let body_shaped = self.shape("Reading directory entries", b_style);
                let total = icon_size + gap + title_shaped.height + 2.0 + body_shaped.height;
                let y0 = center_y - total * 0.5;
                layer.icon(
                    Rect::new(center_x - icon_size * 0.5, y0, icon_size, icon_size),
                    IconId::Folder,
                    Rgba::new(WHITE, 0.45),
                );
                let shaped = self.shape("Loading folder…", t_style);
                layer.text(
                    shaped.clone(),
                    center_x - shaped.width * 0.5,
                    y0 + icon_size + gap,
                    Rgba::opaque(p.text_secondary),
                );
                let shaped = self.shape("Reading directory entries", b_style);
                layer.text(
                    shaped.clone(),
                    center_x - shaped.width * 0.5,
                    y0 + icon_size + gap + title_shaped.height + 2.0,
                    Rgba::opaque(p.text_muted),
                );
            }
            Kind::Error(err) => {
                let icon = match err.kind {
                    crate::fs::ScanErrorKind::PermissionDenied => IconId::Lock,
                    _ => IconId::Alert,
                };
                let title_shaped = self.text.fit_line(err.title(), title_style, area_w - 20.0);
                let body_shaped = self.shape(err.detail(), body_style);
                let body_shaped = if body_shaped.width <= area_w - 20.0 {
                    body_shaped
                } else {
                    self.text.shape_in_width(
                        err.detail(),
                        body_style,
                        area_w - 20.0,
                        TextAlign::Center,
                        2,
                    )
                };
                let path_text = display_path(&s.dir.path, Some(&s.home));
                let path_shaped = self.text.fit_line(&path_text, mono_style, area_w - 40.0);
                let raw_shaped = self
                    .text
                    .fit_line(&err.message, detail_style, area_w - 40.0);
                let icon_size = 40.0;
                let total = icon_size
                    + 12.0
                    + title_shaped.height
                    + 5.0
                    + body_shaped.height
                    + 8.0
                    + path_shaped.height
                    + 2.0
                    + raw_shaped.height;
                let mut y = (center_y - total * 0.5).max(top + 10.0);
                layer.icon(
                    Rect::new(center_x - icon_size * 0.5, y, icon_size, icon_size),
                    icon,
                    Rgba::opaque(p.error),
                );
                y += icon_size + 12.0;
                layer.text(
                    title_shaped.clone(),
                    center_x - title_shaped.width * 0.5,
                    y,
                    Rgba::opaque(p.error),
                );
                y += title_shaped.height + 5.0;
                layer.text(
                    body_shaped.clone(),
                    center_x - body_shaped.width * 0.5,
                    y,
                    Rgba::opaque(p.text_secondary),
                );
                y += body_shaped.height + 8.0;
                layer.text(
                    path_shaped.clone(),
                    center_x - path_shaped.width * 0.5,
                    y,
                    Rgba::opaque(p.text_muted),
                );
                y += path_shaped.height + 2.0;
                layer.text(
                    raw_shaped.clone(),
                    center_x - raw_shaped.width * 0.5,
                    y,
                    Rgba::opaque(p.text_faint),
                );
            }
            Kind::HiddenOnly => {
                let icon_size = 54.0;
                let hidden = s.dir.hidden_count;
                let title = "No visible items";
                let body = format!(
                    "{hidden} hidden {} · press Ctrl+H or use the eye toggle",
                    if hidden == 1 { "item" } else { "items" }
                );
                let title_shaped = self.shape(title, title_style);
                let body_shaped = self.text.fit_line(&body, body_style, area_w - 30.0);
                let total = icon_size + 12.0 + title_shaped.height + 4.0 + body_shaped.height;
                let y0 = center_y - total * 0.5;
                layer.icon(
                    Rect::new(center_x - icon_size * 0.5, y0, icon_size, icon_size),
                    IconId::EyeOff,
                    Rgba::new(p.text_muted, 0.9),
                );
                let mut y = y0 + icon_size + 12.0;
                layer.text(
                    title_shaped.clone(),
                    center_x - title_shaped.width * 0.5,
                    y,
                    Rgba::opaque(p.text),
                );
                y += title_shaped.height + 4.0;
                layer.text(
                    body_shaped.clone(),
                    center_x - body_shaped.width * 0.5,
                    y,
                    Rgba::opaque(p.text_secondary),
                );
            }
            Kind::Empty => {
                let icon_size = 54.0;
                let title = "This folder is empty";
                let body = "There are no items here.";
                let path_text = display_path(&s.dir.path, Some(&s.home));
                let title_shaped = self.shape(title, title_style);
                let body_shaped = self.shape(body, body_style);
                let path_shaped = self.text.fit_line(&path_text, mono_style, area_w - 40.0);
                let total = icon_size
                    + 12.0
                    + title_shaped.height
                    + 4.0
                    + body_shaped.height
                    + 8.0
                    + path_shaped.height;
                let y0 = center_y - total * 0.5;
                layer.icon(
                    Rect::new(center_x - icon_size * 0.5, y0, icon_size, icon_size),
                    IconId::Folder,
                    Rgba::new(WHITE, 0.72),
                );
                let mut y = y0 + icon_size + 12.0;
                layer.text(
                    title_shaped.clone(),
                    center_x - title_shaped.width * 0.5,
                    y,
                    Rgba::opaque(p.text),
                );
                y += title_shaped.height + 4.0;
                layer.text(
                    body_shaped.clone(),
                    center_x - body_shaped.width * 0.5,
                    y,
                    Rgba::opaque(p.text_secondary),
                );
                y += body_shaped.height + 8.0;
                layer.text(
                    path_shaped.clone(),
                    center_x - path_shaped.width * 0.5,
                    y,
                    Rgba::opaque(p.text_muted),
                );
            }
        }
    }

    fn draw_toast_and_dnd(&mut self, layer: &mut Layer, layout: &mut Layout) {
        let s = self.state;
        let p = self.p;
        if s.dnd_hover {
            let text = "Drop to copy here (conflict-safe, no silent overwrite)";
            let style = TextStyle::sans(13.5, 500);
            let shaped = self.shape(text, style);
            let w = (shaped.width + 44.0).min(layout.content.w - 24.0);
            let pill = Rect::new(
                layout.content.center_x() - w * 0.5,
                layout.content.center_y() - 22.0,
                w,
                44.0,
            );
            layer.rect(
                RectPrim::solid(pill, 12.0, p.panel)
                    .border(1.4, p.accent_bright)
                    .glow(16.0, p.selection_glow, 0.45),
            );
            layer.icon(
                Rect::new(pill.x + 14.0, pill.center_y() - 9.0, 18.0, 18.0),
                IconId::Download,
                Rgba::opaque(p.accent_bright),
            );
            let tty = pill.center_y() - shaped.height * 0.5;
            layer.text(shaped, pill.x + 40.0, tty, Rgba::opaque(p.text));
        }
        if let Some(transient) = &s.transient {
            let style = TextStyle::sans(13.0, 500);
            let max_w = (layout.viewport.0 - 48.0).max(120.0) - 64.0;
            let shaped = self.text.fit_line(&transient.text, style, max_w);
            let w = shaped.width + 58.0;
            let pill = Rect::new(
                layout.status.center_x() - w * 0.5,
                layout.status.y - 12.0 - 36.0,
                w,
                36.0,
            );
            layer.rect(
                RectPrim::solid(pill, 10.0, p.panel)
                    .border(1.0, p.selection_border)
                    .glow(10.0, p.shadow, 0.5),
            );
            layer.icon(
                Rect::new(pill.x + 13.0, pill.center_y() - 8.0, 16.0, 16.0),
                IconId::Check,
                Rgba::opaque(p.accent_bright),
            );
            let tty = pill.center_y() - shaped.height * 0.5;
            layer.text(shaped, pill.x + 36.0, tty, Rgba::opaque(p.text));
        }
    }

    fn draw_menu(&mut self, layer: &mut Layer, layout: &mut Layout) {
        let s = self.state;
        let p = self.p;
        let Some(menu) = &s.menu else {
            return;
        };
        if menu.items.is_empty() {
            return;
        }
        let label_style = TextStyle::sans(13.0, 500);
        let mut max_label = 0.0f32;
        for item in &menu.items {
            max_label = max_label.max(self.shape(&item.label, label_style).width);
        }
        let vw = layout.viewport.0;
        let vh = layout.viewport.1;
        let width = (max_label + 16.0 + 8.0 + 24.0).max(192.0).min(vw - 16.0);
        let height = menu.items.len() as f32 * MENU_ITEM_H + MENU_PAD * 2.0;
        let x = menu.anchor.0.clamp(8.0, (vw - width - 8.0).max(8.0));
        let y = menu.anchor.1.clamp(8.0, (vh - height - 8.0).max(8.0));
        let panel = Rect::new(x, y, width, height);
        layer.rect(
            RectPrim::vertical(panel, 10.0, p.panel, p.panel_bottom)
                .border(1.0, p.panel_border_strong)
                .glow(20.0, p.shadow, 0.68),
        );
        let mut item_rects = Vec::with_capacity(menu.items.len());
        for (index, item) in menu.items.iter().enumerate() {
            let rect = Rect::new(
                panel.x + MENU_PAD,
                panel.y + MENU_PAD + index as f32 * MENU_ITEM_H,
                panel.w - MENU_PAD * 2.0,
                MENU_ITEM_H,
            );
            let hovered = menu.hovered == Some(index) || s.hover == Some(Target::MenuItem(index));
            if hovered {
                layer.rect(RectPrim::solid(rect, 6.0, p.button_hover));
            }
            layer.icon(
                Rect::new(rect.x + 8.0, rect.center_y() - 8.0, 16.0, 16.0),
                item.icon,
                Rgba::opaque(if hovered { p.accent_bright } else { p.text }),
            );
            let shaped = self
                .text
                .fit_line(&item.label, label_style, (rect.w - 40.0).max(20.0));
            let ty = rect.center_y() - shaped.height * 0.5;
            layer.text(
                shaped,
                rect.x + 32.0,
                ty,
                Rgba::opaque(if hovered { p.accent_bright } else { p.text }),
            );
            item_rects.push(rect);
        }
        layout.menu = Some(MenuLayout {
            rect: panel,
            items: item_rects,
        });
    }

    fn draw_ops(&mut self, layer: &mut Layer, layout: &mut Layout) {
        let s = self.state;
        let p = self.p;
        let vw = layout.viewport.0;
        let vh = layout.viewport.1;
        layer.rect(
            RectPrim::solid(Rect::new(0.0, 0.0, vw, vh), 0.0, p.overlay_scrim)
                .fill_alpha(if p.is_light { 0.30 } else { 0.50 }),
        );
        let width = (vw - 48.0).clamp(280.0, 700.0);
        let height = (vh - 80.0).clamp(240.0, 580.0);
        let rect = Rect::new((vw - width) * 0.5, (vh - height) * 0.5, width, height);
        layer.rect(
            RectPrim::vertical(rect, 14.0, p.panel, p.panel_bottom)
                .border(1.0, p.panel_border_strong)
                .glow(26.0, p.shadow, 0.60),
        );
        let close = Rect::new(rect.right() - 42.0, rect.y + 12.0, 28.0, 28.0);
        let close_hover = s.hover == Some(Target::OpsClose);
        if close_hover {
            layer.rect(RectPrim::solid(close, 8.0, p.button_hover));
        }
        layer.icon(
            Rect::new(close.center_x() - 8.0, close.center_y() - 8.0, 16.0, 16.0),
            IconId::X,
            Rgba::opaque(if close_hover {
                p.text
            } else {
                p.text_secondary
            }),
        );
        layer.icon(
            Rect::new(
                rect.x + 20.0,
                rect.center_y() - rect.h * 0.5 + 12.0,
                20.0,
                20.0,
            ),
            IconId::Activity,
            Rgba::opaque(p.accent_bright),
        );
        let title = "Operations";
        let title_style = TextStyle::sans(18.0, 700);
        let title_shaped = self.shape(title, title_style);
        layer.text(
            title_shaped,
            rect.x + 48.0,
            rect.y + 14.0,
            Rgba::opaque(p.text),
        );
        let sub_style = TextStyle::mono(11.5, 500);
        let sub = "Journaled · local filesystem";
        let sub_shaped = self.text.fit_line(sub, sub_style, width - 110.0);
        layer.text(
            sub_shaped,
            rect.x + 48.0 + self.shape(title, title_style).width + 12.0,
            rect.y + 20.0,
            Rgba::opaque(p.text_muted),
        );
        layer.rect(
            RectPrim::solid(
                Rect::new(rect.x + 16.0, rect.y + 52.0, rect.w - 32.0, 1.0),
                0.5,
                p.row_separator,
            )
            .fill_alpha(0.9),
        );
        let mut y = rect.y + 64.0;
        let bottom = rect.bottom() - 14.0;
        let mut cancel_buttons = Vec::new();
        let active: Vec<crate::ops::JobProgress> = s.ops.active.clone();
        let mut shown_active = 0usize;
        for job in &active {
            if y + 84.0 > bottom {
                break;
            }
            shown_active += 1;
            let block = Rect::new(rect.x + 16.0, y, rect.w - 32.0, 78.0);
            layer.rect(
                RectPrim::solid(block, 10.0, p.panel.mix(p.accent, 0.08))
                    .border(1.0, p.panel_border),
            );
            let kind_style = TextStyle::sans(13.5, 700);
            let kind_shaped = self
                .text
                .fit_line(job.kind.verb(), kind_style, block.w - 150.0);
            let kind_w = kind_shaped.width;
            layer.text(
                kind_shaped,
                block.x + 12.0,
                block.y + 9.0,
                Rgba::opaque(p.text),
            );
            let state_text = job.state.label();
            let state_style = TextStyle::mono(11.0, 500);
            let state_shaped = self.shape(state_text, state_style);
            layer.text(
                state_shaped,
                block.x + 12.0 + kind_w + 10.0,
                block.y + 11.0,
                Rgba::opaque(if job.state == crate::ops::JobState::WaitingConflict {
                    p.warning
                } else {
                    p.accent_bright
                }),
            );
            let cancel = Rect::new(block.right() - 88.0, block.y + 10.0, 76.0, 26.0);
            let hovered = s.hover == Some(Target::OpsCancel(job.job_id));
            layer.rect(
                RectPrim::solid(cancel, 7.0, if hovered { p.button_hover } else { p.button })
                    .border(
                        1.0,
                        if hovered {
                            p.accent_bright
                        } else {
                            p.panel_border
                        },
                    ),
            );
            let cs = self.shape("Cancel", TextStyle::sans(11.5, 500));
            layer.text(
                cs.clone(),
                cancel.center_x() - cs.width * 0.5,
                cancel.center_y() - cs.height * 0.5,
                Rgba::opaque(p.text),
            );
            cancel_buttons.push((job.job_id, cancel));
            let counts = format!(
                "{} / {} items · {} / {}",
                job.completed_items,
                job.total_items,
                format_size_detail(job.done_bytes.min(job.total_bytes)),
                format_size_detail(job.total_bytes)
            );
            let counts_shaped =
                self.text
                    .fit_line(&counts, TextStyle::mono(11.0, 500), block.w - 24.0);
            layer.text(
                counts_shaped,
                block.x + 12.0,
                block.y + 32.0,
                Rgba::opaque(p.text_secondary),
            );
            let bar = Rect::new(block.x + 12.0, block.y + 52.0, block.w - 24.0, 6.0);
            layer.rect(RectPrim::solid(bar, 3.0, p.scrollbar).fill_alpha(0.35));
            let ratio = if job.total_bytes > 0 {
                (job.done_bytes as f32 / job.total_bytes as f32).clamp(0.0, 1.0)
            } else if job.total_items > 0 {
                (job.completed_items as f32 / job.total_items as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            if ratio > 0.0 {
                layer.rect(RectPrim::filled(
                    Rect::new(bar.x, bar.y, (bar.w * ratio).max(4.0), bar.h),
                    3.0,
                    Fill::Horizontal(
                        Rgba::opaque(p.selection_left),
                        Rgba::opaque(p.selection_right),
                    ),
                ));
            }
            if let Some(current) = &job.current {
                let cur_shaped =
                    self.text
                        .fit_line(current, TextStyle::sans(11.0, 400), block.w - 24.0);
                layer.text(
                    cur_shaped,
                    block.x + 12.0,
                    block.y + 62.0,
                    Rgba::opaque(p.text_muted),
                );
            }
            y += 86.0;
        }
        if active.is_empty() {
            let empty = self.shape("No active operations", TextStyle::sans(13.0, 500));
            layer.text(
                empty,
                rect.x + 22.0,
                y + 4.0,
                Rgba::opaque(p.text_secondary),
            );
            y += 32.0;
        } else {
            y += 4.0;
        }
        if y + 20.0 < bottom {
            layer.rect(
                RectPrim::solid(
                    Rect::new(rect.x + 16.0, y, rect.w - 32.0, 1.0),
                    0.5,
                    p.row_separator,
                )
                .fill_alpha(0.8),
            );
            y += 12.0;
            let head = self.shape("Recent receipts", TextStyle::sans(12.5, 700));
            layer.text(head, rect.x + 20.0, y, Rgba::opaque(p.text));
            y += 24.0;
        }
        let receipts: Vec<crate::ops::OperationReceipt> =
            s.ops.receipts.iter().take(12).cloned().collect();
        let mut shown_receipts = 0usize;
        for receipt in &receipts {
            if y + 46.0 > bottom {
                break;
            }
            shown_receipts += 1;
            let tone = match receipt.state {
                crate::ops::JobState::Succeeded => p.accent_bright,
                crate::ops::JobState::Partial | crate::ops::JobState::Cancelled => p.warning,
                _ => p.error,
            };
            let dot = Rect::new(rect.x + 22.0, y + 5.0, 7.0, 7.0);
            layer.rect(RectPrim::solid(dot, 3.5, tone));
            let kind_style = TextStyle::sans(12.5, 700);
            let kind = format!("{} · {}", receipt.kind.label(), receipt.state.label());
            let kind_shaped = self.text.fit_line(&kind, kind_style, rect.w - 64.0);
            layer.text(kind_shaped, rect.x + 36.0, y, Rgba::opaque(p.text));
            let info = if receipt.cancelled_count() > 0 {
                format!(
                    "{} done · {} skipped · {} cancelled · {} failed · {}",
                    receipt.success_count(),
                    receipt.skipped_count(),
                    receipt.cancelled_count(),
                    receipt.failure_count(),
                    crate::fs::format_size_detail(receipt.attempted_bytes)
                )
            } else {
                format!(
                    "{} done · {} skipped · {} failed · {}",
                    receipt.success_count(),
                    receipt.skipped_count(),
                    receipt.failure_count(),
                    crate::fs::format_size_detail(receipt.attempted_bytes)
                )
            };
            let info_shaped = self
                .text
                .fit_line(&info, TextStyle::mono(11.0, 500), rect.w - 56.0);
            layer.text(
                info_shaped,
                rect.x + 36.0,
                y + 18.0,
                Rgba::opaque(p.text_secondary),
            );
            y += 36.0;
            let err_line = receipt
                .items
                .iter()
                .find_map(|i| i.error.as_ref())
                .or_else(|| receipt.notes.first());
            if let Some(err) = err_line {
                let err_shaped = self
                    .text
                    .fit_line(err, TextStyle::mono(10.5, 500), rect.w - 56.0);
                layer.text(err_shaped, rect.x + 36.0, y, Rgba::opaque(p.error));
                y += 16.0;
            }
            y += 4.0;
        }
        if receipts.is_empty() && active.is_empty() {
            let hint = "Operations, conflicts and completed receipts will appear here.";
            let hint_shaped = self
                .text
                .fit_line(hint, TextStyle::sans(12.0, 400), rect.w - 48.0);
            layer.text(hint_shaped, rect.x + 22.0, y, Rgba::opaque(p.text_muted));
        }
        let _ = (shown_active, shown_receipts);
        layout.ops = Some(OpsLayout {
            rect,
            close,
            cancel_buttons,
        });
    }

    fn draw_commander_header(
        &mut self,
        layer: &mut Layer,
        layout: &mut Layout,
        rect: Rect,
        side: PaneSide,
    ) {
        let s = self.state;
        let p = self.p;
        let active = s.commander.active == side;
        let header = Rect::new(rect.x, rect.y, rect.w, 34.0);
        layer.rect(
            RectPrim::vertical(rect, PANEL_RADIUS, p.panel, p.panel_bottom)
                .border(
                    if active { 1.4 } else { 1.0 },
                    if active {
                        p.accent_bright
                    } else {
                        p.panel_border
                    },
                )
                .glow(
                    if active { 4.0 } else { 0.0 },
                    p.selection_glow,
                    if active { 0.22 } else { 0.0 },
                ),
        );
        layer.rect(
            RectPrim::vertical(header, 11.0, p.panel, p.panel_bottom).border(
                if active { 1.4 } else { 1.0 },
                if active {
                    p.accent_bright
                } else {
                    p.panel_border
                },
            ),
        );
        if active {
            layer.rect(
                RectPrim::solid(
                    Rect::new(
                        header.x + 10.0,
                        header.bottom() - 2.0,
                        (header.w - 20.0).max(10.0),
                        2.0,
                    ),
                    1.0,
                    p.accent_bright,
                )
                .fill_alpha(0.85),
            );
        }
        let pane = if active {
            None
        } else {
            Some(&s.commander.inactive)
        };
        let path = if let Some(pane) = pane {
            pane.dir.path.clone()
        } else {
            s.dir.path.clone()
        };
        let title = format!(
            "{}{}",
            if side == PaneSide::Left {
                "LEFT PANE"
            } else {
                "RIGHT PANE"
            },
            if active { " · ACTIVE" } else { "" }
        );
        let badge_style = TextStyle::sans(10.5, 700).tracked(0.06);
        let badge = self.shape(&title, badge_style);
        let badge_color = if active {
            p.accent_bright
        } else {
            p.text_muted
        };
        layer.rect(
            RectPrim::solid(
                Rect::new(header.x + 10.0, header.y + 8.0, badge.width + 16.0, 18.0),
                5.0,
                if active {
                    p.accent.mix(p.panel, 0.35)
                } else {
                    p.chip
                },
            )
            .border(
                1.0,
                if active {
                    p.accent_bright
                } else {
                    p.panel_border
                },
            ),
        );
        layer.text(
            badge.clone(),
            header.x + 18.0,
            header.y + 11.0,
            Rgba::opaque(badge_color),
        );
        let mut right_reserve = 0.0;
        if active {
            let (copy_label, move_label) = commander_transfer_labels(side);
            let move_icon = if side == PaneSide::Left {
                IconId::ArrowRight
            } else {
                IconId::ArrowLeft
            };
            let show_actions = header.w >= 330.0;
            if show_actions {
                let bw = 64.0;
                let bh = 24.0;
                let by = header.y + 5.0;
                let move_rect = Rect::new(header.right() - 10.0 - bw, by, bw, bh);
                let copy_rect = Rect::new(move_rect.x - 6.0 - bw, by, bw, bh);
                for (r, label, target) in [
                    (copy_rect, copy_label, Target::CommanderCopyOther),
                    (move_rect, move_label, Target::CommanderMoveOther),
                ] {
                    let hovered = s.hover == Some(target);
                    layer.rect(
                        RectPrim::solid(r, 6.0, if hovered { p.button_hover } else { p.button })
                            .border(1.0, p.panel_border),
                    );
                    let ls = self
                        .text
                        .fit_line(label, TextStyle::sans(11.0, 600), r.w - 8.0);
                    layer.text(
                        ls.clone(),
                        r.center_x() - ls.width * 0.5,
                        r.center_y() - ls.height * 0.5,
                        Rgba::opaque(if hovered { p.text } else { p.text_secondary }),
                    );
                }
                layout.commander_copy_other = Some(copy_rect);
                layout.commander_move_other = Some(move_rect);
                right_reserve = bw * 2.0 + 26.0;
            } else {
                let bw = 24.0;
                let bh = 24.0;
                let by = header.y + 5.0;
                let move_rect = Rect::new(header.right() - 8.0 - bw, by, bw, bh);
                let copy_rect = Rect::new(move_rect.x - 4.0 - bw, by, bw, bh);
                for (r, icon, target) in [
                    (copy_rect, IconId::Copy, Target::CommanderCopyOther),
                    (move_rect, move_icon, Target::CommanderMoveOther),
                ] {
                    layer.rect(
                        RectPrim::solid(
                            r,
                            6.0,
                            if s.hover == Some(target) {
                                p.button_hover
                            } else {
                                p.button
                            },
                        )
                        .border(1.0, p.panel_border),
                    );
                    layer.icon(
                        Rect::new(r.center_x() - 7.0, r.center_y() - 7.0, 14.0, 14.0),
                        icon,
                        Rgba::opaque(p.text_secondary),
                    );
                }
                layout.commander_copy_other = Some(copy_rect);
                layout.commander_move_other = Some(move_rect);
                right_reserve = bw * 2.0 + 18.0;
            }
        }
        let path_label = display_path(&path, Some(&s.home));
        let text_x = header.x + 18.0 + badge.width + 16.0;
        let avail = (header.right() - 8.0 - right_reserve - text_x).max(20.0);
        let path_shape = self
            .text
            .fit_line(&path_label, TextStyle::mono(11.0, 500), avail);
        layer.text(
            path_shape,
            text_x,
            header.center_y() - 8.0,
            Rgba::opaque(if active { p.text } else { p.text_secondary }),
        );
        let _ = layout.commander_panes.len();
    }

    fn draw_commander_inactive(&mut self, layer: &mut Layer, layout: &mut Layout, rect: Rect) {
        let s = self.state;
        let p = self.p;
        let pane = &s.commander.inactive;
        let body = commander_inactive_body(rect);
        let (inactive_cols, inactive_rows) = commander_inactive_viewport(rect, pane.view);
        let visible_len = pane.dir.visible_len();
        if visible_len == 0 || matches!(pane.dir.status, DirStatus::Failed(_)) {
            let msg = match &pane.dir.status {
                DirStatus::Failed(err) => format!("{}: {}", err.title(), err.message),
                DirStatus::Loading => "Loading pane…".to_string(),
                DirStatus::Loaded => {
                    if pane.dir.entries.is_empty() {
                        "Empty folder".to_string()
                    } else {
                        "No visible items".to_string()
                    }
                }
            };
            let shaped = self
                .text
                .fit_line(&msg, TextStyle::sans(12.5, 500), body.w - 16.0);
            layer.text(
                shaped,
                body.x + 8.0,
                body.y + 12.0,
                Rgba::opaque(if matches!(pane.dir.status, DirStatus::Failed(_)) {
                    p.warning
                } else {
                    p.text_muted
                }),
            );
            return;
        }
        match pane.view {
            ViewMode::List => {
                let header_h = COMMANDER_LIST_HEADER_H;
                layer.rect(RectPrim::solid(
                    Rect::new(body.x, body.y, body.w, header_h),
                    6.0,
                    p.chip,
                ));
                let name_shape = self.shape("Name", TextStyle::sans(11.5, 600));
                layer.text(
                    name_shape,
                    body.x + 34.0,
                    body.y + 7.0,
                    Rgba::opaque(p.text_muted),
                );
                let list_y = body.y + header_h + COMMANDER_LIST_TOP_GAP;
                let row_h = COMMANDER_LIST_ROW_H;
                let rows = inactive_rows;
                let max_first = visible_len.saturating_sub(rows);
                let first = pane.dir.scroll_row.min(max_first);
                let end = (first + rows).min(visible_len);
                for pos in first..end {
                    let Some(entry) = pane.dir.visible_entry(pos) else {
                        continue;
                    };
                    let row = Rect::new(
                        body.x,
                        list_y + (pos - first) as f32 * row_h,
                        body.w,
                        row_h - 2.0,
                    );
                    let selected = pane.dir.is_selected(&entry.name);
                    let primary = pane.dir.is_primary(&entry.name);
                    if selected || primary {
                        layer.rect(
                            RectPrim::solid(
                                row,
                                6.0,
                                if primary {
                                    p.selection_left.mix(p.panel, 0.35)
                                } else {
                                    p.row_hover
                                },
                            )
                            .border_rgba(
                                1.0,
                                Rgba::new(
                                    if primary {
                                        p.selection_border
                                    } else {
                                        p.panel_border
                                    },
                                    0.9,
                                ),
                            ),
                        );
                    }
                    let icon = if entry.kind == EntryKind::Directory {
                        IconId::FolderLine
                    } else if entry.kind == EntryKind::Symlink {
                        IconId::Symlink
                    } else {
                        IconId::File
                    };
                    layer.icon(
                        Rect::new(row.x + 9.0, row.center_y() - 7.0, 14.0, 14.0),
                        icon,
                        Rgba::opaque(if entry.kind == EntryKind::Directory {
                            p.accent_teal
                        } else {
                            p.text_muted
                        }),
                    );
                    let size_label = if entry.kind == EntryKind::File {
                        entry
                            .meta
                            .map(|m| format_size_column(m.len))
                            .unwrap_or_else(|| "—".to_string())
                    } else {
                        "—".to_string()
                    };
                    let size_shape = self.shape(&size_label, TextStyle::mono(10.0, 500));
                    let name_w = (row.w - 38.0 - size_shape.width - 12.0).max(24.0);
                    let name = sanitize_os_str(&entry.name);
                    let fitted = self
                        .text
                        .fit_line(&name, TextStyle::sans(12.0, 500), name_w);
                    layer.text(
                        fitted,
                        row.x + 28.0,
                        row.center_y() - 8.0,
                        Rgba::opaque(if selected { p.selection_text } else { p.text }),
                    );
                    layer.text(
                        size_shape.clone(),
                        row.right() - 8.0 - size_shape.width,
                        row.center_y() - 8.0,
                        Rgba::opaque(p.text_muted),
                    );
                    layout.commander_inactive_items.push((pos, row));
                }
            }
            ViewMode::Grid => {
                let cols = inactive_cols;
                let gap = COMMANDER_GRID_GAP;
                let cell_w =
                    ((body.w - gap * (cols.saturating_sub(1)) as f32) / cols as f32).max(60.0);
                let cell_h = COMMANDER_GRID_CARD_H;
                let rows = inactive_rows;
                let total_rows = visible_len.div_ceil(cols);
                let max_first = total_rows.saturating_sub(rows);
                let first_row = pane.dir.scroll_row.min(max_first);
                for row_off in 0..rows {
                    let row_idx = first_row + row_off;
                    if row_idx >= total_rows {
                        break;
                    }
                    for col in 0..cols {
                        let pos = row_idx * cols + col;
                        if pos >= visible_len {
                            break;
                        }
                        let Some(entry) = pane.dir.visible_entry(pos) else {
                            continue;
                        };
                        let card = Rect::new(
                            body.x + col as f32 * (cell_w + gap),
                            body.y + row_off as f32 * (cell_h + gap),
                            cell_w,
                            cell_h,
                        );
                        let selected = pane.dir.is_selected(&entry.name);
                        layer.rect(
                            RectPrim::solid(
                                card,
                                9.0,
                                if selected {
                                    p.selection_left.mix(p.panel, 0.3)
                                } else {
                                    p.chip
                                },
                            )
                            .border(
                                1.0,
                                if selected {
                                    p.selection_border
                                } else {
                                    p.panel_border
                                },
                            ),
                        );
                        let full_path = entry.path_in(&pane.dir.path);
                        let icon_rect =
                            Rect::new(card.center_x() - 25.0, card.y + 11.0, 50.0, 50.0);
                        if let Some(tex) = s.thumbnails.cache.get(&full_path) {
                            let (w, h) = (tex.width.max(1) as f32, tex.height.max(1) as f32);
                            let scale = (icon_rect.w / w).min(icon_rect.h / h);
                            let iw = w * scale;
                            let ih = h * scale;
                            layer.image(
                                Rect::new(
                                    icon_rect.center_x() - iw * 0.5,
                                    icon_rect.center_y() - ih * 0.5,
                                    iw,
                                    ih,
                                ),
                                tex.clone(),
                                Some(icon_rect),
                                1.0,
                            );
                        } else {
                            let icon = if entry.kind == EntryKind::Directory {
                                IconId::Folder
                            } else {
                                IconId::File
                            };
                            layer.icon(icon_rect, icon, Rgba::opaque(WHITE));
                        }
                        let name = sanitize_os_str(&entry.name);
                        let shaped = self.text.shape_in_width(
                            &name,
                            TextStyle::sans(11.0, 500),
                            cell_w - 10.0,
                            TextAlign::Center,
                            2,
                        );
                        layer.text(
                            shaped,
                            card.x + 5.0,
                            card.y + 68.0,
                            Rgba::opaque(if selected { p.selection_text } else { p.text }),
                        );
                        layout.commander_inactive_items.push((pos, card));
                    }
                }
            }
        }
    }

    fn draw_lens(&mut self, layer: &mut Layer, layout: &mut Layout, rect: Rect, overlay: bool) {
        let s = self.state;
        let p = self.p;
        let lens = &s.lens;
        layer.rect(self.panel_base(rect, overlay, true));
        let header = Rect::new(rect.x, rect.y, rect.w, 44.0);
        let close = Rect::new(header.right() - 38.0, header.y + 8.0, 28.0, 28.0);
        let close_hover = s.hover == Some(Target::LensClose);
        if close_hover {
            layer.rect(RectPrim::solid(close, 8.0, p.button_hover));
        }
        layer.icon(
            Rect::new(close.center_x() - 8.0, close.center_y() - 8.0, 16.0, 16.0),
            IconId::X,
            Rgba::opaque(if close_hover {
                p.text
            } else {
                p.text_secondary
            }),
        );
        let title = self.shape("ZET Lens", TextStyle::sans(16.5, 700));
        layer.text(
            title.clone(),
            header.x + 16.0,
            header.y + 11.0,
            Rgba::opaque(p.accent_bright),
        );
        let kind = lens
            .data
            .as_ref()
            .map(|d| d.kind_label())
            .unwrap_or(if lens.loading { "Loading" } else { "Preview" });
        let badge_style = TextStyle::mono(10.0, 600);
        let badge = self.shape(kind, badge_style);
        let badge_rect = Rect::new(
            header.x + 22.0 + title.width,
            header.y + 13.0,
            badge.width + 14.0,
            20.0,
        );
        layer.rect(RectPrim::solid(badge_rect, 5.0, p.chip).border(1.0, p.panel_border));
        layer.text(
            badge.clone(),
            badge_rect.x + 7.0,
            header.y + 16.0,
            Rgba::opaque(p.text_secondary),
        );

        let mut zoom_in = None;
        let mut zoom_out = None;
        let mut page_prev = None;
        let mut page_next = None;
        let is_image = matches!(lens.data, Some(PreviewData::Image { .. }));
        let is_pdf = matches!(lens.data, Some(PreviewData::Pdf { .. }));
        let mut btn_right = header.right() - 44.0;
        if is_image || is_pdf {
            let bi = Rect::new(btn_right - 26.0, header.y + 10.0, 26.0, 24.0);
            btn_right = bi.x - 4.0;
            let bo = Rect::new(btn_right - 26.0, header.y + 10.0, 26.0, 24.0);
            zoom_in = Some(bi);
            zoom_out = Some(bo);
            for (r, label, target) in [
                (bo, "−", Target::LensZoomOut),
                (bi, "+", Target::LensZoomIn),
            ] {
                layer.rect(
                    RectPrim::solid(
                        r,
                        6.0,
                        if s.hover == Some(target) {
                            p.button_hover
                        } else {
                            p.button
                        },
                    )
                    .border(1.0, p.panel_border),
                );
                let ls = self.shape(label, TextStyle::sans(14.0, 700));
                layer.text(
                    ls.clone(),
                    r.center_x() - ls.width * 0.5,
                    r.center_y() - ls.height * 0.5,
                    Rgba::opaque(p.text),
                );
            }
            btn_right = bo.x - 8.0;
        }
        if is_pdf {
            let next = Rect::new(btn_right - 30.0, header.y + 10.0, 30.0, 24.0);
            let prev = Rect::new(next.x - 4.0 - 30.0, header.y + 10.0, 30.0, 24.0);
            page_prev = Some(prev);
            page_next = Some(next);
            for (r, icon, target) in [
                (prev, IconId::ArrowLeft, Target::LensPagePrev),
                (next, IconId::ArrowRight, Target::LensPageNext),
            ] {
                layer.rect(
                    RectPrim::solid(
                        r,
                        6.0,
                        if s.hover == Some(target) {
                            p.button_hover
                        } else {
                            p.button
                        },
                    )
                    .border(1.0, p.panel_border),
                );
                layer.icon(
                    Rect::new(r.center_x() - 7.0, r.center_y() - 7.0, 14.0, 14.0),
                    icon,
                    Rgba::opaque(p.text_secondary),
                );
            }
        }

        // File name and path summary.
        let name = lens
            .path
            .as_ref()
            .map(|path| {
                path.file_name()
                    .map(sanitize_os_str)
                    .unwrap_or_else(|| sanitize_os_str(path.as_os_str()))
            })
            .unwrap_or_else(|| "No selection".to_string());
        let name_shape = self.text.fit_line(
            &name,
            TextStyle::sans(13.0, 600),
            (header.w - 32.0).max(40.0),
        );
        layer.text(
            name_shape,
            header.x + 16.0,
            header.y + 46.0,
            Rgba::opaque(p.text),
        );
        let sub = lens
            .path
            .as_ref()
            .map(|p| display_path(p, Some(&s.home)))
            .unwrap_or_default();
        let sub_shape = self.text.fit_line(
            &sub,
            TextStyle::mono(10.0, 500),
            (header.w - 32.0).max(40.0),
        );
        layer.text(
            sub_shape,
            header.x + 16.0,
            header.y + 64.0,
            Rgba::opaque(p.text_muted),
        );

        let content = Rect::new(
            rect.x + 12.0,
            rect.y + 88.0,
            (rect.w - 24.0).max(40.0),
            (rect.bottom() - rect.y - 88.0 - 30.0).max(40.0),
        );
        layer.rect(
            RectPrim::solid(content, 8.0, p.chip.mix(p.panel, 0.45))
                .border(1.0, p.panel_border)
                .fill_alpha(0.85),
        );
        let inner = content.inset(8.0, 8.0);

        if lens.loading && lens.data.is_none() {
            let st = self.shape(
                "Loading preview in isolated worker…",
                TextStyle::sans(12.5, 500),
            );
            layer.text(
                st,
                inner.x + 4.0,
                inner.y + 6.0,
                Rgba::opaque(p.accent_bright),
            );
        } else if let Some(err) = &lens.error {
            let shaped = self.text.shape_in_width(
                err,
                TextStyle::sans(12.5, 500),
                inner.w - 12.0,
                TextAlign::Left,
                6,
            );
            layer.text(shaped, inner.x + 4.0, inner.y + 4.0, Rgba::opaque(p.error));
        } else if let Some(data) = &lens.data {
            match data {
                PreviewData::Image {
                    width,
                    height,
                    image,
                    ..
                } => {
                    let area = Rect::new(inner.x, inner.y, inner.w, (inner.h - 24.0).max(20.0));
                    let w = (*width).max(1) as f32;
                    let h = (*height).max(1) as f32;
                    let fit = (area.w / w).min(area.h / h);
                    let scale = fit * lens.zoom.clamp(0.25, 8.0);
                    let iw = w * scale;
                    let ih = h * scale;
                    let img_rect = Rect::new(
                        area.center_x() - iw * 0.5,
                        area.center_y() - ih * 0.5,
                        iw,
                        ih,
                    );
                    layer.rect(RectPrim::solid(inner, 6.0, p.panel_bottom));
                    layer.image(img_rect, image.texture.clone(), Some(area), 1.0);
                    let zlabel = self.shape(
                        &format!(
                            "{:.0}% · {}×{} · read-only",
                            lens.zoom * 100.0,
                            width,
                            height
                        ),
                        TextStyle::mono(10.0, 500),
                    );
                    layer.text(
                        zlabel.clone(),
                        content.x + 8.0,
                        content.bottom() - 18.0,
                        Rgba::opaque(p.text_secondary),
                    );
                }
                PreviewData::Text {
                    language,
                    lines,
                    truncated,
                    bytes,
                } => {
                    let line_h = 17.0;
                    let visible = (((inner.h - 22.0).max(17.0) / line_h).floor() as usize).max(1);
                    let start = lens.scroll.min(lines.len().saturating_sub(1));
                    let end = (start + visible).min(lines.len());
                    let num_w = 44.0;
                    for (slot, line) in lines[start..end].iter().enumerate() {
                        let y = inner.y + slot as f32 * line_h;
                        let num =
                            self.shape(&format!("{:>4}", line.number), TextStyle::mono(10.5, 500));
                        layer.text_clipped(
                            num,
                            inner.x + 2.0,
                            y,
                            Rgba::opaque(p.text_faint),
                            inner,
                        );
                        let mut x = inner.x + num_w;
                        for span in &line.spans {
                            if x > inner.right() - 4.0 {
                                break;
                            }
                            let shaped = self.shape(&span.text, TextStyle::mono(12.0, 500));
                            let width = shaped.width;
                            layer.text_clipped(
                                shaped,
                                x,
                                y,
                                Rgba::opaque(syntax_color(span.class, p)),
                                inner,
                            );
                            x += width;
                        }
                    }
                    let info = format!(
                        "{} · {} bytes{}{}",
                        language,
                        bytes,
                        if *truncated { " · truncated" } else { "" },
                        if lines.len() > start + visible {
                            format!(" · lines {}-{}/{}", start + 1, end, lines.len())
                        } else {
                            String::new()
                        },
                    );
                    let info_shape =
                        self.text
                            .fit_line(&info, TextStyle::mono(10.0, 500), inner.w - 8.0);
                    layer.text(
                        info_shape,
                        content.x + 8.0,
                        content.bottom() - 18.0,
                        Rgba::opaque(p.text_secondary),
                    );
                }
                PreviewData::Markdown {
                    blocks,
                    truncated,
                    bytes,
                } => {
                    let md_clip = Rect::new(
                        content.x,
                        content.y,
                        content.w,
                        (content.h - 24.0).max(20.0),
                    );
                    let mut y = content.y + 6.0 - lens.scroll as f32 * 18.0;
                    for block in blocks {
                        if y > md_clip.bottom() + 40.0 {
                            break;
                        }
                        let text: String = block.spans.iter().map(|s| s.text.as_str()).collect();
                        let (style, color, pad) = match block.kind {
                            MdBlockKind::Heading => {
                                let level = block.level.unwrap_or(1).clamp(1, 6);
                                let size = match level {
                                    1 => 20.0,
                                    2 => 17.0,
                                    3 => 15.0,
                                    _ => 13.5,
                                };
                                (TextStyle::sans(size, 700), p.text, 6.0)
                            }
                            MdBlockKind::Code => (TextStyle::mono(12.0, 500), p.accent_teal, 4.0),
                            MdBlockKind::Quote => {
                                (TextStyle::sans(12.5, 450), p.text_secondary, 4.0)
                            }
                            MdBlockKind::ListItem => (TextStyle::sans(12.5, 450), p.text, 2.0),
                            MdBlockKind::Rule => {
                                let line_y = y + 4.0;
                                if line_y >= md_clip.y && line_y <= md_clip.bottom() {
                                    layer.rect(RectPrim::solid(
                                        Rect::new(md_clip.x + 6.0, line_y, md_clip.w - 12.0, 1.0),
                                        0.5,
                                        p.row_separator,
                                    ));
                                }
                                y += 12.0;
                                continue;
                            }
                            MdBlockKind::Paragraph => (TextStyle::sans(12.5, 450), p.text, 4.0),
                        };
                        let mut text = text;
                        if block.kind == MdBlockKind::ListItem {
                            let prefix = if block.level == Some(1) { "" } else { "• " };
                            text = format!("{prefix}{text}");
                        } else if block.kind == MdBlockKind::Quote {
                            text = format!("│ {text}");
                        }
                        let shaped = self.text.shape_in_width(
                            &text,
                            style,
                            inner.w - 12.0,
                            TextAlign::Left,
                            64,
                        );
                        let h = shaped.height;
                        if y + h >= md_clip.y && y <= md_clip.bottom() {
                            layer.text_clipped(
                                shaped,
                                inner.x + 4.0,
                                y,
                                Rgba::opaque(match block.kind {
                                    MdBlockKind::Heading => p.text,
                                    MdBlockKind::Code => p.accent_teal,
                                    MdBlockKind::Quote => p.text_secondary,
                                    _ => color,
                                }),
                                md_clip,
                            );
                        }
                        y += h + pad + 4.0;
                    }
                    let info = format!(
                        "Markdown · {} bytes{}{}",
                        bytes,
                        if *truncated { " · truncated" } else { "" },
                        " · links inert"
                    );
                    let info_shape =
                        self.text
                            .fit_line(&info, TextStyle::mono(10.0, 500), inner.w - 8.0);
                    layer.text(
                        info_shape,
                        content.x + 8.0,
                        content.bottom() - 18.0,
                        Rgba::opaque(p.text_secondary),
                    );
                }
                PreviewData::Pdf {
                    page,
                    page_count,
                    image,
                    note,
                    ..
                } => {
                    if let Some(img) = image {
                        let w = img.texture.width.max(1) as f32;
                        let h = img.texture.height.max(1) as f32;
                        let fit = (inner.w / w).min((inner.h - 26.0).max(20.0) / h);
                        let scale = fit * lens.zoom.clamp(0.25, 8.0);
                        let iw = w * scale;
                        let ih = h * scale;
                        let clip = Rect::new(inner.x, inner.y, inner.w, (inner.h - 24.0).max(10.0));
                        layer.image(
                            Rect::new(
                                clip.center_x() - iw * 0.5,
                                clip.center_y() - ih * 0.5,
                                iw,
                                ih,
                            ),
                            img.texture.clone(),
                            Some(clip),
                            1.0,
                        );
                    } else if let Some(note) = note {
                        let shaped = self.text.shape_in_width(
                            note,
                            TextStyle::sans(12.0, 500),
                            inner.w - 12.0,
                            TextAlign::Left,
                            6,
                        );
                        layer.text(
                            shaped,
                            inner.x + 4.0,
                            inner.y + 4.0,
                            Rgba::opaque(p.warning),
                        );
                    }
                    let info = format!("Page {} of {}", page, page_count);
                    let info_shape = self.shape(&info, TextStyle::mono(11.0, 600));
                    layer.text(
                        info_shape,
                        content.x + 8.0,
                        content.bottom() - 18.0,
                        Rgba::opaque(p.text_secondary),
                    );
                }
                PreviewData::Media {
                    kind,
                    metadata,
                    poster,
                    waveform,
                    note,
                } => {
                    let mut y = inner.y;
                    if let Some(img) = poster {
                        let max_h = (inner.h * 0.56).max(60.0);
                        let w = img.texture.width.max(1) as f32;
                        let h = img.texture.height.max(1) as f32;
                        let scale = (inner.w / w).min(max_h / h);
                        let iw = w * scale;
                        let ih = h * scale;
                        let rect = Rect::new(inner.x, y, iw, ih);
                        layer.image(rect, img.texture.clone(), Some(inner), 1.0);
                        y += ih + 8.0;
                    } else if !waveform.is_empty() {
                        let wave_h = (inner.h * 0.32).clamp(50.0, 160.0);
                        layer.rect(RectPrim::solid(
                            Rect::new(inner.x, y, inner.w, wave_h),
                            6.0,
                            p.panel_bottom,
                        ));
                        let n = waveform.len().max(1);
                        let bw = (inner.w - 8.0) / n as f32;
                        for (idx, peak) in waveform.iter().enumerate() {
                            let h = (wave_h - 8.0) * (*peak as f32 / 255.0).max(0.03);
                            layer.rect(RectPrim::solid(
                                Rect::new(
                                    inner.x + 4.0 + idx as f32 * bw,
                                    y + (wave_h - h) * 0.5,
                                    (bw - 1.0).max(1.0),
                                    h,
                                ),
                                1.0,
                                p.accent_teal,
                            ));
                        }
                        y += wave_h + 8.0;
                    }
                    let kind_label = match kind {
                        crate::preview::MediaKind::Audio => "Audio",
                        crate::preview::MediaKind::Video => "Video",
                    };
                    let mut lines = vec![
                        format!("{} · {}", kind_label, metadata.format),
                        format!(
                            "Duration: {}",
                            metadata
                                .duration_ms
                                .map(|ms| format!("{:.1}s", ms as f64 / 1000.0))
                                .unwrap_or_else(|| "Unknown".to_string())
                        ),
                        format!(
                            "Streams: {}{}",
                            metadata.audio_codec.as_deref().unwrap_or("—"),
                            metadata
                                .video_codec
                                .as_ref()
                                .map(|v| format!(" / {v}"))
                                .unwrap_or_default()
                        ),
                    ];
                    if let (Some(w), Some(h)) = (metadata.width, metadata.height) {
                        lines.push(format!("Frame: {w}×{h}"));
                    }
                    if let Some(note) = note {
                        lines.push(note.clone());
                    }
                    for line in lines {
                        if y + 18.0 > inner.bottom() {
                            break;
                        }
                        let shaped =
                            self.text
                                .fit_line(&line, TextStyle::sans(12.0, 500), inner.w - 8.0);
                        layer.text(shaped, inner.x + 4.0, y, Rgba::opaque(p.text_secondary));
                        y += 20.0;
                    }
                }
                PreviewData::Unsupported { reason, size } => {
                    let mut msg = reason.clone();
                    if let Some(size) = size {
                        msg.push_str(&format!(" ({size} bytes)"));
                    }
                    let shaped = self.text.shape_in_width(
                        &msg,
                        TextStyle::sans(12.5, 500),
                        inner.w - 12.0,
                        TextAlign::Left,
                        8,
                    );
                    layer.text(
                        shaped,
                        inner.x + 4.0,
                        inner.y + 4.0,
                        Rgba::opaque(p.warning),
                    );
                }
            }
        } else {
            let st = self.shape(
                "No preview selected. Press Space on a file.",
                TextStyle::sans(12.5, 500),
            );
            layer.text(st, inner.x + 4.0, inner.y + 6.0, Rgba::opaque(p.text_muted));
        }
        let footer = self.shape(
            "Read-only · isolated worker · no scripts/network",
            TextStyle::mono(9.5, 500),
        );
        layer.text(
            footer,
            rect.x + 16.0,
            rect.bottom() - 18.0,
            Rgba::opaque(p.text_faint),
        );
        layout.lens = Some(LensLayout {
            rect,
            close,
            zoom_in,
            zoom_out,
            page_prev,
            page_next,
            content,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn power_button(
        &mut self,
        layer: &mut Layer,
        layout: &mut Layout,
        rect: Rect,
        label: &str,
        action: PowerAction,
        active: bool,
        enabled: bool,
    ) {
        let p = self.p;
        let hovered = self.state.hover == Some(Target::Power(action));
        let fill = if !enabled {
            p.panel.mix(p.panel_bottom, 0.45)
        } else if active {
            p.panel.mix(p.accent, 0.30)
        } else if hovered {
            p.button_hover
        } else {
            p.button
        };
        layer.rect(RectPrim::solid(rect, 7.0, fill).border(
            1.0,
            if active {
                p.accent_bright
            } else {
                p.panel_border
            },
        ));
        let shaped =
            self.text
                .fit_line(label, TextStyle::sans(11.0, 600), (rect.w - 10.0).max(8.0));
        layer.text(
            shaped.clone(),
            rect.center_x() - shaped.width * 0.5,
            rect.center_y() - shaped.height * 0.5,
            Rgba::opaque(if !enabled {
                p.text_faint
            } else if active {
                p.text
            } else {
                p.text_secondary
            }),
        );
        if let Some(power) = layout.power.as_mut() {
            power.controls.push((action, rect));
            power.control_labels.push(label.to_string());
        }
    }

    fn power_field_box(
        &mut self,
        layer: &mut Layer,
        layout: &mut Layout,
        cell: Rect,
        field: PowerField,
        value: &str,
        placeholder: &str,
    ) {
        let p = self.p;
        let label = self.text.fit_line(
            field.label(),
            TextStyle::sans(9.5, 700).tracked(0.04),
            cell.w,
        );
        layer.text(label, cell.x, cell.y, Rgba::opaque(p.text_muted));
        let box_rect = Rect::new(cell.x, cell.y + 14.0, cell.w, (cell.h - 14.0).max(22.0));
        let editing = self.state.power.as_ref().and_then(|power| power.editing) == Some(field);
        let text_value = if editing {
            self.state
                .power
                .as_ref()
                .map(|power| power.edit_buffer.as_str())
                .unwrap_or("")
        } else {
            value
        };
        layer.rect(
            RectPrim::solid(box_rect, 6.0, p.panel.mix(p.backdrop[0], 0.35)).border(
                if editing { 1.2 } else { 1.0 },
                if editing {
                    p.accent_bright
                } else {
                    p.panel_border
                },
            ),
        );
        let shown = if text_value.is_empty() && !editing {
            placeholder.to_string()
        } else if editing {
            format!("{text_value}▏")
        } else {
            text_value.to_string()
        };
        let fitted = self.text.fit_line(
            &shown,
            TextStyle::mono(11.0, 500),
            (box_rect.w - 12.0).max(8.0),
        );
        layer.text(
            fitted,
            box_rect.x + 7.0,
            box_rect.center_y() - 8.0,
            Rgba::opaque(if text_value.is_empty() && !editing {
                p.text_faint
            } else {
                p.text
            }),
        );
        if let Some(power) = layout.power.as_mut() {
            power.fields.push((field, box_rect));
        }
    }

    fn power_section_title(&mut self, layer: &mut Layer, x: f32, y: f32, text: &str) {
        let p = self.p;
        let shaped = self
            .text
            .fit_line(text, TextStyle::sans(10.5, 700).tracked(0.06), 500.0);
        layer.text(shaped, x, y, Rgba::opaque(p.text_muted));
    }

    fn draw_power(&mut self, layer: &mut Layer, layout: &mut Layout, viewport: Rect) {
        let p = self.p;
        let w = viewport.w;
        let h = viewport.h;
        layer.rect(
            RectPrim::solid(viewport, 0.0, p.overlay_scrim).fill_alpha(if p.is_light {
                0.30
            } else {
                0.56
            }),
        );
        let panel_w = (w - 28.0).clamp(320.0, 1160.0);
        let panel_h = (h - 28.0).clamp(420.0, 720.0);
        let panel = Rect::new((w - panel_w) * 0.5, (h - panel_h) * 0.5, panel_w, panel_h);
        layer.rect(
            RectPrim::vertical(panel, 14.0, p.panel, p.panel_bottom)
                .border(1.0, p.panel_border_strong)
                .glow(24.0, p.shadow, 0.55),
        );
        layout.power = Some(PowerLayout {
            rect: panel,
            fields: Vec::new(),
            controls: Vec::new(),
            control_labels: Vec::new(),
            rows: Vec::new(),
            storage_tiles: Vec::new(),
        });
        let Some((tab, subtitle, status)) = self.state.power.as_ref().map(|power| {
            (
                power.tab,
                power.tab.subtitle().to_string(),
                power.status.clone(),
            )
        }) else {
            return;
        };
        let title = self.shape("Power Organization", TextStyle::sans(18.0, 700));
        layer.text(
            title.clone(),
            panel.x + 22.0,
            panel.y + 14.0,
            Rgba::opaque(p.text),
        );
        let sub_x = panel.x + 22.0 + title.width + 14.0;
        let sub = self.text.fit_line(
            &subtitle,
            TextStyle::sans(11.0, 500),
            (panel.right() - 52.0 - sub_x).max(40.0),
        );
        layer.text(sub, sub_x, panel.y + 20.0, Rgba::opaque(p.text_muted));
        let close = Rect::new(panel.right() - 40.0, panel.y + 12.0, 28.0, 28.0);
        self.power_button(layer, layout, close, "×", PowerAction::Close, false, true);

        // Tabs.
        let tab_y = panel.y + 52.0;
        let tab_gap = 6.0;
        let tab_w = ((panel.w - 36.0 - tab_gap * 5.0) / 6.0).max(40.0);
        for (i, t) in PowerTab::ALL.iter().enumerate() {
            let r = Rect::new(
                panel.x + 18.0 + i as f32 * (tab_w + tab_gap),
                tab_y,
                tab_w,
                28.0,
            );
            self.power_button(
                layer,
                layout,
                r,
                t.label(),
                PowerAction::Tab(*t),
                *t == tab,
                true,
            );
        }
        let content = Rect::new(
            panel.x + 18.0,
            panel.y + 92.0,
            panel.w - 36.0,
            (panel.h - 132.0).max(100.0),
        );
        match tab {
            PowerTab::BatchRename => self.draw_power_batch(layer, layout, content),
            PowerTab::Compare => self.draw_power_compare(layer, layout, content),
            PowerTab::Duplicates => self.draw_power_duplicates(layer, layout, content),
            PowerTab::Storage => self.draw_power_storage(layer, layout, content),
            PowerTab::Collections => self.draw_power_collections(layer, layout, content),
            PowerTab::Recovery => self.draw_power_recovery(layer, layout, content),
        }
        let footer = if let Some(status) = status {
            status
        } else if let Some(warning) = &self.state.collection_warning {
            warning.clone()
        } else {
            "Esc closes · Tab cycles workspaces · every action is explicit and journaled"
                .to_string()
        };
        let footer_shaped = self.text.fit_line(
            &footer,
            TextStyle::sans(10.5, 500),
            (panel.w - 44.0).max(40.0),
        );
        layer.text(
            footer_shaped,
            panel.x + 22.0,
            panel.bottom() - 18.0,
            Rgba::opaque(p.text_muted),
        );
    }

    fn draw_power_batch(&mut self, layer: &mut Layer, layout: &mut Layout, content: Rect) {
        let p = self.p;
        let Some(batch) = self.state.power.as_ref().map(|power| power.batch.clone()) else {
            return;
        };
        let gap = 10.0;
        let left_w = (content.w * 0.42).clamp(210.0, 430.0);
        let left = Rect::new(content.x, content.y, left_w, content.h);
        let right = Rect::new(
            content.x + left_w + gap,
            content.y,
            (content.w - left_w - gap).max(80.0),
            content.h,
        );
        let col_gap = 8.0;
        let field_w = (left.w - col_gap) / 2.0;
        let field_h = 42.0;
        let mut y = left.y + 10.0;
        let fields = [
            (PowerField::BatchFind, 0, 0, "text/regex"),
            (PowerField::BatchReplace, 1, 0, "replacement"),
            (PowerField::BatchPrefix, 0, 1, "prefix"),
            (PowerField::BatchSuffix, 1, 1, "suffix"),
            (PowerField::BatchNumberStart, 0, 3, "1"),
            (PowerField::BatchNumberPadding, 1, 3, "2"),
        ];
        let y_base = y;
        for (field, col, row, placeholder) in fields {
            let value = match field {
                PowerField::BatchFind => batch.rules.find.clone(),
                PowerField::BatchReplace => batch.rules.replace.clone(),
                PowerField::BatchPrefix => batch.rules.prefix.clone(),
                PowerField::BatchSuffix => batch.rules.suffix.clone(),
                PowerField::BatchNumberStart => batch.rules.number_start.to_string(),
                PowerField::BatchNumberPadding => batch.rules.number_padding.to_string(),
                _ => String::new(),
            };
            let row_y = y_base + row as f32 * (field_h + 8.0);
            let cell = Rect::new(
                left.x + col as f32 * (field_w + col_gap),
                row_y,
                field_w,
                field_h,
            );
            self.power_field_box(layer, layout, cell, field, &value, placeholder);
        }
        self.power_section_title(layer, left.x, y_base + 120.0, "NUMBERING");
        let _ = &mut y;
        // Toggles/text sections.
        let toggle_y = y_base + 204.0;
        let bw = (left.w - col_gap) / 2.0;
        self.power_button(
            layer,
            layout,
            Rect::new(left.x, toggle_y, bw, 26.0),
            if batch.rules.use_regex {
                "Regex: ON"
            } else {
                "Regex: literal"
            },
            PowerAction::ToggleRegex,
            batch.rules.use_regex,
            true,
        );
        self.power_button(
            layer,
            layout,
            Rect::new(left.x + bw + col_gap, toggle_y, bw, 26.0),
            if batch.rules.match_case {
                "Case: sensitive"
            } else {
                "Case: ignore"
            },
            PowerAction::ToggleCase,
            !batch.rules.match_case,
            true,
        );
        let toggle_y2 = toggle_y + 32.0;
        self.power_button(
            layer,
            layout,
            Rect::new(left.x, toggle_y2, bw, 26.0),
            if batch.rules.numbering {
                "Numbering: ON"
            } else {
                "Numbering: off"
            },
            PowerAction::ToggleNumbering,
            batch.rules.numbering,
            true,
        );
        self.power_button(
            layer,
            layout,
            Rect::new(left.x + bw + col_gap, toggle_y2, bw, 26.0),
            &format!("Number at: {}", batch.rules.number_position.label()),
            PowerAction::CycleNumberPosition,
            batch.rules.numbering,
            true,
        );
        let toggle_y3 = toggle_y2 + 32.0;
        self.power_button(
            layer,
            layout,
            Rect::new(left.x, toggle_y3, bw, 26.0),
            &format!("Name case: {}", batch.rules.name_case.label()),
            PowerAction::CycleNameCase,
            batch.rules.name_case != crate::batch_rename::CaseMode::Keep,
            true,
        );
        let ext_label = match &batch.rules.extension {
            crate::batch_rename::ExtensionMode::Keep => "Extension: Keep".to_string(),
            crate::batch_rename::ExtensionMode::Lower => "Extension: lower".to_string(),
            crate::batch_rename::ExtensionMode::Upper => "Extension: UPPER".to_string(),
            crate::batch_rename::ExtensionMode::Remove => "Extension: Remove".to_string(),
            crate::batch_rename::ExtensionMode::Replace(e) if e.is_empty() => {
                "Extension: Replace…".to_string()
            }
            crate::batch_rename::ExtensionMode::Replace(e) => format!("Extension: .{e}"),
        };
        self.power_button(
            layer,
            layout,
            Rect::new(left.x + bw + col_gap, toggle_y3, bw, 26.0),
            &ext_label,
            PowerAction::CycleExtension,
            !matches!(
                batch.rules.extension,
                crate::batch_rename::ExtensionMode::Keep
            ),
            true,
        );
        let ext_value = match &batch.rules.extension {
            crate::batch_rename::ExtensionMode::Replace(ext) => ext.clone(),
            _ => String::new(),
        };
        let ext_cell = Rect::new(left.x, toggle_y3 + 36.0, field_w, field_h);
        self.power_field_box(
            layer,
            layout,
            ext_cell,
            PowerField::BatchExtensionReplace,
            &ext_value,
            "e.g. txt",
        );
        let apply_y = left.bottom() - 42.0;
        let apply_label = format!("Confirm Rename ({} ready)", batch.plan.ready_count);
        self.power_button(
            layer,
            layout,
            Rect::new(left.x, apply_y, left.w, 30.0),
            &apply_label,
            PowerAction::BatchApply,
            batch.plan.can_apply(),
            batch.plan.can_apply() && !batch.loading,
        );
        layer.text(
            self.text.fit_line(
                &format!(
                    "Plan: {} ready · {} unchanged · {} invalid · {} duplicate · {} exists",
                    batch.plan.ready_count,
                    batch.plan.unchanged_count,
                    batch.plan.invalid_count,
                    batch.plan.collision_count,
                    batch.plan.exists_count
                ),
                TextStyle::sans(10.5, 500),
                left.w,
            ),
            left.x,
            left.bottom() - 64.0,
            Rgba::opaque(p.text_secondary),
        );

        // Preview list.
        layer.rect(
            RectPrim::solid(right, 9.0, p.panel.mix(p.backdrop[0], 0.28))
                .border(1.0, p.panel_border),
        );
        let header = format!(
            "Live preview · {} item(s){}",
            batch.plan.items.len(),
            if batch.loading { " · planning…" } else { "" }
        );
        layer.text(
            self.text
                .fit_line(&header, TextStyle::sans(11.0, 700), right.w - 20.0),
            right.x + 10.0,
            right.y + 8.0,
            Rgba::opaque(p.text),
        );
        let mut status_y = right.y + 28.0;
        if let Some(err) = batch.plan.error.as_deref().or(batch.error.as_deref()) {
            layer.text(
                self.text
                    .fit_line(err, TextStyle::sans(10.5, 500), right.w - 20.0),
                right.x + 10.0,
                status_y,
                Rgba::opaque(p.error),
            );
            status_y += 18.0;
        } else if batch.plan.ready_count > 0 && !batch.sources.is_empty() {
            layer.text(
                self.text.fit_line(
                    "Checked exact target list is previewed here; Confirm Rename authorizes this plan.",
                    TextStyle::sans(10.0, 500),
                    right.w - 20.0,
                ),
                right.x + 10.0,
                status_y,
                Rgba::opaque(p.text_muted),
            );
            status_y += 18.0;
        }
        let row_h = 30.0;
        let rows = (((right.bottom() - status_y - 6.0) / row_h).floor() as usize).max(1);
        for (index, item) in batch.plan.items.iter().take(rows).enumerate() {
            let row = Rect::new(
                right.x + 6.0,
                status_y + index as f32 * row_h,
                right.w - 12.0,
                row_h - 2.0,
            );
            layer.rect(RectPrim::solid(row, 5.0, p.chip).fill_alpha(0.55));
            let old_name = crate::fs::sanitize_os_str(&item.old_name);
            let new_name = item
                .new_name
                .as_ref()
                .map(|n| crate::fs::sanitize_os_str(n))
                .unwrap_or_else(|| "<invalid>".to_string());
            let color = match item.status {
                crate::batch_rename::RenameItemStatus::Ready => p.accent_teal,
                crate::batch_rename::RenameItemStatus::Unchanged => p.text_muted,
                _ => p.error,
            };
            let tag = self.shape(item.status.label(), TextStyle::sans(9.5, 700));
            let avail = (row.w - tag.width - 20.0).max(40.0);
            let display = format!("{old_name}  →  {new_name}");
            let fitted = self
                .text
                .fit_line(&display, TextStyle::mono(10.5, 500), avail);
            layer.text(
                self.text.fit_line(
                    &old_name,
                    TextStyle::mono(10.5, 500),
                    (avail * 0.38).max(20.0),
                ),
                row.x + 7.0,
                row.center_y() - 8.0,
                Rgba::opaque(if item.status.is_ready() {
                    p.text
                } else {
                    p.text_muted
                }),
            );
            let arrow_x = row.x + 7.0 + (avail * 0.38) + 8.0;
            layer.text(
                self.text.fit_line("→", TextStyle::sans(10.5, 600), 14.0),
                arrow_x,
                row.center_y() - 8.0,
                Rgba::opaque(p.text_faint),
            );
            let new_x = arrow_x + 16.0;
            let new_w = (row.w - tag.width - 24.0 - (new_x - row.x)).max(20.0);
            layer.text(
                self.text
                    .fit_line(&new_name, TextStyle::mono(10.5, 600), new_w),
                new_x,
                row.center_y() - 8.0,
                Rgba::opaque(color),
            );
            layer.text(
                tag.clone(),
                row.right() - tag.width - 7.0,
                row.center_y() - 8.0,
                Rgba::opaque(color),
            );
            let _ = fitted;
        }
        if batch.plan.items.len() > rows {
            layer.text(
                self.text.fit_line(
                    &format!("… {} more item(s) in plan", batch.plan.items.len() - rows),
                    TextStyle::sans(10.0, 500),
                    right.w - 20.0,
                ),
                right.x + 10.0,
                right.bottom() - 18.0,
                Rgba::opaque(p.text_muted),
            );
        }
    }

    fn draw_power_compare(&mut self, layer: &mut Layer, layout: &mut Layout, content: Rect) {
        let p = self.p;
        let Some(compare) = self.state.power.as_ref().map(|power| power.compare.clone()) else {
            return;
        };
        let left_path = compare
            .left
            .as_ref()
            .map(|path| crate::fs::display_path(path, Some(&self.state.home)))
            .unwrap_or_else(|| "Choose Commander panes".to_string());
        let right_path = compare
            .right
            .as_ref()
            .map(|path| crate::fs::display_path(path, Some(&self.state.home)))
            .unwrap_or_else(|| "not set".to_string());
        layer.text(
            self.text.fit_line(
                &format!("Left: {left_path}"),
                TextStyle::mono(10.5, 500),
                content.w * 0.48,
            ),
            content.x,
            content.y,
            Rgba::opaque(p.text_secondary),
        );
        layer.text(
            self.text.fit_line(
                &format!("Right: {right_path}"),
                TextStyle::mono(10.5, 500),
                content.w * 0.48,
            ),
            content.x + content.w * 0.5,
            content.y,
            Rgba::opaque(p.text_secondary),
        );
        let y2 = content.y + 20.0;
        let mut x = content.x;
        let btn = |x: &mut f32, w: f32| -> Rect {
            let r = Rect::new(*x, y2, w, 26.0);
            *x += w + 6.0;
            r
        };
        self.power_button(
            layer,
            layout,
            btn(&mut x, 116.0),
            if compare.compare_content {
                "Verify content: ON"
            } else {
                "Verify content: off"
            },
            PowerAction::CompareToggleContent,
            compare.compare_content,
            true,
        );
        self.power_button(
            layer,
            layout,
            btn(&mut x, 118.0),
            if compare.loading {
                "Comparing…"
            } else {
                "Compare panes"
            },
            PowerAction::CompareRun,
            false,
            compare.left.is_some() && compare.right.is_some() && !compare.loading,
        );
        let selected = compare.selected_entry().cloned();
        self.power_button(
            layer,
            layout,
            btn(&mut x, 96.0),
            "Copy L → R",
            PowerAction::CompareTransfer(CompareTransfer::CopyLeftToRight),
            false,
            selected.as_ref().is_some_and(|e| {
                e.left.is_some() && e.left_verified.is_some() && e.right_parent_identity.is_some()
            }) && !self.state.is_trash(),
        );
        self.power_button(
            layer,
            layout,
            btn(&mut x, 96.0),
            "Move L → R",
            PowerAction::CompareTransfer(CompareTransfer::MoveLeftToRight),
            false,
            selected.as_ref().is_some_and(|e| {
                e.left.is_some() && e.left_verified.is_some() && e.right_parent_identity.is_some()
            }) && !self.state.is_trash(),
        );
        self.power_button(
            layer,
            layout,
            btn(&mut x, 96.0),
            "Copy R → L",
            PowerAction::CompareTransfer(CompareTransfer::CopyRightToLeft),
            false,
            selected.as_ref().is_some_and(|e| {
                e.right.is_some() && e.right_verified.is_some() && e.left_parent_identity.is_some()
            }) && !self.state.is_trash(),
        );
        self.power_button(
            layer,
            layout,
            btn(&mut x, 96.0),
            "Move R → L",
            PowerAction::CompareTransfer(CompareTransfer::MoveRightToLeft),
            false,
            selected.as_ref().is_some_and(|e| {
                e.right.is_some() && e.right_verified.is_some() && e.left_parent_identity.is_some()
            }) && !self.state.is_trash(),
        );
        let summary = &compare.summary;
        let summary_text = format!(
            "{} total · {} identical · {} changed · {} left-only · {} right-only · {} unknown · {} content verified{}",
            summary.total(),
            summary.identical,
            summary.changed,
            summary.left_only,
            summary.right_only,
            summary.unknown,
            summary.content_verified,
            summary
                .partial
                .as_ref()
                .map(|s| format!(" · partial: {s}"))
                .unwrap_or_default()
        );
        layer.text(
            self.text
                .fit_line(&summary_text, TextStyle::sans(10.0, 500), content.w),
            content.x,
            y2 + 32.0,
            Rgba::opaque(p.text_muted),
        );
        let list_y = y2 + 50.0;
        let list_h = ((content.bottom() - list_y) * 0.52).max(80.0);
        let list_rect = Rect::new(content.x, list_y, content.w, list_h);
        layer.rect(
            RectPrim::solid(list_rect, 8.0, p.panel.mix(p.backdrop[0], 0.25))
                .border(1.0, p.panel_border),
        );
        let row_h = 28.0;
        let visible = ((list_h - 8.0) / row_h).floor().max(1.0) as usize;
        let start = compare.selected.saturating_sub(visible.saturating_sub(1));
        let end = (start + visible).min(compare.entries.len());
        if compare.entries.is_empty() {
            let msg = compare.error.clone().unwrap_or_else(|| {
                "No comparison yet. Enable ZET Commander and choose Compare panes.".to_string()
            });
            layer.text(
                self.text
                    .fit_line(&msg, TextStyle::sans(11.0, 500), list_rect.w - 20.0),
                list_rect.x + 10.0,
                list_rect.y + 14.0,
                Rgba::opaque(p.text_muted),
            );
        }
        for (slot, idx) in (start..end).enumerate() {
            let Some(entry) = compare.entries.get(idx) else {
                continue;
            };
            let row = Rect::new(
                list_rect.x + 6.0,
                list_rect.y + 5.0 + slot as f32 * row_h,
                list_rect.w - 12.0,
                row_h - 2.0,
            );
            if idx == compare.selected {
                layer.rect(
                    RectPrim::solid(row, 5.0, p.selection_left.mix(p.panel, 0.35))
                        .border(1.0, p.selection_border),
                );
            } else {
                layer.rect(RectPrim::solid(row, 5.0, p.chip).fill_alpha(0.45));
            }
            let class_color = match entry.class {
                crate::compare::CompareClass::Identical => p.accent_teal,
                crate::compare::CompareClass::Changed => p.warning,
                crate::compare::CompareClass::LeftOnly => p.accent_bright,
                crate::compare::CompareClass::RightOnly => p.accent,
                crate::compare::CompareClass::Unknown => p.error,
            };
            let rel = if entry.relative.as_os_str().is_empty() {
                ".".to_string()
            } else {
                crate::fs::sanitize_os_str(entry.relative.as_os_str())
            };
            layer.text(
                self.text
                    .fit_line(&rel, TextStyle::mono(11.0, 500), row.w * 0.47),
                row.x + 8.0,
                row.center_y() - 8.0,
                Rgba::opaque(p.text),
            );
            let badge = self.shape(entry.class.label(), TextStyle::sans(9.5, 700));
            let size_text = match (&entry.left_meta, &entry.right_meta) {
                (Some(l), Some(r)) => format!(
                    "{} / {}",
                    crate::fs::format_size_detail(l.size),
                    crate::fs::format_size_detail(r.size)
                ),
                (Some(l), None) => crate::fs::format_size_detail(l.size),
                (None, Some(r)) => crate::fs::format_size_detail(r.size),
                (None, None) => "—".to_string(),
            };
            layer.text(
                self.text
                    .fit_line(&size_text, TextStyle::mono(9.5, 500), row.w * 0.28),
                row.x + row.w * 0.53,
                row.center_y() - 8.0,
                Rgba::opaque(p.text_muted),
            );
            layer.text(
                badge.clone(),
                row.right() - badge.width - 8.0,
                row.center_y() - 8.0,
                Rgba::opaque(class_color),
            );
            if let Some(power) = layout.power.as_mut() {
                power.rows.push((PowerAction::CompareSelect(idx), row));
            }
        }
        if compare.entries.len() > end {
            layer.text(
                self.text.fit_line(
                    &format!("… {} more entries", compare.entries.len() - end),
                    TextStyle::sans(9.5, 500),
                    list_rect.w - 16.0,
                ),
                list_rect.x + 10.0,
                list_rect.bottom() - 14.0,
                Rgba::opaque(p.text_faint),
            );
        }
        // Details / diff panel.
        let detail = Rect::new(
            content.x,
            list_y + list_h + 8.0,
            content.w,
            (content.bottom() - (list_y + list_h + 8.0)).max(80.0),
        );
        layer.rect(
            RectPrim::solid(detail, 8.0, p.panel.mix(p.backdrop[0], 0.22))
                .border(1.0, p.panel_border),
        );
        if let Some(entry) = selected {
            let mut dy = detail.y + 8.0;
            let detail_line = entry.details.join(" · ");
            layer.text(
                self.text
                    .fit_line(&detail_line, TextStyle::sans(10.5, 500), detail.w - 20.0),
                detail.x + 10.0,
                dy,
                Rgba::opaque(p.text_secondary),
            );
            dy += 18.0;
            if let Some(diff) = &entry.diff {
                if let Some(note) = &diff.note {
                    layer.text(
                        self.text
                            .fit_line(note, TextStyle::sans(10.5, 500), detail.w - 20.0),
                        detail.x + 10.0,
                        dy,
                        Rgba::opaque(p.text_muted),
                    );
                    dy += 18.0;
                }
                let line_h = 16.0;
                let max_lines = (((detail.bottom() - dy - 6.0) / line_h).floor() as usize).max(1);
                for line in diff.lines.iter().take(max_lines) {
                    let (marker, text, color) = match line.kind {
                        crate::compare::DiffKind::Equal => {
                            (" ", line.left.clone().unwrap_or_default(), p.text_muted)
                        }
                        crate::compare::DiffKind::Delete => {
                            ("-", line.left.clone().unwrap_or_default(), p.error)
                        }
                        crate::compare::DiffKind::Insert => {
                            ("+", line.right.clone().unwrap_or_default(), p.accent_teal)
                        }
                        crate::compare::DiffKind::Replace => (
                            "~",
                            format!(
                                "{}  →  {}",
                                line.left.clone().unwrap_or_default(),
                                line.right.clone().unwrap_or_default()
                            ),
                            p.warning,
                        ),
                    };
                    layer.text(
                        self.text.fit_line(
                            &format!("{marker} {text}"),
                            TextStyle::mono(10.0, 500),
                            detail.w - 20.0,
                        ),
                        detail.x + 10.0,
                        dy,
                        Rgba::opaque(color),
                    );
                    dy += line_h;
                }
                if diff.truncated {
                    layer.text(
                        self.text.fit_line(
                            "… diff truncated (bounded preview)",
                            TextStyle::sans(9.5, 500),
                            detail.w - 20.0,
                        ),
                        detail.x + 10.0,
                        dy.min(detail.bottom() - 16.0),
                        Rgba::opaque(p.text_faint),
                    );
                }
            } else {
                layer.text(
                    self.text.fit_line(
                        "Select a changed text file to view a bounded diff; binary files show equality only.",
                        TextStyle::sans(10.0, 500),
                        detail.w - 20.0,
                    ),
                    detail.x + 10.0,
                    dy,
                    Rgba::opaque(p.text_muted),
                );
            }
        } else {
            layer.text(
                self.text.fit_line(
                    "Select a row to review details and optional text diff.",
                    TextStyle::sans(10.5, 500),
                    detail.w - 20.0,
                ),
                detail.x + 10.0,
                detail.y + 10.0,
                Rgba::opaque(p.text_muted),
            );
        }
    }

    fn draw_power_duplicates(&mut self, layer: &mut Layer, layout: &mut Layout, content: Rect) {
        let p = self.p;
        let Some(dups) = self
            .state
            .power
            .as_ref()
            .map(|power| power.duplicates.clone())
        else {
            return;
        };
        let root_text = if dups.roots.is_empty() {
            "No roots — add an explicit folder".to_string()
        } else {
            dups.roots
                .iter()
                .map(|r| crate::fs::display_path(r, Some(&self.state.home)))
                .collect::<Vec<_>>()
                .join("  ·  ")
        };
        layer.text(
            self.text.fit_line(
                &format!("Roots: {root_text}"),
                TextStyle::mono(10.5, 500),
                content.w,
            ),
            content.x,
            content.y,
            Rgba::opaque(p.text_secondary),
        );
        let y2 = content.y + 26.0;
        let next = |x: &mut f32, w: f32| -> Rect {
            let r = Rect::new(*x, y2, w, 28.0);
            *x += w + 6.0;
            r
        };
        let root_cell = Rect::new(content.x, y2, 250.0, 44.0);
        self.power_field_box(
            layer,
            layout,
            Rect::new(root_cell.x, y2 - 8.0, root_cell.w, 44.0),
            PowerField::DuplicateRoot,
            &dups.root_input,
            "/path/to/folder",
        );
        let mut x = content.x + root_cell.w + 10.0;
        self.power_button(
            layer,
            layout,
            next(&mut x, 80.0),
            "Add root",
            PowerAction::DuplicatesAddRoot,
            false,
            !dups.root_input.trim().is_empty(),
        );
        self.power_button(
            layer,
            layout,
            next(&mut x, 94.0),
            "Remove last",
            PowerAction::DuplicatesRemoveRoot,
            false,
            !dups.roots.is_empty() && !dups.loading,
        );
        self.power_button(
            layer,
            layout,
            next(&mut x, if dups.loading { 78.0 } else { 92.0 }),
            if dups.loading {
                "Scanning…"
            } else {
                "Scan roots"
            },
            PowerAction::DuplicatesScan,
            false,
            !dups.roots.is_empty() && !dups.loading,
        );
        self.power_button(
            layer,
            layout,
            next(&mut x, 76.0),
            "Cancel",
            PowerAction::DuplicatesCancel,
            false,
            dups.loading,
        );
        let checked_n = dups.checked.len();
        self.power_button(
            layer,
            layout,
            next(&mut x, 132.0),
            &format!("Trash checked ({checked_n})"),
            PowerAction::DuplicatesTrashSelected,
            false,
            checked_n > 0 && !dups.loading && !dups.checking,
        );
        let focused_file = dups.focused_file();
        self.power_button(
            layer,
            layout,
            next(&mut x, 88.0),
            "Inspect Lens",
            PowerAction::DuplicatesInspect,
            false,
            focused_file.is_some(),
        );
        self.power_button(
            layer,
            layout,
            next(&mut x, 74.0),
            "Reveal",
            PowerAction::DuplicatesReveal,
            false,
            focused_file.is_some(),
        );
        let progress = format!(
            "Phase: {} · scanned {} · hashed {} · {} group(s) · {} duplicate path(s) · {} hardlink path(s) · estimate {} reclaimable{}",
            if dups.phase.is_empty() {
                "idle"
            } else {
                &dups.phase
            },
            dups.scanned_entries,
            crate::fs::format_size_detail(dups.hashed_bytes),
            dups.summary.groups,
            dups.summary.duplicate_files,
            dups.summary.hardlink_paths,
            crate::fs::format_size_detail(dups.summary.reclaimable_estimate),
            dups.summary
                .partial
                .as_ref()
                .map(|s| format!(" · partial: {s}"))
                .unwrap_or_default()
        );
        layer.text(
            self.text
                .fit_line(&progress, TextStyle::sans(10.0, 500), content.w),
            content.x,
            y2 + 40.0,
            Rgba::opaque(p.text_muted),
        );
        layer.text(
            self.text.fit_line(
                "Reclaimable is a conservative estimate, not a guarantee. Nothing is selected by default; cleanup moves only explicitly checked verified copies to Trash.",
                TextStyle::sans(9.5, 500),
                content.w,
            ),
            content.x,
            y2 + 56.0,
            Rgba::opaque(p.text_faint),
        );
        let list_y = y2 + 74.0;
        let list_rect = Rect::new(
            content.x,
            list_y,
            content.w,
            (content.bottom() - list_y).max(80.0),
        );
        layer.rect(
            RectPrim::solid(list_rect, 8.0, p.panel.mix(p.backdrop[0], 0.25))
                .border(1.0, p.panel_border),
        );
        let rows = dups.rows();
        if rows.is_empty() {
            let msg = dups
                .error
                .clone()
                .or_else(|| dups.status.clone())
                .unwrap_or_else(|| {
                    "Add explicit folder roots and run a bounded size → hash → byte-equality scan."
                        .to_string()
                });
            layer.text(
                self.text
                    .fit_line(&msg, TextStyle::sans(11.0, 500), list_rect.w - 20.0),
                list_rect.x + 12.0,
                list_rect.y + 14.0,
                Rgba::opaque(p.text_muted),
            );
            return;
        }
        let row_h = 27.0;
        let visible = ((list_rect.h - 10.0) / row_h).floor().max(1.0) as usize;
        let sel = dups.selected_row.unwrap_or(0);
        let start = sel.saturating_sub(visible.saturating_sub(1));
        let end = (start + visible).min(rows.len());
        for (slot, row_idx) in (start..end).enumerate() {
            let row = Rect::new(
                list_rect.x + 6.0,
                list_rect.y + 5.0 + slot as f32 * row_h,
                list_rect.w - 12.0,
                row_h - 2.0,
            );
            let selected = dups.selected_row == Some(row_idx);
            match rows[row_idx] {
                DuplicateRow::Group(gi) => {
                    let Some(group) = dups.groups.get(gi) else {
                        continue;
                    };
                    layer.rect(
                        RectPrim::solid(row, 5.0, p.panel.mix(p.accent, 0.10))
                            .border(1.0, p.panel_border),
                    );
                    let label = format!(
                        "Group #{} · {} · {} independent cop{} · {} hardlink path(s) · estimate {}",
                        gi + 1,
                        crate::fs::format_size_detail(group.size),
                        group.independent_copies,
                        if group.independent_copies == 1 {
                            "y"
                        } else {
                            "ies"
                        },
                        group.hardlink_paths,
                        crate::fs::format_size_detail(group.reclaimable_estimate)
                    );
                    layer.text(
                        self.text
                            .fit_line(&label, TextStyle::sans(10.5, 700), row.w - 18.0),
                        row.x + 10.0,
                        row.center_y() - 8.0,
                        Rgba::opaque(p.text_secondary),
                    );
                    if let Some(power) = layout.power.as_mut() {
                        power.rows.push((PowerAction::DuplicatesRow(row_idx), row));
                    }
                }
                DuplicateRow::File(gi, fi) => {
                    let Some(file) = dups.groups.get(gi).and_then(|g| g.files.get(fi)) else {
                        continue;
                    };
                    if selected {
                        layer.rect(
                            RectPrim::solid(row, 5.0, p.selection_left.mix(p.panel, 0.35))
                                .border(1.0, p.selection_border),
                        );
                    } else {
                        layer.rect(RectPrim::solid(row, 5.0, p.chip).fill_alpha(0.35));
                    }
                    let checked = dups.checked.contains(&file.path);
                    let box_rect = Rect::new(row.x + 8.0, row.center_y() - 8.0, 16.0, 16.0);
                    layer.rect(
                        RectPrim::solid(
                            box_rect,
                            4.0,
                            if checked { p.accent_bright } else { p.panel },
                        )
                        .border(1.0, p.accent_bright),
                    );
                    if checked {
                        layer.icon(
                            Rect::new(box_rect.x + 2.0, box_rect.y + 2.0, 12.0, 12.0),
                            IconId::Check,
                            Rgba::opaque(p.panel),
                        );
                    }
                    let first_inode = dups.groups[gi]
                        .files
                        .iter()
                        .take(fi)
                        .any(|other| other.shares_inode(file));
                    let name = crate::fs::display_path(&file.path, Some(&self.state.home));
                    layer.text(
                        self.text
                            .fit_line(&name, TextStyle::mono(10.5, 500), row.w - 250.0),
                        row.x + 32.0,
                        row.center_y() - 8.0,
                        Rgba::opaque(if checked { p.text } else { p.text_secondary }),
                    );
                    let size_text = crate::fs::format_size_detail(file.size);
                    layer.text(
                        self.text
                            .fit_line(&size_text, TextStyle::mono(10.0, 500), 72.0),
                        row.right() - 168.0,
                        row.center_y() - 8.0,
                        Rgba::opaque(p.text_muted),
                    );
                    let badge = if first_inode { "HARDLINK" } else { "file" };
                    layer.text(
                        self.text.fit_line(badge, TextStyle::sans(9.0, 700), 76.0),
                        row.right() - 82.0,
                        row.center_y() - 8.0,
                        Rgba::opaque(if first_inode {
                            p.accent_teal
                        } else {
                            p.text_faint
                        }),
                    );
                    if let Some(power) = layout.power.as_mut() {
                        power.rows.push((PowerAction::DuplicatesRow(row_idx), row));
                    }
                }
            }
        }
        if rows.len() > end {
            layer.text(
                self.text.fit_line(
                    &format!(
                        "… {} more row(s) · {} checked",
                        rows.len() - end,
                        dups.checked.len()
                    ),
                    TextStyle::sans(9.5, 500),
                    list_rect.w - 20.0,
                ),
                list_rect.x + 10.0,
                list_rect.bottom() - 14.0,
                Rgba::opaque(p.text_faint),
            );
        }
        if let Some(msg) = &dups.status {
            layer.text(
                self.text
                    .fit_line(msg, TextStyle::sans(10.0, 500), content.w),
                content.x,
                content.bottom() - 14.0,
                Rgba::opaque(p.accent_bright),
            );
        }
    }

    fn draw_power_storage(&mut self, layer: &mut Layer, layout: &mut Layout, content: Rect) {
        let p = self.p;
        let Some(storage) = self.state.power.as_ref().map(|power| power.storage.clone()) else {
            return;
        };
        let report = storage.report.clone();
        let root_cell = Rect::new(content.x, content.y, 270.0, 42.0);
        self.power_field_box(
            layer,
            layout,
            root_cell,
            PowerField::StorageRoot,
            &storage.root_input,
            "absolute root",
        );
        let mut x = content.x + 280.0;
        let next = |x: &mut f32, w: f32| -> Rect {
            let r = Rect::new(*x, content.y + 16.0, w, 26.0);
            *x += w + 6.0;
            r
        };
        self.power_button(
            layer,
            layout,
            next(&mut x, 86.0),
            if storage.loading {
                "Scanning…"
            } else {
                "Scan root"
            },
            PowerAction::StorageScan,
            false,
            !storage.loading && !storage.root_input.trim().is_empty(),
        );
        self.power_button(
            layer,
            layout,
            next(&mut x, 70.0),
            "Cancel",
            PowerAction::StorageCancel,
            false,
            storage.loading,
        );
        self.power_button(
            layer,
            layout,
            next(&mut x, 78.0),
            if storage.include_hidden {
                "Hidden: ON"
            } else {
                "Hidden: off"
            },
            PowerAction::StorageToggleHidden,
            storage.include_hidden,
            true,
        );
        self.power_button(
            layer,
            layout,
            next(&mut x, 126.0),
            if storage.respect_boundaries {
                "FS boundaries: ON"
            } else {
                "FS boundaries: off"
            },
            PowerAction::StorageToggleBoundaries,
            storage.respect_boundaries,
            true,
        );
        self.power_button(
            layer,
            layout,
            next(&mut x, 62.0),
            "Up",
            PowerAction::StorageUp,
            false,
            storage.current_node.unwrap_or(0) > 0,
        );
        self.power_button(
            layer,
            layout,
            next(&mut x, 124.0),
            "Reveal in Explorer",
            PowerAction::StorageReveal,
            false,
            report.is_some(),
        );
        let mut info_y = content.y + 48.0;
        let summary = if let Some(report) = &report {
            format!(
                "Logical {} · Apparent {} · Allocated {} · {} files · {} dirs · {} symlinks · {} hardlink dup · sparse saved {} · {} FS skips{}",
                crate::fs::format_size_detail(report.total_logical_bytes),
                crate::fs::format_size_detail(report.total_apparent_bytes),
                crate::fs::format_size_detail(report.total_allocated_bytes),
                report.files,
                report.dirs,
                report.symlinks,
                report.hardlink_duplicates,
                crate::fs::format_size_detail(report.sparse_saved_bytes),
                report.cross_filesystem_skips,
                report
                    .partial
                    .as_ref()
                    .map(|s| format!(" · partial: {s}"))
                    .unwrap_or_default()
            )
        } else if storage.loading {
            format!(
                "Scanning {} entries · apparent {}…",
                storage.scanned_entries,
                crate::fs::format_size_detail(storage.apparent_bytes)
            )
        } else {
            storage
                .error
                .clone()
                .unwrap_or_else(|| "No storage report yet. Scan an explicit root.".to_string())
        };
        layer.text(
            self.text
                .fit_line(&summary, TextStyle::sans(10.0, 500), content.w),
            content.x,
            info_y,
            Rgba::opaque(p.text_muted),
        );
        info_y += 18.0;
        if let Some(report) = &report {
            let current = storage.current_node.unwrap_or(0);
            let breadcrumb = report
                .node(current)
                .map(|n| crate::fs::display_path(&n.path, Some(&self.state.home)))
                .unwrap_or_default();
            layer.text(
                self.text.fit_line(
                    &format!("Treemap drill-down: {breadcrumb}"),
                    TextStyle::mono(10.0, 500),
                    content.w,
                ),
                content.x,
                info_y,
                Rgba::opaque(p.text_secondary),
            );
            info_y += 18.0;
            let body_top = info_y;
            let body_h = (content.bottom() - body_top).max(120.0);
            let treemap_w = (content.w * 0.58).max(180.0);
            let treemap = Rect::new(content.x, body_top, treemap_w, body_h);
            layer.rect(
                RectPrim::solid(treemap, 9.0, p.panel.mix(p.backdrop[0], 0.35))
                    .border(1.0, p.panel_border),
            );
            // Build a two-level hierarchical slice-and-dice treemap.
            let children: Vec<(usize, u64, u64, bool, String)> = report
                .nodes
                .iter()
                .filter(|n| n.parent == Some(current))
                .map(|n| {
                    (
                        n.id,
                        n.logical_bytes.max(1),
                        n.logical_bytes,
                        n.is_dir,
                        n.display_name(),
                    )
                })
                .collect();
            let total: u64 = children.iter().map(|c| c.1).sum();
            let inner = treemap.inset(6.0, 6.0);
            if children.is_empty() || total == 0 {
                layer.text(
                    self.text.fit_line(
                        "No child items (empty folder or unreadable).",
                        TextStyle::sans(10.5, 500),
                        inner.w - 10.0,
                    ),
                    inner.x + 8.0,
                    inner.y + 10.0,
                    Rgba::opaque(p.text_muted),
                );
            } else {
                let mut tile_x = inner.x;
                let mut remaining_area = total.max(1);
                let mut remaining_width = inner.w;
                for (idx, child) in children.iter().enumerate() {
                    let w = if idx + 1 == children.len() {
                        remaining_width
                    } else {
                        let frac = child.1 as f64 / remaining_area.max(1) as f64;
                        (inner.w * frac as f32).clamp(1.0, (remaining_width - 1.0).max(1.0))
                    };
                    let rect = Rect::new(tile_x, inner.y, (w - 2.0).max(2.0), inner.h);
                    tile_x += w;
                    remaining_width = (remaining_width - w).max(0.0);
                    remaining_area = remaining_area.saturating_sub(child.1);
                    let palette_idx = idx % 4;
                    let color = match palette_idx {
                        0 => p.accent.mix(p.panel, 0.55),
                        1 => p.accent_teal.mix(p.panel, 0.55),
                        2 => p.selection_left.mix(p.panel, 0.55),
                        _ => p.accent_secondary.mix(p.panel, 0.55),
                    };
                    layer.rect(RectPrim::solid(rect, 5.0, color).border(
                        1.0,
                        if storage.selected_node == Some(child.0) {
                            p.accent_bright
                        } else {
                            p.panel_border
                        },
                    ));
                    // Draw grandchildren subdivisions for hierarchy.
                    if child.3 && rect.w > 42.0 {
                        let grand: Vec<(usize, u64)> = report
                            .nodes
                            .iter()
                            .filter(|n| n.parent == Some(child.0))
                            .map(|n| (n.id, n.logical_bytes.max(1)))
                            .collect();
                        let gtotal: u64 = grand.iter().map(|g| g.1).sum();
                        if gtotal > 0 {
                            let gy = rect.y + 4.0;
                            let gh = (rect.h - 8.0) / grand.len().max(1) as f32;
                            for (gi, (_, size)) in grand.iter().take(8).enumerate() {
                                let frac = (*size as f64 / gtotal as f64) as f32;
                                let sub = Rect::new(
                                    rect.x + 4.0 + 4.0,
                                    gy + gi as f32 * gh + 1.0,
                                    (rect.w - 14.0) * frac.clamp(0.15, 1.0),
                                    (gh - 2.0).max(2.0),
                                );
                                let sub_color = p.panel.mix(color, 0.55);
                                layer.rect(RectPrim::solid(sub, 2.0, sub_color).fill_alpha(0.8));
                            }
                        }
                    }
                    if rect.w > 54.0 {
                        let label =
                            format!("{}\n{}", child.4, crate::fs::format_size_detail(child.2));
                        layer.text(
                            self.text.fit_line(
                                &label.replace('\n', " · "),
                                TextStyle::sans(9.5, 600),
                                rect.w - 10.0,
                            ),
                            rect.x + 5.0,
                            rect.y + 5.0,
                            Rgba::opaque(p.text),
                        );
                    }
                    if let Some(power) = layout.power.as_mut() {
                        power.storage_tiles.push((child.0, rect));
                    }
                }
            }
            // Right lists: largest files, folders, extensions.
            let side_x = content.x + treemap_w + 12.0;
            let side_w = (content.right() - side_x).max(120.0);
            let mut sy = body_top;
            self.power_section_title(layer, side_x, sy, "LARGEST FILES");
            sy += 16.0;
            for node in report.largest_files.iter().take(6) {
                let row = Rect::new(side_x, sy, side_w, 22.0);
                layer.rect(RectPrim::solid(row, 4.0, p.chip).fill_alpha(0.4));
                let label = format!(
                    "{} · {}",
                    node.display_name(),
                    crate::fs::format_size_detail(node.apparent_bytes)
                );
                layer.text(
                    self.text
                        .fit_line(&label, TextStyle::mono(9.5, 500), side_w - 10.0),
                    row.x + 5.0,
                    row.center_y() - 7.0,
                    Rgba::opaque(p.text_secondary),
                );
                if let Some(power) = layout.power.as_mut() {
                    power.rows.push((PowerAction::StorageNode(node.id), row));
                }
                sy += 24.0;
            }
            sy += 4.0;
            self.power_section_title(layer, side_x, sy, "LARGEST FOLDERS");
            sy += 16.0;
            for node in report.largest_dirs.iter().take(5) {
                let row = Rect::new(side_x, sy, side_w, 22.0);
                let label = format!(
                    "{} · {}",
                    node.display_name(),
                    crate::fs::format_size_detail(node.logical_bytes)
                );
                layer.text(
                    self.text
                        .fit_line(&label, TextStyle::mono(9.5, 500), side_w - 8.0),
                    row.x + 4.0,
                    row.center_y() - 7.0,
                    Rgba::opaque(p.text_muted),
                );
                if let Some(power) = layout.power.as_mut() {
                    power.rows.push((PowerAction::StorageNode(node.id), row));
                }
                sy += 23.0;
            }
            sy += 4.0;
            self.power_section_title(layer, side_x, sy, "FILE TYPES");
            sy += 16.0;
            for ext in report.extensions.iter().take(6) {
                let label = format!(
                    ".{} · {} · {}",
                    ext.extension,
                    ext.files,
                    crate::fs::format_size_detail(ext.logical_bytes)
                );
                layer.text(
                    self.text
                        .fit_line(&label, TextStyle::mono(9.5, 500), side_w - 4.0),
                    side_x + 2.0,
                    sy,
                    Rgba::opaque(p.text_muted),
                );
                sy += 19.0;
            }
            if let Some(node) = storage.selected_node.and_then(|id| report.node(id)) {
                layer.text(
                    self.text.fit_line(
                        &format!(
                            "Selected: {} · logical {} · apparent {} · allocated {}",
                            crate::fs::display_path(&node.path, Some(&self.state.home)),
                            crate::fs::format_size_detail(node.logical_bytes),
                            crate::fs::format_size_detail(node.apparent_bytes),
                            crate::fs::format_size_detail(node.allocated_bytes)
                        ),
                        TextStyle::mono(9.5, 500),
                        content.w,
                    ),
                    content.x,
                    content.bottom() - 14.0,
                    Rgba::opaque(p.text_secondary),
                );
            }
        }
    }

    fn draw_power_collections(&mut self, layer: &mut Layer, layout: &mut Layout, content: Rect) {
        let p = self.p;
        let Some(collections) = self
            .state
            .power
            .as_ref()
            .map(|power| power.collections.clone())
        else {
            return;
        };
        let section = collections.section;
        // Section tabs + definitions list.
        let section_y = content.y;
        let mut sx = content.x;
        for sec in CollectionSection::ALL {
            let r = Rect::new(sx, section_y, 112.0, 26.0);
            sx += 118.0;
            self.power_button(
                layer,
                layout,
                r,
                sec.label(),
                PowerAction::CollectionsSection(sec),
                sec == section,
                true,
            );
        }
        let list_top = section_y + 34.0;
        let list_w = (content.w * 0.34).clamp(170.0, 360.0);
        let list_rect = Rect::new(
            content.x,
            list_top,
            list_w,
            (content.bottom() - list_top).max(120.0),
        );
        layer.rect(
            RectPrim::solid(list_rect, 8.0, p.panel.mix(p.backdrop[0], 0.25))
                .border(1.0, p.panel_border),
        );
        let (defs_len, names): (usize, Vec<(String, String)>) = match section {
            CollectionSection::Collections => (
                self.state.collections.collections.len(),
                self.state
                    .collections
                    .collections
                    .iter()
                    .map(|c| {
                        (
                            c.name.clone(),
                            if c.is_filter() {
                                format!("filter · {}", c.filter.summary())
                            } else {
                                format!("{} path(s)", c.paths.len())
                            },
                        )
                    })
                    .collect(),
            ),
            CollectionSection::Tags => (
                self.state.collections.tags.len(),
                self.state
                    .collections
                    .tags
                    .iter()
                    .map(|t| (format!("#{}", t.name), format!("{} path(s)", t.paths.len())))
                    .collect(),
            ),
            CollectionSection::SavedSearches => (
                self.state.collections.saved_searches.len(),
                self.state
                    .collections
                    .saved_searches
                    .iter()
                    .map(|s| (s.name.clone(), s.filter.summary()))
                    .collect(),
            ),
        };
        if defs_len == 0 {
            layer.text(
                self.text.fit_line(
                    "No definitions yet. Create one on the right.",
                    TextStyle::sans(10.5, 500),
                    list_rect.w - 16.0,
                ),
                list_rect.x + 8.0,
                list_rect.y + 12.0,
                Rgba::opaque(p.text_muted),
            );
        }
        let row_h = 34.0;
        let visible = ((list_rect.h - 8.0) / row_h).floor().max(1.0) as usize;
        let start = collections
            .selected
            .saturating_sub(visible.saturating_sub(1));
        let end = (start + visible).min(names.len());
        for (slot, idx) in (start..end).enumerate() {
            let Some((name, detail)) = names.get(idx) else {
                continue;
            };
            let row = Rect::new(
                list_rect.x + 5.0,
                list_rect.y + 5.0 + slot as f32 * row_h,
                list_rect.w - 10.0,
                row_h - 3.0,
            );
            if idx == collections.selected {
                layer.rect(
                    RectPrim::solid(row, 5.0, p.selection_left.mix(p.panel, 0.35))
                        .border(1.0, p.selection_border),
                );
            } else {
                layer.rect(RectPrim::solid(row, 5.0, p.chip).fill_alpha(0.35));
            }
            layer.text(
                self.text
                    .fit_line(name, TextStyle::sans(11.0, 600), row.w - 10.0),
                row.x + 7.0,
                row.y + 3.0,
                Rgba::opaque(p.text),
            );
            layer.text(
                self.text
                    .fit_line(detail, TextStyle::sans(9.0, 500), row.w - 10.0),
                row.x + 7.0,
                row.y + 17.0,
                Rgba::opaque(p.text_muted),
            );
            if let Some(power) = layout.power.as_mut() {
                power.rows.push((PowerAction::CollectionsSelect(idx), row));
            }
        }
        // Right management panel.
        let right_x = content.x + list_w + 12.0;
        let right_w = (content.right() - right_x).max(180.0);
        let name_cell = Rect::new(right_x, list_top, 190.0, 40.0);
        self.power_field_box(
            layer,
            layout,
            name_cell,
            PowerField::CollectionName,
            &collections.name_input,
            "name",
        );
        let mut bx = right_x + 200.0;
        let b = |x: &mut f32, w: f32, y: f32| -> Rect {
            let r = Rect::new(*x, y, w, 26.0);
            *x += w + 5.0;
            r
        };
        let buttons: Vec<(&str, PowerAction, bool)> = match section {
            CollectionSection::Collections => vec![
                ("New from selection", PowerAction::CollectionsNew, true),
                ("Create filter", PowerAction::CollectionsNewFilter, true),
                (
                    "Add selection",
                    PowerAction::CollectionsAddSelection,
                    defs_len > 0,
                ),
                (
                    "Rename",
                    PowerAction::CollectionsRename,
                    defs_len > 0 && !collections.name_input.trim().is_empty(),
                ),
                ("Delete", PowerAction::CollectionsDelete, defs_len > 0),
            ],
            CollectionSection::Tags => vec![
                ("New tag", PowerAction::CollectionsNew, true),
                (
                    "Tag selection",
                    PowerAction::CollectionsAssignTag,
                    defs_len > 0,
                ),
                (
                    "Rename",
                    PowerAction::CollectionsRename,
                    defs_len > 0 && !collections.name_input.trim().is_empty(),
                ),
                ("Delete", PowerAction::CollectionsDelete, defs_len > 0),
            ],
            CollectionSection::SavedSearches => vec![
                ("New saved search", PowerAction::CollectionsNew, true),
                (
                    "Rename",
                    PowerAction::CollectionsRename,
                    defs_len > 0 && !collections.name_input.trim().is_empty(),
                ),
                ("Delete", PowerAction::CollectionsDelete, defs_len > 0),
                ("Run query", PowerAction::CollectionsRunQuery, defs_len > 0),
            ],
        };
        let mut by = list_top;
        for (label, action, enabled) in buttons {
            let bw = ((label.chars().count() as f32 * 6.4) + 18.0).clamp(62.0, 148.0);
            if bx + bw > content.right() {
                bx = right_x;
                by += 30.0;
            }
            self.power_button(
                layer,
                layout,
                b(&mut bx, bw, by),
                label,
                action,
                false,
                enabled,
            );
        }
        // Filter editor (reusable filename/extension/size/date filter).
        let filter_y = list_top + 68.0;
        self.power_section_title(
            layer,
            right_x,
            filter_y,
            "REUSABLE FILTER (filename · extension · size · date)",
        );
        let fy = filter_y + 16.0;
        let fgap = 6.0;
        let fw = (right_w - fgap * 2.0) / 3.0;
        let filter_fields = [
            (
                PowerField::FilterNameContains,
                &collections.filter_name_contains,
                "contains",
            ),
            (
                PowerField::FilterExtension,
                &collections.filter_extension,
                "ext",
            ),
            (
                PowerField::FilterMinSize,
                &collections.filter_min_size,
                "min e.g. 1K",
            ),
            (
                PowerField::FilterMaxSize,
                &collections.filter_max_size,
                "max e.g. 10M",
            ),
            (
                PowerField::FilterAfterDate,
                &collections.filter_after_date,
                "YYYY-MM-DD",
            ),
            (
                PowerField::FilterBeforeDate,
                &collections.filter_before_date,
                "YYYY-MM-DD",
            ),
        ];
        for (i, (field, value, placeholder)) in filter_fields.into_iter().enumerate() {
            let col = i % 3;
            let row = i / 3;
            let cell = Rect::new(
                right_x + col as f32 * (fw + fgap),
                fy + row as f32 * 44.0,
                fw,
                40.0,
            );
            self.power_field_box(layer, layout, cell, field, value, placeholder);
        }
        // Results panel.
        let results_y = fy + 96.0;
        let results_rect = Rect::new(
            right_x,
            results_y,
            right_w,
            (content.bottom() - results_y).max(100.0),
        );
        layer.rect(
            RectPrim::solid(results_rect, 8.0, p.panel.mix(p.backdrop[0], 0.25))
                .border(1.0, p.panel_border),
        );
        let header = format!(
            "Resolved paths · {}{}{}",
            collections.entries.len(),
            if collections.loading {
                " · resolving…"
            } else {
                ""
            },
            collections
                .partial
                .as_ref()
                .map(|s| format!(" · partial: {s}"))
                .unwrap_or_default()
        );
        layer.text(
            self.text
                .fit_line(&header, TextStyle::sans(10.5, 700), results_rect.w - 224.0),
            results_rect.x + 8.0,
            results_rect.y + 6.0,
            Rgba::opaque(p.text_secondary),
        );
        let selected_entry_ok = collections.selected_entry.is_some();
        self.power_button(
            layer,
            layout,
            Rect::new(
                results_rect.right() - 216.0,
                results_rect.y + 4.0,
                66.0,
                22.0,
            ),
            "Inspect",
            PowerAction::CollectionsInspect,
            false,
            selected_entry_ok,
        );
        self.power_button(
            layer,
            layout,
            Rect::new(
                results_rect.right() - 146.0,
                results_rect.y + 4.0,
                66.0,
                22.0,
            ),
            "Reveal",
            PowerAction::CollectionsReveal,
            false,
            selected_entry_ok,
        );
        let remove_label = match section {
            CollectionSection::Tags => "Untag",
            _ => "Remove",
        };
        self.power_button(
            layer,
            layout,
            Rect::new(
                results_rect.right() - 76.0,
                results_rect.y + 4.0,
                70.0,
                22.0,
            ),
            remove_label,
            if section == CollectionSection::Tags {
                PowerAction::CollectionsUnassignEntry
            } else {
                PowerAction::CollectionsRemoveEntry
            },
            false,
            selected_entry_ok,
        );
        let entry_top = results_rect.y + 34.0;
        let erow_h = 28.0;
        let visible =
            (((results_rect.bottom() - entry_top - 6.0) / erow_h).floor() as usize).max(1);
        let sel_e = collections.selected_entry.unwrap_or(0);
        let start = sel_e.saturating_sub(visible.saturating_sub(1));
        let end = (start + visible).min(collections.entries.len());
        if collections.entries.is_empty() {
            let msg = collections
                .error
                .clone()
                .or_else(|| collections.status.clone())
                .unwrap_or_else(|| {
                    "Select a collection, tag or saved search to resolve real paths.".to_string()
                });
            layer.text(
                self.text
                    .fit_line(&msg, TextStyle::sans(10.5, 500), results_rect.w - 20.0),
                results_rect.x + 10.0,
                entry_top + 6.0,
                Rgba::opaque(p.text_muted),
            );
        }
        for (slot, idx) in (start..end).enumerate() {
            let Some(entry) = collections.entries.get(idx) else {
                continue;
            };
            let row = Rect::new(
                results_rect.x + 5.0,
                entry_top + slot as f32 * erow_h,
                results_rect.w - 10.0,
                erow_h - 2.0,
            );
            if collections.selected_entry == Some(idx) {
                layer.rect(
                    RectPrim::solid(row, 4.0, p.selection_left.mix(p.panel, 0.35))
                        .border(1.0, p.selection_border),
                );
            } else {
                layer.rect(RectPrim::solid(row, 4.0, p.chip).fill_alpha(0.3));
            }
            let label = if entry.exists {
                crate::fs::display_path(&entry.path, Some(&self.state.home))
            } else {
                format!(
                    "{} (missing target{})",
                    crate::fs::display_path(&entry.path, Some(&self.state.home)),
                    entry
                        .error
                        .as_ref()
                        .map(|e| format!(": {e}"))
                        .unwrap_or_default()
                )
            };
            layer.text(
                self.text
                    .fit_line(&label, TextStyle::mono(10.0, 500), row.w - 120.0),
                row.x + 7.0,
                row.center_y() - 8.0,
                Rgba::opaque(if entry.exists {
                    p.text_secondary
                } else {
                    p.warning
                }),
            );
            let size = if entry.exists {
                crate::fs::format_size_detail(entry.size)
            } else {
                "missing".to_string()
            };
            layer.text(
                self.text.fit_line(&size, TextStyle::mono(9.5, 500), 86.0),
                row.right() - 90.0,
                row.center_y() - 8.0,
                Rgba::opaque(p.text_muted),
            );
            if let Some(power) = layout.power.as_mut() {
                power
                    .rows
                    .push((PowerAction::CollectionsSelectEntry(idx), row));
            }
        }
        if let Some(status) = &collections.status {
            layer.text(
                self.text
                    .fit_line(status, TextStyle::sans(9.5, 500), content.w),
                content.x,
                content.bottom() - 12.0,
                Rgba::opaque(p.accent_bright),
            );
        }
    }

    fn draw_power_recovery(&mut self, layer: &mut Layer, layout: &mut Layout, content: Rect) {
        let p = self.p;
        let Some(recovery) = self
            .state
            .power
            .as_ref()
            .map(|power| power.recovery.clone())
        else {
            return;
        };
        layer.text(
            self.text.fit_line(
                "Journal-backed narrow reversal — not universal undo. Verification refuses changed targets, conflicts or incomplete copies.",
                TextStyle::sans(10.5, 500),
                content.w - 120.0,
            ),
            content.x,
            content.y,
            Rgba::opaque(p.text_muted),
        );
        let btn = Rect::new(content.right() - 104.0, content.y - 2.0, 104.0, 26.0);
        self.power_button(
            layer,
            layout,
            btn,
            if recovery.loading {
                "Verifying…"
            } else {
                "Refresh ledger"
            },
            PowerAction::RecoveryRefresh,
            false,
            !recovery.loading,
        );
        let list_top = content.y + 34.0;
        let list_w = (content.w * 0.40).clamp(190.0, 400.0);
        let list_rect = Rect::new(
            content.x,
            list_top,
            list_w,
            (content.bottom() - list_top).max(120.0),
        );
        layer.rect(
            RectPrim::solid(list_rect, 8.0, p.panel.mix(p.backdrop[0], 0.25))
                .border(1.0, p.panel_border),
        );
        if recovery.proposals.is_empty() {
            layer.text(
                self.text.fit_line(
                    recovery
                        .error
                        .clone()
                        .unwrap_or_else(|| "No reversible journal receipts found for Rename, Move, Batch Rename or Copy.".to_string())
                        .as_str(),
                    TextStyle::sans(10.5, 500),
                    list_rect.w - 16.0,
                ),
                list_rect.x + 8.0,
                list_rect.y + 12.0,
                Rgba::opaque(p.text_muted),
            );
        }
        let row_h = 42.0;
        let visible = ((list_rect.h - 8.0) / row_h).floor().max(1.0) as usize;
        let start = recovery.selected.saturating_sub(visible.saturating_sub(1));
        let end = (start + visible).min(recovery.proposals.len());
        for (slot, idx) in (start..end).enumerate() {
            let Some(proposal) = recovery.proposals.get(idx) else {
                continue;
            };
            let row = Rect::new(
                list_rect.x + 5.0,
                list_rect.y + 5.0 + slot as f32 * row_h,
                list_rect.w - 10.0,
                row_h - 3.0,
            );
            if idx == recovery.selected {
                layer.rect(
                    RectPrim::solid(row, 5.0, p.selection_left.mix(p.panel, 0.35))
                        .border(1.0, p.selection_border),
                );
            } else {
                layer.rect(RectPrim::solid(row, 5.0, p.chip).fill_alpha(0.35));
            }
            let color = if proposal.available {
                p.accent_teal
            } else {
                p.text_muted
            };
            layer.text(
                self.text.fit_line(
                    &format!(
                        "{} · receipt {}",
                        proposal.action.label(),
                        proposal.receipt_job_id
                    ),
                    TextStyle::sans(10.5, 700),
                    row.w - 10.0,
                ),
                row.x + 7.0,
                row.y + 4.0,
                Rgba::opaque(color),
            );
            layer.text(
                self.text
                    .fit_line(&proposal.summary, TextStyle::sans(9.0, 500), row.w - 10.0),
                row.x + 7.0,
                row.y + 21.0,
                Rgba::opaque(p.text_muted),
            );
            if let Some(power) = layout.power.as_mut() {
                power.rows.push((PowerAction::RecoverySelect(idx), row));
            }
        }
        // Details panel.
        let detail_x = content.x + list_w + 12.0;
        let detail_w = (content.right() - detail_x).max(180.0);
        let detail = Rect::new(
            detail_x,
            list_top,
            detail_w,
            (content.bottom() - list_top).max(120.0),
        );
        layer.rect(
            RectPrim::solid(detail, 8.0, p.panel.mix(p.backdrop[0], 0.22))
                .border(1.0, p.panel_border),
        );
        let selected = recovery.proposals.get(recovery.selected);
        if let Some(proposal) = selected {
            let mut dy = detail.y + 10.0;
            layer.text(
                self.text.fit_line(
                    &format!("{} · {}", proposal.action.label(), proposal.summary),
                    TextStyle::sans(11.0, 700),
                    detail.w - 20.0,
                ),
                detail.x + 10.0,
                dy,
                Rgba::opaque(if proposal.available {
                    p.text
                } else {
                    p.text_muted
                }),
            );
            dy += 22.0;
            if let Some(reason) = &proposal.reason {
                layer.text(
                    self.text
                        .fit_line(reason, TextStyle::sans(10.0, 500), detail.w - 20.0),
                    detail.x + 10.0,
                    dy,
                    Rgba::opaque(p.error),
                );
                dy += 18.0;
            }
            for item in &proposal.items {
                if dy > detail.bottom() - 70.0 {
                    break;
                }
                let (from, to) = proposal.reversal_direction(item);
                let from_display = crate::fs::display_path(&from, Some(&self.state.home));
                let direction = match to {
                    Some(to) => format!(
                        "Reverse: {} → {}",
                        from_display,
                        crate::fs::display_path(&to, Some(&self.state.home))
                    ),
                    None => format!(
                        "Trash copied target: {} (retained original: {})",
                        from_display,
                        crate::fs::display_path(&item.source, Some(&self.state.home))
                    ),
                };
                layer.text(
                    self.text
                        .fit_line(&direction, TextStyle::mono(9.5, 500), detail.w - 20.0),
                    detail.x + 10.0,
                    dy,
                    Rgba::opaque(if item.verified {
                        p.text_secondary
                    } else {
                        p.warning
                    }),
                );
                dy += 15.0;
                layer.text(
                    self.text
                        .fit_line(&item.detail, TextStyle::sans(9.0, 500), detail.w - 20.0),
                    detail.x + 16.0,
                    dy,
                    Rgba::opaque(p.text_muted),
                );
                dy += 18.0;
            }
            let exec_label = match &proposal.kind {
                crate::ops::OperationKind::Rename => "Reverse rename",
                crate::ops::OperationKind::Move => "Move back to original path",
                crate::ops::OperationKind::BatchRename => "Reverse batch rename",
                crate::ops::OperationKind::Copy => "Trash verified copied target(s)",
                _ => "Unavailable",
            };
            self.power_button(
                layer,
                layout,
                Rect::new(
                    detail.x + 10.0,
                    detail.bottom() - 42.0,
                    (detail.w - 20.0).min(300.0),
                    30.0,
                ),
                exec_label,
                PowerAction::RecoveryExecute,
                false,
                proposal.available && !recovery.loading,
            );
        } else {
            layer.text(
                self.text.fit_line(
                    "Select a receipt proposal to review verification details.",
                    TextStyle::sans(10.5, 500),
                    detail.w - 20.0,
                ),
                detail.x + 10.0,
                detail.y + 12.0,
                Rgba::opaque(p.text_muted),
            );
        }
        if let Some(status) = &recovery.status {
            layer.text(
                self.text
                    .fit_line(status, TextStyle::sans(9.5, 500), content.w),
                content.x,
                content.bottom() - 12.0,
                Rgba::opaque(p.accent_bright),
            );
        }
    }

    fn draw_navigator(&mut self, layer: &mut Layer, layout: &mut Layout, rect: Rect) {
        let s = self.state;
        let p = self.p;
        let Some(nav) = &s.navigator else {
            return;
        };
        layer.rect(self.panel_base(rect, true, true));
        let close = Rect::new(rect.right() - 42.0, rect.y + 12.0, 28.0, 28.0);
        if s.hover == Some(Target::NavigatorClose) {
            layer.rect(RectPrim::solid(close, 8.0, p.button_hover));
        }
        layer.icon(
            Rect::new(close.center_x() - 8.0, close.center_y() - 8.0, 16.0, 16.0),
            IconId::X,
            Rgba::opaque(p.text_secondary),
        );
        let title = self.shape("Instant Navigator", TextStyle::sans(18.0, 700));
        layer.text(
            title.clone(),
            rect.x + 22.0,
            rect.y + 14.0,
            Rgba::opaque(p.text),
        );
        let sub_x = rect.x + 22.0 + title.width + 12.0;
        let sub_w = (close.x - 12.0 - sub_x).max(0.0);
        if sub_w >= 120.0 {
            let sub = self.text.fit_line(
                "Fuzzy files & folders · scoped filename/content search · no index",
                TextStyle::mono(10.0, 500),
                sub_w,
            );
            layer.text(sub, sub_x, rect.y + 20.0, Rgba::opaque(p.text_muted));
        }
        let field = Rect::new(rect.x + 20.0, rect.y + 50.0, rect.w - 40.0, 38.0);
        layer.rect(RectPrim::solid(field, 9.0, p.chip).border(
            1.4,
            if nav.focus_root {
                p.panel_border_strong
            } else {
                p.accent_bright
            },
        ));
        layer.icon(
            Rect::new(field.x + 10.0, field.center_y() - 8.0, 16.0, 16.0),
            IconId::Search,
            Rgba::opaque(p.accent_bright),
        );
        let query_text = if nav.query.is_empty() {
            "Type to fuzzy-find files and folders…".to_string()
        } else {
            nav.query.clone()
        };
        let query_style = TextStyle::mono(13.0, 500);
        let query_shape = self.text.fit_line(&query_text, query_style, field.w - 44.0);
        layer.text(
            query_shape,
            field.x + 34.0,
            field.center_y() - 9.0,
            Rgba::opaque(if nav.query.is_empty() {
                p.text_muted
            } else {
                p.text
            }),
        );

        let root_field = Rect::new(rect.x + 20.0, field.bottom() + 8.0, rect.w - 260.0, 30.0);
        layer.rect(RectPrim::solid(root_field, 7.0, p.chip).border(
            1.2,
            if nav.focus_root {
                p.accent_bright
            } else {
                p.panel_border
            },
        ));
        let root_text = nav
            .root_edit
            .as_ref()
            .map(|e| e.text.clone())
            .unwrap_or_else(|| display_path(&nav.root, Some(&s.home)));
        let root_shape = self.text.fit_line(
            &format!("Root: {root_text}"),
            TextStyle::mono(11.0, 500),
            root_field.w - 16.0,
        );
        layer.text(
            root_shape,
            root_field.x + 8.0,
            root_field.center_y() - 8.0,
            Rgba::opaque(if nav.focus_root {
                p.text
            } else {
                p.text_secondary
            }),
        );
        let mode_toggle = Rect::new(root_field.right() + 8.0, root_field.y, 110.0, 30.0);
        let hidden_toggle = Rect::new(
            mode_toggle.right() + 6.0,
            root_field.y,
            rect.right() - 20.0 - (mode_toggle.right() + 6.0),
            30.0,
        );
        for (r, label, active, target) in [
            (
                mode_toggle,
                nav.mode.label(),
                true,
                Target::NavigatorModeToggle,
            ),
            (
                hidden_toggle,
                if nav.include_hidden {
                    "Hidden: show"
                } else {
                    "Hidden: skip"
                },
                nav.include_hidden,
                Target::NavigatorHiddenToggle,
            ),
        ] {
            let hovered = s.hover == Some(target);
            layer.rect(
                RectPrim::solid(
                    r,
                    7.0,
                    if active {
                        p.accent.mix(p.panel, 0.32)
                    } else if hovered {
                        p.button_hover
                    } else {
                        p.button
                    },
                )
                .border(
                    1.0,
                    if active {
                        p.accent_bright
                    } else {
                        p.panel_border
                    },
                ),
            );
            let ls = self
                .text
                .fit_line(label, TextStyle::sans(11.0, 600), r.w - 8.0);
            layer.text(
                ls.clone(),
                r.center_x() - ls.width * 0.5,
                r.center_y() - ls.height * 0.5,
                Rgba::opaque(p.text),
            );
        }
        let excl = format!("Exclusions: {}", nav.exclusions.join(", "));
        let excl_shape = self
            .text
            .fit_line(&excl, TextStyle::mono(9.5, 500), rect.w - 44.0);
        layer.text(
            excl_shape,
            rect.x + 22.0,
            root_field.bottom() + 5.0,
            Rgba::opaque(p.text_faint),
        );
        let status = if nav.loading {
            format!(
                "Searching… {} entries scanned · {} bytes · {} results{}",
                nav.scanned_entries,
                nav.scanned_bytes,
                nav.results.len(),
                nav.truncated
                    .as_ref()
                    .map(|t| format!(" · {t}"))
                    .unwrap_or_default()
            )
        } else if let Some(err) = &nav.error {
            format!("Search unavailable: {err}")
        } else if nav.cancelled {
            format!("Cancelled · {} entries scanned", nav.scanned_entries)
        } else if nav.done {
            format!(
                "{} results across {} entries ({}){}",
                nav.results.len(),
                nav.scanned_entries,
                format_size_column(nav.scanned_bytes),
                nav.truncated
                    .as_ref()
                    .map(|t| format!(" · {t}"))
                    .unwrap_or_default()
            )
        } else {
            "Type a query to start an ephemeral search (no persistent index)".to_string()
        };
        let list_top = root_field.bottom() + 42.0;
        let status_shape = self
            .text
            .fit_line(&status, TextStyle::mono(10.5, 500), rect.w - 44.0);
        layer.text(
            status_shape,
            rect.x + 22.0,
            list_top - 20.0,
            Rgba::opaque(if nav.error.is_some() {
                p.error
            } else if nav.loading {
                p.accent_bright
            } else {
                p.text_muted
            }),
        );
        let list_rect = Rect::new(
            rect.x + 16.0,
            list_top,
            rect.w - 32.0,
            (rect.bottom() - 14.0 - list_top).max(40.0),
        );
        layer.rect(
            RectPrim::solid(list_rect, 8.0, p.chip.mix(p.panel, 0.45)).border(1.0, p.panel_border),
        );
        let mut items = Vec::new();
        if nav.results.is_empty() {
            let msg = if nav.query.trim().is_empty() {
                "Enter a query. Tab edits the root; Ctrl+M switches mode; Ctrl+H toggles hidden."
            } else if nav.loading {
                "Searching…"
            } else if nav.done {
                "No matches found."
            } else {
                "Type to search."
            };
            let shaped = self
                .text
                .fit_line(msg, TextStyle::sans(12.5, 500), list_rect.w - 28.0);
            layer.text(
                shaped,
                list_rect.x + 14.0,
                list_rect.y + 12.0,
                Rgba::opaque(p.text_muted),
            );
        } else {
            let row_h = 40.0;
            let max_rows = (((list_rect.h - 12.0) / row_h).floor() as usize).max(1);
            let selected = nav.selected.min(nav.results.len() - 1);
            let start = if selected >= max_rows {
                selected + 1 - max_rows
            } else {
                0
            };
            let end = (start + max_rows).min(nav.results.len());
            for (slot, index) in (start..end).enumerate() {
                let result = &nav.results[index];
                let row = Rect::new(
                    list_rect.x + 6.0,
                    list_rect.y + 6.0 + slot as f32 * row_h,
                    list_rect.w - 12.0,
                    row_h - 4.0,
                );
                let is_selected = index == selected;
                let hovered = s.hover == Some(Target::NavigatorItem(index));
                if is_selected {
                    layer.rect(
                        RectPrim::filled(
                            row,
                            7.0,
                            Fill::Horizontal(
                                Rgba::opaque(p.selection_left),
                                Rgba::opaque(p.selection_right),
                            ),
                        )
                        .border(1.0, p.selection_border),
                    );
                } else if hovered {
                    layer.rect(RectPrim::solid(row, 7.0, p.button_hover));
                }
                layer.icon(
                    Rect::new(row.x + 8.0, row.y + 8.0, 16.0, 16.0),
                    if result.is_dir {
                        IconId::FolderLine
                    } else if result.match_kind == NavigatorMatch::Content {
                        IconId::Search
                    } else {
                        IconId::File
                    },
                    Rgba::opaque(if result.match_kind == NavigatorMatch::Content {
                        p.accent_teal
                    } else {
                        p.accent_bright
                    }),
                );
                let rel = result.path.strip_prefix(&nav.root).unwrap_or(&result.path);
                let label = sanitize_os_str(rel.as_os_str());
                let label_shape = self.text.fit_line(
                    &label,
                    TextStyle::sans(12.5, if is_selected { 600 } else { 500 }),
                    (row.w - 180.0).max(40.0),
                );
                layer.text(
                    label_shape,
                    row.x + 30.0,
                    row.y + 4.0,
                    Rgba::opaque(if is_selected {
                        p.selection_text
                    } else {
                        p.text
                    }),
                );
                let detail = match (result.match_kind, result.line, &result.snippet) {
                    (NavigatorMatch::Content, Some(line), Some(snippet)) => {
                        format!("content · line {line} · {}", snippet)
                    }
                    _ if result.is_dir => "folder".to_string(),
                    _ => "filename".to_string(),
                };
                let detail_shape = self.text.fit_line(
                    &detail,
                    TextStyle::mono(9.5, 500),
                    (row.w - 160.0).max(40.0),
                );
                layer.text(
                    detail_shape,
                    row.x + 30.0,
                    row.y + 20.0,
                    Rgba::opaque(if is_selected {
                        p.selection_text
                    } else {
                        p.text_muted
                    }),
                );
                let badge = self.shape(
                    match result.match_kind {
                        NavigatorMatch::Name => "NAME",
                        NavigatorMatch::Content => "CONTENT",
                    },
                    TextStyle::mono(9.0, 700),
                );
                layer.text(
                    badge.clone(),
                    row.right() - 10.0 - badge.width,
                    row.center_y() - 7.0,
                    Rgba::opaque(if is_selected {
                        p.selection_text
                    } else {
                        p.text_faint
                    }),
                );
                items.push((index, row));
            }
        }
        layout.navigator = Some(NavigatorLayout {
            rect,
            close,
            field,
            root_field,
            mode_toggle,
            hidden_toggle,
            items,
        });
    }

    fn draw_palette(&mut self, layer: &mut Layer, layout: &mut Layout, rect: Rect) {
        let s = self.state;
        let p = self.p;
        let Some(palette) = &s.palette else {
            return;
        };
        layer.rect(self.panel_base(rect, true, true));
        let close = Rect::new(rect.right() - 42.0, rect.y + 12.0, 28.0, 28.0);
        if s.hover == Some(Target::PaletteClose) {
            layer.rect(RectPrim::solid(close, 8.0, p.button_hover));
        }
        layer.icon(
            Rect::new(close.center_x() - 8.0, close.center_y() - 8.0, 16.0, 16.0),
            IconId::X,
            Rgba::opaque(p.text_secondary),
        );
        let title = self.shape("Command Palette", TextStyle::sans(18.0, 700));
        layer.text(
            title.clone(),
            rect.x + 22.0,
            rect.y + 13.0,
            Rgba::opaque(p.text),
        );
        let sub_x = rect.x + 22.0 + title.width + 12.0;
        let sub_w = (close.x - 12.0 - sub_x).max(0.0);
        if sub_w >= 120.0 {
            let sub = self.text.fit_line(
                "Real commands · contextual availability",
                TextStyle::mono(10.0, 500),
                sub_w,
            );
            layer.text(sub, sub_x, rect.y + 19.0, Rgba::opaque(p.text_muted));
        }
        let field = Rect::new(rect.x + 20.0, rect.y + 50.0, rect.w - 40.0, 38.0);
        layer.rect(RectPrim::solid(field, 9.0, p.chip).border(
            1.4,
            if s.hover == Some(Target::PaletteField) {
                p.accent_bright
            } else {
                p.panel_border_strong
            },
        ));
        layer.icon(
            Rect::new(field.x + 10.0, field.center_y() - 8.0, 16.0, 16.0),
            IconId::Activity,
            Rgba::opaque(p.accent_bright),
        );
        let text = if palette.query.is_empty() {
            "Type to search commands…".to_string()
        } else {
            palette.query.clone()
        };
        let shaped = self
            .text
            .fit_line(&text, TextStyle::mono(13.0, 500), field.w - 44.0);
        layer.text(
            shaped,
            field.x + 34.0,
            field.center_y() - 9.0,
            Rgba::opaque(if palette.query.is_empty() {
                p.text_muted
            } else {
                p.text
            }),
        );
        let commands = commands::filter_commands(s, &palette.query);
        let list_rect = Rect::new(
            rect.x + 16.0,
            field.bottom() + 12.0,
            rect.w - 32.0,
            (rect.bottom() - 14.0 - field.bottom() - 12.0).max(40.0),
        );
        let mut items = Vec::new();
        if commands.is_empty() {
            let msg = self.shape("No matching commands.", TextStyle::sans(12.5, 500));
            layer.text(
                msg,
                list_rect.x + 14.0,
                list_rect.y + 12.0,
                Rgba::opaque(p.text_muted),
            );
        } else {
            let row_h = 44.0;
            let max_rows = (((list_rect.h - 10.0) / row_h).floor() as usize).max(1);
            let selected = palette.selected.min(commands.len() - 1);
            let start = if selected >= max_rows {
                selected + 1 - max_rows
            } else {
                0
            };
            let end = (start + max_rows).min(commands.len());
            for (slot, index) in (start..end).enumerate() {
                let command = &commands[index];
                let row = Rect::new(
                    list_rect.x + 4.0,
                    list_rect.y + 5.0 + slot as f32 * row_h,
                    list_rect.w - 8.0,
                    row_h - 4.0,
                );
                let is_selected = index == selected;
                let hovered = s.hover == Some(Target::PaletteItem(index));
                if is_selected {
                    layer.rect(
                        RectPrim::filled(
                            row,
                            7.0,
                            Fill::Horizontal(
                                Rgba::opaque(p.selection_left),
                                Rgba::opaque(p.selection_right),
                            ),
                        )
                        .border(1.0, p.selection_border),
                    );
                } else if hovered {
                    layer.rect(RectPrim::solid(row, 7.0, p.button_hover));
                }
                let text_color = if !command.enabled {
                    p.text_faint
                } else if is_selected {
                    p.selection_text
                } else {
                    p.text
                };
                let shortcut_w = 112.0;
                let label_shape = self.text.fit_line(
                    command.label,
                    TextStyle::sans(12.5, if is_selected { 600 } else { 500 }),
                    (row.w - shortcut_w - 28.0).max(40.0),
                );
                layer.text(
                    label_shape,
                    row.x + 12.0,
                    row.y + 6.0,
                    Rgba::opaque(text_color),
                );
                let detail = if let Some(reason) = command.reason {
                    format!("{} · {}", command.category, reason)
                } else {
                    command.category.to_string()
                };
                let detail_shape = self.text.fit_line(
                    &detail,
                    TextStyle::mono(9.5, 500),
                    (row.w - shortcut_w - 28.0).max(40.0),
                );
                layer.text(
                    detail_shape,
                    row.x + 12.0,
                    row.y + 23.0,
                    Rgba::opaque(if command.enabled {
                        p.text_muted
                    } else {
                        p.text_faint
                    }),
                );
                if !command.shortcut.is_empty() {
                    let sc = self.shape(command.shortcut, TextStyle::mono(10.0, 600));
                    layer.text(
                        sc.clone(),
                        row.right() - 10.0 - sc.width,
                        row.center_y() - 7.0,
                        Rgba::opaque(if command.enabled {
                            p.accent_bright
                        } else {
                            p.text_faint
                        }),
                    );
                }
                items.push((index, row));
            }
        }
        layout.palette = Some(PaletteLayout {
            rect,
            close,
            field,
            items,
        });
    }

    fn draw_open_with(&mut self, layer: &mut Layer, layout: &mut Layout) {
        let s = self.state;
        let p = self.p;
        let Some(ow) = &s.open_with else {
            return;
        };
        let vw = layout.viewport.0;
        let vh = layout.viewport.1;
        layer.rect(
            RectPrim::solid(Rect::new(0.0, 0.0, vw, vh), 0.0, p.overlay_scrim)
                .fill_alpha(if p.is_light { 0.34 } else { 0.56 }),
        );
        let width = (vw - 48.0).clamp(320.0, 620.0);
        let height = (vh - 90.0).clamp(280.0, 560.0);
        let rect = Rect::new((vw - width) * 0.5, (vh - height) * 0.5, width, height);
        layer.rect(
            RectPrim::vertical(rect, 14.0, p.panel, p.panel_bottom)
                .border(1.0, p.panel_border_strong)
                .glow(24.0, p.shadow, 0.62),
        );
        let close = Rect::new(rect.right() - 42.0, rect.y + 12.0, 28.0, 28.0);
        let close_hover = s.hover == Some(Target::OpenWithClose);
        if close_hover {
            layer.rect(RectPrim::solid(close, 8.0, p.button_hover));
        }
        layer.icon(
            Rect::new(close.center_x() - 8.0, close.center_y() - 8.0, 16.0, 16.0),
            IconId::X,
            Rgba::opaque(if close_hover {
                p.text
            } else {
                p.text_secondary
            }),
        );
        let title = self.shape("Open With", TextStyle::sans(18.0, 700));
        layer.text(title, rect.x + 24.0, rect.y + 18.0, Rgba::opaque(p.text));
        let path_label = display_path(&ow.path, Some(&s.home));
        let sub = match &ow.mime {
            Some(mime) => format!("{path_label} · {mime}"),
            None => path_label,
        };
        let sub_shaped = self
            .text
            .fit_line(&sub, TextStyle::mono(11.5, 500), rect.w - 48.0);
        layer.text(
            sub_shaped,
            rect.x + 24.0,
            rect.y + 50.0,
            Rgba::opaque(p.text_muted),
        );
        let list_top = rect.y + 78.0;
        let list_bottom = rect.bottom() - 64.0;
        let row_h = 38.0;
        let max_rows = (((list_bottom - list_top) / row_h).floor() as usize).max(1);
        let mut item_rects = Vec::new();
        if ow.loading {
            let msg = self.shape(
                "Loading installed applications…",
                TextStyle::sans(13.0, 500),
            );
            layer.text(
                msg,
                rect.x + 26.0,
                list_top + 8.0,
                Rgba::opaque(p.text_secondary),
            );
        } else if let Some(err) = &ow.error {
            let shaped = self.text.shape_in_width(
                err,
                TextStyle::sans(12.5, 500),
                rect.w - 52.0,
                TextAlign::Left,
                3,
            );
            layer.text(shaped, rect.x + 26.0, list_top + 8.0, Rgba::opaque(p.error));
        } else if ow.apps.is_empty() {
            let msg = self.shape(
                "No installed applications available.",
                TextStyle::sans(13.0, 500),
            );
            layer.text(
                msg,
                rect.x + 26.0,
                list_top + 8.0,
                Rgba::opaque(p.text_secondary),
            );
        } else {
            let selected = ow.selected.min(ow.apps.len() - 1);
            let start = if selected >= max_rows {
                selected + 1 - max_rows
            } else {
                0
            };
            let end = (start + max_rows).min(ow.apps.len());
            for (slot, index) in (start..end).enumerate() {
                let app = &ow.apps[index];
                let row = Rect::new(
                    rect.x + 16.0,
                    list_top + slot as f32 * row_h,
                    rect.w - 32.0,
                    row_h - 4.0,
                );
                let is_selected = index == selected;
                let hovered = s.hover == Some(Target::OpenWithItem(index));
                if is_selected {
                    layer.rect(
                        RectPrim::filled(
                            row,
                            8.0,
                            Fill::Horizontal(
                                Rgba::opaque(p.selection_left),
                                Rgba::opaque(p.selection_right),
                            ),
                        )
                        .border(1.0, p.selection_border),
                    );
                } else if hovered {
                    layer.rect(RectPrim::solid(row, 8.0, p.button_hover));
                }
                let label = if app.is_default {
                    format!("{} (default)", app.name)
                } else {
                    app.name.clone()
                };
                let label_style = TextStyle::sans(13.5, 500);
                let fitted = self
                    .text
                    .fit_line(&label, label_style, (row.w - 40.0).max(30.0));
                layer.text(
                    fitted,
                    row.x + 12.0,
                    row.y + 8.0,
                    Rgba::opaque(if is_selected {
                        p.selection_text
                    } else {
                        p.text
                    }),
                );
                let id_shape = self.text.fit_line(
                    &app.desktop_id,
                    TextStyle::mono(10.0, 500),
                    (row.w - 40.0).max(30.0),
                );
                layer.text(
                    id_shape,
                    row.x + 12.0,
                    row.y + 22.0,
                    Rgba::opaque(if is_selected {
                        p.selection_text
                    } else {
                        p.text_muted
                    }),
                );
                item_rects.push((index, row));
            }
        }
        let open_rect = Rect::new(
            rect.right() - 24.0 - 120.0 - 10.0 - 96.0,
            rect.bottom() - 50.0,
            120.0,
            32.0,
        );
        let cancel_rect = Rect::new(rect.right() - 24.0 - 96.0, rect.bottom() - 50.0, 96.0, 32.0);
        let can_open = !ow.loading && ow.error.is_none() && !ow.apps.is_empty();
        let buttons = [open_rect, cancel_rect];
        for (index, (r, label)) in buttons.iter().zip(["Open", "Cancel"].iter()).enumerate() {
            let selected = index == 0 && can_open;
            let hovered = s.hover == Some(Target::OpenWithButton(index));
            let fill = if selected || hovered {
                if index == 0 && can_open {
                    p.accent.mix(p.panel, 0.55)
                } else {
                    p.button_hover
                }
            } else {
                p.button
            };
            layer.rect(RectPrim::solid(*r, 8.0, fill).border(
                1.0,
                if selected && can_open {
                    p.accent_bright
                } else {
                    p.panel_border
                },
            ));
            let ls = self
                .text
                .fit_line(label, TextStyle::sans(12.5, 600), r.w - 12.0);
            layer.text(
                ls.clone(),
                r.center_x() - ls.width * 0.5,
                r.center_y() - ls.height * 0.5,
                Rgba::opaque(if index == 0 && !can_open {
                    p.text_muted
                } else {
                    p.text
                }),
            );
        }
        layout.open_with = Some(OpenWithLayout {
            rect,
            close,
            items: item_rects,
            buttons: vec![open_rect, cancel_rect],
        });
    }

    fn draw_properties(&mut self, layer: &mut Layer, layout: &mut Layout) {
        let s = self.state;
        let p = self.p;
        let Some(props) = &s.properties else {
            return;
        };
        let vw = layout.viewport.0;
        let vh = layout.viewport.1;
        layer.rect(
            RectPrim::solid(Rect::new(0.0, 0.0, vw, vh), 0.0, p.overlay_scrim)
                .fill_alpha(if p.is_light { 0.34 } else { 0.56 }),
        );
        let width = (vw - 48.0).clamp(320.0, 640.0);
        let height = (vh - 90.0).clamp(300.0, 580.0);
        let rect = Rect::new((vw - width) * 0.5, (vh - height) * 0.5, width, height);
        layer.rect(
            RectPrim::vertical(rect, 14.0, p.panel, p.panel_bottom)
                .border(1.0, p.panel_border_strong)
                .glow(24.0, p.shadow, 0.62),
        );
        let close = Rect::new(rect.right() - 42.0, rect.y + 12.0, 28.0, 28.0);
        let close_hover = s.hover == Some(Target::PropertiesClose);
        if close_hover {
            layer.rect(RectPrim::solid(close, 8.0, p.button_hover));
        }
        layer.icon(
            Rect::new(close.center_x() - 8.0, close.center_y() - 8.0, 16.0, 16.0),
            IconId::X,
            Rgba::opaque(if close_hover {
                p.text
            } else {
                p.text_secondary
            }),
        );
        let title = self.shape("Properties", TextStyle::sans(18.0, 700));
        layer.text(title, rect.x + 24.0, rect.y + 18.0, Rgba::opaque(p.text));
        let mut y = rect.y + 56.0;
        let content_x = rect.x + 24.0;
        let content_w = rect.w - 48.0;
        if let Some(data) = &props.data {
            let name_shape =
                self.text
                    .fit_line(&data.display_name(), TextStyle::sans(15.0, 600), content_w);
            layer.text(name_shape, content_x, y, Rgba::opaque(p.text));
            y += 26.0;
            let mut rows: Vec<(String, String, Rgba)> = Vec::new();
            rows.push(("Name".into(), data.display_name(), Rgba::opaque(p.text)));
            rows.push(("Type".into(), data.kind_label.clone(), Rgba::opaque(p.text)));
            rows.push((
                "Original path".into(),
                display_path(&data.original_path, Some(&s.home)),
                Rgba::opaque(p.text),
            ));
            match &data.dir_size {
                crate::fs::properties::DirSizeState::NotDirectory => {
                    rows.push((
                        "Size".into(),
                        format_size_detail(data.logical_size),
                        Rgba::opaque(p.text),
                    ));
                }
                crate::fs::properties::DirSizeState::Calculating => {
                    rows.push((
                        "Size".into(),
                        "Calculating…".into(),
                        Rgba::opaque(p.accent_bright),
                    ));
                }
                crate::fs::properties::DirSizeState::Complete {
                    bytes,
                    files,
                    folders,
                    inaccessible,
                    truncated: _,
                } => {
                    rows.push((
                        "Size".into(),
                        format_size_detail(*bytes),
                        Rgba::opaque(p.text),
                    ));
                    rows.push((
                        "Contents".into(),
                        format!(
                            "{} {} · {} {}{}",
                            files,
                            if *files == 1 { "file" } else { "files" },
                            folders,
                            if *folders == 1 { "folder" } else { "folders" },
                            if *inaccessible > 0 {
                                format!(" · {inaccessible} inaccessible")
                            } else {
                                String::new()
                            }
                        ),
                        if *inaccessible > 0 {
                            Rgba::opaque(p.warning)
                        } else {
                            Rgba::opaque(p.text_secondary)
                        },
                    ));
                }
                crate::fs::properties::DirSizeState::Incomplete {
                    bytes,
                    files,
                    folders,
                    inaccessible,
                    reason,
                } => {
                    rows.push((
                        "Size".into(),
                        format!("{} (partial)", format_size_detail(*bytes)),
                        Rgba::opaque(p.warning),
                    ));
                    rows.push((
                        "Contents".into(),
                        format!(
                            "{} {} · {} {} · {} inaccessible · {}",
                            files,
                            if *files == 1 { "file" } else { "files" },
                            folders,
                            if *folders == 1 { "folder" } else { "folders" },
                            inaccessible,
                            reason
                        ),
                        Rgba::opaque(p.warning),
                    ));
                }
            }
            let fmt_time = |t: Option<std::time::SystemTime>| {
                format_modified(t).unwrap_or_else(|| "Unknown".to_string())
            };
            rows.push((
                "Modified".into(),
                fmt_time(data.modified),
                Rgba::opaque(p.text),
            ));
            rows.push((
                "Accessed".into(),
                fmt_time(data.accessed),
                Rgba::opaque(p.text_secondary),
            ));
            rows.push((
                "Changed".into(),
                fmt_time(data.changed),
                Rgba::opaque(p.text_secondary),
            ));
            rows.push((
                "Permissions".into(),
                format_permissions(data.mode),
                Rgba::opaque(p.text),
            ));
            rows.push((
                "Owner".into(),
                format!("{} · group {}", data.owner, data.group),
                Rgba::opaque(p.text),
            ));
            rows.push((
                "Identity".into(),
                format!(
                    "device {} · inode {} · {} links",
                    data.dev, data.inode, data.nlink
                ),
                Rgba::opaque(p.text_secondary),
            ));
            if let Some(target) = &data.symlink_target {
                rows.push((
                    "Symlink target".into(),
                    sanitize_os_str(target),
                    Rgba::opaque(p.accent_bright),
                ));
                rows.push((
                    "Target status".into(),
                    if data.symlink_target_exists == Some(true) {
                        "Target exists".to_string()
                    } else {
                        "Dangling symlink (target missing)".to_string()
                    },
                    if data.symlink_target_exists == Some(true) {
                        Rgba::opaque(p.text_secondary)
                    } else {
                        Rgba::opaque(p.warning)
                    },
                ));
            }
            let label_style = TextStyle::sans(12.0, 500);
            let value_style = TextStyle::mono(12.0, 500);
            let label_w = 136.0f32.min(content_w * 0.38);
            let value_x = content_x + label_w + 10.0;
            let value_w = (rect.right() - 24.0 - value_x).max(40.0);
            for (label, value, color) in rows {
                if y + 26.0 > rect.bottom() - 12.0 {
                    break;
                }
                let lshape = self.text.fit_line(&label, label_style, label_w);
                let vshape = self.text.fit_line(&value, value_style, value_w);
                layer.text(lshape, content_x, y, Rgba::opaque(p.text_muted));
                layer.text(vshape, value_x, y, color);
                layer.rect(
                    RectPrim::solid(
                        Rect::new(content_x, y + 21.0, content_w, 1.0),
                        0.5,
                        p.row_separator,
                    )
                    .fill_alpha(0.4),
                );
                y += 26.0;
            }
        } else if props.loading {
            let msg = self.shape("Reading properties…", TextStyle::sans(13.0, 500));
            layer.text(msg, content_x, y + 4.0, Rgba::opaque(p.text_secondary));
        }
        if let Some(err) = &props.error {
            let shaped = self.text.shape_in_width(
                err,
                TextStyle::sans(12.5, 500),
                content_w,
                TextAlign::Left,
                3,
            );
            layer.text(shaped, content_x, y + 4.0, Rgba::opaque(p.error));
        }
        layout.properties = Some(PropertiesLayout { rect, close });
    }

    fn draw_archive(&mut self, layer: &mut Layer, layout: &mut Layout) {
        let s = self.state;
        let p = self.p;
        let Some(archive) = &s.archive_browser else {
            return;
        };
        let vw = layout.viewport.0;
        let vh = layout.viewport.1;
        layer.rect(
            RectPrim::solid(Rect::new(0.0, 0.0, vw, vh), 0.0, p.overlay_scrim)
                .fill_alpha(if p.is_light { 0.34 } else { 0.56 }),
        );
        let width = (vw - 48.0).clamp(340.0, 760.0);
        let height = (vh - 80.0).clamp(300.0, 620.0);
        let rect = Rect::new((vw - width) * 0.5, (vh - height) * 0.5, width, height);
        layer.rect(
            RectPrim::vertical(rect, 14.0, p.panel, p.panel_bottom)
                .border(1.0, p.panel_border_strong)
                .glow(24.0, p.shadow, 0.62),
        );
        let close = Rect::new(rect.right() - 42.0, rect.y + 12.0, 28.0, 28.0);
        let close_hover = s.hover == Some(Target::ArchiveClose);
        if close_hover {
            layer.rect(RectPrim::solid(close, 8.0, p.button_hover));
        }
        layer.icon(
            Rect::new(close.center_x() - 8.0, close.center_y() - 8.0, 16.0, 16.0),
            IconId::X,
            Rgba::opaque(if close_hover {
                p.text
            } else {
                p.text_secondary
            }),
        );
        let file_name = archive
            .path
            .file_name()
            .map(sanitize_os_str)
            .unwrap_or_else(|| sanitize_os_str(archive.path.as_os_str()));
        let title = self.shape("Archive contents", TextStyle::sans(18.0, 700));
        layer.text(title, rect.x + 24.0, rect.y + 16.0, Rgba::opaque(p.text));
        let kind_label = archive.kind.map(|k| k.label()).unwrap_or("archive");
        let sub = format!(
            "{file_name} · {kind_label} · extract to {}",
            display_path(&archive.destination, Some(&s.home))
        );
        let sub_shaped = self
            .text
            .fit_line(&sub, TextStyle::mono(11.5, 500), rect.w - 48.0);
        layer.text(
            sub_shaped,
            rect.x + 24.0,
            rect.y + 46.0,
            Rgba::opaque(p.text_muted),
        );
        let list_top = rect.y + 76.0;
        let list_bottom = rect.bottom() - 72.0;
        let row_h = 34.0;
        let max_rows = (((list_bottom - list_top) / row_h).floor() as usize).max(1);
        let mut item_rects = Vec::new();
        if archive.loading {
            let msg = self.shape("Reading archive contents…", TextStyle::sans(13.0, 500));
            layer.text(
                msg,
                rect.x + 26.0,
                list_top + 8.0,
                Rgba::opaque(p.text_secondary),
            );
        } else if let Some(err) = &archive.error {
            let shaped = self.text.shape_in_width(
                err,
                TextStyle::sans(12.5, 500),
                rect.w - 52.0,
                TextAlign::Left,
                4,
            );
            layer.text(shaped, rect.x + 26.0, list_top + 8.0, Rgba::opaque(p.error));
        } else if archive.entries.is_empty() {
            let msg = self.shape("Archive is empty.", TextStyle::sans(13.0, 500));
            layer.text(
                msg,
                rect.x + 26.0,
                list_top + 8.0,
                Rgba::opaque(p.text_secondary),
            );
        } else {
            let cursor = archive.cursor.min(archive.entries.len() - 1);
            let mut start = archive.scroll;
            if cursor < start {
                start = cursor;
            } else if cursor >= start + max_rows {
                start = cursor + 1 - max_rows;
            }
            let end = (start + max_rows).min(archive.entries.len());
            for (slot, index) in (start..end).enumerate() {
                let entry = &archive.entries[index];
                let row = Rect::new(
                    rect.x + 16.0,
                    list_top + slot as f32 * row_h,
                    rect.w - 32.0,
                    row_h - 3.0,
                );
                let checked = archive.selected.contains(&entry.index);
                let is_cursor = index == cursor;
                let hovered = s.hover == Some(Target::ArchiveItem(index));
                if is_cursor {
                    layer.rect(
                        RectPrim::solid(row, 7.0, p.panel.mix(p.accent, 0.24))
                            .border(1.0, p.accent_bright),
                    );
                } else if hovered {
                    layer.rect(RectPrim::solid(row, 7.0, p.button_hover));
                }
                let box_rect = Rect::new(row.x + 8.0, row.center_y() - 8.0, 16.0, 16.0);
                layer.rect(RectPrim::solid(box_rect, 4.0, p.chip).border(
                    1.0,
                    if checked {
                        p.accent_bright
                    } else {
                        p.panel_border
                    },
                ));
                if checked {
                    layer.icon(
                        Rect::new(box_rect.x + 2.5, box_rect.y + 2.5, 11.0, 11.0),
                        IconId::Check,
                        Rgba::opaque(p.accent_bright),
                    );
                }
                let icon = match entry.kind {
                    crate::ops::archive::ArchiveEntryKind::Directory => IconId::FolderLine,
                    crate::ops::archive::ArchiveEntryKind::File => IconId::File,
                    _ => IconId::Alert,
                };
                layer.icon(
                    Rect::new(row.x + 32.0, row.center_y() - 8.0, 16.0, 16.0),
                    icon,
                    Rgba::opaque(if entry.unsafe_reason.is_some() {
                        p.error
                    } else {
                        p.text_secondary
                    }),
                );
                let label = if let Some(reason) = &entry.unsafe_reason {
                    format!("{} · unsafe: {reason}", entry.display_name())
                } else {
                    entry.display_name()
                };
                let label_shape = self.text.fit_line(
                    &label,
                    TextStyle::sans(12.5, 500),
                    (row.w - 240.0).max(40.0),
                );
                layer.text(
                    label_shape,
                    row.x + 56.0,
                    row.center_y() - 9.0,
                    Rgba::opaque(if entry.unsafe_reason.is_some() {
                        p.error
                    } else {
                        p.text
                    }),
                );
                let meta = format!(
                    "{} · {}",
                    entry.kind.label(),
                    if entry.kind == crate::ops::archive::ArchiveEntryKind::File {
                        format_size_column(entry.size)
                    } else {
                        "—".to_string()
                    }
                );
                let meta_shape = self.shape(&meta, TextStyle::mono(10.5, 500));
                layer.text(
                    meta_shape.clone(),
                    row.right() - 10.0 - meta_shape.width,
                    row.center_y() - 8.0,
                    Rgba::opaque(p.text_muted),
                );
                item_rects.push((index, row));
            }
        }
        let bottom_y = rect.bottom() - 48.0;
        let b1 = Rect::new(rect.x + 20.0, bottom_y, 106.0, 32.0);
        let b2 = Rect::new(b1.right() + 8.0, bottom_y, 136.0, 32.0);
        let b3 = Rect::new(rect.right() - 20.0 - 84.0, bottom_y, 84.0, 32.0);
        let can_extract_all = !archive.loading
            && archive.error.is_none()
            && !archive.entries.is_empty()
            && archive.entries.iter().all(|e| e.is_extractable());
        let can_extract_selected = !archive.loading
            && archive.error.is_none()
            && !archive.selected.is_empty()
            && archive
                .entries
                .iter()
                .any(|e| archive.selected.contains(&e.index) && e.is_extractable());
        let specs: [(&Rect, &str, bool); 3] = [
            (&b1, "Extract All", can_extract_all),
            (&b2, "Extract Selected", can_extract_selected),
            (&b3, "Close", true),
        ];
        for (index, (r, label, enabled)) in specs.into_iter().enumerate() {
            let hovered = s.hover == Some(Target::ArchiveButton(index));
            let focused = archive.button_focus == Some(index);
            let fill = if index == 0 && enabled {
                p.accent
                    .mix(p.panel, if hovered || focused { 0.62 } else { 0.5 })
            } else if hovered || focused {
                p.button_hover
            } else {
                p.button
            };
            layer.rect(RectPrim::solid(*r, 8.0, fill).border(
                if focused { 1.4 } else { 1.0 },
                if focused || (index == 0 && enabled) {
                    p.accent_bright
                } else {
                    p.panel_border
                },
            ));
            let ls = self
                .text
                .fit_line(label, TextStyle::sans(12.0, 600), r.w - 10.0);
            layer.text(
                ls.clone(),
                r.center_x() - ls.width * 0.5,
                r.center_y() - ls.height * 0.5,
                Rgba::opaque(if enabled { p.text } else { p.text_muted }),
            );
        }
        layout.archive = Some(ArchiveLayout {
            rect,
            close,
            items: item_rects,
            buttons: vec![b1, b2, b3],
        });
    }

    fn draw_dialog(&mut self, layer: &mut Layer, layout: &mut Layout) {
        let s = self.state;
        let p = self.p;
        let vw = layout.viewport.0;
        let vh = layout.viewport.1;
        layer.rect(
            RectPrim::solid(Rect::new(0.0, 0.0, vw, vh), 0.0, p.overlay_scrim)
                .fill_alpha(if p.is_light { 0.34 } else { 0.56 }),
        );
        if let Some(conflict) = &s.conflict {
            let width = (vw - 48.0).clamp(300.0, 680.0);
            let height = 304.0;
            let rect = Rect::new((vw - width) * 0.5, (vh - height) * 0.5, width, height);
            layer.rect(
                RectPrim::vertical(rect, 14.0, p.panel, p.panel_bottom)
                    .border(1.0, p.panel_border_strong)
                    .glow(24.0, p.shadow, 0.62),
            );
            let title_style = TextStyle::sans(18.0, 700);
            let title = self.shape("Destination already exists", title_style);
            layer.text(title, rect.x + 24.0, rect.y + 20.0, Rgba::opaque(p.text));
            let body_style = TextStyle::sans(13.0, 400);
            let body = format!(
                "{} already exists. No file has been overwritten.",
                conflict.prompt.target_label
            );
            let body_shaped = self.text.fit_line(&body, body_style, rect.w - 48.0);
            layer.text(
                body_shaped,
                rect.x + 24.0,
                rect.y + 54.0,
                Rgba::opaque(p.text_secondary),
            );
            let src_line = format!(
                "Source: {} ({})",
                conflict.prompt.source_label,
                if conflict.prompt.source_is_dir {
                    "folder"
                } else {
                    "file"
                }
            );
            let src_shaped =
                self.text
                    .fit_line(&src_line, TextStyle::mono(11.5, 500), rect.w - 48.0);
            layer.text(
                src_shaped,
                rect.x + 24.0,
                rect.y + 82.0,
                Rgba::opaque(p.text_muted),
            );
            let target_line = format!("Destination: {}", conflict.prompt.target_label);
            let target_shaped =
                self.text
                    .fit_line(&target_line, TextStyle::mono(11.5, 500), rect.w - 48.0);
            layer.text(
                target_shaped,
                rect.x + 24.0,
                rect.y + 104.0,
                Rgba::opaque(p.text_muted),
            );
            // Apply to remaining checkbox.
            let box_rect = Rect::new(rect.x + 24.0, rect.y + 140.0, 17.0, 17.0);
            let apply_rect = Rect::new(rect.x + 24.0, rect.y + 136.0, 260.0, 26.0);
            layer.rect(RectPrim::solid(box_rect, 4.0, p.chip).border(
                1.0,
                if conflict.apply_all {
                    p.accent_bright
                } else {
                    p.panel_border
                },
            ));
            if conflict.apply_all {
                layer.icon(
                    Rect::new(box_rect.x + 2.5, box_rect.y + 2.5, 12.0, 12.0),
                    IconId::Check,
                    Rgba::opaque(p.accent_bright),
                );
            }
            let apply_label = self.shape(
                "Apply this choice to remaining conflicts",
                TextStyle::sans(12.5, 500),
            );
            layer.text(
                apply_label,
                box_rect.right() + 8.0,
                box_rect.center_y() - 8.0,
                Rgba::opaque(p.text_secondary),
            );
            let labels = ["Replace", "Skip", "Keep Both", "Cancel Job"];
            let gap = 10.0;
            let bw = ((rect.w - 48.0 - gap * 3.0) / 4.0).max(64.0);
            let mut buttons = Vec::new();
            for (i, label) in labels.iter().enumerate() {
                let r = Rect::new(
                    rect.x + 24.0 + i as f32 * (bw + gap),
                    rect.bottom() - 58.0,
                    bw,
                    34.0,
                );
                let selected = conflict.selected == i;
                let hovered = s.hover == Some(Target::DialogButton(i));
                let fill = if i == 3 {
                    if selected || hovered {
                        p.button_hover
                    } else {
                        p.button
                    }
                } else if i == 0 {
                    if selected || hovered {
                        p.error.mix(p.panel, 0.5)
                    } else {
                        p.button
                    }
                } else if selected || hovered {
                    p.panel.mix(p.accent, 0.38)
                } else {
                    p.button
                };
                let border = if selected {
                    if i == 0 { p.error } else { p.accent_bright }
                } else {
                    p.panel_border
                };
                layer.rect(
                    RectPrim::solid(r, 8.0, fill).border(if selected { 1.4 } else { 1.0 }, border),
                );
                let label_shape = self
                    .text
                    .fit_line(label, TextStyle::sans(12.5, 600), r.w - 12.0);
                layer.text(
                    label_shape.clone(),
                    r.center_x() - label_shape.width * 0.5,
                    r.center_y() - label_shape.height * 0.5,
                    Rgba::opaque(p.text),
                );
                buttons.push(r);
            }
            layout.dialog = Some(DialogLayout {
                rect,
                field: None,
                buttons,
                apply_all: Some(apply_rect),
            });
            return;
        }
        let Some(dialog) = &s.dialog else {
            return;
        };
        let width = (vw - 48.0).clamp(280.0, 560.0);
        let height = 244.0;
        let rect = Rect::new((vw - width) * 0.5, (vh - height) * 0.5, width, height);
        layer.rect(
            RectPrim::vertical(rect, 14.0, p.panel, p.panel_bottom)
                .border(1.0, p.panel_border_strong)
                .glow(24.0, p.shadow, 0.62),
        );
        let (title, hint, edit, confirm_label) = match &dialog.kind {
            DialogKind::NewFile { name } => (
                "New File",
                "Enter a name for the new empty file in this folder.",
                name,
                "Create File",
            ),
            DialogKind::NewFolder { name } => (
                "New Folder",
                "Enter a name for the new folder in this folder.",
                name,
                "Create Folder",
            ),
            DialogKind::Rename { name, non_utf8, .. } => (
                "Rename",
                if *non_utf8 {
                    "Current name contains non-UTF-8 bytes; enter a new UTF-8 name."
                } else {
                    "Enter the new name. Nothing is overwritten without confirmation."
                },
                name,
                "Rename",
            ),
            DialogKind::BookmarkName { name, .. } => (
                "Rename Bookmark",
                "Enter a new display name for this bookmark.",
                name,
                "Rename",
            ),
        };
        let title_style = TextStyle::sans(18.0, 700);
        let title_shape = self.shape(title, title_style);
        layer.text(
            title_shape,
            rect.x + 24.0,
            rect.y + 20.0,
            Rgba::opaque(p.text),
        );
        let hint_style = TextStyle::sans(12.5, 400);
        let hint_shape = self.text.fit_line(hint, hint_style, rect.w - 48.0);
        layer.text(
            hint_shape,
            rect.x + 24.0,
            rect.y + 52.0,
            Rgba::opaque(p.text_secondary),
        );
        let field = Rect::new(rect.x + 24.0, rect.y + 88.0, rect.w - 48.0, 42.0);
        let error = dialog.error.as_deref();
        layer.rect(
            RectPrim::vertical(field, 9.0, p.chip, p.chip.mix(p.panel, 0.35)).border(
                if error.is_some() { 1.4 } else { 1.2 },
                if error.is_some() {
                    p.error
                } else {
                    p.accent_bright
                },
            ),
        );
        let edit_style = TextStyle::mono(14.0, 500);
        let shaped = self.shape(&edit.text, edit_style);
        let inner = field.inset(10.0, 6.0);
        let prefix_w = if edit.cursor == 0 {
            0.0
        } else {
            self.shape(&edit.text[..edit.cursor], edit_style).width
        };
        let mut scroll = 0.0;
        if prefix_w + 8.0 > inner.w {
            scroll = (prefix_w + 8.0 - inner.w).min((shaped.width + 12.0 - inner.w).max(0.0));
        }
        if edit.select_all && shaped.width > 0.0 {
            layer.rect(
                RectPrim::solid(
                    Rect::new(
                        (inner.x - scroll).max(inner.x),
                        field.center_y() - 11.0,
                        (shaped.width + 4.0).min(inner.w),
                        22.0,
                    ),
                    5.0,
                    p.selection_left,
                )
                .fill_alpha(0.9),
            );
        }
        let tx = inner.x - scroll;
        let ty = field.center_y() - shaped.height * 0.5;
        if edit.text.is_empty() {
            let placeholder = self.shape("Name", TextStyle::sans(13.5, 400));
            layer.text(placeholder, tx, ty, Rgba::opaque(p.text_muted));
        } else {
            layer.text_clipped(shaped, tx, ty, Rgba::opaque(p.text), inner);
        }
        let caret_x = (tx + prefix_w).clamp(inner.x, inner.right() - 1.5);
        layer.rect(RectPrim::solid(
            Rect::new(caret_x, field.center_y() - 9.0, 1.5, 18.0),
            0.75,
            if error.is_some() {
                p.error
            } else {
                p.accent_bright
            },
        ));
        if let Some(err) = error {
            let err_shape = self
                .text
                .fit_line(err, TextStyle::sans(12.0, 500), rect.w - 48.0);
            layer.text(
                err_shape,
                rect.x + 24.0,
                rect.y + 138.0,
                Rgba::opaque(p.error),
            );
        }
        let confirm = Rect::new(
            rect.right() - 24.0 - 136.0 - 12.0 - 104.0,
            rect.bottom() - 54.0,
            136.0,
            34.0,
        );
        let cancel = Rect::new(
            rect.right() - 24.0 - 104.0,
            rect.bottom() - 54.0,
            104.0,
            34.0,
        );
        let buttons_spec = [(confirm, confirm_label, 0usize), (cancel, "Cancel", 1usize)];
        let mut buttons = Vec::new();
        for (r, label, idx) in buttons_spec {
            let focused = dialog.focus_button == idx;
            let hovered = s.hover == Some(Target::DialogButton(idx));
            let fill = if focused || hovered {
                if idx == 0 {
                    p.accent.mix(p.panel, 0.55)
                } else {
                    p.button_hover
                }
            } else {
                p.button
            };
            layer.rect(RectPrim::solid(r, 8.0, fill).border(
                if focused { 1.4 } else { 1.0 },
                if focused {
                    p.accent_bright
                } else {
                    p.panel_border
                },
            ));
            let ls = self
                .text
                .fit_line(label, TextStyle::sans(12.5, 600), r.w - 12.0);
            layer.text(
                ls.clone(),
                r.center_x() - ls.width * 0.5,
                r.center_y() - ls.height * 0.5,
                Rgba::opaque(p.text),
            );
            buttons.push(r);
        }
        layout.dialog = Some(DialogLayout {
            rect,
            field: Some(field),
            buttons,
            apply_all: None,
        });
    }
}

struct RowColumns {
    name_end: f32,
    show_size: bool,
    size_x: f32,
    size_w: f32,
    show_modified: bool,
    mod_x: f32,
    mod_w: f32,
    show_type: bool,
    type_x: f32,
    type_w: f32,
}

enum StatusTone {
    Normal,
    Warning,
    Error,
}

fn status_summary(s: &AppState) -> (String, StatusTone) {
    if let Some(err) = s.path_edit.as_ref().and_then(|edit| edit.error.as_deref()) {
        return (format!("Invalid path: {err}"), StatusTone::Error);
    }
    if s.search.active {
        if let Some(err) = &s.search.error {
            return (format!("Search failed: {err}"), StatusTone::Error);
        }
        if s.search.loading {
            return ("Searching this folder…".to_string(), StatusTone::Normal);
        }
        if !s.search_query.trim().is_empty() {
            let visible = s.dir.visible_len();
            let total = s.search.matches.unwrap_or(visible);
            let mut base = format!(
                "Search: {} of {} match{}",
                visible,
                total,
                if total == 1 { "" } else { "es" }
            );
            let selected = s.dir.selected_count();
            if selected > 0 {
                base.push_str(&format!(" · {selected} selected"));
            }
            if visible == 0 {
                base.push_str(" · no matching filenames");
            }
            return (base, StatusTone::Normal);
        }
    }
    if s.is_trash() {
        let selected = s.dir.selected_count();
        if let Some(err) = &s.trash.error {
            return (format!("Trash unavailable: {err}"), StatusTone::Error);
        }
        if s.trash.loading && s.dir.entries.is_empty() {
            return ("Loading Trash…".to_string(), StatusTone::Normal);
        }
        let n = s.dir.visible_len();
        let mut base = if n == 1 {
            "1 item in Trash".to_string()
        } else {
            format!("{n} items in Trash")
        };
        if selected > 0 {
            base.push_str(&format!(" · {selected} selected"));
        }
        return (base, StatusTone::Normal);
    }
    match &s.dir.status {
        DirStatus::Failed(err) => (
            format!(
                "{} · {}",
                err.title(),
                display_path(&s.dir.path, Some(&s.home))
            ),
            StatusTone::Error,
        ),
        DirStatus::Loading => {
            let n = s.dir.visible_len();
            if n == 0 {
                ("Loading…".to_string(), StatusTone::Normal)
            } else {
                (format!("{n} items · counting…"), StatusTone::Normal)
            }
        }
        DirStatus::Loaded => {
            let visible = s.dir.visible_len();
            let hidden = s.dir.hidden_count;
            let items = if visible == 1 {
                "1 item".to_string()
            } else {
                format!("{visible} items")
            };
            let mut base = items;
            if !s.show_hidden && hidden > 0 {
                base.push_str(&format!(" · {hidden} hidden"));
            }
            if let Some(err) = &s.dir.partial_error {
                (
                    format!("{base} · stopped: {}", err.message),
                    StatusTone::Warning,
                )
            } else if visible == 0 && s.dir.entries.is_empty() {
                ("Empty folder".to_string(), StatusTone::Normal)
            } else if visible == 0 && hidden > 0 {
                (
                    format!("No visible items · {hidden} hidden"),
                    StatusTone::Normal,
                )
            } else {
                let selected = s.dir.selected_count();
                if selected > 0 {
                    (format!("{base} · {selected} selected"), StatusTone::Normal)
                } else {
                    (base, StatusTone::Normal)
                }
            }
        }
    }
}

fn syntax_color(class: SyntaxClass, p: &Palette) -> Rgb {
    match class {
        SyntaxClass::Plain => p.text,
        SyntaxClass::Keyword => p.accent_secondary,
        SyntaxClass::String => p.success,
        SyntaxClass::Comment => p.text_faint,
        SyntaxClass::Number => p.warning,
        SyntaxClass::Type => p.accent_teal,
        SyntaxClass::Function => p.accent_bright,
        SyntaxClass::Heading => p.text,
        SyntaxClass::Emphasis => p.warning,
        SyntaxClass::Code => p.accent_teal,
        SyntaxClass::Link => p.accent_bright,
        SyntaxClass::Quote => p.text_secondary,
        SyntaxClass::Marker => p.accent_bright,
        SyntaxClass::Operator => p.text_secondary,
        SyntaxClass::Tag => p.accent,
    }
}

fn folder_title(path: &Path, home: &Path) -> String {
    if path == home {
        return "Home".to_string();
    }
    if path == Path::new("/") {
        return "Root".to_string();
    }
    path.file_name()
        .map(sanitize_os_str)
        .unwrap_or_else(|| display_path(path, Some(home)))
}

fn place_icon(id: PlaceId) -> IconId {
    match id {
        PlaceId::Home => IconId::Home,
        PlaceId::Desktop => IconId::Desktop,
        PlaceId::Documents => IconId::Doc,
        PlaceId::Downloads => IconId::Download,
        PlaceId::Music => IconId::Music,
        PlaceId::Pictures => IconId::Image,
        PlaceId::Videos => IconId::Video,
        PlaceId::Templates | PlaceId::Public => IconId::FolderLine,
        PlaceId::FileSystem => IconId::Drive,
        PlaceId::Trash => IconId::Trash,
    }
}

/// Build the complete frame (scene + hit-test layout) for a logical viewport.
/// Directional labels for Commander cross-pane transfer controls. The arrow
/// always points toward the destination pane (the other pane), so the right
/// pane active transfers left and the left pane active transfers right.
pub fn commander_transfer_labels(active: PaneSide) -> (&'static str, &'static str) {
    match active {
        PaneSide::Left => ("Copy →", "Move →"),
        PaneSide::Right => ("← Copy", "← Move"),
    }
}

pub fn build_frame(state: &AppState, text: &mut TextEngine, viewport: (f32, f32)) -> Frame {
    let w = viewport.0.max(320.0);
    let h = viewport.1.max(240.0);
    let p = &state.theme.palette;

    let mut scene = Scene::new(p.backdrop);
    scene.backdrop_intensity = if p.is_light { 0.34 } else { 0.92 };
    let mut layout = Layout::new((w, h));

    let topbar = Rect::new(OUTER, TOP_MARGIN, w - OUTER * 2.0, TOPBAR_H);
    let tab_bar = Rect::new(OUTER, topbar.bottom() + 6.0, w - OUTER * 2.0, TABBAR_H);
    let status = Rect::new(
        OUTER,
        h - BOTTOM_MARGIN - STATUS_H,
        w - OUTER * 2.0,
        STATUS_H,
    );
    layout.topbar = topbar;
    layout.tab_bar = tab_bar;
    layout.status = status;

    let main_y = tab_bar.bottom() + GAP;
    let main_bottom = status.y - GAP;
    let main_h = (main_bottom - main_y).max(120.0);

    let rail_docked = state.rail_docked_at(w);
    let lens_docked = state.lens.open && w >= 960.0;
    let lens_overlay = state.lens.open && !lens_docked;
    let inspector_docked = state.inspector_docked_at(w) && !state.lens.open;
    let rail_overlay = state.rail_overlay_at(w);
    let inspector_overlay = state.inspector_overlay_at(w) && !state.lens.open;
    layout.rail_docked = rail_docked;
    layout.inspector_docked = inspector_docked;
    layout.rail_overlay = rail_overlay;
    layout.inspector_overlay = inspector_overlay;

    let rail_rect =
        rail_docked.then(|| Rect::new(OUTER, main_y, RAIL_W.min(w - OUTER * 2.0), main_h));
    let inspector_rect = inspector_docked.then(|| {
        Rect::new(
            w - OUTER - INSPECTOR_W.min(w - OUTER * 2.0),
            main_y,
            INSPECTOR_W.min(w - OUTER * 2.0),
            main_h,
        )
    });
    let lens_rect = state.lens.open.then(|| {
        let lw = if lens_docked {
            420.0f32.min(w - OUTER * 2.0)
        } else {
            (w * 0.72).clamp(300.0, 520.0).min(w - OUTER * 2.0)
        };
        Rect::new(w - OUTER - lw, main_y, lw, main_h)
    });
    let content_x = rail_rect.map(|r| r.right() + GAP).unwrap_or(OUTER);
    let content_right = if let Some(lens) = lens_rect {
        if lens_docked {
            lens.x - GAP
        } else if let Some(inspector) = inspector_rect {
            inspector.x - GAP
        } else {
            w - OUTER
        }
    } else if let Some(inspector) = inspector_rect {
        inspector.x - GAP
    } else {
        w - OUTER
    };
    let content_rect = Rect::new(
        content_x,
        main_y,
        (content_right - content_x).max(200.0),
        main_h,
    );
    layout.content = content_rect;
    layout.commander_panes.clear();
    layout.commander_divider = None;
    layout.commander_copy_other = None;
    layout.commander_move_other = None;
    layout.commander_inactive_items.clear();

    {
        let mut b = Builder { state, p, text };
        let layer = scene.current();
        b.draw_topbar(layer, &mut layout);
        b.draw_tabbar(layer, &mut layout);
        b.draw_status(layer, &mut layout);
        if let Some(rail) = rail_rect {
            b.draw_rail(layer, &mut layout, rail, false);
        }
        if state.commander.enabled {
            let gap = 8.0f32;
            let divider_w = 8.0f32;
            let avail = (content_rect.w - divider_w - gap * 2.0).max(160.0);
            let ratio = state.commander.ratio.clamp(0.28, 0.72);
            let left_w = (avail * ratio).max(100.0);
            let right_w = (avail - left_w).max(100.0);
            let left_rect = Rect::new(content_rect.x, content_rect.y, left_w, content_rect.h);
            let divider_rect = Rect::new(
                left_rect.right() + gap,
                content_rect.y,
                divider_w,
                content_rect.h,
            );
            let right_rect = Rect::new(
                divider_rect.right() + gap,
                content_rect.y,
                right_w,
                content_rect.h,
            );
            layout.commander_panes =
                vec![(PaneSide::Left, left_rect), (PaneSide::Right, right_rect)];
            layout.commander_divider = Some(Rect::new(
                divider_rect.x - 5.0,
                divider_rect.y,
                divider_rect.w + 10.0,
                divider_rect.h,
            ));
            let active = state.commander.active;
            for (side, pane_rect) in [(PaneSide::Left, left_rect), (PaneSide::Right, right_rect)] {
                b.draw_commander_header(layer, &mut layout, pane_rect, side);
                if side == active {
                    let inner = Rect::new(
                        pane_rect.x + 1.0,
                        pane_rect.y + 40.0,
                        (pane_rect.w - 2.0).max(20.0),
                        (pane_rect.h - 41.0).max(20.0),
                    );
                    b.draw_content(layer, &mut layout, inner);
                } else {
                    b.draw_commander_inactive(layer, &mut layout, pane_rect);
                }
            }
            let handle = Rect::new(
                divider_rect.center_x() - 1.5,
                divider_rect.y + 18.0,
                3.0,
                (divider_rect.h - 36.0).max(20.0),
            );
            layer.rect(
                RectPrim::solid(handle, 1.5, p.panel_border_strong).fill_alpha(
                    if state.hover == Some(Target::CommanderDivider) {
                        1.0
                    } else {
                        0.65
                    },
                ),
            );
            for off in [-8.0f32, 0.0, 8.0] {
                layer.rect(RectPrim::solid(
                    Rect::new(
                        divider_rect.center_x() - 4.0,
                        divider_rect.center_y() + off - 1.0,
                        8.0,
                        2.0,
                    ),
                    1.0,
                    p.text_faint,
                ));
            }
        } else {
            b.draw_content(layer, &mut layout, content_rect);
        }
        if let Some(inspector) = inspector_rect {
            b.draw_inspector(layer, &mut layout, inspector, false);
        }
        if lens_docked && let Some(lens) = lens_rect {
            b.draw_lens(layer, &mut layout, lens, false);
        }
    }
    if lens_overlay && let Some(lens) = lens_rect {
        let mut b = Builder { state, p, text };
        let layer = scene.push_layer();
        b.draw_lens(layer, &mut layout, lens, true);
    }

    if rail_overlay || inspector_overlay {
        layout.scrim = Some(content_rect);
        let mut b = Builder { state, p, text };
        let layer = scene.push_layer();
        layer.rect(
            RectPrim::solid(content_rect, PANEL_RADIUS, p.overlay_scrim)
                .fill_alpha(if p.is_light { 0.32 } else { 0.52 }),
        );
        if rail_overlay {
            let rw = RAIL_W.min(w - OUTER * 2.0);
            let rect = Rect::new(OUTER, main_y, rw, main_h);
            b.draw_rail(layer, &mut layout, rect, true);
        }
        if inspector_overlay {
            let iw = INSPECTOR_W.min(w - OUTER * 2.0);
            let rect = Rect::new(w - OUTER - iw, main_y, iw, main_h);
            b.draw_inspector(layer, &mut layout, rect, true);
        }
    }

    if state.transient.is_some() || state.dnd_hover {
        let mut b = Builder { state, p, text };
        let layer = if rail_overlay || inspector_overlay {
            scene.current()
        } else {
            scene.push_layer()
        };
        b.draw_toast_and_dnd(layer, &mut layout);
    }

    if state.menu.is_some() && state.menu.as_ref().is_some_and(|m| !m.items.is_empty()) {
        let mut b = Builder { state, p, text };
        let layer = scene.push_layer();
        b.draw_menu(layer, &mut layout);
    }
    if state.ops.open {
        let mut b = Builder { state, p, text };
        let layer = scene.push_layer();
        b.draw_ops(layer, &mut layout);
    }
    if state.open_with.is_some() {
        let mut b = Builder { state, p, text };
        let layer = scene.push_layer();
        b.draw_open_with(layer, &mut layout);
    }
    if state.properties.is_some() {
        let mut b = Builder { state, p, text };
        let layer = scene.push_layer();
        b.draw_properties(layer, &mut layout);
    }
    if state.archive_browser.is_some() {
        let mut b = Builder { state, p, text };
        let layer = scene.push_layer();
        b.draw_archive(layer, &mut layout);
    }
    if state.dialog.is_some() || state.conflict.is_some() {
        let mut b = Builder { state, p, text };
        let layer = scene.push_layer();
        b.draw_dialog(layer, &mut layout);
    }
    if state.navigator.is_some() {
        let mut b = Builder { state, p, text };
        let layer = scene.push_layer();
        layer.rect(
            RectPrim::solid(Rect::new(0.0, 0.0, w, h), 0.0, p.overlay_scrim)
                .fill_alpha(if p.is_light { 0.34 } else { 0.56 }),
        );
        let width = (w - 32.0).clamp(300.0, 760.0);
        let height = (h - 80.0).clamp(300.0, 620.0);
        let rect = Rect::new((w - width) * 0.5, (h - height) * 0.5, width, height);
        b.draw_navigator(layer, &mut layout, rect);
    }
    if state.palette.is_some() {
        let mut b = Builder { state, p, text };
        let layer = scene.push_layer();
        layer.rect(
            RectPrim::solid(Rect::new(0.0, 0.0, w, h), 0.0, p.overlay_scrim)
                .fill_alpha(if p.is_light { 0.34 } else { 0.56 }),
        );
        let width = (w - 32.0).clamp(300.0, 640.0);
        let height = (h - 100.0).clamp(280.0, 540.0);
        let rect = Rect::new((w - width) * 0.5, (h - height) * 0.5, width, height);
        b.draw_palette(layer, &mut layout, rect);
    }
    if state.power.is_some() {
        let mut b = Builder { state, p, text };
        let layer = scene.push_layer();
        b.draw_power(layer, &mut layout, Rect::new(0.0, 0.0, w, h));
    }

    Frame { scene, layout }
}

/// Exposed for tests/tooling: renderer-ready text shape check for path editor
/// caret measurement uses the same TextEngine API as the app.
#[allow(dead_code)]
fn _path_edit_type_anchor(_: &PathEdit) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::places::{Place, PlaceId};
    use crate::fs::{Entry, EntryMeta};
    use crate::state::{AppState, ContextMenuState, DirState, DirStatus};
    use crate::theme::Theme;
    use std::ffi::OsString;

    fn palette() -> Palette {
        Palette::signature_dark()
    }

    fn test_theme() -> Theme {
        Theme {
            palette: palette(),
            origin: crate::theme::ThemeOrigin::Fallback {
                reason: "test".into(),
            },
        }
    }

    fn state_with(entries: Vec<Entry>, viewport: (f32, f32)) -> AppState {
        let places = vec![
            Place {
                id: PlaceId::Home,
                label: "Home".into(),
                path: PathBuf::from("/home/tester"),
            },
            Place {
                id: PlaceId::Documents,
                label: "Documents".into(),
                path: PathBuf::from("/home/tester/Documents"),
            },
            Place {
                id: PlaceId::FileSystem,
                label: "File System".into(),
                path: PathBuf::from("/"),
            },
        ];
        let mut state = AppState::new(
            PathBuf::from("/home/tester"),
            places,
            test_theme(),
            PathBuf::from("/home/tester/Projects/zet-files"),
        );
        state.viewport = viewport;
        let mut dir = DirState::new(PathBuf::from("/home/tester/Projects/zet-files"));
        dir.status = DirStatus::Loaded;
        dir.generation = 1;
        dir.append_entries(entries);
        state.dir = dir;
        state
    }

    fn sample_entries(n: usize) -> Vec<Entry> {
        let mut v = Vec::new();
        v.push(Entry {
            name: OsString::from("src"),
            kind: EntryKind::Directory,
            meta: Some(EntryMeta {
                len: 4096,
                modified: None,
                mode: 0o755,
            }),
            kind_label: "Folder",
            link_target: None,
        });
        for i in 0..n {
            v.push(Entry {
                name: OsString::from(format!("file-{i:05}.txt")),
                kind: EntryKind::File,
                meta: Some(EntryMeta {
                    len: 8002 + i as u64,
                    modified: None,
                    mode: 0o644,
                }),
                kind_label: "Text document",
                link_target: None,
            });
        }
        v
    }

    #[test]
    fn wide_layout_docks_compact_panels_without_overlap() {
        let state = state_with(sample_entries(10), (1440.0, 900.0));
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let l = &frame.layout;
        assert!(l.rail_docked && l.inspector_docked);
        assert!(!l.rail_overlay && !l.inspector_overlay);
        let rail = l.rail.expect("rail");
        let inspector = l.inspector.expect("inspector");
        assert!(rail.right() < l.content.x, "rail gap");
        assert!(l.content.right() < inspector.x, "inspector gap");
        assert!(inspector.right() <= 1440.0 - OUTER + 0.01);
        assert!(rail.y > l.topbar.bottom() && rail.bottom() < l.status.y);
        assert!(l.refresh.is_some());
        assert!(
            l.content.w > 800.0,
            "compact side panels leave a generous center: {}",
            l.content.w
        );
        assert!(
            l.visible_rows >= 10,
            "wide list shows rows: {}",
            l.visible_rows
        );
        // Full tiling of header controls: back, forward, up, breadcrumb, right controls.
        assert!(l.back.right() <= l.forward.x);
        assert!(l.forward.right() <= l.up.x);
        assert!(l.up.right() < l.breadcrumb.x);
        assert!(l.breadcrumb.right() < l.view_list.x);
        assert!(l.view_list.right() < l.view_grid.x);
        assert!(l.view_grid.right() < l.refresh.unwrap().x);
        assert!(l.refresh.unwrap().right() < l.hidden_toggle.x);
        assert!(l.hidden_toggle.right() < l.inspector_toggle.x);
        assert!(l.inspector_toggle.right() <= 1440.0);
    }

    #[test]
    fn narrow_layout_uses_full_width_and_drawers_not_clipping() {
        let mut state = state_with(sample_entries(10), (760.0, 860.0));
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (760.0, 860.0));
        let l = &frame.layout;
        assert!(
            !l.rail_docked && !l.inspector_docked,
            "narrow collapses side panels"
        );
        assert!(l.rail.is_none() && l.inspector.is_none());
        assert!(l.rail_toggle.is_some(), "rail accessible via toggle");
        assert!((l.content.x - OUTER).abs() < 0.01);
        assert!((l.content.right() - (760.0 - OUTER)).abs() < 0.01);
        assert!(
            l.refresh.is_none(),
            "refresh hidden below 900 to preserve path space"
        );
        assert!(
            l.visible_rows >= 14,
            "compact rows show more items: {}",
            l.visible_rows
        );
        // Every interactive rect stays inside the window and no horizontal
        // header controls overlap.
        for r in [
            l.back,
            l.forward,
            l.up,
            l.inspector_toggle,
            l.hidden_toggle,
            l.view_list,
            l.view_grid,
            l.breadcrumb,
            l.content,
            l.status,
        ] {
            assert!(
                r.x >= 0.0
                    && r.y >= 0.0
                    && r.right() <= 760.01
                    && r.bottom() <= 860.01
                    && r.w > 0.0,
                "{r:?}"
            );
        }
        assert!(
            l.breadcrumb.w >= 180.0,
            "breadcrumb keeps usable width: {}",
            l.breadcrumb.w
        );
        assert!(l.back.right() <= l.forward.x, "back/forward never overlap");
        assert!(l.forward.right() <= l.up.x, "forward/up never overlap");
        assert!(l.up.right() < l.breadcrumb.x, "up before breadcrumb");
        assert!(
            l.breadcrumb.right() < l.view_list.x,
            "breadcrumb before view toggles"
        );
        assert!(
            l.view_list.right() <= l.view_grid.x,
            "view toggles never overlap"
        );
        assert!(
            l.view_grid.right() < l.hidden_toggle.x,
            "view toggles before hidden toggle"
        );
        assert!(
            l.hidden_toggle.right() <= l.inspector_toggle.x,
            "hidden before inspector"
        );
        assert!(!l.crumbs.is_empty());
        // Open drawers as overlays over the content.
        state.rail_overlay = true;
        state.inspector_overlay = true;
        let frame = build_frame(&state, &mut text, (760.0, 860.0));
        let l = &frame.layout;
        assert!(l.rail_overlay && l.inspector_overlay);
        let rail = l.rail.expect("overlay rail");
        let inspector = l.inspector.expect("overlay inspector");
        assert!(rail.x >= OUTER - 0.01 && rail.bottom() <= l.status.y);
        assert!(inspector.right() <= 760.0 - OUTER + 0.01 && inspector.y >= l.topbar.bottom());
        assert!(l.scrim.is_some());
        assert_eq!(frame.scene.layers.len(), 2, "overlay layer present");
    }

    #[test]
    fn minimum_window_width_has_no_horizontal_overlap() {
        let state = state_with(sample_entries(3), (560.0, 600.0));
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (560.0, 600.0));
        let l = &frame.layout;
        assert!(l.rail_toggle.is_some());
        assert!(l.refresh.is_none());
        assert!(l.back.x >= 0.0);
        assert!(l.back.right() <= l.forward.x);
        assert!(l.forward.right() <= l.up.x);
        assert!(
            l.up.right() <= l.breadcrumb.x,
            "up {:?} pill {:?}",
            l.up,
            l.breadcrumb
        );
        assert!(
            l.breadcrumb.w >= 120.0,
            "breadcrumb width {}",
            l.breadcrumb.w
        );
        assert!(l.breadcrumb.right() <= l.view_list.x);
        assert!(l.view_list.right() <= l.view_grid.x);
        assert!(l.view_grid.right() <= l.hidden_toggle.x);
        assert!(l.hidden_toggle.right() <= l.inspector_toggle.x);
        assert!(l.inspector_toggle.right() <= 560.0);
        assert!(l.status.bottom() <= 600.0);
        assert!(l.content.bottom() <= l.status.y);
        // List columns prioritize Name, Size, Type at this width.
        assert!(!l.list_header_hits.is_empty());
        let cols: Vec<SortColumn> = l.list_header_hits.iter().map(|(c, _)| *c).collect();
        assert!(cols.contains(&SortColumn::Name));
        assert!(cols.contains(&SortColumn::Type));
        assert!(!cols.contains(&SortColumn::Modified));
    }

    #[test]
    fn grid_layout_adapts_columns_and_virtualizes_100k_entries() {
        let mut state = state_with(sample_entries(100_000), (1440.0, 900.0));
        state.view = ViewMode::Grid;
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let l = &frame.layout;
        assert!(l.grid_cols >= 3 && l.grid_cols <= 6, "cols {}", l.grid_cols);
        assert!(l.visible_rows >= 3, "visible grid rows {}", l.visible_rows);
        assert!(l.list_header_hits.is_empty(), "grid has no table header");
        assert!(l.visible_item_capacity(&state) < 60);
        let texts = frame.scene.layers[0].texts.len();
        assert!(
            texts < 260,
            "text primitives {} for 100k grid entries",
            texts
        );
        assert!(frame.scene.layers[0].rects.len() < 500);

        // Grid cells are hit-testable and gap space is not a row target.
        let cell_rect = l.item_rect(&state, 0).expect("cell 0 rect");
        assert_eq!(
            hit_test(l, &state, cell_rect.center_x(), cell_rect.center_y()),
            Some(Target::Item(0))
        );
        let second = l.item_rect(&state, 1).expect("cell 1");
        assert_eq!(
            hit_test(l, &state, second.center_x(), second.center_y()),
            Some(Target::Item(1))
        );
        let gap_x = cell_rect.right() + GRID_GAP * 0.5;
        assert_eq!(hit_test(l, &state, gap_x, cell_rect.center_y()), None);

        // Narrow grid reflows to fewer columns and remains inside the window.
        let mut narrow = state_with(sample_entries(24), (760.0, 860.0));
        narrow.view = ViewMode::Grid;
        let frame = build_frame(&narrow, &mut text, (760.0, 860.0));
        let nl = &frame.layout;
        assert!(
            nl.grid_cols >= 3 && nl.grid_cols <= 4,
            "narrow cols {}",
            nl.grid_cols
        );
        assert!(nl.list_area.right() <= 760.0 - OUTER);
        assert!(nl.list_area.bottom() <= nl.status.y);
    }

    #[test]
    fn view_toggle_preserves_directory_selection_and_sort() {
        let mut state = state_with(sample_entries(20), (1440.0, 900.0));
        state.dir.select_single(Some(3));
        state.dir.toggle_select(5);
        state.dir.sort = crate::fs::SortSpec {
            column: SortColumn::Size,
            descending: true,
        };
        state.view = ViewMode::Grid;
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        assert!(frame.layout.grid_cols >= 3);
        assert_eq!(state.dir.selected_count(), 2);
        assert_eq!(state.dir.primary_pos, Some(5));
        assert_eq!(
            state.dir.sort,
            crate::fs::SortSpec {
                column: SortColumn::Size,
                descending: true
            }
        );
        state.view = ViewMode::List;
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        assert!(!frame.layout.list_header_hits.is_empty());
        assert_eq!(state.dir.selected_count(), 2);
    }

    #[test]
    fn empty_hidden_loading_and_error_states_are_distinct_scenes() {
        let mut text = TextEngine::new();
        let mut state = state_with(Vec::new(), (1440.0, 900.0));
        state.dir.status = DirStatus::Loaded;
        let empty = build_frame(&state, &mut text, (1440.0, 900.0));
        state.dir.status = DirStatus::Loading;
        let loading = build_frame(&state, &mut text, (1440.0, 900.0));
        state.dir.status = DirStatus::Failed(ScanError {
            kind: crate::fs::ScanErrorKind::PermissionDenied,
            message: "Permission denied (os error 13)".into(),
        });
        let error = build_frame(&state, &mut text, (1440.0, 900.0));
        let hidden = state_with(
            vec![
                Entry {
                    name: OsString::from(".hidden"),
                    kind: EntryKind::File,
                    meta: Some(EntryMeta {
                        len: 1,
                        modified: None,
                        mode: 0o644,
                    }),
                    kind_label: "File",
                    link_target: None,
                },
                Entry {
                    name: OsString::from("visible.txt"),
                    kind: EntryKind::File,
                    meta: Some(EntryMeta {
                        len: 2,
                        modified: None,
                        mode: 0o644,
                    }),
                    kind_label: "Text document",
                    link_target: None,
                },
            ],
            (1440.0, 900.0),
        );
        let hidden_frame = build_frame(&hidden, &mut text, (1440.0, 900.0));
        let text_count = |f: &Frame| f.scene.layers[0].texts.len();
        assert_ne!(text_count(&empty), text_count(&loading));
        assert_ne!(text_count(&empty), text_count(&error));
        assert_ne!(text_count(&loading), text_count(&error));
        assert!(empty.layout.status_text.contains("Empty"));
        assert_eq!(loading.layout.status_text, "Loading…");
        assert!(error.layout.status_text.contains("Permission denied"));
        assert!(hidden_frame.layout.status_text.contains("1 item"));
        assert!(hidden_frame.layout.status_text.contains("1 hidden"));
        // All-hidden directory shows a hidden-only state, not "empty".
        let mut only_hidden = state_with(
            vec![Entry {
                name: OsString::from(".only"),
                kind: EntryKind::File,
                meta: None,
                kind_label: "File",
                link_target: None,
            }],
            (1440.0, 900.0),
        );
        only_hidden.dir.show_hidden = false;
        only_hidden.show_hidden = false;
        let only_hidden_frame = build_frame(&only_hidden, &mut text, (1440.0, 900.0));
        assert!(
            only_hidden_frame
                .layout
                .status_text
                .contains("No visible items")
        );
        assert!(only_hidden_frame.layout.status_text.contains("hidden"));
    }

    #[test]
    fn hit_testing_matches_controls_menu_and_items() {
        let mut state = state_with(sample_entries(10), (1440.0, 900.0));
        state.dir.select_single(Some(2));
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let l = &frame.layout;
        assert_eq!(
            hit_test(l, &state, l.back.center_x(), l.back.center_y()),
            None,
            "back disabled without history"
        );
        assert_eq!(
            hit_test(l, &state, l.forward.center_x(), l.forward.center_y()),
            None,
            "forward disabled without history"
        );
        state.back.push(PathBuf::from("/home/tester"));
        state.forward.push(PathBuf::from("/home/tester/Documents"));
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let l = &frame.layout;
        assert_eq!(
            hit_test(l, &state, l.back.center_x(), l.back.center_y()),
            Some(Target::Back)
        );
        assert_eq!(
            hit_test(l, &state, l.forward.center_x(), l.forward.center_y()),
            Some(Target::Forward)
        );
        assert_eq!(
            hit_test(l, &state, l.up.center_x(), l.up.center_y()),
            Some(Target::Up)
        );
        assert_eq!(
            hit_test(
                l,
                &state,
                l.inspector_toggle.center_x(),
                l.inspector_toggle.center_y()
            ),
            Some(Target::InspectorToggle)
        );
        assert_eq!(
            hit_test(
                l,
                &state,
                l.hidden_toggle.center_x(),
                l.hidden_toggle.center_y()
            ),
            Some(Target::HiddenToggle)
        );
        assert_eq!(
            hit_test(l, &state, l.view_grid.center_x(), l.view_grid.center_y()),
            Some(Target::ViewGrid)
        );
        assert_eq!(
            hit_test(l, &state, l.view_list.center_x(), l.view_list.center_y()),
            Some(Target::ViewList)
        );
        // Clicking breadcrumb background (past the last crumb) edits path.
        let edit_x = (l
            .crumbs
            .last()
            .map(|c| c.rect.right())
            .unwrap_or(l.breadcrumb.x)
            + l.breadcrumb.right())
            * 0.5;
        if edit_x
            > l.crumbs
                .last()
                .map(|c| c.rect.right())
                .unwrap_or(l.breadcrumb.x)
                + 2.0
        {
            assert_eq!(
                hit_test(l, &state, edit_x, l.breadcrumb.center_y()),
                Some(Target::EditPath)
            );
        }
        let row_y = l.list_area.y + ROW_HEIGHT * 0.5;
        assert_eq!(
            hit_test(l, &state, l.list_area.x + 30.0, row_y),
            Some(Target::Item(0))
        );
        let row2_y = l.list_area.y + ROW_HEIGHT * 2.5;
        assert_eq!(
            hit_test(l, &state, l.list_area.x + 30.0, row2_y),
            Some(Target::Item(2))
        );
        let (col, rect) = l.list_header_hits[0];
        assert_eq!(col, SortColumn::Name);
        assert_eq!(
            hit_test(l, &state, rect.center_x(), rect.center_y()),
            Some(Target::Sort(SortColumn::Name))
        );

        // Context menu modal hit testing.
        state.menu = Some(ContextMenuState {
            target: crate::state::MenuTarget::Empty,
            anchor: (l.content.x + 40.0, l.content.y + 60.0),
            items: crate::state::build_menu_items(&state, &crate::state::MenuTarget::Empty),
            hovered: None,
            revision: 1,
        });
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let l = &frame.layout;
        let menu = l.menu.as_ref().expect("menu layout");
        assert_eq!(menu.items.len(), state.menu.as_ref().unwrap().items.len());
        assert_eq!(
            hit_test(
                l,
                &state,
                menu.items[0].center_x(),
                menu.items[0].center_y()
            ),
            Some(Target::MenuItem(0))
        );
        assert_eq!(
            hit_test(l, &state, l.back.center_x(), l.back.center_y()),
            Some(Target::CloseMenu),
            "clicks outside an open menu close it first"
        );
    }

    #[test]
    fn path_editor_and_hidden_only_render_without_panics() {
        let mut state = state_with(sample_entries(5), (1440.0, 900.0));
        state.path_edit = Some(PathEdit::new("/home/tester/Projects/zet-files".to_string()));
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        assert!(frame.layout.path_edit_active);
        assert!(frame.layout.crumbs.is_empty());
        state.path_edit.as_mut().unwrap().select_all();
        state.path_edit.as_mut().unwrap().insert("~/Documents");
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        assert!(frame.layout.path_edit_active);
    }
}
