//! Accessibility through AccessKit's Unix AT-SPI adapter.
//!
//! The accessibility tree mirrors the visible Signature shell: navigation
//! buttons, breadcrumbs, places rail, the virtualized visible rows of the file
//! list, inspector metadata and the status bar. Nodes carry roles, names,
//! bounds, selection/focus state and a Click action that the event loop maps
//! back to the same commands used by mouse and keyboard input.

use std::sync::{Arc, Mutex};

use accesskit::{
    Action, ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, Node, NodeId,
    Rect as AkRect, Role, TreeId, TreeInfo, TreeUpdate,
};
use accesskit_unix::Adapter;
use winit::event_loop::EventLoopProxy;

use crate::fs::{
    Entry, EntryKind, display_path, format_modified, format_permissions, format_size_detail,
};
use crate::state::{AppState, DirStatus, FocusRegion, ROW_HEIGHT, active_place_index};
use crate::ui::Layout;

pub const ROOT: NodeId = NodeId(1);
pub const TOPBAR: NodeId = NodeId(2);
pub const BACK: NodeId = NodeId(3);
pub const UP: NodeId = NodeId(4);
pub const REFRESH: NodeId = NodeId(5);
pub const RAIL_TOGGLE: NodeId = NodeId(6);
pub const INSPECTOR_TOGGLE: NodeId = NodeId(7);
pub const CRUMB_BASE: u64 = 100;
pub const RAIL: NodeId = NodeId(200);
pub const RAIL_COLLAPSE: NodeId = NodeId(201);
pub const RAIL_ITEM_BASE: u64 = 1000;
pub const LIST: NodeId = NodeId(300);
pub const LIST_STATE: NodeId = NodeId(301);
pub const LIST_ITEM_BASE: u64 = 10_000;
pub const INSPECTOR: NodeId = NodeId(400);
pub const INSPECTOR_COLLAPSE: NodeId = NodeId(401);
pub const INSPECTOR_LABEL_BASE: u64 = 410;
pub const STATUS: NodeId = NodeId(500);
pub const TOAST: NodeId = NodeId(510);

pub fn crumb_node(index: usize) -> NodeId {
    NodeId(CRUMB_BASE + index as u64)
}

pub fn rail_item_node(index: usize) -> NodeId {
    NodeId(RAIL_ITEM_BASE + index as u64)
}

