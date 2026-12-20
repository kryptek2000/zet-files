//! Freedesktop.org Trash specification support (no permanent deletion).
//!
//! Home trash: `$XDG_DATA_HOME/Trash/{files,info}` (default
//! `~/.local/share/Trash`). `ZET_FILES_TRASH_DIR` is a diagnostic override
//! used by tests/probes/captures so the owner's real Trash is never touched.
//! Other filesystems use `$topdir/.Trash/$uid` (sticky `.Trash`) or
//! `$topdir/.Trash-$uid`, falling back to a verified copy into the home trash
//! when the volume trash cannot be used.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::fsops::{StatInfo, lstat_info};
use crate::fs::EntryKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashEntry {
    /// Trash implementation directory (`files/` sibling of `info/`).
    pub trash_dir: PathBuf,
    /// Unique basename inside `files/`.
    pub name: OsString,
    pub original_path: PathBuf,
    pub deletion_date: String,
    pub kind: EntryKind,
    pub size: u64,
    pub meta: Option<StatInfo>,
}

impl TrashEntry {
    pub fn display_name(&self) -> String {
        self.original_path
            .file_name()
            .map(crate::fs::sanitize_os_str)
            .unwrap_or_else(|| crate::fs::sanitize_os_str(&self.name))
    }
    pub fn files_path(&self) -> PathBuf {
        self.trash_dir.join("files").join(&self.name)
    }
    pub fn info_path(&self) -> PathBuf {
        let mut name = self.name.as_bytes().to_vec();
        name.extend_from_slice(b".trashinfo");
        self.trash_dir.join("info").join(OsString::from_vec(name))
    }
}

pub fn home_trash_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("ZET_FILES_TRASH_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            home.join(".local/share")
        });
    data_home.join("Trash")
}

fn trash_override_active() -> bool {
    std::env::var_os("ZET_FILES_TRASH_DIR").is_some_and(|v| !v.is_empty())
}

fn topdir_of(path: &Path) -> PathBuf {
    let mut dir = path.parent().unwrap_or(path);
    let mut dev = match fs::symlink_metadata(dir) {
        Ok(m) => m.dev(),
        Err(_) => return dir.to_path_buf(),
    };
    loop {
        let Some(parent) = dir.parent() else {
            return dir.to_path_buf();
        };
        if parent == dir {
            return dir.to_path_buf();
        }
        match fs::symlink_metadata(parent) {
            Ok(m) if m.dev() == dev => {
                dir = parent;
                dev = m.dev();
            }
            _ => return dir.to_path_buf(),
        }
    }
}

/// Choose the freedesktop trash directory for a source volume. Returns the
/// trash root (containing `files/` and `info/`). If an override is active we
/// always use it (cross-filesystem copy handles the difference).
pub fn trash_dir_for_source(source: &Path) -> PathBuf {
    if trash_override_active() {
        return home_trash_dir();
    }
    let home = home_trash_dir();
    let src_dev = fs::symlink_metadata(source)
        .map(|m| m.dev())
        .ok()
        .or_else(|| {
            source
                .parent()
                .and_then(|p| fs::symlink_metadata(p).ok())
                .map(|m| m.dev())
        });
    let home_dev = nearest_existing_dev(&home);
    if src_dev.is_none() || home_dev.is_none() || src_dev == home_dev {
        return home;
    }
    let topdir = topdir_of(source);
    let uid = unsafe { libc::geteuid() };
    let shared = topdir.join(".Trash");
    if let Ok(meta) = fs::symlink_metadata(&shared)
        && !meta.file_type().is_symlink()
        && meta.is_dir()
        && meta.mode() & 0o1000 != 0
        && ensure_no_symlink_ancestors(&shared).is_ok()
    {
        let candidate = shared.join(uid.to_string());
        if ensure_private_dir(&candidate, "topdir Trash directory").is_ok() {
            return candidate;
        }
    }
    let candidate = topdir.join(format!(".Trash-{uid}"));
    if ensure_private_dir(&candidate, "topdir Trash directory").is_ok() {
        return candidate;
    }
    home
}

