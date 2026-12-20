//! ZF-02 safe file operations engine integration tests. All fixtures live in
//! isolated temporary directories; owner files/Trash/state are never touched.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zet_files::ops::engine::{ConflictChoice, ConflictDecision};
use zet_files::ops::{
    ConflictPrompt, ItemOutcome, JobState, OpEvent, OperationEngine, OperationReceipt,
    OperationRequest, list_trash,
};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct TestEnv {
    _guard: MutexGuard<'static, ()>,
    _tmp: TempDir,
    root: PathBuf,
    trash: PathBuf,
    state: PathBuf,
}

impl TestEnv {
    fn new() -> Self {
        let guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        let trash = tmp.path().join("trash");
        let state = tmp.path().join("state");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&trash).unwrap();
        fs::create_dir_all(&state).unwrap();
        unsafe {
            std::env::set_var("ZET_FILES_TRASH_DIR", &trash);
            std::env::set_var("ZET_FILES_STATE_DIR", &state);
        }
        Self {
            _guard: guard,
            _tmp: tmp,
            root,
            trash,
            state,
        }
    }
    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
    fn journal(&self) -> PathBuf {
        self.state.join("ops-journal.jsonl")
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        unsafe {
            std::env::remove_var("ZET_FILES_TRASH_DIR");
            std::env::remove_var("ZET_FILES_STATE_DIR");
        }
    }
}

fn write_file(path: &Path, data: &[u8]) -> fs::Metadata {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, data).unwrap();
    fs::symlink_metadata(path).unwrap()
}

fn read_file(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap()
}

fn raw_name(bytes: &[u8]) -> OsString {
    OsString::from_vec(bytes.to_vec())
}

fn raw_path(parent: &Path, bytes: &[u8]) -> PathBuf {
    parent.join(raw_name(bytes))
}

fn drive<F>(engine: &OperationEngine, job_id: u64, mut on_conflict: F) -> OperationReceipt
where
    F: FnMut(&OperationEngine, &ConflictPrompt) -> Option<ConflictDecision>,
{
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for job {job_id}"
        );
        engine.begin_drain();
        while let Some(event) = engine.try_recv() {
            match event {
                OpEvent::Conflict(prompt) => {
                    let Some(decision) = on_conflict(engine, &prompt) else {
                        continue;
                    };
                    engine.resolve_conflict(prompt.job_id, prompt.conflict_id, decision);
                }
                OpEvent::JobFinished(receipt) if receipt.job_id == job_id => {
                    return receipt;
                }
                OpEvent::JobUpdate(_)
                | OpEvent::JobFinished(_)
                | OpEvent::TrashList { .. }
                | OpEvent::Recovered(_) => {}
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn run(engine: &OperationEngine, request: OperationRequest) -> OperationReceipt {
    let id = engine.submit(request).expect("submit");
    drive(engine, id, |_, _| None)
}

fn staging_leftovers(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(read) = fs::read_dir(dir) {
        for e in read.flatten() {
            if e.file_name().as_bytes().starts_with(b".zet-staging") {
                out.push(e.path());
            }
        }
    }
    out
}

fn dev_of(path: &Path) -> u64 {
    fs::symlink_metadata(path).unwrap().dev()
}

fn cross_fs_dirs() -> Option<(TempDir, TempDir)> {
    let mut candidates: Vec<PathBuf> = vec![std::env::temp_dir()];
    if Path::new("/dev/shm").is_dir() {
        candidates.push(PathBuf::from("/dev/shm"));
    }
    let target = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/zf02-crossfs");
    let _ = fs::create_dir_all(&target);
    if target.is_dir() {
        candidates.push(target);
    }
    let mut dirs = Vec::new();
    let mut devs = Vec::new();
    for cand in candidates {
        if let Ok(dir) = tempfile::tempdir_in(&cand) {
            let dev = fs::metadata(dir.path()).map(|m| m.dev()).unwrap_or(0);
            if dev != 0 && !devs.contains(&dev) {
                devs.push(dev);
                dirs.push(dir);
            }
            if dirs.len() == 2 {
                return Some((dirs.remove(0), dirs.remove(0)));
            }
        }
    }
    None
}

fn set_mtime(path: &Path, secs: i64, nsecs: i64) {
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    let times = [
        libc::timespec {
            tv_sec: secs as libc::time_t,
            tv_nsec: nsecs as libc::c_long,
        },
        libc::timespec {
            tv_sec: secs as libc::time_t,
            tv_nsec: nsecs as libc::c_long,
        },
    ];
    let rc = unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), times.as_ptr(), 0) };
    assert_eq!(
        rc,
        0,
        "utimensat failed: {}",
        std::io::Error::last_os_error()
    );
}

