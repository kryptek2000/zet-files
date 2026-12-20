//! Places discovered from the real user environment (HOME and XDG user dirs).
//! Nothing here is hardcoded example data; a place only appears when the
//! configured directory actually exists.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlaceId {
    Home,
    Desktop,
    Documents,
    Downloads,
    Music,
    Pictures,
    Videos,
    Templates,
    Public,
    FileSystem,
    Trash,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub id: PlaceId,
    pub label: String,
    pub path: PathBuf,
}

impl PlaceId {
    fn xdg_key(self) -> Option<&'static str> {
        Some(match self {
            PlaceId::Desktop => "XDG_DESKTOP_DIR",
            PlaceId::Documents => "XDG_DOCUMENTS_DIR",
            PlaceId::Downloads => "XDG_DOWNLOAD_DIR",
            PlaceId::Music => "XDG_MUSIC_DIR",
            PlaceId::Pictures => "XDG_PICTURES_DIR",
            PlaceId::Videos => "XDG_VIDEOS_DIR",
            PlaceId::Templates => "XDG_TEMPLATES_DIR",
            PlaceId::Public => "XDG_PUBLICSHARE_DIR",
            PlaceId::Home | PlaceId::FileSystem | PlaceId::Trash => return None,
        })
    }

    fn default_dir_name(self) -> &'static str {
        match self {
            PlaceId::Desktop => "Desktop",
            PlaceId::Documents => "Documents",
            PlaceId::Downloads => "Downloads",
            PlaceId::Music => "Music",
            PlaceId::Pictures => "Pictures",
            PlaceId::Videos => "Videos",
            PlaceId::Templates => "Templates",
            PlaceId::Public => "Public",
            PlaceId::Home | PlaceId::FileSystem | PlaceId::Trash => "",
        }
    }

    fn label(self) -> &'static str {
        match self {
            PlaceId::Home => "Home",
            PlaceId::Desktop => "Desktop",
            PlaceId::Documents => "Documents",
            PlaceId::Downloads => "Downloads",
            PlaceId::Music => "Music",
            PlaceId::Pictures => "Pictures",
            PlaceId::Videos => "Videos",
            PlaceId::Templates => "Templates",
            PlaceId::Public => "Public",
            PlaceId::FileSystem => "File System",
            PlaceId::Trash => "Trash",
        }
    }
}

/// Parse `user-dirs.dirs` into a map of XDG key -> path, expanding `$HOME`.
pub fn parse_user_dirs(text: &str, home: &Path) -> HashMap<String, PathBuf> {
    let mut map = HashMap::new();
    let home_str = home.to_string_lossy();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let mut value = value.trim();
        // Strip trailing comment when outside quotes.
        if let Some(rest) = value.strip_prefix('"') {
            if let Some(end) = rest.find('"') {
                value = &rest[..end];
            } else {
                continue;
            }
        } else {
            value = value.split('#').next().unwrap_or("").trim();
        }
        let expanded = if let Some(rest) = value.strip_prefix("$HOME") {
            let rest = rest.strip_prefix('/').unwrap_or(rest);
            if rest.is_empty() {
                home.to_path_buf()
            } else {
                home.join(rest)
            }
        } else if let Some(rest) = value.strip_prefix("${HOME}") {
            let rest = rest.strip_prefix('/').unwrap_or(rest);
            if rest.is_empty() {
                home.to_path_buf()
            } else {
                home.join(rest)
            }
        } else if value.starts_with('/') {
            PathBuf::from(value)
        } else if value.is_empty() {
            continue;
        } else {
            // Relative values are not valid per the XDG spec; ignore them.
            continue;
        };
        // An entry equal to HOME means the directory is disabled.
        if expanded == home || expanded == Path::new("/") && home_str == "/" {
            map.insert(key.to_string(), home.to_path_buf());
        } else {
            map.insert(key.to_string(), expanded);
        }
    }
    map
}

/// Discover the places rail from the real environment. Only existing
/// directories are included; duplicates are removed while preserving order.
pub fn discover_places() -> Vec<Place> {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    discover_places_in(&home, None)
}

