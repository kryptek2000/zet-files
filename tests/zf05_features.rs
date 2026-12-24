//! ZF-05 feature/layout tests: Power Organization workspaces render and hit-test
//! all tabs, Places rail wheel uses shared direction/bounds/touchpad
//! accumulation and modal isolation, collections rail integration and
//! persistence metadata behavior.

use std::ffi::OsString;
use std::path::PathBuf;

use zet_files::batch_rename::{BatchRenamePlan, RenameItemPlan, RenameItemStatus, RenameRules};
use zet_files::collections::{
    CollectionEntry, CollectionEvent, CollectionQuery, CollectionsStore, FileFilter,
};
use zet_files::compare::{CompareClass, CompareEntry, CompareMeta, DiffKind, DiffLine, TextDiff};
use zet_files::duplicates::{ContentHash, DuplicateFile, DuplicateGroup, DuplicateSummary};
use zet_files::fs::places::{Place, PlaceId};
use zet_files::fs::scan::ScanOutcome;
use zet_files::fs::{Entry, EntryKind, EntryMeta};
use zet_files::ops::OperationKind;
use zet_files::power::{
    BatchRenameUi, CollectionSection, CompareUi, DuplicateUi, PowerAction, PowerTab, PowerUi,
    StorageUi,
};
use zet_files::recovery::{RecoveryAction, RecoveryItemStatus, RecoveryProposal};
use zet_files::state::{
    AppState, DirState, PaneSide, PaneState, RailEntry, RailRow, Target, ViewMode, rail_entries,
    rail_rows, rail_wheel_scroll, wheel_scroll_units,
};
use zet_files::storage::{ExtensionBreakdown, StorageNode, StorageReport};
use zet_files::text::TextEngine;
use zet_files::theme::{Palette, Theme, ThemeOrigin};
use zet_files::ui::{build_frame, hit_test};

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
            mode: 0o644,
        }),
        kind_label: "File",
        link_target: None,
    }
}

fn state_with_home(root: PathBuf) -> AppState {
    let places = vec![Place {
        id: PlaceId::Home,
        label: "Home".into(),
        path: root.clone(),
    }];
    let mut state = AppState::new(root.clone(), places, theme(), root.join("left"));
    state.viewport = (1440.0, 900.0);
    let mut dir = DirState::new(root.join("left"));
    dir.generation = 1;
    dir.append_entries(vec![
        entry("alpha.txt", EntryKind::File),
        entry("beta.txt", EntryKind::File),
        entry("docs", EntryKind::Directory),
    ]);
    dir.complete(ScanOutcome {
        fatal: None,
        partial: None,
        order: None,
    });
    dir.select_single(Some(0));
    state.dir = dir;
    state.commander.enabled = true;
    state.commander.initialized = true;
    state.commander.active = PaneSide::Left;
    let mut right = DirState::new(root.join("right"));
    right.generation = 2;
    right.append_entries(vec![entry("alpha.txt", EntryKind::File)]);
    right.complete(ScanOutcome {
        fatal: None,
        partial: None,
        order: None,
    });
    state.commander.inactive = PaneState {
        dir: right,
        back: Vec::new(),
        forward: Vec::new(),
        view: ViewMode::List,
        show_hidden: false,
        search_query: String::new(),
        search: Default::default(),
    };
    state
}