#[test]
fn create_file_folder_conflicts_and_validation() {
    let env = TestEnv::new();
    let engine = OperationEngine::spawn(|| {});
    assert!(env.journal().exists() || true);

    let receipt = run(
        &engine,
        OperationRequest::create_file(env.root.clone(), OsString::from("new.txt")),
    );
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert_eq!(receipt.items[0].outcome, ItemOutcome::Succeeded);
    assert!(env.path("new.txt").is_file());
    assert!(env.journal().exists());

    let receipt = run(
        &engine,
        OperationRequest::create_folder(env.root.clone(), OsString::from("new-dir")),
    );
    assert_eq!(receipt.state, JobState::Succeeded);
    assert!(env.path("new-dir").is_dir());

    // Invalid name fails validation without mutation.
    let receipt = run(
        &engine,
        OperationRequest::create_file(env.root.clone(), OsString::from("bad/name")),
    );
    assert_eq!(receipt.state, JobState::Failed);
    assert!(receipt.summary.contains("cannot contain /"));
    assert_eq!(receipt.items[0].outcome, ItemOutcome::Failed);

    // Existing file is never overwritten silently: Skip.
    write_file(&env.path("new.txt"), b"original");
    let mut req = OperationRequest::create_file(env.root.clone(), OsString::from("new.txt"));
    req.policy = zet_files::ops::ConflictPolicy::Skip;
    let receipt = run(&engine, req);
    assert_eq!(receipt.items[0].outcome, ItemOutcome::Skipped);
    assert_eq!(read_file(&env.path("new.txt")), b"original");

    // KeepBoth preserves original and creates a unique sibling.
    let mut req = OperationRequest::create_file(env.root.clone(), OsString::from("new.txt"));
    req.policy = zet_files::ops::ConflictPolicy::KeepBoth;
    let receipt = run(&engine, req);
    assert_eq!(receipt.items[0].outcome, ItemOutcome::KeptBoth);
    assert_eq!(read_file(&env.path("new.txt")), b"original");
    assert!(env.path("new (1).txt").is_file());

    // Explicit ReplaceAuthorized replaces atomically.
    let mut req = OperationRequest::create_file(env.root.clone(), OsString::from("new.txt"));
    req.policy = zet_files::ops::ConflictPolicy::ReplaceAuthorized;
    let receipt = run(&engine, req);
    assert_eq!(receipt.items[0].outcome, ItemOutcome::Replaced);
    assert_eq!(read_file(&env.path("new.txt")), b"");

    // Ask requires an explicit conflict decision (Replace).
    let mut req = OperationRequest::create_file(env.root.clone(), OsString::from("new.txt"));
    req.policy = zet_files::ops::ConflictPolicy::Ask;
    let id = engine.submit(req).unwrap();
    let receipt = drive(&engine, id, |_, prompt| {
        assert_eq!(prompt.job_id, id);
        Some(ConflictDecision {
            choice: ConflictChoice::Replace,
            apply_to_remaining: false,
        })
    });
    assert_eq!(receipt.items[0].outcome, ItemOutcome::Replaced);
    assert!(staging_leftovers(&env.root).is_empty());
}

#[test]
fn rename_preserves_raw_bytes_and_handles_conflicts() {
    let env = TestEnv::new();
    let engine = OperationEngine::spawn(|| {});
    let old = raw_path(&env.root, b"raw\xffname.txt");
    let new = raw_path(&env.root, b"renamed\xfename.txt");
    write_file(&old, b"raw identity");

    let receipt = run(
        &engine,
        OperationRequest::rename(old.clone(), raw_name(b"renamed\xfename.txt")),
    );
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert!(!old.exists());
    assert_eq!(read_file(&new), b"raw identity");
    assert_eq!(
        fs::read_dir(&env.root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().as_bytes().to_vec())
            .collect::<Vec<_>>(),
        vec![b"renamed\xfename.txt".to_vec()]
    );

    // Invalid rename names are rejected before mutation.
    let bad = env.path("keep.txt");
    write_file(&bad, b"keep");
    let receipt = run(
        &engine,
        OperationRequest::rename(bad.clone(), OsString::from("../escape")),
    );
    assert_eq!(receipt.state, JobState::Failed);
    assert!(bad.exists());

    // Same-name rename rejected.
    let receipt = run(
        &engine,
        OperationRequest::rename(bad.clone(), OsString::from("keep.txt")),
    );
    assert_eq!(receipt.state, JobState::Failed);
    assert!(bad.exists());

    // Rename conflict: Ask -> Replace explicitly replaces destination.
    let source = env.path("source.txt");
    let target = env.path("target.txt");
    write_file(&source, b"source-data");
    write_file(&target, b"target-old-data");
    let id = engine
        .submit(OperationRequest::rename(
            source.clone(),
            OsString::from("target.txt"),
        ))
        .unwrap();
    let mut seen = 0;
    let receipt = drive(&engine, id, |_, prompt| {
        seen += 1;
        assert_eq!(prompt.source, source);
        assert_eq!(prompt.target, target);
        Some(ConflictDecision {
            choice: ConflictChoice::Replace,
            apply_to_remaining: false,
        })
    });
    assert_eq!(seen, 1);
    assert_eq!(
        receipt.items[0].outcome,
        ItemOutcome::Replaced,
        "{receipt:?}"
    );
    assert!(!source.exists());
    assert_eq!(read_file(&target), b"source-data");

    // KeepBoth renames source to a unique name and leaves existing untouched.
    let source2 = env.path("target.txt");
    let blocker = env.path("blocker.txt");
    write_file(&source2, b"mover");
    write_file(&blocker, b"blocker-old");
    let mut req = OperationRequest::rename(source2.clone(), OsString::from("blocker.txt"));
    req.policy = zet_files::ops::ConflictPolicy::KeepBoth;
    let receipt = run(&engine, req);
    assert_eq!(
        receipt.items[0].outcome,
        ItemOutcome::KeptBoth,
        "{receipt:?}"
    );
    assert_eq!(read_file(&blocker), b"blocker-old");
    assert!(!source2.exists());
    assert!(env.path("blocker (1).txt").is_file());
}

