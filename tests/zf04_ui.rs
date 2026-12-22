//! ZF-04 native UI scene/layout/accessibility fixtures (headless).

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use accesskit::Role;
use zet_files::fs::places::{Place, PlaceId};
use zet_files::fs::scan::ScanOutcome;
use zet_files::fs::{Entry, EntryKind, EntryMeta};
use zet_files::navigator::{NavigatorMatch, NavigatorMode, NavigatorResult};
use zet_files::platform::a11y::{
    COMMANDER_COPY_OTHER, COMMANDER_DIVIDER, COMMANDER_GROUP, COMMANDER_LEFT, COMMANDER_MOVE_OTHER,
    COMMANDER_RIGHT, LENS_CLOSE, LENS_PAGE_NEXT, LENS_PAGE_PREV, LENS_PANEL, LENS_ZOOM_IN,
    LENS_ZOOM_OUT, NAVIGATOR_FIELD, NAVIGATOR_HIDDEN, NAVIGATOR_MODE, NAVIGATOR_PANEL,
    PALETTE_FIELD, PALETTE_PANEL, build_tree_update, inactive_item_node, navigator_item_node,
    palette_item_node, resolve_inactive_action, resolve_navigator_action, resolve_palette_action,
};
use zet_files::preview::{
    MdBlock, MdBlockKind, MediaKind, MediaMetadata, PreviewData, PreviewImage, SyntaxClass,
    SyntaxLine, SyntaxSpan,
};
use zet_files::scene::{ImageTexture, Rect};
use zet_files::state::{
    AppState, DirState, LensState, NavigatorUi, PaletteUi, PaneSide, PaneState, Target, ViewMode,
    trash_view_path,
};
use zet_files::text::TextEngine;
use zet_files::theme::{Palette, Theme, ThemeOrigin};
use zet_files::ui::{Frame, build_frame, commander_transfer_labels, hit_test};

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
            len: 32,
            modified: None,
            mode: 0o644,
        }),
        kind_label: "File",
        link_target: None,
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
        entry("alpha.txt", EntryKind::File),
        entry("beta.png", EntryKind::File),
        entry("docs", EntryKind::Directory),
        entry("gamma.rs", EntryKind::File),
    ]);
    dir.complete(ScanOutcome {
        fatal: None,
        partial: None,
        order: None,
    });
    dir.select_single(Some(0));
    state.dir = dir;
    state
}

fn contains(frame: &Frame, rect: Rect, state: &AppState, target: Target) -> bool {
    hit_test(&frame.layout, state, rect.center_x(), rect.center_y()) == Some(target)
}

fn enable_commander(state: &mut AppState) {
    state.commander.enabled = true;
    state.commander.initialized = true;
    state.commander.active = PaneSide::Left;
    state.commander.ratio = 0.5;
    let mut right = DirState::new(PathBuf::from("/home/tester/Downloads"));
    right.generation = 2;
    right.append_entries(vec![
        entry("child.txt", EntryKind::File),
        entry("folder", EntryKind::Directory),
    ]);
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
}