fn sample_power(tab: PowerTab, root: &std::path::Path) -> PowerUi {
    let mut power = PowerUi::new(tab);
    power.batch = BatchRenameUi::new(vec![
        root.join("left/alpha.txt"),
        root.join("left/beta.txt"),
    ]);
    power.batch.rules = RenameRules {
        prefix: "renamed_".into(),
        numbering: true,
        number_padding: 2,
        ..RenameRules::default()
    };
    power.batch.plan = BatchRenamePlan {
        root: Some(root.join("left")),
        items: vec![
            RenameItemPlan {
                source: root.join("left/alpha.txt"),
                old_name: OsString::from("alpha.txt"),
                new_name: Some(OsString::from("renamed_alpha01.txt")),
                status: RenameItemStatus::Ready,
                reason: None,
            },
            RenameItemPlan {
                source: root.join("left/beta.txt"),
                old_name: OsString::from("beta.txt"),
                new_name: Some(OsString::from("renamed_beta02.txt")),
                status: RenameItemStatus::Ready,
                reason: None,
            },
        ],
        ready_count: 2,
        ..BatchRenamePlan::default()
    };
    power.compare = CompareUi {
        left: Some(root.join("left")),
        right: Some(root.join("right")),
        compare_content: true,
        include_hidden: false,
        entries: vec![
            CompareEntry {
                relative: PathBuf::from("alpha.txt"),
                left: Some(root.join("left/alpha.txt")),
                right: Some(root.join("right/alpha.txt")),
                left_meta: Some(CompareMeta {
                    size: 10,
                    modified_ms: Some(1),
                    is_dir: false,
                    is_symlink: false,
                }),
                right_meta: Some(CompareMeta {
                    size: 10,
                    modified_ms: Some(2),
                    is_dir: false,
                    is_symlink: false,
                }),
                left_verified: None,
                right_verified: None,
                left_parent_identity: None,
                right_parent_identity: None,
                class: CompareClass::Changed,
                size_equal: Some(true),
                mtime_equal: Some(false),
                content_equal: Some(false),
                details: vec!["content differs".into()],
                diff: Some(TextDiff {
                    lines: vec![
                        DiffLine {
                            kind: DiffKind::Equal,
                            left_no: Some(1),
                            right_no: Some(1),
                            left: Some("same".into()),
                            right: Some("same".into()),
                        },
                        DiffLine {
                            kind: DiffKind::Replace,
                            left_no: Some(2),
                            right_no: Some(2),
                            left: Some("old".into()),
                            right: Some("new".into()),
                        },
                    ],
                    truncated: false,
                    binary: false,
                    note: None,
                }),
            },
            CompareEntry {
                relative: PathBuf::from("left-only.txt"),
                left: Some(root.join("left/left-only.txt")),
                right: None,
                left_meta: Some(CompareMeta {
                    size: 3,
                    modified_ms: Some(1),
                    is_dir: false,
                    is_symlink: false,
                }),
                right_meta: None,
                left_verified: None,
                right_verified: None,
                left_parent_identity: None,
                right_parent_identity: None,
                class: CompareClass::LeftOnly,
                size_equal: None,
                mtime_equal: None,
                content_equal: None,
                details: vec!["only present on left".into()],
                diff: None,
            },
        ],
        summary: zet_files::compare::CompareSummary {
            identical: 0,
            changed: 1,
            left_only: 1,
            right_only: 0,
            unknown: 0,
            content_verified: 1,
            partial: None,
            cancelled: false,
        },
        selected: 0,
        request_id: 1,
        loading: false,
        error: None,
    };
    power.duplicates = DuplicateUi {
        roots: vec![root.join("left")],
        root_input: root.join("left").display().to_string(),
        groups: vec![DuplicateGroup {
            id: 1,
            size: 1024,
            hash: ContentHash { a: 1, b: 2 },
            files: vec![
                DuplicateFile {
                    path: root.join("left/a.bin"),
                    size: 1024,
                    modified_ms: Some(1),
                    dev: 1,
                    ino: 1,
                    nlink: 2,
                },
                DuplicateFile {
                    path: root.join("left/b.bin"),
                    size: 1024,
                    modified_ms: Some(1),
                    dev: 1,
                    ino: 1,
                    nlink: 2,
                },
            ],
            independent_copies: 1,
            hardlink_paths: 1,
            reclaimable_estimate: 0,
        }],
        summary: DuplicateSummary {
            groups: 1,
            duplicate_files: 2,
            hardlink_paths: 1,
            reclaimable_estimate: 0,
            ..DuplicateSummary::default()
        },
        phase: "verifying".into(),
        request_id: 1,
        selected_row: Some(1),
        ..DuplicateUi::default()
    };
    let nodes = vec![
        StorageNode {
            id: 0,
            parent: None,
            path: root.join("left"),
            name: OsString::from("left"),
            is_dir: true,
            is_symlink: false,
            depth: 0,
            logical_bytes: 2048,
            apparent_bytes: 2048,
            allocated_bytes: 4096,
            file_count: 2,
            dir_count: 1,
            hardlink_duplicates: 0,
            sparse_saved_bytes: 0,
            extension: None,
        },
        StorageNode {
            id: 1,
            parent: Some(0),
            path: root.join("left/docs"),
            name: OsString::from("docs"),
            is_dir: true,
            is_symlink: false,
            depth: 1,
            logical_bytes: 1500,
            apparent_bytes: 1500,
            allocated_bytes: 2048,
            file_count: 1,
            dir_count: 0,
            hardlink_duplicates: 0,
            sparse_saved_bytes: 0,
            extension: None,
        },
        StorageNode {
            id: 2,
            parent: Some(0),
            path: root.join("left/alpha.txt"),
            name: OsString::from("alpha.txt"),
            is_dir: false,
            is_symlink: false,
            depth: 1,
            logical_bytes: 548,
            apparent_bytes: 548,
            allocated_bytes: 1024,
            file_count: 1,
            dir_count: 0,
            hardlink_duplicates: 0,
            sparse_saved_bytes: 0,
            extension: Some("txt".into()),
        },
    ];
    power.storage = StorageUi {
        root_input: root.join("left").display().to_string(),
        include_hidden: false,
        respect_boundaries: true,
        request_id: 1,
        report: Some(StorageReport {
            root: root.join("left"),
            nodes: nodes.clone(),
            largest_files: vec![nodes[2].clone()],
            largest_dirs: vec![nodes[1].clone()],
            extensions: vec![ExtensionBreakdown {
                extension: "txt".into(),
                files: 1,
                apparent_bytes: 548,
                logical_bytes: 548,
                allocated_bytes: 1024,
            }],
            total_logical_bytes: 2048,
            total_apparent_bytes: 2048,
            total_allocated_bytes: 4096,
            files: 1,
            dirs: 2,
            symlinks: 0,
            hardlink_duplicates: 0,
            sparse_saved_bytes: 0,
            cross_filesystem_skips: 0,
            partial: None,
            cancelled: false,
        }),
        current_node: Some(0),
        selected_node: Some(1),
        ..StorageUi::default()
    };
    power.collections.section = CollectionSection::Collections;
    power.collections.selected = 0;
    power.collections.name_input = "Favorites".into();
    power.collections.entries = vec![CollectionEntry {
        path: root.join("left/alpha.txt"),
        name: OsString::from("alpha.txt"),
        is_dir: false,
        size: 12,
        modified_ms: Some(1),
        exists: true,
        error: None,
    }];
    power.recovery = zet_files::power::RecoveryUi {
        request_id: 1,
        loading: false,
        proposals: vec![RecoveryProposal {
            receipt_job_id: 42,
            kind: OperationKind::Rename,
            action: RecoveryAction::RenameBack {
                pairs: vec![(root.join("left/renamed.txt"), root.join("left/alpha.txt"))],
            },
            available: true,
            already_reversed: false,
            summary: "Rename reversal — 1 verified item(s)".into(),
            reason: None,
            items: vec![RecoveryItemStatus {
                source: root.join("left/alpha.txt"),
                target: Some(root.join("left/renamed.txt")),
                fingerprint_present: true,
                verified: true,
                detail: "target identity verified; original path free".into(),
            }],
            precondition: None,
        }],
        selected: 0,
        status: Some("1 journal receipt verified".into()),
        error: None,
    };
    power
}

