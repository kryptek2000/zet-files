//! ZET Advanced Recovery: narrow, journal-backed reversal planning.
//!
//! Recovery is intentionally not universal undo. Only successful Rename,
//! Move, BatchRename and Copy receipts with captured target fingerprints are
//! considered. Every reversal verifies target identity/content and original
//! destination conditions before returning an executable proposal; execution
//! is still submitted through the authoritative operation engine, which
//! revalidates identities again immediately before mutation.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::{self, JoinHandle};

use crate::ops::preconditions::{
    RecoveryActionKind, RecoveryDestinationCondition, RecoveryItemPrecondition,
    RecoveryPreconditions, VerifiedPath, capture_directory_identity,
};
use crate::ops::{
    DestinationCondition, OperationKind, OperationReceipt, ReceiptItem, RecoveryFingerprint,
};

pub const COMMAND_QUEUE_CAPACITY: usize = 4;
pub const RESULT_QUEUE_CAPACITY: usize = 16;
pub const MAX_RECOVERY_RECEIPTS: usize = 128;
pub const MAX_RECOVERY_VERIFY_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_RECOVERY_TREE_ENTRIES: usize = 50_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryAction {
    RenameBack { pairs: Vec<(PathBuf, PathBuf)> },
    MoveBack { moves: Vec<(PathBuf, PathBuf)> },
    BatchRenameBack { pairs: Vec<(PathBuf, PathBuf)> },
    TrashCopiedTargets { targets: Vec<(PathBuf, PathBuf)> },
}

