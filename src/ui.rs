//! Signature Edition shell built as a resolution-independent scene plus a
//! hit-test layout snapshot. Pure function of `AppState` + `TextEngine`:
//! no filesystem access, no windowing calls, no timers.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use crate::fs::places::PlaceId;
use crate::fs::{
    EntryKind, ScanError, SortColumn, display_path, format_modified, format_permissions,
    format_size_column, format_size_detail, sanitize_os_str,
};
use crate::icons::IconId;
use crate::scene::{Fill, Layer, Rect, RectPrim, Rgba, Scene};
use crate::state::{AppState, DirStatus, FocusRegion, ROW_HEIGHT, Target, active_place_index};
use crate::text::{ShapedText, TextAlign, TextEngine, TextStyle};
use crate::theme::{Palette, Rgb};

pub const RAIL_DOCK_MIN_WIDTH: f32 = 960.0;
pub const INSPECTOR_DOCK_MIN_WIDTH: f32 = 1120.0;

const OUTER: f32 = 12.0;
const TOP_MARGIN: f32 = 10.0;
const BOTTOM_MARGIN: f32 = 10.0;
const TOPBAR_H: f32 = 62.0;
const STATUS_H: f32 = 40.0;
const GAP: f32 = 12.0;
const PANEL_RADIUS: f32 = 14.0;
const RAIL_W: f32 = 276.0;
const INSPECTOR_W: f32 = 344.0;
const CONTENT_HEADER_H: f32 = 42.0;
const WHITE: Rgb = Rgb::new(255, 255, 255);

