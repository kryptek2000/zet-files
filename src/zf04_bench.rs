//! Headless ZF-04 benchmark driver for isolated preview/thumbnail workers and
//! the Instant Navigator search worker. It uses the same production clients,
//! child-process sandbox, cancellation/queue channels and XDG thumbnail cache
//! as the UI, without needing a compositor or window. A disposable fixture
//! directory with `preview/`, `thumbs/` and `search/` subdirectories is
//! required; the Python harness `tools/bench/bench_zf04.py` creates it.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::navigator::{
    DEFAULT_EXCLUSIONS, NavigatorClient, NavigatorEvent, NavigatorMode, NavigatorRequest,
};
use crate::preview::{PreviewClient, PreviewData, PreviewEvent};
use crate::thumbnail::{
    THUMBNAIL_MAX_DIM, THUMBNAIL_TIMEOUT, ThumbnailClient, ThumbnailEvent, cache_entries,
    is_thumbnail_candidate, thumbnail_cache_dir,
};

const PREVIEW_RUNS: usize = 3;
const NAVIGATOR_RUNS: usize = 3;
const BENCH_TIMEOUT: Duration = Duration::from_secs(30);

fn ms(duration: Duration) -> f64 {
    (duration.as_secs_f64() * 1_000_000.0).round() / 1000.0
}

fn sorted_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let rd = fs::read_dir(dir).map_err(|err| {
        format!(
            "benchmark fixture folder {} unavailable: {err}",
            dir.display()
        )
    })?;
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .filter_map(|entry| {
            entry
                .file_type()
                .ok()
                .filter(|t| t.is_file())
                .map(|_| entry.path())
        })
        .collect();
    files.sort();
    Ok(files)
}

