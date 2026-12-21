//! Persistent favorite-directory bookmarks in the app's XDG configuration
//! directory (`bookmarks.json`). Paths are stored as raw-byte hex so non-UTF-8
//! directory names round-trip exactly. Availability is runtime metadata and
//! is recomputed rather than persisted.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::ops::{decode_path, encode_path};
use crate::prefs;

pub const FILE_NAME: &str = "bookmarks.json";
pub const MAX_BOOKMARKS: usize = 64;
pub const MAX_LABEL_CHARS: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    pub id: u64,
    pub label: String,
    pub path: PathBuf,
    pub available: bool,
}

impl Bookmark {
    pub fn refresh_available(&mut self) {
        self.available = is_available(&self.path);
    }
}

fn is_available(path: &Path) -> bool {
    if path.as_os_str().is_empty() || !path.is_absolute() {
        return false;
    }
    fs::metadata(path).map(|m| m.is_dir()).unwrap_or(false)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredBookmark {
    id: u64,
    label: String,
    path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct StoredFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    bookmarks: Vec<StoredBookmark>,
}

#[derive(Debug, Clone, Default)]
pub struct Bookmarks {
    items: Vec<Bookmark>,
    next_id: u64,
}

impl Bookmarks {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            next_id: 1,
        }
    }

    pub fn list(&self) -> &[Bookmark] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn refresh_availability(&mut self) {
        for item in &mut self.items {
            item.refresh_available();
        }
    }

    pub fn validate_label(label: &str) -> Result<String, String> {
        let trimmed = label.trim();
        if trimmed.is_empty() {
            return Err("Bookmark name cannot be empty".to_string());
        }
        if trimmed.chars().count() > MAX_LABEL_CHARS {
            return Err(format!(
                "Bookmark name is too long (max {MAX_LABEL_CHARS} characters)"
            ));
        }
        if trimmed.chars().any(|c| c.is_control()) {
            return Err("Bookmark name contains control characters".to_string());
        }
        Ok(trimmed.to_string())
    }

    pub fn add(&mut self, label: &str, path: PathBuf) -> Result<u64, String> {
        let label = Self::validate_label(label)?;
        let bytes = std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str());
        if bytes.is_empty() || !path.is_absolute() {
            return Err("Bookmark location must be an absolute folder path".to_string());
        }
        if bytes.contains(&0) || bytes.starts_with(b"\x01") {
            return Err("Bookmark location is not a real folder path".to_string());
        }
        if self.items.len() >= MAX_BOOKMARKS {
            return Err(format!("Bookmark limit reached ({MAX_BOOKMARKS})"));
        }
        if self.items.iter().any(|b| b.path == path) {
            return Err("This folder is already bookmarked".to_string());
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let mut bookmark = Bookmark {
            id,
            label,
            path,
            available: false,
        };
        bookmark.refresh_available();
        self.items.push(bookmark);
        Ok(id)
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|b| b.id != id);
        self.items.len() != before
    }

    pub fn rename(&mut self, id: u64, label: &str) -> Result<(), String> {
        let label = Self::validate_label(label)?;
        let Some(item) = self.items.iter_mut().find(|b| b.id == id) else {
            return Err("Bookmark no longer exists".to_string());
        };
        item.label = label;
        Ok(())
    }

    pub fn move_up(&mut self, id: u64) -> bool {
        let Some(index) = self.items.iter().position(|b| b.id == id) else {
            return false;
        };
        if index == 0 {
            return false;
        }
        self.items.swap(index, index - 1);
        true
    }

    pub fn move_down(&mut self, id: u64) -> bool {
        let Some(index) = self.items.iter().position(|b| b.id == id) else {
            return false;
        };
        if index + 1 >= self.items.len() {
            return false;
        }
        self.items.swap(index, index + 1);
        true
    }

    pub fn move_to(&mut self, id: u64, new_index: usize) -> bool {
        let Some(index) = self.items.iter().position(|b| b.id == id) else {
            return false;
        };
        let new_index = new_index.min(self.items.len().saturating_sub(1));
        if index == new_index {
            return false;
        }
        let item = self.items.remove(index);
        self.items.insert(new_index, item);
        true
    }

    pub fn load_from(path: &Path) -> Self {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(_) => return Self::new(),
        };
        let stored: StoredFile = match serde_json::from_str(&text) {
            Ok(stored) => stored,
            Err(_) => return Self::new(),
        };
        let mut out = Self::new();
        let mut max_id = 0u64;
        for item in stored.bookmarks.into_iter().take(MAX_BOOKMARKS) {
            let Ok(path_buf) = decode_path(&item.path) else {
                continue;
            };
            let Ok(label) = Self::validate_label(&item.label) else {
                continue;
            };
            if path_buf.as_os_str().is_empty() || !path_buf.is_absolute() {
                continue;
            }
            if out.items.iter().any(|b| b.path == path_buf) {
                continue;
            }
            let id = item.id.max(1);
            max_id = max_id.max(id);
            let mut bookmark = Bookmark {
                id,
                label,
                path: path_buf,
                available: false,
            };
            bookmark.refresh_available();
            out.items.push(bookmark);
        }
        // Ensure unique ids even for hand-edited files.
        for i in 0..out.items.len() {
            if out.items[..i].iter().any(|b| b.id == out.items[i].id) {
                let mut id = out.items[..i].iter().map(|b| b.id).max().unwrap_or(0) + 1;
                while out.items.iter().any(|b| b.id == id) {
                    id = id.saturating_add(1);
                }
                out.items[i].id = id;
            }
        }
        out.next_id = out
            .items
            .iter()
            .map(|b| b.id)
            .max()
            .unwrap_or(0)
            .max(max_id)
            .wrapping_add(1)
            .max(1);
        out
    }

    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let stored = StoredFile {
            version: 1,
            bookmarks: self
                .items
                .iter()
                .map(|b| StoredBookmark {
                    id: b.id,
                    label: b.label.clone(),
                    path: encode_path(&b.path),
                })
                .collect(),
        };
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

    pub fn load() -> Self {
        Self::load_from(&bookmarks_path())
    }

    pub fn save(&self) -> io::Result<()> {
        self.save_to(&bookmarks_path())
    }
}

