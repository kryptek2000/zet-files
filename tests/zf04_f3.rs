//! ZF-04-F3 regression tests: inactive Commander pane render invalidation,
//! frame presentation bookkeeping and automatic reveal of transferred targets
//! after a refresh scan completes.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use zet_files::app::FrameState;
use zet_files::fs::places::{Place, PlaceId};
use zet_files::fs::scan::{ScanMessage, ScanOutcome};
use zet_files::fs::{Entry, EntryKind, EntryMeta};
use zet_files::state::{AppState, DirState, PaneSide, PaneState, ViewMode, trash_view_path};
use zet_files::text::TextEngine;
use zet_files::theme::{Palette, Theme, ThemeOrigin};
use zet_files::ui::{build_frame, commander_inactive_viewport};

fn theme() -> Theme {
    Theme {
        palette: Palette::signature_dark(),
        origin: ThemeOrigin::Fallback {
            reason: "test".into(),
        },
    }
}

fn entry(name: &str) -> Entry {
    Entry {
        name: OsString::from(name),
        kind: EntryKind::File,
        meta: Some(EntryMeta {
            len: 12,
            modified: None,
            mode: 0o644,
        }),
        kind_label: "Text document",
        link_target: None,
    }
}

fn loaded_dir(path: PathBuf, generation: u64, names: &[String]) -> DirState {
    let mut dir = DirState::new(path);
    dir.generation = generation;
    dir.append_entries(names.iter().map(|name| entry(name)).collect());
    dir.complete(ScanOutcome {
        fatal: None,
        partial: None,
        order: None,
    });
    dir
}

fn make_state(home: &Path, active: PathBuf, inactive: PathBuf) -> AppState {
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
    let mut state = AppState::new(home.to_path_buf(), places, theme(), active.clone());
    state.viewport = (1280.0, 800.0);
    let active_names = vec!["keep.txt".to_string(), "zzz-new.txt".to_string()];
    state.dir = loaded_dir(active, 10, &active_names);
    state.dir.select_single(Some(0));
    state.back = vec![home.to_path_buf()];
    state.forward = vec![home.join("forward")];
    state.view = ViewMode::List;

    let mut dest_names: Vec<String> = (1..=30).map(|i| format!("a-{i:02}.txt")).collect();
    dest_names.push("zzz-new.txt".to_string());
    let mut inactive_dir = loaded_dir(inactive, 20, &dest_names);
    inactive_dir.select_single(Some(0));
    state.commander.enabled = true;
    state.commander.initialized = true;
    state.commander.active = PaneSide::Left;
    state.commander.ratio = 0.5;
    state.commander.inactive = PaneState {
        dir: inactive_dir,
        back: vec![home.join("right-back")],
        forward: vec![home.join("right-forward")],
        view: ViewMode::List,
        show_hidden: true,
        search_query: "keep".into(),
        search: Default::default(),
    };
    state
}

fn inactive_rect(frame: &zet_files::ui::Frame, state: &AppState) -> zet_files::scene::Rect {
    let side = state.active_pane_side().other();
    frame
        .layout
        .commander_panes
        .iter()
        .find(|(candidate, _)| *candidate == side)
        .map(|(_, rect)| *rect)
        .expect("inactive Commander pane rect")
}

fn inactive_refresh_with_target(state: &mut AppState, target: &str, entries: Vec<String>) {
    let (generation, _, _) = state.begin_inactive_refresh().expect("inactive refresh");
    state.commander.inactive.dir.pending_select = Some(OsString::from(target));
    let update = state.apply_inactive_scan_message(ScanMessage::DirMeta {
        generation,
        meta: None,
    });
    assert!(update.applied && update.invalidate_frame);
    let update = state.apply_inactive_scan_message(ScanMessage::Batch {
        generation,
        entries: entries.iter().map(|name| entry(name)).collect(),
    });
    assert!(update.applied && update.invalidate_frame);
    let update = state.apply_inactive_scan_message(ScanMessage::Complete {
        generation,
        outcome: ScanOutcome {
            fatal: None,
            partial: None,
            order: Some((0..entries.len() as u32).collect()),
        },
    });
    assert!(update.applied && update.invalidate_frame);
    assert_eq!(update.reveal_name.as_deref(), Some(OsStr::new(target)));
}