#[test]
fn commander_layout_is_independent_focusable_resizable_and_responsive() {
    let mut state = test_state();
    state.dir.select_single(Some(0));
    enable_commander(&mut state);
    let mut text = TextEngine::new();
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let l = &frame.layout;
    assert_eq!(l.commander_panes.len(), 2);
    let (_, left) = l.commander_panes[0];
    let (_, right) = l.commander_panes[1];
    assert_eq!(l.commander_panes[0].0, PaneSide::Left);
    assert_eq!(l.commander_panes[1].0, PaneSide::Right);
    assert_eq!(
        commander_transfer_labels(PaneSide::Left),
        ("Copy →", "Move →")
    );
    assert_eq!(
        commander_transfer_labels(PaneSide::Right),
        ("← Copy", "← Move")
    );
    assert!(left.right() < right.x, "panes separated by divider gap");
    assert!(left.y >= l.topbar.bottom() && left.bottom() <= l.status.y);
    assert!(right.right() <= l.content.right() + 0.01);
    let divider = l.commander_divider.expect("divider hit area");
    assert!(divider.x < right.x && divider.right() > left.right());
    assert_eq!(
        hit_test(l, &state, divider.center_x(), divider.center_y()),
        Some(Target::CommanderDivider)
    );
    let copy = l.commander_copy_other.expect("copy-other control");
    let move_rect = l.commander_move_other.expect("move-other control");
    assert!(copy.right() < move_rect.x);
    assert!(left.contains(copy.center_x(), copy.center_y()));
    assert!(contains(&frame, copy, &state, Target::CommanderCopyOther));
    assert!(contains(
        &frame,
        move_rect,
        &state,
        Target::CommanderMoveOther
    ));
    // Active pane items use the standard item target; inactive pane items are
    // explicitly addressable and clicking focuses that pane.
    let active_item = l.item_rect(&state, 0).expect("active item");
    assert_eq!(
        hit_test(l, &state, active_item.center_x(), active_item.center_y()),
        Some(Target::Item(0))
    );
    assert_eq!(l.commander_inactive_items.len(), 2);
    let (pos, inactive_item) = l.commander_inactive_items[0];
    assert_eq!(pos, 0);
    assert_eq!(
        hit_test(
            l,
            &state,
            inactive_item.center_x(),
            inactive_item.center_y()
        ),
        Some(Target::InactiveItem(0))
    );
    // Clicking the inactive header focuses the pane without selecting.
    assert_eq!(
        hit_test(l, &state, right.center_x(), right.y + 14.0),
        Some(Target::PaneFocus(PaneSide::Right))
    );

    // Switching active side changes which pane owns item targets while both
    // panes remain visible.
    state.commander.active = PaneSide::Right;
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let l = &frame.layout;
    assert_eq!(l.commander_panes.len(), 2);
    assert!(l.commander_copy_other.is_some());

    // Ratio changes recalculate pane geometry.
    state.commander.active = PaneSide::Left;
    state.commander.ratio = 0.65;
    let wider = build_frame(&state, &mut text, (1440.0, 900.0));
    let (_, left_wide) = wider.layout.commander_panes[0];
    assert!(left_wide.w > left.w + 50.0);

    // Narrow minimum window: both panes and controls stay inside usable bounds.
    let narrow = build_frame(&state, &mut text, (560.0, 600.0));
    let l = &narrow.layout;
    assert_eq!(l.commander_panes.len(), 2);
    let (_, left) = l.commander_panes[0];
    let (_, right) = l.commander_panes[1];
    assert!(left.w >= 140.0, "left pane width {}", left.w);
    assert!(right.w >= 140.0, "right pane width {}", right.w);
    assert!(left.x >= 0.0 && right.right() <= 560.01);
    for r in [left, right] {
        assert!(r.y >= 0.0 && r.bottom() <= 600.01);
    }
    if let Some(copy) = l.commander_copy_other {
        assert!(copy.x >= 0.0 && copy.right() <= 560.01);
    }
    if let Some(move_rect) = l.commander_move_other {
        assert!(move_rect.x >= 0.0 && move_rect.right() <= 560.01);
    }
    let divider = l.commander_divider.expect("narrow divider");
    assert_eq!(
        hit_test(l, &state, divider.center_x(), divider.center_y()),
        Some(Target::CommanderDivider)
    );
}

fn sample_image() -> PreviewImage {
    PreviewImage {
        texture: Arc::new(ImageTexture::new(8, 6, vec![128; 8 * 6 * 4])),
    }
}

