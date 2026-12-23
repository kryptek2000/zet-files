//! ZET Storage Intelligence: bounded, cancellable scoped storage analysis.
//!
//! No background whole-disk index exists. Each explicit scan walks only its
//! chosen root, never follows symlinks, respects filesystem boundaries by
//! default, counts hardlinked inodes once for unique logical/allocated totals,
//! reports apparent size separately and exposes sparse-file savings honestly.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const MAX_STORAGE_DEPTH: usize = 64;
pub const MAX_STORAGE_ENTRIES: usize = 100_000;
pub const COMMAND_QUEUE_CAPACITY: usize = 8;
pub const RESULT_QUEUE_CAPACITY: usize = 64;
pub const LARGEST_LIMIT: usize = 24;
pub const EXTENSION_LIMIT: usize = 24;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageNode {
    pub id: usize,
    pub parent: Option<usize>,
    pub path: PathBuf,
    pub name: OsString,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub depth: usize,
    pub logical_bytes: u64,
    pub apparent_bytes: u64,
    pub allocated_bytes: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub hardlink_duplicates: u64,
    pub sparse_saved_bytes: u64,
    pub extension: Option<String>,
}

impl StorageNode {
    pub fn display_name(&self) -> String {
        crate::fs::sanitize_os_str(&self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionBreakdown {
    pub extension: String,
    pub files: u64,
    pub apparent_bytes: u64,
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageReport {
    pub root: PathBuf,
    pub nodes: Vec<StorageNode>,
    pub largest_files: Vec<StorageNode>,
    pub largest_dirs: Vec<StorageNode>,
    pub extensions: Vec<ExtensionBreakdown>,
    pub total_logical_bytes: u64,
    pub total_apparent_bytes: u64,
    pub total_allocated_bytes: u64,
    pub files: u64,
    pub dirs: u64,
    pub symlinks: u64,
    pub hardlink_duplicates: u64,
    pub sparse_saved_bytes: u64,
    pub cross_filesystem_skips: u64,
    pub partial: Option<String>,
    pub cancelled: bool,
}

impl Default for StorageReport {
    fn default() -> Self {
        Self {
            root: PathBuf::new(),
            nodes: Vec::new(),
            largest_files: Vec::new(),
            largest_dirs: Vec::new(),
            extensions: Vec::new(),
            total_logical_bytes: 0,
            total_apparent_bytes: 0,
            total_allocated_bytes: 0,
            files: 0,
            dirs: 0,
            symlinks: 0,
            hardlink_duplicates: 0,
            sparse_saved_bytes: 0,
            cross_filesystem_skips: 0,
            partial: None,
            cancelled: false,
        }
    }
}

impl StorageReport {
    pub fn node(&self, id: usize) -> Option<&StorageNode> {
        self.nodes.get(id)
    }
    pub fn children(&self, parent: Option<usize>) -> Vec<&StorageNode> {
        self.nodes.iter().filter(|n| n.parent == parent).collect()
    }
}

#[derive(Debug, Clone)]
pub struct StorageRequest {
    pub request_id: u64,
    pub root: PathBuf,
    pub include_hidden: bool,
    pub respect_filesystem_boundaries: bool,
    pub max_entries: usize,
    pub test_delay_per_entry: Option<Duration>,
}

#[derive(Debug, Clone)]
pub enum StorageEvent {
    Progress {
        request_id: u64,
        scanned_entries: usize,
        apparent_bytes: u64,
        partial: Option<String>,
    },
    Finished {
        request_id: u64,
        report: StorageReport,
    },
}

#[derive(Debug)]
enum StorageCommand {
    Scan(StorageRequest),
}

pub struct StorageClient {
    commands: SyncSender<StorageCommand>,
    results: Receiver<StorageEvent>,
    latest_request: Arc<AtomicU64>,
    cancel_flag: Arc<AtomicBool>,
    wake_pending: Arc<AtomicBool>,
    _worker: JoinHandle<()>,
}

impl StorageClient {
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (cmd_tx, cmd_rx) = sync_channel::<StorageCommand>(COMMAND_QUEUE_CAPACITY);
        let (res_tx, res_rx) = sync_channel::<StorageEvent>(RESULT_QUEUE_CAPACITY);
        let latest_request = Arc::new(AtomicU64::new(0));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let wake_pending = Arc::new(AtomicBool::new(false));
        let worker_latest = Arc::clone(&latest_request);
        let worker_cancel = Arc::clone(&cancel_flag);
        let worker_wake_pending = Arc::clone(&wake_pending);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let worker = thread::Builder::new()
            .name("zet-files-storage".to_string())
            .spawn(move || {
                let emitter = StorageEmitter {
                    tx: res_tx,
                    wake_pending: worker_wake_pending,
                    wake,
                };
                while let Ok(StorageCommand::Scan(request)) = cmd_rx.recv() {
                    if worker_latest.load(Ordering::Acquire) != request.request_id {
                        continue;
                    }
                    worker_cancel.store(false, Ordering::Release);
                    run_storage_scan(&request, &emitter, &worker_latest, &worker_cancel);
                }
            })
            .expect("spawn storage worker");
        Self {
            commands: cmd_tx,
            results: res_rx,
            latest_request,
            cancel_flag,
            wake_pending,
            _worker: worker,
        }
    }

    pub fn request(&self, request: StorageRequest) -> Result<(), String> {
        if !request.root.is_absolute() {
            return Err("Storage scan root must be an absolute path".to_string());
        }
        if request.max_entries == 0 {
            return Err("Storage entry limit must be positive".to_string());
        }
        self.cancel_flag.store(true, Ordering::Release);
        self.latest_request
            .store(request.request_id, Ordering::Release);
        match self.commands.try_send(StorageCommand::Scan(request)) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err("Storage worker is busy; try again".to_string()),
            Err(TrySendError::Disconnected(_)) => Err("Storage worker is unavailable".to_string()),
        }
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::Release);
        self.latest_request.store(u64::MAX, Ordering::Release);
    }

    pub fn begin_drain(&self) {
        self.wake_pending.store(false, Ordering::Release);
    }

    pub fn try_recv(&self) -> Option<StorageEvent> {
        self.results.try_recv().ok()
    }
}

impl Drop for StorageClient {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct StorageEmitter {
    tx: SyncSender<StorageEvent>,
    wake_pending: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl StorageEmitter {
    fn send(&self, event: StorageEvent) -> bool {
        if self.tx.send(event).is_err() {
            return false;
        }
        if !self.wake_pending.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
        true
    }
}

fn extension_of(path: &Path) -> Option<String> {
    path.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .filter(|e| !e.is_empty())
}

fn allocated_bytes(meta: &fs::Metadata) -> u64 {
    meta.blocks().saturating_mul(512)
}

fn run_storage_scan(
    request: &StorageRequest,
    emitter: &StorageEmitter,
    latest: &AtomicU64,
    cancel: &AtomicBool,
) {
    let request_id = request.request_id;
    let stopped = || cancel.load(Ordering::Acquire) || latest.load(Ordering::Acquire) != request_id;
    let mut report = StorageReport {
        root: request.root.clone(),
        ..StorageReport::default()
    };
    let mut partial: Vec<String> = Vec::new();
    let root_meta = match fs::symlink_metadata(&request.root) {
        Ok(m) => m,
        Err(err) => {
            report.partial = Some(format!(
                "{}: {err}",
                crate::fs::sanitize_os_str(request.root.as_os_str())
            ));
            let _ = emitter.send(StorageEvent::Finished { request_id, report });
            return;
        }
    };
    let root_dev = root_meta.dev();
    let root_is_dir = root_meta.file_type().is_dir();
    let root_name = request
        .root
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| request.root.as_os_str().to_os_string());
    report.nodes.push(StorageNode {
        id: 0,
        parent: None,
        path: request.root.clone(),
        name: root_name,
        is_dir: root_is_dir,
        is_symlink: root_meta.file_type().is_symlink(),
        depth: 0,
        logical_bytes: 0,
        apparent_bytes: 0,
        allocated_bytes: 0,
        file_count: 0,
        dir_count: 0,
        hardlink_duplicates: 0,
        sparse_saved_bytes: 0,
        extension: if root_is_dir {
            None
        } else {
            extension_of(&request.root)
        },
    });
    let mut seen_inodes: HashSet<(u64, u64)> = HashSet::new();
    let mut extension_stats: HashMap<String, ExtensionBreakdown> = HashMap::new();