#[test]
fn recursive_copy_preserves_metadata_hardlinks_sparse_symlinks_and_raw_names() {
    let env = TestEnv::new();
    let engine = OperationEngine::spawn(|| {});
    let src = env.path("tree");
    let dst = env.path("dest");
    fs::create_dir_all(&dst).unwrap();
    fs::create_dir_all(src.join("nested")).unwrap();
    let file = src.join("nested").join("file.txt");
    write_file(&file, b"hello metadata");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    set_mtime(&file, 1_700_000_123, 456_000_000);
    let src_file_meta = fs::symlink_metadata(&file).unwrap();

    // Hardlinks inside the tree are preserved as links.
    fs::hard_link(&file, src.join("nested").join("hardlink.txt")).unwrap();

    // Sparse file: large logical size with a small distinct tail.
    let sparse = src.join("sparse.bin");
    {
        let mut f = File::create(&sparse).unwrap();
        f.seek(SeekFrom::Start(4 * 1024 * 1024 - 4)).unwrap();
        f.write_all(b"TAIL").unwrap();
        f.sync_all().unwrap();
    }
    let src_sparse_meta = fs::symlink_metadata(&sparse).unwrap();
    assert!(src_sparse_meta.blocks() * 512 < src_sparse_meta.len());

    // Symlinks are copied as links, never followed (including a dir symlink).
    symlink("nested/file.txt", src.join("link-to-file")).unwrap();
    symlink("nested", src.join("link-to-dir")).unwrap();
    symlink("../missing-target", src.join("dangling")).unwrap();

    // Raw non-UTF-8 child name.
    let raw = raw_path(&src, b"raw\xff\xfe.txt");
    write_file(&raw, b"raw bytes");

    // Optional xattr if supported on this filesystem.
    let xattr_ok = {
        let cpath = std::ffi::CString::new(file.as_os_str().as_bytes()).unwrap();
        let name = std::ffi::CString::new("user.zf02").unwrap();
        let val = b"zattr";
        unsafe {
            libc::setxattr(
                cpath.as_ptr(),
                name.as_ptr(),
                val.as_ptr() as *const libc::c_void,
                val.len(),
                0,
            ) == 0
        }
    };

    let req = OperationRequest::copy(
        vec![src.clone()],
        dst.clone(),
        zet_files::ops::ConflictPolicy::Ask,
    );
    let receipt = run(&engine, req);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert_eq!(receipt.items[0].outcome, ItemOutcome::Succeeded);
    let out = dst.join("tree");
    assert_eq!(read_file(&out.join("nested/file.txt")), b"hello metadata");
    assert_eq!(
        read_file(&out.join("nested/hardlink.txt")),
        b"hello metadata"
    );
    let out_file = out.join("nested/file.txt");
    let out_hl = out.join("nested/hardlink.txt");
    assert_eq!(
        fs::symlink_metadata(&out_file).unwrap().ino(),
        fs::symlink_metadata(&out_hl).unwrap().ino(),
        "hardlinks preserved within operation"
    );
    let out_meta = fs::symlink_metadata(&out_file).unwrap();
    assert_eq!(out_meta.mode() & 0o7777, src_file_meta.mode() & 0o7777);
    assert_eq!(out_meta.mtime(), src_file_meta.mtime());
    assert_eq!(out_meta.mtime_nsec(), src_file_meta.mtime_nsec());

    let out_sparse_meta = fs::symlink_metadata(out.join("sparse.bin")).unwrap();
    assert_eq!(out_sparse_meta.len(), src_sparse_meta.len());
    assert!(
        out_sparse_meta.blocks() * 512 < out_sparse_meta.len(),
        "sparseness preserved"
    );
    let mut tail = Vec::new();
    let mut sparse_out = File::open(out.join("sparse.bin")).unwrap();
    sparse_out
        .seek(SeekFrom::Start(4 * 1024 * 1024 - 4))
        .unwrap();
    sparse_out.read_to_end(&mut tail).unwrap();
    assert_eq!(tail, b"TAIL");

    assert_eq!(
        fs::read_link(out.join("link-to-file")).unwrap(),
        PathBuf::from("nested/file.txt")
    );
    assert_eq!(
        fs::read_link(out.join("link-to-dir")).unwrap(),
        PathBuf::from("nested")
    );
    assert_eq!(
        fs::read_link(out.join("dangling")).unwrap(),
        PathBuf::from("../missing-target")
    );
    assert!(
        fs::symlink_metadata(out.join("link-to-dir"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(read_file(&raw_path(&out, b"raw\xff\xfe.txt")), b"raw bytes");
    assert_eq!(
        raw_path(&out, b"raw\xff\xfe.txt")
            .file_name()
            .unwrap()
            .as_bytes(),
        b"raw\xff\xfe.txt"
    );

    if xattr_ok {
        let cpath = std::ffi::CString::new(out_file.as_os_str().as_bytes()).unwrap();
        let name = std::ffi::CString::new("user.zf02").unwrap();
        let mut buf = [0u8; 16];
        let n = unsafe {
            libc::getxattr(
                cpath.as_ptr(),
                name.as_ptr(),
                buf.as_mut_ptr() as *mut libc::c_void,
                buf.len(),
            )
        };
        assert_eq!(n, 5, "xattr preserved");
        assert_eq!(&buf[..5], b"zattr");
    }
    assert!(src.exists(), "copy preserves source");
    assert!(staging_leftovers(&dst).is_empty());
}

#[test]
fn self_copy_and_special_files_are_rejected() {
    let env = TestEnv::new();
    let engine = OperationEngine::spawn(|| {});
    let dir = env.path("dir");
    fs::create_dir_all(dir.join("sub")).unwrap();
    write_file(&dir.join("a.txt"), b"a");

    let receipt = run(
        &engine,
        OperationRequest::copy(
            vec![dir.clone()],
            dir.join("sub"),
            zet_files::ops::ConflictPolicy::Ask,
        ),
    );
    assert_eq!(receipt.state, JobState::Failed, "{receipt:?}");
    assert!(
        receipt.items[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("itself")
    );
    assert!(!dir.join("sub/dir").exists());

    let receipt = run(
        &engine,
        OperationRequest::move_items(
            vec![dir.clone()],
            dir.join("sub"),
            zet_files::ops::ConflictPolicy::Ask,
        ),
    );
    assert_eq!(receipt.state, JobState::Failed);
    assert!(dir.exists());

    // FIFO special file is rejected without opening it.
    let fifo = env.path("pipe.fifo");
    let c = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let dest = env.path("dest");
    fs::create_dir_all(&dest).unwrap();
    let receipt = run(
        &engine,
        OperationRequest::copy(
            vec![fifo.clone()],
            dest.clone(),
            zet_files::ops::ConflictPolicy::Ask,
        ),
    );
    assert_eq!(receipt.state, JobState::Failed, "{receipt:?}");
    assert!(
        receipt.items[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("special")
    );
    assert!(fifo.exists());
    assert!(!dest.join("pipe.fifo").exists());
    assert!(staging_leftovers(&dest).is_empty());
}

#[test]
fn conflict_choices_for_copy_skip_keepboth_replace_and_ask() {
    let env = TestEnv::new();
    let engine = OperationEngine::spawn(|| {});
    let src = env.path("src.txt");
    let dest = env.path("dest");
    fs::create_dir_all(&dest).unwrap();
    write_file(&src, b"new-data");
    write_file(&dest.join("src.txt"), b"old-data");

    let mut req = OperationRequest::copy(
        vec![src.clone()],
        dest.clone(),
        zet_files::ops::ConflictPolicy::Skip,
    );
    let receipt = run(&engine, req.clone());
    assert_eq!(receipt.items[0].outcome, ItemOutcome::Skipped);
    assert_eq!(read_file(&dest.join("src.txt")), b"old-data");

    req.policy = zet_files::ops::ConflictPolicy::KeepBoth;
    let receipt = run(&engine, req.clone());
    assert_eq!(receipt.items[0].outcome, ItemOutcome::KeptBoth);
    assert_eq!(read_file(&dest.join("src.txt")), b"old-data");
    assert_eq!(read_file(&dest.join("src (1).txt")), b"new-data");

    req.policy = zet_files::ops::ConflictPolicy::ReplaceAuthorized;
    let receipt = run(&engine, req.clone());
    assert_eq!(
        receipt.items[0].outcome,
        ItemOutcome::Replaced,
        "{receipt:?}"
    );
    assert_eq!(read_file(&dest.join("src.txt")), b"new-data");
    assert_eq!(read_file(&src), b"new-data", "copy preserves source");

    // Ask -> Skip via dialog.
    write_file(&dest.join("src.txt"), b"old-again");
    req.policy = zet_files::ops::ConflictPolicy::Ask;
    let id = engine.submit(req.clone()).unwrap();
    let receipt = drive(&engine, id, |_, _| {
        Some(ConflictDecision {
            choice: ConflictChoice::Skip,
            apply_to_remaining: false,
        })
    });
    assert_eq!(receipt.items[0].outcome, ItemOutcome::Skipped);
    assert_eq!(read_file(&dest.join("src.txt")), b"old-again");
    assert!(src.exists());
    assert!(staging_leftovers(&dest).is_empty());
}

#[test]
fn conflict_wait_revalidates_source_destination_and_cancellation() {
    let env = TestEnv::new();
    let engine = OperationEngine::spawn(|| {});
    let dest = env.path("dest");
    fs::create_dir_all(&dest).unwrap();

    // Source replaced with a new inode while awaiting conflict decision.
    let src = env.path("source.txt");
    write_file(&src, b"first identity");
    write_file(&dest.join("source.txt"), b"target-old");
    let id = engine
        .submit(OperationRequest::copy(
            vec![src.clone()],
            dest.clone(),
            zet_files::ops::ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, id, |_, _| {
        fs::remove_file(&src).unwrap();
        write_file(&src, b"replacement identity");
        Some(ConflictDecision {
            choice: ConflictChoice::Replace,
            apply_to_remaining: false,
        })
    });
    assert_eq!(receipt.state, JobState::Failed, "{receipt:?}");
    assert!(
        receipt.items[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("source changed")
    );
    assert_eq!(read_file(&src), b"replacement identity");
    assert_eq!(read_file(&dest.join("source.txt")), b"target-old");
    assert!(staging_leftovers(&dest).is_empty());

    // Destination modified in place while awaiting decision -> replace rejected.
    let src2 = env.path("source2.txt");
    write_file(&src2, b"new copy");
    let existing = dest.join("source2.txt");
    write_file(&existing, b"old target");
    let id = engine
        .submit(OperationRequest::copy(
            vec![src2.clone()],
            dest.clone(),
            zet_files::ops::ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, id, |_, _| {
        write_file(&existing, b"external modification longer");
        Some(ConflictDecision {
            choice: ConflictChoice::Replace,
            apply_to_remaining: false,
        })
    });
    assert_eq!(receipt.state, JobState::Failed, "{receipt:?}");
    assert!(
        receipt.items[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("destination changed")
    );
    assert_eq!(read_file(&existing), b"external modification longer");
    assert_eq!(read_file(&src2), b"new copy");

    // Cancel while waiting for conflict: source and destination untouched.
    let src3 = env.path("source3.txt");
    write_file(&src3, b"cancel copy");
    write_file(&dest.join("source3.txt"), b"keep dest");
    let id = engine
        .submit(OperationRequest::copy(
            vec![src3.clone()],
            dest.clone(),
            zet_files::ops::ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, id, |engine, prompt| {
        engine.cancel(prompt.job_id);
        None
    });
    assert_eq!(receipt.state, JobState::Cancelled, "{receipt:?}");
    assert_eq!(read_file(&src3), b"cancel copy");
    assert_eq!(read_file(&dest.join("source3.txt")), b"keep dest");
    assert!(staging_leftovers(&dest).is_empty());
}

#[test]
fn move_same_filesystem_and_cross_filesystem_preserve_tree() {
    let env = TestEnv::new();
    let engine = OperationEngine::spawn(|| {});
    // Same-filesystem move of a directory with symlink and hardlink.
    let src = env.path("move-src");
    let dest = env.path("move-dest");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::create_dir_all(&dest).unwrap();
    write_file(&src.join("sub/a.txt"), b"move me");
    fs::hard_link(src.join("sub/a.txt"), src.join("sub/b.txt")).unwrap();
    symlink("sub/a.txt", src.join("link")).unwrap();
    let receipt = run(
        &engine,
        OperationRequest::move_items(
            vec![src.clone()],
            dest.clone(),
            zet_files::ops::ConflictPolicy::Ask,
        ),
    );
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert!(!src.exists());
    let moved = dest.join("move-src");
    assert_eq!(read_file(&moved.join("sub/a.txt")), b"move me");
    assert_eq!(
        fs::read_link(moved.join("link")).unwrap(),
        PathBuf::from("sub/a.txt")
    );
    assert_eq!(
        fs::symlink_metadata(moved.join("sub/a.txt")).unwrap().ino(),
        fs::symlink_metadata(moved.join("sub/b.txt")).unwrap().ino()
    );

    // Cross-filesystem move if a second filesystem is available.
    let Some((a, b)) = cross_fs_dirs() else {
        eprintln!("skipping cross-filesystem case: no second writable filesystem");
        return;
    };
    let src_dir = a.path().join("cross-src");
    let dst_dir = b.path().join("cross-dest");
    fs::create_dir_all(src_dir.join("tree/nested")).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();
    let data: Vec<u8> = (0..2_000_000).map(|i| (i * 31 % 251) as u8).collect();
    write_file(&src_dir.join("tree/nested/data.bin"), &data);
    symlink("nested/data.bin", src_dir.join("tree/link")).unwrap();
    let raw_src = raw_path(&src_dir, b"raw-move\xff.txt");
    write_file(&raw_src, b"raw cross");
    // Second engine not needed; request with both sources.
    let receipt = run(
        &engine,
        OperationRequest::move_items(
            vec![src_dir.join("tree"), raw_src.clone()],
            dst_dir.clone(),
            zet_files::ops::ConflictPolicy::Ask,
        ),
    );
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert_eq!(receipt.items.len(), 2);
    assert!(!src_dir.join("tree").exists());
    assert!(!raw_src.exists());
    assert_eq!(read_file(&dst_dir.join("tree/nested/data.bin")), data);
    assert_eq!(
        fs::read_link(dst_dir.join("tree/link")).unwrap(),
        PathBuf::from("nested/data.bin")
    );
    assert_eq!(
        read_file(&raw_path(&dst_dir, b"raw-move\xff.txt")),
        b"raw cross"
    );
}

#[test]
fn mid_transfer_cancel_and_simulated_no_space_preserve_source() {
    let env = TestEnv::new();
    let src = env.path("big.bin");
    let data: Vec<u8> = (0..3_000_000).map(|i| (i * 17 % 251) as u8).collect();
    write_file(&src, &data);
    let dest = env.path("dest");
    fs::create_dir_all(&dest).unwrap();

    // Mid-transfer cancellation with deterministic chunk delay.
    let engine = OperationEngine::spawn_for_tests(|| {}, Some(Duration::from_millis(15)), None);
    let id = engine
        .submit(OperationRequest::copy(
            vec![src.clone()],
            dest.clone(),
            zet_files::ops::ConflictPolicy::Ask,
        ))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut cancelled = false;
    let receipt = loop {
        assert!(Instant::now() < deadline, "timed out cancel test");
        engine.begin_drain();
        let mut finished = None;
        while let Some(event) = engine.try_recv() {
            match event {
                OpEvent::JobUpdate(p) if p.job_id == id && p.done_bytes > 0 && !cancelled => {
                    engine.cancel(id);
                    cancelled = true;
                }
                OpEvent::JobFinished(r) if r.job_id == id => {
                    finished = Some(r);
                    break;
                }
                _ => {}
            }
        }
        if let Some(r) = finished {
            break r;
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    assert!(cancelled, "should observe progress before completion");
    assert_eq!(receipt.state, JobState::Cancelled, "{receipt:?}");
    assert!(src.exists());
    assert_eq!(read_file(&src).len(), data.len());
    assert!(!dest.join("big.bin").exists());
    assert!(staging_leftovers(&dest).is_empty());

    // Injected ENOSPC after 1 MiB -> failed, source preserved, temp removed.
    let engine = OperationEngine::spawn_for_tests(|| {}, None, Some(1024 * 1024));
    let id = engine
        .submit(OperationRequest::copy(
            vec![src.clone()],
            dest.clone(),
            zet_files::ops::ConflictPolicy::Ask,
        ))
        .unwrap();
    let receipt = drive(&engine, id, |_, _| None);
    assert_eq!(receipt.state, JobState::Failed, "{receipt:?}");
    assert!(
        receipt.items[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("No space")
    );
    assert_eq!(read_file(&src), data);
    assert!(!dest.join("big.bin").exists());
    assert!(staging_leftovers(&dest).is_empty());
}

#[test]
fn apply_to_remaining_resolves_multiple_conflicts_once() {
    let env = TestEnv::new();
    let engine = OperationEngine::spawn(|| {});
    let dest = env.path("dest");
    fs::create_dir_all(&dest).unwrap();
    let a = env.path("a.txt");
    let b = env.path("b.txt");
    write_file(&a, b"new-a");
    write_file(&b, b"new-b");
    write_file(&dest.join("a.txt"), b"old-a");
    write_file(&dest.join("b.txt"), b"old-b");
    let id = engine
        .submit(OperationRequest::copy(
            vec![a.clone(), b.clone()],
            dest.clone(),
            zet_files::ops::ConflictPolicy::Ask,
        ))
        .unwrap();
    let mut prompts = 0;
    let receipt = drive(&engine, id, |_, _| {
        prompts += 1;
        Some(ConflictDecision {
            choice: ConflictChoice::Replace,
            apply_to_remaining: true,
        })
    });
    assert_eq!(prompts, 1, "one decision applied to remaining conflicts");
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert_eq!(receipt.items.len(), 2);
    assert!(
        receipt
            .items
            .iter()
            .all(|i| i.outcome == ItemOutcome::Replaced)
    );
    assert_eq!(read_file(&dest.join("a.txt")), b"new-a");
    assert_eq!(read_file(&dest.join("b.txt")), b"new-b");
    assert_eq!(read_file(&a), b"new-a");
    assert!(staging_leftovers(&dest).is_empty());
}

#[test]
fn source_changed_during_copy_aborts_without_publishing() {
    let env = TestEnv::new();
    let src = env.path("changing.bin");
    write_file(&src, &vec![3u8; 3 * 1024 * 1024]);
    let dest = env.path("dest");
    fs::create_dir_all(&dest).unwrap();
    let engine = OperationEngine::spawn_for_tests(|| {}, Some(Duration::from_millis(25)), None);
    let id = engine
        .submit(OperationRequest::copy(
            vec![src.clone()],
            dest.clone(),
            zet_files::ops::ConflictPolicy::Ask,
        ))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut changed = false;
    let receipt = loop {
        assert!(Instant::now() < deadline);
        engine.begin_drain();
        let mut finished = None;
        while let Some(event) = engine.try_recv() {
            match event {
                OpEvent::JobUpdate(p) if p.job_id == id && p.done_bytes > 0 && !changed => {
                    // External writer changes source identity while copy runs.
                    write_file(&src, b"changed source bytes");
                    changed = true;
                }
                OpEvent::JobFinished(r) if r.job_id == id => {
                    finished = Some(r);
                    break;
                }
                _ => {}
            }
        }
        if let Some(r) = finished {
            break r;
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    assert!(changed);
    assert_eq!(receipt.state, JobState::Failed, "{receipt:?}");
    assert!(
        receipt.items[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("changed"),
        "unexpected error: {receipt:?}"
    );
    assert!(
        !dest.join("changing.bin").exists(),
        "destination not published"
    );
    assert!(staging_leftovers(&dest).is_empty());
    assert!(src.exists());
}

#[test]
fn publication_failure_preserves_source_and_racing_destination() {
    let env = TestEnv::new();
    let src = env.path("file-src.txt");
    write_file(&src, &vec![7u8; 3 * 1024 * 1024]);
    let dest = env.path("dest");
    fs::create_dir_all(&dest).unwrap();
    let engine = OperationEngine::spawn_for_tests(|| {}, Some(Duration::from_millis(20)), None);
    let id = engine
        .submit(OperationRequest::copy(
            vec![src.clone()],
            dest.clone(),
            zet_files::ops::ConflictPolicy::Ask,
        ))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut raced = false;
    let receipt = loop {
        assert!(Instant::now() < deadline);
        engine.begin_drain();
        let mut finished = None;
        while let Some(event) = engine.try_recv() {
            match event {
                OpEvent::JobUpdate(p) if p.job_id == id && p.done_bytes > 0 && !raced => {
                    // External filesystem change creates the target while the
                    // copy is staging; publication must not overwrite it.
                    write_file(&dest.join("file-src.txt"), b"external racer");
                    raced = true;
                }
                OpEvent::JobFinished(r) if r.job_id == id => {
                    finished = Some(r);
                    break;
                }
                _ => {}
            }
        }
        if let Some(r) = finished {
            break r;
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    assert!(raced);
    assert_eq!(receipt.state, JobState::Failed, "{receipt:?}");
    assert!(
        receipt.items[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("appeared before publication")
    );
    assert_eq!(read_file(&src), vec![7u8; 3 * 1024 * 1024]);
    assert_eq!(read_file(&dest.join("file-src.txt")), b"external racer");
    assert!(staging_leftovers(&dest).is_empty());
}

#[test]
fn trash_and_restore_freedesktop_contents_conflicts_and_raw_bytes() {
    let env = TestEnv::new();
    let engine = OperationEngine::spawn(|| {});
    let raw = raw_path(&env.root, b"trash\xffname.txt");
    write_file(&raw, b"trash data");
    let dir = env.path("folder");
    fs::create_dir_all(dir.join("sub")).unwrap();
    write_file(&dir.join("sub/inner.txt"), b"inner");

    let receipt = run(
        &engine,
        OperationRequest::trash(
            vec![raw.clone(), dir.clone()],
            zet_files::ops::ConflictPolicy::Ask,
        ),
    );
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert!(!raw.exists());
    assert!(!dir.exists());
    let entries = list_trash().unwrap();
    assert_eq!(entries.len(), 2, "{entries:?}");
    for entry in &entries {
        assert!(entry.files_path().exists());
        assert!(entry.info_path().exists());
        let info = fs::read_to_string(entry.info_path()).unwrap();
        assert!(info.starts_with("[Trash Info]\n"));
        assert!(info.contains("Path=/"));
        assert!(info.contains("DeletionDate=20"));
    }
    let raw_entry = entries
        .iter()
        .find(|e| e.original_path == raw)
        .expect("raw trash entry");
    assert!(
        fs::read_to_string(raw_entry.info_path())
            .unwrap()
            .contains("%FF")
    );
    let dir_entry = entries
        .iter()
        .find(|e| e.original_path == dir)
        .expect("dir trash entry");

    // Restore raw file to original location.
    let receipt = run(
        &engine,
        OperationRequest::restore(
            raw_entry.files_path(),
            None,
            zet_files::ops::ConflictPolicy::Ask,
        ),
    );
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert_eq!(read_file(&raw), b"trash data");
    assert!(!raw_entry.files_path().exists());
    assert!(!raw_entry.info_path().exists());

    // Restore directory with a conflict -> Ask -> KeepBoth.
    fs::create_dir_all(&dir).unwrap();
    write_file(&dir.join("blocker.txt"), b"blocker");
    let id = engine
        .submit(OperationRequest::restore(
            dir_entry.files_path(),
            None,
            zet_files::ops::ConflictPolicy::Ask,
        ))
        .unwrap();
    let mut prompt_dir = false;
    let receipt = drive(&engine, id, |_, prompt| {
        prompt_dir = prompt.source_is_dir;
        Some(ConflictDecision {
            choice: ConflictChoice::KeepBoth,
            apply_to_remaining: false,
        })
    });
    assert!(prompt_dir);
    assert_eq!(
        receipt.items[0].outcome,
        ItemOutcome::KeptBoth,
        "{receipt:?}"
    );
    assert!(dir.join("blocker.txt").exists());
    let restored = env.path("folder (1)");
    assert_eq!(read_file(&restored.join("sub/inner.txt")), b"inner");
    assert!(!dir_entry.files_path().exists());
    assert!(!dir_entry.info_path().exists());
    assert!(list_trash().unwrap().is_empty());
    assert!(staging_leftovers(&env.root).is_empty());
}

#[test]
fn trash_cross_filesystem_copy_verify_then_remove_and_restore() {
    let env = TestEnv::new();
    let Some((a, _b)) = cross_fs_dirs() else {
        eprintln!("skipping cross-filesystem trash: no second writable filesystem");
        return;
    };
    // Trash override is in env.tmp (likely /tmp); source lives on another fs.
    let src = a.path().join("cross-trash.txt");
    write_file(&src, b"cross trash");
    // Ensure it actually crosses devices relative to the override trash dir.
    if dev_of(src.parent().unwrap()) == dev_of(&env.trash) {
        eprintln!("skipping cross-filesystem trash: source and override trash share a device");
        return;
    }
    let engine = OperationEngine::spawn(|| {});
    let receipt = run(
        &engine,
        OperationRequest::trash(vec![src.clone()], zet_files::ops::ConflictPolicy::Ask),
    );
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert!(!src.exists());
    let entries = list_trash().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].original_path, src);
    assert_eq!(read_file(&entries[0].files_path()), b"cross trash");
    let receipt = run(
        &engine,
        OperationRequest::restore(
            entries[0].files_path(),
            None,
            zet_files::ops::ConflictPolicy::Ask,
        ),
    );
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert_eq!(read_file(&src), b"cross trash");
    assert!(list_trash().unwrap().is_empty());
}

#[test]
fn permission_denials_fail_honestly_and_preserve_source() {
    use std::os::unix::fs::PermissionsExt;
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("skipping permission-denied case as root");
        return;
    }
    let env = TestEnv::new();
    let engine = OperationEngine::spawn(|| {});
    let src = env.path("source.txt");
    write_file(&src, b"source intact");
    let readonly = env.path("readonly-dest");
    fs::create_dir_all(&readonly).unwrap();
    fs::set_permissions(&readonly, fs::Permissions::from_mode(0o500)).unwrap();
    let receipt = run(
        &engine,
        OperationRequest::copy(
            vec![src.clone()],
            readonly.clone(),
            zet_files::ops::ConflictPolicy::Ask,
        ),
    );
    let _ = fs::set_permissions(&readonly, fs::Permissions::from_mode(0o755));
    assert_eq!(receipt.state, JobState::Failed, "{receipt:?}");
    assert!(
        receipt.items[0]
            .error
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains("permission denied"),
        "unexpected error: {receipt:?}"
    );
    assert_eq!(read_file(&src), b"source intact");
    assert!(!readonly.join("source.txt").exists());
    assert!(staging_leftovers(&readonly).is_empty());

    // Unreadable source fails before publication and preserves the source.
    let locked = env.path("locked.txt");
    write_file(&locked, b"locked content");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let dest = env.path("dest2");
    fs::create_dir_all(&dest).unwrap();
    let receipt = run(
        &engine,
        OperationRequest::copy(
            vec![locked.clone()],
            dest.clone(),
            zet_files::ops::ConflictPolicy::Ask,
        ),
    );
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(receipt.state, JobState::Failed, "{receipt:?}");
    assert!(
        receipt.items[0]
            .error
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains("permission denied"),
        "unexpected error: {receipt:?}"
    );
    assert_eq!(read_file(&locked), b"locked content");
    assert!(!dest.join("locked.txt").exists());
    assert!(staging_leftovers(&dest).is_empty());
}