pub fn row_node(index: usize) -> NodeId {
    NodeId(LIST_ITEM_BASE + index as u64)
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

    // ---- Window root ----
    let mut root_children: Vec<NodeId> = vec![TOPBAR];
    if layout.rail.is_some() {
        root_children.push(RAIL);
    }
    root_children.push(LIST);
    if layout.inspector.is_some() {
        root_children.push(INSPECTOR);
    }
    root_children.push(STATUS);
    if state.transient.is_some() {
        root_children.push(TOAST);
    }
    let mut root = Node::new(Role::Window);
    root.set_label(format!("ZET Files — {folder}"));
    root.set_description(display_path(&state.dir.path, Some(&state.home)));
    root.set_bounds(window_bounds);
    root.set_children(root_children);
    nodes.push((ROOT, root));

    // ---- Top bar ----
    let mut top_children = Vec::new();
    let mut button =
        |id: NodeId, label: &str, rect: crate::scene::Rect, enabled: bool, action: bool| {
            let mut node = Node::new(Role::Button);
            node.set_label(label);
            node.set_bounds(scaled(rect, scale));
            if enabled && action {
                node.add_action(Action::Click);
            }
            if !enabled {
                node.set_disabled();
            }
            nodes.push((id, node));
            top_children.push(id);
        };
    button(BACK, "Back", layout.back, !state.back.is_empty(), true);
    button(UP, "Up", layout.up, state.dir.path.parent().is_some(), true);
    if let Some(rect) = layout.refresh {
        button(REFRESH, "Refresh folder and theme", rect, true, true);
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
        nodes.push((crumb_node(index), node));
        top_children.push(crumb_node(index));
    }
    let mut topbar = Node::new(Role::Toolbar);
    topbar.set_label("Navigation");
    topbar.set_bounds(scaled(layout.topbar, scale));
    topbar.set_children(top_children);
    nodes.push((TOPBAR, topbar));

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
            node.set_label(format!(
                "{}: {}",
                place.label,
                display_path(&place.path, Some(&state.home))
            ));
            node.set_description(if active {
                format!(
                    "Current folder. {}",
                    display_path(&place.path, Some(&state.home))
                )
            } else {
                display_path(&place.path, Some(&state.home))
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
        let mut rail = Node::new(Role::Navigation);
        rail.set_label("Places");
        rail.set_bounds(scaled(rail_rect, scale));
        rail.set_children(rail_children);
        nodes.push((RAIL, rail));
    }

    // ---- File list ----
    let list_rect = layout.list_area;
    let mut list = Node::new(Role::ListBox);
    let n = state.dir.entries.len();
    let list_label = format!(
        "Files in {} — {}",
        display_path(&state.dir.path, Some(&state.home)),
        if n == 1 {
            "1 item".to_string()
        } else {
            format!("{n} items")
        }
    );
    list.set_label(list_label);
    list.set_bounds(scaled(list_rect, scale));
    let mut list_children = Vec::new();
    let failed = matches!(state.dir.status, DirStatus::Failed(_));
    if n > 0 && !failed {
        let first = layout.row_first.min(n);
        let end = (first + layout.visible_rows).min(n);
        for index in first..end {
            let entry = &state.dir.entries[index];
            let mut item = Node::new(Role::ListItem);
            item.set_label(entry.display_name());
            item.set_description(entry_summary(entry));
            if state.dir.selected_index == Some(index) {
                item.set_selected(true);
            }
            item.add_action(Action::Click);
            let y = layout.list_area.y + (index - first) as f32 * ROW_HEIGHT;
            let rect =
                crate::scene::Rect::new(layout.list_area.x, y, layout.content.w - 24.0, ROW_HEIGHT);
            item.set_bounds(scaled(rect, scale));
            nodes.push((row_node(index), item));
            list_children.push(row_node(index));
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
                layout.content.h - 50.0,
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

    // ---- Focus ----
    let focus = match state.focus {
        FocusRegion::Rail if layout.rail.is_some() => {
            let cursor = state.rail_cursor.min(state.places.len().saturating_sub(1));
            rail_item_node(cursor)
        }
        _ => {
            if let Some(index) = state.dir.selected_index {
                let first = layout.row_first;
                if index >= first
                    && index < first + layout.visible_rows
                    && state.dir.entries.get(index).is_some()
                {
                    row_node(index)
                } else {
                    LIST
                }
            } else {
                LIST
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
                    let n = state.dir.entries.len();
                    if n == 1 {
                        "Items: 1 item".to_string()
                    } else {
                        format!("Items: {n} items")
                    }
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
    use crate::fs::{Entry, EntryMeta};
    use crate::state::AppState;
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
        state.dir.entries = vec![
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
        ];
        state.dir.status = DirStatus::Loaded;
        state.dir.select_index(Some(0));
        state
    }

    #[test]
    fn tree_exposes_roles_names_selection_and_focus() {
        let state = test_state();
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let update = build_tree_update(&state, &frame.layout);
        assert_eq!(update.focus, row_node(0), "selected row holds focus");
        let find = |id: NodeId| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
        let root = find(ROOT).expect("root");
        assert_eq!(root.role(), Role::Window);
        assert!(root.label().unwrap_or("").starts_with("ZET Files"));
        let list = find(LIST).expect("list");
        assert_eq!(list.role(), Role::ListBox);
        assert!(list.label().unwrap_or("").contains("2 items"));
        let row = find(row_node(0)).expect("row 0");
        assert_eq!(row.role(), Role::ListItem);
        assert_eq!(row.label(), Some("alpha.txt"));
        assert_eq!(row.is_selected(), Some(true));
        let doc = find(row_node(1)).expect("row 1");
        assert_eq!(doc.label(), Some("docs"));
        assert_ne!(doc.is_selected(), Some(true));
        assert!(doc.supports_action(Action::Click));
        let back = find(BACK).expect("back");
        assert!(back.is_disabled(), "back disabled without history");
        assert_eq!(back.role(), Role::Button);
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
        state.dir.selected = None;
        state.dir.selected_index = None;
        state.focus = FocusRegion::Rail;
        state.rail_cursor = 1;
        let mut text = TextEngine::new();
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let update = build_tree_update(&state, &frame.layout);
        assert_eq!(update.focus, rail_item_node(1));
        let find = |id: NodeId| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
        assert!(!find(BACK).unwrap().is_disabled());
        let rail = find(RAIL).expect("rail");
        assert_eq!(rail.role(), Role::Navigation);
        assert_eq!(find(rail_item_node(1)).unwrap().is_selected(), Some(true));
        assert_eq!(
            find(LIST).unwrap().label(),
            Some("Files in ~/Documents — 2 items")
        );
        // No row is selected now.
        assert_ne!(find(row_node(0)).unwrap().is_selected(), Some(true));
    }

    #[test]
    fn error_state_is_exposed_not_as_empty() {
        let mut state = test_state();
        state.dir.entries.clear();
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
}