#[test]
fn inactive_scan_invalidates_frame_and_reveals_offscreen_target_without_touching_active_state() {
    let home = PathBuf::from("/tmp/zf04-f3-home");
    let active = home.join("left");
    let inactive = home.join("destination");
    let mut state = make_state(&home, active.clone(), inactive.clone());
    let active_before = (
        state.dir.path.clone(),
        state.dir.scroll_row,
        state.dir.primary.clone(),
        state.dir.selection.clone(),
        state.back.clone(),
        state.forward.clone(),
        state.view,
    );

    let mut entries: Vec<String> = (1..=30).map(|i| format!("a-{i:02}.txt")).collect();
    entries.push("zzz-new.txt".to_string());
    inactive_refresh_with_target(&mut state, "zzz-new.txt", entries.clone());

    // State updated and target is selected, but the destination pane is still
    // scrolled to the top: the transferred file is not visible yet.
    assert_eq!(
        state.commander.inactive.dir.primary.as_deref(),
        Some(OsStr::new("zzz-new.txt"))
    );
    assert_eq!(state.commander.inactive.dir.scroll_row, 0);
    assert_eq!(
        state
            .commander
            .inactive
            .dir
            .visible_pos_of_name(OsStr::new("zzz-new.txt")),
        Some(30)
    );

    let mut text = TextEngine::new();
    let frame = build_frame(&state, &mut text, state.viewport);
    let rect = inactive_rect(&frame, &state);
    let (cols, rows) = commander_inactive_viewport(rect, state.commander.inactive.view);
    assert_eq!(cols, 1);
    assert!((2..20).contains(&rows), "test viewport rows={rows}");
    let visible_positions: Vec<usize> = frame
        .layout
        .commander_inactive_items
        .iter()
        .map(|(pos, _)| *pos)
        .collect();
    assert!(!visible_positions.contains(&30), "target starts off-screen");

    // The scan update explicitly invalidates the frame. FrameState consumes
    // that invalidation through rebuild and records a successful presentation.
    let mut frames = FrameState::default();
    frames.mark_dirty();
    assert!(frames.is_dirty());
    assert_eq!(frames.builds(), 0);
    frames.begin_build();
    assert!(!frames.is_dirty());
    assert_eq!(frames.builds(), 1);
    assert!(frames.has_unpresented_build());
    frames.mark_presented();
    assert_eq!(frames.presentations(), 1);
    assert!(!frames.has_unpresented_build());

    // Reveal the operation target in the destination pane using the same
    // viewport geometry as rendering. The rebuilt frame includes it.
    assert!(state.reveal_inactive_target(OsStr::new("zzz-new.txt"), cols, rows));
    let expected_scroll = 31usize.saturating_sub(rows);
    assert_eq!(state.commander.inactive.dir.scroll_row, expected_scroll);
    let frame = build_frame(&state, &mut text, state.viewport);
    assert!(
        frame
            .layout
            .commander_inactive_items
            .iter()
            .any(|(pos, item_rect)| *pos == 30
                && rect.contains(item_rect.center_x(), item_rect.center_y())),
        "revealed target row is part of the rendered inactive pane"
    );
    assert_eq!(frame.layout.commander_inactive_items.len(), rows);

    // Active pane path, selection, scroll, history and view are untouched.
    assert_eq!(
        (
            state.dir.path.clone(),
            state.dir.scroll_row,
            state.dir.primary.clone(),
            state.dir.selection.clone(),
            state.back.clone(),
            state.forward.clone(),
            state.view,
        ),
        active_before
    );
    // Inactive navigation/view/search/history remain preserved.
    assert_eq!(state.commander.inactive.view, ViewMode::List);
    assert_eq!(state.commander.inactive.back, vec![home.join("right-back")]);
    assert_eq!(
        state.commander.inactive.forward,
        vec![home.join("right-forward")]
    );
    assert_eq!(state.commander.inactive.search_query, "keep");
    assert!(state.commander.inactive.show_hidden);

    // Target already visible: no further scroll change.
    let scroll = state.commander.inactive.dir.scroll_row;
    assert!(!state.reveal_inactive_target(OsStr::new("zzz-new.txt"), cols, rows));
    assert_eq!(state.commander.inactive.dir.scroll_row, scroll);
}