    if !root_is_dir {
        let len = root_meta.len();
        let alloc = allocated_bytes(&root_meta);
        let is_first = seen_inodes.insert((root_meta.dev(), root_meta.ino()));
        let logical = if is_first { len } else { 0 };
        let allocated = if is_first { alloc } else { 0 };
        let node = &mut report.nodes[0];
        node.apparent_bytes = len;
        node.logical_bytes = logical;
        node.allocated_bytes = allocated;
        node.file_count = 1;
        if root_meta.file_type().is_symlink() {
            report.symlinks = 1;
        } else {
            report.files = 1;
        }
        if logical > allocated {
            node.sparse_saved_bytes = logical.saturating_sub(allocated);
            report.sparse_saved_bytes = node.sparse_saved_bytes;
        }
        if let Some(ext) = extension_of(&request.root) {
            extension_stats.insert(
                ext.clone(),
                ExtensionBreakdown {
                    extension: ext,
                    files: 1,
                    apparent_bytes: len,
                    logical_bytes: logical,
                    allocated_bytes: allocated,
                },
            );
        }
        report.total_logical_bytes = logical;
        report.total_apparent_bytes = len;
        report.total_allocated_bytes = allocated;
        finalize_report(&mut report, &mut extension_stats);
        let _ = emitter.send(StorageEvent::Finished { request_id, report });
        return;
    }