pub fn bookmarks_path() -> PathBuf {
    prefs::config_dir().join(FILE_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn add_rename_reorder_remove_and_persist_raw_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("bookmarks.json");
        let real = tmp.path().join("real");
        fs::create_dir_all(&real).unwrap();
        let raw = real.join(std::ffi::OsString::from_vec(b"raw\xfffolder".to_vec()));
        fs::create_dir_all(&raw).unwrap();
        let missing = tmp.path().join("missing");

        let mut books = Bookmarks::new();
        let a = books.add("Real", real.clone()).unwrap();
        let b = books.add("Raw", raw.clone()).unwrap();
        let c = books.add("Missing", missing.clone()).unwrap();
        assert_eq!(books.list().len(), 3);
        assert!(books.list()[0].available);
        assert!(books.list()[1].available);
        assert!(!books.list()[2].available, "missing bookmark distinguished");
        assert!(books.add("Dup", real.clone()).is_err());
        assert!(books.add("Bad\nname", real.clone()).is_err());
        assert!(books.add("Relative", PathBuf::from("relative")).is_err());

        books.rename(b, "Raw Renamed").unwrap();
        assert!(books.move_up(c));
        assert_eq!(books.list()[1].id, c);
        assert!(books.move_down(c));
        books.save_to(&file).unwrap();

        let loaded = Bookmarks::load_from(&file);
        assert_eq!(loaded.list().len(), 3);
        assert_eq!(loaded.list()[0].id, a);
        assert_eq!(loaded.list()[0].label, "Real");
        assert_eq!(loaded.list()[1].path, raw, "raw path preserved");
        assert_eq!(loaded.list()[1].label, "Raw Renamed");
        assert!(!loaded.list()[2].available);
        books.remove(a);
        assert_eq!(books.list().len(), 2);
        assert!(books.list().iter().all(|item| item.id != a));
    }

    #[test]
    fn corrupt_or_missing_bookmark_files_fail_safe() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("bookmarks.json");
        assert!(Bookmarks::load_from(&file).is_empty());
        fs::write(&file, "{not json").unwrap();
        assert!(Bookmarks::load_from(&file).is_empty());
        fs::write(
            &file,
            r#"{"version":1,"bookmarks":[{"id":1,"label":"Rel","path":"72656c"},{"id":2,"label":"Bad","path":"zz"}]}"#,
        )
        .unwrap();
        assert!(Bookmarks::load_from(&file).is_empty());
    }
}