fn nearest_existing_dev(path: &Path) -> Option<u64> {
    let mut cur = path;
    loop {
        if let Ok(m) = fs::symlink_metadata(cur) {
            return Some(m.dev());
        }
        cur = cur.parent()?;
    }
}

/// Directories to enumerate for the Trash view.
pub fn list_trash_dirs() -> Vec<PathBuf> {
    if trash_override_active() {
        return vec![home_trash_dir()];
    }
    let mut dirs = Vec::new();
    let home = home_trash_dir();
    if validate_trash_root(&home).is_ok() {
        dirs.push(home);
    }
    let uid = unsafe { libc::geteuid() };
    if let Ok(text) = fs::read_to_string("/proc/self/mountinfo") {
        for line in text.lines() {
            let fields: Vec<&str> = line.split(' ').collect();
            if fields.len() < 5 {
                continue;
            }
            let mount = unescape_mountinfo(fields[4]);
            let shared = Path::new(&mount).join(".Trash");
            let shared_ok = fs::symlink_metadata(&shared).is_ok_and(|meta| {
                !meta.file_type().is_symlink() && meta.is_dir() && meta.mode() & 0o1000 != 0
            }) && ensure_no_symlink_ancestors(&shared).is_ok();
            let candidates = [
                shared.join(uid.to_string()),
                Path::new(&mount).join(format!(".Trash-{uid}")),
            ];
            for (index, candidate) in candidates.into_iter().enumerate() {
                if index == 0 && !shared_ok {
                    continue;
                }
                if validate_trash_root(&candidate).is_ok() && !dirs.contains(&candidate) {
                    dirs.push(candidate);
                }
            }
        }
    }
    dirs
}

fn unescape_mountinfo(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..=i + 3]
                .iter()
                .all(|b| (b'0'..=b'7').contains(b))
        {
            let val =
                (bytes[i + 1] - b'0') * 64 + (bytes[i + 2] - b'0') * 8 + (bytes[i + 3] - b'0');
            out.push(val);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn ensure_no_symlink_ancestors(path: &Path) -> io::Result<()> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Trash path must be absolute",
        ));
    }
    let mut prefix = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir => prefix.push("/"),
            Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Trash path must not contain '..' or a prefix",
                ));
            }
            Component::Normal(part) => {
                prefix.push(part);
                match fs::symlink_metadata(&prefix) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                format!(
                                    "Trash path contains a symlinked ancestor: {}",
                                    crate::fs::sanitize_os_str(prefix.as_os_str())
                                ),
                            ));
                        }
                        if !meta.is_dir() {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                format!(
                                    "Trash path ancestor is not a directory: {}",
                                    crate::fs::sanitize_os_str(prefix.as_os_str())
                                ),
                            ));
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => break,
                    Err(err) => return Err(err),
                }
            }
        }
    }
    Ok(())
}

fn create_dirs_nofollow(path: &Path) -> io::Result<()> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Trash path must be absolute",
        ));
    }
    let mut prefix = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir => prefix.push("/"),
            Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Trash path must not contain '..' or a prefix",
                ));
            }
            Component::Normal(part) => {
                prefix.push(part);
                match fs::symlink_metadata(&prefix) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() || !meta.is_dir() {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                format!(
                                    "Trash ancestor is not a real directory: {}",
                                    crate::fs::sanitize_os_str(prefix.as_os_str())
                                ),
                            ));
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {
                        match fs::create_dir(&prefix) {
                            Ok(()) => {}
                            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                                let meta = fs::symlink_metadata(&prefix)?;
                                if meta.file_type().is_symlink() || !meta.is_dir() {
                                    return Err(io::Error::new(
                                        io::ErrorKind::InvalidInput,
                                        format!(
                                            "Trash ancestor is not a real directory: {}",
                                            crate::fs::sanitize_os_str(prefix.as_os_str())
                                        ),
                                    ));
                                }
                            }
                            Err(err) => return Err(err),
                        }
                    }
                    Err(err) => return Err(err),
                }
            }
        }
    }
    Ok(())
}

