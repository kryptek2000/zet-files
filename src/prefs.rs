//! Application-owned preferences (`$XDG_CONFIG_HOME/zet-files/config.toml`).
//!
//! Only ZET Files UI preferences are stored here — never Omarchy/Hyprland
//! configuration, bookmarks, history or filesystem data. Values are parsed
//! permissively with defaults for missing/invalid keys, and saves are atomic
//! (temp file + rename) inside the app's own config directory.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::fs::SortColumn;
use crate::state::ViewMode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preferences {
    pub view: ViewMode,
    pub show_hidden: bool,
    pub sort_column: SortColumn,
    pub sort_descending: bool,
    pub rail_docked: bool,
    pub inspector_docked: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            view: ViewMode::List,
            show_hidden: false,
            sort_column: SortColumn::Name,
            sort_descending: false,
            rail_docked: true,
            inspector_docked: true,
        }
    }
}

pub const FILE_NAME: &str = "config.toml";

/// Resolve the config file. `ZET_FILES_CONFIG_DIR` is a read-only diagnostic
/// override (used by capture/probe tooling so test sessions never touch the
/// owner's preferences); otherwise XDG config home + `zet-files/config.toml`.
pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("ZET_FILES_CONFIG_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::theme::home_dir().join(".config"));
    base.join("zet-files")
}

pub fn config_path() -> PathBuf {
    config_dir().join(FILE_NAME)
}

fn sort_column_name(column: SortColumn) -> &'static str {
    match column {
        SortColumn::Name => "name",
        SortColumn::Size => "size",
        SortColumn::Modified => "modified",
        SortColumn::Type => "type",
    }
}

fn parse_sort_column(text: &str) -> Option<SortColumn> {
    match text {
        "name" => Some(SortColumn::Name),
        "size" => Some(SortColumn::Size),
        "modified" => Some(SortColumn::Modified),
        "type" => Some(SortColumn::Type),
        _ => None,
    }
}

fn parse_bool(text: &str) -> Option<bool> {
    match text {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Parse preferences text; unknown keys and malformed values are ignored in
/// favor of defaults so a hand-edited or older file never breaks startup.
pub fn parse(text: &str) -> Preferences {
    let mut prefs = Preferences::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, raw)) = line.split_once('=') else {
            continue;
        };
        let raw = raw.split('#').next().unwrap_or("").trim();
        let value = raw.trim_matches('"').trim_matches('\'');
        match key.trim() {
            "view" => {
                if let Some(view) = ViewMode::parse(value) {
                    prefs.view = view;
                }
            }
            "show_hidden" => {
                if let Some(value) = parse_bool(value) {
                    prefs.show_hidden = value;
                }
            }
            "sort_column" => {
                if let Some(column) = parse_sort_column(value) {
                    prefs.sort_column = column;
                }
            }
            "sort_descending" => {
                if let Some(value) = parse_bool(value) {
                    prefs.sort_descending = value;
                }
            }
            "rail_docked" => {
                if let Some(value) = parse_bool(value) {
                    prefs.rail_docked = value;
                }
            }
            "inspector_docked" => {
                if let Some(value) = parse_bool(value) {
                    prefs.inspector_docked = value;
                }
            }
            _ => {}
        }
    }
    prefs
}

pub fn render(prefs: &Preferences) -> String {
    format!(
        "# ZET Files application preferences (application-owned; safe to delete).\n\
         # Environment overrides: ZET_FILES_CONFIG_DIR, ZET_FILES_THEME_DIR (read-only).\n\
         view = \"{}\"\n\
         show_hidden = {}\n\
         sort_column = \"{}\"\n\
         sort_descending = {}\n\
         rail_docked = {}\n\
         inspector_docked = {}\n",
        prefs.view.as_str(),
        prefs.show_hidden,
        sort_column_name(prefs.sort_column),
        prefs.sort_descending,
        prefs.rail_docked,
        prefs.inspector_docked
    )
}

/// Load preferences from `path`. A missing or unreadable file yields defaults.
pub fn load_from(path: &Path) -> Preferences {
    match fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(_) => Preferences::default(),
    }
}

/// Atomically save preferences to `path` (create parent dirs, write sibling
/// temp file, rename over destination).
pub fn save_to(path: &Path, prefs: &Preferences) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("toml.tmp-{}", std::process::id()));
    fs::write(&tmp, render(prefs))?;
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = fs::remove_file(&tmp);
            Err(err)
        }
    }
}

/// Load the active application preferences (never fails; defaults on error).
pub fn load() -> Preferences {
    load_from(&config_path())
}

/// Persist preferences to the active application config file.
pub fn save(prefs: &Preferences) -> io::Result<()> {
    save_to(&config_path(), prefs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_stable_and_documented() {
        let prefs = Preferences::default();
        assert_eq!(prefs.view, ViewMode::List);
        assert!(!prefs.show_hidden);
        assert_eq!(prefs.sort_column, SortColumn::Name);
        assert!(!prefs.sort_descending);
        assert!(prefs.rail_docked);
        assert!(prefs.inspector_docked);
        assert_eq!(parse(""), prefs);
        assert_eq!(parse("# only comments\n\n"), prefs);
    }

    #[test]
    fn render_parse_round_trip() {
        let prefs = Preferences {
            view: ViewMode::Grid,
            show_hidden: true,
            sort_column: SortColumn::Modified,
            sort_descending: true,
            rail_docked: false,
            inspector_docked: false,
        };
        let text = render(&prefs);
        assert_eq!(parse(&text), prefs);
        // Quoted/bare/comment-spaced values all parse.
        let manual = "view='grid' # grid\nshow_hidden = true\nsort_column = \"type\"\nsort_descending=false\nrail_docked = true\ninspector_docked = false\n";
        let parsed = parse(manual);
        assert_eq!(parsed.view, ViewMode::Grid);
        assert!(parsed.show_hidden);
        assert_eq!(parsed.sort_column, SortColumn::Type);
        assert!(!parsed.sort_descending);
        assert!(parsed.rail_docked);
        assert!(!parsed.inspector_docked);
    }

    #[test]
    fn malformed_values_and_unknown_keys_keep_defaults() {
        let parsed = parse(
            "view = panorama\nshow_hidden = maybe\nsort_column = orbit\nsort_descending = 1\nunknown = true\nbroken line\n",
        );
        assert_eq!(parsed, Preferences::default());
    }

    #[test]
    fn save_and_load_round_trip_creates_directories_and_overwrites_atomically() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("nested/zet-files/config.toml");
        assert_eq!(
            load_from(&path),
            Preferences::default(),
            "missing file -> defaults"
        );
        let first = Preferences {
            view: ViewMode::Grid,
            show_hidden: true,
            sort_column: SortColumn::Size,
            sort_descending: true,
            rail_docked: true,
            inspector_docked: false,
        };
        save_to(&path, &first).unwrap();
        assert_eq!(load_from(&path), first);
        assert!(path.is_file());
        // No temp file left behind.
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        let second = Preferences {
            view: ViewMode::List,
            show_hidden: false,
            sort_column: SortColumn::Name,
            sort_descending: false,
            rail_docked: false,
            inspector_docked: true,
        };
        save_to(&path, &second).unwrap();
        assert_eq!(load_from(&path), second);
    }
}
