//! ZF-02 Safe File Operations Engine.
//!
//! Every mutation entry point in ZET Files goes through this engine. The
//! lifecycle is explicit: **Plan → Inspect → Authorize → Revalidate →
//! Execute → Record → Reconcile**. Planning and execution run on a dedicated
//! bounded worker thread; the UI only receives throttled progress, conflict
//! prompts, receipts and trash listings over a bounded channel.
//!
//! Safety invariants:
//! - No silent overwrite: existing destinations always go through a conflict
//!   decision (Ask by default; Replace requires an explicit authorized policy
//!   or conflict choice).
//! - Source identity (dev/ino/type, plus size/mtime for files) and destination
//!   state are revalidated immediately before mutation.
//! - Symlinks are never followed; recursive traversal copies/moves links as
//!   links. Special file types are rejected explicitly.
//! - Copy/move into staging temp names in the destination parent, then atomic
//!   publication (`renameat2` NOREPLACE / EXCHANGE for explicit replace).
//! - Cross-filesystem moves verify source identity, publish & fsync the
//!   destination before removing the source. Source is preserved on any
//!   failure.
//! - Persistent journal intents/results/receipts under the app state dir;
//!   crash recovery reconciles unfinished jobs without deleting ambiguous
//!   artifacts.

pub mod archive;
pub mod engine;
pub mod fsops;
pub mod journal;
pub mod preconditions;
pub mod trash;

pub use engine::{ConflictDecision, ConflictPrompt, OperationEngine};
pub use preconditions::*;
pub use trash::{TrashEntry, list_trash};

use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    CreateFile,
    CreateFolder,
    Rename,
    BatchRename,
    Copy,
    Move,
    Trash,
    Restore,
    ExtractArchive,
    VerifiedDuplicateCleanup,
    RecoveryRename,
    RecoveryMove,
    RecoveryBatchRename,
    RecoveryTrash,
}

impl OperationKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::CreateFile => "New File",
            Self::CreateFolder => "New Folder",
            Self::Rename => "Rename",
            Self::BatchRename => "Batch Rename",
            Self::Copy => "Copy",
            Self::Move => "Move",
            Self::Trash => "Move to Trash",
            Self::Restore => "Restore from Trash",
            Self::ExtractArchive => "Extract Archive",
            Self::VerifiedDuplicateCleanup => "Move verified duplicates to Trash",
            Self::RecoveryRename => "Recovery rename",
            Self::RecoveryMove => "Recovery move",
            Self::RecoveryBatchRename => "Recovery batch rename",
            Self::RecoveryTrash => "Recovery move verified copy to Trash",
        }
    }
    pub fn verb(self) -> &'static str {
        match self {
            Self::CreateFile => "Creating",
            Self::CreateFolder => "Creating",
            Self::Rename => "Renaming",
            Self::BatchRename => "Renaming batch",
            Self::Copy => "Copying",
            Self::Move => "Moving",
            Self::Trash => "Trashing",
            Self::Restore => "Restoring",
            Self::ExtractArchive => "Extracting",
            Self::VerifiedDuplicateCleanup => "Trashing verified duplicates",
            Self::RecoveryRename => "Reversing rename",
            Self::RecoveryMove => "Reversing move",
            Self::RecoveryBatchRename => "Reversing batch rename",
            Self::RecoveryTrash => "Trashing verified copy",
        }
    }
    pub fn is_destructive_source(self) -> bool {
        matches!(
            self,
            Self::Move
                | Self::Trash
                | Self::Rename
                | Self::BatchRename
                | Self::VerifiedDuplicateCleanup
                | Self::RecoveryRename
                | Self::RecoveryMove
                | Self::RecoveryBatchRename
                | Self::RecoveryTrash
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    /// Ask the user for each conflict.
    Ask,
    Skip,
    KeepBoth,
    /// Explicitly authorized overwrite. Never selected silently by the UI;
    /// only conflict-dialog choices or deliberate API callers use this.
    ReplaceAuthorized,
}

impl ConflictPolicy {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ask => "Ask",
            Self::Skip => "Skip",
            Self::KeepBoth => "Keep both",
            Self::ReplaceAuthorized => "Replace (authorized)",
        }
    }
}