#[test]
fn inactive_scan_rejects_stale_generations_and_grid_reveal_matches_rendering() {
    let home = PathBuf::from("/tmp/zf04-f3-stale");
    let active = home.join("left");
    let inactive = home.join("destination");
    let mut state = make_state(&home, active, inactive);
    let old_generation = state.commander.inactive.dir.generation;
    state.commander.inactive.view = ViewMode::Grid;

    // A newer refresh makes the prior generation stale.
    let (generation, _, _) = state.begin_inactive_refresh().unwrap();
    state.commander.inactive.dir.pending_select = Some(OsString::from("zzz-new.txt"));

    // Messages for the stale generation are rejected and do not invalidate.
    let stale = state.apply_inactive_scan_message(ScanMessage::Complete {
        generation: old_generation,
        outcome: ScanOutcome {
            fatal: None,
            partial: None,
            order: None,
        },
    });
    assert!(!stale.applied);
    assert!(!stale.invalidate_frame);
    assert!(stale.reveal_name.is_none());
    assert!(
        !state
            .apply_inactive_scan_message(ScanMessage::Batch {
                generation: old_generation,
                entries: vec![entry("stale.txt")],
            })
            .applied
    );
    let entries: Vec<String> = (1..=30).map(|i| format!("a-{i:02}.txt")).collect();
    let mut all = entries.clone();
    all.push("zzz-new.txt".into());
    let update = state.apply_inactive_scan_message(ScanMessage::Batch {
        generation,
        entries: all.iter().map(|name| entry(name)).collect(),
    });
    assert!(update.applied && update.invalidate_frame);
    let update = state.apply_inactive_scan_message(ScanMessage::Complete {
        generation,
        outcome: ScanOutcome {
            fatal: None,
            partial: None,
            order: Some((0..all.len() as u32).collect()),
        },
    });
    assert_eq!(
        update.reveal_name.as_deref(),
        Some(OsStr::new("zzz-new.txt"))
    );

    let mut text = TextEngine::new();
    let frame = build_frame(&state, &mut text, state.viewport);
    let rect = inactive_rect(&frame, &state);
    let (cols, rows) = commander_inactive_viewport(rect, ViewMode::Grid);
    assert!((2..=5).contains(&cols), "grid cols={cols}");
    assert!(rows >= 1);
    assert_eq!(state.commander.inactive.dir.scroll_row, 0);
    assert!(state.reveal_inactive_target(OsStr::new("zzz-new.txt"), cols, rows));
    let target_row = 30 / cols;
    let scroll = state.commander.inactive.dir.scroll_row;
    assert!(
        (scroll..scroll + rows).contains(&target_row),
        "target row {target_row} visible in {scroll}..{}",
        scroll + rows
    );
    let frame = build_frame(&state, &mut text, state.viewport);
    assert!(
        frame
            .layout
            .commander_inactive_items
            .iter()
            .any(|(pos, _)| *pos == 30)
    );
    // Active pane view remains its own mode and unchanged by inactive grid reveal.
    assert_eq!(state.view, ViewMode::List);
    assert_eq!(state.dir.scroll_row, 0);
}

#[test]
fn frame_state_retries_unpresented_frames_and_counts_presented_frames() {
    let mut frames = FrameState::new_dirty();
    assert!(frames.is_dirty());
    assert_eq!(frames.builds(), 0);
    assert_eq!(frames.presentations(), 0);

    frames.begin_build();
    assert!(!frames.is_dirty());
    assert_eq!((frames.builds(), frames.presentations()), (1, 0));
    assert!(frames.has_unpresented_build());

    // Surface timeout / occlusion skipped presentation: frame must stay dirty
    // for the next draw instead of being silently lost.
    frames.retry_after_missed_present();
    assert!(frames.is_dirty());
    assert!(frames.has_unpresented_build());

    frames.begin_build();
    assert!(!frames.is_dirty());
    assert_eq!((frames.builds(), frames.presentations()), (2, 0));
    frames.mark_presented();
    assert_eq!((frames.builds(), frames.presentations()), (2, 1));
    assert!(!frames.has_unpresented_build());

    // Reconfigured surface also retries and preserves pending invalidation.
    frames.mark_dirty();
    frames.begin_build();
    frames.retry_after_missed_present();
    assert!(frames.is_dirty());
    frames.begin_build();
    frames.mark_presented();
    assert!(!frames.is_dirty());
    assert_eq!((frames.builds(), frames.presentations()), (4, 2));
    assert!(!frames.has_unpresented_build());

    // Repeated redraw requests coalesce while already dirty.
    frames.mark_dirty();
    frames.mark_dirty();
    frames.begin_build();
    frames.mark_presented();
    assert!(!frames.is_dirty());
    assert!(!frames.has_unpresented_build());
    assert_eq!((frames.builds(), frames.presentations()), (5, 3));
}
