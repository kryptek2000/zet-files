//! ZF-01 Native Explorer integration fixtures: real scans, hidden-file
//! counts, off-worker sorting with selection identity preservation, bounded
//! payloads, preferences, and list/grid virtualized scenes.

use std::ffi::OsString;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use zet_files::fs::places::{Place, PlaceId};
use zet_files::fs::scan::{ScanClient, ScanMessage, ScanOutcome};
use zet_files::fs::{EntryKind, SortColumn, SortSpec, display_path, format_size_detail};
use zet_files::platform::a11y::{LIST, build_tree_update, resolve_row_action, row_node};
use zet_files::platform::data::{
    MAX_PAYLOAD_BYTES, MAX_URI_ENTRIES, PayloadError, parse_plain_paths_bytes,
    parse_uri_list_bytes, read_bounded,
};
use zet_files::prefs::{Preferences, load_from, save_to};
use zet_files::state::{
    AppState, ContextMenuState, DirState, DirStatus, MenuAction, MenuTarget, Target, ViewMode,
    build_menu_items, scroll_units,
};
use zet_files::text::TextEngine;
use zet_files::theme::{Palette, Theme, ThemeOrigin};
use zet_files::ui::{build_frame, hit_test};

fn test_theme() -> Theme {
    Theme {
        palette: Palette::signature_dark(),
        origin: ThemeOrigin::Fallback {
            reason: "test".into(),
        },
    }
}

fn state_for(path: &Path) -> AppState {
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
    ];
    let mut state = AppState::new(home, places, test_theme(), path.to_path_buf());
    state.viewport = (1440.0, 900.0);
    state
}