#[derive(Debug, Clone)]
pub struct OperationRequest {
    pub kind: OperationKind,
    /// Absolute source paths. For Create*/Rename/Restore empty or as documented.
    pub sources: Vec<PathBuf>,
    /// Destination directory for Copy/Move/Create*/Rename, or original path
    /// overrides for Restore.
    pub destination: Option<PathBuf>,
    /// New name for Create*/Rename.
    pub name: Option<OsString>,
    /// Restore-specific origin path (single item); derived from .trashinfo if None.
    pub restore_to: Option<PathBuf>,
    /// Optional archive entry names (raw bytes) for selective extraction.
    pub archive_entries: Option<Vec<Vec<u8>>>,
    /// Explicit target paths aligned with `sources` for BatchRename.
    pub targets: Vec<PathBuf>,
    pub policy: ConflictPolicy,
    /// Typed verification bindings captured by the preview/verification
    /// worker. Verified operation kinds fail closed when this is missing,
    /// stale, ambiguous or does not match the request.
    pub preconditions: Option<OperationPreconditions>,
}

impl OperationRequest {
    pub fn create_file(destination: PathBuf, name: OsString) -> Self {
        Self {
            kind: OperationKind::CreateFile,
            sources: Vec::new(),
            destination: Some(destination),
            name: Some(name),
            restore_to: None,
            archive_entries: None,
            targets: Vec::new(),
            policy: ConflictPolicy::Ask,
            preconditions: None,
        }
    }
    pub fn create_folder(destination: PathBuf, name: OsString) -> Self {
        Self {
            kind: OperationKind::CreateFolder,
            sources: Vec::new(),
            destination: Some(destination),
            name: Some(name),
            restore_to: None,
            archive_entries: None,
            targets: Vec::new(),
            policy: ConflictPolicy::Ask,
            preconditions: None,
        }
    }
    pub fn rename(source: PathBuf, new_name: OsString) -> Self {
        Self {
            kind: OperationKind::Rename,
            sources: vec![source],
            destination: None,
            name: Some(new_name),
            restore_to: None,
            archive_entries: None,
            targets: Vec::new(),
            policy: ConflictPolicy::Ask,
            preconditions: None,
        }
    }
    pub fn batch_rename(pairs: Vec<(PathBuf, PathBuf)>, policy: ConflictPolicy) -> Self {
        let mut sources = Vec::with_capacity(pairs.len());
        let mut targets = Vec::with_capacity(pairs.len());
        for (source, target) in pairs {
            sources.push(source);
            targets.push(target);
        }
        Self {
            kind: OperationKind::BatchRename,
            sources,
            destination: None,
            name: None,
            restore_to: None,
            archive_entries: None,
            targets,
            policy,
            preconditions: None,
        }
    }
    pub fn copy(sources: Vec<PathBuf>, destination: PathBuf, policy: ConflictPolicy) -> Self {
        Self {
            kind: OperationKind::Copy,
            sources,
            destination: Some(destination),
            name: None,
            restore_to: None,
            archive_entries: None,
            targets: Vec::new(),
            policy,
            preconditions: None,
        }
    }
    pub fn move_items(sources: Vec<PathBuf>, destination: PathBuf, policy: ConflictPolicy) -> Self {
        Self {
            kind: OperationKind::Move,
            sources,
            destination: Some(destination),
            name: None,
            restore_to: None,
            archive_entries: None,
            targets: Vec::new(),
            policy,
            preconditions: None,
        }
    }
    pub fn trash(sources: Vec<PathBuf>, policy: ConflictPolicy) -> Self {
        Self {
            kind: OperationKind::Trash,
            sources,
            destination: None,
            name: None,
            restore_to: None,
            archive_entries: None,
            targets: Vec::new(),
            policy,
            preconditions: None,
        }
    }
    pub fn restore(
        trash_file: PathBuf,
        restore_to: Option<PathBuf>,
        policy: ConflictPolicy,
    ) -> Self {
        Self {
            kind: OperationKind::Restore,
            sources: vec![trash_file],
            destination: None,
            name: None,
            restore_to,
            archive_entries: None,
            targets: Vec::new(),
            policy,
            preconditions: None,
        }
    }
    pub fn extract_archive(
        archive: PathBuf,
        destination: PathBuf,
        selected_entries: Option<Vec<Vec<u8>>>,
    ) -> Self {
        Self {
            kind: OperationKind::ExtractArchive,
            sources: vec![archive],
            destination: Some(destination),
            name: None,
            restore_to: None,
            archive_entries: selected_entries,
            targets: Vec::new(),
            policy: ConflictPolicy::Ask,
            preconditions: None,
        }
    }