fn validate_private_dir(path: &Path, label: &str) -> io::Result<()> {
    validate_private_dir_for_uid(path, label, unsafe { libc::geteuid() })
}

fn validate_private_dir_for_uid(path: &Path, label: &str, expected_uid: u32) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{label} must be a real directory (not a symlink)"),
        ));
    }
    if meta.uid() != expected_uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{label} is not owned by the current user"),
        ));
    }
    if meta.mode() & 0o777 != 0o700 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{label} must have owner-only 0700 permissions"),
        ));
    }
    Ok(())
}

fn ensure_private_dir(path: &Path, label: &str) -> io::Result<()> {
    ensure_no_symlink_ancestors(path)?;
    match fs::symlink_metadata(path) {
        Ok(_) => {
            validate_private_dir(path, label)?;
            ensure_no_symlink_ancestors(path)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let parent = path.parent().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "Trash path has no parent")
            })?;
            create_dirs_nofollow(parent)?;
            match fs::DirBuilder::new().mode(0o700).create(path) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(err),
            }
            ensure_no_symlink_ancestors(path)?;
            validate_private_dir(path, label)
        }
        Err(err) => Err(err),
    }
}

/// Validate that an existing Trash root (and any existing `files`/`info`
/// subdirectories) is owned by the current user with owner-only 0700 mode and
/// has no symlinked ancestors.
pub fn validate_trash_root(trash_dir: &Path) -> io::Result<()> {
    ensure_no_symlink_ancestors(trash_dir)?;
    validate_private_dir(trash_dir, "Trash directory")?;
    for (sub, label) in [
        ("files", "Trash files directory"),
        ("info", "Trash info directory"),
    ] {
        let p = trash_dir.join(sub);
        match fs::symlink_metadata(&p) {
            Ok(_) => validate_private_dir(&p, label)?,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    ensure_no_symlink_ancestors(trash_dir)
}

pub fn ensure_trash_layout(trash_dir: &Path) -> io::Result<()> {
    ensure_private_dir(trash_dir, "Trash directory")?;
    for (sub, label) in [
        ("files", "Trash files directory"),
        ("info", "Trash info directory"),
    ] {
        ensure_private_dir(&trash_dir.join(sub), label)?;
    }
    validate_trash_root(trash_dir)?;
    Ok(())
}

fn percent_encode_path(path: &Path) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::new();
    for &b in path.as_os_str().as_bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/');
        if keep {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0xf) as usize] as char);
        }
    }
    out
}

fn percent_decode_path(text: &str) -> Result<PathBuf, String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let val = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("truncated percent escape".to_string());
            }
            let hi = val(bytes[i + 1]).ok_or_else(|| "bad percent escape".to_string())?;
            let lo = val(bytes[i + 2]).ok_or_else(|| "bad percent escape".to_string())?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    if out.contains(&0) {
        return Err("NUL byte in trash info path".to_string());
    }
    Ok(PathBuf::from(OsString::from_vec(out)))
}

pub fn utc_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as libc::time_t)
        .unwrap_or(0);
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::gmtime_r(&secs, &mut tm);
    }
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

pub fn format_trash_info(path: &Path, deletion_date: &str) -> String {
    format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        percent_encode_path(path),
        deletion_date
    )
}

pub fn read_trash_info(info_path: &Path) -> Result<(PathBuf, String), String> {
    let text = fs::read_to_string(info_path).map_err(|e| format!("read trash info: {e}"))?;
    let mut in_header = false;
    let mut path: Option<String> = None;
    let mut date: Option<String> = None;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line == "[Trash Info]" {
            in_header = true;
            continue;
        }
        if !in_header {
            continue;
        }
        if let Some(v) = line.strip_prefix("Path=") {
            path = Some(v.to_string());
        } else if let Some(v) = line.strip_prefix("DeletionDate=") {
            date = Some(v.to_string());
        }
    }
    let path = path.ok_or_else(|| "trash info missing Path=".to_string())?;
    let original = percent_decode_path(&path)?;
    if !original.is_absolute() {
        return Err("trash info Path is not absolute".to_string());
    }
    let date = date.unwrap_or_else(|| "unknown".to_string());
    Ok((original, date))
}