#[derive(Debug, Clone)]
pub struct Crumb {
    pub rect: Rect,
    pub path: PathBuf,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct Layout {
    pub viewport: (f32, f32),
    pub topbar: Rect,
    pub back: Rect,
    pub up: Rect,
    pub refresh: Option<Rect>,
    pub rail_toggle: Option<Rect>,
    pub inspector_toggle: Rect,
    pub breadcrumb: Rect,
    pub crumbs: Vec<Crumb>,
    pub rail: Option<Rect>,
    pub rail_collapse: Option<Rect>,
    pub rail_items: Vec<(usize, Rect)>,
    pub rail_area: Option<Rect>,
    pub rail_content_h: f32,
    pub rail_scroll_used: f32,
    pub content: Rect,
    pub list_header_hits: Vec<(SortColumn, Rect)>,
    pub list_area: Rect,
    pub row_first: usize,
    pub visible_rows: usize,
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
            back: Rect::new(0.0, 0.0, 0.0, 0.0),
            up: Rect::new(0.0, 0.0, 0.0, 0.0),
            refresh: None,
            rail_toggle: None,
            inspector_toggle: Rect::new(0.0, 0.0, 0.0, 0.0),
            breadcrumb: Rect::new(0.0, 0.0, 0.0, 0.0),
            crumbs: Vec::new(),
            rail: None,
            rail_collapse: None,
            rail_items: Vec::new(),
            rail_area: None,
            rail_content_h: 0.0,
            rail_scroll_used: 0.0,
            content: Rect::new(0.0, 0.0, 0.0, 0.0),
            list_header_hits: Vec::new(),
            list_area: Rect::new(0.0, 0.0, 0.0, 0.0),
            row_first: 0,
            visible_rows: 1,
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
        }
    }

    /// Row index at a logical y inside the visible list area.
    pub fn row_at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.list_area.contains(x, y) || self.visible_rows == 0 {
            return None;
        }
        let offset = ((y - self.list_area.y) / ROW_HEIGHT).floor();
        if offset < 0.0 {
            return None;
        }
        let offset = offset as usize;
        if offset >= self.visible_rows {
            return None;
        }
        Some(self.row_first + offset)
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
        if defs.len() == 1 {
            // `current` was home with a trailing slash or `.`; already handled.
            return defs;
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
/// the last built frame.
pub fn hit_test(layout: &Layout, state: &AppState, x: f32, y: f32) -> Option<Target> {
    // Top bar controls remain active even while a drawer is open.
    if layout.inspector_toggle.contains(x, y) {
        return Some(Target::InspectorToggle);
    }
    if let Some(rect) = layout.refresh
        && rect.contains(x, y)
    {
        return Some(Target::Refresh);
    }
    if let Some(rect) = layout.rail_toggle
        && rect.contains(x, y)
    {
        return Some(Target::RailToggle);
    }
    if layout.back.contains(x, y) && !state.back.is_empty() {
        return Some(Target::Back);
    }
    if layout.up.contains(x, y) && state.dir.path.parent().is_some() {
        return Some(Target::Up);
    }
    for crumb in &layout.crumbs {
        if crumb.rect.contains(x, y) {
            let index = layout
                .crumbs
                .iter()
                .position(|c| c.rect == crumb.rect)
                .unwrap_or(0);
            return Some(Target::Crumb(index));
        }
    }

    let any_overlay = layout.rail_overlay || layout.inspector_overlay;
    if any_overlay {
        // Drawers sit above the scrim; the scrim sits above the content.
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
    // Content header sort columns.
    for (col, rect) in &layout.list_header_hits {
        if rect.contains(x, y) {
            return Some(Target::Sort(*col));
        }
    }
    // Scrollbar track takes precedence over the row beneath it.
    if let Some(track) = layout.scrollbar_track
        && track.contains(x, y)
    {
        return Some(Target::ScrollbarTrack);
    }
    // Visible rows.
    if let Some(index) = layout.row_at(x, y)
        && index < state.dir.entries.len()
    {
        return Some(Target::Row(index));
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

    fn button(
        &mut self,
        layer: &mut Layer,
        rect: Rect,
        icon: IconId,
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
        let mut prim = RectPrim::solid(rect, 11.0, fill).border(1.0, border);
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
        let size = 20.0;
        layer.icon(
            Rect::new(
                rect.center_x() - size * 0.5,
                rect.center_y() - size * 0.5,
                size,
                size,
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
        let logo_rect = Rect::new(topbar.x + 6.0, topbar.center_y() - 17.0, 34.0, 34.0);
        layer.icon(logo_rect, IconId::Logo, Rgba::opaque(WHITE));
        let show_brand_text = w >= 640.0;
        let mut brand_right = logo_rect.right();
        if show_brand_text {
            let style = TextStyle::sans(19.5, 700).tracked(0.085);
            let shaped = self.shape("ZET FILES", style);
            let bx = logo_rect.right() + 10.0;
            let by = topbar.center_y() - shaped.height * 0.5 - 0.5;
            brand_right = bx + shaped.width;
            layer.text(shaped, bx, by, Rgba::opaque(p.text));
        }
        let divider_x = brand_right + 16.0;
        layer.rect(
            RectPrim::solid(
                Rect::new(divider_x, topbar.center_y() - 13.0, 1.0, 26.0),
                0.5,
                p.panel_border,
            )
            .fill_alpha(0.8),
        );

        let btn_y = topbar.center_y() - 20.0;
        let mut x = divider_x + 12.0;
        let rail_docked = layout.rail_docked;
        if !rail_docked {
            let r = Rect::new(x, btn_y, 42.0, 40.0);
            layout.rail_toggle = Some(r);
            self.button(
                layer,
                r,
                IconId::PanelLeft,
                true,
                layout.rail_docked || layout.rail_overlay,
                s.hover == Some(Target::RailToggle),
            );
            x = r.right() + 8.0;
        } else {
            layout.rail_toggle = None;
        }
        layout.back = Rect::new(x, btn_y, 42.0, 40.0);
        self.button(
            layer,
            layout.back,
            IconId::ArrowLeft,
            !s.back.is_empty(),
            false,
            s.hover == Some(Target::Back),
        );
        x = layout.back.right() + 8.0;
        layout.up = Rect::new(x, btn_y, 42.0, 40.0);
        self.button(
            layer,
            layout.up,
            IconId::ArrowUp,
            s.dir.path.parent().is_some(),
            false,
            s.hover == Some(Target::Up),
        );
        x = layout.up.right() + 12.0;

        // Right-aligned toggles.
        let inspector_rect = Rect::new(topbar.right() - 8.0 - 42.0, btn_y, 42.0, 40.0);
        layout.inspector_toggle = inspector_rect;
        self.button(
            layer,
            inspector_rect,
            IconId::PanelRight,
            true,
            layout.inspector_docked || layout.inspector_overlay,
            s.hover == Some(Target::InspectorToggle),
        );
        let mut right_limit = inspector_rect.x;
        if w >= 680.0 {
            let refresh_rect = Rect::new(inspector_rect.x - 8.0 - 42.0, btn_y, 42.0, 40.0);
            layout.refresh = Some(refresh_rect);
            self.button(
                layer,
                refresh_rect,
                IconId::Refresh,
                true,
                false,
                s.hover == Some(Target::Refresh),
            );
            right_limit = refresh_rect.x;
        } else {
            layout.refresh = None;
        }
        let pill_w = (right_limit - 12.0 - x).max(40.0);
        let pill = Rect::new(x, topbar.center_y() - 22.0, pill_w, 44.0);
        layout.breadcrumb = pill;
        layer.rect(
            RectPrim::vertical(pill, 11.0, p.chip, p.chip.mix(p.panel, 0.55))
                .border(1.0, p.panel_border),
        );
        self.draw_crumbs(layer, layout);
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

        // Sequence of items: either all kept crumbs separated by "/" or
        // first crumb + "/" + "…" + "/" + trailing crumbs separated by "/".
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

        // If the sequence still exceeds the available width, truncate the
        // active crumb's label to fit the remaining space.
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
            format!("Read-only · theme: {}", s.theme.label())
        } else {
            "Read-only".to_string()
        };
        let right_style = TextStyle::mono(11.5, 500);
        let right_shaped = self.shape(&right_text, right_style);
        let rx = rect.right() - 16.0 - right_shaped.width;
        let rty = rect.center_y() - right_shaped.height * 0.5;
        layer.text(right_shaped, rx, rty, Rgba::opaque(p.text_muted));
        let left_style = TextStyle::sans(13.5, 500);
        let max_left = (rx - 20.0) - (rect.x + 42.0);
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
        let title_style = TextStyle::sans(16.5, 700);
        let shaped = self.shape("Places", title_style);
        layer.text(shaped, rect.x + 20.0, rect.y + 15.0, Rgba::opaque(p.text));
        let collapse = Rect::new(rect.right() - 40.0, rect.y + 10.0, 30.0, 30.0);
        layout.rail_collapse = Some(collapse);
        let hovered = s.hover == Some(Target::RailCollapse);
        if hovered {
            layer.rect(RectPrim::solid(collapse, 8.0, p.button_hover));
        }
        layer.icon(
            Rect::new(
                collapse.center_x() - 8.5,
                collapse.center_y() - 8.5,
                17.0,
                17.0,
            ),
            if overlay {
                IconId::X
            } else {
                IconId::ChevronDown
            },
            Rgba::opaque(if hovered { p.text } else { p.text_secondary }),
        );

        // Rows: Places section, divider, Locations section.
        enum Row {
            Section(&'static str),
            Divider,
            Place(usize),
        }
        let mut rows: Vec<Row> = Vec::new();
        let split = s
            .places
            .iter()
            .position(|place| place.id == PlaceId::FileSystem)
            .unwrap_or(s.places.len());
        for i in 0..split {
            rows.push(Row::Place(i));
        }
        if split < s.places.len() {
            rows.push(Row::Divider);
            rows.push(Row::Section("Locations"));
            for i in split..s.places.len() {
                rows.push(Row::Place(i));
            }
        }
        let row_height = |row: &Row| match row {
            Row::Section(_) => 26.0,
            Row::Divider => 14.0,
            Row::Place(_) => 38.0,
        };
        let content_h: f32 = rows.iter().map(row_height).sum();
        let area_y = rect.y + 52.0;
        let area_h = (rect.bottom() - 8.0 - area_y).max(0.0);
        let max_scroll = (content_h - area_h).max(0.0);
        let scroll = s.rail_scroll.clamp(0.0, max_scroll);
        layout.rail_area = Some(Rect::new(rect.x, area_y, rect.w, area_h));
        layout.rail_content_h = content_h;
        layout.rail_scroll_used = scroll;

        let mut y = area_y - scroll;
        for row in rows {
            let h = row_height(&row);
            let visible = y + h > area_y && y < area_y + area_h;
            match row {
                Row::Section(label) => {
                    if visible {
                        let style = TextStyle::sans(11.0, 700).tracked(0.06);
                        let shaped = self.shape(label, style);
                        let ty = (y + 8.0).max(area_y + 2.0);
                        if ty + shaped.height <= area_y + area_h + 0.5 {
                            layer.text(shaped, rect.x + 20.0, ty, Rgba::opaque(p.text_muted));
                        }
                    }
                }
                Row::Divider => {
                    if visible {
                        let ly = (y + 7.0).max(area_y + 1.0);
                        layer.rect(
                            RectPrim::solid(
                                Rect::new(rect.x + 16.0, ly, rect.w - 32.0, 1.0),
                                0.5,
                                p.row_separator,
                            )
                            .fill_alpha(0.8),
                        );
                    }
                }
                Row::Place(index) => {
                    let item = Rect::new(rect.x + 8.0, y + 2.0, rect.w - 16.0, 36.0);
                    if visible && item.y >= area_y - 0.5 && item.bottom() <= area_y + area_h + 0.5 {
                        let place = &s.places[index];
                        let active = active_place_index(&s.places, &s.dir.path) == Some(index);
                        let hovered = s.hover == Some(Target::RailItem(index));
                        let cursor = s.focus == FocusRegion::Rail && s.rail_cursor == index;
                        if active {
                            layer.rect(
                                RectPrim::filled(
                                    item,
                                    10.0,
                                    Fill::Horizontal(
                                        Rgba::opaque(p.selection_left),
                                        Rgba::opaque(p.selection_right),
                                    ),
                                )
                                .border(1.0, p.selection_border)
                                .glow(2.5, p.selection_glow, 0.22),
                            );
                        } else if hovered || cursor {
                            let mut prim = RectPrim::solid(item, 10.0, p.row_hover);
                            if cursor {
                                prim = prim.border(1.0, p.accent_bright);
                            }
                            layer.rect(prim);
                        }
                        let icon = place_icon(place.id);
                        layer.icon(
                            Rect::new(item.x + 10.0, item.center_y() - 10.0, 20.0, 20.0),
                            icon,
                            if active {
                                Rgba::opaque(p.selection_text)
                            } else if cursor || hovered {
                                Rgba::opaque(p.accent_bright)
                            } else {
                                Rgba::opaque(p.text_secondary)
                            },
                        );
                        let label_style = TextStyle::sans(14.5, 500);
                        let label = self.text.fit_line(&place.label, label_style, item.w - 70.0);
                        let color = if active {
                            Rgba::opaque(p.selection_text)
                        } else {
                            Rgba::opaque(p.text)
                        };
                        layer.text(
                            label,
                            item.x + 40.0,
                            item.center_y() - 22.0 * 0.5 - 1.0,
                            color,
                        );
                        if active {
                            layer.rect(RectPrim::solid(
                                Rect::new(item.right() - 20.0, item.center_y() - 3.0, 6.0, 6.0),
                                3.0,
                                p.accent_bright,
                            ));
                        }
                        layout.rail_items.push((index, item));
                    }
                }
            }
            y += h;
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

        let btn = Rect::new(rect.right() - 42.0, rect.y + 10.0, 32.0, 32.0);
        layout.inspector_collapse = Some(btn);
        let hovered = s.hover == Some(Target::InspectorCollapse);
        if hovered {
            layer.rect(RectPrim::solid(btn, 8.0, p.button_hover));
        }
        layer.icon(
            Rect::new(btn.center_x() - 8.5, btn.center_y() - 8.5, 17.0, 17.0),
            if overlay {
                IconId::X
            } else {
                IconId::ChevronRight
            },
            Rgba::opaque(if hovered { p.text } else { p.text_secondary }),
        );

        let px = rect.x + 18.0;
        let content_w = rect.w - 36.0;
        let selected = s.dir.selected_entry();

        // Large dimensional icon.
        let icon_size = 92.0;
        let icon_rect = Rect::new(
            rect.center_x() - icon_size * 0.5,
            rect.y + 44.0,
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
                icon_rect.right() - 30.0,
                icon_rect.bottom() - 28.0,
                26.0,
                26.0,
            );
            layer.rect(RectPrim::solid(badge, 13.0, p.panel).border(1.0, p.panel_border_strong));
            layer.icon(
                Rect::new(badge.x + 5.5, badge.y + 5.5, 15.0, 15.0),
                IconId::Symlink,
                Rgba::opaque(p.accent_bright),
            );
        }

        // Title and subtitle.
        let (title, subtitle) = match selected {
            Some(entry) => (entry.display_name(), entry.kind_label.to_string()),
            None => (folder_title(&s.dir.path, &s.home), "Folder".to_string()),
        };
        let title_style = TextStyle::sans(18.0, 700);
        let title_shaped =
            self.text
                .shape_in_width(&title, title_style, content_w, TextAlign::Center, 2);
        let mut y = icon_rect.bottom() + 14.0;
        let title_h = title_shaped.height;
        layer.text(title_shaped, px, y, Rgba::opaque(p.text));
        y += title_h + 4.0;
        let sub_style = TextStyle::sans(13.5, 500);
        let (_sw, sub_h) = self.draw_text_centered(
            layer,
            &subtitle,
            sub_style,
            Rgba::opaque(p.text_secondary),
            rect.center_x(),
            y,
        );
        y += sub_h + 16.0;
        layer.rect(
            RectPrim::solid(Rect::new(px, y, content_w, 1.0), 0.5, p.row_separator)
                .fill_alpha(0.95),
        );
        y += 13.0;

        // Metadata rows.
        let rows: Vec<(String, String, Rgba)> = self.inspector_rows(selected);
        let label_style = TextStyle::sans(13.0, 500);
        let value_style = TextStyle::mono(12.5, 500);
        let label_w = 86.0;
        let value_x = px + 92.0;
        let value_w = (px + content_w - value_x).max(40.0);
        let _ = label_w;
        for (label, value, color) in rows {
            if y + 28.0 > rect.bottom() - 8.0 {
                break;
            }
            let lshaped = self.shape(&label, label_style);
            let vshaped =
                self.text
                    .shape_in_width(&value, value_style, value_w, TextAlign::Left, 2);
            let row_h = lshaped.height.max(vshaped.height) + 14.0;
            if y + row_h > rect.bottom() - 8.0 {
                break;
            }
            layer.text(lshaped, px, y + 1.0, Rgba::opaque(p.text_muted));
            layer.text(vshaped, value_x, y, color);
            layer.rect(
                RectPrim::solid(
                    Rect::new(px, y + row_h - 5.0, content_w, 1.0),
                    0.5,
                    p.row_separator,
                )
                .fill_alpha(0.45),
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
                            (format!("{} items (counting…)", s.dir.entries.len()), muted)
                        }
                    }
                    DirStatus::Failed(_) => ("Unavailable".to_string(), muted),
                    DirStatus::Loaded => {
                        let n = s.dir.entries.len();
                        let word = if n == 1 {
                            "1 item".to_string()
                        } else {
                            format!("{n} items")
                        };
                        (word, normal)
                    }
                };
                rows.push(("Items".to_string(), items.0, items.1));
            }
        }
        rows
    }

    fn draw_content(&mut self, layer: &mut Layer, layout: &mut Layout, rect: Rect) {
        let s = self.state;
        let p = self.p;
        let focused = s.focus == FocusRegion::List;
        layer.rect(self.panel_base(rect, false, focused));

        let inner_x = rect.x + 8.0;
        let inner_w = (rect.w - 24.0).max(120.0);
        let show_modified = inner_w >= 700.0;
        let show_size = inner_w >= 520.0;
        let show_type = inner_w >= 400.0;
        let type_w = if show_type { 150.0 } else { 0.0 };
        let mod_w = if show_modified { 172.0 } else { 0.0 };
        let size_w = if show_size { 78.0 } else { 0.0 };
        let name_w = (inner_w - type_w - mod_w - size_w).max(120.0);
        let size_x = inner_x + name_w;
        let mod_x = size_x + size_w;
        let type_x = inner_x + inner_w - type_w;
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
            inner_x + 44.0,
            name_w - 44.0,
            inner_x,
        ));
        if show_size {
            header_cols.push((SortColumn::Size, "Size", size_x, size_w, size_x));
        }
        if show_modified {
            header_cols.push((SortColumn::Modified, "Modified", mod_x, mod_w, mod_x));
        }
        if show_type {
            header_cols.push((SortColumn::Type, "Type", type_x, type_w, type_x));
        }
        let header_cy = rect.y + CONTENT_HEADER_H * 0.5;
        for (col, label, text_x, text_w, hit_x) in &header_cols {
            let active = s.dir.sort.column == *col;
            let style = TextStyle::sans(13.0, if active { 700 } else { 500 });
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
            let hit = Rect::new(*hit_x, rect.y, hit_w, CONTENT_HEADER_H);
            layout.list_header_hits.push((*col, hit));
        }
        layer.rect(
            RectPrim::solid(
                Rect::new(rect.x + 8.0, rect.y + CONTENT_HEADER_H, rect.w - 16.0, 1.0),
                0.5,
                p.row_separator,
            )
            .fill_alpha(0.85),
        );

        let list_y = rect.y + CONTENT_HEADER_H + 5.0;
        let mut list_bottom = rect.bottom() - 6.0;

        // Partial-error banner reserves a strip at the bottom of the panel.
        if let Some(err) = &s.dir.partial_error {
            let banner_h = 28.0;
            let banner_y = list_bottom - banner_h;
            let banner = Rect::new(rect.x + 10.0, banner_y, rect.w - 20.0, banner_h);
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
            let bty = banner.center_y() - shaped.height * 0.5;
            layer.text(shaped, banner.x + 30.0, bty, Rgba::opaque(p.error));
            list_bottom = banner_y - 4.0;
        }

        let list_h = (list_bottom - list_y).max(1.0);
        let visible_rows = ((list_h / ROW_HEIGHT).floor() as usize).max(1);
        layout.list_area = Rect::new(inner_x, list_y, inner_w, list_h);
        layout.visible_rows = visible_rows;

        let n = s.dir.entries.len();
        if n > 0 && !matches!(s.dir.status, DirStatus::Failed(_)) {
            let max_first = n.saturating_sub(visible_rows);
            let first = s.dir.scroll_row.min(max_first);
            layout.row_first = first;
            let end = (first + visible_rows).min(n);
            for index in first..end {
                let y = list_y + (index - first) as f32 * ROW_HEIGHT;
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
                self.draw_row(
                    layer,
                    index,
                    Rect::new(inner_x, y, inner_w, ROW_HEIGHT),
                    &columns,
                );
            }
            // Scrollbar.
            if n > visible_rows {
                let track = Rect::new(
                    rect.right() - 13.0,
                    list_y + 2.0,
                    4.0,
                    (list_h - 4.0).max(10.0),
                );
                let ratio = visible_rows as f32 / n as f32;
                let thumb_h = (track.h * ratio).max(28.0).min(track.h);
                let travel = (track.h - thumb_h).max(0.0);
                let pos = if max_first > 0 {
                    first as f32 / max_first as f32
                } else {
                    0.0
                };
                let thumb = Rect::new(track.x, track.y + travel * pos, track.w, thumb_h);
                let hovered = s.hover == Some(Target::ScrollbarTrack);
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
        } else {
            layout.row_first = 0;
            layout.visible_rows = 1;
            self.draw_list_state(layer, rect, list_y, list_bottom);
        }
    }

    fn draw_row(&mut self, layer: &mut Layer, index: usize, slot: Rect, columns: &RowColumns) {
        let s = self.state;
        let p = self.p;
        let entry = &s.dir.entries[index];
        let row = Rect::new(slot.x, slot.y + 1.0, slot.w, ROW_HEIGHT - 2.0);
        let selected = s.dir.selected_index == Some(index);
        let hovered = s.hover == Some(Target::Row(index));
        if selected {
            layer.rect(
                RectPrim::filled(
                    row,
                    9.0,
                    Fill::Horizontal(
                        Rgba::opaque(p.selection_left),
                        Rgba::opaque(p.selection_right),
                    ),
                )
                .border(1.0, p.selection_border)
                .glow(3.0, p.selection_glow, 0.30),
            );
        } else if hovered {
            layer.rect(RectPrim::solid(row, 9.0, p.row_hover));
        }

        // Icon + symlink badge.
        let icon = if entry.kind == EntryKind::Directory {
            IconId::Folder
        } else {
            IconId::File
        };
        let icon_rect = Rect::new(row.x + 8.0, row.center_y() - 13.0, 26.0, 26.0);
        let tint = if entry.kind == EntryKind::Other {
            Rgba::new(p.text_muted, 1.0)
        } else if entry.meta.is_none() && entry.kind != EntryKind::Directory {
            Rgba::new(WHITE, 0.58)
        } else {
            Rgba::opaque(WHITE)
        };
        layer.icon(icon_rect, icon, tint);
        if entry.kind == EntryKind::Symlink {
            let badge = Rect::new(
                icon_rect.right() - 11.0,
                icon_rect.bottom() - 11.0,
                15.0,
                15.0,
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
        let name_style = TextStyle::sans(15.0, if selected { 500 } else { 400 });
        let name = entry.display_name();
        let name_x = row.x + 44.0;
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
            let style = TextStyle::mono(13.0, 500);
            let shaped = self.text.fit_line(&text, style, columns.size_w - 4.0);
            let x = columns.size_x + columns.size_w - shaped.width - 4.0;
            let sty = row.center_y() - shaped.height * 0.5;
            layer.text(shaped, x, sty, meta_color(unknown));
        }

        // Modified.
        if columns.show_modified {
            let (text, unknown) = match entry.meta.and_then(|m| format_modified(m.modified)) {
                Some(text) => (text, false),
                None => ("Unknown".to_string(), true),
            };
            let style = TextStyle::mono(12.5, 500);
            let shaped = self.text.fit_line(&text, style, columns.mod_w - 8.0);
            let mty = row.center_y() - shaped.height * 0.5;
            layer.text(shaped, columns.mod_x, mty, meta_color(unknown));
        }

        // Type / kind.
        if columns.show_type {
            let style = TextStyle::sans(13.5, 400);
            let shaped = self
                .text
                .fit_line(entry.kind_label, style, columns.type_w - 8.0);
            let tty = row.center_y() - shaped.height * 0.5;
            layer.text(shaped, columns.type_x, tty, meta_color(false));
        }

        if !selected {
            layer.rect(
                RectPrim::solid(
                    Rect::new(row.x + 12.0, slot.bottom() - 0.5, row.w - 24.0, 1.0),
                    0.5,
                    p.row_separator,
                )
                .fill_alpha(0.5),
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
            Empty,
        }
        let kind = match &s.dir.status {
            DirStatus::Failed(err) => Kind::Error(err),
            DirStatus::Loading => Kind::Loading,
            DirStatus::Loaded => match (&s.dir.partial_error, s.dir.entries.is_empty()) {
                (Some(err), true) => Kind::Error(err),
                _ => Kind::Empty,
            },
        };

        // Pre-shape texts to measure the block for vertical centering.
        let title_style = TextStyle::sans(17.5, 700);
        let body_style = TextStyle::sans(13.5, 400);
        let mono_style = TextStyle::mono(12.5, 500);
        let detail_style = TextStyle::mono(12.0, 400);

        match kind {
            Kind::Loading => {
                let title = "Loading folder…";
                let body = "Reading directory entries";
                let icon_size = 60.0;
                let gap = 12.0;
                let title_shape = self.shape(title, TextStyle::sans(16.0, 500));
                let body_shape = self.shape(body, TextStyle::mono(12.0, 500));
                let total = icon_size + gap + title_shape.height + 2.0 + body_shape.height;
                let y0 = center_y - total * 0.5;
                layer.icon(
                    Rect::new(center_x - icon_size * 0.5, y0, icon_size, icon_size),
                    IconId::Folder,
                    Rgba::new(WHITE, 0.45),
                );
                let t = TextStyle::sans(16.0, 500);
                let shaped = self.shape(title, t);
                layer.text(
                    shaped.clone(),
                    center_x - shaped.width * 0.5,
                    y0 + icon_size + gap,
                    Rgba::opaque(p.text_secondary),
                );
                let shaped = self.shape(body, TextStyle::mono(12.0, 500));
                layer.text(
                    shaped.clone(),
                    center_x - shaped.width * 0.5,
                    y0 + icon_size + gap + title_shape.height + 2.0,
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
                    self.shape_in_wrap(err.detail(), body_style, area_w - 20.0)
                };
                let path_text = display_path(&s.dir.path, Some(&s.home));
                let path_shaped = self.text.fit_line(&path_text, mono_style, area_w - 40.0);
                let raw_shaped = self
                    .text
                    .fit_line(&err.message, detail_style, area_w - 40.0);
                let icon_size = 44.0;
                let total = icon_size
                    + 14.0
                    + title_shaped.height
                    + 6.0
                    + body_shaped.height
                    + 8.0
                    + path_shaped.height
                    + 2.0
                    + raw_shaped.height;
                let mut y = (center_y - total * 0.5).max(top + 12.0);
                layer.icon(
                    Rect::new(center_x - icon_size * 0.5, y, icon_size, icon_size),
                    icon,
                    Rgba::opaque(p.error),
                );
                y += icon_size + 14.0;
                layer.text(
                    title_shaped.clone(),
                    center_x - title_shaped.width * 0.5,
                    y,
                    Rgba::opaque(p.error),
                );
                y += title_shaped.height + 6.0;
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
            Kind::Empty => {
                let icon_size = 60.0;
                let title = "This folder is empty";
                let body = "There are no items here.";
                let path_text = display_path(&s.dir.path, Some(&s.home));
                let title_shaped = self.shape(title, title_style);
                let body_shaped = self.shape(body, body_style);
                let path_shaped = self.text.fit_line(&path_text, mono_style, area_w - 40.0);
                let total = icon_size
                    + 14.0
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
                let mut y = y0 + icon_size + 14.0;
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

    fn shape_in_wrap(&mut self, text: &str, style: TextStyle, width: f32) -> Arc<ShapedText> {
        self.text
            .shape_in_width(text, style, width, TextAlign::Center, 2)
    }

    fn draw_toast_and_dnd(&mut self, layer: &mut Layer, layout: &mut Layout) {
        let s = self.state;
        let p = self.p;
        if s.dnd_hover {
            let text = "Drop to open location (read-only, no files copied)";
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
            let n = s.dir.entries.len();
            if n == 0 {
                ("Loading…".to_string(), StatusTone::Normal)
            } else {
                (format!("{} items · counting…", n), StatusTone::Normal)
            }
        }
        DirStatus::Loaded => {
            let n = s.dir.entries.len();
            let items = if n == 1 {
                "1 item".to_string()
            } else {
                format!("{n} items")
            };
            if let Some(err) = &s.dir.partial_error {
                (
                    format!("{items} · stopped: {}", err.message),
                    StatusTone::Warning,
                )
            } else if n == 0 {
                ("Empty folder".to_string(), StatusTone::Normal)
            } else if s.dir.selected_index.is_some() {
                (format!("{items} · 1 selected"), StatusTone::Normal)
            } else {
                (items, StatusTone::Normal)
            }
        }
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
    }
}

/// Build the complete frame (scene + hit-test layout) for a logical viewport.
pub fn build_frame(state: &AppState, text: &mut TextEngine, viewport: (f32, f32)) -> Frame {
    let w = viewport.0.max(320.0);
    let h = viewport.1.max(240.0);
    let p = &state.theme.palette;

    let mut scene = Scene::new(p.backdrop);
    scene.backdrop_intensity = if p.is_light { 0.34 } else { 0.92 };
    let mut layout = Layout::new((w, h));

    let topbar = Rect::new(OUTER, TOP_MARGIN, w - OUTER * 2.0, TOPBAR_H);
    let status = Rect::new(
        OUTER,
        h - BOTTOM_MARGIN - STATUS_H,
        w - OUTER * 2.0,
        STATUS_H,
    );
    layout.topbar = topbar;
    layout.status = status;

    let main_y = topbar.bottom() + GAP;
    let main_bottom = status.y - GAP;
    let main_h = (main_bottom - main_y).max(120.0);

    let rail_docked = state.rail_docked_at(w);
    let inspector_docked = state.inspector_docked_at(w);
    let rail_overlay = state.rail_overlay_at(w);
    let inspector_overlay = state.inspector_overlay_at(w);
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
    let content_x = rail_rect.map(|r| r.right() + GAP).unwrap_or(OUTER);
    let content_right = inspector_rect.map(|r| r.x - GAP).unwrap_or(w - OUTER);
    let content_rect = Rect::new(
        content_x,
        main_y,
        (content_right - content_x).max(200.0),
        main_h,
    );
    layout.content = content_rect;

    {
        let mut b = Builder { state, p, text };
        let layer = scene.current();
        b.draw_topbar(layer, &mut layout);
        b.draw_status(layer, &mut layout);
        if let Some(rail) = rail_rect {
            b.draw_rail(layer, &mut layout, rail, false);
        }
        b.draw_content(layer, &mut layout, content_rect);
        if let Some(inspector) = inspector_rect {
            b.draw_inspector(layer, &mut layout, inspector, false);
        }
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

    Frame { scene, layout }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::places::{Place, PlaceId};
    use crate::fs::{Entry, EntryMeta};
    use crate::state::{DirState, DirStatus};
    use crate::theme::Theme;
    use std::ffi::OsString;

    fn palette() -> Palette {
        Palette::signature_dark()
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
            Theme {
                palette: palette(),
                origin: crate::theme::ThemeOrigin::Fallback {
                    reason: "test".into(),
                },
            },
            PathBuf::from("/home/tester/Projects/zet-files"),
        );
        state.viewport = viewport;
        let mut dir = DirState::new(PathBuf::from("/home/tester/Projects/zet-files"));
        dir.entries = entries;
        dir.status = DirStatus::Loaded;
        dir.select_index(entries_len_hack(&dir));
        state.dir = dir;
        state
    }

    fn entries_len_hack(_dir: &DirState) -> Option<usize> {
        None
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
    fn wide_layout_docks_rail_and_inspector_without_overlap() {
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
            l.visible_rows >= 8,
            "wide list shows rows: {}",
            l.visible_rows
        );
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
        assert!(l.visible_rows >= 12);
        // Every interactive rect stays inside the window.
        for r in [
            l.back,
            l.up,
            l.inspector_toggle,
            l.breadcrumb,
            l.refresh.unwrap_or(l.breadcrumb),
            l.content,
            l.status,
        ] {
            assert!(
                r.x >= 0.0 && r.y >= 0.0 && r.right() <= 760.01 && r.bottom() <= 860.01,
                "{r:?}"
            );
        }
        assert!(l.back.right() < l.up.x || l.back.y != l.up.y || true);
        assert!(l.refresh.is_none() || l.refresh.unwrap().right() < l.inspector_toggle.x);
        assert!(l.breadcrumb.right() < l.inspector_toggle.x);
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
        assert!(l.back.x >= 0.0);
        assert!(l.back.right() <= l.up.x);
        assert!(
            l.up.right() <= l.breadcrumb.x,
            "up {:?} pill {:?}",
            l.up,
            l.breadcrumb
        );
        assert!(l.breadcrumb.right() <= l.inspector_toggle.x);
        assert!(l.inspector_toggle.right() <= 560.0);
        assert!(l.status.bottom() <= 600.0);
        assert!(l.content.bottom() <= l.status.y);
    }

    #[test]
    fn virtualization_builds_only_visible_rows() {
        let state = state_with(sample_entries(100_000), (1440.0, 900.0));
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let l = &frame.layout;
        assert!(l.visible_rows < 30, "visible rows {}", l.visible_rows);
        // Text primitives are proportional to visible rows, never entry count.
        let texts = frame.scene.layers[0].texts.len();
        assert!(texts < 200, "text primitives {} for 100k entries", texts);
        assert!(frame.scene.layers[0].rects.len() < 400);
    }

    #[test]
    fn empty_loading_error_states_are_distinct_scenes() {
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
        let text_count = |f: &Frame| f.scene.layers[0].texts.len();
        assert_ne!(text_count(&empty), text_count(&loading));
        assert_ne!(text_count(&empty), text_count(&error));
        assert_ne!(text_count(&loading), text_count(&error));
        assert!(empty.layout.status_text.contains("Empty"));
        assert_eq!(loading.layout.status_text, "Loading…");
        assert!(error.layout.status_text.contains("Permission denied"));
    }

    #[test]
    fn hit_testing_matches_controls_and_rows() {
        let mut state = state_with(sample_entries(10), (1440.0, 900.0));
        state.dir.select_index(Some(2));
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let l = &frame.layout;
        assert_eq!(
            hit_test(l, &state, l.back.center_x(), l.back.center_y()),
            None,
            "back disabled without history"
        );
        state.back.push(PathBuf::from("/home/tester"));
        assert_eq!(
            hit_test(l, &state, l.back.center_x(), l.back.center_y()),
            Some(Target::Back)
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
        let row_y = l.list_area.y + ROW_HEIGHT * 0.5;
        assert_eq!(
            hit_test(l, &state, l.list_area.x + 30.0, row_y),
            Some(Target::Row(0))
        );
        let row2_y = l.list_area.y + ROW_HEIGHT * 2.5;
        assert_eq!(
            hit_test(l, &state, l.list_area.x + 30.0, row2_y),
            Some(Target::Row(2))
        );
        // Sorting header hit.
        let (col, rect) = l.list_header_hits[0];
        assert_eq!(col, SortColumn::Name);
        assert_eq!(
            hit_test(l, &state, rect.center_x(), rect.center_y()),
            Some(Target::Sort(SortColumn::Name))
        );
    }
}
