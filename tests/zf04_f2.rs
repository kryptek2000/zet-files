//! ZF-04-F2 regression tests: Commander pane synchronization after engine
//! operations and ZET Lens wheel/touchpad scroll direction, bounds, modal
//! wheel isolation and zoom direction.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use zet_files::fs::places::{Place, PlaceId};
use zet_files::fs::scan::ScanOutcome;
use zet_files::fs::{Entry, EntryKind, EntryMeta};
use zet_files::ops::engine::ConflictChoice;
use zet_files::ops::{
    ConflictDecision, ConflictPolicy, ItemOutcome, JobState, OpEvent, OperationEngine,
    OperationReceipt, OperationRequest, ReceiptItem,
};
use zet_files::preview::{MdBlock, MdBlockKind, PreviewData};
use zet_files::state::{
    AppState, DirState, LensState, NavigatorUi, PaletteUi, PaneSide, PaneState, ScanDestination,
    ViewMode, trash_view_path,
};
use zet_files::theme::{Palette, Theme, ThemeOrigin};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct TestEnv {
    _guard: std::sync::MutexGuard<'static, ()>,
    _tmp: TempDir,
    root: PathBuf,
    trash_dir: PathBuf,
}

impl TestEnv {
    fn new() -> Self {
        let guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        let state_dir = tmp.path().join("state");
        let trash_dir = tmp.path().join("trash");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&state_dir).unwrap();
        fs::create_dir_all(&trash_dir).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&trash_dir, fs::Permissions::from_mode(0o700)).unwrap();
        unsafe {
            std::env::set_var("ZET_FILES_STATE_DIR", &state_dir);
            std::env::set_var("ZET_FILES_TRASH_DIR", &trash_dir);
        }
        Self {
            _guard: guard,
            _tmp: tmp,
            root,
            trash_dir,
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

fn theme() -> Theme {
    Theme {
        palette: Palette::signature_dark(),
        origin: ThemeOrigin::Fallback {
            reason: "test".into(),
        },
    }
}

fn entry(name: &str, kind: EntryKind) -> Entry {
    Entry {
        name: OsString::from(name),
        kind,
        meta: Some(EntryMeta {
            len: 12,
            modified: None,
            mode: if kind == EntryKind::Directory {
                0o755
            } else {
                0o644
            },
        }),
        kind_label: if kind == EntryKind::Directory {
            "Folder"
        } else {
            "File"
        },
        link_target: None,
    }
}

fn loaded_dir(path: PathBuf, generation: u64, names: &[&str]) -> DirState {
    let mut dir = DirState::new(path);
    dir.generation = generation;
    dir.append_entries(names.iter().map(|n| entry(n, EntryKind::File)).collect());
    dir.complete(ScanOutcome {
        fatal: None,
        partial: None,
        order: None,
    });
    dir
}

fn make_state(home: &Path, left: PathBuf, right: PathBuf) -> AppState {
    let places = vec![
        Place {
            id: PlaceId::Home,
            label: "Home".into(),
            path: home.to_path_buf(),
        },
        Place {
            id: PlaceId::FileSystem,
            label: "File System".into(),
            path: PathBuf::from("/"),
        },
        Place {
            id: PlaceId::Trash,
            label: "Trash".into(),
            path: trash_view_path(),
        },
    ];
    let mut state = AppState::new(home.to_path_buf(), places, theme(), left.clone());
    state.dir = loaded_dir(left.clone(), 10, &["a.txt", "b.txt", "keep.txt"]);
    state.back = vec![home.to_path_buf()];
    state.forward = vec![home.join("forward")];
    state.view = ViewMode::Grid;
    state.dir.scroll_row = 4;
    state.dir.select_single(Some(0));
    state.dir.toggle_select(2);
    state.commander.enabled = true;
    state.commander.initialized = true;
    state.commander.active = PaneSide::Left;
    state.commander.ratio = 0.5;
    let mut inactive = loaded_dir(right.clone(), 20, &["existing.txt", "unrelated.txt"]);
    inactive.scroll_row = 3;
    inactive.select_single(Some(1));
    state.commander.inactive = PaneState {
        dir: inactive,
        back: vec![home.join("right-back")],
        forward: vec![home.join("right-forward")],
        view: ViewMode::List,
        show_hidden: true,
        search_query: "keep".into(),
        search: Default::default(),
    };
    state
}

fn receipt(kind: zet_files::ops::OperationKind, items: Vec<ReceiptItem>) -> OperationReceipt {
    OperationReceipt {
        job_id: 7,
        kind,
        state: JobState::Succeeded,
        started_ms: 0,
        finished_ms: 1,
        items,
        total_bytes: 12,
        attempted_bytes: 12,
        summary: "test".into(),
        notes: Vec::new(),
        recovered: false,
    }
}

fn item(source: PathBuf, target: Option<PathBuf>, outcome: ItemOutcome) -> ReceiptItem {
    ReceiptItem {
        source,
        target,
        outcome,
        error: None,
        bytes: 12,
        notes: Vec::new(),
        target_fingerprint: None,
        target_content_fingerprint: None,
    }
}

fn drive_with_choice(
    engine: &OperationEngine,
    job_id: u64,
    choice: ConflictChoice,
) -> OperationReceipt {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(Instant::now() < deadline, "operation timed out");
        engine.begin_drain();
        while let Some(event) = engine.try_recv() {
            match event {
                OpEvent::Conflict(prompt) => {
                    engine.resolve_conflict(
                        prompt.job_id,
                        prompt.conflict_id,
                        ConflictDecision {
                            choice,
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

#[test]
fn receipt_plan_refreshes_both_commander_panes_and_preserves_state() {
    let env = TestEnv::new();
    let left = env.root.join("left");
    let right = env.root.join("right");
    fs::create_dir_all(&left).unwrap();
    fs::create_dir_all(&right).unwrap();
    let mut state = make_state(&env.root, left.clone(), right.clone());

    // Full move: active source (left) and inactive destination (right).
    let plan = state.receipt_refresh_plan(&receipt(
        zet_files::ops::OperationKind::Move,
        vec![item(
            left.join("a.txt"),
            Some(right.join("a.txt")),
            ItemOutcome::Succeeded,
        )],
    ));
    assert!(plan.active && plan.inactive);
    assert_eq!(plan.active_select, None);
    assert_eq!(
        plan.inactive_select.as_deref(),
        Some(std::ffi::OsStr::new("a.txt"))
    );

    // Partial success/failure: both panes still refresh against actual state;
    // only successful targets become selected.
    let partial = receipt(
        zet_files::ops::OperationKind::Copy,
        vec![
            item(
                left.join("a.txt"),
                Some(right.join("a.txt")),
                ItemOutcome::Skipped,
            ),
            item(
                left.join("b.txt"),
                Some(right.join("b.txt")),
                ItemOutcome::Succeeded,
            ),
            item(
                left.join("keep.txt"),
                Some(right.join("keep.txt")),
                ItemOutcome::Failed,
            ),
        ],
    );
    let plan = state.receipt_refresh_plan(&partial);
    assert!(plan.active && plan.inactive);
    assert_eq!(plan.active_select, None);
    assert_eq!(
        plan.inactive_select.as_deref(),
        Some(std::ffi::OsStr::new("b.txt"))
    );

    // Unrelated pane is not refreshed when only active path is involved.
    let plan = state.receipt_refresh_plan(&receipt(
        zet_files::ops::OperationKind::Rename,
        vec![item(
            left.join("a.txt"),
            Some(left.join("renamed.txt")),
            ItemOutcome::Succeeded,
        )],
    ));
    assert!(plan.active);
    assert!(!plan.inactive);
    assert_eq!(
        plan.active_select.as_deref(),
        Some(std::ffi::OsStr::new("renamed.txt"))
    );

    // Both panes displaying the same directory are both refreshed and both
    // target the same operation name.
    let mut same = make_state(&env.root, left.clone(), left.clone());
    same.commander.inactive.dir = loaded_dir(left.clone(), 30, &["old.txt"]);
    let plan = same.receipt_refresh_plan(&receipt(
        zet_files::ops::OperationKind::Copy,
        vec![item(
            left.join("old.txt"),
            Some(left.join("old (copy).txt")),
            ItemOutcome::Succeeded,
        )],
    ));
    assert!(plan.active && plan.inactive);
    assert_eq!(
        plan.active_select.as_deref(),
        Some(std::ffi::OsStr::new("old (copy).txt"))
    );
    assert_eq!(plan.inactive_select, plan.active_select);

    // Begin refresh on both panes (sometimes same directory): each gets a
    // distinct fresh generation; old generations are stale and ignored.
    let old_active_gen = state.dir.generation;
    let old_inactive_gen = state.commander.inactive.dir.generation;
    state.dir.pending_select = Some(OsString::from("new.txt"));
    let (active_gen, active_path, _) = state.begin_active_refresh();
    assert_eq!(active_path, left);
    assert_ne!(active_gen, old_active_gen);
    state.commander.inactive.dir.pending_select = Some(OsString::from("new.txt"));
    let (inactive_gen, inactive_path, _) = state.begin_inactive_refresh().unwrap();
    assert_eq!(inactive_path, right);
    assert_ne!(inactive_gen, old_inactive_gen);
    assert_ne!(active_gen, inactive_gen);
    assert_eq!(state.scan_destination(old_active_gen), None);
    assert_eq!(state.scan_destination(old_inactive_gen), None);
    assert_eq!(
        state.scan_destination(active_gen),
        Some(ScanDestination::Active)
    );
    assert_eq!(
        state.scan_destination(inactive_gen),
        Some(ScanDestination::Inactive)
    );

    // Active refresh completion: scroll/selection/history/view preserved,
    // moved-away selection reconciled, unaffected selection kept, target added
    // as primary; a newer refresh makes this generation stale.
    state.dir.append_entries(vec![
        entry("new.txt", EntryKind::File),
        entry("b.txt", EntryKind::File),
        entry("keep.txt", EntryKind::File),
    ]);
    state.dir.complete(ScanOutcome {
        fatal: None,
        partial: None,
        order: Some(vec![0, 1, 2]),
    });
    assert_eq!(state.dir.scroll_row, 4);
    assert!(state.dir.is_selected(std::ffi::OsStr::new("keep.txt")));
    assert!(state.dir.is_selected(std::ffi::OsStr::new("new.txt")));
    assert!(!state.dir.is_selected(std::ffi::OsStr::new("a.txt")));
    assert_eq!(
        state.dir.primary.as_deref(),
        Some(std::ffi::OsStr::new("new.txt"))
    );
    assert_eq!(state.back, vec![env.root.clone()]);
    assert_eq!(state.forward, vec![env.root.join("forward")]);
    assert_eq!(state.view, ViewMode::Grid);

    let (newer_gen, _, _) = state.begin_active_refresh();
    assert_ne!(newer_gen, active_gen);
    assert_eq!(state.scan_destination(active_gen), None);
    assert_eq!(
        state.scan_destination(newer_gen),
        Some(ScanDestination::Active)
    );

    // Inactive refresh completion preserves its view/history/search/scroll and
    // unaffected selection while adding the target as primary.
    let inactive = &mut state.commander.inactive;
    inactive.dir.append_entries(vec![
        entry("a.txt", EntryKind::File),
        entry("new.txt", EntryKind::File),
        entry("unrelated.txt", EntryKind::File),
    ]);
    inactive.dir.complete(ScanOutcome {
        fatal: None,
        partial: None,
        order: Some(vec![0, 1, 2]),
    });
    assert_eq!(inactive.dir.scroll_row, 3);
    assert!(
        inactive
            .dir
            .is_selected(std::ffi::OsStr::new("unrelated.txt"))
    );
    assert!(inactive.dir.is_selected(std::ffi::OsStr::new("new.txt")));
    assert_eq!(inactive.view, ViewMode::List);
    assert_eq!(inactive.back, vec![env.root.join("right-back")]);
    assert_eq!(inactive.forward, vec![env.root.join("right-forward")]);
    assert_eq!(inactive.search_query, "keep");
    assert!(inactive.show_hidden);
    assert_eq!(state.commander.active, PaneSide::Left);
}

#[test]
fn real_partial_and_same_directory_engine_receipts_drive_refresh_plan() {
    let env = TestEnv::new();
    let left = env.root.join("left");
    let right = env.root.join("right");
    fs::create_dir_all(&left).unwrap();
    fs::create_dir_all(&right).unwrap();
    fs::write(left.join("a.txt"), b"source-a").unwrap();
    fs::write(left.join("b.txt"), b"source-b").unwrap();
    fs::write(right.join("a.txt"), b"existing-a").unwrap();
    let mut state = make_state(&env.root, left.clone(), right.clone());
    state.dir.select_single(Some(0));
    state.dir.toggle_select(1);
    let engine = OperationEngine::spawn(|| {});

    // Real engine partial copy: a.txt conflicts and is skipped; b.txt succeeds;
    // missing.txt fails, yielding a Partial receipt.
    let copy_req = OperationRequest::copy(
        vec![
            left.join("a.txt"),
            left.join("b.txt"),
            left.join("missing.txt"),
        ],
        right.clone(),
        ConflictPolicy::Ask,
    );
    let job_id = engine.submit(copy_req).unwrap();
    let receipt = drive_with_choice(&engine, job_id, ConflictChoice::Skip);
    assert_eq!(receipt.state, JobState::Partial, "{receipt:?}");
    assert!(
        receipt
            .items
            .iter()
            .any(|i| i.outcome == ItemOutcome::Skipped)
    );
    assert!(receipt.items.iter().any(|i| i.outcome.is_success()));
    assert!(
        receipt
            .items
            .iter()
            .any(|i| i.outcome == ItemOutcome::Failed)
    );
    assert_eq!(fs::read(right.join("b.txt")).unwrap(), b"source-b");
    assert_eq!(fs::read(right.join("a.txt")).unwrap(), b"existing-a");
    assert!(!right.join("missing.txt").exists());
    assert!(left.join("a.txt").exists());
    let plan = state.receipt_refresh_plan(&receipt);
    assert!(plan.active && plan.inactive);
    assert_eq!(
        plan.inactive_select.as_deref(),
        Some(std::ffi::OsStr::new("b.txt"))
    );

    // Both panes displaying the same directory, with a real copy from an
    // external source into that shared directory (e.g. clipboard paste):
    // both panes are refreshed and target the same copied name.
    let same = make_state(&env.root, left.clone(), left.clone());
    fs::write(env.root.join("external.txt"), b"external-source").unwrap();
    let req = OperationRequest::copy(
        vec![env.root.join("external.txt")],
        left.clone(),
        ConflictPolicy::Ask,
    );
    let job_id = engine.submit(req).unwrap();
    let receipt = drive_with_choice(&engine, job_id, ConflictChoice::KeepBoth);
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert_eq!(receipt.items.len(), 1);
    assert_eq!(receipt.items[0].outcome, ItemOutcome::Succeeded);
    let target = receipt.items[0].target.clone().expect("copy target");
    assert_eq!(target.parent(), Some(left.as_path()));
    assert_eq!(target, left.join("external.txt"));
    assert!(target.is_file());
    let plan = same.receipt_refresh_plan(&receipt);
    assert!(plan.active && plan.inactive);
    let expected = target.file_name().map(OsString::from);
    assert_eq!(plan.active_select, expected);
    assert_eq!(plan.inactive_select, expected);
    let _ = &env.trash_dir;
}

#[test]
fn lens_wheel_scroll_matches_explorer_direction_bounds_and_pixels() {
    let mut state = LensState {
        open: true,
        data: Some(PreviewData::Text {
            language: "Plain text".into(),
            lines: (1..=100)
                .map(|n| zet_files::preview::SyntaxLine {
                    number: n,
                    spans: vec![zet_files::preview::SyntaxSpan {
                        text: format!("line {n}"),
                        class: zet_files::preview::SyntaxClass::Plain,
                    }],
                })
                .collect(),
            truncated: false,
            bytes: 100,
        }),
        ..LensState::default()
    };
    let visible = 20usize;
    let mut accum = 0.0f32;

    // Wheel down (negative dy) scrolls preview content down (increasing
    // offset), exactly like the explorer's scroll_units direction.
    assert!(state.apply_wheel_scroll(-1.0, &mut accum, visible));
    assert_eq!(state.scroll, 3);
    // Additional notches accumulate incrementally.
    assert!(state.apply_wheel_scroll(-1.0, &mut accum, visible));
    assert_eq!(state.scroll, 6);
    // Wheel up reverses to lower offset.
    assert!(state.apply_wheel_scroll(1.0, &mut accum, visible));
    assert_eq!(state.scroll, 3);
    // Same sign mapping as the shared explorer helper.
    let mut explorer_accum = 0.0f32;
    assert_eq!(
        zet_files::state::wheel_scroll_units(&mut explorer_accum, -1.0),
        3
    );
    assert_eq!(
        zet_files::state::wheel_scroll_units(&mut explorer_accum, 1.0),
        -3
    );

    // Touchpad pixel deltas (already divided by 32 in the event handler):
    // small negative deltas accumulate into downward single-row steps.
    let mut pixel_accum = 0.0f32;
    let pixel_down = (-8.0_f64 / 32.0) as f32;
    let mut changed = 0usize;
    for _ in 0..6 {
        if state.apply_wheel_scroll(pixel_down, &mut pixel_accum, visible) {
            changed += 1;
        }
    }
    assert!(
        changed >= 1,
        "touchpad pixels must scroll after accumulation"
    );
    let after_down = state.scroll;
    assert!(after_down > 3);
    let pixel_up = (8.0_f64 / 32.0) as f32;
    let mut up_changed = 0usize;
    for _ in 0..6 {
        if state.apply_wheel_scroll(pixel_up, &mut pixel_accum, visible) {
            up_changed += 1;
        }
    }
    assert!(up_changed >= 1);
    assert!(state.scroll < after_down);

    // Boundaries: clamp at top and bottom; no unbounded scroll offset.
    let mut bounds_accum = 0.0f32;
    state.scroll = 0;
    assert!(!state.apply_wheel_scroll(5.0, &mut bounds_accum, visible));
    assert_eq!(state.scroll, 0);
    for _ in 0..100 {
        state.apply_wheel_scroll(-1.0, &mut bounds_accum, visible);
    }
    let max = 100 - visible;
    assert_eq!(state.scroll, max);
    assert!(!state.apply_wheel_scroll(-1.0, &mut bounds_accum, visible));
    assert_eq!(state.scroll, max);
    assert!(state.scroll_by_rows(isize::MIN / 2, visible));
    assert_eq!(state.scroll, 0);

    // Markdown bounds are finite too.
    let mut md = LensState {
        open: true,
        data: Some(PreviewData::Markdown {
            blocks: (0..4)
                .map(|i| MdBlock {
                    kind: MdBlockKind::Paragraph,
                    level: None,
                    spans: vec![zet_files::preview::SyntaxSpan {
                        text: format!("block {i}"),
                        class: zet_files::preview::SyntaxClass::Plain,
                    }],
                })
                .collect(),
            truncated: false,
            bytes: 40,
        }),
        ..LensState::default()
    };
    let mut md_accum = 0.0f32;
    for _ in 0..20 {
        md.apply_wheel_scroll(-1.0, &mut md_accum, 10);
    }
    assert_eq!(md.scroll, 3, "markdown scroll clamped to block count bound");
}

#[test]
fn lens_zoom_direction_and_modal_wheel_isolation() {
    let mut lens = LensState {
        open: true,
        data: Some(PreviewData::Image {
            format: "PNG".into(),
            width: 8,
            height: 8,
            image: zet_files::preview::PreviewImage {
                texture: std::sync::Arc::new(zet_files::scene::ImageTexture::new(
                    8,
                    8,
                    vec![0; 8 * 8 * 4],
                )),
            },
        }),
        ..LensState::default()
    };
    assert!(lens.apply_wheel_zoom(1.0));
    assert!(lens.zoom > 1.0, "wheel up zooms image in");
    let zoomed = lens.zoom;
    assert!(lens.apply_wheel_zoom(-1.0));
    assert!(lens.zoom < zoomed, "wheel down zooms image out");
    for _ in 0..200 {
        lens.apply_wheel_zoom(-1.0);
    }
    assert!((lens.zoom - 0.25).abs() < 1e-5);
    assert!(!lens.apply_wheel_zoom(-1.0));
    for _ in 0..200 {
        lens.apply_wheel_zoom(1.0);
    }
    assert!((lens.zoom - 8.0).abs() < 1e-4);
    assert!(!lens.apply_wheel_zoom(1.0));

    let env = TestEnv::new();
    let home = env.root.join("home");
    let mut state = make_state(&home, env.root.join("l"), env.root.join("r"));
    assert!(
        !state.modal_blocks_wheel(),
        "explorer wheel allowed by default"
    );
    state.ops.open = true;
    assert!(
        !state.modal_blocks_wheel(),
        "Ops center is non-modal for navigation"
    );
    state.palette = Some(PaletteUi::default());
    assert!(state.modal_blocks_wheel());
    state.palette = None;
    state.navigator = Some(NavigatorUi::new(
        env.root.clone(),
        false,
        zet_files::navigator::NavigatorMode::Fuzzy,
    ));
    assert!(state.modal_blocks_wheel());
    state.navigator = None;
    assert!(!state.modal_blocks_wheel());
}