    // Iterative pre-order tree construction; parent indices always precede children.
    let mut stack: Vec<(PathBuf, usize, usize, u64)> = vec![(request.root.clone(), 0, 0, root_dev)];
    let mut scanned = 0usize;
    while let Some((dir_path, dir_idx, depth, dir_dev)) = stack.pop() {
        if stopped() {
            break;
        }
        if depth >= MAX_STORAGE_DEPTH {
            partial.push(format!(
                "depth limit ({MAX_STORAGE_DEPTH}) reached at {}",
                crate::fs::sanitize_os_str(dir_path.as_os_str())
            ));
            continue;
        }
        let rd = match fs::read_dir(&dir_path) {
            Ok(rd) => rd,
            Err(err) => {
                partial.push(format!(
                    "{}: {err}",
                    crate::fs::sanitize_os_str(dir_path.as_os_str())
                ));
                continue;
            }
        };
        let mut child_dirs: Vec<(PathBuf, usize, usize, u64)> = Vec::new();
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
            if scanned > request.max_entries
                || report.nodes.len() >= request.max_entries.saturating_add(1)
            {
                partial.push(format!("entry limit ({}) reached", request.max_entries));
                break;
            }
            let name = entry.file_name();
            if !request.include_hidden && name.as_bytes().first() == Some(&b'.') {
                continue;
            }
            let path = entry.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(err) => {
                    partial.push(format!("metadata: {err}"));
                    continue;
                }
            };
            let ft = meta.file_type();
            let parent = Some(dir_idx);
            let node_depth = depth + 1;
            if ft.is_symlink() {
                // Symlinks are inventoried but never followed; their target
                // path length is not storage consumed by file data.
                report.symlinks += 1;
                let idx = report.nodes.len();
                report.nodes.push(StorageNode {
                    id: idx,
                    parent,
                    path,
                    name,
                    is_dir: false,
                    is_symlink: true,
                    depth: node_depth,
                    logical_bytes: 0,
                    apparent_bytes: 0,
                    allocated_bytes: 0,
                    file_count: 0,
                    dir_count: 0,
                    hardlink_duplicates: 0,
                    sparse_saved_bytes: 0,
                    extension: None,
                });
            } else if ft.is_dir() {
                if request.respect_filesystem_boundaries && meta.dev() != dir_dev {
                    report.cross_filesystem_skips += 1;
                    partial.push(format!(
                        "filesystem boundary not crossed: {}",
                        crate::fs::sanitize_os_str(path.as_os_str())
                    ));
                    continue;
                }
                report.dirs += 1;
                let idx = report.nodes.len();
                report.nodes.push(StorageNode {
                    id: idx,
                    parent,
                    path: path.clone(),
                    name,
                    is_dir: true,
                    is_symlink: false,
                    depth: node_depth,
                    logical_bytes: 0,
                    apparent_bytes: 0,
                    allocated_bytes: 0,
                    file_count: 0,
                    dir_count: 0,
                    hardlink_duplicates: 0,
                    sparse_saved_bytes: 0,
                    extension: None,
                });
                child_dirs.push((path, idx, node_depth, meta.dev()));
            } else if ft.is_file() {
                report.files += 1;
                let len = meta.len();
                let alloc = allocated_bytes(&meta);
                let inode_key = (meta.dev(), meta.ino());
                let is_first = seen_inodes.insert(inode_key);
                if !is_first || meta.nlink() > 1 {
                    // Track duplicate hardlink paths when nlink>1. The first
                    // path owns the unique logical/allocated bytes; later paths
                    // are marked as hardlink duplicates.
                    if !is_first {
                        report.hardlink_duplicates += 1;
                    }
                }
                let logical = if is_first { len } else { 0 };
                let allocated = if is_first { alloc } else { 0 };
                let sparse_saved = if is_first {
                    len.saturating_sub(alloc)
                } else {
                    0
                };
                if sparse_saved > 0 {
                    report.sparse_saved_bytes =
                        report.sparse_saved_bytes.saturating_add(sparse_saved);
                }
                let ext = extension_of(&path);
                let stats = extension_stats
                    .entry(ext.clone().unwrap_or_else(|| "(none)".to_string()))
                    .or_insert_with(|| ExtensionBreakdown {
                        extension: ext.clone().unwrap_or_else(|| "(none)".to_string()),
                        files: 0,
                        apparent_bytes: 0,
                        logical_bytes: 0,
                        allocated_bytes: 0,
                    });
                stats.files += 1;
                stats.apparent_bytes = stats.apparent_bytes.saturating_add(len);
                stats.logical_bytes = stats.logical_bytes.saturating_add(logical);
                stats.allocated_bytes = stats.allocated_bytes.saturating_add(allocated);
                let idx = report.nodes.len();
                report.nodes.push(StorageNode {
                    id: idx,
                    parent,
                    path,
                    name,
                    is_dir: false,
                    is_symlink: false,
                    depth: node_depth,
                    logical_bytes: logical,
                    apparent_bytes: len,
                    allocated_bytes: allocated,
                    file_count: 1,
                    dir_count: 0,
                    hardlink_duplicates: u64::from(!is_first),
                    sparse_saved_bytes: sparse_saved,
                    extension: ext,
                });
            } else {
                let idx = report.nodes.len();
                report.nodes.push(StorageNode {
                    id: idx,
                    parent,
                    path,
                    name,
                    is_dir: false,
                    is_symlink: false,
                    depth: node_depth,
                    logical_bytes: 0,
                    apparent_bytes: 0,
                    allocated_bytes: 0,
                    file_count: 0,
                    dir_count: 0,
                    hardlink_duplicates: 0,
                    sparse_saved_bytes: 0,
                    extension: None,
                });
            }
            if let Some(delay) = request.test_delay_per_entry {
                thread::sleep(delay);
            }
            if scanned.is_multiple_of(128) {
                let apparent = report.nodes.iter().map(|n| n.apparent_bytes).sum::<u64>();
                let _ = emitter.send(StorageEvent::Progress {
                    request_id,
                    scanned_entries: scanned,
                    apparent_bytes: apparent,
                    partial: (!partial.is_empty()).then(|| partial.join("; ")),
                });
            }
            if scanned >= request.max_entries {
                break;
            }
        }
        // Reverse so children process in deterministic name/readdir order.
        for child in child_dirs.into_iter().rev() {
            stack.push(child);
        }
        if scanned >= request.max_entries {
            break;
        }
    }