#[test]
fn lens_panel_renders_all_preview_kinds_in_wide_and_narrow_layouts() {
    let mut text = TextEngine::new();
    let samples = vec![
        PreviewData::Text {
            language: "Rust".into(),
            lines: vec![
                SyntaxLine {
                    number: 1,
                    spans: vec![
                        SyntaxSpan {
                            text: "fn".into(),
                            class: SyntaxClass::Keyword,
                        },
                        SyntaxSpan {
                            text: " main() {}".into(),
                            class: SyntaxClass::Plain,
                        },
                    ],
                },
                SyntaxLine {
                    number: 2,
                    spans: vec![SyntaxSpan {
                        text: "    let x = 1;".into(),
                        class: SyntaxClass::Plain,
                    }],
                },
            ],
            truncated: false,
            bytes: 24,
        },
        PreviewData::Markdown {
            blocks: vec![
                MdBlock {
                    kind: MdBlockKind::Heading,
                    level: Some(1),
                    spans: vec![SyntaxSpan {
                        text: "Heading".into(),
                        class: SyntaxClass::Plain,
                    }],
                },
                MdBlock {
                    kind: MdBlockKind::Paragraph,
                    level: None,
                    spans: vec![SyntaxSpan {
                        text: "Safe **native** rendering".into(),
                        class: SyntaxClass::Plain,
                    }],
                },
                MdBlock {
                    kind: MdBlockKind::Code,
                    level: Some(1),
                    spans: vec![SyntaxSpan {
                        text: "fn x() {}".into(),
                        class: SyntaxClass::Code,
                    }],
                },
            ],
            truncated: false,
            bytes: 64,
        },
        PreviewData::Image {
            format: "PNG".into(),
            width: 8,
            height: 6,
            image: sample_image(),
        },
        PreviewData::Pdf {
            page: 2,
            page_count: 3,
            image: Some(sample_image()),
            width: Some(8),
            height: Some(6),
            note: None,
        },
        PreviewData::Media {
            kind: MediaKind::Audio,
            metadata: MediaMetadata {
                format: "wav".into(),
                duration_ms: Some(1200),
                bit_rate: Some(128000),
                width: None,
                height: None,
                audio_codec: Some("pcm_s16le".into()),
                video_codec: None,
            },
            poster: None,
            waveform: (0..64).map(|i| (i * 4) as u8).collect(),
            note: Some("isolated decoder".into()),
        },
        PreviewData::Unsupported {
            reason: "Binary or unsupported file type".into(),
            size: Some(42),
        },
    ];
    for data in samples {
        let mut state = test_state();
        state.lens = LensState {
            open: true,
            path: Some(PathBuf::from("/home/tester/Projects/zet-files/sample")),
            request_id: 3,
            page: 2,
            loading: false,
            data: Some(data.clone()),
            error: None,
            zoom: 1.25,
            scroll: 0,
            stale_results: 0,
        };
        for (w, h) in [(1440.0, 900.0), (560.0, 600.0)] {
            let frame = build_frame(&state, &mut text, (w, h));
            let lens = frame.layout.lens.as_ref().expect("lens layout");
            assert!(
                lens.rect.x >= 0.0 && lens.rect.right() <= w + 0.01,
                "{lens:?}"
            );
            assert!(
                lens.rect.y >= 0.0 && lens.rect.bottom() <= h + 0.01,
                "{lens:?}"
            );
            assert!(lens.content.w > 20.0 && lens.content.h > 20.0);
            assert_eq!(
                hit_test(
                    &frame.layout,
                    &state,
                    lens.close.center_x(),
                    lens.close.center_y()
                ),
                Some(Target::LensClose)
            );
            if matches!(data, PreviewData::Image { .. } | PreviewData::Pdf { .. }) {
                assert_eq!(
                    hit_test(
                        &frame.layout,
                        &state,
                        lens.zoom_in.unwrap().center_x(),
                        lens.zoom_in.unwrap().center_y()
                    ),
                    Some(Target::LensZoomIn)
                );
                assert_eq!(
                    hit_test(
                        &frame.layout,
                        &state,
                        lens.zoom_out.unwrap().center_x(),
                        lens.zoom_out.unwrap().center_y()
                    ),
                    Some(Target::LensZoomOut)
                );
            }
            if matches!(data, PreviewData::Pdf { .. }) {
                assert_eq!(
                    hit_test(
                        &frame.layout,
                        &state,
                        lens.page_prev.unwrap().center_x(),
                        lens.page_prev.unwrap().center_y()
                    ),
                    Some(Target::LensPagePrev)
                );
                assert_eq!(
                    hit_test(
                        &frame.layout,
                        &state,
                        lens.page_next.unwrap().center_x(),
                        lens.page_next.unwrap().center_y()
                    ),
                    Some(Target::LensPageNext)
                );
                // PDF was docked wide, overlay narrow; both still expose controls.
                assert!(
                    frame.layout.inspector.is_none(),
                    "lens replaces inspector dock"
                );
            }
            if matches!(data, PreviewData::Image { .. } | PreviewData::Pdf { .. }) {
                let has_image = frame
                    .scene
                    .layers
                    .iter()
                    .any(|layer| !layer.images.is_empty());
                assert!(
                    has_image,
                    "image/pdf preview must submit an image primitive"
                );
            }
            if matches!(data, PreviewData::Text { .. }) {
                let has_text = frame.scene.layers.iter().any(|l| !l.texts.is_empty());
                assert!(has_text);
            }
        }
    }
}

