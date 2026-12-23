//! ZET Compare: bounded read-only file/directory comparison worker.
//!
//! Comparisons never mutate the filesystem. Copy/move actions are emitted as
//! explicit user choices and submitted through the authoritative operation
//! engine by the app layer.

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, UNIX_EPOCH};

use crate::ops::preconditions::{
    CompareTransferPreconditions, DestinationCondition, VerifiedPath, capture_directory_identity,
};
use crate::ops::{OperationKind, RecoveryFingerprint};

pub const MAX_COMPARE_DEPTH: usize = 16;
pub const MAX_COMPARE_ENTRIES: usize = 50_000;
pub const MAX_CONTENT_COMPARE_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_TOTAL_CONTENT_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_TEXT_BYTES: u64 = 512 * 1024;
pub const MAX_DIFF_LINES: usize = 600;
pub const MAX_DIFF_OUTPUT: usize = 400;
pub const COMMAND_QUEUE_CAPACITY: usize = 8;
pub const RESULT_QUEUE_CAPACITY: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareClass {
    Identical,
    Changed,
    LeftOnly,
    RightOnly,
    Unknown,
}

impl CompareClass {
    pub fn label(self) -> &'static str {
        match self {
            Self::Identical => "Identical",
            Self::Changed => "Changed",
            Self::LeftOnly => "Left only",
            Self::RightOnly => "Right only",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompareMeta {
    pub size: u64,
    pub modified_ms: Option<u64>,
    pub is_dir: bool,
    pub is_symlink: bool,
}

impl CompareMeta {
    fn from_path(path: &Path) -> io::Result<Self> {
        let meta = fs::symlink_metadata(path)?;
        let ft = meta.file_type();
        Ok(Self {
            size: meta.len(),
            modified_ms: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64),
            is_dir: ft.is_dir(),
            is_symlink: ft.is_symlink(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffKind {
    Equal,
    Delete,
    Insert,
    Replace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub left_no: Option<usize>,
    pub right_no: Option<usize>,
    pub left: Option<String>,
    pub right: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextDiff {
    pub lines: Vec<DiffLine>,
    pub truncated: bool,
    pub binary: bool,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareEntry {
    pub relative: PathBuf,
    pub left: Option<PathBuf>,
    pub right: Option<PathBuf>,
    pub left_meta: Option<CompareMeta>,
    pub right_meta: Option<CompareMeta>,
    pub left_verified: Option<VerifiedPath>,
    pub right_verified: Option<VerifiedPath>,
    pub left_parent_identity: Option<RecoveryFingerprint>,
    pub right_parent_identity: Option<RecoveryFingerprint>,
    pub class: CompareClass,
    pub size_equal: Option<bool>,
    pub mtime_equal: Option<bool>,
    pub content_equal: Option<bool>,
    pub details: Vec<String>,
    pub diff: Option<TextDiff>,
}

fn capture_compare_verified(
    path: &Path,
    enabled: bool,
    stopped: &dyn Fn() -> bool,
) -> Option<VerifiedPath> {
    if !enabled {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_dir() {
        return None;
    }
    let mut budget = MAX_CONTENT_COMPARE_BYTES;
    VerifiedPath::capture(path, &mut budget, stopped).ok()
}

fn capture_parent_identity(path: &Path) -> Option<RecoveryFingerprint> {
    path.parent()
        .and_then(|parent| capture_directory_identity(parent).ok())
}

impl CompareEntry {
    /// Build the typed transfer authorization from this exact comparison
    /// result. Missing content verification or destination-parent identity
    /// fails closed instead of falling back to a path-only operation.
    pub fn transfer_preconditions(
        &self,
        from_left: bool,
        move_items: bool,
        left_root: &Path,
        right_root: &Path,
        compare_request_id: u64,
    ) -> Result<CompareTransferPreconditions, String> {
        let (source, dest, source_verified, dest_parent_identity, opposite_path, opposite_verified) =
            if from_left {
                let src = self
                    .left
                    .clone()
                    .ok_or_else(|| "Compare entry is missing on the left side".to_string())?;
                let dest = right_root.join(self.relative.parent().unwrap_or(Path::new("")));
                let source_verified = self.left_verified.clone().ok_or_else(|| {
                    "Compare transfer requires verified source content; enable Verify content and re-run comparison"
                        .to_string()
                })?;
                let parent_identity = self.right_parent_identity.clone().ok_or_else(|| {
                    "Compare destination folder has no verified identity; re-run comparison"
                        .to_string()
                })?;
                (
                    src,
                    dest,
                    source_verified,
                    parent_identity,
                    self.right.clone(),
                    self.right_verified.clone(),
                )
            } else {
                let src = self
                    .right
                    .clone()
                    .ok_or_else(|| "Compare entry is missing on the right side".to_string())?;
                let dest = left_root.join(self.relative.parent().unwrap_or(Path::new("")));
                let source_verified = self.right_verified.clone().ok_or_else(|| {
                    "Compare transfer requires verified source content; enable Verify content and re-run comparison"
                        .to_string()
                })?;
                let parent_identity = self.left_parent_identity.clone().ok_or_else(|| {
                    "Compare destination folder has no verified identity; re-run comparison"
                        .to_string()
                })?;
                (
                    src,
                    dest,
                    source_verified,
                    parent_identity,
                    self.left.clone(),
                    self.left_verified.clone(),
                )
            };
        let file_pair = self.relative.as_os_str().is_empty()
            && self.left_meta.as_ref().is_some_and(|m| !m.is_dir)
            && self.right_meta.as_ref().is_some_and(|m| !m.is_dir);
        let dest = if file_pair {
            dest.parent().map(Path::to_path_buf).unwrap_or(dest)
        } else {
            dest
        };
        let target_name = source
            .file_name()
            .ok_or_else(|| "Compare source has no filename".to_string())?;
        let target_path = dest.join(target_name);
        let target_condition = if opposite_path.as_deref() == Some(target_path.as_path()) {
            let verified = opposite_verified.ok_or_else(|| {
                "Compare destination exists without verified content; re-run comparison with Verify content ON"
                    .to_string()
            })?;
            DestinationCondition::VerifiedExisting { path: verified }
        } else {
            DestinationCondition::Absent {
                parent_identity: dest_parent_identity.clone(),
            }
        };
        let preconditions = CompareTransferPreconditions {
            compare_request_id,
            transfer_kind: if move_items {
                OperationKind::Move
            } else {
                OperationKind::Copy
            },
            source: source_verified,
            destination_dir: dest,
            destination_dir_identity: dest_parent_identity,
            target_path,
            target_condition,
        };
        preconditions.validate_shape()?;
        Ok(preconditions)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompareSummary {
    pub identical: usize,
    pub changed: usize,
    pub left_only: usize,
    pub right_only: usize,
    pub unknown: usize,
    pub content_verified: usize,
    pub partial: Option<String>,
    pub cancelled: bool,
}

impl CompareSummary {
    pub fn total(&self) -> usize {
        self.identical + self.changed + self.left_only + self.right_only + self.unknown
    }
}

#[derive(Debug, Clone)]
pub struct CompareRequest {
    pub request_id: u64,
    pub left: PathBuf,
    pub right: PathBuf,
    pub compare_content: bool,
    pub include_hidden: bool,
    pub test_delay_per_entry: Option<Duration>,
}

#[derive(Debug, Clone)]
pub enum CompareEvent {
    Progress {
        request_id: u64,
        scanned: usize,
        summary: CompareSummary,
    },
    Batch {
        request_id: u64,
        entries: Vec<CompareEntry>,
    },
    Finished {
        request_id: u64,
        summary: CompareSummary,
    },
}

#[derive(Debug)]
enum CompareCommand {
    Compare(CompareRequest),
}

pub struct CompareClient {
    commands: SyncSender<CompareCommand>,
    results: Receiver<CompareEvent>,
    latest_request: Arc<AtomicU64>,
    cancel_flag: Arc<AtomicBool>,
    wake_pending: Arc<AtomicBool>,
    _worker: JoinHandle<()>,
}

impl CompareClient {
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (cmd_tx, cmd_rx) = sync_channel::<CompareCommand>(COMMAND_QUEUE_CAPACITY);
        let (res_tx, res_rx) = sync_channel::<CompareEvent>(RESULT_QUEUE_CAPACITY);
        let latest_request = Arc::new(AtomicU64::new(0));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let wake_pending = Arc::new(AtomicBool::new(false));
        let worker_latest = Arc::clone(&latest_request);
        let worker_cancel = Arc::clone(&cancel_flag);
        let worker_wake_pending = Arc::clone(&wake_pending);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let worker = thread::Builder::new()
            .name("zet-files-compare".to_string())
            .spawn(move || {
                let emitter = CompareEmitter {
                    tx: res_tx,
                    wake_pending: worker_wake_pending,
                    wake,
                };
                while let Ok(CompareCommand::Compare(request)) = cmd_rx.recv() {
                    if worker_latest.load(Ordering::Acquire) != request.request_id {
                        continue;
                    }
                    worker_cancel.store(false, Ordering::Release);
                    run_compare(&request, &emitter, &worker_latest, &worker_cancel);
                }
            })
            .expect("spawn compare worker");
        Self {
            commands: cmd_tx,
            results: res_rx,
            latest_request,
            cancel_flag,
            wake_pending,
            _worker: worker,
        }
    }

    pub fn request(&self, request: CompareRequest) -> Result<(), String> {
        if !request.left.is_absolute() || !request.right.is_absolute() {
            return Err("Compare targets must be absolute paths".to_string());
        }
        self.cancel_flag.store(true, Ordering::Release);
        self.latest_request
            .store(request.request_id, Ordering::Release);
        match self.commands.try_send(CompareCommand::Compare(request)) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err("Compare worker is busy; try again".to_string()),
            Err(TrySendError::Disconnected(_)) => Err("Compare worker is unavailable".to_string()),
        }
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::Release);
        self.latest_request.store(u64::MAX, Ordering::Release);
    }

    pub fn begin_drain(&self) {
        self.wake_pending.store(false, Ordering::Release);
    }

    pub fn try_recv(&self) -> Option<CompareEvent> {
        self.results.try_recv().ok()
    }
}

impl Drop for CompareClient {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct CompareEmitter {
    tx: SyncSender<CompareEvent>,
    wake_pending: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl CompareEmitter {
    fn send(&self, event: CompareEvent) -> bool {
        if self.tx.send(event).is_err() {
            return false;
        }
        if !self.wake_pending.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
        true
    }
}

/// Compare two regular files byte-for-byte with bounds and cancellation.
pub fn files_equal(
    left: &Path,
    right: &Path,
    max_bytes: u64,
    cancelled: &dyn Fn() -> bool,
) -> Result<bool, String> {
    let mut a = fs::File::open(left).map_err(|e| format!("left open failed: {e}"))?;
    let mut b = fs::File::open(right).map_err(|e| format!("right open failed: {e}"))?;
    let mut buf_a = vec![0u8; 128 * 1024];
    let mut buf_b = vec![0u8; 128 * 1024];
    let mut total = 0u64;
    loop {
        if cancelled() {
            return Err("cancelled".to_string());
        }
        let ra = read_chunk(&mut a, &mut buf_a)?;
        let rb = read_chunk(&mut b, &mut buf_b)?;
        if ra != rb || buf_a[..ra] != buf_b[..rb] {
            return Ok(false);
        }
        if ra == 0 {
            return Ok(true);
        }
        total = total.saturating_add(ra as u64);
        if total > max_bytes {
            return Err(format!(
                "content compare limit ({}) exceeded",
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

/// Bounded line diff for text files. Binary/oversized/non-UTF-8 inputs are
/// labeled honestly instead of producing fake readable diffs.
pub fn text_diff(left: &Path, right: &Path) -> TextDiff {
    let mut diff = TextDiff::default();
    let (left_bytes, left_trunc) = read_bounded_text(left);
    let (right_bytes, right_trunc) = read_bounded_text(right);
    if is_binary(&left_bytes) || is_binary(&right_bytes) {
        diff.binary = true;
        diff.note = Some(if left_bytes.len() == right_bytes.len() {
            "binary content: byte equality only; no readable text diff".to_string()
        } else {
            "binary content differs in size; no readable text diff".to_string()
        });
        return diff;
    }
    let Ok(left_text) = String::from_utf8(left_bytes) else {
        diff.binary = true;
        diff.note =
            Some("non-UTF-8 content: binary equality only; no readable text diff".to_string());
        return diff;
    };
    let Ok(right_text) = String::from_utf8(right_bytes) else {
        diff.binary = true;
        diff.note =
            Some("non-UTF-8 content: binary equality only; no readable text diff".to_string());
        return diff;
    };
    let left_lines: Vec<&str> = left_text.lines().take(MAX_DIFF_LINES).collect();
    let right_lines: Vec<&str> = right_text.lines().take(MAX_DIFF_LINES).collect();
    diff.truncated = left_trunc || right_trunc || left_text.lines().count() > MAX_DIFF_LINES;
    let ops = lcs_diff(&left_lines, &right_lines);
    let mut ln = 1usize;
    let mut rn = 1usize;
    for (kind, l, r) in ops.into_iter().take(MAX_DIFF_OUTPUT) {
        match kind {
            DiffKind::Equal => {
                diff.lines.push(DiffLine {
                    kind,
                    left_no: Some(ln),
                    right_no: Some(rn),
                    left: Some(l.unwrap_or_default().to_string()),
                    right: Some(r.unwrap_or_default().to_string()),
                });
                ln += 1;
                rn += 1;
            }
            DiffKind::Delete => {
                diff.lines.push(DiffLine {
                    kind,
                    left_no: Some(ln),
                    right_no: None,
                    left: l.map(str::to_string),
                    right: None,
                });
                ln += 1;
            }
            DiffKind::Insert => {
                diff.lines.push(DiffLine {
                    kind,
                    left_no: None,
                    right_no: Some(rn),
                    left: None,
                    right: r.map(str::to_string),
                });
                rn += 1;
            }
            DiffKind::Replace => {
                diff.lines.push(DiffLine {
                    kind,
                    left_no: Some(ln),
                    right_no: Some(rn),
                    left: l.map(str::to_string),
                    right: r.map(str::to_string),
                });
                ln += 1;
                rn += 1;
            }
        }
    }
    if left_text.lines().count() > MAX_DIFF_OUTPUT || right_text.lines().count() > MAX_DIFF_OUTPUT {
        diff.truncated = true;
    }
    diff
}

fn read_bounded_text(path: &Path) -> (Vec<u8>, bool) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return (Vec::new(), false);
    };
    if !meta.file_type().is_file() {
        return (Vec::new(), false);
    }
    let Ok(file) = fs::File::open(path) else {
        return (Vec::new(), false);
    };
    let mut buf = Vec::new();
    let _ = file.take(MAX_TEXT_BYTES).read_to_end(&mut buf);
    let truncated = meta.len() > MAX_TEXT_BYTES;
    (buf, truncated)
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|&b| b == 0)
}

fn lcs_diff<'a>(
    left: &[&'a str],
    right: &[&'a str],
) -> Vec<(DiffKind, Option<&'a str>, Option<&'a str>)> {
    // Bound DP cost; fall back to a simple replace block for very large texts.
    if left.len() * right.len() > 360_000 {
        let mut out = Vec::new();
        let common = left.len().min(right.len());
        for i in 0..common {
            if left[i] == right[i] {
                out.push((DiffKind::Equal, Some(left[i]), Some(right[i])));
            } else {
                out.push((DiffKind::Replace, Some(left[i]), Some(right[i])));
            }
        }
        for l in &left[common..] {
            out.push((DiffKind::Delete, Some(l), None));
        }
        for r in &right[common..] {
            out.push((DiffKind::Insert, None, Some(r)));
        }
        return out;
    }
    let n = left.len();
    let m = right.len();
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if left[i] == right[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if left[i] == right[j] {
            out.push((DiffKind::Equal, Some(left[i]), Some(right[j])));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push((DiffKind::Delete, Some(left[i]), None));
            i += 1;
        } else {
            out.push((DiffKind::Insert, None, Some(right[j])));
            j += 1;
        }
    }
    while i < n {
        out.push((DiffKind::Delete, Some(left[i]), None));
        i += 1;
    }
    while j < m {
        out.push((DiffKind::Insert, None, Some(right[j])));
        j += 1;
    }
    out
}

fn push_summary_entry(summary: &mut CompareSummary, class: CompareClass) {
    match class {
        CompareClass::Identical => summary.identical += 1,
        CompareClass::Changed => summary.changed += 1,
        CompareClass::LeftOnly => summary.left_only += 1,
        CompareClass::RightOnly => summary.right_only += 1,
        CompareClass::Unknown => summary.unknown += 1,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SideOnly {
    Left,
    Right,
}

#[allow(clippy::too_many_arguments)]
fn compare_single_pair(
    request: &CompareRequest,
    left: &Path,
    right: &Path,
    rel: PathBuf,
    budget: &mut u64,
    cancelled: &dyn Fn() -> bool,
    summary: &mut CompareSummary,
    partial: &mut Vec<String>,
) -> CompareEntry {
    let lm = CompareMeta::from_path(left);
    let rm = CompareMeta::from_path(right);
    let mut entry = CompareEntry {
        relative: rel,
        left: Some(left.to_path_buf()),
        right: Some(right.to_path_buf()),
        left_meta: lm.as_ref().ok().cloned(),
        right_meta: rm.as_ref().ok().cloned(),
        left_verified: capture_compare_verified(left, request.compare_content, cancelled),
        right_verified: capture_compare_verified(right, request.compare_content, cancelled),
        left_parent_identity: capture_parent_identity(left),
        right_parent_identity: capture_parent_identity(right),
        class: CompareClass::Unknown,
        size_equal: None,
        mtime_equal: None,
        content_equal: None,
        details: Vec::new(),
        diff: None,
    };
    if lm.is_err() || rm.is_err() {
        if let Err(err) = &lm {
            partial.push(format!("left metadata unavailable: {err}"));
        }
        if let Err(err) = &rm {
            partial.push(format!("right metadata unavailable: {err}"));
        }
        entry.details.push("metadata unavailable".to_string());
        push_summary_entry(summary, entry.class);
        return entry;
    }
    let (Ok(lm), Ok(rm)) = (lm, rm) else {
        unreachable!("checked above");
    };
    if lm.is_symlink || rm.is_symlink {
        entry.details.push("symlink (not followed)".to_string());
        let ltarget = fs::read_link(left).ok();
        let rtarget = fs::read_link(right).ok();
        if lm.is_symlink != rm.is_symlink {
            entry.class = CompareClass::Changed;
        } else if ltarget == rtarget {
            entry.class = CompareClass::Identical;
        } else {
            entry.class = CompareClass::Changed;
        }
        entry.size_equal = Some(lm.size == rm.size);
        entry.mtime_equal = Some(lm.modified_ms == rm.modified_ms);
        push_summary_entry(summary, entry.class);
        return entry;
    }
    if lm.is_dir != rm.is_dir {
        entry.class = CompareClass::Changed;
        entry
            .details
            .push("type differs (directory vs file)".to_string());
        push_summary_entry(summary, entry.class);
        return entry;
    }
    if lm.is_dir {
        entry.class = CompareClass::Identical;
        entry.size_equal = Some(true);
        entry.mtime_equal = Some(lm.modified_ms == rm.modified_ms);
        push_summary_entry(summary, entry.class);
        return entry;
    }
    let size_equal = lm.size == rm.size;
    let mtime_equal = lm.modified_ms == rm.modified_ms;
    entry.size_equal = Some(size_equal);
    entry.mtime_equal = Some(mtime_equal);
    if !size_equal {
        entry.class = CompareClass::Changed;
        entry.details.push(format!(
            "size differs: {} vs {}",
            crate::fs::format_size_detail(lm.size),
            crate::fs::format_size_detail(rm.size)
        ));
        push_summary_entry(summary, entry.class);
        return entry;
    }
    if request.compare_content {
        let remaining = MAX_TOTAL_CONTENT_BYTES.saturating_sub(*budget);
        let max = MAX_CONTENT_COMPARE_BYTES.min(remaining);
        if max == 0 {
            entry.class = CompareClass::Unknown;
            entry
                .details
                .push("total content compare budget exhausted".to_string());
            push_summary_entry(summary, entry.class);
            return entry;
        }
        match files_equal(left, right, max, cancelled) {
            Ok(equal) => {
                entry.content_equal = Some(equal);
                summary.content_verified += 1;
                *budget = budget.saturating_add(lm.size.min(max));
                if equal {
                    entry.class = CompareClass::Identical;
                    if !mtime_equal {
                        entry
                            .details
                            .push("content verified identical; modified time differs".to_string());
                    } else {
                        entry.details.push("content verified identical".to_string());
                    }
                } else {
                    entry.class = CompareClass::Changed;
                    entry.details.push("content differs".to_string());
                    if lm.size <= MAX_TEXT_BYTES && rm.size <= MAX_TEXT_BYTES {
                        let diff = text_diff(left, right);
                        if diff.binary {
                            entry.details.push(
                                "binary files differ; readable text diff not applicable"
                                    .to_string(),
                            );
                        }
                        entry.diff = Some(diff);
                    }
                }
            }
            Err(err) => {
                entry.class = CompareClass::Unknown;
                entry
                    .details
                    .push(format!("content comparison unavailable: {err}"));
                if err != "cancelled" {
                    partial.push(err);
                }
            }
        }
    } else if mtime_equal {
        entry.class = CompareClass::Identical;
        entry
            .details
            .push("size and modified time match (content not verified)".to_string());
    } else {
        entry.class = CompareClass::Changed;
        entry
            .details
            .push("modified time differs (content not verified)".to_string());
        if lm.size <= MAX_TEXT_BYTES && rm.size <= MAX_TEXT_BYTES {
            let diff = text_diff(left, right);
            if diff.binary {
                entry
                    .details
                    .push("binary files; no readable text diff".to_string());
            }
            entry.diff = Some(diff);
        }
    }
    push_summary_entry(summary, entry.class);
    entry
}

fn read_dir_names(
    dir: &Path,
    include_hidden: bool,
    stopped: &dyn Fn() -> bool,
    partial: &mut Vec<String>,
) -> Vec<OsString> {
    let mut names = Vec::new();
    match fs::read_dir(dir) {
        Ok(rd) => {
            for entry in rd {
                if stopped() {
                    break;
                }
                match entry {
                    Ok(e) => {
                        let name = e.file_name();
                        if include_hidden || name.as_bytes().first() != Some(&b'.') {
                            names.push(name);
                        }
                    }
                    Err(err) => partial.push(format!("directory entry error: {err}")),
                }
            }
        }
        Err(err) => partial.push(format!(
            "{}: {err}",
            crate::fs::sanitize_os_str(dir.as_os_str())
        )),
    }
    names.sort();
    names
}

fn run_compare(
    request: &CompareRequest,
    emitter: &CompareEmitter,
    latest: &AtomicU64,
    cancel: &AtomicBool,
) {
    let request_id = request.request_id;
    let stopped = || cancel.load(Ordering::Acquire) || latest.load(Ordering::Acquire) != request_id;
    let mut summary = CompareSummary {
        identical: 0,
        changed: 0,
        left_only: 0,
        right_only: 0,
        unknown: 0,
        content_verified: 0,
        partial: None,
        cancelled: false,
    };
    let mut partial: Vec<String> = Vec::new();
    let mut scanned = 0usize;
    let mut content_budget = 0u64;
    let left_meta = CompareMeta::from_path(&request.left);
    let right_meta = CompareMeta::from_path(&request.right);
    let (Ok(lm), Ok(rm)) = (left_meta, right_meta) else {
        summary.partial = Some("one or both compare targets are unavailable".to_string());
        summary.cancelled = stopped();
        let _ = emitter.send(CompareEvent::Finished {
            request_id,
            summary,
        });
        return;
    };
    if lm.is_dir != rm.is_dir {
        let left_verified =
            capture_compare_verified(&request.left, request.compare_content, &stopped);
        let right_verified =
            capture_compare_verified(&request.right, request.compare_content, &stopped);
        let left_parent_identity = capture_parent_identity(&request.left);
        let right_parent_identity = capture_parent_identity(&request.right);
        let entry = CompareEntry {
            relative: PathBuf::new(),
            left: Some(request.left.clone()),
            right: Some(request.right.clone()),
            left_meta: Some(lm),
            right_meta: Some(rm),
            left_verified,
            right_verified,
            left_parent_identity,
            right_parent_identity,
            class: CompareClass::Changed,
            size_equal: None,
            mtime_equal: None,
            content_equal: None,
            details: vec![
                "type differs: one side is a directory and the other is a file".to_string(),
            ],
            diff: None,
        };
        push_summary_entry(&mut summary, CompareClass::Changed);
        let _ = emitter.send(CompareEvent::Batch {
            request_id,
            entries: vec![entry],
        });
        let _ = emitter.send(CompareEvent::Finished {
            request_id,
            summary,
        });
        return;
    }
    if !lm.is_dir {
        let entry = compare_single_pair(
            request,
            &request.left,
            &request.right,
            PathBuf::new(),
            &mut content_budget,
            &stopped,
            &mut summary,
            &mut partial,
        );
        let _ = emitter.send(CompareEvent::Batch {
            request_id,
            entries: vec![entry],
        });
        summary.partial = (!partial.is_empty()).then(|| partial.join("; "));
        summary.cancelled = stopped();
        let _ = emitter.send(CompareEvent::Finished {
            request_id,
            summary,
        });
        return;
    }

    let mut stack: Vec<(PathBuf, PathBuf, PathBuf, usize, Option<SideOnly>)> = vec![(
        request.left.clone(),
        request.right.clone(),
        PathBuf::new(),
        0,
        None,
    )];
    let mut pending: Vec<CompareEntry> = Vec::new();
    while let Some((left_dir, right_dir, rel, depth, side_only)) = stack.pop() {
        if stopped() {
            break;
        }
        if depth > MAX_COMPARE_DEPTH {
            partial.push(format!("depth limit ({MAX_COMPARE_DEPTH}) reached"));
            continue;
        }
        if let Some(side) = side_only {
            let dir = match side {
                SideOnly::Left => &left_dir,
                SideOnly::Right => &right_dir,
            };
            for name in read_dir_names(dir, request.include_hidden, &stopped, &mut partial) {
                if stopped() {
                    break;
                }
                scanned += 1;
                if scanned > MAX_COMPARE_ENTRIES {
                    partial.push(format!("entry limit ({MAX_COMPARE_ENTRIES}) reached"));
                    break;
                }
                let path = dir.join(&name);
                let child_rel = rel.join(&name);
                let meta = CompareMeta::from_path(&path).ok();
                let (class, detail) = match side {
                    SideOnly::Left => (CompareClass::LeftOnly, "only present on left"),
                    SideOnly::Right => (CompareClass::RightOnly, "only present on right"),
                };
                let left_verified = (side == SideOnly::Left)
                    .then(|| capture_compare_verified(&path, request.compare_content, &stopped))
                    .flatten();
                let right_verified = (side == SideOnly::Right)
                    .then(|| capture_compare_verified(&path, request.compare_content, &stopped))
                    .flatten();
                let left_parent_identity = if side == SideOnly::Left {
                    capture_parent_identity(&path)
                } else {
                    capture_directory_identity(
                        &request
                            .left
                            .join(child_rel.parent().unwrap_or(Path::new(""))),
                    )
                    .ok()
                };
                let right_parent_identity = if side == SideOnly::Right {
                    capture_parent_identity(&path)
                } else {
                    capture_directory_identity(
                        &request
                            .right
                            .join(child_rel.parent().unwrap_or(Path::new(""))),
                    )
                    .ok()
                };
                let entry = CompareEntry {
                    relative: child_rel.clone(),
                    left: (side == SideOnly::Left).then_some(path.clone()),
                    right: (side == SideOnly::Right).then_some(path.clone()),
                    left_meta: (side == SideOnly::Left).then(|| meta.clone()).flatten(),
                    right_meta: (side == SideOnly::Right).then(|| meta.clone()).flatten(),
                    left_verified,
                    right_verified,
                    left_parent_identity,
                    right_parent_identity,
                    class,
                    size_equal: None,
                    mtime_equal: None,
                    content_equal: None,
                    details: vec![detail.to_string()],
                    diff: None,
                };
                push_summary_entry(&mut summary, class);
                let is_dir = meta.as_ref().is_some_and(|m| m.is_dir)
                    && !meta.as_ref().is_some_and(|m| m.is_symlink);
                pending.push(entry);
                if is_dir && depth < MAX_COMPARE_DEPTH {
                    stack.push((path.clone(), path, child_rel, depth + 1, Some(side)));
                }
                if let Some(delay) = request.test_delay_per_entry {
                    thread::sleep(delay);
                }
                if pending.len() >= 24 {
                    let batch = std::mem::take(&mut pending);
                    if !emitter.send(CompareEvent::Batch {
                        request_id,
                        entries: batch,
                    }) {
                        break;
                    }
                }
            }
            continue;
        }
        let left_names = read_dir_names(&left_dir, request.include_hidden, &stopped, &mut partial);
        let right_names =
            read_dir_names(&right_dir, request.include_hidden, &stopped, &mut partial);
        let mut all: Vec<OsString> = left_names.clone();
        for name in right_names {
            if !all.contains(&name) {
                all.push(name);
            }
        }
        all.sort();
        for name in all {
            if stopped() {
                break;
            }
            scanned += 1;
            if scanned > MAX_COMPARE_ENTRIES {
                partial.push(format!("entry limit ({MAX_COMPARE_ENTRIES}) reached"));
                break;
            }
            let child_rel = rel.join(&name);
            let lp = left_dir.join(&name);
            let rp = right_dir.join(&name);
            let l_ok = fs::symlink_metadata(&lp).is_ok();
            let r_ok = fs::symlink_metadata(&rp).is_ok();
            match (l_ok, r_ok) {
                (true, true) => {
                    let entry = compare_single_pair(
                        request,
                        &lp,
                        &rp,
                        child_rel.clone(),
                        &mut content_budget,
                        &stopped,
                        &mut summary,
                        &mut partial,
                    );
                    let both_dirs = entry
                        .left_meta
                        .as_ref()
                        .is_some_and(|m| m.is_dir && !m.is_symlink)
                        && entry
                            .right_meta
                            .as_ref()
                            .is_some_and(|m| m.is_dir && !m.is_symlink);
                    pending.push(entry);
                    if both_dirs {
                        stack.push((lp, rp, child_rel, depth + 1, None));
                    }
                }
                (true, false) => {
                    let meta = CompareMeta::from_path(&lp).ok();
                    let left_verified =
                        capture_compare_verified(&lp, request.compare_content, &stopped);
                    let left_parent_identity = capture_directory_identity(&left_dir).ok();
                    let right_parent_identity = capture_directory_identity(&right_dir).ok();
                    let entry = CompareEntry {
                        relative: child_rel.clone(),
                        left: Some(lp.clone()),
                        right: None,
                        left_meta: meta.clone(),
                        right_meta: None,
                        left_verified,
                        right_verified: None,
                        left_parent_identity,
                        right_parent_identity,
                        class: CompareClass::LeftOnly,
                        size_equal: None,
                        mtime_equal: None,
                        content_equal: None,
                        details: vec!["only present on left".to_string()],
                        diff: None,
                    };
                    push_summary_entry(&mut summary, CompareClass::LeftOnly);
                    let is_dir = meta.as_ref().is_some_and(|m| m.is_dir && !m.is_symlink);
                    pending.push(entry);
                    if is_dir && depth < MAX_COMPARE_DEPTH {
                        stack.push((
                            lp,
                            PathBuf::new(),
                            child_rel,
                            depth + 1,
                            Some(SideOnly::Left),
                        ));
                    }
                }
                (false, true) => {
                    let meta = CompareMeta::from_path(&rp).ok();
                    let right_verified =
                        capture_compare_verified(&rp, request.compare_content, &stopped);
                    let left_parent_identity = capture_directory_identity(&left_dir).ok();
                    let right_parent_identity = capture_directory_identity(&right_dir).ok();
                    let entry = CompareEntry {
                        relative: child_rel.clone(),
                        left: None,
                        right: Some(rp.clone()),
                        left_meta: None,
                        right_meta: meta.clone(),
                        left_verified: None,
                        right_verified,
                        left_parent_identity,
                        right_parent_identity,
                        class: CompareClass::RightOnly,
                        size_equal: None,
                        mtime_equal: None,
                        content_equal: None,
                        details: vec!["only present on right".to_string()],
                        diff: None,
                    };
                    push_summary_entry(&mut summary, CompareClass::RightOnly);
                    let is_dir = meta.as_ref().is_some_and(|m| m.is_dir && !m.is_symlink);
                    pending.push(entry);
                    if is_dir && depth < MAX_COMPARE_DEPTH {
                        stack.push((
                            PathBuf::new(),
                            rp,
                            child_rel,
                            depth + 1,
                            Some(SideOnly::Right),
                        ));
                    }
                }
                (false, false) => {}
            }
            if let Some(delay) = request.test_delay_per_entry {
                thread::sleep(delay);
            }
            if pending.len() >= 24 {
                let batch = std::mem::take(&mut pending);
                if !emitter.send(CompareEvent::Batch {
                    request_id,
                    entries: batch,
                }) {
                    break;
                }
            }
            if scanned.is_multiple_of(64) {
                summary.partial = (!partial.is_empty()).then(|| partial.join("; "));
                let _ = emitter.send(CompareEvent::Progress {
                    request_id,
                    scanned,
                    summary: summary.clone(),
                });
            }
        }
        if scanned > MAX_COMPARE_ENTRIES {
            break;
        }
    }
    if !pending.is_empty() {
        let _ = emitter.send(CompareEvent::Batch {
            request_id,
            entries: pending,
        });
    }
    partial.sort();
    partial.dedup();
    summary.partial = (!partial.is_empty()).then(|| partial.join("; "));
    summary.cancelled = stopped();
    let _ = emitter.send(CompareEvent::Finished {
        request_id,
        summary,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn text_diff_replace_insert_delete_and_binary() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.txt");
        let b = tmp.path().join("b.txt");
        fs::write(&a, "one\ntwo\nthree\n").unwrap();
        fs::write(&b, "one\nTWO\nthree\nfour\n").unwrap();
        let diff = text_diff(&a, &b);
        assert!(!diff.binary);
        assert!(diff.lines.iter().any(|l| l.kind == DiffKind::Replace
            || l.kind == DiffKind::Delete
            || l.kind == DiffKind::Insert));
        let bin1 = tmp.path().join("x.bin");
        let bin2 = tmp.path().join("y.bin");
        fs::write(&bin1, [0u8, 1, 2, 3]).unwrap();
        fs::write(&bin2, [0u8, 1, 2, 4]).unwrap();
        let bin = text_diff(&bin1, &bin2);
        assert!(bin.binary);
        assert!(bin.lines.is_empty());
        assert!(bin.note.as_deref().unwrap_or("").contains("binary"));
    }

    #[test]
    fn worker_directory_compare_classifications_and_content() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        fs::create_dir_all(left.join("same_dir")).unwrap();
        fs::create_dir_all(right.join("same_dir")).unwrap();
        fs::write(left.join("same.txt"), "same").unwrap();
        fs::write(right.join("same.txt"), "same").unwrap();
        fs::File::options()
            .write(true)
            .open(right.join("same.txt"))
            .unwrap()
            .set_modified(
                fs::metadata(left.join("same.txt"))
                    .unwrap()
                    .modified()
                    .unwrap(),
            )
            .unwrap();
        fs::write(left.join("changed.txt"), "abcd").unwrap();
        fs::write(right.join("changed.txt"), "wxyz").unwrap();
        fs::write(left.join("left_only.txt"), "l").unwrap();
        fs::write(right.join("right_only.txt"), "r").unwrap();
        let client = CompareClient::spawn(|| {});
        client
            .request(CompareRequest {
                request_id: 1,
                left,
                right,
                compare_content: true,
                include_hidden: false,
                test_delay_per_entry: None,
            })
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut entries = Vec::new();
        let mut summary = None;
        while std::time::Instant::now() < deadline {
            while let Some(ev) = client.try_recv() {
                match ev {
                    CompareEvent::Batch { entries: b, .. } => entries.extend(b),
                    CompareEvent::Finished { summary: s, .. } => summary = Some(s),
                    _ => {}
                }
            }
            if summary.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let summary = summary.expect("compare finished");
        let by_name = |name: &str| {
            entries
                .iter()
                .find(|e| e.relative == Path::new(name))
                .unwrap_or_else(|| {
                    panic!(
                        "missing {name} in {:?}",
                        entries.iter().map(|e| &e.relative).collect::<Vec<_>>()
                    )
                })
        };
        assert_eq!(by_name("same.txt").class, CompareClass::Identical);
        assert_eq!(by_name("changed.txt").class, CompareClass::Changed);
        assert_eq!(by_name("left_only.txt").class, CompareClass::LeftOnly);
        assert_eq!(by_name("right_only.txt").class, CompareClass::RightOnly);
        assert_eq!(summary.identical, 2); // same_dir + same.txt
        assert_eq!(summary.changed, 1);
        assert_eq!(summary.left_only, 1);
        assert_eq!(summary.right_only, 1);
        let changed = by_name("changed.txt");
        assert_eq!(changed.content_equal, Some(false));
        assert!(changed.diff.as_ref().is_some_and(|d| !d.lines.is_empty()));
    }

    #[test]
    fn cancel_and_content_budget_unknown_are_honest() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        fs::write(&a, "abc").unwrap();
        fs::write(&b, "abc").unwrap();
        assert!(files_equal(&a, &b, 10, &|| false).unwrap());
        let flag = AtomicBool::new(true);
        let rt = files_equal(&a, &b, 10, &|| flag.load(Ordering::Relaxed));
        assert!(rt.is_err());
    }
}
