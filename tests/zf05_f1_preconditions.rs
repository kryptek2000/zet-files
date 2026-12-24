//! ZF-05-F1 verification/authorization binding regression tests.
//!
//! These exercise the production workers and authoritative operation engine:
//! typed preconditions must remain bound to verified paths, identities,
//! content fingerprints and destination conditions through queue waits and
//! conflict dialogs; stale/missing/mismatched authorization fails closed.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zet_files::compare::{
    CompareClient, CompareEntry, CompareEvent, CompareRequest, CompareSummary,
};
use zet_files::duplicates::{DuplicateClient, DuplicateEvent, DuplicateGroup, VerifyCandidate};
use zet_files::ops::engine::{ConflictChoice, TestFaults};
use zet_files::ops::{
    BatchRenamePreconditions, ConflictPolicy, DuplicateCleanupPreconditions, JobState,
    MAX_PRECONDITION_HASH_BYTES, OpEvent, OperationEngine, OperationKind, OperationReceipt,
    OperationRequest,
};
use zet_files::recovery::{
    RecoveryAction, RecoveryClient, RecoveryEvent, RecoveryProposal, RecoveryRequest,
};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct TestEnv {
    _guard: std::sync::MutexGuard<'static, ()>,
    _tmp: TempDir,
    root: PathBuf,
    trash: PathBuf,
}

impl TestEnv {
    fn new() -> Self {
        let guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        let state = tmp.path().join("state");
        let trash = tmp.path().join("trash");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&state).unwrap();
        fs::create_dir_all(&trash).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&trash, fs::Permissions::from_mode(0o700)).unwrap();
        unsafe {
            std::env::set_var("ZET_FILES_STATE_DIR", &state);
            std::env::set_var("ZET_FILES_TRASH_DIR", &trash);
        }
        Self {
            _guard: guard,
            _tmp: tmp,
            root,
            trash,
        }
    }
    fn trash_names(&self) -> Vec<String> {
        fs::read_dir(self.trash.join("files"))
            .map(|rd| {
                let mut names: Vec<String> = rd
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect();
                names.sort();
                names
            })
            .unwrap_or_default()
    }
    fn trash_contents(&self) -> Vec<Vec<u8>> {
        fs::read_dir(self.trash.join("files"))
            .map(|rd| {
                let mut out: Vec<Vec<u8>> = rd
                    .flatten()
                    .filter_map(|e| fs::read(e.path()).ok())
                    .collect();
                out.sort();
                out
            })
            .unwrap_or_default()
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        unsafe {
            std::env::remove_var("ZET_FILES_STATE_DIR");
            std::env::remove_var("ZET_FILES_TRASH_DIR");
        }
    }
}