impl RecoveryAction {
    pub fn label(&self) -> &'static str {
        match self {
            Self::RenameBack { .. } => "Rename reversal",
            Self::MoveBack { .. } => "Move reversal",
            Self::BatchRenameBack { .. } => "Batch rename reversal",
            Self::TrashCopiedTargets { .. } => "Trash verified copied targets",
        }
    }
    pub fn len(&self) -> usize {
        match self {
            Self::RenameBack { pairs } | Self::BatchRenameBack { pairs } => pairs.len(),
            Self::MoveBack { moves } => moves.len(),
            Self::TrashCopiedTargets { targets } => targets.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryItemStatus {
    pub source: PathBuf,
    pub target: Option<PathBuf>,
    pub fingerprint_present: bool,
    pub verified: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryProposal {
    pub receipt_job_id: u64,
    pub kind: OperationKind,
    pub action: RecoveryAction,
    pub available: bool,
    pub already_reversed: bool,
    pub summary: String,
    pub reason: Option<String>,
    pub items: Vec<RecoveryItemStatus>,
    /// Typed authorization bound to the original journal receipt and the
    /// verified target/content/destination state. Required by the engine.
    pub precondition: Option<RecoveryPreconditions>,
}

impl RecoveryProposal {
    /// Actual direction of the proposed reversal for one receipt item:
    /// `(from, Some(to))` for rename/move/batch reversal, or
    /// `(copied_target, None)` when the action is Trash of a verified copy.
    pub fn reversal_direction(&self, item: &RecoveryItemStatus) -> (PathBuf, Option<PathBuf>) {
        match self.kind {
            OperationKind::Rename | OperationKind::Move | OperationKind::BatchRename => (
                item.target.clone().unwrap_or_else(|| item.source.clone()),
                Some(item.source.clone()),
            ),
            OperationKind::Copy => (
                item.target.clone().unwrap_or_else(|| item.source.clone()),
                None,
            ),
            _ => (item.source.clone(), item.target.clone()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RecoveryRequest {
    pub request_id: u64,
    pub receipts: Vec<OperationReceipt>,
    pub max_verify_bytes: u64,
}

#[derive(Debug, Clone)]
pub enum RecoveryEvent {
    Progress {
        request_id: u64,
        checked: usize,
        total: usize,
    },
    Finished {
        request_id: u64,
        proposals: Vec<RecoveryProposal>,
        cancelled: bool,
    },
}

#[derive(Debug)]
enum RecoveryCommand {
    Plan(RecoveryRequest),
}

pub struct RecoveryClient {
    commands: SyncSender<RecoveryCommand>,
    results: Receiver<RecoveryEvent>,
    latest_request: Arc<AtomicU64>,
    cancel_flag: Arc<AtomicBool>,
    wake_pending: Arc<AtomicBool>,
    _worker: JoinHandle<()>,
}

impl RecoveryClient {
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (cmd_tx, cmd_rx) = sync_channel::<RecoveryCommand>(COMMAND_QUEUE_CAPACITY);
        let (res_tx, res_rx) = sync_channel::<RecoveryEvent>(RESULT_QUEUE_CAPACITY);
        let latest_request = Arc::new(AtomicU64::new(0));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let wake_pending = Arc::new(AtomicBool::new(false));
        let worker_latest = Arc::clone(&latest_request);
        let worker_cancel = Arc::clone(&cancel_flag);
        let worker_wake_pending = Arc::clone(&wake_pending);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let worker = thread::Builder::new()
            .name("zet-files-recovery".to_string())
            .spawn(move || {
                let emitter = RecoveryEmitter {
                    tx: res_tx,
                    wake_pending: worker_wake_pending,
                    wake,
                };
                while let Ok(RecoveryCommand::Plan(request)) = cmd_rx.recv() {
                    if worker_latest.load(Ordering::Acquire) != request.request_id {
                        continue;
                    }
                    worker_cancel.store(false, Ordering::Release);
                    let stopped = || {
                        worker_cancel.load(Ordering::Acquire)
                            || worker_latest.load(Ordering::Acquire) != request.request_id
                    };
                    let proposals = plan_recovery(&request, &stopped, &emitter);
                    let _ = emitter.send(RecoveryEvent::Finished {
                        request_id: request.request_id,
                        proposals,
                        cancelled: stopped(),
                    });
                }
            })
            .expect("spawn recovery worker");
        Self {
            commands: cmd_tx,
            results: res_rx,
            latest_request,
            cancel_flag,
            wake_pending,
            _worker: worker,
        }
    }

    pub fn request(&self, request: RecoveryRequest) -> Result<(), String> {
        self.cancel_flag.store(true, Ordering::Release);
        self.latest_request
            .store(request.request_id, Ordering::Release);
        match self.commands.try_send(RecoveryCommand::Plan(request)) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err("Recovery worker is busy; try again".to_string()),
            Err(TrySendError::Disconnected(_)) => Err("Recovery worker is unavailable".to_string()),
        }
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::Release);
        self.latest_request.store(u64::MAX, Ordering::Release);
    }

    pub fn begin_drain(&self) {
        self.wake_pending.store(false, Ordering::Release);
    }

    pub fn try_recv(&self) -> Option<RecoveryEvent> {
        self.results.try_recv().ok()
    }
}

impl Drop for RecoveryClient {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct RecoveryEmitter {
    tx: SyncSender<RecoveryEvent>,
    wake_pending: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl RecoveryEmitter {
    fn send(&self, event: RecoveryEvent) -> bool {
        if self.tx.send(event).is_err() {
            return false;
        }
        if !self.wake_pending.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
        true
    }
}

fn path_absent(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(format!(
            "original path is occupied: {}",
            crate::fs::sanitize_os_str(path.as_os_str())
        )),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("cannot inspect original path: {err}")),
    }
}

fn fingerprint_matches(
    path: &Path,
    expected: Option<&RecoveryFingerprint>,
) -> Result<bool, String> {
    let Some(expected) = expected else {
        return Ok(false);
    };
    let current = RecoveryFingerprint::capture(path);
    Ok(current.is_some_and(|cur| expected.matches(&cur)))
}

/// Verify that two files or directory trees have identical content. Symlinks
/// are compared as links (never followed), and traversal is bounded.
pub fn verify_content_equality(
    source: &Path,
    target: &Path,
    budget: &mut u64,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    crate::ops::preconditions::verify_paths_content_equal(source, target, budget, cancelled)
}

fn plan_recovery(
    request: &RecoveryRequest,
    stopped: &dyn Fn() -> bool,
    emitter: &RecoveryEmitter,
) -> Vec<RecoveryProposal> {
    let mut proposals = Vec::new();
    let total = request.receipts.len().min(MAX_RECOVERY_RECEIPTS);
    for (idx, receipt) in request.receipts.iter().take(total).enumerate() {
        if stopped() {
            break;
        }
        let _ = emitter.send(RecoveryEvent::Progress {
            request_id: request.request_id,
            checked: idx,
            total,
        });
        if !matches!(
            receipt.kind,
            OperationKind::Rename
                | OperationKind::Move
                | OperationKind::BatchRename
                | OperationKind::Copy
        ) {
            continue;
        }
        let success_items: Vec<&ReceiptItem> = receipt
            .items
            .iter()
            .filter(|i| i.outcome.is_success())
            .collect();
        if success_items.is_empty() {
            continue;
        }
        let success_targets: std::collections::HashSet<PathBuf> = success_items
            .iter()
            .filter_map(|item| item.target.clone())
            .collect();
        let mut item_statuses = Vec::new();
        let mut pairs: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut pre_items: Vec<RecoveryItemPrecondition> = Vec::new();
        let mut reason: Option<String> = None;
        let mut already_reversed = false;
        let mut budget = request.max_verify_bytes.min(MAX_RECOVERY_VERIFY_BYTES);
        for item in &success_items {
            if stopped() {
                break;
            }
            let Some(target) = item.target.clone() else {
                let detail = "receipt item has no target path".to_string();
                item_statuses.push(RecoveryItemStatus {
                    source: item.source.clone(),
                    target: None,
                    fingerprint_present: item.target_fingerprint.is_some(),
                    verified: false,
                    detail: detail.clone(),
                });
                reason.get_or_insert(detail);
                continue;
            };
            let fp_present = item.target_fingerprint.is_some();
            let mut detail = String::new();
            let mut verified = true;
            match fs::symlink_metadata(&target) {
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    verified = false;
                    if fs::symlink_metadata(&item.source).is_ok() {
                        already_reversed = true;
                        detail = "target is absent and original path exists (already reversed or moved before)".to_string();
                    } else {
                        detail =
                            "target is missing (already reversed or moved externally)".to_string();
                    }
                }
                Err(err) => {
                    verified = false;
                    detail = format!("target unavailable: {err}");
                }
                Ok(_) => {
                    if !fp_present {
                        verified = false;
                        detail =
                            "receipt predates recovery fingerprints; reversal refused".to_string();
                    } else if !fingerprint_matches(&target, item.target_fingerprint.as_ref())
                        .unwrap_or(false)
                    {
                        verified = false;
                        detail =
                            "target identity/metadata changed after operation; reversal refused"
                                .to_string();
                    }
                }
            }
            let mut target_verified: Option<VerifiedPath> = None;
            let mut retained_original: Option<VerifiedPath> = None;
            let mut destination_parent: Option<RecoveryFingerprint> = None;
            if verified {
                match receipt.kind {
                    OperationKind::Rename | OperationKind::Move | OperationKind::BatchRename => {
                        let occupied_by_batch_target = receipt.kind == OperationKind::BatchRename
                            && item.source != target
                            && success_targets.contains(&item.source);
                        let destination_check = if occupied_by_batch_target {
                            Ok(())
                        } else {
                            path_absent(&item.source)
                        };
                        if let Err(err) = destination_check {
                            verified = false;
                            detail = err;
                        } else if let Some(parent) = item.source.parent() {
                            if receipt.kind == OperationKind::Move
                                && item.source.file_name() != target.file_name()
                            {
                                verified = false;
                                detail =
                                    "move source/target basenames differ; reversal unsupported"
                                        .to_string();
                            } else {
                                match capture_directory_identity(parent) {
                                    Ok(identity) => {
                                        destination_parent = Some(identity);
                                        detail = if occupied_by_batch_target {
                                            "target identity verified; original path occupied by another verified batch target".to_string()
                                        } else {
                                            "target identity verified; original path free"
                                                .to_string()
                                        };
                                    }
                                    Err(err) => {
                                        verified = false;
                                        detail = format!("original folder unavailable: {err}");
                                    }
                                }
                            }
                        } else {
                            verified = false;
                            detail = "original path has no parent".to_string();
                        }
                    }
                    OperationKind::Copy => {
                        if target == item.source {
                            verified = false;
                            detail = "copy source and target are identical paths; reversal refused"
                                .to_string();
                        } else {
                            match verify_content_equality(
                                &item.source,
                                &target,
                                &mut budget,
                                stopped,
                            ) {
                                Ok(()) => {
                                    detail = "target identity verified; source still content-equal"
                                        .to_string();
                                }
                                Err(err) if err == "cancelled" => {
                                    verified = false;
                                    detail = "verification cancelled".to_string();
                                }
                                Err(err) => {
                                    verified = false;
                                    detail =
                                        format!("copy reversal content verification failed: {err}");
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            if verified {
                match VerifiedPath::capture(&target, &mut budget, stopped) {
                    Ok(path) => {
                        let identity_bound = item
                            .target_fingerprint
                            .as_ref()
                            .is_some_and(|fp| fp.matches(&path.identity));
                        let content_bound = item
                            .target_content_fingerprint
                            .as_ref()
                            .is_some_and(|content| content == &path.content);
                        if identity_bound && content_bound {
                            target_verified = Some(path);
                        } else {
                            verified = false;
                            detail = if content_bound {
                                "target changed while recovery verification was captured"
                                    .to_string()
                            } else if item.target_content_fingerprint.is_none() {
                                "receipt predates recovery content fingerprints; reversal refused"
                                    .to_string()
                            } else {
                                "target content or directory descendants changed after operation; reversal refused"
                                    .to_string()
                            };
                        }
                    }
                    Err(err) if err == "cancelled" => {
                        verified = false;
                        detail = "verification cancelled".to_string();
                    }
                    Err(err) => {
                        verified = false;
                        detail = format!("target content fingerprint failed: {err}");
                    }
                }
            }
            if verified && receipt.kind == OperationKind::Copy {
                match VerifiedPath::capture(&item.source, &mut budget, stopped) {
                    Ok(original) => retained_original = Some(original),
                    Err(err) if err == "cancelled" => {
                        verified = false;
                        detail = "verification cancelled".to_string();
                    }
                    Err(err) => {
                        verified = false;
                        detail = format!("retained original fingerprint failed: {err}");
                    }
                }
            }
            if verified
                && let (Some(target_path), Some(target_fp), Some(target_content)) = (
                    target_verified.as_ref(),
                    item.target_fingerprint.as_ref(),
                    item.target_content_fingerprint.as_ref(),
                )
            {
                let destination = if receipt.kind == OperationKind::Copy {
                    retained_original
                        .clone()
                        .map(|original| RecoveryDestinationCondition::RetainOriginal { original })
                } else {
                    destination_parent.clone().map(|parent_identity| {
                        RecoveryDestinationCondition::RestoreTo {
                            path: item.source.clone(),
                            condition: DestinationCondition::Absent { parent_identity },
                        }
                    })
                };
                if let Some(destination) = destination {
                    pre_items.push(RecoveryItemPrecondition {
                        original_source: item.source.clone(),
                        original_target: target.clone(),
                        receipt_target_fingerprint: target_fp.clone(),
                        receipt_target_content_fingerprint: target_content.clone(),
                        target: target_path.clone(),
                        destination,
                    });
                } else {
                    verified = false;
                    detail = "recovery destination condition could not be verified".to_string();
                }
            }
            item_statuses.push(RecoveryItemStatus {
                source: item.source.clone(),
                target: Some(target.clone()),
                fingerprint_present: fp_present,
                verified,
                detail: detail.clone(),
            });
            if verified {
                pairs.push((target, item.source.clone()));
            } else if reason.is_none() {
                reason = Some(detail);
            }
        }
        let mut available = reason.is_none() && pairs.len() == success_items.len() && !stopped();
        let action = match receipt.kind {
            OperationKind::Rename => RecoveryAction::RenameBack { pairs },
            OperationKind::Move => RecoveryAction::MoveBack { moves: pairs },
            OperationKind::BatchRename => RecoveryAction::BatchRenameBack { pairs },
            OperationKind::Copy => RecoveryAction::TrashCopiedTargets { targets: pairs },
            _ => continue,
        };
        let action_kind = match receipt.kind {
            OperationKind::Rename => RecoveryActionKind::RenameBack,
            OperationKind::Move => RecoveryActionKind::MoveBack,
            OperationKind::BatchRename => RecoveryActionKind::BatchRenameBack,
            OperationKind::Copy => RecoveryActionKind::TrashCopiedTargets,
            _ => continue,
        };
        let precondition = if available {
            let allowed_targets: std::collections::HashSet<PathBuf> = pre_items
                .iter()
                .map(|item| item.target.path.clone())
                .collect();
            for item in &mut pre_items {
                if let RecoveryDestinationCondition::RestoreTo { path, condition } =
                    &mut item.destination
                    && allowed_targets.contains(path)
                    && *path != item.target.path
                {
                    let parent_identity = match condition {
                        DestinationCondition::Absent { parent_identity } => parent_identity.clone(),
                        DestinationCondition::ExistingSourceInPlan { parent_identity } => {
                            parent_identity.clone()
                        }
                        DestinationCondition::VerifiedExisting { .. } => {
                            // Invalid shape is caught below.
                            item.receipt_target_fingerprint.clone()
                        }
                    };
                    *condition = DestinationCondition::ExistingSourceInPlan { parent_identity };
                }
            }
            let pre = RecoveryPreconditions {
                receipt_job_id: receipt.job_id,
                receipt_kind: receipt.kind,
                action: action_kind,
                items: pre_items,
            };
            match pre
                .validate_shape()
                .and_then(|()| pre.verify_filesystem(stopped))
            {
                Ok(()) => Some(pre),
                Err(err) => {
                    available = false;
                    reason = Some(format!("verified recovery authorization invalid: {err}"));
                    None
                }
            }
        } else {
            None
        };
        let action_label = action.label();
        let summary = if already_reversed {
            "Already reversed or target no longer present".to_string()
        } else if available {
            format!("{} — {} verified item(s)", action_label, action.len())
        } else {
            format!(
                "Unavailable — {}",
                reason.as_deref().unwrap_or("verification failed")
            )
        };
        proposals.push(RecoveryProposal {
            receipt_job_id: receipt.job_id,
            kind: receipt.kind,
            action,
            available,
            already_reversed,
            summary,
            reason,
            items: item_statuses,
            precondition,
        });
    }
    proposals
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{ItemOutcome, JobState, RecoveryFingerprint};
    use std::time::Duration;

    fn item(source: &Path, target: &Path, fp: Option<RecoveryFingerprint>) -> ReceiptItem {
        let content = {
            let mut budget = crate::ops::preconditions::MAX_PRECONDITION_HASH_BYTES;
            crate::ops::preconditions::capture_content_fingerprint(target, &mut budget, &|| false)
                .ok()
        };
        ReceiptItem {
            source: source.to_path_buf(),
            target: Some(target.to_path_buf()),
            outcome: ItemOutcome::Succeeded,
            error: None,
            bytes: 0,
            notes: Vec::new(),
            target_fingerprint: fp,
            target_content_fingerprint: content,
        }
    }

    fn receipt(kind: OperationKind, items: Vec<ReceiptItem>) -> OperationReceipt {
        OperationReceipt {
            job_id: 42,
            kind,
            state: JobState::Succeeded,
            started_ms: 0,
            finished_ms: 1,
            items,
            total_bytes: 0,
            attempted_bytes: 0,
            summary: "test".into(),
            notes: Vec::new(),
            recovered: false,
        }
    }

    fn wait_proposals(client: &RecoveryClient, request_id: u64) -> Vec<RecoveryProposal> {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if let Some(RecoveryEvent::Finished {
                request_id: rid,
                proposals,
                ..
            }) = client.try_recv()
                && rid == request_id
            {
                return proposals;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("recovery planning timed out");
    }

    #[test]
    fn rename_move_batch_and_copy_reversals_verify_and_refuse_unsafe_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let old = tmp.path().join("old.txt");
        let new = tmp.path().join("new.txt");
        fs::write(&new, "content").unwrap();
        let fp = RecoveryFingerprint::capture(&new).unwrap();
        let client = RecoveryClient::spawn(|| {});
        client
            .request(RecoveryRequest {
                request_id: 1,
                receipts: vec![receipt(
                    OperationKind::Rename,
                    vec![item(&old, &new, Some(fp.clone()))],
                )],
                max_verify_bytes: 1024 * 1024,
            })
            .unwrap();
        let proposals = wait_proposals(&client, 1);
        assert_eq!(proposals.len(), 1);
        assert!(proposals[0].available);
        assert_eq!(
            proposals[0].action,
            RecoveryAction::RenameBack {
                pairs: vec![(new.clone(), old.clone())]
            }
        );

        // Modified target refuses reversal.
        fs::write(&new, "changed-content").unwrap();
        client
            .request(RecoveryRequest {
                request_id: 2,
                receipts: vec![receipt(
                    OperationKind::Rename,
                    vec![item(&old, &new, Some(fp))],
                )],
                max_verify_bytes: 1024 * 1024,
            })
            .unwrap();
        let proposals = wait_proposals(&client, 2);
        assert!(!proposals[0].available);
        assert!(
            proposals[0]
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("changed")
        );

        // Old receipt without fingerprint refuses honestly.
        let client2 = RecoveryClient::spawn(|| {});
        client2
            .request(RecoveryRequest {
                request_id: 3,
                receipts: vec![receipt(OperationKind::Rename, vec![item(&old, &new, None)])],
                max_verify_bytes: 1024 * 1024,
            })
            .unwrap();
        let proposals = wait_proposals(&client2, 3);
        assert!(!proposals[0].available);
        assert!(
            proposals[0]
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("predates")
        );

        // Copy reversal requires unchanged equal source; trashing target only
        // proposed when source content still matches.
        let src = tmp.path().join("src.txt");
        let copy = tmp.path().join("copy.txt");
        fs::write(&src, "same-copy").unwrap();
        fs::write(&copy, "same-copy").unwrap();
        let copy_fp = RecoveryFingerprint::capture(&copy).unwrap();
        client
            .request(RecoveryRequest {
                request_id: 4,
                receipts: vec![receipt(
                    OperationKind::Copy,
                    vec![item(&src, &copy, Some(copy_fp.clone()))],
                )],
                max_verify_bytes: 1024 * 1024,
            })
            .unwrap();
        let proposals = wait_proposals(&client, 4);
        assert!(proposals[0].available);
        assert_eq!(
            proposals[0].action,
            RecoveryAction::TrashCopiedTargets {
                targets: vec![(copy.clone(), src.clone())]
            }
        );
        fs::write(&src, "source-changed").unwrap();
        client
            .request(RecoveryRequest {
                request_id: 5,
                receipts: vec![receipt(
                    OperationKind::Copy,
                    vec![item(&src, &copy, Some(copy_fp))],
                )],
                max_verify_bytes: 1024 * 1024,
            })
            .unwrap();
        let proposals = wait_proposals(&client, 5);
        assert!(!proposals[0].available);
        assert!(
            proposals[0]
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("content verification")
        );
    }

    #[test]
    fn batch_rename_receipt_proposes_verified_batch_reversal() {
        let tmp = tempfile::tempdir().unwrap();
        let old_a = tmp.path().join("a.txt");
        let old_b = tmp.path().join("b.txt");
        let new_a = tmp.path().join("x.txt");
        let new_b = tmp.path().join("y.txt");
        fs::write(&new_a, "A").unwrap();
        fs::write(&new_b, "B").unwrap();
        let items = vec![
            item(&old_a, &new_a, RecoveryFingerprint::capture(&new_a)),
            item(&old_b, &new_b, RecoveryFingerprint::capture(&new_b)),
        ];
        let client = RecoveryClient::spawn(|| {});
        client
            .request(RecoveryRequest {
                request_id: 7,
                receipts: vec![receipt(OperationKind::BatchRename, items)],
                max_verify_bytes: 1024 * 1024,
            })
            .unwrap();
        let proposals = wait_proposals(&client, 7);
        assert_eq!(proposals.len(), 1);
        assert!(proposals[0].available);
        assert_eq!(
            proposals[0].action,
            RecoveryAction::BatchRenameBack {
                pairs: vec![(new_a, old_a), (new_b, old_b)]
            }
        );
    }

    #[test]
    fn directory_copy_equality_and_occupied_source_refusal() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let tgt = tmp.path().join("tgt");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::create_dir_all(tgt.join("sub")).unwrap();
        fs::write(src.join("sub/a"), "abc").unwrap();
        fs::write(tgt.join("sub/a"), "abc").unwrap();
        let mut budget = 1024;
        assert!(verify_content_equality(&src, &tgt, &mut budget, &|| false).is_ok());
        fs::write(tgt.join("sub/a"), "abd").unwrap();
        let mut budget = 1024;
        assert!(verify_content_equality(&src, &tgt, &mut budget, &|| false).is_err());

        // Occupied original path blocks move reversal.
        let old = tmp.path().join("old-dir");
        let new = tmp.path().join("new-dir");
        fs::create_dir(&new).unwrap();
        fs::create_dir(&old).unwrap();
        let fp = RecoveryFingerprint::capture(&new).unwrap();
        let client = RecoveryClient::spawn(|| {});
        client
            .request(RecoveryRequest {
                request_id: 1,
                receipts: vec![receipt(
                    OperationKind::Move,
                    vec![item(&old, &new, Some(fp))],
                )],
                max_verify_bytes: 1024,
            })
            .unwrap();
        let proposals = wait_proposals(&client, 1);
        assert!(!proposals[0].available);
        assert!(
            proposals[0]
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("occupied")
        );
    }
}
