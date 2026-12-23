//! ZET Smart Collections: app-owned organizational metadata, reusable file
//! filters, saved searches and a bounded read-only filter resolver worker.
//!
//! Nothing here mutates user files. Collections/tags reference actual raw-byte
//! filesystem paths without copying or relocating them. Persistence uses
//! schema versioning, hex-encoded raw paths and atomic file replacement under
//! the app's XDG config directory.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::ops::{decode_path, encode_path};
use crate::prefs;

pub const FILE_NAME: &str = "collections.json";
pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_COLLECTIONS: usize = 128;
pub const MAX_TAGS: usize = 128;
pub const MAX_SAVED_SEARCHES: usize = 128;
pub const MAX_NAME_CHARS: usize = 80;
pub const MAX_PATHS_PER_ITEM: usize = 20_000;
pub const MAX_FILTER_SCAN_DEPTH: usize = 12;
pub const MAX_FILTER_ENTRIES: usize = 50_000;
pub const MAX_FILTER_RESULTS: usize = 5_000;
pub const COMMAND_QUEUE_CAPACITY: usize = 8;
pub const RESULT_QUEUE_CAPACITY: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct FileFilter {
    #[serde(default)]
    pub name_contains: String,
    /// Optional extension without leading dot (case-insensitive).
    #[serde(default)]
    pub extension: String,
    #[serde(default)]
    pub min_size: Option<u64>,
    #[serde(default)]
    pub max_size: Option<u64>,
    #[serde(default)]
    pub modified_after_ms: Option<u64>,
    #[serde(default)]
    pub modified_before_ms: Option<u64>,
}

/// Parse a reusable size input such as "1024", "10K", "5M", "1G" (binary
/// units). Empty text yields None.
pub fn parse_size_text(text: &str) -> Result<Option<u64>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let (num, mult) = match trimmed.as_bytes().last().copied() {
        Some(b'k') | Some(b'K') => (&trimmed[..trimmed.len() - 1], 1024u64),
        Some(b'm') | Some(b'M') => (&trimmed[..trimmed.len() - 1], 1024u64 * 1024),
        Some(b'g') | Some(b'G') => (&trimmed[..trimmed.len() - 1], 1024u64 * 1024 * 1024),
        _ => (trimmed, 1),
    };
    let value: u64 = num
        .trim()
        .parse()
        .map_err(|_| format!("invalid size {trimmed:?} (use bytes or K/M/G suffix)"))?;
    value
        .checked_mul(mult)
        .map(Some)
        .ok_or_else(|| format!("size {trimmed:?} is too large"))
}

/// Parse YYYY-MM-DD (UTC) into Unix milliseconds. For an "after" bound the
/// timestamp is start-of-day; for a "before" bound the timestamp is end-of-day.
pub fn parse_date_ms(text: &str, end_of_day: bool) -> Result<Option<u64>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let mut parts = trimmed.split('-');
    let y: i64 = parts
        .next()
        .and_then(|p| p.parse().ok())
        .ok_or_else(|| "date must be YYYY-MM-DD".to_string())?;
    let m: i64 = parts
        .next()
        .and_then(|p| p.parse().ok())
        .ok_or_else(|| "date must be YYYY-MM-DD".to_string())?;
    let d: i64 = parts
        .next()
        .and_then(|p| p.parse().ok())
        .ok_or_else(|| "date must be YYYY-MM-DD".to_string())?;
    if parts.next().is_some()
        || !(1970..=9999).contains(&y)
        || !(1..=12).contains(&m)
        || !(1..=31).contains(&d)
    {
        return Err("date must be YYYY-MM-DD".to_string());
    }
    // Days from civil date (Howard Hinnant's algorithm).
    let y0 = y - if m <= 2 { 1 } else { 0 };
    let era = if y0 >= 0 { y0 } else { y0 - 399 } / 400;
    let yoe = y0 - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let secs = days * 86400 + if end_of_day { 86399 } else { 0 };
    if secs < 0 {
        return Err("date is before 1970-01-01".to_string());
    }
    Ok(Some(
        (secs as u64) * 1000 + if end_of_day { 999 } else { 0 },
    ))
}

impl FileFilter {
    pub fn is_empty(&self) -> bool {
        self.name_contains.trim().is_empty()
            && self.extension.trim().is_empty()
            && self.min_size.is_none()
            && self.max_size.is_none()
            && self.modified_after_ms.is_none()
            && self.modified_before_ms.is_none()
    }

    pub fn validate(&self) -> Result<(), String> {
        if let (Some(min), Some(max)) = (self.min_size, self.max_size)
            && min > max
        {
            return Err("minimum size is larger than maximum size".to_string());
        }
        if let (Some(after), Some(before)) = (self.modified_after_ms, self.modified_before_ms)
            && after > before
        {
            return Err("modified-after date is later than modified-before date".to_string());
        }
        Ok(())
    }