fn drive_many(engine: &OperationEngine, job_ids: &[u64]) -> Vec<OperationReceipt> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut found: HashMap<u64, OperationReceipt> = HashMap::new();
    while found.len() < job_ids.len() {
        assert!(Instant::now() < deadline, "operation timeout");
        engine.begin_drain();
        while let Some(event) = engine.try_recv() {
            match event {
                OpEvent::Conflict(prompt) => {
                    engine.resolve_conflict(
                        prompt.job_id,
                        prompt.conflict_id,
                        zet_files::ops::ConflictDecision {
                            choice: ConflictChoice::Skip,
                            apply_to_remaining: false,
                        },
                    );
                }
                OpEvent::JobFinished(receipt) if job_ids.contains(&receipt.job_id) => {
                    found.insert(receipt.job_id, receipt);
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    job_ids
        .iter()
        .map(|id| found.remove(id).expect("receipt for job"))
        .collect()
}

fn drive(engine: &OperationEngine, job: u64) -> OperationReceipt {
    drive_many(engine, &[job]).remove(0)
}

fn drive_conflict_replace_then_modify(
    engine: &OperationEngine,
    job: u64,
    source: &Path,
    replacement: &[u8],
) -> OperationReceipt {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut saw_conflict = false;
    loop {
        assert!(Instant::now() < deadline, "conflict operation timeout");
        engine.begin_drain();
        while let Some(event) = engine.try_recv() {
            match event {
                OpEvent::Conflict(prompt) => {
                    saw_conflict = true;
                    fs::write(source, replacement).unwrap();
                    engine.resolve_conflict(
                        prompt.job_id,
                        prompt.conflict_id,
                        zet_files::ops::ConflictDecision {
                            choice: ConflictChoice::Replace,
                            apply_to_remaining: false,
                        },
                    );
                }
                OpEvent::JobFinished(receipt) if receipt.job_id == job => {
                    assert!(saw_conflict, "expected conflict dialog before revalidation");
                    return receipt;
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait_duplicate_groups(
    client: &DuplicateClient,
    request: u64,
) -> (Vec<DuplicateGroup>, zet_files::duplicates::DuplicateSummary) {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut groups = Vec::new();
    let mut summary = None;
    while Instant::now() < deadline {
        client.begin_drain();
        while let Some(event) = client.try_recv() {
            match event {
                DuplicateEvent::Batch {
                    request_id,
                    groups: mut batch,
                    ..
                } if request_id == request => groups.append(&mut batch),
                DuplicateEvent::Finished {
                    request_id,
                    summary: s,
                } if request_id == request => summary = Some(s),
                _ => {}
            }
        }
        if summary.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    (groups, summary.expect("duplicate scan finished"))
}

fn wait_duplicate_verified(
    client: &DuplicateClient,
    request: u64,
) -> (
    Vec<zet_files::duplicates::DuplicateVerification>,
    Vec<zet_files::duplicates::DuplicateRejection>,
    Option<DuplicateCleanupPreconditions>,
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < deadline, "duplicate verification timeout");
        client.begin_drain();
        while let Some(event) = client.try_recv() {
            if let DuplicateEvent::Verified {
                request_id,
                verified,
                rejected,
                authorization,
                cancelled,
            } = event
                && request_id == request
            {
                assert!(!cancelled);
                return (verified, rejected, authorization);
            }
        }
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn candidate(group: &DuplicateGroup, selected: &Path, remaining: Vec<PathBuf>) -> VerifyCandidate {
    let file = group
        .files
        .iter()
        .find(|f| f.path == selected)
        .unwrap_or_else(|| panic!("selected {} not in group", selected.display()))
        .clone();
    VerifyCandidate {
        group_id: group.id,
        file,
        expected_hash: group.hash,
        remaining_group_paths: remaining,
    }
}

fn scan_duplicates_result(
    client: &DuplicateClient,
    root: &Path,
    request_id: u64,
) -> (Vec<DuplicateGroup>, zet_files::duplicates::DuplicateSummary) {
    client
        .request(zet_files::duplicates::DuplicateRequest {
            request_id,
            roots: vec![root.to_path_buf()],
            include_hidden: false,
            max_hash_bytes: 16 * 1024 * 1024,
            test_delay_per_entry: None,
        })
        .unwrap();
    wait_duplicate_groups(client, request_id)
}

fn scan_duplicates(client: &DuplicateClient, root: &Path, request_id: u64) -> Vec<DuplicateGroup> {
    scan_duplicates_result(client, root, request_id).0
}

fn wait_recovery(client: &RecoveryClient, request: u64) -> Vec<RecoveryProposal> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < deadline, "recovery timeout");
        client.begin_drain();
        while let Some(event) = client.try_recv() {
            if let RecoveryEvent::Finished {
                request_id,
                proposals,
                ..
            } = event
                && request_id == request
            {
                return proposals;
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn compare_entry(
    left: &Path,
    right: &Path,
    content: bool,
    request_id: u64,
) -> (CompareEntry, Vec<CompareEntry>, CompareSummary) {
    let client = CompareClient::spawn(|| {});
    client
        .request(CompareRequest {
            request_id,
            left: left.to_path_buf(),
            right: right.to_path_buf(),
            compare_content: content,
            include_hidden: false,
            test_delay_per_entry: None,
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut entries = Vec::new();
    let mut summary = None;
    while Instant::now() < deadline {
        client.begin_drain();
        while let Some(event) = client.try_recv() {
            match event {
                CompareEvent::Batch { entries: b, .. } => entries.extend(b),
                CompareEvent::Finished { summary: s, .. } => summary = Some(s),
                _ => {}
            }
        }
        if summary.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    let entry = entries
        .first()
        .cloned()
        .unwrap_or_else(|| panic!("missing compare entry in {:?}", entries.len()));
    (entry, entries, summary.expect("compare finished"))
}

fn verified_batch_request(pairs: Vec<(PathBuf, PathBuf)>) -> OperationRequest {
    let mut budget = MAX_PRECONDITION_HASH_BYTES;
    let pre = BatchRenamePreconditions::capture(&pairs, &mut budget, &|| false)
        .expect("verified batch precondition capture");
    OperationRequest::batch_rename_verified(pre, ConflictPolicy::Ask)
}

fn assert_failed_without_success(receipt: &OperationReceipt) {
    assert_eq!(receipt.state, JobState::Failed, "{receipt:?}");
    assert!(
        receipt.items.iter().all(|item| !item.outcome.is_success()),
        "{receipt:?}"
    );
}

#[test]
fn stale_duplicate_cleanup_rejects_replacement_and_same_size_modification() {
    let env = TestEnv::new();
    let dir = env.root.join("dups");
    fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    fs::write(&a, b"duplicate-content").unwrap();
    fs::write(&b, b"duplicate-content").unwrap();
    let client = DuplicateClient::spawn(|| {});
    let (groups, summary) = scan_duplicates_result(&client, &dir, 1);
    assert_eq!(groups.len(), 1);
    let group = groups[0].clone();
    // 2 independent copies are one reclaimable copy; the retained copy is
    // not counted as reclaimable. Hardlink aliases do not double count.
    assert_eq!(group.independent_copies, 2);
    assert_eq!(group.reclaimable_estimate, group.size);
    assert_eq!(summary.reclaimable_estimate, group.size);

    client
        .verify_for_trash(2, vec![candidate(&group, &b, vec![a.clone()])])
        .unwrap();
    let (verified, rejected, authorization) = wait_duplicate_verified(&client, 2);
    assert_eq!(verified.len(), 1);
    assert!(rejected.is_empty(), "{rejected:?}");
    let stale_auth = authorization.expect("verified authorization");

    // Replacement after verification (new inode/content).
    fs::remove_file(&b).unwrap();
    fs::write(&b, b"REPLACED-UNIQUE-CONTENT").unwrap();
    // Fresh verification refuses the replacement.
    let meta = fs::symlink_metadata(&b).unwrap();
    client
        .verify_for_trash(
            3,
            vec![VerifyCandidate {
                group_id: group.id,
                file: zet_files::duplicates::DuplicateFile {
                    path: b.clone(),
                    size: meta.len(),
                    modified_ms: None,
                    dev: meta.dev(),
                    ino: meta.ino(),
                    nlink: meta.nlink(),
                },
                expected_hash: group.hash,
                remaining_group_paths: vec![a.clone()],
            }],
        )
        .unwrap();
    let (fresh_verified, fresh_rejected, fresh_auth) = wait_duplicate_verified(&client, 3);
    assert!(fresh_verified.is_empty());
    assert!(!fresh_rejected.is_empty());
    assert!(fresh_auth.is_none());

    let engine = OperationEngine::spawn(|| {});
    let job = engine
        .submit(OperationRequest::duplicate_cleanup_verified(
            stale_auth,
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert_eq!(fs::read(&b).unwrap(), b"REPLACED-UNIQUE-CONTENT");
    assert!(a.exists());
    assert!(env.trash_contents().is_empty());

    // Same-size in-place content modification after fresh verification.
    fs::write(&b, b"duplicate-content").unwrap();
    let groups = scan_duplicates(&client, &dir, 4);
    let group = groups[0].clone();
    client
        .verify_for_trash(5, vec![candidate(&group, &b, vec![a.clone()])])
        .unwrap();
    let (_, _, auth) = wait_duplicate_verified(&client, 5);
    let auth = auth.expect("fresh authorization");
    let ino_before = fs::symlink_metadata(&b).unwrap().ino();
    let mut f = fs::OpenOptions::new().write(true).open(&b).unwrap();
    f.write_all(b"DIFFERENT-CONTENT").unwrap();
    f.sync_all().unwrap();
    drop(f);
    assert_eq!(fs::symlink_metadata(&b).unwrap().ino(), ino_before);
    assert_eq!(fs::symlink_metadata(&b).unwrap().len(), 17);
    let job = engine
        .submit(OperationRequest::duplicate_cleanup_verified(
            auth,
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert_eq!(fs::read(&b).unwrap(), b"DIFFERENT-CONTENT");
    assert!(a.exists());
    assert!(env.trash_contents().is_empty());
}

#[test]
fn duplicate_cleanup_set_handles_hardlinks_multiple_targets_retained_changes_and_queue() {
    let env = TestEnv::new();
    let dir = env.root.join("set");
    fs::create_dir_all(&dir).unwrap();
    let x = b"group-one-content";
    let y = b"group-two-content";
    let a1 = dir.join("a1.bin");
    let a1_link = dir.join("a1-link.bin");
    let a2 = dir.join("a2.bin");
    let b1 = dir.join("b1.bin");
    let b2 = dir.join("b2.bin");
    fs::write(&a1, x).unwrap();
    fs::hard_link(&a1, &a1_link).unwrap();
    fs::write(&a2, x).unwrap();
    fs::write(&b1, y).unwrap();
    fs::write(&b2, y).unwrap();
    let client = DuplicateClient::spawn(|| {});
    let groups = scan_duplicates(&client, &dir, 1);
    assert_eq!(groups.len(), 2);
    let gx = groups
        .iter()
        .find(|g| g.files.iter().any(|f| f.path == a1))
        .unwrap()
        .clone();
    let gy = groups
        .iter()
        .find(|g| g.files.iter().any(|f| f.path == b1))
        .unwrap()
        .clone();
    assert_eq!(gx.independent_copies, 2);
    assert_eq!(gx.hardlink_paths, 1);
    assert_eq!(gx.reclaimable_estimate, gx.size); // one independent copy retained
    assert_eq!(gy.reclaimable_estimate, gy.size);

    // Selecting all paths in a group must fail closed (no retained copy).
    client
        .verify_for_trash(
            2,
            vec![
                candidate(&gx, &a1, vec![]),
                candidate(&gx, &a1_link, vec![]),
                candidate(&gx, &a2, vec![]),
            ],
        )
        .unwrap();
    let (_, rejected, auth) = wait_duplicate_verified(&client, 2);
    assert!(!rejected.is_empty());
    assert!(auth.is_none());

    // Multiple selected targets across groups, including hardlink aliases of
    // one inode while an independent equal copy remains outside the set.
    let candidates = vec![
        candidate(&gx, &a1, vec![a2.clone()]),
        candidate(&gx, &a1_link, vec![a2.clone()]),
        candidate(&gy, &b2, vec![b1.clone()]),
    ];
    client.verify_for_trash(3, candidates).unwrap();
    let (verified, rejected, auth) = wait_duplicate_verified(&client, 3);
    assert_eq!(verified.len(), 3, "{rejected:?}");
    assert!(rejected.is_empty());
    let auth = auth.expect("set authorization");
    assert_eq!(auth.items.len(), 3);
    assert_eq!(auth.retained.len(), 2);
    auth.validate_shape().unwrap();
    let engine = OperationEngine::spawn(|| {});
    let job = engine
        .submit(OperationRequest::duplicate_cleanup_verified(
            auth,
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert!(!a1.exists() && !a1_link.exists() && !b2.exists());
    assert!(a2.exists() && b1.exists());
    let trash = env.trash_contents();
    assert_eq!(trash.len(), 3);
    assert!(trash.contains(&x.to_vec()) && trash.contains(&y.to_vec()));

    // Retained copy may itself be a hardlink alias of one selected target:
    // trashing that target updates the shared inode ctime, so later items in
    // the same authorized set must remain valid while content/identity stay
    // exact and the retained alias survives.
    let alias_dir = env.root.join("alias-retained");
    fs::create_dir_all(&alias_dir).unwrap();
    let ax = b"alias-retained-content";
    let a1 = alias_dir.join("a1.bin");
    let a1_link = alias_dir.join("a1-link.bin");
    let b2 = alias_dir.join("b2.bin");
    fs::write(&a1, ax).unwrap();
    fs::hard_link(&a1, &a1_link).unwrap();
    fs::write(&b2, ax).unwrap();
    let groups = scan_duplicates(&client, &alias_dir, 4);
    let group = groups[0].clone();
    client
        .verify_for_trash(
            5,
            vec![
                candidate(&group, &a1, vec![a1_link.clone()]),
                candidate(&group, &b2, vec![a1_link.clone()]),
            ],
        )
        .unwrap();
    let (verified, rejected, authorization) = wait_duplicate_verified(&client, 5);
    assert_eq!(verified.len(), 2, "{rejected:?}");
    assert!(rejected.is_empty());
    let authorization = authorization.expect("hardlink retained-copy authorization");
    assert_eq!(authorization.retained.len(), 1);
    assert_eq!(authorization.retained[0].copy.path, a1_link);
    let job = engine
        .submit(OperationRequest::duplicate_cleanup_verified(
            authorization,
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert!(!a1.exists() && !b2.exists());
    assert!(a1_link.exists());
    assert_eq!(fs::read(&a1_link).unwrap(), ax);
}

#[test]
fn duplicate_cleanup_retained_copy_removal_and_queued_requests_fail_closed() {
    let env = TestEnv::new();
    let dir = env.root.join("retained");
    fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    fs::write(&a, b"same-content").unwrap();
    fs::write(&b, b"same-content").unwrap();
    let client = DuplicateClient::spawn(|| {});
    let groups = scan_duplicates(&client, &dir, 1);
    let group = groups[0].clone();

    // Retained copy modified after verification.
    client
        .verify_for_trash(2, vec![candidate(&group, &b, vec![a.clone()])])
        .unwrap();
    let (_, _, auth) = wait_duplicate_verified(&client, 2);
    let auth = auth.expect("authorization");
    fs::write(&a, b"changed-retained").unwrap();
    let engine = OperationEngine::spawn(|| {});
    let job = engine
        .submit(OperationRequest::duplicate_cleanup_verified(
            auth,
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert!(b.exists());
    assert_eq!(fs::read(&a).unwrap(), b"changed-retained");

    // Restore, then two queued requests each rely on the other target as the
    // retained copy. Only the first can succeed; the second must fail closed.
    fs::write(&a, b"same-content").unwrap();
    let groups = scan_duplicates(&client, &dir, 3);
    let group = groups[0].clone();
    client
        .verify_for_trash(4, vec![candidate(&group, &a, vec![b.clone()])])
        .unwrap();
    let (_, _, auth_a) = wait_duplicate_verified(&client, 4);
    let auth_a = auth_a.expect("auth a");
    client
        .verify_for_trash(5, vec![candidate(&group, &b, vec![a.clone()])])
        .unwrap();
    let (_, _, auth_b) = wait_duplicate_verified(&client, 5);
    let auth_b = auth_b.expect("auth b");
    let engine = OperationEngine::spawn(|| {});
    let job1 = engine
        .submit(OperationRequest::duplicate_cleanup_verified(
            auth_a,
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let job2 = engine
        .submit(OperationRequest::duplicate_cleanup_verified(
            auth_b,
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipts = drive_many(&engine, &[job1, job2]);
    assert_eq!(receipts[0].state, JobState::Succeeded, "{:?}", receipts[0]);
    assert_failed_without_success(&receipts[1]);
    assert!(!a.exists());
    assert!(b.exists());
    assert_eq!(fs::read(&b).unwrap(), b"same-content");
    assert_eq!(env.trash_names().len(), 1);
}

#[test]
fn recovery_rename_and_move_stale_actions_fail_closed_and_unchanged_succeed() {
    let env = TestEnv::new();
    let dir = env.root.join("recover-rm");
    fs::create_dir_all(&dir).unwrap();
    let engine = OperationEngine::spawn(|| {});
    let recovery = RecoveryClient::spawn(|| {});

    // Unchanged rename reversal succeeds; repeating the stale authorization
    // fails closed.
    let old = dir.join("old.txt");
    let new = dir.join("new.txt");
    fs::write(&old, b"important").unwrap();
    let job = engine
        .submit(OperationRequest::rename(
            old.clone(),
            OsString::from("new.txt"),
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Succeeded);
    recovery
        .request(RecoveryRequest {
            request_id: 1,
            receipts: vec![receipt],
            max_verify_bytes: 4 * 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_recovery(&recovery, 1);
    let pre = proposals[0]
        .precondition
        .clone()
        .expect("rename precondition");
    let job = engine
        .submit(OperationRequest::recovery_rename(
            pre.clone(),
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert_eq!(fs::read(&old).unwrap(), b"important");
    assert!(!new.exists());
    let job = engine
        .submit(OperationRequest::recovery_rename(pre, ConflictPolicy::Ask))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert_eq!(fs::read(&old).unwrap(), b"important");
    assert!(!new.exists());

    // Changed target after recovery verification fails closed.
    let old2 = dir.join("old2.txt");
    let new2 = dir.join("new2.txt");
    fs::write(&old2, b"important").unwrap();
    let job = engine
        .submit(OperationRequest::rename(
            old2.clone(),
            OsString::from("new2.txt"),
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    recovery
        .request(RecoveryRequest {
            request_id: 2,
            receipts: vec![receipt],
            max_verify_bytes: 4 * 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_recovery(&recovery, 2);
    let pre = proposals[0]
        .precondition
        .clone()
        .expect("rename precondition");
    fs::write(&new2, b"changed!!").unwrap(); // same size, in-place inode
    let job = engine
        .submit(OperationRequest::recovery_rename(pre, ConflictPolicy::Ask))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert!(!old2.exists());
    assert_eq!(fs::read(&new2).unwrap(), b"changed!!");

    // Move reversal: destination conflict after verification and changed
    // target both fail closed; unchanged move reverses successfully.
    let src_dir = dir.join("src");
    let dst_dir = dir.join("dst");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();
    let moved_old = src_dir.join("move.txt");
    let moved_new = dst_dir.join("move.txt");
    fs::write(&moved_old, b"move-body").unwrap();
    let job = engine
        .submit(OperationRequest::move_items(
            vec![moved_old.clone()],
            dst_dir.clone(),
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    recovery
        .request(RecoveryRequest {
            request_id: 3,
            receipts: vec![receipt.clone()],
            max_verify_bytes: 4 * 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_recovery(&recovery, 3);
    let pre = proposals[0]
        .precondition
        .clone()
        .expect("move precondition");
    fs::write(&moved_old, b"conflict").unwrap();
    let job = engine
        .submit(OperationRequest::recovery_move(
            pre.clone(),
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert_eq!(fs::read(&moved_old).unwrap(), b"conflict");
    assert_eq!(fs::read(&moved_new).unwrap(), b"move-body");
    fs::remove_file(&moved_old).unwrap();
    fs::write(&moved_new, b"move-bodX").unwrap(); // same size modified target
    let job = engine
        .submit(OperationRequest::recovery_move(pre, ConflictPolicy::Ask))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert!(!moved_old.exists());
    assert_eq!(fs::read(&moved_new).unwrap(), b"move-bodX");

    // Fresh unchanged move reversal succeeds.
    fs::remove_file(&moved_new).unwrap();
    fs::write(&moved_old, b"move-body-2").unwrap();
    let job = engine
        .submit(OperationRequest::move_items(
            vec![moved_old.clone()],
            dst_dir.clone(),
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Succeeded);
    recovery
        .request(RecoveryRequest {
            request_id: 4,
            receipts: vec![receipt],
            max_verify_bytes: 4 * 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_recovery(&recovery, 4);
    let pre = proposals[0]
        .precondition
        .clone()
        .expect("move precondition");
    let job = engine
        .submit(OperationRequest::recovery_move(pre, ConflictPolicy::Ask))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert_eq!(fs::read(&moved_old).unwrap(), b"move-body-2");
    assert!(!moved_new.exists());
}

#[test]
fn recovery_batch_and_copy_stale_descendant_changes_fail_closed() {
    let env = TestEnv::new();
    let dir = env.root.join("recover-bc");
    fs::create_dir_all(&dir).unwrap();
    let engine = OperationEngine::spawn(|| {});
    let recovery = RecoveryClient::spawn(|| {});

    // Batch rename reversal success and changed-target stale refusal.
    let c = dir.join("c.txt");
    let d = dir.join("d.txt");
    let e = dir.join("e.txt");
    fs::write(&c, b"C").unwrap();
    fs::write(&d, b"D").unwrap();
    let job = engine
        .submit(verified_batch_request(vec![
            (c.clone(), d.clone()),
            (d.clone(), e.clone()),
        ]))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    recovery
        .request(RecoveryRequest {
            request_id: 1,
            receipts: vec![receipt.clone()],
            max_verify_bytes: 4 * 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_recovery(&recovery, 1);
    assert_eq!(
        proposals[0].action,
        RecoveryAction::BatchRenameBack {
            pairs: vec![(d.clone(), c.clone()), (e.clone(), d.clone())]
        }
    );
    let pre = proposals[0]
        .precondition
        .clone()
        .expect("batch precondition");
    // Modify one target content in place before execution.
    fs::write(&d, b"X").unwrap();
    let job = engine
        .submit(OperationRequest::recovery_batch_rename(
            pre,
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert!(!c.exists());
    assert_eq!(fs::read(&d).unwrap(), b"X");
    assert_eq!(fs::read(&e).unwrap(), b"D");

    // Fresh unchanged batch reversal succeeds and reverses the chain.
    let c2 = dir.join("c2.txt");
    let d2 = dir.join("d2.txt");
    let e2 = dir.join("e2.txt");
    fs::write(&c2, b"C2").unwrap();
    fs::write(&d2, b"D2").unwrap();
    let job = engine
        .submit(verified_batch_request(vec![
            (c2.clone(), d2.clone()),
            (d2.clone(), e2.clone()),
        ]))
        .unwrap();
    let receipt = drive(&engine, job);
    recovery
        .request(RecoveryRequest {
            request_id: 2,
            receipts: vec![receipt],
            max_verify_bytes: 4 * 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_recovery(&recovery, 2);
    let pre = proposals[0]
        .precondition
        .clone()
        .expect("batch precondition");
    let job = engine
        .submit(OperationRequest::recovery_batch_rename(
            pre.clone(),
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert_eq!(fs::read(&c2).unwrap(), b"C2");
    assert_eq!(fs::read(&d2).unwrap(), b"D2");
    assert!(!e2.exists());
    let job = engine
        .submit(OperationRequest::recovery_batch_rename(
            pre,
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);

    // Copy recovery: modified retained original, missing retained original,
    // changed target, directory descendant changes, success and stale repeat.
    let copy_src = dir.join("copy-source.txt");
    let copy_dir = dir.join("copy-target");
    fs::create_dir_all(&copy_dir).unwrap();
    fs::write(&copy_src, b"copy-body").unwrap();
    let job = engine
        .submit(OperationRequest::copy(
            vec![copy_src.clone()],
            copy_dir.clone(),
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let copy_receipt = drive(&engine, job);
    assert_eq!(copy_receipt.state, JobState::Succeeded);
    let copied = copy_dir.join("copy-source.txt");
    recovery
        .request(RecoveryRequest {
            request_id: 3,
            receipts: vec![copy_receipt.clone()],
            max_verify_bytes: 4 * 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_recovery(&recovery, 3);
    let pre = proposals[0]
        .precondition
        .clone()
        .expect("copy precondition");
    // Modify retained original in place (same size).
    fs::write(&copy_src, b"copy-bodX").unwrap();
    let job = engine
        .submit(OperationRequest::recovery_trash(pre, ConflictPolicy::Ask))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert_eq!(fs::read(&copy_src).unwrap(), b"copy-bodX");
    assert_eq!(fs::read(&copied).unwrap(), b"copy-body");

    // Restore source, then remove retained original entirely.
    fs::write(&copy_src, b"copy-body").unwrap();
    recovery
        .request(RecoveryRequest {
            request_id: 4,
            receipts: vec![copy_receipt.clone()],
            max_verify_bytes: 4 * 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_recovery(&recovery, 4);
    let pre = proposals[0]
        .precondition
        .clone()
        .expect("copy precondition");
    fs::remove_file(&copy_src).unwrap();
    let job = engine
        .submit(OperationRequest::recovery_trash(pre, ConflictPolicy::Ask))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert!(copied.exists());

    // Changed copied target after verification.
    fs::write(&copy_src, b"copy-body").unwrap();
    recovery
        .request(RecoveryRequest {
            request_id: 5,
            receipts: vec![copy_receipt.clone()],
            max_verify_bytes: 4 * 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_recovery(&recovery, 5);
    assert!(proposals[0].available, "{:?}", proposals[0]);
    let pre = proposals[0]
        .precondition
        .clone()
        .expect("copy precondition");
    fs::write(&copied, b"copy-bodX").unwrap();
    let job = engine
        .submit(OperationRequest::recovery_trash(pre, ConflictPolicy::Ask))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert_eq!(fs::read(&copied).unwrap(), b"copy-bodX");

    // Fresh unchanged copy reversal succeeds; repeating stale authorization
    // fails closed.
    let copy_src2 = dir.join("copy-source-2.txt");
    let copy_dir2 = dir.join("copy-target-2");
    fs::create_dir_all(&copy_dir2).unwrap();
    fs::write(&copy_src2, b"copy-body-2").unwrap();
    let job = engine
        .submit(OperationRequest::copy(
            vec![copy_src2.clone()],
            copy_dir2.clone(),
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let copy_receipt2 = drive(&engine, job);
    assert_eq!(
        copy_receipt2.state,
        JobState::Succeeded,
        "{copy_receipt2:?}"
    );
    let copied2 = copy_dir2.join("copy-source-2.txt");
    recovery
        .request(RecoveryRequest {
            request_id: 6,
            receipts: vec![copy_receipt2],
            max_verify_bytes: 4 * 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_recovery(&recovery, 6);
    let pre = proposals[0]
        .precondition
        .clone()
        .expect("copy precondition");
    let job = engine
        .submit(OperationRequest::recovery_trash(
            pre.clone(),
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert!(!copied2.exists());
    assert_eq!(fs::read(&copy_src2).unwrap(), b"copy-body-2");
    assert!(env.trash_contents().contains(&b"copy-body-2".to_vec()));
    let job = engine
        .submit(OperationRequest::recovery_trash(pre, ConflictPolicy::Ask))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);

    // Directory descendants: changing a descendant file after a move/dir-copy
    // proposal must be rejected even though the directory inode is unchanged.
    let dir_src = dir.join("tree-src");
    let dir_dst = dir.join("tree-dst");
    fs::create_dir_all(dir_src.join("nested")).unwrap();
    fs::create_dir_all(&dir_dst).unwrap();
    let child = dir_src.join("nested/leaf.txt");
    let original = b"leaf-content";
    fs::write(&child, original).unwrap();
    let job = engine
        .submit(OperationRequest::copy(
            vec![dir_src.clone()],
            dir_dst.clone(),
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    let copied_dir = dir_dst.join("tree-src");
    recovery
        .request(RecoveryRequest {
            request_id: 7,
            receipts: vec![receipt],
            max_verify_bytes: 4 * 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_recovery(&recovery, 7);
    let pre = proposals[0]
        .precondition
        .clone()
        .expect("dir copy precondition");
    fs::write(copied_dir.join("nested/leaf.txt"), b"leaf-changed").unwrap();
    let job = engine
        .submit(OperationRequest::recovery_trash(pre, ConflictPolicy::Ask))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert!(copied_dir.join("nested/leaf.txt").exists());
    assert_eq!(fs::read(&child).unwrap(), original);

    // Renamed directory descendant changed after proposal.
    let old_tree = dir.join("old-tree");
    let new_tree = dir.join("new-tree");
    fs::create_dir_all(old_tree.join("deep")).unwrap();
    fs::write(old_tree.join("deep/child.txt"), b"tree-data").unwrap();
    let job = engine
        .submit(OperationRequest::rename(
            old_tree.clone(),
            OsString::from("new-tree"),
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    recovery
        .request(RecoveryRequest {
            request_id: 8,
            receipts: vec![receipt],
            max_verify_bytes: 4 * 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_recovery(&recovery, 8);
    let pre = proposals[0]
        .precondition
        .clone()
        .expect("dir rename precondition");
    fs::write(new_tree.join("deep/child.txt"), b"tree-datX").unwrap();
    let job = engine
        .submit(OperationRequest::recovery_rename(pre, ConflictPolicy::Ask))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert!(!old_tree.exists());
    assert_eq!(
        fs::read(new_tree.join("deep/child.txt")).unwrap(),
        b"tree-datX"
    );
}

#[test]
fn batch_rename_source_replacement_and_compare_conflict_revalidation() {
    let env = TestEnv::new();
    let dir = env.root.join("stale-batch");
    fs::create_dir_all(&dir).unwrap();
    let engine = OperationEngine::spawn(|| {});

    // Source replaced after preview capture.
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    fs::write(&a, b"same-body").unwrap();
    let mut budget = MAX_PRECONDITION_HASH_BYTES;
    let pre = BatchRenamePreconditions::capture(&[(a.clone(), b.clone())], &mut budget, &|| false)
        .unwrap();
    fs::remove_file(&a).unwrap();
    fs::write(&a, b"same-body").unwrap(); // new inode, same content
    let job = engine
        .submit(OperationRequest::batch_rename_verified(
            pre,
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert!(a.exists() && !b.exists());
    assert!(receipt.summary.contains("stale") || receipt.summary.contains("changed"));

    // Same-size in-place content modification after preview capture.
    let c = dir.join("c.txt");
    let d = dir.join("d.txt");
    fs::write(&c, b"body-one").unwrap();
    let mut budget = MAX_PRECONDITION_HASH_BYTES;
    let pre = BatchRenamePreconditions::capture(&[(c.clone(), d.clone())], &mut budget, &|| false)
        .unwrap();
    fs::write(&c, b"body-two").unwrap();
    let job = engine
        .submit(OperationRequest::batch_rename_verified(
            pre,
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert_eq!(fs::read(&c).unwrap(), b"body-two");
    assert!(!d.exists());

    // Path-only batch rename requests must now fail closed.
    let e = dir.join("e.txt");
    let f = dir.join("f.txt");
    fs::write(&e, b"e").unwrap();
    let job = engine
        .submit(OperationRequest::batch_rename(
            vec![(e.clone(), f.clone())],
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert!(e.exists() && !f.exists());
    assert!(receipt.summary.contains("confirmed verified preview"));

    // Compare transfer conflict-dialog revalidation: source changes while the
    // conflict prompt waits; resolving Replace must fail before mutating dest.
    let left = dir.join("left");
    let right = dir.join("right");
    fs::create_dir_all(&left).unwrap();
    fs::create_dir_all(&right).unwrap();
    let left_file = left.join("same.txt");
    let right_file = right.join("same.txt");
    fs::write(&left_file, b"alpha").unwrap();
    fs::write(&right_file, b"omega").unwrap();
    let (entry, entries, summary) = compare_entry(&left, &right, true, 9);
    assert_eq!(summary.changed, 1);
    assert_eq!(entries.len(), 1);
    assert!(entry.left_verified.is_some());
    assert!(entry.right_verified.is_some());
    let pre = entry
        .transfer_preconditions(true, false, &left, &right, 9)
        .expect("verified compare transfer precondition");
    let request = OperationRequest::verified_compare_copy(
        left_file.clone(),
        right.clone(),
        pre,
        ConflictPolicy::Ask,
    );
    let job = engine.submit(request).unwrap();
    let receipt = drive_conflict_replace_then_modify(&engine, job, &left_file, b"ALPHA");
    assert_failed_without_success(&receipt);
    assert_eq!(fs::read(&left_file).unwrap(), b"ALPHA");
    assert_eq!(fs::read(&right_file).unwrap(), b"omega");

    // Compare source replacement after comparison verification fails closed.
    let left2 = dir.join("left2");
    let right2 = dir.join("right2");
    fs::create_dir_all(&left2).unwrap();
    fs::create_dir_all(&right2).unwrap();
    fs::write(left2.join("replace.txt"), b"replace-body").unwrap();
    fs::write(right2.join("replace.txt"), b"replace-body").unwrap();
    let (entry_replace, _, _) = compare_entry(&left2, &right2, true, 13);
    let pre = entry_replace
        .transfer_preconditions(true, false, &left2, &right2, 13)
        .expect("compare replacement precondition");
    fs::remove_file(left2.join("replace.txt")).unwrap();
    fs::write(left2.join("replace.txt"), b"replace-body").unwrap(); // new inode
    let job = engine
        .submit(OperationRequest::verified_compare_copy(
            left2.join("replace.txt"),
            right2.clone(),
            pre,
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert_eq!(
        fs::read(right2.join("replace.txt")).unwrap(),
        b"replace-body"
    );

    // Metadata-only compare has no verified content fingerprint: transfer
    // authorization fails closed instead of falling back to path-only copy.
    let (entry_meta, _, _) = compare_entry(&left, &right, false, 10);
    assert!(entry_meta.left_verified.is_none());
    assert!(
        entry_meta
            .transfer_preconditions(true, false, &left, &right, 10)
            .is_err()
    );

    // Unchanged verified compare transfer succeeds (left-only file into a
    // verified destination directory).
    let left_only = left.join("left-only.txt");
    fs::write(&left_only, b"left-only-body").unwrap();
    let (entry_only, _, _) = compare_entry(&left_only, &right, true, 11);
    // Direct file pair target uses the opposite parent; rebuild a directory
    // compare for a clean non-conflicting destination.
    let _ = entry_only;
    fs::remove_file(&left_only).unwrap();
    fs::write(left.join("only.txt"), b"only-body").unwrap();
    let client = CompareClient::spawn(|| {});
    client
        .request(CompareRequest {
            request_id: 12,
            left: left.clone(),
            right: right.clone(),
            compare_content: true,
            include_hidden: false,
            test_delay_per_entry: None,
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut only_entry = None;
    while Instant::now() < deadline && only_entry.is_none() {
        client.begin_drain();
        while let Some(event) = client.try_recv() {
            if let CompareEvent::Batch { entries, .. } = event
                && let Some(e) = entries
                    .into_iter()
                    .find(|e| e.relative == Path::new("only.txt"))
            {
                only_entry = Some(e);
            }
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    let only_entry = only_entry.expect("only.txt compare entry");
    let pre = only_entry
        .transfer_preconditions(true, false, &left, &right, 12)
        .expect("left-only verified precondition");
    let request = OperationRequest::verified_compare_copy(
        left.join("only.txt"),
        right.clone(),
        pre,
        ConflictPolicy::Ask,
    );
    let job = engine.submit(request).unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert_eq!(fs::read(right.join("only.txt")).unwrap(), b"only-body");
}

#[test]
fn queue_delay_revalidates_duplicate_cleanup_before_execution() {
    let env = TestEnv::new();
    let dir = env.root.join("queue");
    fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    fs::write(&a, b"queue-same-content").unwrap();
    fs::write(&b, b"queue-same-content").unwrap();
    let client = DuplicateClient::spawn(|| {});
    let groups = scan_duplicates(&client, &dir, 1);
    let group = groups[0].clone();
    client
        .verify_for_trash(2, vec![candidate(&group, &b, vec![a.clone()])])
        .unwrap();
    let (_, _, auth) = wait_duplicate_verified(&client, 2);
    let auth = auth.expect("authorization");

    // A slow verified batch rename occupies the single operation worker;
    // stale duplicate cleanup waits in the queue. The target is modified
    // before the queued cleanup is planned/executed.
    let blocker_dir = env.root.join("blocker");
    fs::create_dir_all(&blocker_dir).unwrap();
    let s1 = blocker_dir.join("s1.txt");
    let t1 = blocker_dir.join("t1.txt");
    let s2 = blocker_dir.join("s2.txt");
    let t2 = blocker_dir.join("t2.txt");
    fs::write(&s1, b"one").unwrap();
    fs::write(&s2, b"two").unwrap();
    let engine = OperationEngine::spawn_for_tests_with_faults(
        || {},
        TestFaults {
            batch_rename_delay: Some(Duration::from_millis(220)),
            ..TestFaults::default()
        },
    );
    let blocker_job = engine
        .submit(verified_batch_request(vec![
            (s1.clone(), t1.clone()),
            (s2.clone(), t2.clone()),
        ]))
        .unwrap();
    let cleanup_job = engine
        .submit(OperationRequest::duplicate_cleanup_verified(
            auth,
            ConflictPolicy::Ask,
        ))
        .unwrap();
    fs::write(&b, b"queue-same-contenX").unwrap();
    let receipts = drive_many(&engine, &[blocker_job, cleanup_job]);
    assert_eq!(receipts[0].state, JobState::Succeeded, "{:?}", receipts[0]);
    assert_failed_without_success(&receipts[1]);
    assert!(a.exists());
    assert_eq!(fs::read(&b).unwrap(), b"queue-same-contenX");
    assert!(env.trash_contents().is_empty());
}

#[test]
fn recovery_preview_reports_actual_reversal_direction() {
    let env = TestEnv::new();
    let dir = env.root.join("direction");
    fs::create_dir_all(&dir).unwrap();
    let old = dir.join("old.txt");
    let new = dir.join("new.txt");
    fs::write(&old, b"direction").unwrap();
    let engine = OperationEngine::spawn(|| {});
    let job = engine
        .submit(OperationRequest::rename(
            old.clone(),
            OsString::from("new.txt"),
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    let client = RecoveryClient::spawn(|| {});
    client
        .request(RecoveryRequest {
            request_id: 1,
            receipts: vec![receipt],
            max_verify_bytes: 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_recovery(&client, 1);
    let proposal = &proposals[0];
    let item = &proposal.items[0];
    let (from, to) = proposal.reversal_direction(item);
    assert_eq!(from, new);
    assert_eq!(to, Some(old.clone()));
    assert_eq!(item.source, old);
    assert_eq!(item.target.as_deref(), Some(new.as_path()));

    // Copy proposal direction is explicit Trash of the copied target, not a
    // misleading reverse arrow.
    let src = dir.join("src.txt");
    let copy_dir = dir.join("copy");
    fs::create_dir_all(&copy_dir).unwrap();
    fs::write(&src, b"copy-direction").unwrap();
    let job = engine
        .submit(OperationRequest::copy(
            vec![src.clone()],
            copy_dir.clone(),
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    client
        .request(RecoveryRequest {
            request_id: 2,
            receipts: vec![receipt],
            max_verify_bytes: 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_recovery(&client, 2);
    let proposal = &proposals[0];
    let (from, to) = proposal.reversal_direction(&proposal.items[0]);
    assert_eq!(from, copy_dir.join("src.txt"));
    assert_eq!(to, None);
    assert_eq!(proposal.kind, OperationKind::Copy);
}

#[test]
fn missing_or_tampered_preconditions_fail_closed_and_journal_accurate() {
    let env = TestEnv::new();
    let dir = env.root.join("failclosed");
    fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    fs::write(&a, b"fail-closed-content").unwrap();
    fs::write(&b, b"fail-closed-content").unwrap();
    let client = DuplicateClient::spawn(|| {});
    let groups = scan_duplicates(&client, &dir, 1);
    let group = groups[0].clone();
    client
        .verify_for_trash(2, vec![candidate(&group, &b, vec![a.clone()])])
        .unwrap();
    let (_, _, auth) = wait_duplicate_verified(&client, 2);
    let auth = auth.expect("authorization");

    let engine = OperationEngine::spawn(|| {});
    // Missing authorization on the verified operation kind.
    let mut request =
        OperationRequest::duplicate_cleanup_verified(auth.clone(), ConflictPolicy::Ask);
    request.preconditions = None;
    let job = engine.submit(request).unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert!(
        receipt
            .summary
            .contains("missing its authorized target set")
    );
    assert!(b.exists());
    assert!(env.trash_contents().is_empty());

    // Tampered/mismatched request source vs verified authorization.
    let mut tampered = auth.clone();
    tampered.items[0].target.path = dir.join("other.txt");
    let request = OperationRequest::duplicate_cleanup_verified(tampered, ConflictPolicy::Ask);
    let job = engine.submit(request).unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert!(
        receipt.summary.contains("stale") || receipt.summary.contains("missing"),
        "{}",
        receipt.summary
    );
    assert!(b.exists());

    // Journal persisted accurate failed outcomes (never Succeeded) for the
    // rejected verified operations.
    let receipts = zet_files::ops::journal::load_receipts(&zet_files::ops::journal_path())
        .expect("journal receipts");
    assert!(
        receipts
            .iter()
            .rev()
            .take(2)
            .all(|r| r.kind == OperationKind::VerifiedDuplicateCleanup
                && r.state == JobState::Failed),
        "{receipts:?}"
    );

    // Recovery request with missing authorization also fails closed and
    // retains the target.
    let old = dir.join("doc.txt");
    let new = dir.join("doc-renamed.txt");
    fs::write(&old, b"doc-body").unwrap();
    let job = engine
        .submit(OperationRequest::rename(
            old.clone(),
            OsString::from("doc-renamed.txt"),
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    let recovery = RecoveryClient::spawn(|| {});
    recovery
        .request(RecoveryRequest {
            request_id: 9,
            receipts: vec![receipt],
            max_verify_bytes: 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_recovery(&recovery, 9);
    let pre = proposals[0]
        .precondition
        .clone()
        .expect("recovery precondition");
    let mut request = OperationRequest::recovery_rename(pre, ConflictPolicy::Ask);
    request.preconditions = None;
    let job = engine.submit(request).unwrap();
    let receipt = drive(&engine, job);
    assert_failed_without_success(&receipt);
    assert!(receipt.summary.contains("requires verified journal-bound"));
    assert!(new.exists() && !old.exists());
}

#[test]
fn recovery_proposal_refuses_directory_descendants_changed_before_verification() {
    let env = TestEnv::new();
    let dir = env.root.join("descendants");
    fs::create_dir_all(&dir).unwrap();
    let old_tree = dir.join("tree-old");
    let new_tree = dir.join("tree-new");
    fs::create_dir_all(old_tree.join("deep")).unwrap();
    fs::write(old_tree.join("deep/leaf.txt"), b"leaf-original").unwrap();
    let engine = OperationEngine::spawn(|| {});
    let job = engine
        .submit(OperationRequest::rename(
            old_tree.clone(),
            OsString::from("tree-new"),
        ))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    // Changing a deep descendant does not alter the root directory inode,
    // mtime/ctime or metadata; the operation-time content fingerprint must
    // still refuse the recovery proposal.
    let leaf = new_tree.join("deep/leaf.txt");
    let root_meta_before = fs::symlink_metadata(&new_tree).unwrap();
    fs::write(&leaf, b"leaf-changed!").unwrap();
    let root_meta_after = fs::symlink_metadata(&new_tree).unwrap();
    assert_eq!(root_meta_before.ino(), root_meta_after.ino());
    let recovery = RecoveryClient::spawn(|| {});
    recovery
        .request(RecoveryRequest {
            request_id: 1,
            receipts: vec![receipt],
            max_verify_bytes: 4 * 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_recovery(&recovery, 1);
    assert!(!proposals[0].available, "{:?}", proposals[0]);
    assert!(proposals[0].precondition.is_none());
    assert!(
        proposals[0]
            .reason
            .as_deref()
            .unwrap_or("")
            .contains("content"),
        "{:?}",
        proposals[0].reason
    );
    assert!(new_tree.exists() && !old_tree.exists());
}
