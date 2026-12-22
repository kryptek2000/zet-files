//! ZF-04 integration tests: ZET Lens isolated previews, thumbnail cache,
//! Instant Navigator limits/cancellation, Commander panes/transfers and the
//! command palette catalog. Disposable fixtures only.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use std::os::unix::ffi::OsStringExt;

use tempfile::TempDir;
use zet_files::commands::{CommandId, commands, filter_commands};
use zet_files::fs::{Entry, EntryKind, EntryMeta};
use zet_files::navigator::{
    MAX_DEPTH, MAX_RESULTS, NavigatorClient, NavigatorEvent, NavigatorMode, NavigatorRequest,
    NavigatorResult,
};
use zet_files::ops::{ConflictPolicy, JobState, OpEvent, OperationEngine};
use zet_files::preview::{MAX_TEXT_BYTES, MdBlockKind, PreviewClient, PreviewData, PreviewEvent};
use zet_files::state::{
    AppState, DirState, LensState, NavigatorUi, PaneSide, PaneState, ThumbnailUiState,
};
use zet_files::thumbnail::{
    THUMBNAIL_MAX_DIM, ThumbnailClient, ThumbnailEvent, cache_entries, is_thumbnail_candidate,
    thumbnail_cache_dir, thumbnail_cache_key,
};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct TestEnv {
    _guard: std::sync::MutexGuard<'static, ()>,
    _tmp: TempDir,
    root: PathBuf,
    state_dir: PathBuf,
    trash_dir: PathBuf,
    cache_dir: PathBuf,
}

impl TestEnv {
    fn new() -> Self {
        let guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        let state_dir = tmp.path().join("state");
        let trash_dir = tmp.path().join("trash");
        let cache_dir = tmp.path().join("cache");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&state_dir).unwrap();
        fs::create_dir_all(&trash_dir).unwrap();
        fs::create_dir_all(&cache_dir).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&trash_dir, fs::Permissions::from_mode(0o700)).unwrap();
        unsafe {
            std::env::set_var("ZET_FILES_STATE_DIR", &state_dir);
            std::env::set_var("ZET_FILES_TRASH_DIR", &trash_dir);
            std::env::set_var("ZET_FILES_CACHE_DIR", &cache_dir);
        }
        Self {
            _guard: guard,
            _tmp: tmp,
            root,
            state_dir,
            trash_dir,
            cache_dir,
        }
    }
    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        unsafe {
            std::env::remove_var("ZET_FILES_STATE_DIR");
            std::env::remove_var("ZET_FILES_TRASH_DIR");
            std::env::remove_var("ZET_FILES_CACHE_DIR");
        }
    }
}

fn worker_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_zet-files"))
}

fn theme() -> zet_files::theme::Theme {
    zet_files::theme::Theme {
        palette: zet_files::theme::Palette::signature_dark(),
        origin: zet_files::theme::ThemeOrigin::Fallback {
            reason: "test".into(),
        },
    }
}

