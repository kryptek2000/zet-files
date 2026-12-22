//! Persistent session restore in the app's XDG configuration directory
//! (`session.json`). All paths and raw selection names are encoded as hex so
//! non-UTF-8 identities survive exactly. Corrupt or missing sessions fall back
//! to a clean start; missing/unavailable tab paths are kept as honest error
//! states rather than crashing startup.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fs::SortColumn;
use crate::ops::{decode_name, decode_path, encode_name, encode_path};
use crate::prefs;
use crate::state::{AppState, PaneSide, TabState, ViewMode, is_trash_path};

pub const FILE_NAME: &str = "session.json";
pub const MAX_TABS: usize = 32;
pub const MAX_CLOSED_TABS: usize = 16;
pub const MAX_RECENT: usize = 20;
pub const MAX_HISTORY: usize = 256;
pub const MAX_SELECTION: usize = 4096;
pub const MAX_SEARCH_QUERY_CHARS: usize = 256;

#[derive(Debug, Clone, PartialEq)]
pub struct CommanderSnapshot {
    pub enabled: bool,
    pub active: PaneSide,
    pub ratio: f32,
    pub left: TabState,
    pub right: TabState,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SessionSnapshot {
    pub tabs: Vec<TabState>,
    pub active: usize,
    pub closed: Vec<TabState>,
    pub recent: Vec<PathBuf>,
    pub commander: Option<CommanderSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredTab {
    path: String,
    #[serde(default)]
    back: Vec<String>,
    #[serde(default)]
    forward: Vec<String>,
    #[serde(default)]
    view: String,
    #[serde(default)]
    show_hidden: bool,
    #[serde(default)]
    sort_column: String,
    #[serde(default)]
    sort_descending: bool,
    #[serde(default)]
    selection: Vec<String>,
    #[serde(default)]
    primary: Option<String>,
    #[serde(default)]
    anchor: Option<String>,
    #[serde(default)]
    scroll_row: usize,
    #[serde(default)]
    search_query: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct StoredSession {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    active: usize,
    #[serde(default)]
    tabs: Vec<StoredTab>,
    #[serde(default)]
    closed: Vec<StoredTab>,
    #[serde(default)]
    recent: Vec<String>,
    #[serde(default)]
    commander: Option<StoredCommander>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredCommander {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    active_left: bool,
    #[serde(default = "default_commander_ratio")]
    ratio: f32,
    left: StoredTab,
    right: StoredTab,
}

fn default_commander_ratio() -> f32 {
    0.5
}

fn sort_column_name(column: SortColumn) -> &'static str {
    match column {
        SortColumn::Name => "name",
        SortColumn::Size => "size",
        SortColumn::Modified => "modified",
        SortColumn::Type => "type",
    }
}

fn parse_sort_column(text: &str) -> SortColumn {
    match text {
        "size" => SortColumn::Size,
        "modified" => SortColumn::Modified,
        "type" => SortColumn::Type,
        _ => SortColumn::Name,
    }
}

fn valid_location(path: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    if is_trash_path(path) {
        return true;
    }
    use std::os::unix::ffi::OsStrExt;
    let bytes = path.as_os_str().as_bytes();
    path.is_absolute() && !bytes.contains(&0)
}

fn decode_location(hex: &str) -> Option<PathBuf> {
    let path = decode_path(hex).ok()?;
    valid_location(&path).then_some(path)
}

impl StoredTab {
    fn from_tab(tab: &TabState) -> Self {
        let mut selection: Vec<String> = tab.selection.iter().map(|n| encode_name(n)).collect();
        selection.sort();
        selection.truncate(MAX_SELECTION);
        Self {
            path: encode_path(&tab.path),
            back: tab
                .back
                .iter()
                .rev()
                .take(MAX_HISTORY)
                .rev()
                .map(|p| encode_path(p))
                .collect(),
            forward: tab
                .forward
                .iter()
                .rev()
                .take(MAX_HISTORY)
                .rev()
                .map(|p| encode_path(p))
                .collect(),
            view: tab.view.as_str().to_string(),
            show_hidden: tab.show_hidden,
            sort_column: sort_column_name(tab.sort.column).to_string(),
            sort_descending: tab.sort.descending,
            selection,
            primary: tab.primary.as_ref().map(|n| encode_name(n)),
            anchor: tab.anchor.as_ref().map(|n| encode_name(n)),
            scroll_row: tab.scroll_row.min(1_000_000),
            search_query: tab
                .search_query
                .chars()
                .filter(|c| !c.is_control())
                .take(MAX_SEARCH_QUERY_CHARS)
                .collect(),
        }
    }

    fn into_tab(self) -> Option<TabState> {
        let path = decode_location(&self.path)?;
        let back = self
            .back
            .iter()
            .filter_map(|p| decode_location(p))
            .take(MAX_HISTORY)
            .collect();
        let forward = self
            .forward
            .iter()
            .filter_map(|p| decode_location(p))
            .take(MAX_HISTORY)
            .collect();
        let mut selection = std::collections::HashSet::new();
        for raw in self.selection.iter().take(MAX_SELECTION) {
            if let Ok(name) = decode_name(raw) {
                selection.insert(name);
            }
        }
        let primary = self
            .primary
            .as_deref()
            .and_then(|n| decode_name(n).ok())
            .filter(|n| selection.contains(n));
        let anchor = self
            .anchor
            .as_deref()
            .and_then(|n| decode_name(n).ok())
            .filter(|n| selection.contains(n));
        let search_query: String = self
            .search_query
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_SEARCH_QUERY_CHARS)
            .collect();
        Some(TabState {
            path,
            back,
            forward,
            view: ViewMode::parse(&self.view).unwrap_or(ViewMode::List),
            show_hidden: self.show_hidden,
            sort: crate::fs::SortSpec {
                column: parse_sort_column(&self.sort_column),
                descending: self.sort_descending,
            },
            selection,
            primary,
            anchor,
            scroll_row: self.scroll_row.min(1_000_000),
            search_query,
        })
    }
}

impl SessionSnapshot {
    fn to_stored(&self) -> StoredSession {
        StoredSession {
            version: 1,
            active: self.active,
            tabs: self.tabs.iter().map(StoredTab::from_tab).collect(),
            closed: self.closed.iter().map(StoredTab::from_tab).collect(),
            recent: self
                .recent
                .iter()
                .filter(|p| valid_location(p) && !is_trash_path(p))
                .take(MAX_RECENT)
                .map(|p| encode_path(p))
                .collect(),
            commander: self.commander.as_ref().map(|c| StoredCommander {
                enabled: c.enabled,
                active_left: c.active == PaneSide::Left,
                ratio: c.ratio.clamp(0.28, 0.72),
                left: StoredTab::from_tab(&c.left),
                right: StoredTab::from_tab(&c.right),
            }),
        }
    }

    fn from_stored(stored: StoredSession) -> Option<Self> {
        let mut tabs: Vec<TabState> = stored
            .tabs
            .into_iter()
            .filter_map(StoredTab::into_tab)
            .take(MAX_TABS)
            .collect();
        if tabs.is_empty() {
            return None;
        }
        let active = stored.active.min(tabs.len().saturating_sub(1));
        let closed: Vec<TabState> = stored
            .closed
            .into_iter()
            .filter_map(StoredTab::into_tab)
            .take(MAX_CLOSED_TABS)
            .collect();
        let recent: Vec<PathBuf> = stored
            .recent
            .iter()
            .filter_map(|p| decode_location(p))
            .filter(|p| !is_trash_path(p))
            .take(MAX_RECENT)
            .collect();
        // Keep only valid unique explicit state; tabs themselves may point at
        // missing locations and will show the honest scan error state.
        tabs.shrink_to_fit();
        let commander = stored.commander.and_then(|c| {
            let left = c.left.into_tab()?;
            let right = c.right.into_tab()?;
            Some(CommanderSnapshot {
                enabled: c.enabled,
                active: if c.active_left {
                    PaneSide::Left
                } else {
                    PaneSide::Right
                },
                ratio: if c.ratio.is_finite() {
                    c.ratio.clamp(0.28, 0.72)
                } else {
                    0.5
                },
                left,
                right,
            })
        });
        Some(Self {
            tabs,
            active,
            closed,
            recent,
            commander,
        })
    }
}

pub fn session_path() -> PathBuf {
    prefs::config_dir().join(FILE_NAME)
}

pub fn load_from(path: &Path) -> Option<SessionSnapshot> {
    let text = fs::read_to_string(path).ok()?;
    let stored: StoredSession = serde_json::from_str(&text).ok()?;
    SessionSnapshot::from_stored(stored)
}

pub fn load() -> Option<SessionSnapshot> {
    load_from(&session_path())
}

pub fn save_to(path: &Path, snapshot: &SessionSnapshot) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let stored = snapshot.to_stored();
    let text = serde_json::to_string_pretty(&stored)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    fs::write(&tmp, text)?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = fs::remove_file(&tmp);
            Err(err)
        }
    }
}