#[test]
fn navigator_and_palette_overlays_fit_and_are_hit_testable() {
    let mut state = test_state();
    let mut text = TextEngine::new();
    let mut nav = NavigatorUi::new(
        PathBuf::from("/home/tester/Projects/zet-files"),
        false,
        NavigatorMode::Content,
    );
    nav.query = "needle".into();
    nav.request_id = 2;
    nav.done = true;
    nav.loading = false;
    nav.scanned_entries = 120;
    nav.scanned_bytes = 4096;
    nav.results = vec![
        NavigatorResult {
            path: PathBuf::from("/home/tester/Projects/zet-files/alpha.txt"),
            name: OsString::from("alpha.txt"),
            is_dir: false,
            match_kind: NavigatorMatch::Name,
            line: None,
            snippet: None,
            score: 100,
        },
        NavigatorResult {
            path: PathBuf::from("/home/tester/Projects/zet-files/gamma.rs"),
            name: OsString::from("gamma.rs"),
            is_dir: false,
            match_kind: NavigatorMatch::Content,
            line: Some(12),
            snippet: Some("let needle = 1;".into()),
            score: 200,
        },
    ];
    state.navigator = Some(nav);
    for (w, h) in [(1440.0, 900.0), (560.0, 600.0)] {
        let frame = build_frame(&state, &mut text, (w, h));
        let l = frame.layout.navigator.as_ref().expect("navigator layout");
        assert!(l.rect.x >= 0.0 && l.rect.right() <= w + 0.01, "{l:?}");
        assert!(l.rect.y >= 0.0 && l.rect.bottom() <= h + 0.01, "{l:?}");
        assert!(l.field.w > 80.0 && l.root_field.w > 40.0);
        assert!(l.mode_toggle.w >= 60.0 && l.hidden_toggle.w >= 40.0);
        assert_eq!(
            hit_test(
                &frame.layout,
                &state,
                l.field.center_x(),
                l.field.center_y()
            ),
            Some(Target::NavigatorField)
        );
        assert_eq!(
            hit_test(
                &frame.layout,
                &state,
                l.root_field.center_x(),
                l.root_field.center_y()
            ),
            Some(Target::NavigatorRootField)
        );
        assert_eq!(
            hit_test(
                &frame.layout,
                &state,
                l.mode_toggle.center_x(),
                l.mode_toggle.center_y()
            ),
            Some(Target::NavigatorModeToggle)
        );
        assert_eq!(
            hit_test(
                &frame.layout,
                &state,
                l.hidden_toggle.center_x(),
                l.hidden_toggle.center_y()
            ),
            Some(Target::NavigatorHiddenToggle)
        );
        assert_eq!(l.items.len(), 2);
        let (idx, item) = l.items[0];
        assert_eq!(
            hit_test(&frame.layout, &state, item.center_x(), item.center_y()),
            Some(Target::NavigatorItem(idx))
        );
        // Clicking outside closes the modal.
        assert_eq!(
            hit_test(&frame.layout, &state, l.rect.x - 4.0, l.rect.center_y()),
            Some(Target::NavigatorClose)
        );
    }

    state.navigator = None;
    state.palette = Some(PaletteUi {
        query: "commander".into(),
        selected: 0,
    });
    for (w, h) in [(1440.0, 900.0), (560.0, 600.0)] {
        let frame = build_frame(&state, &mut text, (w, h));
        let l = frame.layout.palette.as_ref().expect("palette layout");
        assert!(l.rect.x >= 0.0 && l.rect.right() <= w + 0.01, "{l:?}");
        assert!(l.rect.y >= 0.0 && l.rect.bottom() <= h + 0.01, "{l:?}");
        assert!(!l.items.is_empty());
        assert_eq!(
            hit_test(
                &frame.layout,
                &state,
                l.field.center_x(),
                l.field.center_y()
            ),
            Some(Target::PaletteField)
        );
        let (idx, item) = l.items[0];
        assert_eq!(
            hit_test(&frame.layout, &state, item.center_x(), item.center_y()),
            Some(Target::PaletteItem(idx))
        );
        assert_eq!(
            hit_test(&frame.layout, &state, l.rect.x - 4.0, l.rect.center_y()),
            Some(Target::PaletteClose)
        );
        let texts = frame
            .scene
            .layers
            .iter()
            .flat_map(|layer| layer.texts.iter())
            .count();
        assert!(texts > 4);
    }
}

