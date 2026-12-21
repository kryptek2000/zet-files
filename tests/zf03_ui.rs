//! ZF-03 native UI scene/layout/accessibility fixtures (headless).

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::PathBuf;

use zet_files::fs::places::{Place, PlaceId};
use zet_files::fs::properties::{DirSizeState, PropertiesData};
use zet_files::fs::scan::ScanOutcome;
use zet_files::fs::{Entry, EntryKind, EntryMeta};
use zet_files::ops::archive::{ArchiveEntry, ArchiveEntryKind, ArchiveKind};
use zet_files::platform::a11y::{
    ARCHIVE_CLOSE, ARCHIVE_DIALOG, OPENWITH_BUTTON_BASE, OPENWITH_CLOSE, OPENWITH_DIALOG,
    PROPERTIES_CLOSE, PROPERTIES_DIALOG, SEARCH_FIELD, SEARCH_TOGGLE, TABBAR, archive_item_node,
    bookmark_node, build_tree_update, openwith_item_node, resolve_archive_action,
    resolve_bookmark_action, resolve_openwith_action, resolve_tab_action, resolve_tab_close_action,
    tab_close_node, tab_node,
};
use zet_files::platform::apps::DesktopApp;
use zet_files::platform::devices::{DeviceActionKind, DeviceInfo};
use zet_files::scene::Rect;
use zet_files::state::{
    AppState, ArchiveUi, DirState, MenuAction, MenuTarget, OpenWithUi, PropertiesUi, Target,
    ViewMode, build_menu_items, can_eject_device, trash_view_path,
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
    hit_test(&frame.layout, state, rect.center_x(), rect.center_y()) == Some(target)
}

#[test]
fn tab_bar_layout_hit_testing_and_accessibility_actions() {
    let mut state = test_state();
    state.open_tab(PathBuf::from("/home/tester/Documents"), false);
    state.tabs[1].view = ViewMode::Grid;
    state.bump_ui_revision();
    let mut text = TextEngine::new();
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    assert_eq!(frame.layout.tabs.len(), 2);
    assert!(frame.layout.tab_new.w > 0.0);
    let (i0, r0) = frame.layout.tabs[0];
    assert_eq!(i0, 0);
    assert!(contains(&frame, r0, &state, Target::Tab(0)));
    let (i1, r1) = frame.layout.tabs[1];
    assert_eq!(i1, 1);
    assert!(contains(&frame, r1, &state, Target::Tab(1)));
    for (index, rect) in &frame.layout.tab_closes {
        assert!(contains(&frame, *rect, &state, Target::TabClose(*index)));
    }
    assert!(contains(
        &frame,
        frame.layout.tab_new,
        &state,
        Target::TabNew
    ));
    assert!(frame.layout.content.y > frame.layout.tab_bar.bottom());

    let update = build_tree_update(&state, &frame.layout);
    let find = |id| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
    assert_eq!(find(TABBAR).unwrap().role(), accesskit::Role::TabList);
    let tab0 = find(tab_node(&state, 0)).expect("tab 0 node");
    assert_eq!(tab0.role(), accesskit::Role::Tab);
    assert!(tab0.label().unwrap_or("").contains("zet-files"));
    assert!(tab0.supports_action(accesskit::Action::Click));
    let close1 = find(tab_close_node(&state, 1)).expect("close tab 1");
    assert!(close1.label().unwrap_or("").contains("Close tab 2"));
    assert_eq!(resolve_tab_action(&state, tab_node(&state, 1)), Some(1));
    assert_eq!(
        resolve_tab_close_action(&state, tab_close_node(&state, 0)),
        Some(0)
    );
    // Stale tab action is rejected after the tab collection changes.
    let old_tab = tab_node(&state, 0);
    state.open_tab(PathBuf::from("/home/tester/Other"), false);
    state.bump_ui_revision();
    assert_eq!(resolve_tab_action(&state, old_tab), None);

    // Narrow minimum layout keeps tab bar usable and non-overlapping.
    let mut state = test_state();
    state.viewport = (560.0, 600.0);
    let frame = build_frame(&state, &mut text, (560.0, 600.0));
    assert!(frame.layout.tab_bar.x >= 0.0);
    assert!(frame.layout.tab_bar.right() <= 560.0);
    assert!(frame.layout.tab_new.right() <= frame.layout.tab_bar.right());
    assert!(frame.layout.content.bottom() <= frame.layout.status.y);
}