fn entry(name: &str, kind: EntryKind, len: u64) -> Entry {
    Entry {
        name: OsString::from(name),
        kind,
        meta: Some(EntryMeta {
            len,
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

fn wait_preview(client: &PreviewClient, want_id: u64) -> (PathBuf, Result<PreviewData, String>) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for preview request {want_id}"
        );
        client.begin_drain();
        while let Some(PreviewEvent::Loaded {
            request_id,
            path,
            result,
            ..
        }) = client.try_recv()
        {
            if request_id == want_id {
                return (path, result);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn make_wav() -> Vec<u8> {
    let sample_rate = 8000u32;
    let samples: Vec<i16> = (0..1600)
        .map(|i| if (i / 8) % 2 == 0 { 12000 } else { -12000 })
        .collect();
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

fn make_pdf_two_pages() -> Vec<u8> {
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Contents 4 0 R /Resources << /Font << /F1 6 0 R >> >> >>".to_vec(),
        {
            let stream = b"BT /F1 12 Tf 20 60 Td (Hello PDF page one) Tj ET";
            let mut body = format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes();
            body.extend_from_slice(stream);
            body.extend_from_slice(b"\nendstream");
            body
        },
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Contents 7 0 R /Resources << /Font << /F1 6 0 R >> >> >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        {
            let stream = b"BT /F1 12 Tf 20 60 Td (Hello PDF page two) Tj ET";
            let mut body = format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes();
            body.extend_from_slice(stream);
            body.extend_from_slice(b"\nendstream");
            body
        },
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for offset in &offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

#[test]
fn lens_worker_previews_supported_types_and_rejects_malformed_or_oversized_inputs() {
    let env = TestEnv::new();
    let client = PreviewClient::spawn(|| {}, worker_bin());
    let mut id = 0u64;
    let mut next = || {
        id += 1;
        id
    };

    // Source code with syntax spans.
    let source = env.path("code.rs");
    fs::write(&source, "fn main() {\n    let answer = 42; // note\n}\n").unwrap();
    let request_id = next();
    client.request(request_id, source.clone(), 1).unwrap();
    let (_, result) = wait_preview(&client, request_id);
    match result.unwrap() {
        PreviewData::Text {
            language, lines, ..
        } => {
            assert_eq!(language, "Rust");
            assert!(lines.len() >= 3);
            assert!(
                lines
                    .iter()
                    .any(|line| line.spans.iter().any(|s| s.text.contains("fn")))
            );
            assert!(
                lines
                    .iter()
                    .any(|line| line.spans.iter().any(|s| s.text.contains("42")))
            );
        }
        other => panic!("expected source text, got {other:?}"),
    }

    // Markdown: native safe subset, raw script text and links are inert.
    let md = env.path("README.md");
    fs::write(
        &md,
        "# Heading\n\n**bold** and `code`\n\n[click](https://example.invalid/never-fetch)\n\n<script>alert(1)</script>\n\n```rust\nfn x() {}\n```\n",
    )
    .unwrap();
    let request_id = next();
    client.request(request_id, md.clone(), 1).unwrap();
    let (_, result) = wait_preview(&client, request_id);
    match result.unwrap() {
        PreviewData::Markdown { blocks, .. } => {
            assert!(blocks.iter().any(|b| b.kind == MdBlockKind::Heading));
            assert!(blocks.iter().any(|b| b.kind == MdBlockKind::Code));
            let all: String = blocks
                .iter()
                .flat_map(|b| b.spans.iter())
                .map(|s| s.text.as_str())
                .collect();
            assert!(all.contains("click"));
            assert!(all.contains("<script>alert(1)</script>"));
            assert!(!all.contains("https://example.invalid"));
        }
        other => panic!("expected markdown, got {other:?}"),
    }

    // PNG + JPEG + SVG images (real decode).
    let png = env.path("pixel.png");
    let img = image::RgbaImage::from_fn(24, 16, |x, y| {
        image::Rgba([(x * 10) as u8, (y * 15) as u8, 90, 255])
    });
    img.save(&png).unwrap();
    let request_id = next();
    client.request(request_id, png.clone(), 1).unwrap();
    let (_, result) = wait_preview(&client, request_id);
    match result.unwrap() {
        PreviewData::Image {
            width,
            height,
            image,
            format,
        } => {
            assert_eq!((width, height), (24, 16));
            assert_eq!(image.texture.rgba.len(), 24 * 16 * 4);
            assert!(format.contains("PNG"));
        }
        other => panic!("expected PNG image, got {other:?}"),
    }
    let jpg = env.path("photo.jpg");
    image::DynamicImage::ImageRgba8(img.clone())
        .to_rgb8()
        .save(&jpg)
        .unwrap();
    let request_id = next();
    client.request(request_id, jpg.clone(), 1).unwrap();
    let (_, result) = wait_preview(&client, request_id);
    assert!(
        matches!(result, Ok(PreviewData::Image { .. })),
        "{result:?}"
    );
    let svg = env.path("vector.svg");
    fs::write(
        &svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40" fill="#7dae9c"/><image href="file:///etc/passwd" width="10" height="10"/><script>alert(1)</script></svg>"##,
    )
    .unwrap();
    let request_id = next();
    client.request(request_id, svg.clone(), 1).unwrap();
    let (_, result) = wait_preview(&client, request_id);
    match result.unwrap() {
        PreviewData::Image {
            width,
            height,
            format,
            ..
        } => {
            assert_eq!(width, 80);
            assert_eq!(height, 40);
            assert_eq!(format, "SVG");
        }
        other => panic!("expected SVG image, got {other:?}"),
    }

    // WAV audio has a pure-Rust bounded metadata/waveform path.
    let wav = env.path("tone.wav");
    fs::write(&wav, make_wav()).unwrap();
    let request_id = next();
    client.request(request_id, wav.clone(), 1).unwrap();
    let (_, result) = wait_preview(&client, request_id);
    match result.unwrap() {
        PreviewData::Media {
            metadata, waveform, ..
        } => {
            assert_eq!(metadata.format, "wav");
            assert!(metadata.duration_ms.unwrap_or(0) > 0);
            assert!(!waveform.is_empty());
        }
        other => panic!("expected media preview, got {other:?}"),
    }

    // PDF: use poppler when available; otherwise an honest unsupported notice.
    let pdf = env.path("two-pages.pdf");
    fs::write(&pdf, make_pdf_two_pages()).unwrap();
    let request_id = next();
    client.request(request_id, pdf.clone(), 2).unwrap();
    let (_, result) = wait_preview(&client, request_id);
    match result.unwrap() {
        PreviewData::Pdf {
            page, page_count, ..
        } => {
            assert!(page_count >= 2);
            assert_eq!(page, 2);
        }
        PreviewData::Unsupported { reason, .. } => {
            assert!(reason.contains("unavailable"), "{reason}")
        }
        other => panic!("unexpected PDF preview result: {other:?}"),
    }

    // Malformed image/SVG fail honestly.
    let bad_png = env.path("bad.png");
    fs::write(&bad_png, b"\x89PNG\r\n\x1a\nnot-a-real-png").unwrap();
    let request_id = next();
    client.request(request_id, bad_png, 1).unwrap();
    let (_, result) = wait_preview(&client, request_id);
    assert!(result.is_err(), "malformed PNG must fail honestly");
    let bad_svg = env.path("bad.svg");
    fs::write(&bad_svg, "<svg xmlns='http://www.w3.org/2000/svg'><<<").unwrap();
    let request_id = next();
    client.request(request_id, bad_svg, 1).unwrap();
    let (_, result) = wait_preview(&client, request_id);
    assert!(result.is_err(), "malformed SVG must fail honestly");

    // Oversized text is rejected honestly before reading unbounded memory.
    let huge = env.path("huge.txt");
    fs::write(&huge, vec![b'a'; MAX_TEXT_BYTES as usize + 16]).unwrap();
    let request_id = next();
    client.request(request_id, huge, 1).unwrap();
    let (_, result) = wait_preview(&client, request_id);
    match result.unwrap() {
        PreviewData::Unsupported { reason, .. } => {
            assert!(reason.contains("too large"), "{reason}")
        }
        other => panic!("expected oversized unsupported notice, got {other:?}"),
    }

    // Bounded source/Markdown previews: large files are truncated without
    // exceeding span/block budgets or failing the worker wire limit.
    let big_source = env.path("big.rs");
    let source_line = "let value = compute(alpha, beta, gamma, delta, epsilon);\n";
    fs::write(&big_source, source_line.repeat(1800)).unwrap();
    let request_id = next();
    client.request(request_id, big_source, 1).unwrap();
    let (_, result) = wait_preview(&client, request_id);
    match result.unwrap() {
        PreviewData::Text {
            lines, truncated, ..
        } => {
            assert!(truncated, "span/line budget must truncate large source");
            let spans: usize = lines.iter().map(|l| l.spans.len()).sum();
            assert!(spans <= zet_files::preview::MAX_TEXT_SPANS, "{spans}");
            assert!(lines.len() <= zet_files::preview::MAX_TEXT_LINES);
        }
        other => panic!("expected bounded source text, got {other:?}"),
    }
    let big_md = env.path("big.md");
    let long_line = format!("prefix {} suffix\n", "word ".repeat(3000));
    fs::write(&big_md, long_line.repeat(40)).unwrap();
    let request_id = next();
    client.request(request_id, big_md, 1).unwrap();
    let (_, result) = wait_preview(&client, request_id);
    match result.unwrap() {
        PreviewData::Markdown {
            blocks, truncated, ..
        } => {
            assert!(truncated, "long markdown blocks must truncate");
            let chars: usize = blocks
                .iter()
                .flat_map(|b| b.spans.iter())
                .map(|s| s.text.chars().count())
                .sum();
            assert!(
                chars
                    <= zet_files::preview::MAX_TEXT_SPANS
                        * zet_files::preview::MAX_MARKDOWN_BLOCK_CHARS
            );
            assert!(blocks.iter().all(|b| {
                b.spans
                    .iter()
                    .map(|s| s.text.chars().count())
                    .sum::<usize>()
                    <= zet_files::preview::MAX_MARKDOWN_BLOCK_CHARS + 2
            }));
        }
        other => panic!("expected bounded markdown, got {other:?}"),
    }

    // Binary unknown file is unsupported; symlink is never followed.
    let binary = env.path("blob.bin");
    fs::write(&binary, [0u8, 1, 2, 3, 0, 255, 12]).unwrap();
    let request_id = next();
    client.request(request_id, binary, 1).unwrap();
    let (_, result) = wait_preview(&client, request_id);
    assert!(
        matches!(result, Ok(PreviewData::Unsupported { .. })),
        "{result:?}"
    );
    let link = env.path("link.txt");
    std::os::unix::fs::symlink(&source, &link).unwrap();
    let request_id = next();
    client.request(request_id, link, 1).unwrap();
    let (_, result) = wait_preview(&client, request_id);
    assert!(
        result.is_err(),
        "symlink previews must not follow the target"
    );
}

#[test]
fn lens_stale_results_are_rejected_and_cancelled_request_does_not_win() {
    let env = TestEnv::new();
    let client = PreviewClient::spawn(|| {}, worker_bin());
    let a = env.path("a.txt");
    let b = env.path("b.txt");
    fs::write(&a, "alpha preview").unwrap();
    fs::write(&b, "beta preview").unwrap();
    client.request(1, a.clone(), 1).unwrap();
    client.request(2, b.clone(), 1).unwrap();
    let (path, result) = wait_preview(&client, 2);
    assert_eq!(path, b);
    assert!(matches!(result, Ok(PreviewData::Text { .. })));

    // Stale worker events are rejected by LensState.accept_result.
    let mut lens = LensState {
        open: true,
        path: Some(b.clone()),
        request_id: 2,
        loading: true,
        ..LensState::default()
    };
    let stale = lens.accept_result(
        1,
        &a,
        Ok(PreviewData::Unsupported {
            reason: "stale".into(),
            size: None,
        }),
    );
    assert!(!stale);
    assert_eq!(lens.stale_results, 1);
    assert!(lens.data.is_none());
    assert!(lens.loading);
    assert!(lens.accept_result(2, &b, Err("new failure".into())));
    assert!(!lens.loading);
    assert_eq!(lens.error.as_deref(), Some("new failure"));
    // Catch-all: closing/cancelling drops the active request.
    client.cancel();
}

fn wait_navigator_events(
    client: &NavigatorClient,
    want_id: u64,
) -> (Vec<NavigatorResult>, Option<(Option<String>, bool)>) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut results = Vec::new();
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for navigator request {want_id}"
        );
        client.begin_drain();
        while let Some(event) = client.try_recv() {
            match event {
                NavigatorEvent::Batch {
                    request_id,
                    results: batch,
                    ..
                } if request_id == want_id => results.extend(batch),
                NavigatorEvent::Finished {
                    request_id,
                    truncated,
                    cancelled,
                    ..
                } if request_id == want_id => {
                    return (results, Some((truncated, cancelled)));
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn instant_navigator_respects_hidden_exclusions_depth_limits_content_and_cancellation() {
    let env = TestEnv::new();
    let root = env.path("nav-root");
    fs::create_dir_all(root.join("alpha")).unwrap();
    fs::write(
        root.join("alpha/Needle-File.txt"),
        "some text\ncontains target content here\n",
    )
    .unwrap();
    fs::write(root.join(".hidden-needle.txt"), "hidden needle").unwrap();
    fs::create_dir_all(root.join("node_modules")).unwrap();
    fs::write(root.join("node_modules/excluded-needle.txt"), "excluded").unwrap();
    fs::write(root.join("other.txt"), "nothing").unwrap();

    // Symlink loop must never be followed.
    std::os::unix::fs::symlink(&root, root.join("loop-back")).unwrap();

    // Deep directory beyond MAX_DEPTH.
    let mut deep = root.clone();
    for level in 1..=MAX_DEPTH + 2 {
        deep.push(format!("d{level}"));
    }
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("deep-needle.txt"), "deep").unwrap();

    // More than MAX_RESULTS matching files for the cap check.
    let many = root.join("many");
    fs::create_dir_all(&many).unwrap();
    for i in 0..MAX_RESULTS + 25 {
        fs::write(many.join(format!("f-{i:04}.txt")), b"x").unwrap();
    }

    let client = NavigatorClient::spawn(|| {});
    let mut id = 0u64;
    let mut request = |root: &Path, query: &str, mode, include_hidden, test_delay| {
        id += 1;
        NavigatorRequest {
            request_id: id,
            root: root.to_path_buf(),
            query: query.to_string(),
            mode,
            include_hidden,
            exclusions: vec![".git".into(), "node_modules".into()],
            test_delay_per_entry: test_delay,
        }
    };

    // Fuzzy names, hidden skipped, excluded skipped, symlink loop harmless.
    let req = request(&root, "needle", NavigatorMode::Fuzzy, false, None);
    let req_id = req.request_id;
    client.request(req).unwrap();
    let (results, finished) = wait_navigator_events(&client, req_id);
    assert!(
        results
            .iter()
            .any(|r| r.path.ends_with("alpha/Needle-File.txt"))
    );
    assert!(
        results
            .iter()
            .all(|r| !r.path.ends_with(".hidden-needle.txt"))
    );
    assert!(
        results
            .iter()
            .all(|r| !r.path.to_string_lossy().contains("node_modules"))
    );
    assert!(results.iter().all(|r| !r.path.ends_with("deep-needle.txt")));
    {
        let (truncated, cancelled) = finished.unwrap();
        assert!(!cancelled);
        assert!(
            truncated.as_deref().unwrap_or("").contains("depth limit")
                || truncated.as_deref().unwrap_or("").contains("result limit")
        );
    }

    // Hidden included.
    let req = request(&root, "hidden", NavigatorMode::Fuzzy, true, None);
    let req_id = req.request_id;
    client.request(req).unwrap();
    let (results, _) = wait_navigator_events(&client, req_id);
    assert!(
        results
            .iter()
            .any(|r| r.path.ends_with(".hidden-needle.txt"))
    );

    // Content search with line + snippet; hidden still respected.
    let req = request(&root, "target content", NavigatorMode::Content, false, None);
    let req_id = req.request_id;
    client.request(req).unwrap();
    let (results, _) = wait_navigator_events(&client, req_id);
    let content = results
        .iter()
        .find(|r| r.path.ends_with("alpha/Needle-File.txt"))
        .expect("content match");
    assert_eq!(
        content.match_kind,
        zet_files::navigator::NavigatorMatch::Content
    );
    assert_eq!(content.line, Some(2));
    assert!(
        content
            .snippet
            .as_deref()
            .unwrap_or("")
            .contains("target content")
    );

    // Result cap is bounded with an explicit truncation reason.
    let req = request(&root, "f-", NavigatorMode::Fuzzy, false, None);
    let req_id = req.request_id;
    client.request(req).unwrap();
    let (results, finished) = wait_navigator_events(&client, req_id);
    assert!(results.len() <= MAX_RESULTS, "{}", results.len());
    {
        let (truncated, _) = finished.unwrap();
        assert!(
            truncated.as_deref().unwrap_or("").contains("result limit"),
            "{truncated:?}"
        );
    }

    // Stale NavigatorUi events are ignored deterministically.
    let mut ui = NavigatorUi::new(root.clone(), false, NavigatorMode::Fuzzy);
    ui.request_id = 9;
    ui.loading = true;
    let stale_result = NavigatorResult {
        path: root.join("stale"),
        name: OsString::from("stale"),
        is_dir: false,
        match_kind: zet_files::navigator::NavigatorMatch::Name,
        line: None,
        snippet: None,
        score: 1,
    };
    let stale = NavigatorEvent::Batch {
        request_id: 8,
        results: vec![stale_result],
        done: false,
    };
    assert!(!ui.apply_event(stale));
    assert!(ui.results.is_empty());
    let fresh = NavigatorEvent::Batch {
        request_id: 9,
        results: vec![],
        done: true,
    };
    assert!(ui.apply_event(fresh));

    // Non-UTF-8 search roots stay byte-identical through the editable root
    // field unless the user actually edits the text.
    let raw_root = PathBuf::from(OsString::from_vec(b"/tmp/raw-\xff-nav-root".to_vec()));
    let raw_ui = NavigatorUi::new(raw_root.clone(), false, NavigatorMode::Fuzzy);
    let resolved = raw_ui
        .root_edit
        .as_ref()
        .unwrap()
        .resolve(Path::new("/home/tester"), &root)
        .unwrap();
    assert_eq!(resolved, raw_root);

    // Cancellation stops a paced traversal and reports Cancelled.
    let cancel_req = request(
        &root,
        "f-",
        NavigatorMode::Fuzzy,
        false,
        Some(Duration::from_millis(4)),
    );
    let cancel_id = cancel_req.request_id;
    client.request(cancel_req).unwrap();
    std::thread::sleep(Duration::from_millis(30));
    client.cancel();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut cancelled_seen = false;
    while Instant::now() < deadline {
        client.begin_drain();
        while let Some(event) = client.try_recv() {
            if let NavigatorEvent::Finished {
                request_id: fid,
                cancelled,
                ..
            } = event
                && fid == cancel_id
            {
                assert!(cancelled, "cancelled search must report cancelled");
                cancelled_seen = true;
            }
        }
        if cancelled_seen {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(cancelled_seen, "cancelled navigator must finish promptly");
    // A subsequent request still completes after cancellation.
    let req = request(&root, "other.txt", NavigatorMode::Fuzzy, false, None);
    let req_id = req.request_id;
    client.request(req).unwrap();
    let (results, _) = wait_navigator_events(&client, req_id);
    assert!(results.iter().any(|r| r.path.ends_with("other.txt")));
}

fn wait_thumbnail(client: &ThumbnailClient, want_id: u64) -> ThumbnailEvent {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for thumbnail request {want_id}"
        );
        client.begin_drain();
        while let Some(event) = client.try_recv() {
            let id = match &event {
                ThumbnailEvent::Ready(r) => r.request_id,
                ThumbnailEvent::Failed { request_id, .. } => *request_id,
            };
            if id == want_id {
                return event;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn thumbnail_cache_is_metadata_keyed_bounded_and_invalidates_on_change() {
    let env = TestEnv::new();
    assert!(is_thumbnail_candidate(std::ffi::OsStr::new("photo.PNG")));
    assert!(is_thumbnail_candidate(std::ffi::OsStr::new("doc.pdf")));
    assert!(is_thumbnail_candidate(std::ffi::OsStr::new("clip.mp4")));
    assert!(!is_thumbnail_candidate(std::ffi::OsStr::new("notes.txt")));

    let path = env.path("thumb.png");
    let img = image::RgbaImage::from_fn(300, 200, |x, y| image::Rgba([x as u8, y as u8, 120, 255]));
    img.save(&path).unwrap();
    let key1 = thumbnail_cache_key(&path, THUMBNAIL_MAX_DIM).unwrap();

    let client = ThumbnailClient::spawn(|| {}, worker_bin());
    client
        .request(
            1,
            11,
            path.clone(),
            OsString::from("thumb.png"),
            THUMBNAIL_MAX_DIM,
        )
        .unwrap();
    let event = wait_thumbnail(&client, 1);
    let ThumbnailEvent::Ready(ready) = event else {
        panic!("thumbnail failed: {event:?}");
    };
    assert_eq!(ready.cache_key, key1);
    assert!(!ready.from_cache);
    assert!(ready.image.width <= THUMBNAIL_MAX_DIM);
    assert!(ready.image.height <= THUMBNAIL_MAX_DIM);
    assert_eq!(
        ready.image.rgba.len(),
        (ready.image.width * ready.image.height * 4) as usize
    );
    let cache_dir = thumbnail_cache_dir();
    assert_eq!(cache_entries(&cache_dir).unwrap().len(), 1);

    // Same identity -> disk cache hit.
    client
        .request(
            2,
            11,
            path.clone(),
            OsString::from("thumb.png"),
            THUMBNAIL_MAX_DIM,
        )
        .unwrap();
    let event = wait_thumbnail(&client, 2);
    let ThumbnailEvent::Ready(ready) = event else {
        panic!("cached thumbnail failed: {event:?}");
    };
    assert!(ready.from_cache, "second request should hit disk cache");
    assert_eq!(ready.cache_key, key1);

    // Content metadata change invalidates the key/cache entry.
    std::thread::sleep(Duration::from_millis(20));
    let changed = image::RgbaImage::from_fn(320, 180, |x, y| {
        image::Rgba([255 - x as u8, y as u8, 30, 255])
    });
    changed.save(&path).unwrap();
    let key2 = thumbnail_cache_key(&path, THUMBNAIL_MAX_DIM).unwrap();
    assert_ne!(
        key1, key2,
        "metadata change must change thumbnail cache key"
    );
    client
        .request(
            3,
            11,
            path.clone(),
            OsString::from("thumb.png"),
            THUMBNAIL_MAX_DIM,
        )
        .unwrap();
    let event = wait_thumbnail(&client, 3);
    let ThumbnailEvent::Ready(ready) = event else {
        panic!("changed thumbnail failed: {event:?}");
    };
    assert_eq!(ready.cache_key, key2);
    assert!(!ready.from_cache);
    assert_eq!(cache_entries(&cache_dir).unwrap().len(), 2);

    // Memory cache bound: entry count and byte budget evict old entries.
    let mut mem = ThumbnailUiState::default();
    for i in 0..ThumbnailUiState::MAX_MEMORY_ENTRIES + 12 {
        let img = std::sync::Arc::new(zet_files::scene::ImageTexture::new(
            4,
            4,
            vec![0; 4 * 4 * 4],
        ));
        mem.insert(PathBuf::from(format!("/tmp/thumb-{i}.png")), img);
    }
    assert!(mem.cache.len() <= ThumbnailUiState::MAX_MEMORY_ENTRIES);
    let big = std::sync::Arc::new(zet_files::scene::ImageTexture::new(
        1000,
        1000,
        vec![0; 1000 * 1000 * 4],
    ));
    for i in 0..12 {
        let clone = std::sync::Arc::clone(&big);
        mem.insert(PathBuf::from(format!("/tmp/big-{i}.png")), clone);
    }
    assert!(mem.bytes <= ThumbnailUiState::MAX_MEMORY_BYTES);
    let _ = (&env.state_dir, &env.trash_dir, &env.cache_dir);
}

fn drive_engine(engine: &OperationEngine, job_id: u64) -> zet_files::ops::OperationReceipt {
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
                        zet_files::ops::ConflictDecision {
                            choice: zet_files::ops::engine::ConflictChoice::Skip,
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
fn commander_panes_are_independent_persist_and_transfer_through_engine() {
    let env = TestEnv::new();
    let left = env.path("left");
    let right = env.path("right");
    fs::create_dir_all(&left).unwrap();
    fs::create_dir_all(&right).unwrap();
    fs::write(left.join("source.txt"), b"cross pane data").unwrap();
    fs::write(left.join("move-me.txt"), b"move data").unwrap();

    let mut state = AppState::new(env.path("home"), Vec::new(), theme(), left.clone());
    state.dir = DirState::new(left.clone());
    state.dir.append_entries(vec![
        entry("source.txt", EntryKind::File, 15),
        entry("move-me.txt", EntryKind::File, 9),
    ]);
    // Enable Commander: initializes the inactive pane and returns a generation.
    assert!(state.toggle_commander_mode().is_some());
    let inactive_gen = state.commander.inactive.dir.generation;
    state.commander.inactive = PaneState::new(right.clone(), inactive_gen);
    state
        .commander
        .inactive
        .dir
        .append_entries(vec![entry("right.txt", EntryKind::File, 2)]);
    state.commander.active = PaneSide::Left;
    state.commander.initialized = true;
    state.dir.select_single(Some(0));
    state.dir.scroll_row = 7;
    state.view = zet_files::state::ViewMode::Grid;
    state.back.push(env.path("history-left"));

    // Switch to right pane: right state loaded into canonical fields, left preserved.
    assert!(state.switch_pane_focus());
    assert_eq!(state.commander.active, PaneSide::Right);
    assert_eq!(state.dir.path, right);
    assert!(state.dir.selection.is_empty());
    assert_eq!(state.view, zet_files::state::ViewMode::List);
    state.dir.select_single(Some(0));
    state.dir.scroll_row = 3;
    state.view = zet_files::state::ViewMode::List;
    state.back.push(env.path("history-right"));

    // Switch back: left pane exact state restored.
    assert!(state.switch_pane_focus());
    assert_eq!(state.commander.active, PaneSide::Left);
    assert_eq!(state.dir.path, left);
    assert_eq!(
        state.dir.primary.as_deref(),
        Some(std::ffi::OsStr::new("source.txt"))
    );
    assert_eq!(state.dir.scroll_row, 7);
    assert_eq!(state.view, zet_files::state::ViewMode::Grid);
    assert_eq!(state.back, vec![env.path("history-left")]);
    assert_eq!(state.commander.inactive.dir.path, right);
    assert_eq!(state.commander.inactive.dir.scroll_row, 3);
    assert_eq!(
        state.commander.inactive.back,
        vec![env.path("history-right")]
    );

    // Ratio clamps to sane bounds.
    state.set_commander_ratio(0.01);
    assert!((state.commander.ratio - 0.28).abs() < 1e-6);
    state.set_commander_ratio(1.5);
    assert!((state.commander.ratio - 0.72).abs() < 1e-6);
    state.set_commander_ratio(0.55);

    // Persist layout and both panes through session.json.
    let snapshot = zet_files::session::snapshot_from_state(&mut state);
    let saved_file = env.path("session.json");
    zet_files::session::save_to(&saved_file, &snapshot).unwrap();
    let loaded = zet_files::session::load_from(&saved_file).unwrap();
    let commander = loaded
        .commander
        .clone()
        .expect("commander snapshot persisted");
    assert!(commander.enabled);
    assert_eq!(commander.active, PaneSide::Left);
    assert!((commander.ratio - 0.55).abs() < 1e-3);
    assert_eq!(commander.left.path, left);
    assert_eq!(commander.right.path, right);
    assert_eq!(commander.left.scroll_row, 7);
    assert_eq!(commander.right.scroll_row, 3);
    assert_eq!(commander.left.view, zet_files::state::ViewMode::Grid);
    let mut restored = AppState::new(env.path("home"), Vec::new(), theme(), left.clone());
    zet_files::session::apply_commander_snapshot(&mut restored, commander);
    assert!(restored.commander.enabled);
    assert_eq!(restored.commander.inactive.dir.path, right);

    // Cross-pane copy request captures absolute source + other pane destination
    // and executes through the authoritative engine.
    let engine = OperationEngine::spawn(|| {});
    let copy_req = state.commander_transfer_request(false).unwrap();
    assert_eq!(copy_req.kind, zet_files::ops::OperationKind::Copy);
    assert_eq!(copy_req.sources, vec![left.join("source.txt")]);
    assert_eq!(copy_req.destination.as_deref(), Some(right.as_path()));
    assert_eq!(copy_req.policy, ConflictPolicy::Ask);
    let receipt = drive_engine(&engine, engine.submit(copy_req).unwrap());
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert_eq!(
        fs::read(right.join("source.txt")).unwrap(),
        b"cross pane data"
    );
    assert!(left.join("source.txt").exists());

    // Switch pane before submitting a move from captured request; explicit
    // targets must remain original left -> right even though active pane is right.
    state.dir.clear_selection();
    state.dir.select_single(Some(1));
    let move_req = state.commander_transfer_request(true).unwrap();
    assert_eq!(move_req.kind, zet_files::ops::OperationKind::Move);
    state.switch_pane_focus();
    assert_eq!(state.commander.active, PaneSide::Right);
    let receipt = drive_engine(&engine, engine.submit(move_req).unwrap());
    assert_eq!(receipt.state, JobState::Succeeded, "{receipt:?}");
    assert!(!left.join("move-me.txt").exists());
    assert_eq!(fs::read(right.join("move-me.txt")).unwrap(), b"move data");

    // Without selection or outside Commander, transfers are rejected before engine.
    state.dir.clear_selection();
    assert!(state.commander_transfer_request(false).is_err());
    state.commander.enabled = false;
    state.dir.select_single(Some(0));
    assert!(state.commander_transfer_request(false).is_err());
}

#[test]
fn command_palette_has_real_contextual_commands_and_search() {
    let env = TestEnv::new();
    let mut state = AppState::new(env.path("home"), Vec::new(), theme(), env.path("home"));
    state.dir = DirState::new(env.path("home"));
    state.dir.append_entries(vec![
        entry("a.txt", EntryKind::File, 1),
        entry("b.zip", EntryKind::File, 1),
    ]);
    let all = commands(&state);
    assert!(
        all.iter()
            .any(|c| c.id == CommandId::ToggleCommander && c.enabled)
    );
    let ids: std::collections::HashSet<CommandId> = all.iter().map(|c| c.id).collect();
    assert_eq!(ids.len(), all.len(), "command ids must be unique");
    assert!(all.iter().any(|c| c.id == CommandId::Rename && !c.enabled));
    assert!(
        all.iter()
            .any(|c| c.id == CommandId::OpenWith && !c.enabled)
    );
    assert!(
        all.iter()
            .any(|c| c.id == CommandId::CommanderCopyOther && !c.enabled)
    );

    // Selecting a file enables file commands and the archive command for zip.
    state.dir.select_single(Some(0));
    let with_file = commands(&state);
    assert!(
        with_file
            .iter()
            .any(|c| c.id == CommandId::Properties && c.enabled)
    );
    assert!(
        with_file
            .iter()
            .any(|c| c.id == CommandId::Rename && c.enabled)
    );
    assert!(
        with_file
            .iter()
            .any(|c| c.id == CommandId::OpenWith && c.enabled)
    );
    state.dir.select_single(Some(1));
    assert!(
        commands(&state)
            .iter()
            .any(|c| c.id == CommandId::BrowseArchive && c.enabled)
    );

    // Commander + selection + preview context availability.
    state.commander.enabled = true;
    state.commander.inactive = PaneState::new(env.path("dest"), 99);
    state.dir.select_single(Some(0));
    assert!(
        commands(&state)
            .iter()
            .any(|c| c.id == CommandId::CommanderCopyOther && c.enabled)
    );
    assert!(
        commands(&state)
            .iter()
            .any(|c| c.id == CommandId::SwitchPane && c.enabled)
    );
    state.lens.open = true;
    state.lens.data = Some(PreviewData::Pdf {
        page: 1,
        page_count: 3,
        image: None,
        width: None,
        height: None,
        note: None,
    });
    assert!(
        commands(&state)
            .iter()
            .any(|c| c.id == CommandId::LensNextPage && c.enabled)
    );
    assert!(
        commands(&state)
            .iter()
            .any(|c| c.id == CommandId::LensPrevPage && !c.enabled)
    );
    assert!(
        commands(&state)
            .iter()
            .any(|c| c.id == CommandId::LensZoomIn && c.enabled)
    );
    assert!(
        commands(&state)
            .iter()
            .any(|c| c.id == CommandId::LensZoomOut && c.enabled)
    );
    assert!(
        commands(&state)
            .iter()
            .any(|c| c.id == CommandId::ToggleLens && c.label == "Close ZET Lens")
    );

    // Fuzzy search finds commands and surfaces shortcut labels.
    let filtered = filter_commands(&state, "commander toggle");
    assert!(!filtered.is_empty());
    assert_eq!(filtered[0].id, CommandId::ToggleCommander);
    assert!(filtered[0].shortcut.contains("Ctrl"));
    let filtered = filter_commands(&state, "properties");
    assert!(filtered.iter().any(|c| c.id == CommandId::Properties));
}
