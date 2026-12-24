//! ZF-02 native UI scene/layout/accessibility fixtures (headless).

use std::ffi::OsString;
use std::path::PathBuf;

use zet_files::fs::places::{Place, PlaceId};
use zet_files::fs::scan::ScanOutcome;
use zet_files::fs::{Entry, EntryKind, EntryMeta};
use zet_files::ops::engine::ConflictPrompt;
use zet_files::ops::{
    JobProgress, JobState, OperationKind, OperationReceipt, ReceiptItem, TrashEntry,
};
use zet_files::platform::a11y::{
    DIALOG, DIALOG_APPLY_ALL, DIALOG_FIELD, LIST, OPS_CLOSE, OPS_TOGGLE, build_tree_update,
    dialog_button_node, ops_cancel_node,
};
use zet_files::scene::Rect;
use zet_files::state::{
    AppState, ConflictUi, ContextMenuState, DialogKind, DialogState, DirState, DirStatus,
    MenuAction, MenuTarget, PathEdit, Target, ViewMode, build_menu_items, trash_view_path,
};
use zet_files::text::TextEngine;
use zet_files::theme::{Palette, Theme, ThemeOrigin};
use zet_files::ui::{Frame, build_frame, hit_test};

fn theme() -> Theme {
    Theme {
        palette: Palette::signature_dark(),
        origin: ThemeOrigin::Fallback {
            reason: "test".into(),
        },
    }
}

