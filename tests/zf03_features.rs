//! ZF-03 integration tests: archive extraction, search, properties, external
//! application failures and devices. Disposable temporary fixtures only.

use std::fs;
use std::io::{Seek, SeekFrom, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zet_files::fs::properties::{DirSizeState, PropertiesClient, PropertiesEvent};
use zet_files::fs::search::{SearchClient, SearchResult};
use zet_files::ops::archive::MAX_ZIP_CENTRAL_DIRECTORY_SIZE;
use zet_files::ops::engine::TestFaults;
use zet_files::ops::{
    ConflictPolicy, ItemOutcome, JobState, OpEvent, OperationEngine, OperationReceipt,
    OperationRequest,
};
use zet_files::platform::apps::{DesktopApp, OpenEvent, OpenWithClient};
use zet_files::platform::devices::{DeviceActionKind, DeviceClient, DeviceEvent};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct OpsEnv {
    _guard: std::sync::MutexGuard<'static, ()>,
    _tmp: TempDir,
    root: PathBuf,
    trash: PathBuf,
    state: PathBuf,
}

impl OpsEnv {
    fn new() -> Self {
        let guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        let trash = tmp.path().join("trash");
        let state = tmp.path().join("state");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&trash).unwrap();
        fs::create_dir_all(&state).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&trash, fs::Permissions::from_mode(0o700)).unwrap();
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
}

impl Drop for OpsEnv {
    fn drop(&mut self) {
        unsafe {
            std::env::remove_var("ZET_FILES_TRASH_DIR");
            std::env::remove_var("ZET_FILES_STATE_DIR");
        }
    }
}

