//! Native file/folder properties metadata and cancellable directory sizing.
//! All metadata reads run off the UI thread. Symlinks are never followed during
//! recursive sizing; inaccessible/vanished entries are counted and reported.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::SystemTime;

pub const COMMAND_QUEUE_CAPACITY: usize = 16;
pub const RESULT_QUEUE_CAPACITY: usize = 64;
pub const MAX_DIR_ENTRIES: u64 = 1_000_000;
pub const MAX_DIR_DEPTH: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirSizeState {
    NotDirectory,
    Calculating,
    Complete {
        bytes: u64,
        files: u64,
        folders: u64,
        inaccessible: u64,
        truncated: bool,
    },
    Incomplete {
        bytes: u64,
        files: u64,
        folders: u64,
        inaccessible: u64,
        reason: String,
    },
}

#[derive(Debug, Clone)]
pub struct PropertiesData {
    pub path: PathBuf,
    pub name: OsString,
    pub kind_label: String,
    pub original_path: PathBuf,
    pub symlink_target: Option<OsString>,
    pub symlink_target_exists: Option<bool>,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub owner: String,
    pub group: String,
    pub modified: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    pub changed: Option<SystemTime>,
    pub inode: u64,
    pub dev: u64,
    pub nlink: u64,
    pub logical_size: u64,
    pub dir_size: DirSizeState,
    pub is_dir: bool,
}

impl PropertiesData {
    pub fn display_name(&self) -> String {
        if self.name.as_os_str().is_empty() {
            "/".to_string()
        } else {
            crate::fs::sanitize_os_str(&self.name)
        }
    }
}

fn kind_label(meta: &fs::Metadata, name: &OsStr) -> String {
    let kind = if meta.file_type().is_symlink() {
        crate::fs::EntryKind::Symlink
    } else if meta.is_dir() {
        crate::fs::EntryKind::Directory
    } else if meta.is_file() {
        crate::fs::EntryKind::File
    } else {
        crate::fs::EntryKind::Other
    };
    crate::fs::kind_label(kind, name, Some(meta.mode() & 0o7777)).to_string()
}

fn lookup_name(path: &str, id: u32) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    for line in text.lines() {
        let mut parts = line.split(':');
        let name = parts.next()?;
        let _password = parts.next();
        let Some(field_id) = parts.next() else {
            continue;
        };
        if field_id.parse::<u32>().ok() == Some(id) {
            return Some(name.to_string());
        }
    }
    None
}

pub fn read_basic(path: &Path) -> Result<PropertiesData, String> {
    let meta =
        fs::symlink_metadata(path).map_err(|err| format!("Properties unavailable: {err}"))?;
    let name = path
        .file_name()
        .map(OsStr::to_os_string)
        .unwrap_or_default();
    let is_dir = meta.is_dir();
    let symlink_target = if meta.file_type().is_symlink() {
        fs::read_link(path).ok().map(PathBuf::into_os_string)
    } else {
        None
    };
    let symlink_target_exists = symlink_target.as_ref().map(|_| fs::metadata(path).is_ok());
    let uid = meta.uid();
    let gid = meta.gid();
    let owner = lookup_name("/etc/passwd", uid)
        .map(|name| format!("{name} ({uid})"))
        .unwrap_or_else(|| format!("uid {uid}"));
    let group = lookup_name("/etc/group", gid)
        .map(|name| format!("{name} ({gid})"))
        .unwrap_or_else(|| format!("gid {gid}"));
    let changed = unix_time(meta.ctime(), meta.ctime_nsec());
    Ok(PropertiesData {
        path: path.to_path_buf(),
        name,
        kind_label: kind_label(&meta, path.file_name().unwrap_or(OsStr::new(""))),
        original_path: path.to_path_buf(),
        symlink_target,
        symlink_target_exists,
        mode: meta.mode() & 0o7777,
        uid,
        gid,
        owner,
        group,
        modified: unix_time(meta.mtime(), meta.mtime_nsec()),
        accessed: unix_time(meta.atime(), meta.atime_nsec()),
        changed,
        inode: meta.ino(),
        dev: meta.dev(),
        nlink: meta.nlink(),
        logical_size: meta.len(),
        dir_size: if is_dir {
            DirSizeState::Calculating
        } else {
            DirSizeState::NotDirectory
        },
        is_dir,
    })
}

fn unix_time(secs: i64, nsec: i64) -> Option<SystemTime> {
    if secs >= 0 {
        Some(SystemTime::UNIX_EPOCH + std::time::Duration::new(secs as u64, nsec.max(0) as u32))
    } else {
        SystemTime::UNIX_EPOCH
            .checked_sub(std::time::Duration::new((-secs) as u64, nsec.max(0) as u32))
    }
}

