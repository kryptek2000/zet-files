//! ZET Duplicate Finder: bounded, cancellable size grouping → content hashing
//! → byte-equality verification with hardlink distinction and cleanup
//! revalidation. Discovery and verification are read-only; moving selected
//! duplicates to Trash always goes through the authoritative operation engine.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const MAX_SCAN_DEPTH: usize = 16;
pub const MAX_SCAN_ENTRIES: usize = 200_000;
pub const MAX_TOTAL_HASH_BYTES: u64 = 512 * 1024 * 1024;
pub const HASH_CHUNK: usize = 256 * 1024;
pub const COMMAND_QUEUE_CAPACITY: usize = 8;
pub const RESULT_QUEUE_CAPACITY: usize = 128;

use crate::ops::RecoveryFingerprint;
use crate::ops::preconditions::{
    ContentDigest, ContentFingerprint, DuplicateCleanupItem, DuplicateCleanupPreconditions,
    DuplicateRetainedCopy, VerifiedPath,
};

pub type ContentHash = ContentDigest;

pub fn hash_file(
    path: &Path,
    max_bytes: u64,
    cancelled: &dyn Fn() -> bool,
) -> Result<ContentHash, String> {
    crate::ops::preconditions::hash_file_digest(path, max_bytes, cancelled)
}

fn bytes_equal(
    left: &Path,
    right: &Path,
    max_bytes: u64,
    cancelled: &dyn Fn() -> bool,
) -> Result<bool, String> {
    let mut a = fs::File::open(left).map_err(|e| format!("left open failed: {e}"))?;
    let mut b = fs::File::open(right).map_err(|e| format!("right open failed: {e}"))?;
    let mut ba = vec![0u8; HASH_CHUNK];
    let mut bb = vec![0u8; HASH_CHUNK];
    let mut total = 0u64;
    loop {
        if cancelled() {
            return Err("cancelled".to_string());
        }
        let ra = read_chunk(&mut a, &mut ba)?;
        let rb = read_chunk(&mut b, &mut bb)?;
        if ra != rb || ba[..ra] != bb[..rb] {
            return Ok(false);
        }
        if ra == 0 {
            return Ok(true);
        }
        total = total.saturating_add(ra as u64);
        if total > max_bytes {
            return Err(format!(
                "equality verification budget exceeded ({})",
                crate::fs::format_size_detail(max_bytes)
            ));
        }
    }
}