#[test]
fn power_workspace_layouts_render_and_hit_test_all_tabs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    let mut state = state_with_home(root.clone());
    state
        .collections
        .add_collection(
            "Favorites",
            vec![root.join("left/alpha.txt")],
            vec![],
            FileFilter::default(),
        )
        .unwrap();
    let mut text = TextEngine::new();
    for tab in PowerTab::ALL {
        state.power = Some(sample_power(tab, &root));
        let frame = build_frame(&state, &mut text, (1440.0, 900.0));
        let layout = &frame.layout;
        let power = layout.power.as_ref().expect("power layout");
        assert!(power.rect.w > 900.0 && power.rect.h > 500.0);
        assert!(!power.controls.is_empty(), "{tab:?} controls rendered");
        // Every registered control/field is clickable at its center.
        for (action, rect) in &power.controls {
            assert_eq!(
                hit_test(layout, &state, rect.center_x(), rect.center_y()),
                Some(Target::Power(*action)),
                "control {action:?} in {tab:?}"
            );
        }
        for (field, rect) in &power.fields {
            assert_eq!(
                hit_test(layout, &state, rect.center_x(), rect.center_y()),
                Some(Target::Power(PowerAction::FocusField(*field))),
                "field {field:?} in {tab:?}"
            );
        }
        // A click inside empty panel area is captured; outside closes.
        assert_eq!(
            hit_test(layout, &state, 4.0, 4.0),
            Some(Target::Power(PowerAction::Close)),
            "scrim closes workspace in {tab:?}"
        );
        // Narrow responsive layout still fits and renders controls.
        let narrow = build_frame(&state, &mut text, (560.0, 600.0));
        let np = narrow.layout.power.as_ref().expect("narrow power layout");
        assert!(np.rect.w <= 560.0 && np.rect.h <= 600.0);
        assert!(!np.controls.is_empty(), "narrow {tab:?} controls");
    }
    // Tab buttons work across tabs.
    state.power = Some(sample_power(PowerTab::BatchRename, &root));
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let power = frame.layout.power.as_ref().unwrap();
    for tab in PowerTab::ALL {
        let (_, rect) = power
            .controls
            .iter()
            .find(|(a, _)| *a == PowerAction::Tab(tab))
            .unwrap_or_else(|| panic!("missing tab {tab:?}"));
        assert_eq!(
            hit_test(&frame.layout, &state, rect.center_x(), rect.center_y()),
            Some(Target::Power(PowerAction::Tab(tab)))
        );
    }
}

