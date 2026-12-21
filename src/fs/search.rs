//! Bounded, cancellable filename search/filtering for the current directory.
//!
//! Search produces only a set of raw `OsString` names from a real directory
//! listing. The UI intersects that set with its authoritative `DirState`
//! entries; search results never create paths or become independent authority
//! for filesystem mutations.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::{self, JoinHandle};

pub const MAX_QUERY_CHARS: usize = 128;
pub const MAX_SEARCH_ENTRIES: usize = 500_000;
pub const COMMAND_QUEUE_CAPACITY: usize = 16;
pub const RESULT_QUEUE_CAPACITY: usize = 64;

#[derive(Debug)]
enum SearchCommand {
    Search {
        request_id: u64,
        generation: u64,
        path: PathBuf,
        query: String,
        show_hidden: bool,
    },
}

#[derive(Debug)]
pub struct SearchResult {
    pub request_id: u64,
    pub generation: u64,
    pub path: PathBuf,
    pub query: String,
    /// `None` means the query was empty (clear the filter).
    pub matches: Option<HashSet<OsString>>,
    pub error: Option<String>,
}

struct SearchEmitter {
    results: SyncSender<SearchResult>,
    wake_pending: Arc<AtomicU64>,
    wake: Arc<dyn Fn() + Send + Sync>,
    sequence: Arc<AtomicU64>,
}

impl SearchEmitter {
    fn send(&self, result: SearchResult) {
        if self.results.send(result).is_ok() && self.wake_pending.swap(1, Ordering::AcqRel) == 0 {
            let _ = &self.sequence;
            (self.wake)();
        }
    }
}

pub struct SearchClient {
    commands: SyncSender<SearchCommand>,
    results: Receiver<SearchResult>,
    latest_request: Arc<AtomicU64>,
    wake_pending: Arc<AtomicU64>,
    _worker: JoinHandle<()>,
}