pub fn snapshot_from_state(state: &mut AppState) -> SessionSnapshot {
    let (tabs, active, closed) = state.session_tabs();
    let commander = if state.commander.initialized {
        let (left, right) = state.commander_tabs();
        Some(CommanderSnapshot {
            enabled: state.commander.enabled,
            active: state.commander.active,
            ratio: state.commander.ratio,
            left,
            right,
        })
    } else {
        None
    };
    SessionSnapshot {
        tabs,
        active,
        closed,
        recent: state.recent.iter().take(MAX_RECENT).cloned().collect(),
        commander,
    }
}

/// Restore persisted Commander layout/pane snapshot after tabs restore. The
/// canonical active pane remains the loaded active tab; the opposite pane is
/// installed as the inactive pane with pending selection/scroll state.
pub fn apply_commander_snapshot(state: &mut AppState, snapshot: CommanderSnapshot) {
    if !matches!(snapshot.active, PaneSide::Left | PaneSide::Right) {
        return;
    }
    state.commander.enabled = snapshot.enabled;
    state.commander.active = snapshot.active;
    state.set_commander_ratio(snapshot.ratio);
    let inactive_tab = match snapshot.active {
        PaneSide::Left => snapshot.right,
        PaneSide::Right => snapshot.left,
    };
    let generation = state.next_generation();
    state.commander.inactive = AppState::pane_from_tab(inactive_tab, generation);
    state.commander.inactive.dir.show_hidden = state.commander.inactive.show_hidden;
    state.commander.initialized = true;
}