fn read_chunk(file: &mut fs::File, buf: &mut [u8]) -> Result<usize, String> {
    loop {
        match file.read(buf) {
            Ok(n) => return Ok(n),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("read failed: {err}")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateFile {
    pub path: PathBuf,
    pub size: u64,
    pub modified_ms: Option<u64>,
    pub dev: u64,
    pub ino: u64,
    pub nlink: u64,
}

impl DuplicateFile {
    /// True when this path shares an inode with another selected group entry
    /// (inside the group the UI marks duplicates after the first as hardlinks).
    pub fn shares_inode(&self, other: &DuplicateFile) -> bool {
        self.dev == other.dev && self.ino == other.ino
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateGroup {
    pub id: u64,
    pub size: u64,
    pub hash: ContentHash,
    pub files: Vec<DuplicateFile>,
    pub independent_copies: usize,
    pub hardlink_paths: usize,
    pub reclaimable_estimate: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DuplicateSummary {
    pub scanned_entries: usize,
    pub regular_files: usize,
    pub skipped_symlinks: usize,
    pub groups: usize,
    pub duplicate_files: usize,
    pub hardlink_paths: usize,
    pub reclaimable_estimate: u64,
    pub hash_budget_exhausted: bool,
    pub partial: Option<String>,
    pub cancelled: bool,
}

#[derive(Debug, Clone)]
pub struct DuplicateRequest {
    pub request_id: u64,
    pub roots: Vec<PathBuf>,
    pub include_hidden: bool,
    pub max_hash_bytes: u64,
    pub test_delay_per_entry: Option<Duration>,
}

#[derive(Debug, Clone)]
pub struct VerifyCandidate {
    pub group_id: u64,
    pub file: DuplicateFile,
    pub expected_hash: ContentHash,
    pub remaining_group_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateVerification {
    pub group_id: u64,
    pub path: PathBuf,
    pub original_dev: u64,
    pub original_ino: u64,
    pub size: u64,
    pub hash: ContentHash,
    pub identity: RecoveryFingerprint,
    pub content: ContentFingerprint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateRejection {
    pub group_id: u64,
    pub path: PathBuf,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub enum DuplicateEvent {
    Progress {
        request_id: u64,
        phase: &'static str,
        scanned_entries: usize,
        candidate_files: usize,
        hashed_bytes: u64,
        groups: usize,
        partial: Option<String>,
    },
    Batch {
        request_id: u64,
        groups: Vec<DuplicateGroup>,
        done: bool,
    },
    Finished {
        request_id: u64,
        summary: DuplicateSummary,
    },
    Verified {
        request_id: u64,
        verified: Vec<DuplicateVerification>,
        rejected: Vec<DuplicateRejection>,
        authorization: Option<DuplicateCleanupPreconditions>,
        cancelled: bool,
    },
}

#[derive(Debug)]
enum DuplicateCommand {
    Scan(DuplicateRequest),
    Verify {
        request_id: u64,
        candidates: Vec<VerifyCandidate>,
    },
}

pub struct DuplicateClient {
    commands: SyncSender<DuplicateCommand>,
    results: Receiver<DuplicateEvent>,
    latest_request: Arc<AtomicU64>,
    cancel_flag: Arc<AtomicBool>,
    wake_pending: Arc<AtomicBool>,
    _worker: JoinHandle<()>,
}

impl DuplicateClient {
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (cmd_tx, cmd_rx) = sync_channel::<DuplicateCommand>(COMMAND_QUEUE_CAPACITY);
        let (res_tx, res_rx) = sync_channel::<DuplicateEvent>(RESULT_QUEUE_CAPACITY);
        let latest_request = Arc::new(AtomicU64::new(0));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let wake_pending = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel_flag);
        let worker_wake_pending = Arc::clone(&wake_pending);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let worker = thread::Builder::new()
            .name("zet-files-duplicates".to_string())
            .spawn(move || {
                let emitter = DuplicateEmitter {
                    tx: res_tx,
                    wake_pending: worker_wake_pending,
                    wake,
                };
                while let Ok(command) = cmd_rx.recv() {
                    match command {
                        DuplicateCommand::Scan(request) => {
                            worker_cancel.store(false, Ordering::Release);
                            run_scan(&request, &emitter, &worker_cancel);
                        }
                        DuplicateCommand::Verify {
                            request_id,
                            candidates,
                        } => {
                            worker_cancel.store(false, Ordering::Release);
                            let stopped = || worker_cancel.load(Ordering::Acquire);
                            let (verified, rejected, authorization) =
                                verify_candidates(&candidates, &stopped);
                            let cancelled = stopped();
                            let _ = emitter.send(DuplicateEvent::Verified {
                                request_id,
                                verified,
                                rejected,
                                authorization: if cancelled { None } else { authorization },
                                cancelled,
                            });
                        }
                    }
                }
            })
            .expect("spawn duplicates worker");
        Self {
            commands: cmd_tx,
            results: res_rx,
            latest_request,
            cancel_flag,
            wake_pending,
            _worker: worker,
        }
    }

    pub fn request(&self, request: DuplicateRequest) -> Result<(), String> {
        if request.roots.is_empty() {
            return Err("Choose one or more explicit roots to scan".to_string());
        }
        if request.roots.iter().any(|r| !r.is_absolute()) {
            return Err("Duplicate Finder roots must be absolute paths".to_string());
        }
        if request.max_hash_bytes == 0 {
            return Err("Hash budget must be positive".to_string());
        }
        self.cancel_flag.store(true, Ordering::Release);
        self.latest_request
            .store(request.request_id, Ordering::Release);
        match self.commands.try_send(DuplicateCommand::Scan(request)) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err("Duplicate worker is busy; try again".to_string()),
            Err(TrySendError::Disconnected(_)) => {
                Err("Duplicate worker is unavailable".to_string())
            }
        }
    }

    pub fn verify_for_trash(
        &self,
        request_id: u64,
        candidates: Vec<VerifyCandidate>,
    ) -> Result<(), String> {
        self.latest_request.store(request_id, Ordering::Release);
        match self.commands.try_send(DuplicateCommand::Verify {
            request_id,
            candidates,
        }) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err("Duplicate worker is busy; try again".to_string()),
            Err(TrySendError::Disconnected(_)) => {
                Err("Duplicate worker is unavailable".to_string())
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

    pub fn try_recv(&self) -> Option<DuplicateEvent> {
        self.results.try_recv().ok()
    }
}

impl Drop for DuplicateClient {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct DuplicateEmitter {
    tx: SyncSender<DuplicateEvent>,
    wake_pending: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl DuplicateEmitter {
    fn send(&self, event: DuplicateEvent) -> bool {
        if self.tx.send(event).is_err() {
            return false;
        }
        if !self.wake_pending.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
        true
    }
}

fn file_identity(meta: &fs::Metadata) -> RecoveryFingerprint {
    RecoveryFingerprint {
        dev: meta.dev(),
        ino: meta.ino(),
        mode: meta.mode(),
        size: meta.len(),
        mtime_sec: meta.mtime(),
        mtime_nsec: meta.mtime_nsec(),
        ctime_sec: meta.ctime(),
        ctime_nsec: meta.ctime_nsec(),
    }
}

fn verify_candidates(
    candidates: &[VerifyCandidate],
    cancelled: &dyn Fn() -> bool,
) -> (
    Vec<DuplicateVerification>,
    Vec<DuplicateRejection>,
    Option<DuplicateCleanupPreconditions>,
) {
    let mut verified = Vec::new();
    let mut rejected = Vec::new();
    if candidates.is_empty() {
        return (verified, rejected, None);
    }
    // Group the selected cleanup set by duplicate group so one bad target
    // rejects the whole set and retained-copy assumptions are checked once.
    let mut group_ids: Vec<u64> = candidates.iter().map(|c| c.group_id).collect();
    group_ids.sort_unstable();
    group_ids.dedup();
    let mut items: Vec<DuplicateCleanupItem> = Vec::new();
    let mut retained: Vec<DuplicateRetainedCopy> = Vec::new();
    let mut failed_groups = 0usize;

    for group_id in group_ids {
        let group_candidates: Vec<&VerifyCandidate> = candidates
            .iter()
            .filter(|c| c.group_id == group_id)
            .collect();
        let selected_paths: HashSet<PathBuf> = group_candidates
            .iter()
            .map(|c| c.file.path.clone())
            .collect();
        let mut group_failed = false;
        let reject_group = |rejected: &mut Vec<DuplicateRejection>,
                            reason: &str,
                            group_candidates: &[&VerifyCandidate]| {
            for c in group_candidates {
                rejected.push(DuplicateRejection {
                    group_id,
                    path: c.file.path.clone(),
                    reason: reason.to_string(),
                });
            }
        };

        if selected_paths.len() != group_candidates.len() {
            reject_group(
                &mut rejected,
                "same path selected more than once for cleanup",
                &group_candidates,
            );
            failed_groups += 1;
            continue;
        }
        let expected_hash = group_candidates[0].expected_hash;
        if group_candidates
            .iter()
            .any(|c| c.expected_hash != expected_hash)
        {
            reject_group(
                &mut rejected,
                "ambiguous expected content hash for duplicate group",
                &group_candidates,
            );
            failed_groups += 1;
            continue;
        }

        // Every candidate must agree on the retained paths outside the whole
        // selected set. Exclude all selected paths, not just this candidate.
        let mut remaining_sets: Vec<Vec<PathBuf>> = Vec::new();
        for c in &group_candidates {
            let mut paths: Vec<PathBuf> = c
                .remaining_group_paths
                .iter()
                .filter(|p| !selected_paths.contains(*p) && *p != &c.file.path)
                .cloned()
                .collect();
            paths.sort();
            paths.dedup();
            remaining_sets.push(paths);
        }
        let retained_paths = remaining_sets.first().cloned().unwrap_or_default();
        if retained_paths.is_empty() || remaining_sets.iter().any(|set| set != &retained_paths) {
            reject_group(
                &mut rejected,
                if retained_paths.is_empty() {
                    "refused to trash the only remaining copy in the group"
                } else {
                    "ambiguous retained-copy set for selected duplicates"
                },
                &group_candidates,
            );
            failed_groups += 1;
            continue;
        }

        let mut group_verified: Vec<DuplicateVerification> = Vec::new();
        let mut group_items: Vec<DuplicateCleanupItem> = Vec::new();
        for c in &group_candidates {
            if cancelled() {
                reject_group(&mut rejected, "verification cancelled", &group_candidates);
                group_failed = true;
                break;
            }
            let meta = match fs::symlink_metadata(&c.file.path) {
                Ok(m) => m,
                Err(err) => {
                    rejected.push(DuplicateRejection {
                        group_id,
                        path: c.file.path.clone(),
                        reason: format!("file unavailable: {err}"),
                    });
                    group_failed = true;
                    continue;
                }
            };
            if !meta.file_type().is_file() {
                rejected.push(DuplicateRejection {
                    group_id,
                    path: c.file.path.clone(),
                    reason: "not a regular file".to_string(),
                });
                group_failed = true;
                continue;
            }
            if meta.dev() != c.file.dev || meta.ino() != c.file.ino || meta.len() != c.file.size {
                rejected.push(DuplicateRejection {
                    group_id,
                    path: c.file.path.clone(),
                    reason: "identity changed since duplicate discovery".to_string(),
                });
                group_failed = true;
                continue;
            }
            let before = file_identity(&meta);
            let hash = match hash_file(&c.file.path, c.file.size.max(1), cancelled) {
                Ok(hash) => hash,
                Err(err) => {
                    rejected.push(DuplicateRejection {
                        group_id,
                        path: c.file.path.clone(),
                        reason: err,
                    });
                    group_failed = true;
                    continue;
                }
            };
            if hash != expected_hash {
                rejected.push(DuplicateRejection {
                    group_id,
                    path: c.file.path.clone(),
                    reason: "content changed since duplicate discovery".to_string(),
                });
                group_failed = true;
                continue;
            }
            let after = match fs::symlink_metadata(&c.file.path) {
                Ok(m) if file_identity(&m).matches(&before) => file_identity(&m),
                _ => {
                    rejected.push(DuplicateRejection {
                        group_id,
                        path: c.file.path.clone(),
                        reason: "file changed during cleanup verification".to_string(),
                    });
                    group_failed = true;
                    continue;
                }
            };
            let content = ContentFingerprint::File {
                size: c.file.size,
                digest: expected_hash,
            };
            group_verified.push(DuplicateVerification {
                group_id,
                path: c.file.path.clone(),
                original_dev: c.file.dev,
                original_ino: c.file.ino,
                size: c.file.size,
                hash,
                identity: after.clone(),
                content: content.clone(),
            });
            group_items.push(DuplicateCleanupItem {
                group_id,
                target: VerifiedPath {
                    path: c.file.path.clone(),
                    identity: after,
                    content,
                },
                expected_digest: expected_hash,
            });
        }
        if group_failed || cancelled() {
            if group_verified.is_empty() && !group_failed {
                reject_group(&mut rejected, "verification cancelled", &group_candidates);
            }
            failed_groups += 1;
            continue;
        }

        // Choose at least one verified equal retained path outside the
        // selected set. Prefer a retained path from a different inode than
        // the selected targets when available (hardlink aliases are handled
        // by identity, and a same-inode retained alias still preserves data).
        let selected_inodes: HashSet<(u64, u64)> = group_items
            .iter()
            .map(|item| (item.target.identity.dev, item.target.identity.ino))
            .collect();
        let mut retained_choice: Option<DuplicateRetainedCopy> = None;
        let mut ordered = retained_paths.clone();
        ordered.sort_by_key(|p| {
            let different_inode = fs::symlink_metadata(p)
                .map(|m| !selected_inodes.contains(&(m.dev(), m.ino())))
                .unwrap_or(false);
            (!different_inode, p.clone())
        });
        for sibling in ordered {
            if cancelled() {
                break;
            }
            let meta = match fs::symlink_metadata(&sibling) {
                Ok(m) if m.file_type().is_file() => m,
                _ => continue,
            };
            let before = file_identity(&meta);
            let hash = match hash_file(&sibling, group_candidates[0].file.size.max(1), cancelled) {
                Ok(hash) => hash,
                Err(_) => continue,
            };
            if hash != expected_hash {
                continue;
            }
            let mut all_equal = true;
            for item in &group_items {
                let mut budget = group_candidates[0].file.size.saturating_add(1).max(1);
                match crate::ops::preconditions::verify_files_content_equal(
                    &item.target.path,
                    &sibling,
                    &mut budget,
                    cancelled,
                ) {
                    Ok(true) => {}
                    _ => {
                        all_equal = false;
                        break;
                    }
                }
            }
            if !all_equal {
                continue;
            }
            let after = match fs::symlink_metadata(&sibling) {
                Ok(m) if file_identity(&m).matches(&before) => file_identity(&m),
                _ => continue,
            };
            retained_choice = Some(DuplicateRetainedCopy {
                group_id,
                copy: VerifiedPath {
                    path: sibling,
                    identity: after,
                    content: ContentFingerprint::File {
                        size: group_candidates[0].file.size,
                        digest: expected_hash,
                    },
                },
                expected_digest: expected_hash,
            });
            break;
        }
        let Some(retained_copy) = retained_choice else {
            reject_group(
                &mut rejected,
                "no remaining verified equal copy outside the selected cleanup set",
                &group_candidates,
            );
            failed_groups += 1;
            continue;
        };
        verified.extend(group_verified);
        items.extend(group_items);
        retained.push(retained_copy);
    }

    let authorization = if failed_groups == 0
        && rejected.is_empty()
        && !cancelled()
        && verified.len() == candidates.len()
    {
        let pre = DuplicateCleanupPreconditions { items, retained };
        pre.validate_shape().ok().map(|_| pre)
    } else {
        None
    };
    (verified, rejected, authorization)
}
fn file_meta(path: &Path) -> Option<DuplicateFile> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    Some(DuplicateFile {
        path: path.to_path_buf(),
        size: meta.len(),
        modified_ms: meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64),
        dev: meta.dev(),
        ino: meta.ino(),
        nlink: meta.nlink(),
    })
}

fn run_scan(request: &DuplicateRequest, emitter: &DuplicateEmitter, cancel: &AtomicBool) {
    let request_id = request.request_id;
    let stopped = || cancel.load(Ordering::Acquire);
    let mut summary = DuplicateSummary::default();
    let mut partial: Vec<String> = Vec::new();
    let mut files_by_size: HashMap<u64, Vec<DuplicateFile>> = HashMap::new();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    let mut stack: Vec<(PathBuf, usize)> = request
        .roots
        .iter()
        .rev()
        .cloned()
        .map(|p| (p, 0))
        .collect();
    'scan: while let Some((path, depth)) = stack.pop() {
        if stopped() {
            break;
        }
        if depth > MAX_SCAN_DEPTH {
            partial.push(format!("depth limit ({MAX_SCAN_DEPTH}) reached"));
            continue;
        }
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(err) => {
                partial.push(format!(
                    "{}: {err}",
                    crate::fs::sanitize_os_str(path.as_os_str())
                ));
                continue;
            }
        };
        summary.scanned_entries += 1;
        if summary.scanned_entries > MAX_SCAN_ENTRIES {
            partial.push(format!("entry limit ({MAX_SCAN_ENTRIES}) reached"));
            break;
        }
        if meta.file_type().is_symlink() {
            summary.skipped_symlinks += 1;
            continue;
        }
        if meta.file_type().is_file() {
            if seen_paths.insert(path.clone()) {
                summary.regular_files += 1;
                if let Some(file) = file_meta(&path) {
                    files_by_size.entry(file.size).or_default().push(file);
                }
            }
            continue;
        }
        if !meta.file_type().is_dir() {
            continue;
        }
        let rd = match fs::read_dir(&path) {
            Ok(rd) => rd,
            Err(err) => {
                partial.push(format!(
                    "{}: {err}",
                    crate::fs::sanitize_os_str(path.as_os_str())
                ));
                continue;
            }
        };
        let mut children = Vec::new();
        for entry in rd {
            if stopped() {
                break 'scan;
            }
            match entry {
                Ok(entry) => {
                    let name = entry.file_name();
                    if !request.include_hidden && name.as_bytes().first() == Some(&b'.') {
                        continue;
                    }
                    let child = entry.path();
                    match entry.file_type() {
                        Ok(ft) if ft.is_dir() => children.push((child, depth + 1)),
                        Ok(ft) if ft.is_file() => {
                            let meta = match fs::symlink_metadata(&child) {
                                Ok(m) => m,
                                Err(err) => {
                                    partial.push(format!("metadata: {err}"));
                                    continue;
                                }
                            };
                            summary.scanned_entries += 1;
                            if summary.scanned_entries > MAX_SCAN_ENTRIES {
                                partial.push(format!("entry limit ({MAX_SCAN_ENTRIES}) reached"));
                                break 'scan;
                            }
                            if seen_paths.insert(child.clone()) {
                                summary.regular_files += 1;
                                files_by_size
                                    .entry(meta.len())
                                    .or_default()
                                    .push(DuplicateFile {
                                        path: child,
                                        size: meta.len(),
                                        modified_ms: meta
                                            .modified()
                                            .ok()
                                            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                                            .map(|d| d.as_millis() as u64),
                                        dev: meta.dev(),
                                        ino: meta.ino(),
                                        nlink: meta.nlink(),
                                    });
                            }
                        }
                        Ok(ft) if ft.is_symlink() => summary.skipped_symlinks += 1,
                        _ => {}
                    }
                }
                Err(err) => partial.push(format!("directory entry error: {err}")),
            }
            if let Some(delay) = request.test_delay_per_entry {
                thread::sleep(delay);
            }
        }
        for child in children.into_iter().rev() {
            stack.push(child);
        }
        if summary.scanned_entries % 128 == 0 {
            let _ = emitter.send(DuplicateEvent::Progress {
                request_id,
                phase: "scanning",
                scanned_entries: summary.scanned_entries,
                candidate_files: files_by_size
                    .values()
                    .filter(|v| v.len() > 1)
                    .map(Vec::len)
                    .sum(),
                hashed_bytes: 0,
                groups: 0,
                partial: (!partial.is_empty()).then(|| partial.join("; ")),
            });
        }
        if request.test_delay_per_entry.is_some() && request.test_delay_per_entry.unwrap().is_zero()
        {
            break;
        }
    }

    // Size-based candidates only; unique-size files are never hashed.
    let mut candidates: Vec<DuplicateFile> = files_by_size
        .into_iter()
        .filter(|(_, files)| files.len() > 1)
        .flat_map(|(_, files)| files)
        .collect();
    candidates.sort_by(|a, b| a.path.cmp(&b.path));
    let mut hash_budget = request.max_hash_bytes;
    let mut hash_results: HashMap<ContentHash, Vec<(DuplicateFile, u64)>> = HashMap::new();
    let mut hashed_bytes = 0u64;
    for file in &candidates {
        if stopped() {
            break;
        }
        let max = hash_budget.min(file.size.max(1));
        if max <= 1 && file.size > 0 {
            summary.hash_budget_exhausted = true;
            partial.push(format!(
                "hash byte budget ({}) exceeded",
                crate::fs::format_size_detail(request.max_hash_bytes)
            ));
            break;
        }
        match hash_file(&file.path, max, &stopped) {
            Ok(hash) => {
                hash_budget = hash_budget.saturating_sub(file.size);
                hashed_bytes = hashed_bytes.saturating_add(file.size);
                hash_results
                    .entry(hash)
                    .or_default()
                    .push((file.clone(), file.size));
            }
            Err(err) if err == "cancelled" => break,
            Err(err) => {
                if err.contains("hash budget") {
                    summary.hash_budget_exhausted = true;
                }
                partial.push(format!(
                    "{}: {err}",
                    crate::fs::sanitize_os_str(file.path.as_os_str())
                ));
            }
        }
    }
    let _ = emitter.send(DuplicateEvent::Progress {
        request_id,
        phase: "verifying",
        scanned_entries: summary.scanned_entries,
        candidate_files: candidates.len(),
        hashed_bytes,
        groups: 0,
        partial: (!partial.is_empty()).then(|| partial.join("; ")),
    });

    let mut groups: Vec<DuplicateGroup> = Vec::new();
    let mut next_group_id = 1u64;
    let mut hash_keys: Vec<ContentHash> = hash_results.keys().copied().collect();
    hash_keys.sort_by_key(|h| (h.a, h.b));
    for hash in hash_keys {
        if stopped() {
            break;
        }
        let bucket = hash_results.remove(&hash).unwrap_or_default();
        if bucket.len() < 2 {
            continue;
        }
        // Byte-equality verification partitions the bucket into true equal
        // content groups (protects against hash collisions/corruption).
        let mut clusters: Vec<Vec<DuplicateFile>> = Vec::new();
        for (file, _size) in bucket {
            let mut placed = false;
            for cluster in &mut clusters {
                let representative = &cluster[0];
                if file.size == representative.size
                    && bytes_equal(&file.path, &representative.path, file.size.max(1), &stopped)
                        .unwrap_or(false)
                {
                    cluster.push(file.clone());
                    placed = true;
                    break;
                }
            }
            if !placed {
                clusters.push(vec![file]);
            }
        }
        for mut cluster in clusters {
            if cluster.len() < 2 {
                continue;
            }
            cluster.sort_by(|a, b| a.path.cmp(&b.path));
            let mut inode_counts: HashMap<(u64, u64), usize> = HashMap::new();
            for f in &cluster {
                *inode_counts.entry((f.dev, f.ino)).or_default() += 1;
            }
            let independent_copies = inode_counts.len();
            let hardlink_paths = cluster.len().saturating_sub(independent_copies);
            let size = cluster[0].size;
            // Conservative reclaimable estimate: at least one independent
            // copy must remain, and extra hardlink paths in the same inode do
            // not free blocks while another link to that inode remains.
            let reclaimable_estimate = independent_copies.saturating_sub(1) as u64 * size;
            let group = DuplicateGroup {
                id: next_group_id,
                size,
                hash,
                files: cluster,
                independent_copies,
                hardlink_paths,
                reclaimable_estimate,
            };
            next_group_id += 1;
            summary.groups += 1;
            summary.duplicate_files += group.files.len();
            summary.hardlink_paths += group.hardlink_paths;
            summary.reclaimable_estimate = summary
                .reclaimable_estimate
                .saturating_add(group.reclaimable_estimate);
            groups.push(group);
        }
    }
    groups.sort_by(|a, b| {
        b.reclaimable_estimate
            .cmp(&a.reclaimable_estimate)
            .then_with(|| b.size.cmp(&a.size))
            .then_with(|| a.files[0].path.cmp(&b.files[0].path))
    });
    for chunk in groups.chunks(32) {
        let done = false;
        let _ = emitter.send(DuplicateEvent::Batch {
            request_id,
            groups: chunk.to_vec(),
            done,
        });
    }
    let _ = emitter.send(DuplicateEvent::Batch {
        request_id,
        groups: Vec::new(),
        done: true,
    });
    partial.sort();
    partial.dedup();
    summary.partial = (!partial.is_empty()).then(|| partial.join("; "));
    summary.cancelled = stopped();
    let _ = emitter.send(DuplicateEvent::Finished {
        request_id,
        summary,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_groups(
        client: &DuplicateClient,
        request_id: u64,
    ) -> (Vec<DuplicateGroup>, DuplicateSummary) {
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        let mut groups = Vec::new();
        let mut summary = None;
        while std::time::Instant::now() < deadline {
            while let Some(ev) = client.try_recv() {
                match ev {
                    DuplicateEvent::Batch {
                        request_id: rid,
                        groups: mut g,
                        ..
                    } if rid == request_id => groups.append(&mut g),
                    DuplicateEvent::Finished {
                        request_id: rid,
                        summary: s,
                    } if rid == request_id => summary = Some(s),
                    _ => {}
                }
            }
            if summary.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        (groups, summary.expect("duplicate scan finished"))
    }

    #[test]
    fn discovers_duplicates_distinguishes_hardlinks_and_rejects_changed_cleanup() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::write(root.join("a.txt"), "duplicate-content").unwrap();
        fs::write(root.join("b.txt"), "duplicate-content").unwrap();
        fs::hard_link(root.join("a.txt"), root.join("a-link.txt")).unwrap();
        fs::write(root.join("unique.txt"), "unique").unwrap();
        fs::write(root.join("c.txt"), "different").unwrap();
        std::os::unix::fs::symlink(root.join("a.txt"), root.join("link")).unwrap();
        let client = DuplicateClient::spawn(|| {});
        client
            .request(DuplicateRequest {
                request_id: 1,
                roots: vec![root.to_path_buf()],
                include_hidden: false,
                max_hash_bytes: 10 * 1024 * 1024,
                test_delay_per_entry: None,
            })
            .unwrap();
        let (groups, summary) = wait_groups(&client, 1);
        assert!(summary.partial.is_none());
        assert_eq!(groups.len(), 1);
        let group = &groups[0];
        assert_eq!(group.files.len(), 3);
        assert_eq!(group.independent_copies, 2);
        assert_eq!(group.hardlink_paths, 1);
        assert_eq!(group.size, 17);
        assert_eq!(group.reclaimable_estimate, 17);
        assert!(summary.skipped_symlinks >= 1);

        // Verification accepts unchanged files and rejects a changed/hardlink
        // target if content or remaining-copy prerequisite fails.
        let selected = group
            .files
            .iter()
            .find(|f| f.path.ends_with("b.txt"))
            .unwrap();
        let candidates = vec![VerifyCandidate {
            group_id: group.id,
            file: selected.clone(),
            expected_hash: group.hash,
            remaining_group_paths: group.files.iter().map(|f| f.path.clone()).collect(),
        }];
        client.verify_for_trash(2, candidates).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut verified = None;
        while std::time::Instant::now() < deadline {
            if let Some(DuplicateEvent::Verified {
                request_id: 2,
                verified: v,
                rejected,
                ..
            }) = client.try_recv()
            {
                assert!(rejected.is_empty(), "rejected: {rejected:?}");
                verified = Some(v);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(verified.unwrap().len(), 1);

        fs::write(root.join("b.txt"), "CHANGED-CONTENT!!").unwrap();
        let changed = group
            .files
            .iter()
            .find(|f| f.path.ends_with("b.txt"))
            .unwrap();
        client
            .verify_for_trash(
                3,
                vec![VerifyCandidate {
                    group_id: group.id,
                    file: changed.clone(),
                    expected_hash: group.hash,
                    remaining_group_paths: group.files.iter().map(|f| f.path.clone()).collect(),
                }],
            )
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut rejected = None;
        while std::time::Instant::now() < deadline {
            if let Some(DuplicateEvent::Verified {
                request_id: 3,
                verified,
                rejected: r,
                ..
            }) = client.try_recv()
            {
                assert!(verified.is_empty());
                rejected = Some(r);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!rejected.unwrap().is_empty());
    }

    #[test]
    fn rejects_cleanup_when_no_equal_sibling_remains() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        fs::write(&a, "same").unwrap();
        fs::write(&b, "same").unwrap();
        let group = DuplicateGroup {
            id: 1,
            size: 4,
            hash: hash_file(&a, 100, &|| false).unwrap(),
            files: Vec::new(),
            independent_copies: 2,
            hardlink_paths: 0,
            reclaimable_estimate: 4,
        };
        let client = DuplicateClient::spawn(|| {});
        client
            .verify_for_trash(
                1,
                vec![VerifyCandidate {
                    group_id: group.id,
                    file: file_meta(&a).unwrap(),
                    expected_hash: group.hash,
                    remaining_group_paths: vec![a.clone()],
                }],
            )
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut rejected = None;
        while std::time::Instant::now() < deadline {
            if let Some(DuplicateEvent::Verified {
                verified,
                rejected: r,
                ..
            }) = client.try_recv()
            {
                assert!(verified.is_empty());
                rejected = Some(r);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(rejected.unwrap()[0].reason.contains("only remaining copy"));
    }
}