/// Testable variant: `xdg_config_home` overrides `~/.config` when supplied.
pub fn discover_places_in(home: &Path, xdg_config_home: Option<&Path>) -> Vec<Place> {
    let config_home = xdg_config_home
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
        .unwrap_or_else(|| home.join(".config"));
    let user_dirs_path = config_home.join("user-dirs.dirs");
    let user_dirs = std::fs::read_to_string(&user_dirs_path)
        .map(|text| parse_user_dirs(&text, home))
        .unwrap_or_default();
    let have_config = !user_dirs.is_empty();

    let mut places = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut push = |place: Place| {
        if seen.iter().any(|p| p == &place.path) {
            return;
        }
        seen.push(place.path.clone());
        places.push(place);
    };

    if home.is_dir() {
        push(Place {
            id: PlaceId::Home,
            label: PlaceId::Home.label().to_string(),
            path: home.to_path_buf(),
        });
    }

    let ordered = [
        PlaceId::Desktop,
        PlaceId::Documents,
        PlaceId::Downloads,
        PlaceId::Music,
        PlaceId::Pictures,
        PlaceId::Videos,
        PlaceId::Templates,
        PlaceId::Public,
    ];
    for id in ordered {
        let key = id.xdg_key().unwrap_or_default();
        let path = match user_dirs.get(key) {
            Some(path) => {
                // Disabled entries are stored as HOME by the spec.
                if path == home || !path.is_dir() {
                    continue;
                }
                path.clone()
            }
            None => {
                // If a user-dirs file exists but lacks this key, follow the
                // spec default only when the directory exists.
                let _ = have_config;
                let default = home.join(id.default_dir_name());
                if !default.is_dir() {
                    continue;
                }
                default
            }
        };
        push(Place {
            id,
            label: id.label().to_string(),
            path,
        });
    }

    let root = PathBuf::from("/");
    if root.is_dir() {
        push(Place {
            id: PlaceId::FileSystem,
            label: PlaceId::FileSystem.label().to_string(),
            path: root,
        });
    }
    places
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn parses_quoted_home_and_absolute_values() {
        let home = Path::new("/home/tester");
        let map = parse_user_dirs(
            r#"
            # comment
            XDG_DESKTOP_DIR="$HOME/"
            XDG_DOCUMENTS_DIR="$HOME/Writing"
            XDG_MUSIC_DIR="/mnt/music"
            XDG_VIDEOS_DIR="$HOME/Videos" # trailing comment
            XDG_BROKEN_DIR=relative/path
            "#,
            home,
        );
        assert_eq!(
            map.get("XDG_DESKTOP_DIR"),
            Some(&PathBuf::from("/home/tester"))
        );
        assert_eq!(
            map.get("XDG_DOCUMENTS_DIR"),
            Some(&PathBuf::from("/home/tester/Writing"))
        );
        assert_eq!(map.get("XDG_MUSIC_DIR"), Some(&PathBuf::from("/mnt/music")));
        assert_eq!(
            map.get("XDG_VIDEOS_DIR"),
            Some(&PathBuf::from("/home/tester/Videos"))
        );
        assert!(!map.contains_key("XDG_BROKEN_DIR"));
    }

    #[test]
    fn discovers_only_real_existing_directories_in_order() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let config = home.join(".config");
        fs::create_dir_all(&config).unwrap();
        fs::create_dir_all(home.join("Documents")).unwrap();
        fs::create_dir_all(home.join("Downloads")).unwrap();
        fs::create_dir_all(home.join("Pictures")).unwrap();
        fs::write(
            config.join("user-dirs.dirs"),
            r#"XDG_DESKTOP_DIR="$HOME/"
XDG_DOCUMENTS_DIR="$HOME/Documents"
XDG_DOWNLOAD_DIR="$HOME/Downloads"
XDG_MUSIC_DIR="$HOME/MissingMusic"
XDG_PICTURES_DIR="$HOME/Pictures"
XDG_TEMPLATES_DIR="$HOME/"
"#,
        )
        .unwrap();
        // A dangling link must not appear as a place.
        symlink(tmp.path().join("nowhere"), home.join("Videos")).unwrap();

        let places = discover_places_in(&home, Some(&config));
        let labels: Vec<&str> = places.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(
            labels,
            vec!["Home", "Documents", "Downloads", "Pictures", "File System"]
        );
        assert_eq!(places[0].path, home);
        assert_eq!(places.last().unwrap().path, Path::new("/"));
    }

    #[test]
    fn without_config_only_existing_default_dirs_show() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let config = home.join(".config");
        fs::create_dir_all(home.join("Downloads")).unwrap();
        fs::create_dir_all(home.join("Music")).unwrap();
        let places = discover_places_in(&home, Some(&config));
        let labels: Vec<&str> = places.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(labels, vec!["Home", "Downloads", "Music", "File System"]);
    }
}
