//! ZF-05 integration tests: real operation-engine batch rename with
//! chains/cycles/rollback/partial receipts, plus end-to-end journal-backed
//! recovery proposals using real engine receipts.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zet_files::ops::engine::{ConflictChoice, TestFaults};
use zet_files::ops::{
    BatchRenamePreconditions, ConflictPolicy, ItemOutcome, JobState, MAX_PRECONDITION_HASH_BYTES,
    OpEvent, OperationEngine, OperationReceipt, OperationRequest,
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
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        unsafe {
            std::env::remove_var("ZET_FILES_STATE_DIR");
            std::env::remove_var("ZET_FILES_TRASH_DIR");
        }
    }
}

fn drive(engine: &OperationEngine, job_id: u64) -> OperationReceipt {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        assert!(Instant::now() < deadline, "operation timed out");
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
                OpEvent::JobFinished(receipt) if receipt.job_id == job_id => return receipt,
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn verified_batch_request(pairs: Vec<(PathBuf, PathBuf)>) -> OperationRequest {
    let mut budget = MAX_PRECONDITION_HASH_BYTES;
    let pre = BatchRenamePreconditions::capture(&pairs, &mut budget, &|| false)
        .expect("verified batch precondition capture");
    OperationRequest::batch_rename_verified(pre, ConflictPolicy::Ask)
}

fn wait_proposals(client: &RecoveryClient, request_id: u64) -> Vec<RecoveryProposal> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline, "recovery timeout");
        while let Some(event) = client.try_recv() {
            if let RecoveryEvent::Finished {
                request_id: rid,
                proposals,
                cancelled,
            } = event
                && rid == request_id
            {
                assert!(!cancelled);
                return proposals;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn batch_rename_real_engine_handles_chain_cycle_non_utf8_and_receipt_fingerprints() {
    let env = TestEnv::new();
    let dir = env.root.join("batch");
    fs::create_dir_all(&dir).unwrap();
    // Chain: a -> b, b -> c (c absent).
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    let c = dir.join("c.txt");
    fs::write(&a, b"A").unwrap();
    fs::write(&b, b"B").unwrap();
    let engine = OperationEngine::spawn(|| {});
    let req = verified_batch_request(vec![(a.clone(), b.clone()), (b.clone(), c.clone())]);
    let job = engine.submit(req).unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert_eq!(receipt.items.len(), 2);
    assert!(
        receipt
            .items
            .iter()
            .all(|i| i.outcome == ItemOutcome::Succeeded)
    );
    assert!(!a.exists());
    assert_eq!(fs::read(&b).unwrap(), b"A");
    assert_eq!(fs::read(&c).unwrap(), b"B");
    assert!(receipt.items.iter().all(|i| i.target_fingerprint.is_some()));

    // Cycle: x -> y, y -> x; contents swap.
    let x = dir.join("x.bin");
    let y = dir.join("y.bin");
    fs::write(&x, b"X").unwrap();
    fs::write(&y, b"Y").unwrap();
    let req = verified_batch_request(vec![(x.clone(), y.clone()), (y.clone(), x.clone())]);
    let job = engine.submit(req).unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert_eq!(fs::read(&x).unwrap(), b"Y");
    assert_eq!(fs::read(&y).unwrap(), b"X");

    // Non-UTF-8 filename renamed byte-exact.
    let raw_old = dir.join(OsString::from_vec(b"raw-\xff.txt".to_vec()));
    let raw_new = dir.join(OsString::from_vec(b"renamed-\xfe.txt".to_vec()));
    fs::write(&raw_old, b"raw").unwrap();
    let job = engine
        .submit(verified_batch_request(vec![(
            raw_old.clone(),
            raw_new.clone(),
        )]))
        .unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Succeeded);
    assert!(!raw_old.exists());
    assert_eq!(fs::read(&raw_new).unwrap(), b"raw");
}

#[test]
fn batch_rename_collision_partial_failure_and_cancel_rollback() {
    let env = TestEnv::new();
    let dir = env.root.join("batch2");
    fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    fs::write(&a, b"A").unwrap();
    fs::write(&b, b"B").unwrap();
    let engine = OperationEngine::spawn(|| {});
    // External collision after verified preview: the engine must refuse.
    let c = dir.join("c.txt");
    let request = verified_batch_request(vec![(a.clone(), c.clone())]);
    fs::write(&c, b"existing").unwrap();
    let job = engine.submit(request).unwrap();
    let receipt = drive(&engine, job);
    assert_eq!(receipt.state, JobState::Failed, "{receipt:?}");
    assert!(receipt.summary.contains("stale") || receipt.summary.contains("exists"));
    assert_eq!(fs::read(&a).unwrap(), b"A");
    assert_eq!(fs::read(&c).unwrap(), b"existing");

    // Partial: component 1 succeeds; component 2 fails after its verified
    // source changes during the deterministic staging delay.
    let ok_old = dir.join("ok.txt");
    let ok_new = dir.join("ok2.txt");
    let bad_old = dir.join("bad.txt");
    let bad_new = dir.join("bad2.txt");
    fs::write(&ok_old, b"ok").unwrap();
    fs::write(&bad_old, b"B").unwrap();
    let slow = OperationEngine::spawn_for_tests_with_faults(
        || {},
        TestFaults {
            batch_rename_delay: Some(Duration::from_millis(180)),
            ..TestFaults::default()
        },
    );
    let request = verified_batch_request(vec![
        (ok_old.clone(), ok_new.clone()),
        (bad_old.clone(), bad_new.clone()),
    ]);
    let job = slow.submit(request).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut staged = false;
    while Instant::now() < deadline {
        if fs::read_dir(&dir).ok().is_some_and(|rd| {
            rd.flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with(".zfbatch-"))
        }) {
            staged = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    assert!(staged, "first component should be staged during delay");
    fs::write(&bad_old, b"Z").unwrap();
    let receipt = drive(&slow, job);
    assert_eq!(receipt.state, JobState::Partial, "{receipt:?}");
    assert_eq!(fs::read(&ok_new).unwrap(), b"ok");
    assert!(!ok_old.exists());
    assert_eq!(fs::read(&bad_old).unwrap(), b"Z");
    assert!(!bad_new.exists());
    assert!(
        receipt
            .items
            .iter()
            .any(|i| i.outcome == ItemOutcome::Failed)
    );

    // Cancel during staged chain: rolled back to original paths.
    let s1 = dir.join("s1.txt");
    let s2 = dir.join("s2.txt");
    let t1 = dir.join("t1.txt");
    let t2 = dir.join("t2.txt");
    fs::write(&s1, b"one").unwrap();
    fs::write(&s2, b"two").unwrap();
    let cancel_engine = OperationEngine::spawn_for_tests_with_faults(
        || {},
        TestFaults {
            batch_rename_delay: Some(Duration::from_millis(120)),
            ..TestFaults::default()
        },
    );
    let job = cancel_engine
        .submit(verified_batch_request(vec![
            (s1.clone(), t1.clone()),
            (s2.clone(), t2.clone()),
        ]))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if fs::symlink_metadata(&s1).is_err() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    cancel_engine.cancel(job);
    let receipt = drive(&cancel_engine, job);
    assert!(
        matches!(receipt.state, JobState::Cancelled | JobState::Partial),
        "{receipt:?}"
    );
    assert_eq!(fs::read(&s1).unwrap(), b"one");
    assert_eq!(fs::read(&s2).unwrap(), b"two");
    assert!(!t1.exists());
    assert!(!t2.exists());
}

#[test]
fn journal_backed_recovery_executes_real_rename_copy_and_refuses_changes() {
    let env = TestEnv::new();
    let dir = env.root.join("recover");
    fs::create_dir_all(&dir).unwrap();
    let old = dir.join("doc.txt");
    let new = dir.join("doc-renamed.txt");
    fs::write(&old, b"important").unwrap();
    let engine = OperationEngine::spawn(|| {});
    let job = engine
        .submit(OperationRequest::rename(
            old.clone(),
            OsString::from("doc-renamed.txt"),
        ))
        .unwrap();
    let rename_receipt = drive(&engine, job);
    assert_eq!(rename_receipt.state, JobState::Succeeded);
    assert!(rename_receipt.items[0].target_fingerprint.is_some());
    let client = RecoveryClient::spawn(|| {});
    client
        .request(RecoveryRequest {
            request_id: 1,
            receipts: vec![rename_receipt.clone()],
            max_verify_bytes: 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_proposals(&client, 1);
    assert_eq!(proposals.len(), 1);
    assert!(proposals[0].available, "{:?}", proposals[0]);
    assert!(matches!(
        proposals[0].action,
        RecoveryAction::RenameBack { .. }
    ));
    // Execute the verified inverse through the operation engine using the
    // journal-bound recovery authorization (not an ordinary path-only rename).
    let rename_precondition = proposals[0]
        .precondition
        .clone()
        .expect("recovery precondition");
    let job = engine
        .submit(OperationRequest::recovery_rename(
            rename_precondition,
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let reverse_receipt = drive(&engine, job);
    assert_eq!(reverse_receipt.state, JobState::Succeeded);
    assert!(!new.exists());
    assert_eq!(fs::read(&old).unwrap(), b"important");
    // Original receipt now reports unavailable/already reversed.
    client
        .request(RecoveryRequest {
            request_id: 2,
            receipts: vec![rename_receipt],
            max_verify_bytes: 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_proposals(&client, 2);
    assert!(!proposals[0].available);
    assert!(proposals[0].already_reversed);

    // Real copy receipt; recovery proposes Trash of verified target only.
    let src = dir.join("source.txt");
    let target_dir = dir.join("target");
    fs::create_dir_all(&target_dir).unwrap();
    fs::write(&src, b"copy-body").unwrap();
    let job = engine
        .submit(OperationRequest::copy(
            vec![src.clone()],
            target_dir.clone(),
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let copy_receipt = drive(&engine, job);
    assert_eq!(copy_receipt.state, JobState::Succeeded);
    let copied = target_dir.join("source.txt");
    client
        .request(RecoveryRequest {
            request_id: 3,
            receipts: vec![copy_receipt.clone()],
            max_verify_bytes: 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_proposals(&client, 3);
    assert!(proposals[0].available, "{:?}", proposals[0]);
    assert_eq!(
        proposals[0].action,
        RecoveryAction::TrashCopiedTargets {
            targets: vec![(copied.clone(), src.clone())]
        }
    );
    // Mutate the source: copy reversal must refuse.
    fs::write(&src, b"copy-body-changed").unwrap();
    client
        .request(RecoveryRequest {
            request_id: 4,
            receipts: vec![copy_receipt.clone()],
            max_verify_bytes: 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_proposals(&client, 4);
    assert!(!proposals[0].available);

    // Execute explicit Trash of unaffected target through engine using a
    // fresh verified recovery precondition (source restored to equal).
    fs::write(&src, b"copy-body").unwrap();
    client
        .request(RecoveryRequest {
            request_id: 5,
            receipts: vec![copy_receipt],
            max_verify_bytes: 1024 * 1024,
        })
        .unwrap();
    let proposals = wait_proposals(&client, 5);
    assert!(proposals[0].available, "{:?}", proposals[0]);
    let copy_precondition = proposals[0]
        .precondition
        .clone()
        .expect("copy recovery precondition");
    let job = engine
        .submit(OperationRequest::recovery_trash(
            copy_precondition,
            ConflictPolicy::Ask,
        ))
        .unwrap();
    let trash_receipt = drive(&engine, job);
    assert_eq!(trash_receipt.state, JobState::Succeeded);
    assert!(!copied.exists());
    assert_eq!(fs::read(&src).unwrap(), b"copy-body");
    assert!(env.trash.exists());
    assert!(
        std::fs::read_dir(env.trash.join("files"))
            .unwrap()
            .next()
            .is_some()
    );
    let _ = OsStr::new("ok");
}

#[test]
fn batch_rename_permission_failure_leaves_source_intact_and_reports_failed() {
    use std::os::unix::fs::PermissionsExt;
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let env = TestEnv::new();
    let dir = env.root.join("readonly-dir");
    fs::create_dir(&dir).unwrap();
    let source = dir.join("a.txt");
    let target = dir.join("b.txt");
    fs::write(&source, b"protected").unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
    let request = verified_batch_request(vec![(source.clone(), target.clone())]);
    let engine = OperationEngine::spawn(|| {});
    let job = engine.submit(request).unwrap();
    let receipt = drive(&engine, job);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(receipt.state, JobState::Failed, "{receipt:?}");
    assert_eq!(fs::read(&source).unwrap(), b"protected");
    assert!(!target.exists());
    assert!(
        receipt
            .items
            .iter()
            .any(|i| i.outcome == ItemOutcome::Failed)
    );
}