fn test_state() -> AppState {
    let home = PathBuf::from("/home/tester");
    let places = vec![
        Place {
            id: PlaceId::Home,
            label: "Home".into(),
            path: home.clone(),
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
    let mut state = AppState::new(
        home,
        places,
        theme(),
        PathBuf::from("/home/tester/Projects/zet-files"),
    );
    state.viewport = (1440.0, 900.0);
    let mut dir = DirState::new(PathBuf::from("/home/tester/Projects/zet-files"));
    dir.generation = 1;
    dir.append_entries(vec![
        Entry {
            name: OsString::from("alpha.txt"),
            kind: EntryKind::File,
            meta: Some(EntryMeta {
                len: 12,
                modified: None,
                mode: 0o644,
            }),
            kind_label: "Text document",
            link_target: None,
        },
        Entry {
            name: OsString::from("docs"),
            kind: EntryKind::Directory,
            meta: Some(EntryMeta {
                len: 4096,
                modified: None,
                mode: 0o755,
            }),
            kind_label: "Folder",
            link_target: None,
        },
    ]);
    dir.complete(ScanOutcome {
        fatal: None,
        partial: None,
        order: Some(vec![1, 0]),
    });
    dir.select_single(Some(0));
    state.dir = dir;
    state
}

fn contains(frame: &Frame, rect: Rect, state: &AppState, target: Target) -> bool {
    let _ = frame;
    hit_test(&frame.layout, state, rect.center_x(), rect.center_y()) == Some(target)
}

#[test]
fn input_dialog_layout_hit_targets_and_a11y() {
    let mut state = test_state();
    state.dialog = Some(DialogState {
        kind: DialogKind::NewFile {
            name: PathEdit::new("report.txt".into()),
        },
        error: None,
        focus_button: 0,
    });
    let mut text = TextEngine::new();
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let dialog = frame.layout.dialog.as_ref().expect("dialog layout");
    assert_eq!(dialog.buttons.len(), 2);
    let field = dialog.field.expect("input field");
    assert!(contains(&frame, field, &state, Target::DialogField));
    assert!(contains(
        &frame,
        dialog.buttons[0],
        &state,
        Target::DialogButton(0)
    ));
    assert!(contains(
        &frame,
        dialog.buttons[1],
        &state,
        Target::DialogButton(1)
    ));
    assert!(dialog.rect.x >= 0.0 && dialog.rect.right() <= 1440.0);
    // Modal captures clicks outside the panel (does not click Back/rows).
    assert_eq!(
        hit_test(&frame.layout, &state, 20.0, 30.0),
        Some(Target::CloseMenu)
    );
    assert!(frame.layout.menu.is_none());
    let update = build_tree_update(&state, &frame.layout);
    let find = |id| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
    assert_eq!(find(DIALOG).unwrap().role(), accesskit::Role::Dialog);
    assert_eq!(find(DIALOG_FIELD).unwrap().value(), Some("report.txt"));
    let confirm = find(dialog_button_node(0)).expect("confirm button");
    assert_eq!(confirm.label(), Some("Create File"));
    assert!(confirm.supports_action(accesskit::Action::Click));
    let cancel = find(dialog_button_node(1)).expect("cancel button");
    assert_eq!(cancel.label(), Some("Cancel"));
    assert_eq!(update.focus, DIALOG_FIELD);

    // Error state is exposed in the tree and rendered without panicking.
    state.dialog.as_mut().unwrap().error = Some("Name cannot contain /".into());
    let frame = build_frame(&state, &mut text, (560.0, 600.0));
    let d = frame.layout.dialog.as_ref().unwrap();
    assert!(d.rect.x >= 0.0 && d.rect.right() <= 560.0 && d.rect.bottom() <= 600.0);
    let update = build_tree_update(&state, &frame.layout);
    let field_node = update
        .nodes
        .iter()
        .find(|(id, _)| *id == DIALOG_FIELD)
        .map(|(_, n)| n)
        .unwrap();
    assert!(
        field_node
            .description()
            .unwrap_or("")
            .contains("cannot contain /")
    );

    // Rename and New Folder dialogs have matching labels.
    state.dialog = Some(DialogState {
        kind: DialogKind::Rename {
            source: PathBuf::from("/home/tester/Projects/zet-files/alpha.txt"),
            original: OsString::from("alpha.txt"),
            name: PathEdit::new("renamed.txt".into()),
            non_utf8: false,
        },
        error: None,
        focus_button: 0,
    });
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let update = build_tree_update(&state, &frame.layout);
    let confirm = update
        .nodes
        .iter()
        .find(|(id, _)| *id == dialog_button_node(0))
        .map(|(_, n)| n)
        .unwrap();
    assert_eq!(confirm.label(), Some("Rename"));
}

#[test]
fn conflict_dialog_exposes_all_choices_apply_all_and_a11y() {
    let mut state = test_state();
    state.menu = Some(ContextMenuState {
        target: MenuTarget::Empty,
        anchor: (100.0, 100.0),
        items: build_menu_items(&state, &MenuTarget::Empty),
        hovered: None,
        revision: 1,
    });
    state.conflict = Some(ConflictUi {
        prompt: ConflictPrompt {
            job_id: 42,
            conflict_id: 7,
            item_index: 1,
            total_items: 3,
            source: PathBuf::from("/tmp/source.txt"),
            target: PathBuf::from("/home/tester/target.txt"),
            source_is_dir: false,
            source_label: "/tmp/source.txt".into(),
            target_label: "/home/tester/target.txt".into(),
            kind: OperationKind::Copy,
        },
        selected: 2,
        apply_all: true,
    });
    let mut text = TextEngine::new();
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let dialog = frame.layout.dialog.as_ref().expect("conflict layout");
    assert_eq!(dialog.buttons.len(), 4);
    for (i, rect) in dialog.buttons.iter().enumerate().take(4) {
        assert!(contains(&frame, *rect, &state, Target::DialogButton(i)));
    }
    let apply = dialog.apply_all.expect("apply-all checkbox");
    assert!(contains(&frame, apply, &state, Target::DialogApplyAll));
    // Modal blocks the menu beneath it.
    assert_eq!(
        hit_test(&frame.layout, &state, 110.0, 110.0),
        Some(Target::CloseMenu)
    );
    let update = build_tree_update(&state, &frame.layout);
    let find = |id| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
    let labels: Vec<String> = (0..4)
        .filter_map(|i| find(dialog_button_node(i)).and_then(|n| n.label().map(str::to_string)))
        .collect();
    assert_eq!(labels, vec!["Replace", "Skip", "Keep Both", "Cancel Job"]);
    assert_eq!(
        find(DIALOG_APPLY_ALL).unwrap().toggled(),
        Some(accesskit::Toggled::True)
    );
    assert_eq!(update.focus, dialog_button_node(2));
    // Narrow window keeps the conflict dialog on-screen.
    let frame = build_frame(&state, &mut text, (560.0, 600.0));
    let d = frame.layout.dialog.as_ref().unwrap();
    assert!(d.rect.x >= 0.0 && d.rect.right() <= 560.01);
    assert_eq!(d.buttons.len(), 4);
}

#[test]
fn operations_center_exposes_progress_cancel_and_receipts() {
    let mut state = test_state();
    state.ops.open = true;
    state.ops.active.push(JobProgress {
        job_id: 99,
        kind: OperationKind::Copy,
        state: JobState::Running,
        total_items: 3,
        completed_items: 1,
        total_bytes: 4096,
        done_bytes: 2048,
        current: Some("Copying big.bin".into()),
        started_ms: 1,
        errors: Vec::new(),
    });
    state.ops.receipts.push(OperationReceipt {
        job_id: 98,
        kind: OperationKind::Rename,
        state: JobState::Succeeded,
        started_ms: 1,
        finished_ms: 2,
        items: vec![ReceiptItem {
            source: PathBuf::from("/home/tester/a.txt"),
            target: Some(PathBuf::from("/home/tester/b.txt")),
            outcome: zet_files::ops::ItemOutcome::Succeeded,
            error: None,
            bytes: 0,
            notes: Vec::new(),
            target_fingerprint: None,
            target_content_fingerprint: None,
        }],
        total_bytes: 0,
        attempted_bytes: 0,
        summary: "Rename: 1 done, 0 skipped, 0 failed (0 B)".into(),
        notes: Vec::new(),
        recovered: false,
    });
    let mut text = TextEngine::new();
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let ops = frame.layout.ops.as_ref().expect("ops layout");
    assert_eq!(ops.cancel_buttons.len(), 1);
    assert_eq!(ops.cancel_buttons[0].0, 99);
    assert!(contains(&frame, ops.close, &state, Target::OpsClose));
    assert!(contains(
        &frame,
        ops.cancel_buttons[0].1,
        &state,
        Target::OpsCancel(99)
    ));
    assert!(frame.layout.ops_button.w > 0.0);
    let row0 = frame.layout.item_rect(&state, 0).expect("row 0 visible");
    // Click a visible row point outside the centered operations panel.
    let outside_panel_x = frame.layout.list_area.x + 8.0;
    assert_eq!(
        hit_test(&frame.layout, &state, outside_panel_x, row0.center_y()),
        Some(Target::Item(0)),
        "non-modal operations center lets navigation/selection work underneath"
    );
    let ops_btn = frame.layout.ops_button;
    assert_eq!(
        hit_test(
            &frame.layout,
            &state,
            ops_btn.center_x(),
            ops_btn.center_y()
        ),
        Some(Target::OpsToggle)
    );
    let update = build_tree_update(&state, &frame.layout);
    let find = |id| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
    assert!(
        find(OPS_TOGGLE)
            .unwrap()
            .supports_action(accesskit::Action::Click)
    );
    assert_eq!(
        find(OPS_TOGGLE).unwrap().label(),
        Some("Operations, 1 active")
    );
    assert_eq!(
        find(OPS_CLOSE).unwrap().label(),
        Some("Close operations center")
    );
    let cancel = find(ops_cancel_node(0)).expect("cancel node");
    assert_eq!(cancel.label(), Some("Cancel Copy"));
    let labels: Vec<String> = update
        .nodes
        .iter()
        .filter_map(|(_, n)| n.label().map(str::to_string))
        .collect();
    assert!(labels.iter().any(|l| l.contains("Rename: 1 done")));
    assert!(labels.iter().any(|l| l.contains("1 of 3 items")));
    // Closing the overlay restores normal pointer hit testing.
    state.ops.open = false;
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    assert!(frame.layout.ops.is_none());
    let ops_button = frame.layout.ops_button;
    assert!(contains(&frame, ops_button, &state, Target::OpsToggle));
}

#[test]
fn trash_view_renders_contents_inspector_menu_and_a11y() {
    let mut state = test_state();
    state.trash.entries = vec![TrashEntry {
        trash_dir: PathBuf::from("/home/tester/.local/share/Trash"),
        name: OsString::from("old-report.txt"),
        original_path: PathBuf::from("/home/tester/Documents/old-report.txt"),
        deletion_date: "2026-12-20T10:00:00".into(),
        kind: EntryKind::File,
        size: 1536,
        meta: None,
    }];
    state.trash.loading = false;
    state.trash.error = None;
    state.dir = DirState::new(trash_view_path());
    state.dir.status = DirStatus::Loading;
    state.populate_trash_dir();
    assert!(state.is_trash());
    assert_eq!(state.dir.visible_len(), 1);
    state.dir.select_single(Some(0));

    let mut text = TextEngine::new();
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let l = &frame.layout;
    assert_eq!(l.crumbs.len(), 1);
    assert_eq!(l.crumbs[0].label, "Trash");
    assert!(l.status_text.contains("1 item in Trash"));
    assert!(l.status_text.contains("1 selected"));
    let entry = state.dir.visible_entry(0).unwrap();
    assert_eq!(state.display_entry_name(entry), "old-report.txt");
    let rect = l.item_rect(&state, 0).unwrap();
    assert_eq!(
        hit_test(l, &state, rect.center_x(), rect.center_y()),
        Some(Target::Item(0))
    );

    let target = MenuTarget::Entry(entry.name.clone());
    let actions: Vec<MenuAction> = build_menu_items(&state, &target)
        .into_iter()
        .map(|i| i.action)
        .collect();
    assert!(actions.contains(&MenuAction::Restore));
    assert!(!actions.contains(&MenuAction::Cut));
    assert!(!actions.contains(&MenuAction::Copy));
    assert!(!actions.contains(&MenuAction::MoveToTrash));
    let empty_actions: Vec<MenuAction> = build_menu_items(&state, &MenuTarget::Empty)
        .into_iter()
        .map(|i| i.action)
        .collect();
    assert!(!empty_actions.contains(&MenuAction::NewFile));
    assert!(!empty_actions.contains(&MenuAction::Paste));
    assert!(empty_actions.contains(&MenuAction::Refresh));

    let update = build_tree_update(&state, l);
    let find = |id| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
    assert!(
        find(LIST)
            .unwrap()
            .label()
            .unwrap()
            .contains("Trash — 1 item")
    );
    let labels: Vec<String> = update
        .nodes
        .iter()
        .filter_map(|(_, n)| n.label().map(str::to_string))
        .collect();
    assert!(labels.iter().any(|l| l == "Location: Trash"));
    assert!(
        labels.iter().any(|l| l == "Trash: Trash"),
        "Trash rail place has clean a11y name"
    );
    assert!(
        labels
            .iter()
            .any(|l| l.contains("Original location: ~/Documents/old-report.txt"))
    );
    assert!(
        labels
            .iter()
            .any(|l| l.contains("Deleted: 2026-12-20T10:00:00"))
    );
    assert_eq!(state.view, ViewMode::List);

    // Empty Trash view shows honest empty-state messaging, not "folder empty".
    state.trash.entries.clear();
    state.populate_trash_dir();
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    assert!(frame.layout.status_text.contains("0 items in Trash"));
    let update = build_tree_update(&state, &frame.layout);
    let list = update
        .nodes
        .iter()
        .find(|(id, _)| *id == LIST)
        .map(|(_, n)| n)
        .unwrap();
    assert!(list.label().unwrap().contains("0 items"));
}