#[test]
fn bookmarks_recent_and_devices_rail_are_available_and_distinguished() {
    let tmp = tempfile::tempdir().unwrap();
    let real = tmp.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    let missing = tmp.path().join("missing");
    let mut state = test_state();
    state.bookmarks.add("Real", real.clone()).unwrap();
    state.bookmarks.add("Missing", missing.clone()).unwrap();
    state.bookmarks.refresh_availability();
    state.recent = vec![
        PathBuf::from("/tmp"),
        PathBuf::from("/home/tester/Projects"),
    ];
    state.devices.devices = vec![
        DeviceInfo {
            device: PathBuf::from("/dev/sdb1"),
            name: "USB Stick · sdb1".into(),
            mount_point: Some(PathBuf::from("/media/usb")),
            fstype: Some("vfat".into()),
            total_bytes: Some(8 * 1024 * 1024 * 1024),
            available_bytes: Some(4 * 1024 * 1024 * 1024),
            removable: true,
            is_mounted: true,
        },
        DeviceInfo {
            device: PathBuf::from("/dev/sdc1"),
            name: "sdc1".into(),
            mount_point: None,
            fstype: None,
            total_bytes: Some(16 * 1024 * 1024 * 1024),
            available_bytes: None,
            removable: false,
            is_mounted: false,
        },
    ];
    state.ops.active.push(zet_files::ops::JobProgress {
        job_id: 1,
        kind: zet_files::ops::OperationKind::Copy,
        state: zet_files::ops::JobState::Running,
        total_items: 1,
        completed_items: 0,
        total_bytes: 1,
        done_bytes: 0,
        current: None,
        started_ms: 0,
        errors: Vec::new(),
    });
    assert!(!can_eject_device(&state));
    state.ops.active.clear();
    assert!(can_eject_device(&state));
    state.bump_ui_revision();
    let mut text = TextEngine::new();
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    assert_eq!(frame.layout.rail_bookmarks.len(), 2);
    assert_eq!(frame.layout.rail_recents.len(), 2);
    assert_eq!(frame.layout.rail_devices.len(), 2);
    for (index, rect) in &frame.layout.rail_bookmarks {
        assert!(contains(&frame, *rect, &state, Target::Bookmark(*index)));
    }
    for (index, rect) in &frame.layout.rail_recents {
        assert!(contains(&frame, *rect, &state, Target::Recent(*index)));
    }
    for (index, rect) in &frame.layout.rail_devices {
        assert!(contains(&frame, *rect, &state, Target::Device(*index)));
    }
    let update = build_tree_update(&state, &frame.layout);
    let find = |id| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
    let unavailable = find(bookmark_node(&state, 1)).expect("unavailable bookmark");
    assert!(unavailable.label().unwrap_or("").contains("unavailable"));
    assert!(
        unavailable
            .description()
            .unwrap_or("")
            .contains("Bookmark unavailable")
    );
    let available = find(bookmark_node(&state, 0)).expect("available bookmark");
    assert!(available.label().unwrap_or("").contains("available"));
    assert_eq!(
        resolve_bookmark_action(&state, bookmark_node(&state, 1)),
        Some(1)
    );
    // Bookmark context menu is complete and functional.
    let actions: Vec<MenuAction> = build_menu_items(&state, &MenuTarget::Bookmark(0))
        .into_iter()
        .map(|i| i.action)
        .collect();
    assert_eq!(
        actions,
        vec![
            MenuAction::Open,
            MenuAction::RenameBookmark,
            MenuAction::BookmarkMoveUp,
            MenuAction::BookmarkMoveDown,
            MenuAction::RemoveBookmark
        ]
    );
    let device_actions: Vec<MenuAction> = build_menu_items(&state, &MenuTarget::Device(0))
        .into_iter()
        .map(|i| i.action)
        .collect();
    assert_eq!(
        device_actions,
        vec![
            MenuAction::Open,
            MenuAction::DeviceUnmount,
            MenuAction::DeviceEject
        ]
    );
    let unmounted: Vec<MenuAction> = build_menu_items(&state, &MenuTarget::Device(1))
        .into_iter()
        .map(|i| i.action)
        .collect();
    assert_eq!(unmounted, vec![MenuAction::DeviceMount]);
}