/// Pick a unique name within trash `files/` and `info/` (raw bytes preserved).
pub fn unique_trash_name(trash_dir: &Path, original_name: &OsStr) -> OsString {
    let base = if original_name.as_bytes().is_empty() {
        OsString::from("unnamed")
    } else {
        original_name.to_os_string()
    };
    let mut candidate = base.clone();
    let mut counter = 0u64;
    loop {
        let file_exists = fs::symlink_metadata(trash_dir.join("files").join(&candidate)).is_ok();
        let mut info_bytes = candidate.as_bytes().to_vec();
        info_bytes.extend_from_slice(b".trashinfo");
        let info_exists =
            fs::symlink_metadata(trash_dir.join("info").join(OsString::from_vec(info_bytes)))
                .is_ok();
        if !file_exists && !info_exists {
            return candidate;
        }
        counter += 1;
        let mut bytes = base.as_bytes().to_vec();
        bytes.extend_from_slice(format!(".{counter}").as_bytes());
        candidate = OsString::from_vec(bytes);
    }
}

/// List trash items across configured trash roots. Orphaned `.trashinfo`
/// files without a matching payload are skipped (never deleted).
pub fn list_trash() -> Result<Vec<TrashEntry>, String> {
    let mut result = Vec::new();
    for trash_dir in list_trash_dirs() {
        if let Err(err) = validate_trash_root(&trash_dir) {
            if trash_override_active() {
                return Err(format!("Trash directory failed safety validation: {err}"));
            }
            continue;
        }
        let info_dir = trash_dir.join("info");
        let files_dir = trash_dir.join("files");
        let read = match fs::read_dir(&info_dir) {
            Ok(read) => read,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("read trash info dir: {err}")),
        };
        for entry in read.flatten() {
            let info_name = entry.file_name();
            let bytes = info_name.as_bytes();
            let Some(base) = bytes.strip_suffix(b".trashinfo") else {
                continue;
            };
            if base.is_empty() {
                continue;
            }
            let name = OsString::from_vec(base.to_vec());
            let info_path = entry.path();
            let Ok((original_path, deletion_date)) = read_trash_info(&info_path) else {
                continue;
            };
            let payload = files_dir.join(&name);
            let Ok(meta) = lstat_info(&payload) else {
                continue;
            };
            let kind = if meta.is_symlink() {
                EntryKind::Symlink
            } else if meta.is_dir() {
                EntryKind::Directory
            } else if meta.is_regular() {
                EntryKind::File
            } else {
                EntryKind::Other
            };
            result.push(TrashEntry {
                trash_dir: trash_dir.clone(),
                name,
                original_path,
                deletion_date,
                kind,
                size: if kind == EntryKind::File {
                    meta.size
                } else {
                    0
                },
                meta: Some(meta),
            });
        }
    }
    result.sort_by(|a, b| {
        b.deletion_date
            .cmp(&a.deletion_date)
            .then_with(|| a.name.as_bytes().cmp(b.name.as_bytes()))
            .then_with(|| a.trash_dir.cmp(&b.trash_dir))
    });
    Ok(result)
}

/// Derive the `files/` path for a trash entry from its name and folder.
pub fn trash_files_dir(trash_dir: &Path) -> PathBuf {
    trash_dir.join("files")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn private_trash_directory_rejects_foreign_owner() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("trash");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let meta = fs::symlink_metadata(&dir).unwrap();
        let other_uid = if meta.uid() == u32::MAX {
            meta.uid() - 1
        } else {
            meta.uid() + 1
        };
        let err = validate_private_dir_for_uid(&dir, "Trash directory", other_uid)
            .expect_err("foreign-owned Trash directory must fail closed");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(err.to_string().contains("not owned"), "{err}");
        validate_private_dir_for_uid(&dir, "Trash directory", meta.uid()).unwrap();
    }
}