fn drive<F>(engine: &OperationEngine, job_id: u64, mut on_conflict: F) -> OperationReceipt
where
    F: FnMut(&zet_files::ops::ConflictPrompt) -> Option<zet_files::ops::engine::ConflictDecision>,
{
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for job");
        engine.begin_drain();
        while let Some(event) = engine.try_recv() {
            match event {
                OpEvent::Conflict(prompt) => {
                    if let Some(decision) = on_conflict(&prompt) {
                        engine.resolve_conflict(prompt.job_id, prompt.conflict_id, decision);
                    }
                }
                OpEvent::JobFinished(receipt) if receipt.job_id == job_id => {
                    return receipt;
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn make_tar(entries: &[(&str, u8, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, typeflag, data) in entries {
        let mut header = [0u8; 512];
        let name_bytes = name.as_bytes();
        header[..name_bytes.len()].copy_from_slice(name_bytes);
        header[100..107].copy_from_slice(b"0000644");
        header[108..115].copy_from_slice(b"0000000");
        header[116..123].copy_from_slice(b"0000000");
        let payload_len = if *typeflag == b'2' || *typeflag == b'1' {
            0
        } else {
            data.len()
        };
        let size = format!("{:011o}\0", payload_len);
        header[124..136].copy_from_slice(size.as_bytes());
        header[136..147].copy_from_slice(b"00000000000");
        header[148..156].copy_from_slice(b"        ");
        header[156] = *typeflag;
        if *typeflag == b'2' || *typeflag == b'1' {
            header[157..157 + data.len()].copy_from_slice(data);
        }
        let sum: u32 = header.iter().map(|&b| b as u32).sum();
        let cs = format!("{sum:06o}\0 ");
        header[148..156].copy_from_slice(cs.as_bytes());
        out.extend_from_slice(&header);
        if *typeflag != b'2' && *typeflag != b'1' && !data.is_empty() {
            out.extend_from_slice(data);
            let pad = (512 - (data.len() % 512)) % 512;
            out.extend(std::iter::repeat_n(0u8, pad));
        }
    }
    out.extend(std::iter::repeat_n(0u8, 1024));
    out
}

fn make_zip_stored(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let name_b = name.as_bytes();
        let mut crc = 0xffff_ffffu32;
        for &byte in *data {
            crc ^= byte as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        let crc = !crc;
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_b);
        out.extend_from_slice(data);
        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_b);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[test]
fn archive_extraction_uses_engine_conflicts_and_rejects_unsafe_entries() {
    let env = OpsEnv::new();
    let engine = OperationEngine::spawn(|| {});
    let dest = env.path("dest");
    fs::create_dir_all(&dest).unwrap();
    let archive1 = env.path("one.tar");
    fs::write(
        &archive1,
        make_tar(&[
            ("folder/", b'5', b""),
            ("folder/a.txt", b'0', b"first"),
            ("b.txt", b'0', b"b1"),
        ]),
    )
    .unwrap();
    let receipt = drive(
        &engine,
        engine
            .submit(OperationRequest::extract_archive(
                archive1.clone(),
                dest.clone(),
                None,
            ))
            .unwrap(),
        |_| None,
    );
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert_eq!(fs::read(dest.join("folder/a.txt")).unwrap(), b"first");
    assert_eq!(fs::read(dest.join("b.txt")).unwrap(), b"b1");
    assert!(archive1.exists(), "extraction preserves archive");
    assert!(env.trash.exists());
    let _ = &env.state;

    // Overwrite conflict requires explicit Replace decision and reports Replaced.
    let archive2 = env.path("two.tar");
    fs::write(&archive2, make_tar(&[("b.txt", b'0', b"second")])).unwrap();
    let id = engine
        .submit(OperationRequest::extract_archive(
            archive2.clone(),
            dest.clone(),
            None,
        ))
        .unwrap();
    let mut prompted = 0;
    let receipt = drive(&engine, id, |prompt| {
        prompted += 1;
        assert!(prompt.target.ends_with("b.txt"));
        Some(zet_files::ops::engine::ConflictDecision {
            choice: zet_files::ops::engine::ConflictChoice::Replace,
            apply_to_remaining: false,
        })
    });
    assert_eq!(prompted, 1);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert_eq!(receipt.items[0].outcome, ItemOutcome::Replaced);
    assert_eq!(fs::read(dest.join("b.txt")).unwrap(), b"second");

    // Skip keeps destination untouched; existing directory entry merges.
    let id = engine
        .submit(OperationRequest::extract_archive(
            archive1.clone(),
            dest.clone(),
            None,
        ))
        .unwrap();
    let receipt = drive(&engine, id, |_| {
        Some(zet_files::ops::engine::ConflictDecision {
            choice: zet_files::ops::engine::ConflictChoice::Skip,
            apply_to_remaining: true,
        })
    });
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert!(
        receipt
            .items
            .iter()
            .any(|i| i.outcome == ItemOutcome::Skipped)
    );
    assert_eq!(fs::read(dest.join("b.txt")).unwrap(), b"second");
    assert_eq!(fs::read(dest.join("folder/a.txt")).unwrap(), b"first");

    // Traversal archive is rejected at planning before any mutation.
    let unsafe_tar = env.path("unsafe.tar");
    fs::write(&unsafe_tar, make_tar(&[("../escape.txt", b'0', b"bad")])).unwrap();
    let receipt = drive(
        &engine,
        engine
            .submit(OperationRequest::extract_archive(
                unsafe_tar,
                dest.clone(),
                None,
            ))
            .unwrap(),
        |_| None,
    );
    assert_eq!(receipt.state, JobState::Failed, "{receipt:?}");
    assert!(
        receipt
            .items
            .first()
            .and_then(|i| i.error.as_deref())
            .unwrap_or("")
            .contains("traversal")
            || receipt.summary.contains("traversal")
            || receipt.summary.contains("unsafe")
    );
    assert!(!env.path("escape.txt").exists());
    assert!(!env.root.join("escape.txt").exists());

    // Destination symlink escape is rejected without writing outside.
    let outside = env.path("outside");
    fs::create_dir_all(&outside).unwrap();
    symlink(&outside, dest.join("out")).unwrap();
    let link_tar = env.path("linkparent.tar");
    fs::write(&link_tar, make_tar(&[("out/evil.txt", b'0', b"escape")])).unwrap();
    let receipt = drive(
        &engine,
        engine
            .submit(OperationRequest::extract_archive(
                link_tar,
                dest.clone(),
                None,
            ))
            .unwrap(),
        |_| None,
    );
    assert_eq!(receipt.state, JobState::Failed, "{receipt:?}");
    assert!(!outside.join("evil.txt").exists());
    assert!(
        dest.join("out")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink()
    );

    // Symlink/special entries in archive are rejected for extraction.
    let symlink_tar = env.path("symlink.tar");
    fs::write(&symlink_tar, make_tar(&[("link", b'2', b"/etc/passwd")])).unwrap();
    let receipt = drive(
        &engine,
        engine
            .submit(OperationRequest::extract_archive(
                symlink_tar,
                dest.clone(),
                None,
            ))
            .unwrap(),
        |_| None,
    );
    assert_eq!(receipt.state, JobState::Failed);
    assert!(!dest.join("link").exists());
}

#[test]
fn archive_extraction_is_bounded_and_cancellable_without_partial_destination() {
    let env = OpsEnv::new();
    let dest = env.path("dest");
    fs::create_dir_all(&dest).unwrap();
    let archive = env.path("large.zip");
    let payload = vec![0x5Au8; 4 * 1024 * 1024];
    fs::write(&archive, make_zip_stored(&[("large.bin", &payload)])).unwrap();
    let engine = OperationEngine::spawn_for_tests_with_faults(
        || {},
        TestFaults {
            copy_delay: Some(Duration::from_millis(5)),
            ..TestFaults::default()
        },
    );
    let id = engine
        .submit(OperationRequest::extract_archive(
            archive.clone(),
            dest.clone(),
            None,
        ))
        .unwrap();
    std::thread::sleep(Duration::from_millis(60));
    engine.cancel(id);
    let receipt = drive(&engine, id, |_| None);
    assert_eq!(receipt.state, JobState::Cancelled, "{receipt:?}");
    assert!(
        receipt
            .items
            .iter()
            .all(|i| i.outcome != ItemOutcome::Succeeded)
    );
    assert!(!dest.join("large.bin").exists());
    let leftovers: Vec<_> = fs::read_dir(&dest)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().as_bytes().starts_with(b".zet-staging"))
        .collect();
    assert!(leftovers.is_empty(), "staging cleaned on cancellation");
    assert_eq!(
        fs::read(&archive).unwrap().len(),
        make_zip_stored(&[("large.bin", &payload)]).len()
    );

    // Bomb-like oversized ZIP is rejected before extraction.
    let mut bomb = make_zip_stored(&[("bomb.bin", b"")]);
    let cd = bomb.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    let lh = bomb.windows(4).position(|w| w == b"PK\x03\x04").unwrap();
    let huge = 100u32 * 1024 * 1024;
    bomb[lh + 22..lh + 26].copy_from_slice(&huge.to_le_bytes());
    bomb[cd + 24..cd + 28].copy_from_slice(&huge.to_le_bytes());
    let bomb_path = env.path("bomb.zip");
    fs::write(&bomb_path, bomb).unwrap();
    let receipt = drive(
        &engine,
        engine
            .submit(OperationRequest::extract_archive(
                bomb_path,
                dest.clone(),
                None,
            ))
            .unwrap(),
        |_| None,
    );
    assert_eq!(receipt.state, JobState::Failed);
    assert!(!dest.join("bomb.bin").exists());
}

fn wait_search(client: &SearchClient, id: u64) -> SearchResult {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for search");
        client.begin_drain();
        while let Some(result) = client.try_recv() {
            if result.request_id == id {
                return result;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn quick_search_is_case_insensitive_hidden_aware_raw_safe_and_stale_rejecting() {
    let tmp = tempfile::tempdir().unwrap();
    let raw_name = std::ffi::OsString::from_vec(b"raw\xffREPORT.bin".to_vec());
    fs::write(tmp.path().join(&raw_name), b"x").unwrap();
    fs::write(tmp.path().join("Café-Report.txt"), b"x").unwrap();
    fs::write(tmp.path().join(".hidden-report"), b"x").unwrap();
    fs::write(tmp.path().join("other.md"), b"x").unwrap();
    let client = SearchClient::spawn(|| {});
    client
        .request(1, 5, tmp.path().to_path_buf(), "report".into(), false)
        .unwrap();
    let result = wait_search(&client, 1);
    let matches = result.matches.unwrap();
    assert_eq!(matches.len(), 2);
    assert!(matches.contains(&raw_name), "raw non-UTF-8 identity kept");
    assert!(matches.contains(&std::ffi::OsString::from("Café-Report.txt")));
    assert!(!matches.contains(&std::ffi::OsString::from(".hidden-report")));
    // Hidden visibility changes matching without changing raw names.
    client
        .request(2, 5, tmp.path().to_path_buf(), "report".into(), true)
        .unwrap();
    let hidden = wait_search(&client, 2).matches.unwrap();
    assert!(hidden.contains(&std::ffi::OsString::from(".hidden-report")));
    // Cancellation invalidates in-flight requests; stale results are dropped.
    client.cancel();
    assert!(client.try_recv().is_none());
    // Filtering only narrows authoritative entries in DirState.
    use zet_files::state::DirState;
    let mut dir = DirState::new(tmp.path().to_path_buf());
    dir.append_entries(vec![
        zet_files::fs::Entry {
            name: std::ffi::OsString::from("other.md"),
            kind: zet_files::fs::EntryKind::File,
            meta: None,
            kind_label: "Markdown document",
            link_target: None,
        },
        zet_files::fs::Entry {
            name: raw_name.clone(),
            kind: zet_files::fs::EntryKind::File,
            meta: None,
            kind_label: "File",
            link_target: None,
        },
    ]);
    assert!(dir.set_search_filter(Some(matches)));
    assert_eq!(dir.visible_len(), 1);
    assert_eq!(dir.visible_entry(0).unwrap().name, raw_name);
    assert!(dir.visible_entry(0).unwrap().path_in(&dir.path).exists());
}

#[test]
fn properties_worker_reads_metadata_and_async_directory_size() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("tree");
    fs::create_dir_all(dir.join("nested")).unwrap();
    fs::write(dir.join("a.txt"), b"12345").unwrap();
    fs::write(dir.join("nested/b.txt"), b"abcdef").unwrap();
    symlink("a.txt", dir.join("link")).unwrap();
    let client = PropertiesClient::spawn(|| {});
    client.inspect(7, dir.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut basic = false;
    let mut sized = false;
    while !(basic && sized) {
        assert!(Instant::now() < deadline);
        client.begin_drain();
        while let Some(event) = client.try_recv() {
            match event {
                PropertiesEvent::Basic {
                    request_id: 7,
                    result,
                    ..
                } => {
                    let data = result.unwrap();
                    assert!(data.is_dir);
                    assert_eq!(data.kind_label, "Folder");
                    assert!(data.display_name().contains("tree"));
                    assert!(data.owner.contains(&data.uid.to_string()));
                    basic = true;
                }
                PropertiesEvent::Sized {
                    request_id: 7,
                    state,
                    ..
                } => {
                    assert!(matches!(
                        state,
                        DirSizeState::Complete {
                            bytes: 11,
                            files: 2,
                            folders: 1,
                            inaccessible: 0,
                            ..
                        }
                    ));
                    sized = true;
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    // Missing path fails honestly.
    client.inspect(8, tmp.path().join("missing")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline);
        client.begin_drain();
        if let Some(PropertiesEvent::Basic {
            request_id, result, ..
        }) = client.try_recv()
            && request_id == 8
        {
            assert!(result.is_err());
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait_open(client: &OpenWithClient, id: u64) -> OpenEvent {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for open event"
        );
        client.begin_drain();
        while let Some(event) = client.try_recv() {
            let event_id = match &event {
                OpenEvent::Opened { request_id, .. }
                | OpenEvent::NoAssociation { request_id, .. }
                | OpenEvent::Apps { request_id, .. }
                | OpenEvent::Failed { request_id, .. } => *request_id,
            };
            if event_id == id {
                return event;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn external_app_launch_failures_are_reported_honestly() {
    let tmp = tempfile::tempdir().unwrap();
    let client = OpenWithClient::spawn(|| {});
    // Missing target file fails before association lookup.
    client
        .open_default(1, tmp.path().join("missing.txt"))
        .unwrap();
    match wait_open(&client, 1) {
        OpenEvent::Failed { error, .. } => assert!(error.contains("unavailable"), "{error}"),
        other => panic!("unexpected event {other:?}"),
    }
    // Missing executable / malformed desktop entry fails honestly.
    let file = tmp.path().join("file.txt");
    fs::write(&file, b"hello").unwrap();
    let app = DesktopApp {
        desktop_id: "missing.desktop".into(),
        name: "Missing App".into(),
        exec: "/definitely/not/installed/zf03-app %f".into(),
        desktop_path: tmp.path().join("missing.desktop"),
        mime_types: vec!["text/plain".into()],
        terminal: false,
        is_default: false,
        no_display: false,
    };
    client.open_with(2, file.clone(), app).unwrap();
    match wait_open(&client, 2) {
        OpenEvent::Failed { error, .. } => assert!(error.contains("Could not launch"), "{error}"),
        other => panic!("unexpected event {other:?}"),
    }
    let terminal_app = DesktopApp {
        desktop_id: "terminal.desktop".into(),
        name: "Terminal App".into(),
        exec: "vim %f".into(),
        desktop_path: tmp.path().join("terminal.desktop"),
        mime_types: vec!["text/plain".into()],
        terminal: true,
        is_default: false,
        no_display: false,
    };
    client.open_with(3, file, terminal_app).unwrap();
    match wait_open(&client, 3) {
        OpenEvent::Failed { error, .. } => assert!(error.contains("terminal"), "{error}"),
        other => panic!("unexpected event {other:?}"),
    }
    // Listing apps for a vanished file fails honestly too.
    client.list_apps(4, tmp.path().join("gone.txt")).unwrap();
    match wait_open(&client, 4) {
        OpenEvent::Failed { error, .. } => assert!(error.contains("unavailable"), "{error}"),
        other => panic!("unexpected event {other:?}"),
    }
}

#[test]
fn device_action_on_removed_device_fails_and_active_ops_block_ejection() {
    let client = DeviceClient::spawn(|| {});
    let missing = PathBuf::from("/dev/zf03-definitely-missing-device");
    client
        .action(1, DeviceActionKind::Mount, missing.clone(), None)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline);
        client.begin_drain();
        if let Some(DeviceEvent::ActionResult {
            request_id,
            result: Err(err),
            ..
        }) = client.try_recv()
            && request_id == 1
        {
            assert!(err.contains("no longer available"), "{err}");
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    // Active operations prevent unmount/eject in application state.
    use zet_files::ops::{JobProgress, OperationKind};
    use zet_files::state::{AppState, can_eject_device};
    let theme = zet_files::theme::Theme {
        palette: zet_files::theme::Palette::signature_dark(),
        origin: zet_files::theme::ThemeOrigin::Fallback {
            reason: "test".into(),
        },
    };
    let mut state = AppState::new(
        PathBuf::from("/home/t"),
        Vec::new(),
        theme,
        PathBuf::from("/home/t"),
    );
    assert!(can_eject_device(&state));
    state.ops.active.push(JobProgress {
        job_id: 1,
        kind: OperationKind::Copy,
        state: JobState::Running,
        total_items: 1,
        completed_items: 0,
        total_bytes: 10,
        done_bytes: 0,
        current: None,
        started_ms: 0,
        errors: Vec::new(),
    });
    assert!(!can_eject_device(&state));
}

#[test]
fn tab_switch_keeps_captured_operation_target_paths() {
    let env = OpsEnv::new();
    let tab_a = env.path("tab-a");
    let tab_b = env.path("tab-b");
    let dest = env.path("dest");
    fs::create_dir_all(&tab_a).unwrap();
    fs::create_dir_all(&tab_b).unwrap();
    fs::create_dir_all(&dest).unwrap();
    let src = tab_a.join("original-target.txt");
    fs::write(&src, b"captured from tab A").unwrap();
    let theme = zet_files::theme::Theme {
        palette: zet_files::theme::Palette::signature_dark(),
        origin: zet_files::theme::ThemeOrigin::Fallback {
            reason: "test".into(),
        },
    };
    let mut state =
        zet_files::state::AppState::new(env.path("home"), Vec::new(), theme, tab_a.clone());
    let captured_sources = vec![state.dir.path.join("original-target.txt")];
    let captured_dest = dest.clone();
    // Switch to an unrelated tab before the operation runs.
    state.open_tab(tab_b.clone(), false);
    assert_eq!(state.dir.path, tab_b);
    let engine = OperationEngine::spawn(|| {});
    let receipt = drive(
        &engine,
        engine
            .submit(OperationRequest::copy(
                captured_sources,
                captured_dest,
                zet_files::ops::ConflictPolicy::Ask,
            ))
            .unwrap(),
        |_| None,
    );
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert_eq!(
        fs::read(dest.join("original-target.txt")).unwrap(),
        b"captured from tab A",
        "operation retained the original tab's absolute target"
    );
    assert_eq!(state.dir.path, tab_b, "active tab remains unchanged");
    assert!(!tab_b.join("original-target.txt").exists());
}

#[test]
fn oversized_zip_central_directory_is_rejected_without_extraction_or_mutation() {
    let env = OpsEnv::new();
    let engine = OperationEngine::spawn(|| {});
    let archive = env.path("oversized-cd.zip");
    let cd_size = MAX_ZIP_CENTRAL_DIRECTORY_SIZE + 1;
    let mut f = fs::File::create(&archive).unwrap();
    f.set_len(cd_size + 22).unwrap();
    f.seek(SeekFrom::Start(cd_size)).unwrap();
    let mut eocd = [0u8; 22];
    eocd[..4].copy_from_slice(b"PK\x05\x06");
    eocd[12..16].copy_from_slice(&(cd_size as u32).to_le_bytes());
    f.write_all(&eocd).unwrap();
    drop(f);
    let dest = env.path("dest");
    fs::create_dir_all(&dest).unwrap();
    let receipt = drive(
        &engine,
        engine
            .submit(OperationRequest::extract_archive(
                archive.clone(),
                dest.clone(),
                None,
            ))
            .unwrap(),
        |_| None,
    );
    assert_eq!(receipt.state, JobState::Failed, "{receipt:?}");
    assert!(
        receipt.summary.contains("central directory") && receipt.summary.contains("memory limit"),
        "{}",
        receipt.summary
    );
    assert!(
        fs::read_dir(&dest).unwrap().next().is_none(),
        "no files extracted"
    );
    assert!(archive.exists(), "archive preserved");
}

#[test]
fn device_actions_and_operation_submissions_are_serialized_synchronously() {
    use zet_files::state::{AppState, can_eject_device, device_action_blocks_operation_submission};

    let env = OpsEnv::new();
    let engine = OperationEngine::spawn(|| {});
    let theme = zet_files::theme::Theme {
        palette: zet_files::theme::Palette::signature_dark(),
        origin: zet_files::theme::ThemeOrigin::Fallback {
            reason: "test".into(),
        },
    };
    let mut state = AppState::new(env.path("home"), Vec::new(), theme, env.root.clone());
    let src = env.path("src-a/source.txt");
    fs::create_dir_all(src.parent().unwrap()).unwrap();
    fs::write(&src, b"serialized operation").unwrap();
    let dest = env.path("dest-a");
    fs::create_dir_all(&dest).unwrap();
    assert!(can_eject_device(&state));

    // Accepted submission is visible to the ejection guard immediately, even
    // before the worker's first JobUpdate or any UI event processing.
    let job_id = state
        .submit_operation(
            &engine,
            OperationRequest::copy(vec![src], dest.clone(), ConflictPolicy::Ask),
        )
        .unwrap();
    assert!(state.ops.active.is_empty());
    assert!(state.ops.submitted.contains(&job_id));
    assert!(!can_eject_device(&state));

    let receipt = drive(&engine, job_id, |_| None);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    state.ops.finish_job(job_id);
    assert!(state.ops.submitted.is_empty());
    assert!(can_eject_device(&state));
    assert_eq!(
        fs::read(dest.join("source.txt")).unwrap(),
        b"serialized operation"
    );

    // Pending unmount blocks new submissions synchronously; rejection must not
    // enqueue/register a job or mutate the destination.
    assert!(state.devices.begin_action(10, DeviceActionKind::Unmount));
    assert!(!can_eject_device(&state));
    assert!(device_action_blocks_operation_submission(&state));
    let blocked_src = env.path("blocked-source.txt");
    fs::write(&blocked_src, b"must not copy").unwrap();
    let blocked_dest = env.path("blocked-dest");
    fs::create_dir_all(&blocked_dest).unwrap();
    let err = state
        .submit_operation(
            &engine,
            OperationRequest::copy(vec![blocked_src], blocked_dest.clone(), ConflictPolicy::Ask),
        )
        .unwrap_err();
    assert!(err.contains("unmount/eject"), "{err}");
    assert!(state.ops.submitted.is_empty());
    assert!(state.ops.active.is_empty());
    assert!(!blocked_dest.join("blocked-source.txt").exists());

    // Only one device action may be pending; stale ids never clear the active
    // slot; both success and failure cleanup use the matching-id path.
    assert!(!state.devices.begin_action(11, DeviceActionKind::Eject));
    assert!(!state.devices.finish_action(11));
    assert!(device_action_blocks_operation_submission(&state));
    assert!(state.devices.finish_action(10));
    assert!(can_eject_device(&state));
    assert!(!device_action_blocks_operation_submission(&state));

    // Pending eject also blocks submissions until its result (including
    // failure) clears the pending slot.
    assert!(state.devices.begin_action(20, DeviceActionKind::Eject));
    assert!(device_action_blocks_operation_submission(&state));
    assert!(state.devices.finish_action(20));
    assert!(can_eject_device(&state));

    // A submitted job that finishes Failed still clears synchronous tracking.
    let failed_dest = env.path("failed-dest");
    fs::create_dir_all(&failed_dest).unwrap();
    let failed_job = state
        .submit_operation(
            &engine,
            OperationRequest::copy(
                vec![env.path("missing-source.txt")],
                failed_dest,
                ConflictPolicy::Ask,
            ),
        )
        .unwrap();
    assert!(state.ops.submitted.contains(&failed_job));
    assert!(!can_eject_device(&state));
    let receipt = drive(&engine, failed_job, |_| None);
    assert_eq!(receipt.state, JobState::Failed, "{receipt:?}");
    state.ops.finish_job(failed_job);
    assert!(state.ops.submitted.is_empty());
    assert!(can_eject_device(&state));
}