#[test]
fn quick_search_ui_layout_filtering_and_a11y() {
    use std::os::unix::ffi::OsStringExt;
    let mut state = test_state();
    state.search.active = true;
    state.search_query = "ALPHA".into();
    state.search.matches = Some(1);
    let raw = OsString::from_vec(b"alpha\xffreport.txt".to_vec());
    state.dir.append_entries(vec![Entry {
        name: raw.clone(),
        kind: EntryKind::File,
        meta: None,
        kind_label: "File",
        link_target: None,
    }]);
    state.dir.set_search_filter(Some(HashSet::from([
        OsString::from("alpha.txt"),
        raw.clone(),
    ])));
    assert_eq!(state.dir.visible_len(), 2);
    state.search_query = "alpha".into();
    state.search.matches = Some(2);
    state.bump_ui_revision();
    let mut text = TextEngine::new();
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    assert!(frame.layout.search_active);
    assert_eq!(
        hit_test(
            &frame.layout,
            &state,
            frame.layout.breadcrumb.center_x(),
            frame.layout.breadcrumb.center_y()
        ),
        Some(Target::SearchField)
    );
    assert!(contains(
        &frame,
        frame.layout.search_toggle,
        &state,
        Target::SearchToggle
    ));
    assert!(frame.layout.status_text.contains("Search: 2 of 2 matches"));
    assert!(frame.layout.crumbs.is_empty());
    let update = build_tree_update(&state, &frame.layout);
    let find = |id| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
    let field = find(SEARCH_FIELD).expect("search field a11y");
    assert_eq!(field.role(), accesskit::Role::TextInput);
    assert_eq!(field.value(), Some("alpha"));
    assert!(
        find(SEARCH_TOGGLE)
            .unwrap()
            .supports_action(accesskit::Action::Click)
    );
    // Raw non-UTF-8 name is still rendered as a visible authoritative entry.
    let row = frame.layout.item_rect(&state, 1).expect("raw row visible");
    assert_eq!(
        hit_test(&frame.layout, &state, row.center_x(), row.center_y()),
        Some(Target::Item(1))
    );
    assert!(
        state
            .dir
            .visible_entry(1)
            .unwrap()
            .path_in(&state.dir.path)
            .ends_with(&raw)
    );
}