    pub fn matches_name(&self, name: &OsStr) -> bool {
        let name = String::from_utf8_lossy(name.as_bytes());
        let needle = self.name_contains.trim().to_lowercase();
        if !needle.is_empty() && !name.to_lowercase().contains(&needle) {
            return false;
        }
        let ext_filter = self.extension.trim().trim_start_matches('.').to_lowercase();
        if !ext_filter.is_empty() {
            let ext = Path::new(name.as_ref())
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if ext != ext_filter {
                return false;
            }
        }
        true
    }

    pub fn matches_metadata(&self, meta: Option<&fs::Metadata>, is_dir: bool) -> bool {
        if !self.extension.trim().is_empty() && is_dir {
            return false;
        }
        let Some(meta) = meta else {
            return self.min_size.is_none()
                && self.max_size.is_none()
                && self.modified_after_ms.is_none()
                && self.modified_before_ms.is_none();
        };
        if let Some(min) = self.min_size
            && meta.len() < min
        {
            return false;
        }
        if let Some(max) = self.max_size
            && meta.len() > max
        {
            return false;
        }
        if self.modified_after_ms.is_some() || self.modified_before_ms.is_some() {
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64);
            let Some(modified) = modified else {
                return false;
            };
            if let Some(after) = self.modified_after_ms
                && modified < after
            {
                return false;
            }
            if let Some(before) = self.modified_before_ms
                && modified > before
            {
                return false;
            }
        }
        true
    }

    pub fn matches(&self, name: &OsStr, meta: Option<&fs::Metadata>, is_dir: bool) -> bool {
        self.matches_name(name) && self.matches_metadata(meta, is_dir)
    }

    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.name_contains.trim().is_empty() {
            parts.push(format!("name ~ {:?}", self.name_contains.trim()));
        }
        if !self.extension.trim().is_empty() {
            parts.push(format!(
                ".{}",
                self.extension.trim().trim_start_matches('.')
            ));
        }
        if let Some(min) = self.min_size {
            parts.push(format!("min {}", crate::fs::format_size_detail(min)));
        }
        if let Some(max) = self.max_size {
            parts.push(format!("max {}", crate::fs::format_size_detail(max)));
        }
        if self.modified_after_ms.is_some() || self.modified_before_ms.is_some() {
            parts.push("date window".to_string());
        }
        if parts.is_empty() {
            "all items".to_string()
        } else {
            parts.join(" · ")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartCollection {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub filter: FileFilter,
    pub created_ms: u64,
}

impl SmartCollection {
    pub fn is_filter(&self) -> bool {
        !self.roots.is_empty() || !self.filter.is_empty()
    }
    pub fn raw_paths(&self) -> Vec<PathBuf> {
        self.paths
            .iter()
            .filter_map(|p| decode_path(p).ok())
            .collect()
    }
    pub fn raw_roots(&self) -> Vec<PathBuf> {
        self.roots
            .iter()
            .filter_map(|p| decode_path(p).ok())
            .collect()
    }
    pub fn set_paths(&mut self, paths: &[PathBuf]) {
        self.paths = paths.iter().map(|p| encode_path(p)).collect();
    }
    pub fn set_roots(&mut self, roots: &[PathBuf]) {
        self.roots = roots.iter().map(|p| encode_path(p)).collect();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagDefinition {
    pub name: String,
    #[serde(default)]
    pub paths: Vec<String>,
}

impl TagDefinition {
    pub fn raw_paths(&self) -> Vec<PathBuf> {
        self.paths
            .iter()
            .filter_map(|p| decode_path(p).ok())
            .collect()
    }
    pub fn set_paths(&mut self, paths: &[PathBuf]) {
        self.paths = paths.iter().map(|p| encode_path(p)).collect();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSearch {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub roots: Vec<String>,
    #[serde(default)]
    pub filter: FileFilter,
    pub created_ms: u64,
}

impl SavedSearch {
    pub fn raw_roots(&self) -> Vec<PathBuf> {
        self.roots
            .iter()
            .filter_map(|p| decode_path(p).ok())
            .collect()
    }
    pub fn set_roots(&mut self, roots: &[PathBuf]) {
        self.roots = roots.iter().map(|p| encode_path(p)).collect();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CollectionsStore {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub collections: Vec<SmartCollection>,
    #[serde(default)]
    pub tags: Vec<TagDefinition>,
    #[serde(default)]
    pub saved_searches: Vec<SavedSearch>,
    #[serde(default)]
    pub updated_ms: u64,
}

#[derive(Debug, Clone, Default)]
pub struct LoadOutcome {
    pub store: CollectionsStore,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReconcileSummary {
    pub updated_paths: usize,
    pub removed_missing: usize,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn next_id(prefix: &str, existing: impl Iterator<Item = String>) -> String {
    let max = existing
        .filter_map(|id| id.strip_prefix(prefix).and_then(|s| s.parse::<u64>().ok()))
        .max()
        .unwrap_or(0);
    format!("{prefix}{}", max + 1)
}

pub fn validate_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Name cannot be empty".to_string());
    }
    if trimmed.chars().count() > MAX_NAME_CHARS {
        return Err(format!(
            "Name is too long (max {MAX_NAME_CHARS} characters)"
        ));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err("Name contains control characters".to_string());
    }
    Ok(trimmed.to_string())
}

fn path_is_valid(path: &Path) -> bool {
    path.is_absolute() && !path.as_os_str().as_bytes().contains(&0)
}

impl CollectionsStore {
    pub fn new() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            ..Self::default()
        }
    }

    pub fn path() -> PathBuf {
        prefs::config_dir().join(FILE_NAME)
    }

    pub fn load_from(path: &Path) -> LoadOutcome {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return LoadOutcome {
                    store: Self::new(),
                    warning: None,
                };
            }
            Err(err) => {
                return LoadOutcome {
                    store: Self::new(),
                    warning: Some(format!("collections metadata unreadable: {err}")),
                };
            }
        };
        match serde_json::from_str::<CollectionsStore>(&text) {
            Ok(mut store)
                if store.schema_version == 0 || store.schema_version == SCHEMA_VERSION =>
            {
                store.schema_version = SCHEMA_VERSION;
                let mut warning = None;
                let before = store.clone();
                store.sanitize();
                if store != before {
                    warning = Some(
                        "collections metadata contained invalid or duplicate entries; valid entries retained".to_string(),
                    );
                }
                LoadOutcome { store, warning }
            }
            Ok(store) => {
                let backup = path.with_extension(format!("json.schema-{}", store.schema_version));
                let _ = fs::copy(path, &backup);
                LoadOutcome {
                    store: Self::new(),
                    warning: Some(format!(
                        "unsupported collections schema {}; original preserved at {}",
                        store.schema_version,
                        crate::fs::sanitize_os_str(backup.as_os_str())
                    )),
                }
            }
            Err(err) => {
                let backup = path.with_extension("json.corrupt");
                let _ = fs::copy(path, &backup);
                LoadOutcome {
                    store: Self::new(),
                    warning: Some(format!(
                        "malformed collections metadata; original preserved at {} ({err})",
                        crate::fs::sanitize_os_str(backup.as_os_str())
                    )),
                }
            }
        }
    }

    pub fn load() -> LoadOutcome {
        Self::load_from(&Self::path())
    }

    pub fn save_to(&mut self, path: &Path) -> io::Result<()> {
        self.schema_version = SCHEMA_VERSION;
        self.updated_ms = now_ms();
        self.sanitize();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
        {
            let mut file = fs::File::create(&tmp)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
        }
        fs::rename(&tmp, path)?;
        if let Some(parent) = path.parent()
            && let Ok(dir) = fs::File::open(parent)
        {
            let _ = dir.sync_all();
        }
        Ok(())
    }

    pub fn save(&mut self) -> io::Result<()> {
        let path = Self::path();
        self.save_to(&path)
    }

    pub fn sanitize(&mut self) {
        self.collections.truncate(MAX_COLLECTIONS);
        self.tags.truncate(MAX_TAGS);
        self.saved_searches.truncate(MAX_SAVED_SEARCHES);
        for c in &mut self.collections {
            c.paths.retain(|p| decode_path(p).is_ok());
            c.roots.retain(|p| decode_path(p).is_ok());
            c.paths.truncate(MAX_PATHS_PER_ITEM);
            c.roots.truncate(1024);
        }
        for t in &mut self.tags {
            t.paths.retain(|p| decode_path(p).is_ok());
            t.paths.truncate(MAX_PATHS_PER_ITEM);
        }
        for s in &mut self.saved_searches {
            s.roots.retain(|p| decode_path(p).is_ok());
            s.roots.truncate(1024);
        }
    }

    pub fn add_collection(
        &mut self,
        name: &str,
        paths: Vec<PathBuf>,
        roots: Vec<PathBuf>,
        filter: FileFilter,
    ) -> Result<usize, String> {
        let name = validate_name(name)?;
        filter.validate()?;
        if self.collections.len() >= MAX_COLLECTIONS {
            return Err(format!("Collection limit reached ({MAX_COLLECTIONS})"));
        }
        if self.collections.iter().any(|c| c.name == name) {
            return Err("A collection with this name already exists".to_string());
        }
        let paths: Vec<PathBuf> = paths
            .into_iter()
            .filter(|p| path_is_valid(p))
            .take(MAX_PATHS_PER_ITEM)
            .collect();
        let roots: Vec<PathBuf> = roots
            .into_iter()
            .filter(|p| path_is_valid(p))
            .take(1024)
            .collect();
        let id = next_id("col-", self.collections.iter().map(|c| c.id.clone()));
        let mut collection = SmartCollection {
            id,
            name,
            paths: Vec::new(),
            roots: Vec::new(),
            filter,
            created_ms: now_ms(),
        };
        collection.set_paths(&paths);
        collection.set_roots(&roots);
        self.collections.push(collection);
        Ok(self.collections.len() - 1)
    }

    pub fn rename_collection(&mut self, index: usize, name: &str) -> Result<(), String> {
        let name = validate_name(name)?;
        if self
            .collections
            .iter()
            .enumerate()
            .any(|(i, c)| i != index && c.name == name)
        {
            return Err("A collection with this name already exists".to_string());
        }
        let Some(c) = self.collections.get_mut(index) else {
            return Err("Collection no longer exists".to_string());
        };
        c.name = name;
        Ok(())
    }

    pub fn remove_collection(&mut self, index: usize) -> bool {
        if index < self.collections.len() {
            self.collections.remove(index);
            true
        } else {
            false
        }
    }

    pub fn add_path_to_collection(&mut self, index: usize, path: &Path) -> Result<bool, String> {
        if !path_is_valid(path) {
            return Err("Collection paths must be absolute".to_string());
        }
        let Some(c) = self.collections.get_mut(index) else {
            return Err("Collection no longer exists".to_string());
        };
        if c.is_filter() {
            return Err("Filter collections derive paths from their roots".to_string());
        }
        let encoded = encode_path(path);
        if c.paths.contains(&encoded) {
            return Ok(false);
        }
        if c.paths.len() >= MAX_PATHS_PER_ITEM {
            return Err("Collection path limit reached".to_string());
        }
        c.paths.push(encoded);
        Ok(true)
    }

    pub fn remove_path_from_collection(&mut self, index: usize, path: &Path) -> bool {
        let Some(c) = self.collections.get_mut(index) else {
            return false;
        };
        let encoded = encode_path(path);
        let before = c.paths.len();
        c.paths.retain(|p| p != &encoded);
        c.paths.len() != before
    }

    pub fn add_tag(&mut self, name: &str) -> Result<usize, String> {
        let name = validate_name(name)?;
        if self.tags.len() >= MAX_TAGS {
            return Err(format!("Tag limit reached ({MAX_TAGS})"));
        }
        if self.tags.iter().any(|t| t.name == name) {
            return Err("Tag already exists".to_string());
        }
        self.tags.push(TagDefinition {
            name,
            paths: Vec::new(),
        });
        Ok(self.tags.len() - 1)
    }

    pub fn rename_tag(&mut self, index: usize, name: &str) -> Result<(), String> {
        let name = validate_name(name)?;
        if self
            .tags
            .iter()
            .enumerate()
            .any(|(i, t)| i != index && t.name == name)
        {
            return Err("Tag already exists".to_string());
        }
        let Some(tag) = self.tags.get_mut(index) else {
            return Err("Tag no longer exists".to_string());
        };
        tag.name = name;
        Ok(())
    }

    pub fn remove_tag(&mut self, index: usize) -> bool {
        if index < self.tags.len() {
            self.tags.remove(index);
            true
        } else {
            false
        }
    }

    pub fn set_path_tag(
        &mut self,
        tag_index: usize,
        path: &Path,
        present: bool,
    ) -> Result<bool, String> {
        if !path_is_valid(path) {
            return Err("Tag paths must be absolute".to_string());
        }
        let Some(tag) = self.tags.get_mut(tag_index) else {
            return Err("Tag no longer exists".to_string());
        };
        let encoded = encode_path(path);
        let existing = tag.paths.iter().position(|p| p == &encoded);
        match (present, existing) {
            (true, None) => {
                if tag.paths.len() >= MAX_PATHS_PER_ITEM {
                    return Err("Tag path limit reached".to_string());
                }
                tag.paths.push(encoded);
                Ok(true)
            }
            (false, Some(pos)) => {
                tag.paths.remove(pos);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    pub fn add_saved_search(
        &mut self,
        name: &str,
        roots: Vec<PathBuf>,
        filter: FileFilter,
    ) -> Result<usize, String> {
        let name = validate_name(name)?;
        filter.validate()?;
        if self.saved_searches.len() >= MAX_SAVED_SEARCHES {
            return Err(format!("Saved search limit reached ({MAX_SAVED_SEARCHES})"));
        }
        if self.saved_searches.iter().any(|s| s.name == name) {
            return Err("A saved search with this name already exists".to_string());
        }
        let roots: Vec<PathBuf> = roots
            .into_iter()
            .filter(|p| path_is_valid(p))
            .take(1024)
            .collect();
        let id = next_id("srch-", self.saved_searches.iter().map(|s| s.id.clone()));
        let mut saved = SavedSearch {
            id,
            name,
            roots: Vec::new(),
            filter,
            created_ms: now_ms(),
        };
        saved.set_roots(&roots);
        self.saved_searches.push(saved);
        Ok(self.saved_searches.len() - 1)
    }

    pub fn rename_saved_search(&mut self, index: usize, name: &str) -> Result<(), String> {
        let name = validate_name(name)?;
        if self
            .saved_searches
            .iter()
            .enumerate()
            .any(|(i, s)| i != index && s.name == name)
        {
            return Err("A saved search with this name already exists".to_string());
        }
        let Some(s) = self.saved_searches.get_mut(index) else {
            return Err("Saved search no longer exists".to_string());
        };
        s.name = name;
        Ok(())
    }

    pub fn remove_saved_search(&mut self, index: usize) -> bool {
        if index < self.saved_searches.len() {
            self.saved_searches.remove(index);
            true
        } else {
            false
        }
    }

    /// Reconcile references after successful ZET-managed operations.
    /// Rename/Move/BatchRename path references follow their new target path;
    /// Trash references are intentionally preserved as missing targets so the
    /// user can review/restore instead of silently losing metadata. Copy does
    /// not duplicate collection membership automatically.
    pub fn reconcile_receipt(
        &mut self,
        receipt: &crate::ops::OperationReceipt,
    ) -> ReconcileSummary {
        use crate::ops::OperationKind;
        let mut summary = ReconcileSummary::default();
        if !matches!(
            receipt.kind,
            OperationKind::Rename
                | OperationKind::Move
                | OperationKind::BatchRename
                | OperationKind::RecoveryRename
                | OperationKind::RecoveryMove
                | OperationKind::RecoveryBatchRename
        ) {
            return summary;
        }
        for item in &receipt.items {
            if !item.outcome.is_success() {
                continue;
            }
            let Some(target) = &item.target else {
                continue;
            };
            let old = encode_path(&item.source);
            let new = encode_path(target);
            let mut rewrite = |paths: &mut Vec<String>| {
                for entry in paths.iter_mut() {
                    if entry == &old {
                        *entry = new.clone();
                        summary.updated_paths += 1;
                    }
                }
                let mut seen = std::collections::HashSet::new();
                paths.retain(|p| seen.insert(p.clone()));
            };
            for collection in &mut self.collections {
                rewrite(&mut collection.paths);
            }
            for tag in &mut self.tags {
                rewrite(&mut tag.paths);
            }
        }
        summary
    }
}

// ---------------------------------------------------------------------------
// Read-only filter/path resolution worker
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionQuery {
    pub request_id: u64,
    pub explicit_paths: Vec<PathBuf>,
    pub roots: Vec<PathBuf>,
    pub filter: FileFilter,
    pub include_hidden: bool,
    pub test_delay_per_entry: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionEntry {
    pub path: PathBuf,
    pub name: OsString,
    pub is_dir: bool,
    pub size: u64,
    pub modified_ms: Option<u64>,
    pub exists: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum CollectionEvent {
    Progress {
        request_id: u64,
        scanned_entries: usize,
        matched: usize,
        partial: Option<String>,
    },
    Batch {
        request_id: u64,
        entries: Vec<CollectionEntry>,
        done: bool,
    },
    Finished {
        request_id: u64,
        scanned_entries: usize,
        matched: usize,
        partial: Option<String>,
        cancelled: bool,
    },
}

#[derive(Debug)]
enum CollectionCommand {
    Query(CollectionQuery),
}

pub struct CollectionClient {
    commands: SyncSender<CollectionCommand>,
    results: Receiver<CollectionEvent>,
    latest_request: Arc<AtomicU64>,
    cancel_flag: Arc<AtomicBool>,
    wake_pending: Arc<AtomicBool>,
    _worker: JoinHandle<()>,
}

impl CollectionClient {
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (cmd_tx, cmd_rx) = sync_channel::<CollectionCommand>(COMMAND_QUEUE_CAPACITY);
        let (res_tx, res_rx) = sync_channel::<CollectionEvent>(RESULT_QUEUE_CAPACITY);
        let latest_request = Arc::new(AtomicU64::new(0));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let wake_pending = Arc::new(AtomicBool::new(false));
        let worker_latest = Arc::clone(&latest_request);
        let worker_cancel = Arc::clone(&cancel_flag);
        let worker_wake_pending = Arc::clone(&wake_pending);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let worker = thread::Builder::new()
            .name("zet-files-collections".to_string())
            .spawn(move || {
                let emitter = CollectionEmitter {
                    tx: res_tx,
                    wake_pending: worker_wake_pending,
                    wake,
                };
                while let Ok(CollectionCommand::Query(query)) = cmd_rx.recv() {
                    if worker_latest.load(Ordering::Acquire) != query.request_id {
                        continue;
                    }
                    worker_cancel.store(false, Ordering::Release);
                    run_collection_query(&query, &emitter, &worker_latest, &worker_cancel);
                }
            })
            .expect("spawn collections worker");
        Self {
            commands: cmd_tx,
            results: res_rx,
            latest_request,
            cancel_flag,
            wake_pending,
            _worker: worker,
        }
    }

    pub fn query(&self, query: CollectionQuery) -> Result<(), String> {
        if query.roots.iter().any(|r| !r.is_absolute())
            || query.explicit_paths.iter().any(|p| !p.is_absolute())
        {
            return Err("Collection paths must be absolute".to_string());
        }
        self.cancel_flag.store(true, Ordering::Release);
        self.latest_request
            .store(query.request_id, Ordering::Release);
        match self.commands.try_send(CollectionCommand::Query(query)) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err("Collections worker is busy; try again".to_string()),
            Err(TrySendError::Disconnected(_)) => {
                Err("Collections worker is unavailable".to_string())
            }
        }
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::Release);
        self.latest_request.store(u64::MAX, Ordering::Release);
    }

    pub fn begin_drain(&self) {
        self.wake_pending.store(false, Ordering::Release);
    }

    pub fn try_recv(&self) -> Option<CollectionEvent> {
        self.results.try_recv().ok()
    }
}

impl Drop for CollectionClient {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct CollectionEmitter {
    tx: SyncSender<CollectionEvent>,
    wake_pending: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl CollectionEmitter {
    fn send(&self, event: CollectionEvent) -> bool {
        if self.tx.send(event).is_err() {
            return false;
        }
        if !self.wake_pending.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
        true
    }
}

fn run_collection_query(
    query: &CollectionQuery,
    emitter: &CollectionEmitter,
    latest: &AtomicU64,
    cancel: &AtomicBool,
) {
    let request_id = query.request_id;
    let stopped = || cancel.load(Ordering::Acquire) || latest.load(Ordering::Acquire) != request_id;
    let mut partial: Vec<String> = Vec::new();
    let mut matched = 0usize;
    // Explicit paths: report existence and metadata honestly, no traversal.
    if !query.explicit_paths.is_empty() {
        let mut entries = Vec::new();
        for path in &query.explicit_paths {
            if stopped() {
                break;
            }
            let name = path
                .file_name()
                .map(OsStr::to_os_string)
                .unwrap_or_else(|| path.as_os_str().to_os_string());
            match fs::symlink_metadata(path) {
                Ok(meta) => {
                    let is_dir = meta.file_type().is_dir();
                    let size = meta.len();
                    let modified_ms = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_millis() as u64);
                    entries.push(CollectionEntry {
                        path: path.clone(),
                        name,
                        is_dir,
                        size,
                        modified_ms,
                        exists: true,
                        error: None,
                    });
                    matched += 1;
                }
                Err(err) => {
                    entries.push(CollectionEntry {
                        path: path.clone(),
                        name,
                        is_dir: false,
                        size: 0,
                        modified_ms: None,
                        exists: false,
                        error: Some(format!("missing target: {err}")),
                    });
                }
            }
        }
        if !entries.is_empty() {
            let _ = emitter.send(CollectionEvent::Batch {
                request_id,
                entries,
                done: true,
            });
        }
    }
    // Filter roots: bounded iterative walk, symlinks never followed.
    let mut scanned = 0usize;
    let mut stack: Vec<(PathBuf, usize)> =
        query.roots.iter().rev().cloned().map(|p| (p, 0)).collect();
    let mut pending: Vec<CollectionEntry> = Vec::new();
    while let Some((root, depth)) = stack.pop() {
        if stopped() {
            break;
        }
        if depth > MAX_FILTER_SCAN_DEPTH {
            partial.push(format!("depth limit ({MAX_FILTER_SCAN_DEPTH}) reached"));
            continue;
        }
        let meta = match fs::symlink_metadata(&root) {
            Ok(m) => m,
            Err(err) => {
                partial.push(format!(
                    "{}: {err}",
                    crate::fs::sanitize_os_str(root.as_os_str())
                ));
                continue;
            }
        };
        let is_dir = meta.file_type().is_dir();
        if !is_dir && meta.file_type().is_file() {
            if query.filter.matches(
                root.file_name().unwrap_or(root.as_os_str()),
                Some(&meta),
                false,
            ) {
                matched += 1;
                pending.push(CollectionEntry {
                    path: root.clone(),
                    name: root.file_name().unwrap_or(root.as_os_str()).to_os_string(),
                    is_dir: false,
                    size: meta.len(),
                    modified_ms: meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_millis() as u64),
                    exists: true,
                    error: None,
                });
            }
            continue;
        }
        if !is_dir {
            continue;
        }
        if depth > 0
            && query.filter.matches(
                root.file_name().unwrap_or(root.as_os_str()),
                Some(&meta),
                true,
            )
        {
            matched += 1;
            pending.push(CollectionEntry {
                path: root.clone(),
                name: root.file_name().unwrap_or(root.as_os_str()).to_os_string(),
                is_dir: true,
                size: meta.len(),
                modified_ms: meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64),
                exists: true,
                error: None,
            });
        }
        let rd = match fs::read_dir(&root) {
            Ok(rd) => rd,
            Err(err) => {
                partial.push(format!(
                    "{}: {err}",
                    crate::fs::sanitize_os_str(root.as_os_str())
                ));
                continue;
            }
        };
        let mut children = Vec::new();
        for entry in rd {
            if stopped() {
                break;
            }
            let entry = match entry {
                Ok(e) => e,
                Err(err) => {
                    partial.push(format!("directory entry error: {err}"));
                    continue;
                }
            };
            scanned += 1;
            if scanned > MAX_FILTER_ENTRIES {
                partial.push(format!("entry limit ({MAX_FILTER_ENTRIES}) reached"));
                break;
            }
            let name = entry.file_name();
            if !query.include_hidden && name.as_bytes().first() == Some(&b'.') {
                continue;
            }
            let file_type = match entry.file_type() {
                Ok(t) => t,
                Err(_) => continue,
            };
            let path = entry.path();
            if file_type.is_dir() {
                if depth < MAX_FILTER_SCAN_DEPTH {
                    children.push((path, depth + 1));
                }
            } else if file_type.is_file() {
                let meta = fs::symlink_metadata(&path).ok();
                if query.filter.matches(&name, meta.as_ref(), false) {
                    matched += 1;
                    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                    let modified_ms = meta
                        .as_ref()
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_millis() as u64);
                    pending.push(CollectionEntry {
                        path,
                        name,
                        is_dir: false,
                        size,
                        modified_ms,
                        exists: true,
                        error: None,
                    });
                }
            }
            if matched >= MAX_FILTER_RESULTS {
                partial.push(format!("result limit ({MAX_FILTER_RESULTS}) reached"));
                break;
            }
            if pending.len() >= 32 {
                let batch = std::mem::take(&mut pending);
                let _ = emitter.send(CollectionEvent::Batch {
                    request_id,
                    entries: batch,
                    done: false,
                });
            }
            if let Some(delay) = query.test_delay_per_entry {
                thread::sleep(delay);
            }
        }
        for child in children.into_iter().rev() {
            stack.push(child);
        }
        let _ = emitter.send(CollectionEvent::Progress {
            request_id,
            scanned_entries: scanned,
            matched,
            partial: (!partial.is_empty()).then(|| partial.join("; ")),
        });
        if matched >= MAX_FILTER_RESULTS {
            break;
        }
    }
    if !pending.is_empty() {
        let _ = emitter.send(CollectionEvent::Batch {
            request_id,
            entries: pending,
            done: true,
        });
    }
    partial.sort();
    partial.dedup();
    let _ = emitter.send(CollectionEvent::Finished {
        request_id,
        scanned_entries: scanned,
        matched,
        partial: (!partial.is_empty()).then(|| partial.join("; ")),
        cancelled: stopped(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{ItemOutcome, JobState, OperationKind, OperationReceipt, ReceiptItem};
    use std::os::unix::ffi::OsStringExt;

    fn receipt(kind: OperationKind, source: &Path, target: Option<&Path>) -> OperationReceipt {
        OperationReceipt {
            job_id: 1,
            kind,
            state: JobState::Succeeded,
            started_ms: 0,
            finished_ms: 1,
            items: vec![ReceiptItem {
                source: source.to_path_buf(),
                target: target.map(Path::to_path_buf),
                outcome: ItemOutcome::Succeeded,
                error: None,
                bytes: 0,
                notes: Vec::new(),
                target_fingerprint: None,
                target_content_fingerprint: None,
            }],
            total_bytes: 0,
            attempted_bytes: 0,
            summary: "test".into(),
            notes: Vec::new(),
            recovered: false,
        }
    }

    #[test]
    fn persistence_roundtrip_raw_bytes_schema_and_atomic_save() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("collections.json");
        let mut store = CollectionsStore::new();
        let raw = PathBuf::from(OsString::from_vec(b"/tmp/raw-\xff.txt".to_vec()));
        store
            .add_collection(
                "Project A",
                vec![raw.clone()],
                vec![],
                FileFilter::default(),
            )
            .unwrap();
        let tag = store.add_tag("Important").unwrap();
        store.set_path_tag(tag, &raw, true).unwrap();
        store
            .add_saved_search(
                "Recent Rust",
                vec![PathBuf::from("/tmp/project")],
                FileFilter {
                    name_contains: "main".into(),
                    extension: "rs".into(),
                    min_size: Some(10),
                    ..FileFilter::default()
                },
            )
            .unwrap();
        store.save_to(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"schema_version\": 1"));
        assert!(text.contains(&encode_path(&raw)));
        let loaded = CollectionsStore::load_from(&path);
        assert!(loaded.warning.is_none());
        assert_eq!(loaded.store.schema_version, SCHEMA_VERSION);
        assert_eq!(loaded.store.collections[0].raw_paths(), vec![raw.clone()]);
        assert_eq!(loaded.store.tags[0].raw_paths(), vec![raw]);
        assert_eq!(loaded.store.saved_searches[0].filter.extension, "rs");
    }

    #[test]
    fn malformed_and_wrong_schema_are_preserved_honestly() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("collections.json");
        fs::write(&path, "{not json").unwrap();
        let outcome = CollectionsStore::load_from(&path);
        assert!(outcome.store.collections.is_empty());
        assert!(
            outcome
                .warning
                .as_deref()
                .unwrap_or("")
                .contains("malformed")
        );
        assert_eq!(
            fs::read_to_string(tmp.path().join("collections.json.corrupt")).unwrap(),
            "{not json"
        );
        fs::write(&path, r#"{"schema_version": 99, "collections": []}"#).unwrap();
        let outcome = CollectionsStore::load_from(&path);
        assert!(
            outcome
                .warning
                .as_deref()
                .unwrap_or("")
                .contains("unsupported")
        );
        assert!(tmp.path().join("collections.json.schema-99").exists());
    }

    #[test]
    fn definitions_rename_remove_and_reusable_filter_matching() {
        let mut temp = tempfile::NamedTempFile::new().unwrap();
        use std::io::Write;
        temp.write_all(&vec![0u8; 2048]).unwrap();
        let meta = temp.as_file().metadata().unwrap();
        let filter = FileFilter {
            name_contains: "report".into(),
            extension: "txt".into(),
            min_size: Some(100),
            max_size: Some(4096),
            ..FileFilter::default()
        };
        assert!(filter.matches(OsStr::new("Report-2026.TXT"), Some(&meta), false));
        assert!(!filter.matches(OsStr::new("report.rs"), Some(&meta), false));
        assert!(!filter.matches(OsStr::new("report.txt"), Some(&meta), true));
        assert!(!filter.matches(OsStr::new("report.txt"), None, false));

        let mut store = CollectionsStore::new();
        let idx = store
            .add_collection(
                "Work",
                vec![PathBuf::from("/tmp/a")],
                vec![],
                FileFilter::default(),
            )
            .unwrap();
        store.rename_collection(idx, "Work 2").unwrap();
        assert_eq!(store.collections[0].name, "Work 2");
        assert!(store.remove_collection(idx));
        assert!(store.collections.is_empty());
        let tag = store.add_tag("Tag").unwrap();
        store.rename_tag(tag, "Tag 2").unwrap();
        assert!(store.remove_tag(tag));
        let s = store
            .add_saved_search("Search", vec![PathBuf::from("/tmp")], filter)
            .unwrap();
        store.rename_saved_search(s, "Search 2").unwrap();
        assert!(store.remove_saved_search(s));
        assert!(validate_name("  ").is_err());
    }

    #[test]
    fn reconciliation_follows_rename_move_batchrename_and_preserves_trash_missing() {
        let mut store = CollectionsStore::new();
        let old = PathBuf::from("/tmp/a/old.txt");
        let new = PathBuf::from("/tmp/a/new.txt");
        let col = store
            .add_collection("C", vec![old.clone()], vec![], FileFilter::default())
            .unwrap();
        let tag = store.add_tag("T").unwrap();
        store.set_path_tag(tag, &old, true).unwrap();
        let summary = store.reconcile_receipt(&receipt(OperationKind::Rename, &old, Some(&new)));
        assert_eq!(summary.updated_paths, 2);
        assert_eq!(store.collections[col].raw_paths(), vec![new.clone()]);
        assert_eq!(store.tags[tag].raw_paths(), vec![new.clone()]);
        let summary = store.reconcile_receipt(&receipt(
            OperationKind::Trash,
            &new,
            Some(Path::new("/home/trash/files/new.txt")),
        ));
        assert_eq!(summary.updated_paths, 0);
        assert_eq!(store.collections[col].raw_paths(), vec![new]);
    }
}