fn drain_complete(client: &ScanClient, generation: u64) -> (Vec<ScanMessage>, ScanOutcome) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut messages = Vec::new();
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for scan");
        client.begin_drain();
        let mut got = false;
        while let Some(message) = client.try_recv() {
            got = true;
            let is_done = matches!(
                &message,
                ScanMessage::Complete { generation: g, .. } if *g == generation
            );
            messages.push(message);
            if is_done {
                let outcome = messages
                    .iter()
                    .rev()
                    .find_map(|m| match m {
                        ScanMessage::Complete {
                            generation: g,
                            outcome,
                        } if *g == generation => Some(outcome.clone()),
                        _ => None,
                    })
                    .expect("complete outcome");
                return (messages, outcome);
            }
        }
        if !got {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn append_batches(dir: &mut DirState, messages: &[ScanMessage], generation: u64) {
    for message in messages {
        if let ScanMessage::Batch {
            generation: g,
            entries,
        } = message
            && *g == generation
        {
            dir.append_entries(entries.clone());
        }
    }
}

fn sorted_from_worker(
    client: &ScanClient,
    generation: u64,
    request_id: u64,
    spec: SortSpec,
    dir: &mut DirState,
) {
    client.request_sort(generation, request_id, spec);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for Sorted");
        client.begin_drain();
        while let Some(message) = client.try_recv() {
            if let ScanMessage::Sorted {
                generation: g,
                request_id: rid,
                order,
                ..
            } = message
                && g == generation
                && rid == request_id
            {
                dir.apply_order(order);
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn real_fixture_hidden_filter_sort_selection_and_a11y_revision() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("zf01-fixture");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("alpha.txt"), b"one").unwrap();
    fs::write(root.join("beta.md"), b"twotwo").unwrap();
    fs::write(root.join(".hidden"), b"secret").unwrap();
    fs::create_dir(root.join("gamma-dir")).unwrap();
    fs::write(root.join("gamma-dir").join("inner.txt"), b"inner").unwrap();
    fs::create_dir(root.join(".secret-dir")).unwrap();

    let client = ScanClient::spawn(|| {});
    client.request(1, root.clone(), SortSpec::default());
    let (messages, outcome) = drain_complete(&client, 1);
    assert!(outcome.fatal.is_none());

    let mut state = state_for(&root);
    state.dir = DirState::new(root.clone());
    state.dir.generation = 1;
    append_batches(&mut state.dir, &messages, 1);
    state.dir.complete(outcome);
    assert_eq!(state.dir.status, DirStatus::Loaded);
    assert_eq!(state.dir.visible_len(), 3, "dotfiles hidden by default");
    assert_eq!(state.dir.hidden_count, 2);
    let names = |dir: &DirState| -> Vec<String> {
        (0..dir.visible_len())
            .map(|i| dir.visible_entry(i).unwrap().display_name())
            .collect()
    };
    assert_eq!(names(&state.dir), vec!["gamma-dir", "alpha.txt", "beta.md"]);

    let mut text = TextEngine::new();
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    assert!(frame.layout.status_text.contains("3 items"));
    assert!(frame.layout.status_text.contains("2 hidden"));
    let tree = build_tree_update(&state, &frame.layout);
    let list = tree
        .nodes
        .iter()
        .find(|(id, _)| *id == LIST)
        .map(|(_, node)| node)
        .unwrap();
    assert!(list.label().unwrap().contains("3 items, 2 hidden items"));
    assert_eq!(list.children().len(), 3);
    let old_row = row_node(state.dir.generation, state.dir.content_revision, 0);
    assert_eq!(resolve_row_action(&state, old_row), Some(0));

    // Select dir + file by raw identity, then sort off-thread by size.
    state.dir.select_single(Some(0));
    state.dir.toggle_select(2);
    sorted_from_worker(
        &client,
        1,
        1,
        SortSpec {
            column: SortColumn::Size,
            descending: true,
        },
        &mut state.dir,
    );
    assert_eq!(names(&state.dir), vec!["gamma-dir", "beta.md", "alpha.txt"]);
    assert!(state.dir.is_selected(std::ffi::OsStr::new("gamma-dir")));
    assert!(state.dir.is_selected(std::ffi::OsStr::new("beta.md")));
    assert_eq!(state.dir.primary_pos, Some(1));
    assert_eq!(state.dir.selection_summary.files, 1);
    assert_eq!(state.dir.selection_summary.file_bytes, 6);

    // Toggling hidden files changes counts and invalidates old row actions.
    assert!(state.set_show_hidden(true));
    assert_eq!(state.dir.visible_len(), 5);
    assert_eq!(state.dir.hidden_count, 0);
    assert_eq!(
        resolve_row_action(&state, old_row),
        None,
        "filter change invalidates queued row actions"
    );
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    assert!(frame.layout.status_text.contains("5 items"));
    assert!(state.set_show_hidden(false));
    assert_eq!(state.dir.visible_len(), 3);
    assert_eq!(state.dir.hidden_count, 2);
}

#[test]
fn view_switch_grid_virtualization_and_context_menu_actions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("many");
    fs::create_dir(&root).unwrap();
    for i in 0..1500 {
        fs::write(root.join(format!("f-{i:04}.txt")), b"x").unwrap();
    }
    fs::create_dir(root.join("folder")).unwrap();

    let client = ScanClient::spawn(|| {});
    client.request(7, root.clone(), SortSpec::default());
    let (messages, outcome) = drain_complete(&client, 7);
    let mut state = state_for(&root);
    state.dir = DirState::new(root.clone());
    state.dir.generation = 7;
    append_batches(&mut state.dir, &messages, 7);
    state.dir.complete(outcome);
    state.dir.select_single(Some(0));
    state.dir.toggle_select(1);
    state.dir.sort = SortSpec {
        column: SortColumn::Size,
        descending: true,
    };
    let sort_before = state.dir.sort;
    let selected_before = state.dir.selection.clone();
    let primary_before = state.dir.primary.clone();

    let mut text = TextEngine::new();
    state.view = ViewMode::Grid;
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let l = &frame.layout;
    assert!(l.grid_cols >= 3);
    assert!(l.visible_item_capacity(&state) < 60, "virtualized grid");
    assert!(
        frame.scene.layers[0].texts.len() < 300,
        "only visible cards are shaped"
    );
    let cell = l.item_rect(&state, 0).unwrap();
    assert_eq!(
        hit_test(l, &state, cell.center_x(), cell.center_y()),
        Some(Target::Item(0))
    );
    let gap_x = cell.right() + 8.0;
    assert_eq!(hit_test(l, &state, gap_x, cell.center_y()), None);

    // Switching views must not touch directory, selection or sort state.
    state.view = ViewMode::List;
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    assert!(!frame.layout.list_header_hits.is_empty());
    assert_eq!(state.dir.path, root);
    assert_eq!(state.dir.sort, sort_before);
    assert_eq!(state.dir.selection, selected_before);
    assert_eq!(state.dir.primary, primary_before);
    assert_eq!(state.dir.selected_count(), 2);

    // Wheel scrolling by display rows stays in bounds in both views.
    scroll_units(&mut state.dir, 10000, ViewMode::List, 1, 10);
    assert_eq!(state.dir.scroll_row, 1491);
    scroll_units(&mut state.dir, -100000, ViewMode::Grid, 4, 3);
    assert_eq!(state.dir.scroll_row, 0);

    // Context menus are honest: folder has Open folder, files do not, empty
    // area has only real read-only actions.
    let folder_target = MenuTarget::Entry(OsString::from("folder"));
    let folder_actions: Vec<MenuAction> = build_menu_items(&state, &folder_target)
        .into_iter()
        .map(|item| item.action)
        .collect();
    assert!(
        !folder_actions.contains(&MenuAction::OpenFolder),
        "multi-selection omits open"
    );
    assert!(folder_actions.contains(&MenuAction::Cut));
    assert!(folder_actions.contains(&MenuAction::Copy));
    assert!(folder_actions.contains(&MenuAction::MoveToTrash));
    state.dir.clear_selection();
    let folder_actions: Vec<MenuAction> = build_menu_items(&state, &folder_target)
        .into_iter()
        .map(|item| item.action)
        .collect();
    assert!(folder_actions.contains(&MenuAction::OpenFolder));
    let file_target = MenuTarget::Entry(OsString::from("f-0000.txt"));
    let file_actions: Vec<MenuAction> = build_menu_items(&state, &file_target)
        .into_iter()
        .map(|item| item.action)
        .collect();
    assert!(!file_actions.contains(&MenuAction::OpenFolder));
    assert!(file_actions.contains(&MenuAction::Inspect));
    assert!(file_actions.contains(&MenuAction::Rename));
    assert!(file_actions.contains(&MenuAction::MoveToTrash));
    let empty_actions: Vec<MenuAction> = build_menu_items(&state, &MenuTarget::Empty)
        .into_iter()
        .map(|item| item.action)
        .collect();
    assert!(empty_actions.contains(&MenuAction::NewFile));
    assert!(empty_actions.contains(&MenuAction::NewFolder));
    assert!(empty_actions.contains(&MenuAction::Paste));
    assert!(empty_actions.contains(&MenuAction::CopyFolderPath));
    assert!(empty_actions.contains(&MenuAction::ToggleHidden));
    assert!(empty_actions.contains(&MenuAction::ViewGrid));
    state.view = ViewMode::Grid;
    let empty_grid: Vec<MenuAction> = build_menu_items(&state, &MenuTarget::Empty)
        .into_iter()
        .map(|item| item.action)
        .collect();
    assert!(empty_grid.contains(&MenuAction::ViewList));

    state.menu = Some(ContextMenuState {
        target: MenuTarget::Empty,
        anchor: (400.0, 300.0),
        items: build_menu_items(&state, &MenuTarget::Empty),
        hovered: Some(0),
        revision: 1,
    });
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let menu = frame.layout.menu.expect("menu layout");
    assert!(!menu.items.is_empty());
}

#[test]
fn minimum_width_layout_is_non_vacuous_and_bounded_payloads_reject_oversize() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("narrow");
    fs::create_dir(&root).unwrap();
    for name in ["a.txt", "b.md", "c.txt"] {
        fs::write(root.join(name), b"x").unwrap();
    }
    let mut state = state_for(&root);
    state.dir = DirState::new(root);
    state.dir.append_entries(vec![zet_files::fs::Entry {
        name: OsString::from("a.txt"),
        kind: EntryKind::File,
        meta: None,
        kind_label: "Text document",
        link_target: None,
    }]);
    state.dir.status = DirStatus::Loaded;
    state.viewport = (560.0, 600.0);
    let mut text = TextEngine::new();
    let frame = build_frame(&state, &mut text, (560.0, 600.0));
    let l = &frame.layout;
    assert!(
        l.breadcrumb.w >= 120.0,
        "usable editable path target: {}",
        l.breadcrumb.w
    );
    assert!(l.up.right() < l.breadcrumb.x);
    assert!(l.breadcrumb.right() < l.view_list.x);
    assert!(l.view_grid.right() < l.hidden_toggle.x);
    assert!(l.hidden_toggle.right() < l.inspector_toggle.x);
    assert!(l.inspector_toggle.right() <= 560.0);
    let cols: Vec<SortColumn> = l.list_header_hits.iter().map(|(c, _)| *c).collect();
    assert!(cols.contains(&SortColumn::Name));
    assert!(cols.contains(&SortColumn::Size));
    assert!(cols.contains(&SortColumn::Type));
    assert!(!cols.contains(&SortColumn::Modified));

    // Bounded incoming payloads.
    let huge = vec![b'x'; MAX_PAYLOAD_BYTES + 1];
    assert_eq!(
        read_bounded(Cursor::new(huge), MAX_PAYLOAD_BYTES),
        Err(PayloadError::TooLarge)
    );
    let mut uris = String::new();
    for i in 0..=MAX_URI_ENTRIES {
        uris.push_str(&format!("file:///tmp/{i}\r\n"));
    }
    assert_eq!(
        parse_uri_list_bytes(uris.as_bytes()),
        Err(PayloadError::TooManyEntries)
    );
    assert_eq!(
        parse_plain_paths_bytes(&[0xff, 0xfe]),
        Err(PayloadError::Utf8)
    );

    // Preferences round-trip through an app-owned path.
    let prefs_path = tmp.path().join("config/zet-files/config.toml");
    let prefs = Preferences {
        view: ViewMode::Grid,
        show_hidden: true,
        sort_column: SortColumn::Modified,
        sort_descending: true,
        rail_docked: false,
        inspector_docked: true,
    };
    save_to(&prefs_path, &prefs).unwrap();
    assert_eq!(load_from(&prefs_path), prefs);
    assert_eq!(
        load_from(&tmp.path().join("missing.toml")),
        Preferences::default()
    );
    assert_eq!(display_path(&PathBuf::from("/"), None), "/");
    assert_eq!(format_size_detail(8192), "8.0 KiB (8,192 bytes)");
}