    // Roll child totals into parents bottom-up.
    for idx in (1..report.nodes.len()).rev() {
        let (parent, logical, apparent, allocated, files, dirs, hardlinks, sparse) = {
            let n = &report.nodes[idx];
            (
                n.parent,
                n.logical_bytes,
                n.apparent_bytes,
                n.allocated_bytes,
                n.file_count,
                u64::from(n.is_dir),
                n.hardlink_duplicates,
                n.sparse_saved_bytes,
            )
        };
        if let Some(p) = parent
            && let Some(node) = report.nodes.get_mut(p)
        {
            node.logical_bytes = node.logical_bytes.saturating_add(logical);
            node.apparent_bytes = node.apparent_bytes.saturating_add(apparent);
            node.allocated_bytes = node.allocated_bytes.saturating_add(allocated);
            node.file_count = node.file_count.saturating_add(files);
            node.dir_count = node.dir_count.saturating_add(dirs);
            node.hardlink_duplicates = node.hardlink_duplicates.saturating_add(hardlinks);
            node.sparse_saved_bytes = node.sparse_saved_bytes.saturating_add(sparse);
        }
    }
    let root = &report.nodes[0];
    report.total_logical_bytes = root.logical_bytes;
    report.total_apparent_bytes = root.apparent_bytes;
    report.total_allocated_bytes = root.allocated_bytes;
    report.hardlink_duplicates = root.hardlink_duplicates;
    report.sparse_saved_bytes = root.sparse_saved_bytes;
    report.dirs += 1; // include root directory
    finalize_report(&mut report, &mut extension_stats);
    partial.sort();
    partial.dedup();
    report.partial = (!partial.is_empty()).then(|| partial.join("; "));
    report.cancelled = stopped();
    let _ = emitter.send(StorageEvent::Finished { request_id, report });
}

