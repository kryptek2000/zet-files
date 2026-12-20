//! End-to-end headless fixture tests for the ZF-00B read-only slice:
//! real Unix fixtures -> bounded scan worker -> state -> responsive UI scene.

use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use zet_files::fs::places::{Place, PlaceId, discover_places_in};
use zet_files::fs::scan::{ScanClient, ScanMessage, ScanOutcome};
use zet_files::fs::{EntryKind, ScanErrorKind, SortColumn, SortSpec, display_path};
use zet_files::state::{AppState, DirState, DirStatus, active_place_index};
use zet_files::text::TextEngine;
use zet_files::theme::{Palette, Theme, ThemeOrigin, load_theme_from_dir};
use zet_files::ui::build_frame;

fn drain_until_complete(
    client: &ScanClient,
    generation: u64,
    timeout: Duration,
) -> (Vec<ScanMessage>, ScanOutcome) {
    let deadline = Instant::now() + timeout;
    let mut messages = Vec::new();
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for generation {generation}"
        );
        client.begin_drain();
        let mut any = false;
        while let Some(message) = client.try_recv() {
            any = true;
            let done =
                matches!(&message, ScanMessage::Complete { generation: g, .. } if *g == generation);
            messages.push(message);
            if done {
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
        if !any {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn batches_of(messages: &[ScanMessage], generation: u64) -> Vec<zet_files::fs::Entry> {
    let mut entries = Vec::new();
    for message in messages {
        if let ScanMessage::Batch {
            generation: g,
            entries: batch,
        } = message
            && *g == generation
        {
            entries.extend(batch.iter().cloned());
        }
    }
    entries
}

fn apply_entries_in_arrival_order(
    mut arrival: Vec<zet_files::fs::Entry>,
    outcome: &ScanOutcome,
) -> Vec<zet_files::fs::Entry> {
    if let Some(order) = &outcome.order {
        assert_eq!(order.len(), arrival.len());
        let mut slots: Vec<Option<zet_files::fs::Entry>> = arrival.drain(..).map(Some).collect();
        let mut sorted = Vec::with_capacity(slots.len());
        for index in order {
            sorted.push(
                slots[*index as usize]
                    .take()
                    .expect("order permutation is valid"),
            );
        }
        sorted
    } else {
        arrival
    }
}

fn test_state(dir_path: PathBuf, home: PathBuf) -> AppState {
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
    let theme = Theme {
        palette: Palette::signature_dark(),
        origin: ThemeOrigin::Fallback {
            reason: "fixture".into(),
        },
    };
    AppState::new(home, places, theme, dir_path)
}

#[test]
fn real_fixture_scan_preserves_identity_and_distinguishes_symlinks() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("fixture");
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join("real-dir")).unwrap();
    fs::write(dir.join("real-dir").join("hidden-child.txt"), b"child").unwrap();
    fs::write(dir.join("README.md"), b"# real markdown\n").unwrap();
    let raw_name = OsString::from_vec(b"raw\xff\xfe\nname.txt".to_vec());
    fs::write(dir.join(&raw_name), b"12345").unwrap();
    let unicode_name = "日本語のファイル.md";
    fs::write(dir.join(unicode_name), b"unicode").unwrap();
    let long_name = format!("{}.txt", "long-segment-".repeat(18));
    fs::write(dir.join(&long_name), b"long").unwrap();
    symlink(dir.join("real-dir"), dir.join("link-to-dir")).unwrap();
    symlink("nowhere-at-all", dir.join("dangling")).unwrap();
    symlink(".", dir.join("loop")).unwrap();

    let client = ScanClient::spawn(|| {});
    client.request(1, dir.clone(), SortSpec::default());
    let (messages, outcome) = drain_until_complete(&client, 1, Duration::from_secs(5));
    assert!(outcome.fatal.is_none());
    assert!(outcome.partial.is_none());
    let arrival = batches_of(&messages, 1);
    assert_eq!(arrival.len(), 8, "only direct children are listed");
    let entries = apply_entries_in_arrival_order(arrival, &outcome);

    // Exact raw bytes for the hostile name survive the worker round trip.
    let raw = entries
        .iter()
        .find(|e| e.name.as_encoded_bytes().starts_with(b"raw\xff\xfe"))
        .expect("raw-byte entry");
    assert_eq!(raw.display_name(), "raw\\xff\\xfe\\nname.txt");
    assert_eq!(raw.kind, EntryKind::File);
    assert_eq!(raw.meta.unwrap().len, 5);
    let raw_path = dir.join(&raw.name);
    assert!(
        raw_path.exists(),
        "raw path still resolves on the real filesystem"
    );

    let unicode = entries.iter().find(|e| e.name == unicode_name).unwrap();
    assert_eq!(unicode.display_name(), "日本語のファイル.md");
    let long = entries
        .iter()
        .find(|e| e.name == long_name.as_str())
        .unwrap();
    assert_eq!(long.kind_label, "Text document");

    for link in ["link-to-dir", "dangling", "loop"] {
        let entry = entries.iter().find(|e| e.name == link).unwrap();
        assert_eq!(entry.kind, EntryKind::Symlink, "{link}");
        assert_eq!(entry.kind_label, "Symbolic link");
    }
    // Nothing inside real-dir was pulled in via the symlink.
    assert!(entries.iter().all(|e| e.name != "hidden-child.txt"));
    assert!(
        !entries
            .iter()
            .any(|e| e.name == "loop" && e.kind == EntryKind::Directory)
    );

    let dangling = entries.iter().find(|e| e.name == "dangling").unwrap();
    assert_eq!(
        dangling.link_target.as_deref().and_then(|t| t.to_str()),
        Some("nowhere-at-all")
    );
}

#[test]
fn empty_missing_and_permission_denied_are_distinct_states_and_scenes() {
    let tmp = tempfile::tempdir().unwrap();
    let empty = tmp.path().join("empty");
    fs::create_dir(&empty).unwrap();
    let missing = tmp.path().join("missing");
    let locked = tmp.path().join("locked");
    fs::create_dir(&locked).unwrap();
    let is_root = unsafe { libc::geteuid() } == 0;
    if !is_root {
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    }

    let client = ScanClient::spawn(|| {});
    let mut outcomes = Vec::new();
    for (generation, path) in [(1u64, &empty), (2, &missing)] {
        client.request(generation, path.clone(), SortSpec::default());
        let (messages, outcome) = drain_until_complete(&client, generation, Duration::from_secs(5));
        outcomes.push((messages, outcome));
    }
    if !is_root {
        client.request(3, locked.clone(), SortSpec::default());
        let result = drain_until_complete(&client, 3, Duration::from_secs(5));
        outcomes.push(result);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let mut text = TextEngine::new();
    // Empty: Loaded with zero entries, not an error.
    let (messages, outcome) = &outcomes[0];
    assert!(outcome.fatal.is_none());
    assert!(batches_of(messages, 1).is_empty());
    let mut state = test_state(empty.clone(), tmp.path().to_path_buf());
    state.dir = DirState::new(empty.clone());
    state.dir.generation = 1;
    state.dir.entries = batches_of(messages, 1);
    state.dir.complete(outcome.clone());
    assert_eq!(state.dir.status, DirStatus::Loaded);
    let empty_frame = build_frame(&state, &mut text, (1440.0, 900.0));
    assert!(empty_frame.layout.status_text.contains("Empty folder"));

    // Missing: fatal NotFound.
    let (messages, outcome) = &outcomes[1];
    assert_eq!(
        outcome.fatal.as_ref().unwrap().kind,
        ScanErrorKind::NotFound
    );
    let mut state = test_state(missing.clone(), tmp.path().to_path_buf());
    state.dir = DirState::new(missing.clone());
    state.dir.generation = 2;
    state.dir.entries = batches_of(messages, 2);
    state.dir.complete(outcome.clone());
    assert!(matches!(state.dir.status, DirStatus::Failed(_)));
    let missing_frame = build_frame(&state, &mut text, (1440.0, 900.0));
    assert!(
        missing_frame
            .layout
            .status_text
            .contains("Folder not found")
    );

    if !is_root {
        // Permission denied: fatal PermissionDenied, clearly not empty.
        let (messages, outcome) = &outcomes[2];
        assert_eq!(
            outcome.fatal.as_ref().unwrap().kind,
            ScanErrorKind::PermissionDenied
        );
        let mut state = test_state(locked.clone(), tmp.path().to_path_buf());
        state.dir = DirState::new(locked.clone());
        state.dir.generation = 3;
        state.dir.entries = batches_of(messages, 3);
        state.dir.complete(outcome.clone());
        assert!(matches!(state.dir.status, DirStatus::Failed(_)));
        let locked_frame = build_frame(&state, &mut text, (1440.0, 900.0));
        assert!(
            locked_frame
                .layout
                .status_text
                .contains("Permission denied")
        );
        assert_ne!(
            locked_frame.layout.status_text,
            empty_frame.layout.status_text
        );
        assert_ne!(
            locked_frame.layout.status_text,
            missing_frame.layout.status_text
        );
    }
}

#[test]
fn rapid_navigation_discards_stale_generation_results() {
    let tmp = tempfile::tempdir().unwrap();
    let big = tmp.path().join("big");
    let small = tmp.path().join("small");
    fs::create_dir(&big).unwrap();
    fs::create_dir(&small).unwrap();
    for i in 0..2500 {
        fs::write(big.join(format!("big-{i:05}.txt")), b"").unwrap();
    }
    for name in ["z.txt", "a.txt", "m.txt"] {
        fs::write(small.join(name), b"small").unwrap();
    }

    let client = ScanClient::spawn(|| {});
    client.request(10, big.clone(), SortSpec::default());
    // Supersede immediately, as rapid keyboard navigation would.
    client.request(11, small.clone(), SortSpec::default());
    let (messages, outcome) = drain_until_complete(&client, 11, Duration::from_secs(10));
    assert!(outcome.fatal.is_none());
    assert!(
        !messages
            .iter()
            .any(|m| matches!(m, ScanMessage::Complete { generation: 10, .. })),
        "stale generation never reports completion"
    );
    // A UI applying generation-tagged filtering only accepts current results.
    let stale_batches: Vec<_> = messages
        .iter()
        .filter_map(|m| match m {
            ScanMessage::Batch {
                generation: 10,
                entries,
            } => Some(entries.len()),
            _ => None,
        })
        .collect();
    let _ = stale_batches; // in-flight stale batches may exist; they are ignored below
    let mut state = test_state(small.clone(), tmp.path().to_path_buf());
    state.dir = DirState::new(small.clone());
    state.dir.generation = 11;
    let arrival = batches_of(&messages, 11);
    assert_eq!(arrival.len(), 3, "only current-generation entries applied");
    state.dir.append_entries(arrival);
    state.dir.complete(outcome.clone());
    let names: Vec<String> = state.dir.entries.iter().map(|e| e.display_name()).collect();
    assert_eq!(names, vec!["a.txt", "m.txt", "z.txt"]);
    state.dir.select_single(Some(1));

    let mut text = TextEngine::new();
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    assert_eq!(state.dir.entries.len(), 3);
    assert!(frame.layout.status_text.contains("3 items"));
    assert!(frame.layout.status_text.contains("1 selected"));
}

#[test]
fn worker_never_blocks_on_bounded_queue_overflow_from_construction() {
    // A directory larger than the bounded result queue (24) times the batch
    // size (256) exercises backpressure without deadlock when the consumer
    // drains promptly. 7000 entries => ~28 batches.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("many");
    fs::create_dir(&dir).unwrap();
    for i in 0..7000 {
        fs::File::create(dir.join(format!("entry-{i:05}.dat"))).unwrap();
    }
    let client = ScanClient::spawn(|| {});
    client.request(77, dir.clone(), SortSpec::default());
    let (messages, outcome) = drain_until_complete(&client, 77, Duration::from_secs(20));
    let entries = batches_of(&messages, 77);
    assert_eq!(entries.len(), 7000);
    for message in &messages {
        if let ScanMessage::Batch { entries, .. } = message {
            assert!(entries.len() <= zet_files::fs::scan::BATCH_SIZE);
        }
    }
    let order = outcome
        .order
        .as_ref()
        .expect("worker computes default order");
    assert_eq!(order.len(), 7000);
    let sorted = apply_entries_in_arrival_order(entries, &outcome);
    assert_eq!(sorted[0].display_name(), "entry-00000.dat");
    assert_eq!(sorted[6999].display_name(), "entry-06999.dat");
}

#[test]
fn theme_fixture_loading_fallback_light_and_explicit_reload() {
    let tmp = tempfile::tempdir().unwrap();
    let dark_dir = tmp.path().join("dark-theme");
    let light_dir = tmp.path().join("light-theme");
    let broken_dir = tmp.path().join("broken-theme");
    let incomplete_dir = tmp.path().join("incomplete-theme");
    for d in [&dark_dir, &light_dir, &broken_dir, &incomplete_dir] {
        fs::create_dir_all(d).unwrap();
    }
    // Minimal valid themes generated inline (quoted, bare, comments mixed).
    let valid_dark = r##"mode = "dark"
accent = "#89b4fa"
selection = "#45475a"
muted = "#585b70"
background = "#1e1e2e"
dark_background = "#161622"
darker_background = "#101019"
lighter_background = "#313244"
foreground = "#cdd6f4"
dark_foreground = "#6c7086"
light_foreground = "#bac2de"
bright_foreground = "#cdd6f4"
red = "#f38ba8"
yellow = "#f9e2af"
green = "#a6e3a1"
cyan = "#94e2d5"
blue = "#89b4fa"
magenta = "#f5c2e7"
icon_mark = "#cba6f7"
"##;
    let valid_light = r##"mode = "light" # comment
accent = "#1e66f5"
selection = "#ccd0da"
muted = "#acb0be"
background = "#eff1f5"
dark_background = "#e3e4e8"
darker_background = "#d7d8dc"
lighter_background = "#dce0e8"
foreground = "#4c4f69"
dark_foreground = "#9ca0b0"
light_foreground = "#5c5f77"
bright_foreground = "#4c4f69"
red = "#d20f39"
yellow = "#df8e1d"
green = "#40a02b"
cyan = "#179299"
blue = "#1e66f5"
magenta = "#ea76cb"
icon_mark = "#8839ef"
"##;
    fs::write(dark_dir.join("colors.toml"), valid_dark).unwrap();
    fs::write(light_dir.join("colors.toml"), valid_light).unwrap();
    fs::write(
        broken_dir.join("colors.toml"),
        "mode = \"dark\"\naccent = \"not-a-color\"\n",
    )
    .unwrap();
    fs::write(
        incomplete_dir.join("colors.toml"),
        "mode = \"dark\"\naccent = \"#89b4fa\"\n",
    )
    .unwrap();

    let dark_theme = load_theme_from_dir(&dark_dir);
    assert!(!dark_theme.is_fallback());
    assert!(!dark_theme.palette.is_light);
    let light_theme = load_theme_from_dir(&light_dir);
    assert!(!light_theme.is_fallback());
    assert!(light_theme.palette.is_light);
    assert!(light_theme.palette.panel.relative_luminance() > 0.7);

    for (dir, needle) in [(&broken_dir, "malformed"), (&incomplete_dir, "incomplete")] {
        let theme = load_theme_from_dir(dir);
        assert!(theme.is_fallback(), "{needle} theme must fall back");
        assert_eq!(theme.palette, Palette::signature_dark());
        assert!(
            theme.origin_detail().contains(needle),
            "{}",
            theme.origin_detail()
        );
    }
    let missing = load_theme_from_dir(&tmp.path().join("no-such-theme"));
    assert!(missing.is_fallback());
    let detail = missing.origin_detail().to_lowercase();
    assert!(
        detail.contains("no such file") || detail.contains("not found"),
        "{detail}"
    );

    // Explicit reload: rewriting the same theme directory and re-loading
    // produces the new palette (the F5 path calls this function).
    fs::write(dark_dir.join("colors.toml"), valid_light).unwrap();
    let reloaded = load_theme_from_dir(&dark_dir);
    assert!(reloaded.palette.is_light);
    assert_ne!(reloaded.palette, dark_theme.palette);
    let mut themes = vec![
        dark_theme.palette.clone(),
        light_theme.palette.clone(),
        Palette::signature_dark(),
    ];
    let mut text = TextEngine::new();
    for palette in themes.drain(..) {
        let theme = Theme {
            palette,
            origin: ThemeOrigin::Fallback {
                reason: "test".into(),
            },
        };
        let mut state = test_state(tmp.path().to_path_buf(), tmp.path().to_path_buf());
        state.theme = theme;
        state.dir.status = DirStatus::Loaded;
        let wide = build_frame(&state, &mut text, (1440.0, 900.0));
        assert!(wide.layout.rail_docked && wide.layout.inspector_docked);
        let narrow = build_frame(&state, &mut text, (760.0, 860.0));
        assert!(!narrow.layout.rail_docked && !narrow.layout.inspector_docked);
        assert!(narrow.layout.rail_toggle.is_some());
    }
}

#[test]
fn places_discovery_uses_real_xdg_config_and_active_place_is_most_specific() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let config = home.join(".config");
    fs::create_dir_all(&config).unwrap();
    for d in [
        "Documents",
        "Downloads",
        "Projects/zet-files",
        "Projects/other",
    ] {
        fs::create_dir_all(home.join(d)).unwrap();
    }
    fs::write(
        config.join("user-dirs.dirs"),
        "XDG_DOCUMENTS_DIR=\"$HOME/Documents\"\nXDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\nXDG_DESKTOP_DIR=\"$HOME/\"\n",
    )
    .unwrap();
    let places = discover_places_in(&home, Some(&config));
    let labels: Vec<&str> = places.iter().map(|p| p.label.as_str()).collect();
    assert_eq!(
        labels,
        vec!["Home", "Documents", "Downloads", "File System"]
    );
    assert_eq!(
        active_place_index(&places, &home.join("Projects/zet-files")),
        Some(0),
        "inside home highlights Home"
    );
    assert_eq!(
        active_place_index(&places, &home.join("Documents/report")),
        Some(1),
        "Documents is more specific"
    );
    assert_eq!(
        active_place_index(&places, Path::new("/etc")),
        Some(places.len() - 1),
        "outside home highlights File System"
    );
    assert!(display_path(&home.join("Documents/report"), Some(&home)) == "~/Documents/report");
}

#[test]
fn sorting_and_selection_survive_real_scan_results() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("sorted");
    fs::create_dir_all(dir.join("beta-dir")).unwrap();
    fs::create_dir_all(dir.join("alpha-dir")).unwrap();
    fs::write(dir.join("b.txt"), vec![0u8; 20]).unwrap();
    fs::write(dir.join("a.txt"), vec![0u8; 10]).unwrap();
    fs::write(dir.join("c.txt"), vec![0u8; 30]).unwrap();

    let client = ScanClient::spawn(|| {});
    client.request(5, dir.clone(), SortSpec::default());
    let (messages, outcome) = drain_until_complete(&client, 5, Duration::from_secs(5));
    let mut state = test_state(dir.clone(), tmp.path().to_path_buf());
    state.dir = DirState::new(dir.clone());
    state.dir.generation = 5;
    state.dir.append_entries(batches_of(&messages, 5));
    state.dir.complete(outcome);
    let names: Vec<String> = state.dir.entries.iter().map(|e| e.display_name()).collect();
    assert_eq!(
        names,
        vec!["alpha-dir", "beta-dir", "a.txt", "b.txt", "c.txt"]
    );
    // Clicking Size sorts files on the worker; directories stay first.
    let sort_via_worker = |request_id: u64, spec: SortSpec, dir: &mut DirState| {
        client.request_sort(5, request_id, spec);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for Sorted"
            );
            client.begin_drain();
            let mut found = None;
            while let Some(message) = client.try_recv() {
                if let ScanMessage::Sorted {
                    generation: 5,
                    request_id: rid,
                    order,
                    ..
                } = message
                    && rid == request_id
                {
                    found = Some(order);
                }
            }
            if let Some(order) = found {
                dir.apply_order(order);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    };
    sort_via_worker(
        1,
        SortSpec {
            column: SortColumn::Size,
            descending: false,
        },
        &mut state.dir,
    );
    let names: Vec<String> = state.dir.entries.iter().map(|e| e.display_name()).collect();
    assert_eq!(
        names,
        vec!["alpha-dir", "beta-dir", "a.txt", "b.txt", "c.txt"]
    );
    sort_via_worker(
        2,
        SortSpec {
            column: SortColumn::Size,
            descending: true,
        },
        &mut state.dir,
    );
    let names: Vec<String> = state.dir.entries.iter().map(|e| e.display_name()).collect();
    assert_eq!(
        names,
        vec!["alpha-dir", "beta-dir", "c.txt", "b.txt", "a.txt"]
    );
    let mut text = TextEngine::new();
    let frame = build_frame(&state, &mut text, (1440.0, 900.0));
    assert!(frame.layout.visible_rows >= 5);
    assert_eq!(frame.layout.row_first, 0);
}