impl SearchClient {
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (cmd_tx, cmd_rx) = sync_channel::<SearchCommand>(COMMAND_QUEUE_CAPACITY);
        let (res_tx, res_rx) = sync_channel::<SearchResult>(RESULT_QUEUE_CAPACITY);
        let latest_request = Arc::new(AtomicU64::new(0));
        let wake_pending = Arc::new(AtomicU64::new(0));
        let worker_latest = Arc::clone(&latest_request);
        let worker_wake_pending = Arc::clone(&wake_pending);
        let worker_wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let worker_sequence = Arc::new(AtomicU64::new(0));
        let worker = thread::Builder::new()
            .name("zet-files-search".to_string())
            .spawn(move || {
                let emitter = SearchEmitter {
                    results: res_tx,
                    wake_pending: worker_wake_pending,
                    wake: worker_wake,
                    sequence: worker_sequence,
                };
                let mut cached_path: Option<(PathBuf, u64)> = None;
                let mut cached_names: Vec<OsString> = Vec::new();
                while let Ok(command) = cmd_rx.recv() {
                    let SearchCommand::Search {
                        request_id,
                        generation,
                        path,
                        query,
                        show_hidden,
                    } = command;
                    let is_current = || worker_latest.load(Ordering::Acquire) == request_id;
                    if !is_current() {
                        continue;
                    }
                    if cached_path.as_ref() != Some(&(path.clone(), generation)) {
                        cached_path = None;
                        cached_names.clear();
                        match read_names(&path) {
                            Ok(names) => {
                                cached_path = Some((path.clone(), generation));
                                cached_names = names;
                            }
                            Err(err) => {
                                if is_current() {
                                    emitter.send(SearchResult {
                                        request_id,
                                        generation,
                                        path,
                                        query,
                                        matches: Some(HashSet::new()),
                                        error: Some(err),
                                    });
                                }
                                continue;
                            }
                        }
                    }
                    if !is_current() {
                        continue;
                    }
                    let trimmed = query.trim();
                    let matches = if trimmed.is_empty() {
                        None
                    } else if trimmed.chars().count() > MAX_QUERY_CHARS {
                        if is_current() {
                            emitter.send(SearchResult {
                                request_id,
                                generation,
                                path,
                                query,
                                matches: None,
                                error: Some(format!(
                                    "Search query is too long (max {MAX_QUERY_CHARS} characters)"
                                )),
                            });
                        }
                        continue;
                    } else {
                        let lowered = trimmed.to_lowercase();
                        let mut set = HashSet::new();
                        let mut cancelled = false;
                        for (index, name) in cached_names.iter().enumerate() {
                            if index % 256 == 0 && !is_current() {
                                cancelled = true;
                                break;
                            }
                            if !show_hidden && name.as_bytes().first() == Some(&b'.') {
                                continue;
                            }
                            if name_matches(name, &lowered) {
                                set.insert(name.clone());
                            }
                        }
                        if cancelled {
                            continue;
                        }
                        Some(set)
                    };
                    if is_current() {
                        emitter.send(SearchResult {
                            request_id,
                            generation,
                            path,
                            query,
                            matches,
                            error: None,
                        });
                    }
                }
            })
            .expect("spawn search worker");
        Self {
            commands: cmd_tx,
            results: res_rx,
            latest_request,
            wake_pending,
            _worker: worker,
        }
    }

    pub fn request(
        &self,
        request_id: u64,
        generation: u64,
        path: PathBuf,
        query: String,
        show_hidden: bool,
    ) -> Result<(), String> {
        if self.latest_request.swap(request_id, Ordering::AcqRel) == request_id {
            // Same id is unusual; ensure worker does not treat an old request
            // with identical id as current.
            let _ = self.latest_request.compare_exchange(
                request_id,
                request_id.wrapping_add(1).max(1),
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            return Err("search request id must be unique".to_string());
        }
        match self.commands.try_send(SearchCommand::Search {
            request_id,
            generation,
            path,
            query,
            show_hidden,
        }) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err("Search worker is busy; try again".to_string()),
            Err(TrySendError::Disconnected(_)) => Err("Search worker is unavailable".to_string()),
        }
    }

    /// Invalidate any in-flight search work; later stale results are dropped.
    pub fn cancel(&self) {
        self.latest_request.store(u64::MAX, Ordering::Release);
    }

    pub fn begin_drain(&self) {
        self.wake_pending.store(0, Ordering::Release);
    }

    pub fn try_recv(&self) -> Option<SearchResult> {
        self.results.try_recv().ok()
    }

    #[cfg(test)]
    pub fn latest_request_id(&self) -> u64 {
        self.latest_request.load(Ordering::Acquire)
    }
}

fn read_names(path: &Path) -> Result<Vec<OsString>, String> {
    let read = fs::read_dir(path).map_err(|err| format!("search directory unavailable: {err}"))?;
    let mut names = Vec::new();
    for entry in read {
        if names.len() >= MAX_SEARCH_ENTRIES {
            return Err(format!(
                "Folder has too many entries for quick search (limit {MAX_SEARCH_ENTRIES})"
            ));
        }
        match entry {
            Ok(entry) => names.push(entry.file_name()),
            Err(err) => {
                return Err(format!("search directory read failed: {err}"));
            }
        }
    }
    Ok(names)
}