fn wait_preview(
    client: &PreviewClient,
    request_id: u64,
) -> Result<(Duration, Result<PreviewData, String>), String> {
    let started = Instant::now();
    let deadline = started + BENCH_TIMEOUT;
    loop {
        client.begin_drain();
        while let Some(PreviewEvent::Loaded {
            request_id: id,
            result,
            ..
        }) = client.try_recv()
        {
            if id == request_id {
                return Ok((started.elapsed(), result));
            }
        }
        if Instant::now() >= deadline {
            client.cancel();
            return Err(format!("preview request {request_id} timed out"));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn bench_preview(fixture: &Path, worker_bin: &Path) -> Result<Value, String> {
    let dir = fixture.join("preview");
    let files = sorted_files(&dir)?;
    if files.is_empty() {
        return Err("preview fixture folder is empty".to_string());
    }
    let client = PreviewClient::spawn(|| {}, worker_bin.to_path_buf());
    let mut request_id = 0u64;
    let mut entries = Vec::new();
    for path in files {
        let name = path
            .file_name()
            .map(crate::fs::sanitize_os_str)
            .unwrap_or_default();
        let bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let mut runs = Vec::new();
        let mut kind = String::new();
        let mut ok = true;
        let mut error = None;
        for _ in 0..PREVIEW_RUNS {
            request_id += 1;
            client
                .request(request_id, path.clone(), 1)
                .map_err(|err| format!("preview request failed: {err}"))?;
            let (elapsed, result) = wait_preview(&client, request_id)?;
            runs.push(ms(elapsed));
            match result {
                Ok(data) => {
                    kind = data.kind_label().to_string();
                    if kind == "Unsupported" {
                        ok = false;
                        error = match data {
                            PreviewData::Unsupported { reason, .. } => Some(reason),
                            _ => None,
                        };
                    }
                }
                Err(err) => {
                    ok = false;
                    error = Some(err);
                }
            }
        }
        let mut entry = json!({
            "name": name,
            "bytes": bytes,
            "ok": ok,
            "kind": kind,
            "runs_ms": runs,
        });
        if let Some(err) = error {
            entry["error"] = json!(err);
        }
        entries.push(entry);
    }
    Ok(json!({
        "runs_per_file": PREVIEW_RUNS,
        "files": entries,
    }))
}

fn wait_thumbnail(
    client: &ThumbnailClient,
    request_id: u64,
) -> Result<(Duration, ThumbnailEvent), String> {
    let started = Instant::now();
    let deadline = started + BENCH_TIMEOUT;
    loop {
        client.begin_drain();
        while let Some(event) = client.try_recv() {
            let id = match &event {
                ThumbnailEvent::Ready(ready) => ready.request_id,
                ThumbnailEvent::Failed { request_id, .. } => *request_id,
            };
            if id == request_id {
                return Ok((started.elapsed(), event));
            }
        }
        if Instant::now() >= deadline {
            client.cancel();
            return Err(format!("thumbnail request {request_id} timed out"));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn bench_thumbnails(fixture: &Path, worker_bin: &Path) -> Result<Value, String> {
    let dir = fixture.join("thumbs");
    let files: Vec<PathBuf> = sorted_files(&dir)?
        .into_iter()
        .filter(|path| path.file_name().is_some_and(is_thumbnail_candidate))
        .collect();
    if files.is_empty() {
        return Err("thumbnail fixture folder has no supported candidates".to_string());
    }
    let client = ThumbnailClient::spawn(|| {}, worker_bin.to_path_buf());
    let mut request_id = 0u64;
    let mut cold = Vec::new();
    let mut warm = Vec::new();
    for path in &files {
        let name = path
            .file_name()
            .map(crate::fs::sanitize_os_str)
            .unwrap_or_default();
        let bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        request_id += 1;
        client
            .request(
                request_id,
                1,
                path.clone(),
                OsString::from(&name),
                THUMBNAIL_MAX_DIM,
            )
            .map_err(|err| format!("thumbnail request failed: {err}"))?;
        let (elapsed, event) = wait_thumbnail(&client, request_id)?;
        let mut item = json!({
            "name": name,
            "bytes": bytes,
            "elapsed_ms": ms(elapsed),
        });
        match event {
            ThumbnailEvent::Ready(ready) => {
                item["ok"] = json!(true);
                item["from_cache"] = json!(ready.from_cache);
                item["width"] = json!(ready.image.width);
                item["height"] = json!(ready.image.height);
                item["cache_key"] = json!(ready.cache_key);
            }
            ThumbnailEvent::Failed { error, .. } => {
                item["ok"] = json!(false);
                item["error"] = json!(error);
            }
        }
        cold.push(item);
    }
    for path in &files {
        let name = path
            .file_name()
            .map(crate::fs::sanitize_os_str)
            .unwrap_or_default();
        request_id += 1;
        client
            .request(
                request_id,
                1,
                path.clone(),
                OsString::from(&name),
                THUMBNAIL_MAX_DIM,
            )
            .map_err(|err| format!("warm thumbnail request failed: {err}"))?;
        let (elapsed, event) = wait_thumbnail(&client, request_id)?;
        let mut item = json!({
            "name": name,
            "elapsed_ms": ms(elapsed),
        });
        match event {
            ThumbnailEvent::Ready(ready) => {
                item["ok"] = json!(true);
                item["from_cache"] = json!(ready.from_cache);
                item["width"] = json!(ready.image.width);
                item["height"] = json!(ready.image.height);
            }
            ThumbnailEvent::Failed { error, .. } => {
                item["ok"] = json!(false);
                item["error"] = json!(error);
            }
        }
        warm.push(item);
    }
    let cache_dir = thumbnail_cache_dir();
    let cache_files = cache_entries(&cache_dir)
        .map(|entries| entries.len())
        .unwrap_or(0);
    let cache_bytes: u64 = cache_entries(&cache_dir)
        .map(|entries| entries.values().sum())
        .unwrap_or(0);
    Ok(json!({
        "timeout_seconds": THUMBNAIL_TIMEOUT.as_secs(),
        "max_dim": THUMBNAIL_MAX_DIM,
        "cache_dir": cache_dir.display().to_string(),
        "cache_files_after": cache_files,
        "cache_bytes_after": cache_bytes,
        "cold": cold,
        "warm": warm,
    }))
}

fn wait_navigator(client: &NavigatorClient, request: NavigatorRequest) -> Result<Value, String> {
    let request_id = request.request_id;
    let mode = request.mode;
    let query = request.query.clone();
    let started = Instant::now();
    client.request(request)?;
    let deadline = started + BENCH_TIMEOUT;
    let mut first_event_ms = None;
    let mut first_batch_ms = None;
    let mut first_progress_ms = None;
    let mut batches = 0usize;
    let mut results = 0usize;
    let mut progress_events = 0usize;
    loop {
        client.begin_drain();
        while let Some(event) = client.try_recv() {
            let event_id = match &event {
                NavigatorEvent::Progress { request_id, .. } => *request_id,
                NavigatorEvent::Batch { request_id, .. } => *request_id,
                NavigatorEvent::Finished { request_id, .. } => *request_id,
            };
            if event_id != request_id {
                continue;
            }
            let elapsed = ms(started.elapsed());
            if first_event_ms.is_none() {
                first_event_ms = Some(elapsed);
            }
            match event {
                NavigatorEvent::Progress {
                    scanned_entries,
                    scanned_bytes,
                    results: result_count,
                    truncated,
                    ..
                } => {
                    progress_events += 1;
                    if first_progress_ms.is_none() {
                        first_progress_ms = Some(elapsed);
                    }
                    let _ = (scanned_entries, scanned_bytes, result_count, truncated);
                }
                NavigatorEvent::Batch { results: batch, .. } => {
                    batches += 1;
                    if first_batch_ms.is_none() {
                        first_batch_ms = Some(elapsed);
                    }
                    results += batch.len();
                }
                NavigatorEvent::Finished {
                    scanned_entries,
                    scanned_bytes,
                    results: reported_results,
                    truncated,
                    cancelled,
                    ..
                } => {
                    return Ok(json!({
                        "query": query,
                        "mode": match mode {
                            NavigatorMode::Fuzzy => "fuzzy",
                            NavigatorMode::Content => "content",
                        },
                        "total_ms": ms(started.elapsed()),
                        "first_event_ms": first_event_ms,
                        "first_batch_ms": first_batch_ms,
                        "first_progress_ms": first_progress_ms,
                        "batches": batches,
                        "results": results.max(reported_results),
                        "progress_events": progress_events,
                        "scanned_entries": scanned_entries,
                        "scanned_bytes": scanned_bytes,
                        "truncated": truncated,
                        "cancelled": cancelled,
                    }));
                }
            }
        }
        if Instant::now() >= deadline {
            client.cancel();
            return Err(format!("navigator request {request_id} timed out"));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn bench_navigator(fixture: &Path) -> Result<Value, String> {
    let root = fixture.join("search");
    if !root.is_dir() {
        return Err("navigator fixture folder search/ is missing".to_string());
    }
    let client = NavigatorClient::spawn(|| {});
    let mut request_id = 0u64;
    let exclusions = DEFAULT_EXCLUSIONS
        .iter()
        .map(|s| (*s).to_string())
        .collect::<Vec<_>>();
    let mut fuzzy_runs = Vec::new();
    let mut content_runs = Vec::new();
    for _ in 0..NAVIGATOR_RUNS {
        request_id += 1;
        fuzzy_runs.push(wait_navigator(
            &client,
            NavigatorRequest {
                request_id,
                root: root.clone(),
                query: "needle".to_string(),
                mode: NavigatorMode::Fuzzy,
                include_hidden: false,
                exclusions: exclusions.clone(),
                test_delay_per_entry: None,
            },
        )?);
        request_id += 1;
        content_runs.push(wait_navigator(
            &client,
            NavigatorRequest {
                request_id,
                root: root.clone(),
                query: "target payload".to_string(),
                mode: NavigatorMode::Content,
                include_hidden: false,
                exclusions: exclusions.clone(),
                test_delay_per_entry: None,
            },
        )?);
    }
    Ok(json!({
        "root": root.display().to_string(),
        "runs_per_mode": NAVIGATOR_RUNS,
        "fuzzy": fuzzy_runs,
        "content": content_runs,
    }))
}

/// Run the headless ZF-04 preview/thumbnail/Navigator benchmarks against a
/// disposable fixture directory and write raw metrics JSON to `out_path`.
pub fn run_zf04_benchmark(out_path: &Path, fixture_dir: &Path) -> Result<(), String> {
    let worker_bin = std::env::current_exe()
        .map_err(|err| format!("could not resolve benchmark worker binary: {err}"))?;
    let generated_at_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let preview = bench_preview(fixture_dir, &worker_bin)?;
    let thumbnails = bench_thumbnails(fixture_dir, &worker_bin)?;
    let navigator = bench_navigator(fixture_dir)?;
    let raw = json!({
        "generated_at_unix": generated_at_unix,
        "fixture_dir": fixture_dir.display().to_string(),
        "worker_binary": worker_bin.display().to_string(),
        "limits": {
            "max_text_bytes": crate::preview::MAX_TEXT_BYTES,
            "max_image_pixels": crate::preview::MAX_IMAGE_PIXELS,
            "max_preview_dimension": crate::preview::MAX_PREVIEW_DIMENSION,
            "max_text_lines": crate::preview::MAX_TEXT_LINES,
            "max_text_spans": crate::preview::MAX_TEXT_SPANS,
            "preview_child_timeout_seconds": crate::preview::PREVIEW_CHILD_TIMEOUT.as_secs(),
            "preview_address_space_bytes": crate::preview::PREVIEW_ADDRESS_SPACE_BYTES,
            "thumbnail_max_files": crate::thumbnail::THUMBNAIL_MAX_FILES,
            "thumbnail_max_bytes": crate::thumbnail::THUMBNAIL_MAX_BYTES,
            "thumbnail_memory_entries": crate::state::ThumbnailUiState::MAX_MEMORY_ENTRIES,
            "thumbnail_memory_bytes": crate::state::ThumbnailUiState::MAX_MEMORY_BYTES,
            "navigator_max_depth": crate::navigator::MAX_DEPTH,
            "navigator_max_entries": crate::navigator::MAX_ENTRIES,
            "navigator_max_scan_bytes": crate::navigator::MAX_SCAN_BYTES,
            "navigator_max_results": crate::navigator::MAX_RESULTS,
            "navigator_workers": crate::navigator::MAX_TRAVERSAL_WORKERS,
        },
        "preview": preview,
        "thumbnails": thumbnails,
        "navigator": navigator,
    });
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("could not create benchmark output folder: {err}"))?;
    }
    let text = serde_json::to_string_pretty(&raw)
        .map_err(|err| format!("could not encode benchmark JSON: {err}"))?;
    fs::write(out_path, text + "\n")
        .map_err(|err| format!("could not write benchmark JSON: {err}"))?;
    Ok(())
}