    /// Confirmed Batch Rename preview bound to verified source identities,
    /// content fingerprints and destination conditions.
    pub fn batch_rename_verified(
        preconditions: BatchRenamePreconditions,
        policy: ConflictPolicy,
    ) -> Self {
        let mut sources = Vec::with_capacity(preconditions.entries.len());
        let mut targets = Vec::with_capacity(preconditions.entries.len());
        for entry in &preconditions.entries {
            sources.push(entry.source.path.clone());
            targets.push(entry.target.clone());
        }
        Self {
            kind: OperationKind::BatchRename,
            sources,
            destination: None,
            name: None,
            restore_to: None,
            archive_entries: None,
            targets,
            policy,
            preconditions: Some(OperationPreconditions::VerifiedBatchRename(preconditions)),
        }
    }

    /// Explicitly checked duplicate cleanup set bound to verified targets,
    /// content digests and retained equal copies outside the set.
    pub fn duplicate_cleanup_verified(
        preconditions: DuplicateCleanupPreconditions,
        policy: ConflictPolicy,
    ) -> Self {
        let sources = preconditions
            .items
            .iter()
            .map(|item| item.target.path.clone())
            .collect();
        Self {
            kind: OperationKind::VerifiedDuplicateCleanup,
            sources,
            destination: None,
            name: None,
            restore_to: None,
            archive_entries: None,
            targets: Vec::new(),
            policy,
            preconditions: Some(OperationPreconditions::VerifiedDuplicateCleanup(
                preconditions,
            )),
        }
    }

    pub fn recovery_rename(preconditions: RecoveryPreconditions, policy: ConflictPolicy) -> Self {
        let target = preconditions
            .items
            .first()
            .map(|item| item.target.path.clone())
            .unwrap_or_default();
        let name = preconditions
            .items
            .first()
            .and_then(|item| match &item.destination {
                RecoveryDestinationCondition::RestoreTo { path, .. } => path.file_name(),
                _ => None,
            })
            .map(|n| n.to_os_string())
            .unwrap_or_default();
        Self {
            kind: OperationKind::RecoveryRename,
            sources: vec![target],
            destination: None,
            name: Some(name),
            restore_to: None,
            archive_entries: None,
            targets: Vec::new(),
            policy,
            preconditions: Some(OperationPreconditions::VerifiedRecovery(preconditions)),
        }
    }

    pub fn recovery_move(preconditions: RecoveryPreconditions, policy: ConflictPolicy) -> Self {
        let target = preconditions
            .items
            .first()
            .map(|item| item.target.path.clone())
            .unwrap_or_default();
        let destination = preconditions
            .items
            .first()
            .and_then(|item| match &item.destination {
                RecoveryDestinationCondition::RestoreTo { path, .. } => {
                    path.parent().map(Path::to_path_buf)
                }
                _ => None,
            });
        Self {
            kind: OperationKind::RecoveryMove,
            sources: vec![target],
            destination,
            name: None,
            restore_to: None,
            archive_entries: None,
            targets: Vec::new(),
            policy,
            preconditions: Some(OperationPreconditions::VerifiedRecovery(preconditions)),
        }
    }