#[test]
fn rail_wheel_uses_shared_normalization_direction_bounds_touchpad_and_modal_isolation() {
    // Wheel down = negative dy in winit/Wayland, same sign as explorer/Lens.
    let mut accum = 0.0f32;
    let (scroll, moved) = rail_wheel_scroll(&mut accum, -1.0, 0.0, 200.0);
    assert!(moved);
    assert!(scroll > 0.0, "wheel down scrolls rail content down/forward");
    assert_eq!(scroll, 114.0);
    let (up, moved) = rail_wheel_scroll(&mut accum, 1.0, scroll, 200.0);
    assert!(moved);
    assert!((up - 0.0).abs() < 0.01, "wheel up reverses toward top");

    // Clamp at top and bottom, repeated events do not overflow.
    let mut accum = 0.0f32;
    let (top, moved) = rail_wheel_scroll(&mut accum, 5.0, 0.0, 200.0);
    assert_eq!(top, 0.0);
    assert!(!moved);
    for _ in 0..100 {
        let (next, _) = rail_wheel_scroll(&mut accum, -1.0, top, 200.0);
        let _ = next;
    }
    let mut accum = 0.0f32;
    let mut scroll = 0.0f32;
    for _ in 0..100 {
        let (next, _) = rail_wheel_scroll(&mut accum, -1.0, scroll, 200.0);
        scroll = next;
    }
    assert_eq!(scroll, 200.0);
    let (clamped, moved) = rail_wheel_scroll(&mut accum, -1.0, scroll, 200.0);
    assert_eq!(clamped, 200.0);
    assert!(!moved);

    // Zero/non-finite deltas are ignored.
    let mut accum = 0.0f32;
    let (same, moved) = rail_wheel_scroll(&mut accum, 0.0, 50.0, 200.0);
    assert_eq!(same, 50.0);
    assert!(!moved);
    let (same, moved) = rail_wheel_scroll(&mut accum, f32::NAN, 50.0, 200.0);
    assert_eq!(same, 50.0);
    assert!(!moved);

    // Touchpad pixel deltas (app converts pos.y / 32) accumulate in the same
    // direction as line wheel events (shared wheel_scroll_units helper).
    let mut accum = 0.0f32;
    let mut explorer_accum = 0.0f32;
    let mut pixel_scroll = 0.0f32;
    let mut changed = 0usize;
    for _ in 0..4 {
        let dy = (-8.0_f64 / 32.0) as f32; // small wheel-down pixel event
        let (next, moved) = rail_wheel_scroll(&mut accum, dy, pixel_scroll, 500.0);
        pixel_scroll = next;
        if moved {
            changed += 1;
        }
        let _ = wheel_scroll_units(&mut explorer_accum, dy);
    }
    assert!(changed >= 1);
    assert!(pixel_scroll > 0.0);
    let mut line_accum = 0.0f32;
    let (line_scroll, _) = rail_wheel_scroll(&mut line_accum, -1.0, 0.0, 500.0);
    assert!(line_scroll > 0.0);
    // Same count of small pixel events as a negative line wheel moves down,
    // never upward in opposition.
    assert!(rail_wheel_scroll(&mut accum, 1.0, pixel_scroll, 500.0).0 < pixel_scroll);

    // Modal isolation: Palette/Navigator/Dialog/Conflict/OpenWith/Properties/
    // Archive/Menu and the Power workspace block wheel routing; Ops remains
    // non-modal.
    let temp = tempfile::tempdir().unwrap();
    let mut state = state_with_home(temp.path().to_path_buf());
    assert!(!state.modal_blocks_wheel());
    state.ops.open = true;
    assert!(!state.modal_blocks_wheel(), "Ops center stays non-modal");
    state.power = Some(PowerUi::new(PowerTab::Storage));
    assert!(state.modal_blocks_wheel(), "Power workspace is modal");
    state.power = None;
    state.palette = Some(Default::default());
    assert!(state.modal_blocks_wheel());
    state.palette = None;
    state.menu = Some(zet_files::state::ContextMenuState {
        target: zet_files::state::MenuTarget::Empty,
        anchor: (10.0, 10.0),
        items: Vec::new(),
        hovered: None,
        revision: 1,
    });
    assert!(state.modal_blocks_wheel());
}