#[test]
fn grid_renders_loaded_thumbnails_and_falls_back_when_missing() {
    let mut state = test_state();
    state.view = ViewMode::Grid;
    state.dir.select_single(Some(0));
    let mut text = TextEngine::new();
    let without = build_frame(&state, &mut text, (1440.0, 900.0));
    assert!(
        without
            .scene
            .layers
            .iter()
            .all(|layer| layer.images.is_empty()),
        "no thumbnail texture -> fallback icons only"
    );
    let thumb_path = state.dir.path.join("beta.png");
    let tex = Arc::new(ImageTexture::new(8, 8, vec![200; 8 * 8 * 4]));
    state.thumbnails.insert(thumb_path, tex);
    let with = build_frame(&state, &mut text, (1440.0, 900.0));
    let image_count: usize = with
        .scene
        .layers
        .iter()
        .map(|layer| layer.images.len())
        .sum();
    assert_eq!(
        image_count, 1,
        "loaded thumbnail renders as image primitive"
    );
    let image = with
        .scene
        .layers
        .iter()
        .flat_map(|layer| layer.images.iter())
        .next()
        .unwrap();
    assert!(image.rect.w > 10.0 && image.rect.h > 10.0);
    // Thumbnail image rect stays within the content/grid bounds.
    assert!(image.rect.x >= with.layout.content.x);
    assert!(image.rect.right() <= with.layout.content.right() + 0.01);
    // Narrow grid keeps thumbnail inside the viewport too.
    let narrow = build_frame(&state, &mut text, (560.0, 600.0));
    for image in narrow.scene.layers.iter().flat_map(|l| l.images.iter()) {
        assert!(image.rect.x >= 0.0 && image.rect.right() <= 560.01);
        assert!(image.rect.y >= 0.0 && image.rect.bottom() <= 600.01);
    }
}