    pub fn recovery_batch_rename(
        preconditions: RecoveryPreconditions,
        policy: ConflictPolicy,
    ) -> Self {
        let mut sources = Vec::with_capacity(preconditions.items.len());
        let mut targets = Vec::with_capacity(preconditions.items.len());
        for item in &preconditions.items {
            sources.push(item.target.path.clone());
            if let RecoveryDestinationCondition::RestoreTo { path, .. } = &item.destination {
                targets.push(path.clone());
            }
        }
        Self {
            kind: OperationKind::RecoveryBatchRename,
            sources,
            destination: None,
            name: None,
            restore_to: None,
            archive_entries: None,
            targets,
            policy,
            preconditions: Some(OperationPreconditions::VerifiedRecovery(preconditions)),
        }
    }

    pub fn recovery_trash(preconditions: RecoveryPreconditions, policy: ConflictPolicy) -> Self {
        let sources = preconditions
            .items
            .iter()
            .map(|item| item.target.path.clone())
            .collect();
        Self {
            kind: OperationKind::RecoveryTrash,
            sources,
            destination: None,
            name: None,
            restore_to: None,
            archive_entries: None,
            targets: Vec::new(),
            policy,
            preconditions: Some(OperationPreconditions::VerifiedRecovery(preconditions)),
        }
    }

    pub fn verified_compare_copy(
        source: PathBuf,
        destination: PathBuf,
        preconditions: CompareTransferPreconditions,
        policy: ConflictPolicy,
    ) -> Self {
        Self {
            kind: OperationKind::Copy,
            sources: vec![source],
            destination: Some(destination),
            name: None,
            restore_to: None,
            archive_entries: None,
            targets: Vec::new(),
            policy,
            preconditions: Some(OperationPreconditions::VerifiedCompareTransfer(Box::new(
                preconditions,
            ))),
        }
    }

    pub fn verified_compare_move(
        source: PathBuf,
        destination: PathBuf,
        preconditions: CompareTransferPreconditions,
        policy: ConflictPolicy,
    ) -> Self {
        Self {
            kind: OperationKind::Move,
            sources: vec![source],
            destination: Some(destination),
            name: None,
            restore_to: None,
            archive_entries: None,
            targets: Vec::new(),
            policy,
            preconditions: Some(OperationPreconditions::VerifiedCompareTransfer(Box::new(
                preconditions,
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemOutcome {
    Pending,
    Succeeded,
    Skipped,
    KeptBoth,
    Replaced,
    Failed,
    Cancelled,
    Interrupted,
}

impl ItemOutcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Succeeded => "Done",
            Self::Skipped => "Skipped",
            Self::KeptBoth => "Kept both",
            Self::Replaced => "Replaced",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
            Self::Interrupted => "Interrupted",
        }
    }
    pub fn is_success(self) -> bool {
        matches!(self, Self::Succeeded | Self::KeptBoth | Self::Replaced)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Planning,
    WaitingConflict,
    Running,
    Succeeded,
    Partial,
    Failed,
    Cancelled,
    Interrupted,
}

impl JobState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Planning => "Planning",
            Self::WaitingConflict => "Waiting for conflict decision",
            Self::Running => "Running",
            Self::Succeeded => "Completed",
            Self::Partial => "Completed with issues",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
            Self::Interrupted => "Interrupted (recovered)",
        }
    }
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Partial | Self::Failed | Self::Cancelled | Self::Interrupted
        )
    }
}

/// Metadata identity captured at operation publication time. Recovery uses
/// it to verify a target is still the same object/content before proposing a
/// narrow reversal. Older receipts without this field are honestly treated as
/// non-recoverable.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct RecoveryFingerprint {
    pub dev: u64,
    pub ino: u64,
    pub mode: u32,
    pub size: u64,
    pub mtime_sec: i64,
    pub mtime_nsec: i64,
    pub ctime_sec: i64,
    pub ctime_nsec: i64,
}