pub fn save_state_to(state: &mut AppState, path: &Path) -> io::Result<()> {
    let snapshot = snapshot_from_state(state);
    save_to(path, &snapshot)
}

pub fn save_state(state: &mut AppState) -> io::Result<()> {
    save_state_to(state, &session_path())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn session_round_trip_preserves_tabs_history_and_raw_names() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("session.json");
        let raw = PathBuf::from(OsString::from_vec(b"/tmp/raw\xffdir".to_vec()));
        let raw_name = OsString::from_vec(b"sel\xffname".to_vec());
        let mut tab = TabState::new(raw.clone());
        tab.back = vec![PathBuf::from("/tmp"), raw.clone()];
        tab.forward = vec![PathBuf::from("/tmp/next")];
        tab.view = ViewMode::Grid;
        tab.show_hidden = true;
        tab.sort = crate::fs::SortSpec {
            column: SortColumn::Modified,
            descending: true,
        };
        tab.selection = HashSet::from([raw_name.clone(), OsString::from("plain")]);
        tab.primary = Some(raw_name.clone());
        tab.anchor = Some(OsString::from("plain"));
        tab.scroll_row = 42;
        tab.search_query = "report".into();
        let second = TabState::new(PathBuf::from("/tmp"));
        let snapshot = SessionSnapshot {
            tabs: vec![tab.clone(), second],
            active: 0,
            closed: vec![TabState::new(PathBuf::from("/tmp/closed"))],
            recent: vec![raw.clone(), PathBuf::from("/tmp/other")],
            commander: None,
        };
        save_to(&file, &snapshot).unwrap();
        let loaded = load_from(&file).unwrap();
        assert_eq!(loaded.tabs.len(), 2);
        assert_eq!(loaded.active, 0);
        assert_eq!(loaded.closed.len(), 1);
        assert_eq!(loaded.tabs[0].path, raw);
        assert_eq!(loaded.tabs[0].selection, tab.selection);
        assert_eq!(loaded.tabs[0].primary, Some(raw_name));
        assert_eq!(loaded.tabs[0].anchor, Some(OsString::from("plain")));
        assert_eq!(loaded.tabs[0].scroll_row, 42);
        assert_eq!(loaded.tabs[0].view, ViewMode::Grid);
        assert!(loaded.tabs[0].show_hidden);
        assert_eq!(loaded.tabs[0].sort, tab.sort);
        assert_eq!(loaded.tabs[0].back, tab.back);
        assert_eq!(loaded.tabs[0].forward, tab.forward);
        assert_eq!(loaded.tabs[0].search_query, "report");
        assert_eq!(loaded.recent, snapshot.recent);
    }

    #[test]
    fn missing_or_corrupt_session_and_missing_tab_locations_are_safe() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("session.json");
        assert!(load_from(&file).is_none());
        fs::write(&file, "not json").unwrap();
        assert!(load_from(&file).is_none());
        // Missing absolute tab location is retained for an honest error state.
        let snapshot = SessionSnapshot {
            tabs: vec![TabState::new(PathBuf::from(
                "/tmp/zf03-definitely-missing-dir",
            ))],
            active: 9,
            closed: Vec::new(),
            recent: vec![PathBuf::from("relative"), PathBuf::from("/tmp/valid")],
            commander: None,
        };
        save_to(&file, &snapshot).unwrap();
        let loaded = load_from(&file).unwrap();
        assert_eq!(loaded.active, 0, "active index clamped");
        assert_eq!(
            loaded.tabs[0].path,
            PathBuf::from("/tmp/zf03-definitely-missing-dir")
        );
        assert_eq!(loaded.recent, vec![PathBuf::from("/tmp/valid")]);
        // Invalid hex/path entries are skipped instead of failing startup.
        fs::write(
            &file,
            r#"{"version":1,"active":0,"tabs":[{"path":"2f746d70"},{"path":"zz"},{"path":"72656c"}],"recent":["zz","2f746d70"]}"#,
        )
        .unwrap();
        let loaded = load_from(&file).unwrap();
        assert_eq!(loaded.tabs.len(), 1);
        assert_eq!(loaded.tabs[0].path, PathBuf::from("/tmp"));
        assert_eq!(loaded.recent, vec![PathBuf::from("/tmp")]);
    }

    #[test]
    fn state_restore_reactivates_tab_and_preserves_missing_location_honestly() {
        let theme = crate::theme::Theme {
            palette: crate::theme::Palette::signature_dark(),
            origin: crate::theme::ThemeOrigin::Fallback {
                reason: "test".into(),
            },
        };
        let mut state = AppState::new(
            PathBuf::from("/home/t"),
            Vec::new(),
            theme,
            PathBuf::from("/home/t"),
        );
        let missing = PathBuf::from("/tmp/zf03-missing-tab-location");
        let mut tab = TabState::new(missing.clone());
        tab.view = ViewMode::Grid;
        tab.show_hidden = true;
        tab.sort = crate::fs::SortSpec {
            column: SortColumn::Type,
            descending: true,
        };
        tab.selection = HashSet::from([OsString::from("remembered.txt")]);
        tab.primary = Some(OsString::from("remembered.txt"));
        tab.scroll_row = 13;
        tab.search_query = "remembered".into();
        tab.back = vec![PathBuf::from("/home/t")];
        state.restore_session_tabs(
            vec![TabState::new(PathBuf::from("/home/t")), tab],
            1,
            vec![],
            vec![missing.clone()],
        );
        assert_eq!(state.active_tab, 1);
        assert_eq!(
            state.dir.path, missing,
            "missing location kept for honest error state"
        );
        assert!(state.dir.generation > 0);
        assert_eq!(state.view, ViewMode::Grid);
        assert!(state.show_hidden);
        assert_eq!(state.search_query, "remembered");
        assert_eq!(state.back, vec![PathBuf::from("/home/t")]);
        assert_eq!(state.dir.pending_scroll_row, Some(13));
        assert!(state.dir.pending_selection.is_some());
        assert_eq!(state.recent, vec![missing]);
    }

    #[test]
    fn state_tabs_support_open_switch_duplicate_close_reopen_and_recent() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let docs = tmp.path().join("docs");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&docs).unwrap();
        let theme = crate::theme::Theme {
            palette: crate::theme::Palette::signature_dark(),
            origin: crate::theme::ThemeOrigin::Fallback {
                reason: "test".into(),
            },
        };
        let mut state = AppState::new(home.clone(), Vec::new(), theme, home.clone());
        state.dir.select_single(None);
        state.record_recent(&home);
        // Open a second tab at docs, change view/selection.
        let path = state.open_tab(docs.clone(), false);
        assert_eq!(path, docs);
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(state.active_tab, 1);
        state.view = ViewMode::Grid;
        state.show_hidden = true;
        state.dir.sort = crate::fs::SortSpec {
            column: SortColumn::Size,
            descending: true,
        };
        state.search_query = "abc".into();
        state.capture_active_tab();
        state.dir.append_entries(vec![crate::fs::Entry {
            name: OsString::from("x.txt"),
            kind: crate::fs::EntryKind::File,
            meta: Some(crate::fs::EntryMeta {
                len: 1,
                modified: None,
                mode: 0o644,
            }),
            kind_label: "Text document",
            link_target: None,
        }]);
        state.dir.scroll_row = 7;
        state.dir.select_single(Some(0));
        // Switch back to home: docs tab retains independent view/search/selection.
        let switched = state.switch_tab(0).unwrap();
        assert_eq!(switched, home);
        assert_eq!(state.view, ViewMode::List);
        assert!(!state.show_hidden);
        assert_eq!(state.search_query, "");
        assert_eq!(state.tabs[1].view, ViewMode::Grid);
        assert_eq!(state.tabs[1].search_query, "abc");
        assert_eq!(state.tabs[1].selection.len(), 1);
        // Duplicate active (home) and then reopen closed.
        let dup = state.open_tab(PathBuf::new(), true);
        assert_eq!(dup, home);
        assert_eq!(state.tabs.len(), 3);
        let closed = state.close_tab(2);
        assert!(closed.is_some());
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(state.closed_tabs.len(), 1);
        let reopened = state.reopen_closed_tab().unwrap();
        assert_eq!(reopened, home);
        assert_eq!(state.tabs.len(), 3);
        assert_eq!(state.active_tab, 2);
        // Closing inactive tab keeps current dir and returns None.
        let current_path = state.dir.path.clone();
        assert!(state.close_tab(0).is_none());
        assert_eq!(state.dir.path, current_path);
        assert_eq!(state.tabs.len(), 2);
        // Last tab close refused.
        assert!(state.can_close_tab());
        state.close_tab(state.active_tab);
        assert!(!state.can_close_tab());
        assert!(state.close_tab(0).is_none());
        assert!(state.recent.contains(&docs));
    }
}