#[test]
fn commander_lens_navigator_palette_expose_accessible_nodes_and_stale_tokens() {
    let mut state = test_state();
    enable_commander(&mut state);
    state.dir.select_single(Some(0));
    state.lens = LensState {
        open: true,
        path: Some(PathBuf::from("/home/tester/Projects/zet-files/sample.pdf")),
        request_id: 4,
        page: 1,
        loading: false,
        data: Some(PreviewData::Pdf {
            page: 1,
            page_count: 2,
            image: Some(sample_image()),
            width: Some(8),
            height: Some(6),
            note: None,
        }),
        error: None,
        zoom: 1.0,
        scroll: 0,
        stale_results: 0,
    };
    let mut text = TextEngine::new();
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let update = build_tree_update(&state, &frame.layout);
    let find = |id| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
    let group = find(COMMANDER_GROUP).expect("commander group");
    assert_eq!(group.role(), Role::Group);
    assert!(group.label().unwrap_or("").contains("Left pane active"));
    let left = find(COMMANDER_LEFT).expect("left pane control");
    assert!(left.label().unwrap_or("").contains("active"));
    assert_eq!(left.is_selected(), Some(true));
    let right = find(COMMANDER_RIGHT).expect("right pane control");
    assert!(right.label().unwrap_or("").contains("Right pane"));
    assert!(
        !right.is_disabled(),
        "inactive pane can be focused via a11y"
    );
    let divider = find(COMMANDER_DIVIDER).expect("divider slider");
    assert_eq!(divider.role(), Role::Slider);
    assert!(divider.label().unwrap_or("").contains("Commander divider"));
    let copy = find(COMMANDER_COPY_OTHER).expect("copy other button");
    assert_eq!(copy.role(), Role::Button);
    assert!(!copy.is_disabled());
    let move_node = find(COMMANDER_MOVE_OTHER).expect("move other button");
    assert_eq!(move_node.role(), Role::Button);
    assert_eq!(copy.label().unwrap_or(""), "Copy selection to right pane");
    assert_eq!(
        move_node.label().unwrap_or(""),
        "Move selection to right pane"
    );

    // When the right pane is active the transfer controls point to the left
    // pane (direction and accessible label both flip).
    state.commander.active = PaneSide::Right;
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let update = build_tree_update(&state, &frame.layout);
    let find_right = |id| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
    assert_eq!(
        find_right(COMMANDER_COPY_OTHER)
            .unwrap()
            .label()
            .unwrap_or(""),
        "Copy selection to left pane"
    );
    assert_eq!(
        find_right(COMMANDER_MOVE_OTHER)
            .unwrap()
            .label()
            .unwrap_or(""),
        "Move selection to left pane"
    );
    state.commander.active = PaneSide::Left;
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let update = build_tree_update(&state, &frame.layout);
    let find = |id| update.nodes.iter().find(|(n, _)| *n == id).map(|(_, n)| n);
    let group = find(COMMANDER_GROUP).expect("commander group");
    assert_eq!(group.role(), Role::Group);
    let copy = find(COMMANDER_COPY_OTHER).expect("copy other button");
    let move_node = find(COMMANDER_MOVE_OTHER).expect("move other button");
    assert_eq!(copy.label().unwrap_or(""), "Copy selection to right pane");
    assert_eq!(
        move_node.label().unwrap_or(""),
        "Move selection to right pane"
    );

    // Inactive item nodes resolve against the inactive pane token; a content
    // revision change invalidates an older node.
    let inactive_id = inactive_item_node(&state, 0);
    assert_eq!(resolve_inactive_action(&state, inactive_id), Some(0));
    state
        .commander
        .inactive
        .dir
        .append_entries(vec![entry("new.txt", EntryKind::File)]);
    state.commander.inactive.dir.set_show_hidden(true);
    assert_eq!(resolve_inactive_action(&state, inactive_id), None);

    // Lens dialog is read-only with close/zoom/page controls.
    let lens = find(LENS_PANEL).expect("lens dialog");
    assert_eq!(lens.role(), Role::Dialog);
    assert!(lens.description().unwrap_or("").contains("read-only"));
    assert!(lens.description().unwrap_or("").contains("page 1 of 2"));
    for id in [
        LENS_CLOSE,
        LENS_ZOOM_IN,
        LENS_ZOOM_OUT,
        LENS_PAGE_PREV,
        LENS_PAGE_NEXT,
    ] {
        assert!(find(id).is_some(), "missing lens control {id:?}");
    }

    // Navigator overlay owns focus and exposes field/root/mode/hidden/results.
    state.lens.open = false;
    let mut nav = NavigatorUi::new(
        PathBuf::from("/home/tester/Projects/zet-files"),
        false,
        NavigatorMode::Content,
    );
    nav.query = "needle".into();
    nav.request_id = 7;
    nav.done = true;
    nav.results = vec![
        NavigatorResult {
            path: PathBuf::from("/home/tester/Projects/zet-files/alpha.txt"),
            name: OsString::from("alpha.txt"),
            is_dir: false,
            match_kind: NavigatorMatch::Name,
            line: None,
            snippet: None,
            score: 100,
        },
        NavigatorResult {
            path: PathBuf::from("/home/tester/Projects/zet-files/gamma.rs"),
            name: OsString::from("gamma.rs"),
            is_dir: false,
            match_kind: NavigatorMatch::Content,
            line: Some(4),
            snippet: Some("needle".into()),
            score: 200,
        },
    ];
    state.navigator = Some(nav);
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let update = build_tree_update(&state, &frame.layout);
    assert_eq!(update.focus, NAVIGATOR_FIELD);
    let find_in = |update: &accesskit::TreeUpdate, id| {
        update
            .nodes
            .iter()
            .find(|(n, _)| *n == id)
            .map(|(_, n)| n.clone())
    };
    let nav_panel = find_in(&update, NAVIGATOR_PANEL).expect("navigator panel");
    assert_eq!(nav_panel.role(), Role::Dialog);
    assert!(nav_panel.description().unwrap_or("").contains("2 results"));
    let field = find_in(&update, NAVIGATOR_FIELD).expect("navigator field");
    assert_eq!(field.role(), Role::TextInput);
    assert_eq!(field.value(), Some("needle"));
    let mode_node = find_in(&update, NAVIGATOR_MODE).expect("mode toggle");
    assert_eq!(mode_node.role(), Role::Switch);
    let hidden_node = find_in(&update, NAVIGATOR_HIDDEN).expect("hidden toggle");
    assert_eq!(hidden_node.role(), Role::Switch);
    let nav_item = navigator_item_node(&state, 1);
    assert_eq!(resolve_navigator_action(&state, nav_item), Some(1));
    let item_node = find_in(&update, nav_item).expect("navigator result node");
    assert!(item_node.label().unwrap_or("").contains("gamma.rs"));
    assert!(
        item_node
            .description()
            .unwrap_or("")
            .contains("content match line 4")
    );
    // Changing request id invalidates stale navigator item tokens.
    state.navigator.as_mut().unwrap().request_id = 8;
    assert_eq!(resolve_navigator_action(&state, nav_item), None);

    // Palette is modal-focused; items resolve and stale query/rev tokens fail.
    state.navigator = None;
    state.palette = Some(PaletteUi {
        query: "commander".into(),
        selected: 0,
    });
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    let update = build_tree_update(&state, &frame.layout);
    assert_eq!(update.focus, PALETTE_FIELD);
    let panel = update
        .nodes
        .iter()
        .find(|(n, _)| *n == PALETTE_PANEL)
        .map(|(_, n)| n)
        .expect("palette panel");
    assert_eq!(panel.role(), Role::Dialog);
    let palette_id = palette_item_node(&state, 0);
    assert_eq!(resolve_palette_action(&state, palette_id), Some(0));
    let item = update
        .nodes
        .iter()
        .find(|(n, _)| *n == palette_id)
        .map(|(_, n)| n)
        .expect("palette item");
    assert!(item.label().unwrap_or("").contains("Commander"));
    let field = update
        .nodes
        .iter()
        .find(|(n, _)| *n == PALETTE_FIELD)
        .map(|(_, n)| n)
        .expect("palette field");
    assert_eq!(field.value(), Some("commander"));
    // Query change invalidates old palette nodes.
    state.palette.as_mut().unwrap().query = "properties".into();
    assert_eq!(resolve_palette_action(&state, palette_id), None);
}