fn finalize_report(
    report: &mut StorageReport,
    extension_stats: &mut HashMap<String, ExtensionBreakdown>,
) {
    let mut extensions: Vec<ExtensionBreakdown> = extension_stats.values().cloned().collect();
    extensions.sort_by(|a, b| {
        b.logical_bytes
            .cmp(&a.logical_bytes)
            .then_with(|| b.apparent_bytes.cmp(&a.apparent_bytes))
            .then_with(|| a.extension.cmp(&b.extension))
    });
    extensions.truncate(EXTENSION_LIMIT);
    report.extensions = extensions;
    let mut largest_files: Vec<StorageNode> = report
        .nodes
        .iter()
        .filter(|n| !n.is_dir && !n.is_symlink)
        .cloned()
        .collect();
    largest_files.sort_by(|a, b| {
        b.apparent_bytes
            .cmp(&a.apparent_bytes)
            .then_with(|| a.path.cmp(&b.path))
    });
    largest_files.truncate(LARGEST_LIMIT);
    report.largest_files = largest_files;
    let mut largest_dirs: Vec<StorageNode> = report
        .nodes
        .iter()
        .filter(|n| n.is_dir && n.parent.is_some())
        .cloned()
        .collect();
    largest_dirs.sort_by(|a, b| {
        b.logical_bytes
            .cmp(&a.logical_bytes)
            .then_with(|| b.apparent_bytes.cmp(&a.apparent_bytes))
            .then_with(|| a.path.cmp(&b.path))
    });
    largest_dirs.truncate(LARGEST_LIMIT);
    report.largest_dirs = largest_dirs;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_report(client: &StorageClient, request_id: u64) -> StorageReport {
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        while std::time::Instant::now() < deadline {
            if let Some(StorageEvent::Finished {
                request_id: rid,
                report,
            }) = client.try_recv()
                && rid == request_id
            {
                return report;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("storage scan timed out");
    }

    #[test]
    fn reports_hierarchy_hardlinks_sparse_symlinks_and_extensions() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("a.txt"), vec![b'x'; 1000]).unwrap();
        fs::hard_link(root.join("a.txt"), root.join("sub/a-hard.txt")).unwrap();
        fs::write(root.join("b.bin"), vec![b'y'; 500]).unwrap();
        let sparse = fs::File::create(root.join("sparse.dat")).unwrap();
        sparse.set_len(1024 * 1024).unwrap();
        std::os::unix::fs::symlink(root.join("a.txt"), root.join("link")).unwrap();
        let client = StorageClient::spawn(|| {});
        client
            .request(StorageRequest {
                request_id: 1,
                root: root.to_path_buf(),
                include_hidden: false,
                respect_filesystem_boundaries: true,
                max_entries: 1000,
                test_delay_per_entry: None,
            })
            .unwrap();
        let report = wait_report(&client, 1);
        assert!(report.partial.is_none());
        assert_eq!(report.files, 4);
        assert_eq!(report.symlinks, 1);
        assert_eq!(report.hardlink_duplicates, 1);
        // Unique logical size: a.txt(1000 once) + b.bin(500) + sparse(1MiB).
        assert_eq!(report.total_logical_bytes, 1000 + 500 + 1024 * 1024);
        // Apparent counts the hardlink path as well.
        assert_eq!(report.total_apparent_bytes, 2000 + 500 + 1024 * 1024);
        assert!(report.sparse_saved_bytes > 0);
        assert!(report.nodes[0].is_dir);
        assert_eq!(report.nodes.len(), 7); // root, sub, a, hardlink, b, sparse, link
        assert!(
            report
                .extensions
                .iter()
                .any(|e| e.extension == "txt" && e.files == 2)
        );
        let largest = &report.largest_files[0];
        assert!(largest.path.ends_with("sparse.dat"));
        assert!(report.largest_dirs.iter().any(|d| d.path.ends_with("sub")));
        // Every node's parent exists and precedes it.
        for (idx, node) in report.nodes.iter().enumerate() {
            if let Some(parent) = node.parent {
                assert!(parent < idx);
            }
        }
    }

    #[test]
    fn inaccessible_root_is_honest_and_cancel_flag_works() {
        let client = StorageClient::spawn(|| {});
        client
            .request(StorageRequest {
                request_id: 1,
                root: PathBuf::from("/definitely/not/here/zf05"),
                include_hidden: false,
                respect_filesystem_boundaries: true,
                max_entries: 10,
                test_delay_per_entry: None,
            })
            .unwrap();
        let report = wait_report(&client, 1);
        assert!(report.partial.unwrap_or_default().contains("No such file"));
        assert!(report.nodes.is_empty());
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..200 {
            fs::write(tmp.path().join(format!("f{i}")), b"x").unwrap();
        }
        client
            .request(StorageRequest {
                request_id: 2,
                root: tmp.path().to_path_buf(),
                include_hidden: false,
                respect_filesystem_boundaries: true,
                max_entries: 1000,
                test_delay_per_entry: Some(Duration::from_millis(1)),
            })
            .unwrap();
        thread::sleep(Duration::from_millis(10));
        client.cancel();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut got = None;
        while std::time::Instant::now() < deadline {
            if let Some(StorageEvent::Finished {
                request_id: 2,
                report,
            }) = client.try_recv()
            {
                got = Some(report);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let report = got.expect("cancelled report");
        assert!(report.cancelled || report.files < 200);
    }
}