impl RecoveryFingerprint {
    pub fn capture(path: &Path) -> Option<Self> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        Some(Self {
            dev: meta.dev(),
            ino: meta.ino(),
            mode: meta.mode(),
            size: meta.len(),
            mtime_sec: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
            ctime_sec: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
        })
    }

    pub fn matches(&self, other: &Self) -> bool {
        self.dev == other.dev
            && self.ino == other.ino
            && (self.mode & libc::S_IFMT) == (other.mode & libc::S_IFMT)
            && self.size == other.size
            && self.mtime_sec == other.mtime_sec
            && self.mtime_nsec == other.mtime_nsec
            && self.ctime_sec == other.ctime_sec
            && self.ctime_nsec == other.ctime_nsec
    }

    /// Object identity only (device/inode/type), used for destination parent
    /// folder binding without rejecting unrelated folder mtime changes.
    pub fn same_object(&self, other: &Self) -> bool {
        self.dev == other.dev
            && self.ino == other.ino
            && (self.mode & libc::S_IFMT) == (other.mode & libc::S_IFMT)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReceiptItem {
    pub source: PathBuf,
    pub target: Option<PathBuf>,
    pub outcome: ItemOutcome,
    pub error: Option<String>,
    pub bytes: u64,
    pub notes: Vec<String>,
    #[serde(default)]
    pub target_fingerprint: Option<RecoveryFingerprint>,
    #[serde(default)]
    pub target_content_fingerprint: Option<ContentFingerprint>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OperationReceipt {
    pub job_id: u64,
    pub kind: OperationKind,
    pub state: JobState,
    pub started_ms: u64,
    pub finished_ms: u64,
    pub items: Vec<ReceiptItem>,
    pub total_bytes: u64,
    pub attempted_bytes: u64,
    pub summary: String,
    pub notes: Vec<String>,
    pub recovered: bool,
}

impl OperationReceipt {
    pub fn success_count(&self) -> usize {
        self.items.iter().filter(|i| i.outcome.is_success()).count()
    }
    pub fn failure_count(&self) -> usize {
        self.items
            .iter()
            .filter(|i| matches!(i.outcome, ItemOutcome::Failed | ItemOutcome::Interrupted))
            .count()
    }
    pub fn skipped_count(&self) -> usize {
        self.items
            .iter()
            .filter(|i| i.outcome == ItemOutcome::Skipped)
            .count()
    }
    pub fn cancelled_count(&self) -> usize {
        self.items
            .iter()
            .filter(|i| i.outcome == ItemOutcome::Cancelled)
            .count()
    }
}

/// Progress snapshot for an active or recently updated job.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobProgress {
    pub job_id: u64,
    pub kind: OperationKind,
    pub state: JobState,
    pub total_items: usize,
    pub completed_items: usize,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub current: Option<String>,
    pub started_ms: u64,
    pub errors: Vec<String>,
}

#[derive(Debug)]
pub enum OpEvent {
    JobUpdate(JobProgress),
    Conflict(ConflictPrompt),
    JobFinished(OperationReceipt),
    TrashList {
        request_id: u64,
        result: Result<Vec<TrashEntry>, String>,
    },
    Recovered(Vec<OperationReceipt>),
}

pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0xf) as usize] as char);
    }
    out
}

fn hex_decode(text: &str) -> Result<Vec<u8>, String> {
    if !text.len().is_multiple_of(2) {
        return Err("odd hex length".to_string());
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let val = |b: u8| -> Result<u8, String> {
        match b {
            b'0'..=b'9' => Ok(b - b'0'),
            b'a'..=b'f' => Ok(b - b'a' + 10),
            b'A'..=b'F' => Ok(b - b'A' + 10),
            _ => Err("invalid hex digit".to_string()),
        }
    };
    let mut i = 0;
    while i < bytes.len() {
        out.push((val(bytes[i])? << 4) | val(bytes[i + 1])?);
        i += 2;
    }
    Ok(out)
}

pub fn encode_path(path: &Path) -> String {
    hex_encode(path.as_os_str().as_bytes())
}

pub fn decode_path(hex: &str) -> Result<PathBuf, String> {
    Ok(PathBuf::from(OsString::from_vec(hex_decode(hex)?)))
}

pub fn encode_name(name: &std::ffi::OsStr) -> String {
    hex_encode(name.as_bytes())
}

pub fn decode_name(hex: &str) -> Result<OsString, String> {
    Ok(OsString::from_vec(hex_decode(hex)?))
}

/// Application state directory (`ops-journal.jsonl` lives here). Diagnostic
/// override: `ZET_FILES_STATE_DIR`. Never falls back to Omarchy config.
pub fn state_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("ZET_FILES_STATE_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            home.join(".local/state")
        });
    base.join("zet-files")
}