/// Case-insensitive substring match on filename text without altering the raw
/// returned identity. Valid Unicode uses `to_lowercase`; ASCII byte fallback
/// keeps matching useful for invalid UTF-8 names too.
pub fn name_matches(name: &OsStr, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    let lossy = String::from_utf8_lossy(name.as_bytes());
    if lossy.to_lowercase().contains(query_lower) {
        return true;
    }
    if query_lower.is_ascii() {
        let raw = name.as_bytes();
        let q = query_lower.as_bytes();
        if q.len() <= raw.len() {
            for start in 0..=raw.len() - q.len() {
                if raw[start..start + q.len()]
                    .iter()
                    .zip(q)
                    .all(|(&a, &b)| a.to_ascii_lowercase() == b)
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Pure matching helper used by tests and the worker.
pub fn filter_names(
    names: &[OsString],
    query: &str,
    show_hidden: bool,
    cancel: &dyn Fn() -> bool,
) -> Result<Option<HashSet<OsString>>, String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > MAX_QUERY_CHARS {
        return Err(format!(
            "Search query is too long (max {MAX_QUERY_CHARS} characters)"
        ));
    }
    let lowered = trimmed.to_lowercase();
    let mut matches = HashSet::new();
    for (index, name) in names.iter().enumerate() {
        if index % 256 == 0 && cancel() {
            return Err("cancelled".to_string());
        }
        if !show_hidden && name.as_bytes().first() == Some(&b'.') {
            continue;
        }
        if name_matches(name, &lowered) {
            matches.insert(name.clone());
        }
    }
    Ok(Some(matches))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicU64;
    use std::time::{Duration, Instant};

    fn os(bytes: &[u8]) -> OsString {
        OsString::from_vec(bytes.to_vec())
    }

    #[test]
    fn matching_is_case_insensitive_hidden_aware_and_raw_safe() {
        let names = vec![
            os(b"Report-Final.TXT"),
            os(b"notes.md"),
            os(b".hidden-report"),
            os(b"raw\xffReport.bin"),
        ];
        let matches = filter_names(&names, "report", false, &|| false)
            .unwrap()
            .unwrap();
        assert!(matches.contains(&os(b"Report-Final.TXT")));
        assert!(matches.contains(&os(b"raw\xffReport.bin")));
        assert!(!matches.contains(&os(b"notes.md")));
        assert!(!matches.contains(&os(b".hidden-report")));
        let hidden = filter_names(&names, "REPORT", true, &|| false)
            .unwrap()
            .unwrap();
        assert!(hidden.contains(&os(b".hidden-report")));
        assert_eq!(hidden.len(), 3);
        assert!(
            filter_names(&names, "   ", false, &|| false)
                .unwrap()
                .is_none()
        );
        assert!(
            filter_names(&names, "", false, &|| false)
                .unwrap()
                .is_none()
        );
        assert!(filter_names(&names, &"x".repeat(MAX_QUERY_CHARS + 1), false, &|| false).is_err());
        let called = Arc::new(AtomicU64::new(0));
        let called2 = Arc::clone(&called);
        let err = filter_names(&names, "r", false, &move || {
            called2.fetch_add(1, Ordering::Relaxed);
            true
        });
        assert_eq!(err.unwrap_err(), "cancelled");
        assert!(called.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn worker_rejects_stale_results_and_returns_raw_names() {
        let tmp = tempfile::tempdir().unwrap();
        let raw = tmp.path().join(os(b"caf\xc3\xa9-Report.txt").as_os_str());
        fs::write(&raw, b"x").unwrap();
        fs::write(tmp.path().join(".hidden-report"), b"x").unwrap();
        fs::write(tmp.path().join("other.md"), b"x").unwrap();
        let wake = Arc::new(Mutex::new(0usize));
        let wake2 = Arc::clone(&wake);
        let client = SearchClient::spawn(move || {
            *wake2.lock().unwrap() += 1;
        });
        let collect = |client: &SearchClient, id: u64| -> Option<SearchResult> {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                assert!(Instant::now() < deadline, "timed out waiting for search");
                client.begin_drain();
                while let Some(result) = client.try_recv() {
                    if result.request_id == id {
                        return Some(result);
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        client
            .request(1, 10, tmp.path().to_path_buf(), "REPORT".into(), false)
            .unwrap();
        let r = collect(&client, 1).unwrap();
        let matches = r.matches.unwrap();
        assert_eq!(matches.len(), 1);
        assert!(matches.contains(&os("café-Report.txt".as_bytes())));
        assert!(!matches.contains(&os(b".hidden-report")));
        // Request 2 supersedes request 1; request 1's stale command/result is rejected.
        client
            .request(2, 10, tmp.path().to_path_buf(), "other".into(), true)
            .unwrap();
        let r2 = collect(&client, 2).unwrap();
        assert!(r2.matches.unwrap().contains(&os(b"other.md")));
        // Cancellation invalidates even a queued request.
        client.cancel();
        assert_eq!(client.latest_request_id(), u64::MAX);
        let mut results = Vec::new();
        while let Some(r) = client.try_recv() {
            assert_ne!(r.request_id, 3);
            results.push(r);
        }
    }
}