#[test]
fn open_with_properties_and_archive_modal_layouts_and_a11y() {
    let tmp = tempfile::tempdir().unwrap();
    let doc = tmp.path().join("doc.txt");
    std::fs::write(&doc, b"hello").unwrap();
    let mut state = test_state();
    let apps = vec![
        DesktopApp {
            desktop_id: "editor.desktop".into(),
            name: "Editor".into(),
            exec: "editor %f".into(),
            desktop_path: PathBuf::from("/usr/share/applications/editor.desktop"),
            mime_types: vec!["text/plain".into()],
            terminal: false,
            is_default: true,
            no_display: false,
        },
        DesktopApp {
            desktop_id: "viewer.desktop".into(),
            name: "Viewer".into(),
            exec: "viewer %f".into(),
            desktop_path: PathBuf::from("/usr/share/applications/viewer.desktop"),
            mime_types: vec!["text/plain".into()],
            terminal: false,
            is_default: false,
            no_display: false,
        },
    ];
    state.open_with = Some(OpenWithUi {
        path: doc.clone(),
        request_id: 5,
        mime: Some("text/plain".into()),
        apps: apps.clone(),
        selected: 0,
        loading: false,
        error: None,
    });
    let mut text = TextEngine::new();
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let layout = frame.layout.open_with.as_ref().expect("open with layout");
    assert_eq!(layout.items.len(), 2);
    assert!(contains(
        &frame,
        layout.items[0].1,
        &state,
        Target::OpenWithItem(0)
    ));
    assert!(contains(
        &frame,
        layout.buttons[0],
        &state,
        Target::OpenWithButton(0)
    ));
    assert!(contains(
        &frame,
        layout.close,
        &state,
        Target::OpenWithClose
    ));
    let update = build_tree_update(&state, &frame.layout);
    let find = |id| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
    assert_eq!(
        find(OPENWITH_DIALOG).unwrap().role(),
        accesskit::Role::Dialog
    );
    let item0 = find(openwith_item_node(&state, 0)).expect("open with item");
    assert!(item0.label().unwrap_or("").contains("Editor"));
    assert_eq!(
        resolve_openwith_action(&state, openwith_item_node(&state, 1)),
        Some(1)
    );
    assert!(
        find(OPENWITH_CLOSE)
            .unwrap()
            .supports_action(accesskit::Action::Click)
    );
    assert!(find(accesskit::NodeId(OPENWITH_BUTTON_BASE)).is_some());

    // Properties panel with a completed directory size.
    state.open_with = None;
    state.properties = Some(PropertiesUi {
        path: doc.clone(),
        request_id: 9,
        data: Some(PropertiesData {
            path: doc.clone(),
            name: OsString::from("doc.txt"),
            kind_label: "Text document".into(),
            original_path: doc.clone(),
            symlink_target: None,
            symlink_target_exists: None,
            mode: 0o644,
            uid: 1000,
            gid: 1000,
            owner: "tester (1000)".into(),
            group: "tester (1000)".into(),
            modified: None,
            accessed: None,
            changed: None,
            inode: 42,
            dev: 7,
            nlink: 1,
            logical_size: 5,
            dir_size: DirSizeState::NotDirectory,
            is_dir: false,
        }),
        loading: false,
        error: None,
    });
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let props = frame.layout.properties.as_ref().expect("properties layout");
    assert!(contains(
        &frame,
        props.close,
        &state,
        Target::PropertiesClose
    ));
    let update = build_tree_update(&state, &frame.layout);
    let find = |id| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
    let dialog = find(PROPERTIES_DIALOG).expect("properties dialog");
    assert_eq!(dialog.role(), accesskit::Role::Dialog);
    let labels: Vec<String> = update
        .nodes
        .iter()
        .filter_map(|(id, n)| {
            (id.0 >= 12000 && id.0 < 12100)
                .then(|| n.label().map(str::to_string))
                .flatten()
        })
        .collect();
    assert!(labels.iter().any(|l| l.contains("Name: doc.txt")));
    assert!(
        labels
            .iter()
            .any(|l| l.contains("Permissions: rw-r--r-- (644)"))
    );
    assert!(labels.iter().any(|l| l.contains("Owner: tester (1000)")));
    assert!(
        find(PROPERTIES_CLOSE)
            .unwrap()
            .supports_action(accesskit::Action::Click)
    );

    // Archive browser with safe and unsafe entries.
    state.properties = None;
    state.archive_browser = Some(ArchiveUi {
        path: tmp.path().join("test.zip"),
        request_id: 11,
        destination: tmp.path().to_path_buf(),
        kind: Some(ArchiveKind::Zip),
        entries: vec![
            ArchiveEntry {
                index: 0,
                name: b"folder/a.txt".to_vec(),
                kind: ArchiveEntryKind::File,
                size: 5,
                compressed_size: Some(5),
                mode: 0o644,
                mtime: None,
                link_target: None,
                unsafe_reason: None,
            },
            ArchiveEntry {
                index: 1,
                name: b"../escape".to_vec(),
                kind: ArchiveEntryKind::File,
                size: 3,
                compressed_size: Some(3),
                mode: 0o644,
                mtime: None,
                link_target: None,
                unsafe_reason: Some("archive path traversal component is rejected".into()),
            },
        ],
        selected: HashSet::from([0usize]),
        cursor: 0,
        scroll: 0,
        button_focus: None,
        loading: false,
        error: None,
    });
    state.bump_ui_revision();
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let archive = frame.layout.archive.as_ref().expect("archive layout");
    assert_eq!(archive.items.len(), 2);
    for (index, rect) in &archive.items {
        assert!(contains(&frame, *rect, &state, Target::ArchiveItem(*index)));
    }
    assert!(contains(
        &frame,
        archive.buttons[0],
        &state,
        Target::ArchiveButton(0)
    ));
    assert!(contains(
        &frame,
        archive.buttons[1],
        &state,
        Target::ArchiveButton(1)
    ));
    assert!(contains(
        &frame,
        archive.close,
        &state,
        Target::ArchiveClose
    ));
    let update = build_tree_update(&state, &frame.layout);
    let find = |id| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
    let dialog = find(ARCHIVE_DIALOG).expect("archive dialog");
    assert_eq!(dialog.role(), accesskit::Role::Dialog);
    let unsafe_item = find(archive_item_node(&state, 1)).expect("unsafe archive item");
    assert!(
        unsafe_item
            .description()
            .unwrap_or("")
            .contains("Unsafe archive entry")
    );
    assert_eq!(
        resolve_archive_action(&state, archive_item_node(&state, 0)),
        Some(0)
    );
    assert!(
        find(ARCHIVE_CLOSE)
            .unwrap()
            .supports_action(accesskit::Action::Click)
    );
    // Stale archive node rejected after the archive changes.
    let old_archive_node = archive_item_node(&state, 0);
    state.archive_browser.as_mut().unwrap().request_id = 12;
    state.bump_ui_revision();
    assert_eq!(resolve_archive_action(&state, old_archive_node), None);

    // Narrow window keeps modal panels on-screen.
    state.archive_browser = None;
    state.open_with = Some(OpenWithUi {
        path: doc,
        request_id: 13,
        mime: Some("text/plain".into()),
        apps,
        selected: 0,
        loading: false,
        error: None,
    });
    let frame = build_frame(&state, &mut text, (560.0, 600.0));
    let layout = frame.layout.open_with.as_ref().unwrap();
    assert!(layout.rect.x >= 0.0 && layout.rect.right() <= 560.0);
    assert!(layout.rect.bottom() <= 600.0);
    let _ = DeviceActionKind::Eject;
}