pub fn journal_path() -> PathBuf {
    state_dir().join("ops-journal.jsonl")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StoredReceiptItem {
    source: String,
    target: Option<String>,
    outcome: ItemOutcome,
    error: Option<String>,
    bytes: u64,
    notes: Vec<String>,
    #[serde(default)]
    target_fingerprint: Option<RecoveryFingerprint>,
    #[serde(default)]
    target_content_fingerprint: Option<ContentFingerprint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StoredReceipt {
    job_id: u64,
    kind: OperationKind,
    state: JobState,
    started_ms: u64,
    finished_ms: u64,
    items: Vec<StoredReceiptItem>,
    total_bytes: u64,
    attempted_bytes: u64,
    summary: String,
    notes: Vec<String>,
    recovered: bool,
}

impl StoredReceipt {
    pub(crate) fn from_receipt(r: &OperationReceipt) -> Self {
        Self {
            job_id: r.job_id,
            kind: r.kind,
            state: r.state,
            started_ms: r.started_ms,
            finished_ms: r.finished_ms,
            items: r
                .items
                .iter()
                .map(|i| StoredReceiptItem {
                    source: encode_path(&i.source),
                    target: i.target.as_ref().map(|p| encode_path(p)),
                    outcome: i.outcome,
                    error: i.error.clone(),
                    bytes: i.bytes,
                    notes: i.notes.clone(),
                    target_fingerprint: i.target_fingerprint.clone(),
                    target_content_fingerprint: i.target_content_fingerprint.clone(),
                })
                .collect(),
            total_bytes: r.total_bytes,
            attempted_bytes: r.attempted_bytes,
            summary: r.summary.clone(),
            notes: r.notes.clone(),
            recovered: r.recovered,
        }
    }
    fn into_receipt(self) -> Result<OperationReceipt, String> {
        let mut items = Vec::with_capacity(self.items.len());
        for i in self.items {
            items.push(ReceiptItem {
                source: decode_path(&i.source)?,
                target: match i.target {
                    Some(t) => Some(decode_path(&t)?),
                    None => None,
                },
                outcome: i.outcome,
                error: i.error,
                bytes: i.bytes,
                notes: i.notes,
                target_fingerprint: i.target_fingerprint,
                target_content_fingerprint: i.target_content_fingerprint,
            });
        }
        Ok(OperationReceipt {
            job_id: self.job_id,
            kind: self.kind,
            state: self.state,
            started_ms: self.started_ms,
            finished_ms: self.finished_ms,
            items,
            total_bytes: self.total_bytes,
            attempted_bytes: self.attempted_bytes,
            summary: self.summary,
            notes: self.notes,
            recovered: self.recovered,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "record", rename_all = "snake_case")]
pub(crate) enum JournalRecord {
    JobStarted {
        job_id: u64,
        time_ms: u64,
        kind: OperationKind,
        policy: ConflictPolicy,
        summary: String,
    },
    ItemIntent {
        job_id: u64,
        item_id: u64,
        kind: OperationKind,
        source: String,
        target: Option<String>,
        temp: Option<String>,
        note: String,
    },
    ItemResult {
        job_id: u64,
        item_id: u64,
        source: String,
        target: Option<String>,
        outcome: ItemOutcome,
        error: Option<String>,
        bytes: u64,
        notes: Vec<String>,
    },
    JobFinished {
        receipt: StoredReceipt,
        recovered: bool,
    },
}