/// Recursive directory size calculation with bounded traversal and
/// cancellation checks. Never follows symlinks; inaccessible or vanished
/// entries are counted rather than silently ignored.
pub fn collect_dir_size(
    root: &Path,
    cancel: &dyn Fn() -> bool,
    max_entries: u64,
    max_depth: usize,
) -> Result<DirSizeState, String> {
    let mut bytes = 0u64;
    let mut files = 0u64;
    let mut folders = 0u64;
    let mut inaccessible = 0u64;
    let mut entries_seen = 0u64;
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        if cancel() {
            return Err("cancelled".to_string());
        }
        if depth > max_depth {
            let _ = inaccessible;
            return Ok(DirSizeState::Incomplete {
                bytes,
                files,
                folders,
                inaccessible,
                reason: "folder tree exceeds depth limit".to_string(),
            });
        }
        let read = match fs::read_dir(&dir) {
            Ok(read) => read,
            Err(_) => {
                inaccessible = inaccessible.saturating_add(1);
                continue;
            }
        };
        for entry in read {
            if cancel() {
                return Err("cancelled".to_string());
            }
            entries_seen = entries_seen.saturating_add(1);
            if entries_seen > max_entries {
                return Ok(DirSizeState::Incomplete {
                    bytes,
                    files,
                    folders,
                    inaccessible,
                    reason: format!("entry limit reached ({max_entries})"),
                });
            }
            let Ok(entry) = entry else {
                inaccessible = inaccessible.saturating_add(1);
                continue;
            };
            let path = entry.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(_) => {
                    inaccessible = inaccessible.saturating_add(1);
                    continue;
                }
            };
            if meta.file_type().is_symlink() {
                // Symlinks are counted as entries but never followed or summed.
                files = files.saturating_add(0);
            } else if meta.is_dir() {
                folders = folders.saturating_add(1);
                stack.push((path, depth + 1));
            } else if meta.is_file() {
                files = files.saturating_add(1);
                bytes = bytes.saturating_add(meta.len());
            } else {
                inaccessible = inaccessible.saturating_add(1);
            }
        }
    }
    Ok(DirSizeState::Complete {
        bytes,
        files,
        folders,
        inaccessible,
        truncated: false,
    })
}

#[derive(Debug)]
enum PropsCommand {
    Inspect { request_id: u64, path: PathBuf },
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum PropertiesEvent {
    Basic {
        request_id: u64,
        path: PathBuf,
        result: Result<PropertiesData, String>,
    },
    Sized {
        request_id: u64,
        path: PathBuf,
        state: DirSizeState,
    },
}

pub struct PropertiesClient {
    commands: SyncSender<PropsCommand>,
    results: Receiver<PropertiesEvent>,
    latest_request: Arc<AtomicU64>,
    wake_pending: Arc<AtomicBool>,
    _worker: JoinHandle<()>,
}

impl PropertiesClient {
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (cmd_tx, cmd_rx) = sync_channel::<PropsCommand>(COMMAND_QUEUE_CAPACITY);
        let (res_tx, res_rx) = sync_channel::<PropertiesEvent>(RESULT_QUEUE_CAPACITY);
        let latest_request = Arc::new(AtomicU64::new(0));
        let wake_pending = Arc::new(AtomicBool::new(false));
        let worker_latest = Arc::clone(&latest_request);
        let worker_wake_pending = Arc::clone(&wake_pending);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let worker = thread::Builder::new()
            .name("zet-files-properties".to_string())
            .spawn(move || {
                let send = |event: PropertiesEvent| {
                    if res_tx.send(event).is_ok()
                        && !worker_wake_pending.swap(true, Ordering::AcqRel)
                    {
                        wake();
                    }
                };
                while let Ok(PropsCommand::Inspect { request_id, path }) = cmd_rx.recv() {
                    let is_current = || worker_latest.load(Ordering::Acquire) == request_id;
                    if !is_current() {
                        continue;
                    }
                    match read_basic(&path) {
                        Ok(data) => {
                            let is_dir = data.is_dir;
                            if is_current() {
                                send(PropertiesEvent::Basic {
                                    request_id,
                                    path: path.clone(),
                                    result: Ok(data),
                                });
                            }
                            if is_dir && is_current() {
                                let cancel = || !is_current();
                                let state = match collect_dir_size(
                                    &path,
                                    &cancel,
                                    MAX_DIR_ENTRIES,
                                    MAX_DIR_DEPTH,
                                ) {
                                    Ok(state) => state,
                                    Err(_) => continue,
                                };
                                if is_current() {
                                    send(PropertiesEvent::Sized {
                                        request_id,
                                        path,
                                        state,
                                    });
                                }
                            }
                        }
                        Err(err) => {
                            if is_current() {
                                send(PropertiesEvent::Basic {
                                    request_id,
                                    path,
                                    result: Err(err),
                                });
                            }
                        }
                    }
                }
            })
            .expect("spawn properties worker");
        Self {
            commands: cmd_tx,
            results: res_rx,
            latest_request,
            wake_pending,
            _worker: worker,
        }
    }

