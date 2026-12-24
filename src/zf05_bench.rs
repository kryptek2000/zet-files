//! ZF-05 headless benchmark driver for production Power Organization workers:
//! duplicate discovery, storage analysis, directory compare and collection
//! filter resolution. Runs against disposable fixtures; no UI window required.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::collections::{CollectionClient, CollectionEvent, CollectionQuery, FileFilter};
use crate::compare::{CompareClient, CompareEvent, CompareRequest};
use crate::duplicates::{DuplicateClient, DuplicateEvent, DuplicateRequest, MAX_TOTAL_HASH_BYTES};
use crate::storage::{MAX_STORAGE_ENTRIES, StorageClient, StorageEvent, StorageRequest};

fn wait_duplicates(
    binary: &Path,
    root: &Path,
    request_id: u64,
) -> Result<(f64, usize, u64), String> {
    let _ = binary;
    let client = DuplicateClient::spawn(|| {});
    let started = Instant::now();
    client
        .request(DuplicateRequest {
            request_id,
            roots: vec![root.to_path_buf()],
            include_hidden: false,
            max_hash_bytes: MAX_TOTAL_HASH_BYTES,
            test_delay_per_entry: None,
        })
        .map_err(|e| format!("duplicates request: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        if Instant::now() >= deadline {
            return Err("duplicates benchmark timed out".to_string());
        }
        while let Some(event) = client.try_recv() {
            if let DuplicateEvent::Finished {
                request_id: rid,
                summary,
            } = event
                && rid == request_id
            {
                return Ok((
                    started.elapsed().as_secs_f64() * 1000.0,
                    summary.groups,
                    summary.reclaimable_estimate,
                ));
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait_storage(
    binary: &Path,
    root: &Path,
    request_id: u64,
) -> Result<(f64, usize, u64, u64), String> {
    let _ = binary;
    let client = StorageClient::spawn(|| {});
    let started = Instant::now();
    client
        .request(StorageRequest {
            request_id,
            root: root.to_path_buf(),
            include_hidden: false,
            respect_filesystem_boundaries: true,
            max_entries: MAX_STORAGE_ENTRIES,
            test_delay_per_entry: None,
        })
        .map_err(|e| format!("storage request: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        if Instant::now() >= deadline {
            return Err("storage benchmark timed out".to_string());
        }
        while let Some(event) = client.try_recv() {
            if let StorageEvent::Finished {
                request_id: rid,
                report,
            } = event
                && rid == request_id
            {
                return Ok((
                    started.elapsed().as_secs_f64() * 1000.0,
                    report.nodes.len(),
                    report.total_logical_bytes,
                    report.total_allocated_bytes,
                ));
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait_compare(
    binary: &Path,
    left: &Path,
    right: &Path,
    request_id: u64,
) -> Result<(f64, usize, usize), String> {
    let _ = binary;
    let client = CompareClient::spawn(|| {});
    let started = Instant::now();
    client
        .request(CompareRequest {
            request_id,
            left: left.to_path_buf(),
            right: right.to_path_buf(),
            compare_content: true,
            include_hidden: false,
            test_delay_per_entry: None,
        })
        .map_err(|e| format!("compare request: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        if Instant::now() >= deadline {
            return Err("compare benchmark timed out".to_string());
        }
        while let Some(event) = client.try_recv() {
            if let CompareEvent::Finished {
                request_id: rid,
                summary,
            } = event
                && rid == request_id
            {
                return Ok((
                    started.elapsed().as_secs_f64() * 1000.0,
                    summary.total(),
                    summary.content_verified,
                ));
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait_collections(binary: &Path, root: &Path, request_id: u64) -> Result<(f64, usize), String> {
    let _ = binary;
    let client = CollectionClient::spawn(|| {});
    let started = Instant::now();
    client
        .query(CollectionQuery {
            request_id,
            explicit_paths: Vec::new(),
            roots: vec![root.to_path_buf()],
            filter: FileFilter {
                extension: "txt".into(),
                ..FileFilter::default()
            },
            include_hidden: false,
            test_delay_per_entry: None,
        })
        .map_err(|e| format!("collections request: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut matched = None;
    loop {
        if Instant::now() >= deadline {
            return Err("collections benchmark timed out".to_string());
        }
        while let Some(event) = client.try_recv() {
            match event {
                CollectionEvent::Finished {
                    request_id: rid,
                    matched: m,
                    ..
                } if rid == request_id => {
                    matched = Some(m);
                }
                _ => {}
            }
        }
        if let Some(m) = matched {
            return Ok((started.elapsed().as_secs_f64() * 1000.0, m));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}

pub fn run_zf05_benchmark(out: &Path, fixture: &Path) -> Result<(), String> {
    let fixture = fixture
        .canonicalize()
        .map_err(|e| format!("fixture unavailable: {e}"))?;
    let left = if fixture.join("left").is_dir() {
        fixture.join("left")
    } else {
        fixture.clone()
    };
    let right = if fixture.join("right").is_dir() {
        fixture.join("right")
    } else {
        fixture.clone()
    };
    let mut json = String::new();
    json.push_str("{\n");
    json.push_str(&format!(
        "  \"fixture\": \"{}\",\n",
        escape(&fixture.display().to_string())
    ));
    let dup_cold = wait_duplicates(out, &fixture, 1)?;
    let dup_warm = wait_duplicates(out, &fixture, 2)?;
    json.push_str(&format!(
        "  \"duplicates\": {{\"cold_ms\": {:.3}, \"warm_ms\": {:.3}, \"groups\": {}, \"reclaimable_estimate\": {}}},\n",
        dup_cold.0, dup_warm.0, dup_cold.1, dup_cold.2
    ));
    let storage_cold = wait_storage(out, &fixture, 1)?;
    let storage_warm = wait_storage(out, &fixture, 2)?;
    json.push_str(&format!(
        "  \"storage\": {{\"cold_ms\": {:.3}, \"warm_ms\": {:.3}, \"nodes\": {}, \"logical_bytes\": {}, \"allocated_bytes\": {}}},\n",
        storage_cold.0, storage_warm.0, storage_cold.1, storage_cold.2, storage_cold.3
    ));
    let compare_cold = wait_compare(out, &left, &right, 1)?;
    let compare_warm = wait_compare(out, &left, &right, 2)?;
    json.push_str(&format!(
        "  \"compare\": {{\"cold_ms\": {:.3}, \"warm_ms\": {:.3}, \"entries\": {}, \"content_verified\": {}}},\n",
        compare_cold.0, compare_warm.0, compare_cold.1, compare_cold.2
    ));
    let collections_cold = wait_collections(out, &fixture, 1)?;
    let collections_warm = wait_collections(out, &fixture, 2)?;
    json.push_str(&format!(
        "  \"collections_filter\": {{\"cold_ms\": {:.3}, \"warm_ms\": {:.3}, \"matched\": {}}}\n",
        collections_cold.0, collections_warm.0, collections_cold.1
    ));
    json.push_str("}\n");
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create output dir: {e}"))?;
    }
    fs::write(out, json).map_err(|e| format!("write benchmark json: {e}"))?;
    Ok(())
}