#[test]
fn collections_rail_entries_persist_and_resolve_filters_and_missing_targets() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    std::fs::create_dir_all(root.join("left")).unwrap();
    std::fs::write(root.join("left/alpha.txt"), b"alpha").unwrap();
    std::fs::write(root.join("left/beta.txt"), b"beta").unwrap();
    let mut state = state_with_home(root.clone());
    let missing = root.join("left/missing.txt");
    state
        .collections
        .add_collection(
            "Favorites",
            vec![root.join("left/alpha.txt"), missing.clone()],
            vec![],
            FileFilter::default(),
        )
        .unwrap();
    let tag = state.collections.add_tag("Work").unwrap();
    state
        .collections
        .set_path_tag(tag, &root.join("left/beta.txt"), true)
        .unwrap();
    state
        .collections
        .add_saved_search(
            "Text under left",
            vec![root.join("left")],
            FileFilter {
                extension: "txt".into(),
                ..FileFilter::default()
            },
        )
        .unwrap();
    let entries = rail_entries(&state);
    assert!(entries.contains(&RailEntry::CollectionsManage));
    assert!(entries.contains(&RailEntry::Collection(0)));
    assert!(entries.contains(&RailEntry::Tag(0)));
    assert!(entries.contains(&RailEntry::SavedSearch(0)));
    let rows = rail_rows(&state);
    assert!(
        rows.iter()
            .any(|r| matches!(r, RailRow::Section("Smart Collections")))
    );

    // Persist to isolated config and reload byte-exact.
    let path = root.join("collections.json");
    state.collections.save_to(&path).unwrap();
    let loaded = CollectionsStore::load_from(&path);
    assert!(loaded.warning.is_none());
    assert_eq!(loaded.store.collections[0].name, "Favorites");
    assert_eq!(loaded.store.collections[0].raw_paths().len(), 2);
    assert_eq!(loaded.store.tags[0].raw_paths().len(), 1);
    assert_eq!(loaded.store.saved_searches[0].filter.extension, "txt");

    // Resolve explicit paths (including missing target) via the worker.
    let client = zet_files::collections::CollectionClient::spawn(|| {});
    let query = zet_files::power::collection_query_for(
        &loaded.store,
        CollectionSection::Collections,
        0,
        1,
        false,
    )
    .unwrap();
    assert_eq!(
        query,
        CollectionQuery {
            request_id: 1,
            explicit_paths: query.explicit_paths.clone(),
            roots: Vec::new(),
            filter: FileFilter::default(),
            include_hidden: false,
            test_delay_per_entry: None,
        }
    );
    client.query(query).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut entries = Vec::new();
    while std::time::Instant::now() < deadline {
        while let Some(event) = client.try_recv() {
            match event {
                CollectionEvent::Batch { entries: b, .. } => entries.extend(b),
                CollectionEvent::Finished { .. } => {
                    assert_eq!(entries.len(), 2);
                    assert!(
                        entries
                            .iter()
                            .any(|e| e.exists && e.path.ends_with("alpha.txt"))
                    );
                    assert!(
                        entries
                            .iter()
                            .any(|e| !e.exists && e.path.ends_with("missing.txt"))
                    );
                    return;
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("collection query timed out");
}

use std::time::Duration;

#[test]
fn wheel_routing_prioritizes_modal_isolation_then_lens_then_rail_then_explorer() {
    use zet_files::state::{WheelTarget, wheel_target};
    assert_eq!(wheel_target(true, true, true), WheelTarget::ModalBlocked);
    assert_eq!(wheel_target(true, false, true), WheelTarget::ModalBlocked);
    assert_eq!(wheel_target(false, true, true), WheelTarget::Lens);
    assert_eq!(wheel_target(false, true, false), WheelTarget::Lens);
    assert_eq!(wheel_target(false, false, true), WheelTarget::Rail);
    assert_eq!(wheel_target(false, false, false), WheelTarget::Explorer);
}

#[test]
fn batch_rename_planner_worker_is_generation_tagged_and_reports_real_plan() {
    use zet_files::batch_rename::RenameRules;
    use zet_files::batch_rename::{BatchRenameClient, RenamePlanEvent, RenamePlanRequest};
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("alpha.txt");
    std::fs::write(&path, b"alpha").unwrap();
    let client = BatchRenameClient::spawn(|| {});
    client
        .request(RenamePlanRequest {
            request_id: 1,
            sources: vec![path.clone()],
            rules: RenameRules {
                prefix: "old_".into(),
                ..RenameRules::default()
            },
        })
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut plan = None;
    while std::time::Instant::now() < deadline {
        if let Some(RenamePlanEvent::Finished {
            request_id: 1,
            plan: p,
        }) = client.try_recv()
        {
            plan = Some(p);
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let plan = plan.expect("plan");
    assert_eq!(plan.ready_count, 1);
    assert!(
        plan.authorization.is_some(),
        "planner must bind verified preview"
    );
    assert_eq!(
        plan.items[0].new_name.as_deref(),
        Some(std::ffi::OsStr::new("old_alpha.txt"))
    );
    let pairs = plan.ready_pairs();
    assert_eq!(
        pairs,
        vec![(path.clone(), tmp.path().join("old_alpha.txt"))]
    );

    // Newer request replaces stale request id; stale event cannot apply.
    let mut power = PowerUi::new(PowerTab::BatchRename);
    power.batch.request_id = 2;
    assert!(!power.apply_batch_plan(1, plan));
    assert!(power.apply_batch_plan(2, power.batch.plan.clone()));
}

#[test]
fn power_event_models_reject_stale_and_cancelled_results() {
    use std::time::{Duration, Instant};
    use zet_files::collections::{CollectionClient, CollectionEvent, CollectionQuery};
    use zet_files::compare::{CompareEvent, CompareSummary};
    use zet_files::duplicates::{DuplicateEvent, DuplicateSummary};
    use zet_files::recovery::RecoveryEvent;
    use zet_files::storage::{StorageEvent, StorageReport};

    let mut power = PowerUi::new(PowerTab::Compare);
    power.compare.request_id = 10;
    power.compare.loading = true;
    assert!(!power.apply_compare_event(CompareEvent::Finished {
        request_id: 9,
        summary: CompareSummary {
            changed: 99,
            ..CompareSummary::default()
        },
    }));
    assert!(power.compare.loading);
    assert_eq!(power.compare.summary.changed, 0);
    assert!(power.apply_compare_event(CompareEvent::Finished {
        request_id: 10,
        summary: CompareSummary {
            changed: 2,
            ..CompareSummary::default()
        },
    }));
    assert!(!power.compare.loading);
    assert_eq!(power.compare.summary.changed, 2);

    power.duplicates.request_id = 11;
    power.duplicates.loading = true;
    assert!(!power.apply_duplicate_event(DuplicateEvent::Finished {
        request_id: 10,
        summary: DuplicateSummary {
            groups: 77,
            ..DuplicateSummary::default()
        },
    }));
    assert!(power.duplicates.loading);
    assert!(power.apply_duplicate_event(DuplicateEvent::Finished {
        request_id: 11,
        summary: DuplicateSummary {
            groups: 3,
            ..DuplicateSummary::default()
        },
    }));
    assert!(!power.duplicates.loading);
    assert_eq!(power.duplicates.summary.groups, 3);

    power.storage.request_id = 12;
    power.storage.loading = true;
    assert!(!power.apply_storage_event(StorageEvent::Finished {
        request_id: 11,
        report: StorageReport {
            files: 999,
            ..StorageReport::default()
        },
    }));
    assert!(power.storage.loading);
    assert!(power.storage.report.is_none());
    assert!(power.apply_storage_event(StorageEvent::Finished {
        request_id: 12,
        report: StorageReport {
            files: 4,
            ..StorageReport::default()
        },
    }));
    assert!(!power.storage.loading);
    assert_eq!(power.storage.report.as_ref().unwrap().files, 4);

    power.collections.request_id = 13;
    power.collections.loading = true;
    let entry = CollectionEntry {
        path: PathBuf::from("/tmp/zf05/alpha.txt"),
        name: OsString::from("alpha.txt"),
        is_dir: false,
        size: 5,
        modified_ms: Some(1),
        exists: true,
        error: None,
    };
    assert!(!power.apply_collection_event(CollectionEvent::Batch {
        request_id: 12,
        entries: vec![entry.clone()],
        done: false,
    }));
    assert!(power.collections.entries.is_empty());
    assert!(power.apply_collection_event(CollectionEvent::Batch {
        request_id: 13,
        entries: vec![entry],
        done: true,
    }));
    assert!(power.apply_collection_event(CollectionEvent::Finished {
        request_id: 13,
        scanned_entries: 1,
        matched: 1,
        partial: None,
        cancelled: true,
    }));
    assert!(!power.collections.loading);
    assert_eq!(power.collections.entries.len(), 1);
    assert!(
        power
            .collections
            .status
            .as_deref()
            .unwrap_or("")
            .contains("cancelled")
    );

    power.recovery.request_id = 14;
    power.recovery.loading = true;
    assert!(!power.apply_recovery_event(RecoveryEvent::Finished {
        request_id: 13,
        proposals: Vec::new(),
        cancelled: false,
    }));
    assert!(power.recovery.loading);
    assert!(power.apply_recovery_event(RecoveryEvent::Finished {
        request_id: 14,
        proposals: Vec::new(),
        cancelled: true,
    }));
    assert!(!power.recovery.loading);
    assert!(
        power
            .recovery
            .status
            .as_deref()
            .unwrap_or("")
            .contains("cancelled")
    );

    // Large-directory responsiveness: real batch planner and collection
    // worker resolve 1,000 files; Power Collections renders a 50,000-entry
    // result model with only bounded visible rows laid out per frame.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("many");
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..1000 {
        std::fs::write(dir.join(format!("file-{i:04}.txt")), b"x").unwrap();
    }
    let sources: Vec<PathBuf> = (0..1000)
        .map(|i| dir.join(format!("file-{i:04}.txt")))
        .collect();
    let started = Instant::now();
    let batch = zet_files::batch_rename::BatchRenameClient::spawn(|| {});
    batch
        .request(zet_files::batch_rename::RenamePlanRequest {
            request_id: 21,
            sources,
            rules: RenameRules {
                prefix: "renamed_".into(),
                ..RenameRules::default()
            },
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut plan = None;
    while Instant::now() < deadline && plan.is_none() {
        if let Some(zet_files::batch_rename::RenamePlanEvent::Finished {
            request_id: 21,
            plan: finished,
        }) = batch.try_recv()
        {
            plan = Some(finished);
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    let plan = plan.expect("large batch plan");
    assert_eq!(plan.items.len(), 1000);
    assert_eq!(plan.ready_count, 1000);

    let collections = CollectionClient::spawn(|| {});
    collections
        .query(CollectionQuery {
            request_id: 22,
            explicit_paths: Vec::new(),
            roots: vec![dir.clone()],
            filter: FileFilter {
                extension: "txt".into(),
                ..FileFilter::default()
            },
            include_hidden: false,
            test_delay_per_entry: None,
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut matched = None;
    while Instant::now() < deadline && matched.is_none() {
        if let Some(CollectionEvent::Finished {
            request_id: 22,
            matched: count,
            ..
        }) = collections.try_recv()
        {
            matched = Some(count);
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert_eq!(matched, Some(1000));
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "bounded workers must finish a 1,000-file directory promptly"
    );

    let root = tmp.path().to_path_buf();
    let base = state_with_home(root.clone());
    let mut state = base;
    let mut power = sample_power(PowerTab::Collections, &root);
    power.collections.section = CollectionSection::Collections;
    power.collections.entries = (0..50_000)
        .map(|i| CollectionEntry {
            path: root.join(format!("left/file-{i:05}.txt")),
            name: OsString::from(format!("file-{i:05}.txt")),
            is_dir: false,
            size: 1,
            modified_ms: Some(i),
            exists: true,
            error: None,
        })
        .collect();
    power.collections.selected = 49_999;
    state.power = Some(power);
    let mut text = TextEngine::new();
    let render_started = Instant::now();
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let layout_power = frame.layout.power.as_ref().unwrap();
    assert!(
        layout_power.rows.len() <= 64,
        "collection result list must stay virtualized, got {} rows",
        layout_power.rows.len()
    );
    assert!(render_started.elapsed() < Duration::from_secs(5));
}