    pub fn inspect(&self, request_id: u64, path: PathBuf) -> Result<(), String> {
        self.latest_request.store(request_id, Ordering::Release);
        match self
            .commands
            .try_send(PropsCommand::Inspect { request_id, path })
        {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err("Properties worker is busy; try again".to_string()),
            Err(TrySendError::Disconnected(_)) => {
                Err("Properties worker is unavailable".to_string())
            }
        }
    }

    pub fn cancel(&self) {
        self.latest_request.store(u64::MAX, Ordering::Release);
    }

    pub fn begin_drain(&self) {
        self.wake_pending.store(false, Ordering::Release);
    }

    pub fn try_recv(&self) -> Option<PropertiesEvent> {
        self.results.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn reads_metadata_distinguishes_symlinks_and_sizes_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("tree");
        fs::create_dir_all(dir.join("nested")).unwrap();
        fs::write(dir.join("a.txt"), b"12345").unwrap();
        fs::write(dir.join("nested/b.txt"), b"abcdef").unwrap();
        symlink("a.txt", dir.join("link")).unwrap();
        symlink("missing-target", dir.join("dangling")).unwrap();

        let mut data = read_basic(&dir).unwrap();
        assert!(data.is_dir);
        assert_eq!(data.kind_label, "Folder");
        assert!(data.owner.contains(&data.uid.to_string()) || data.owner.starts_with("uid "));
        assert_eq!(data.dir_size, DirSizeState::Calculating);
        let state = collect_dir_size(&dir, &|| false, 10_000, 32).unwrap();
        data.dir_size = state.clone();
        match state {
            DirSizeState::Complete {
                bytes,
                files,
                folders,
                inaccessible,
                ..
            } => {
                assert_eq!(bytes, 11, "symlinks are not followed or summed");
                assert_eq!(files, 2);
                assert_eq!(folders, 1);
                assert_eq!(inaccessible, 0);
            }
            other => panic!("unexpected state: {other:?}"),
        }

        let file = read_basic(&dir.join("a.txt")).unwrap();
        assert_eq!(file.kind_label, "Text document");
        assert_eq!(file.logical_size, 5);
        assert_eq!(file.dir_size, DirSizeState::NotDirectory);
        let link = read_basic(&dir.join("dangling")).unwrap();
        assert_eq!(link.kind_label, "Symbolic link");
        assert_eq!(
            link.symlink_target.as_deref(),
            Some(OsStr::new("missing-target"))
        );
        assert_eq!(link.symlink_target_exists, Some(false));
        assert_eq!(link.dir_size, DirSizeState::NotDirectory);
        assert!(read_basic(&tmp.path().join("missing")).is_err());
    }

    #[test]
    fn directory_sizing_is_cancellable_and_reports_limits_and_inaccessible() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("many");
        fs::create_dir_all(&dir).unwrap();
        for i in 0..10 {
            fs::write(dir.join(format!("f{i}.txt")), b"x").unwrap();
        }
        use std::sync::atomic::{AtomicU64, Ordering};
        let calls = AtomicU64::new(0);
        let err = collect_dir_size(
            &dir,
            &|| calls.fetch_add(1, Ordering::Relaxed) >= 2,
            10_000,
            32,
        )
        .unwrap_err();
        assert_eq!(err, "cancelled");
        let limited = collect_dir_size(&dir, &|| false, 3, 32).unwrap();
        assert!(matches!(
            limited,
            DirSizeState::Incomplete { reason, .. } if reason.contains("entry limit")
        ));
        // Inaccessible directory is reported honestly (when not running as root).
        if unsafe { libc::geteuid() } != 0 {
            let locked = tmp.path().join("locked");
            fs::create_dir_all(&locked).unwrap();
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
            let state = collect_dir_size(&locked, &|| false, 100, 32).unwrap();
            match state {
                DirSizeState::Complete { inaccessible, .. } => assert!(inaccessible >= 1),
                other => panic!("unexpected {other:?}"),
            }
            let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o700));
        }
    }
}
