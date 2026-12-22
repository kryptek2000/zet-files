//! Instant Navigator: bounded, cancellable recursive fuzzy filename and
//! scoped content search. Results are navigation hints only; they are never
//! mutation authority (operations always re-resolve authoritative entries in
//! the active directory through the safe operations engine).
//!
//! No persistent index exists. Each request walks the explicit root fresh on
//! a bounded worker thread pool (2 workers) with hard limits on traversal
//! depth, visited entries, bytes read and returned results. Hidden files and
//! exclusion patterns are honored; symlinks are never followed during
//! traversal so loops are impossible.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const MAX_DEPTH: usize = 12;
pub const MAX_ENTRIES: usize = 50_000;
pub const MAX_SCAN_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_CONTENT_FILE_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_RESULTS: usize = 500;
pub const MAX_TRAVERSAL_WORKERS: usize = 2;
pub const MAX_QUERY_CHARS: usize = 128;
pub const COMMAND_QUEUE_CAPACITY: usize = 8;
pub const RESULT_QUEUE_CAPACITY: usize = 64;
pub const DEFAULT_EXCLUSIONS: &[&str] = &[".git", "node_modules", "target", ".cache", "dist"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavigatorMode {
    Fuzzy,
    Content,
}

impl NavigatorMode {
    pub fn label(self) -> &'static str {
        match self {
            NavigatorMode::Fuzzy => "Fuzzy names",
            NavigatorMode::Content => "Names + content",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavigatorMatch {
    Name,
    Content,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigatorRequest {
    pub request_id: u64,
    pub root: PathBuf,
    pub query: String,
    pub mode: NavigatorMode,
    pub include_hidden: bool,
    pub exclusions: Vec<String>,
    /// Test-only traversal pacing hook; production requests leave this None.
    pub test_delay_per_entry: Option<Duration>,
}

#[derive(Debug, Clone)]
pub struct NavigatorResult {
    pub path: PathBuf,
    pub name: OsString,
    pub is_dir: bool,
    pub match_kind: NavigatorMatch,
    pub line: Option<u64>,
    pub snippet: Option<String>,
    pub score: i32,
}

#[derive(Debug, Clone)]
pub enum NavigatorEvent {
    Progress {
        request_id: u64,
        scanned_entries: usize,
        scanned_bytes: u64,
        results: usize,
        truncated: Option<String>,
    },
    Batch {
        request_id: u64,
        results: Vec<NavigatorResult>,
        done: bool,
    },
    Finished {
        request_id: u64,
        scanned_entries: usize,
        scanned_bytes: u64,
        results: usize,
        truncated: Option<String>,
        cancelled: bool,
    },
}

#[derive(Debug)]
enum NavigatorCommand {
    Search(NavigatorRequest),
}

pub struct NavigatorClient {
    commands: SyncSender<NavigatorCommand>,
    results: Receiver<NavigatorEvent>,
    latest_request: Arc<AtomicU64>,
    cancel_flag: Arc<AtomicBool>,
    wake_pending: Arc<AtomicBool>,
    _worker: JoinHandle<()>,
}

impl NavigatorClient {
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (cmd_tx, cmd_rx) = sync_channel::<NavigatorCommand>(COMMAND_QUEUE_CAPACITY);
        let (res_tx, res_rx) = sync_channel::<NavigatorEvent>(RESULT_QUEUE_CAPACITY);
        let latest_request = Arc::new(AtomicU64::new(0));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let wake_pending = Arc::new(AtomicBool::new(false));
        let worker_latest = Arc::clone(&latest_request);
        let worker_cancel = Arc::clone(&cancel_flag);
        let worker_wake_pending = Arc::clone(&wake_pending);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let worker = thread::Builder::new()
            .name("zet-files-navigator".to_string())
            .spawn(move || {
                let emitter = NavigatorEmitter {
                    tx: res_tx,
                    wake_pending: worker_wake_pending,
                    wake,
                };
                while let Ok(NavigatorCommand::Search(request)) = cmd_rx.recv() {
                    if worker_latest.load(Ordering::Acquire) != request.request_id {
                        continue;
                    }
                    worker_cancel.store(false, Ordering::Release);
                    run_search(&request, &emitter, &worker_latest, &worker_cancel);
                }
            })
            .expect("spawn navigator worker");
        Self {
            commands: cmd_tx,
            results: res_rx,
            latest_request,
            cancel_flag,
            wake_pending,
            _worker: worker,
        }
    }

    pub fn request(&self, request: NavigatorRequest) -> Result<(), String> {
        if request.query.chars().count() > MAX_QUERY_CHARS {
            return Err(format!(
                "Navigator query is too long (max {MAX_QUERY_CHARS} characters)"
            ));
        }
        if request.root.as_os_str().is_empty() || !request.root.is_absolute() {
            return Err("Navigator root must be an absolute path".to_string());
        }
        self.cancel_flag.store(true, Ordering::Release);
        self.latest_request
            .store(request.request_id, Ordering::Release);
        match self.commands.try_send(NavigatorCommand::Search(request)) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err("Navigator worker is busy; try again".to_string()),
            Err(TrySendError::Disconnected(_)) => {
                Err("Navigator worker is unavailable".to_string())
            }
        }
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::Release);
        self.latest_request.store(u64::MAX, Ordering::Release);
    }

    pub fn begin_drain(&self) {
        self.wake_pending.store(false, Ordering::Release);
    }

    pub fn try_recv(&self) -> Option<NavigatorEvent> {
        self.results.try_recv().ok()
    }
}

impl Drop for NavigatorClient {
    fn drop(&mut self) {
        self.cancel();
    }
}

struct NavigatorEmitter {
    tx: SyncSender<NavigatorEvent>,
    wake_pending: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl NavigatorEmitter {
    fn send(&self, event: NavigatorEvent) -> bool {
        if self.tx.send(event).is_err() {
            return false;
        }
        if !self.wake_pending.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
        true
    }
}

struct SharedStats {
    entries: AtomicUsize,
    bytes: AtomicU64,
    results: AtomicUsize,
    truncated: Mutex<Vec<String>>,
}

impl SharedStats {
    fn note_truncated(&self, reason: &str) {
        if let Ok(mut guard) = self.truncated.lock()
            && !guard.iter().any(|existing| existing == reason)
        {
            guard.push(reason.to_string());
        }
    }

    fn truncated(&self) -> Option<String> {
        self.truncated
            .lock()
            .ok()
            .and_then(|g| (!g.is_empty()).then(|| g.join("; ")))
    }
}

struct WorkQueue {
    stack: Vec<(PathBuf, usize)>,
    active: usize,
}

fn run_search(
    request: &NavigatorRequest,
    emitter: &NavigatorEmitter,
    latest: &AtomicU64,
    cancel: &AtomicBool,
) {
    let request_id = request.request_id;
    let is_stopped =
        || cancel.load(Ordering::Acquire) || latest.load(Ordering::Acquire) != request_id;
    let stats = Arc::new(SharedStats {
        entries: AtomicUsize::new(0),
        bytes: AtomicU64::new(0),
        results: AtomicUsize::new(0),
        truncated: Mutex::new(Vec::new()),
    });
    if let Err(err) = fs::metadata(&request.root) {
        emitter.send(NavigatorEvent::Finished {
            request_id,
            scanned_entries: 0,
            scanned_bytes: 0,
            results: 0,
            truncated: Some(format!("Search root unavailable: {err}")),
            cancelled: false,
        });
        return;
    }
    if !request.root.is_dir() {
        emitter.send(NavigatorEvent::Finished {
            request_id,
            scanned_entries: 0,
            scanned_bytes: 0,
            results: 0,
            truncated: Some("Search root is not a folder".to_string()),
            cancelled: false,
        });
        return;
    }
    let queue = Arc::new((
        Mutex::new(WorkQueue {
            stack: vec![(request.root.clone(), 0)],
            active: 0,
        }),
        Condvar::new(),
    ));
    let worker_count = MAX_TRAVERSAL_WORKERS.min(2);
    thread::scope(|scope| {
        for _ in 0..worker_count {
            let queue = Arc::clone(&queue);
            let stats = Arc::clone(&stats);
            scope.spawn(move || {
                let mut pending_results: Vec<NavigatorResult> = Vec::new();
                let mut local_since_progress = 0usize;
                loop {
                    if is_stopped() {
                        break;
                    }
                    let next = {
                        let (lock, cv) = &*queue;
                        let mut q = match lock.lock() {
                            Ok(q) => q,
                            Err(_) => break,
                        };
                        loop {
                            if is_stopped() {
                                break None;
                            }
                            if let Some(item) = q.stack.pop() {
                                q.active += 1;
                                break Some(item);
                            }
                            if q.active == 0 {
                                cv.notify_all();
                                break None;
                            }
                            let (guard, _) = match cv.wait_timeout(q, Duration::from_millis(10)) {
                                Ok(v) => v,
                                Err(p) => p.into_inner(),
                            };
                            q = guard;
                        }
                    };
                    let Some((dir, depth)) = next else {
                        break;
                    };
                    if depth > MAX_DEPTH {
                        stats.note_truncated(&format!("depth limit ({MAX_DEPTH}) reached"));
                    } else if let Ok(rd) = fs::read_dir(&dir) {
                        for entry in rd.flatten() {
                            if is_stopped() {
                                break;
                            }
                            let entry_index = stats.entries.fetch_add(1, Ordering::Relaxed);
                            if entry_index >= MAX_ENTRIES {
                                stats.note_truncated(&format!(
                                    "entry limit ({MAX_ENTRIES}) reached"
                                ));
                                break;
                            }
                            let name = entry.file_name();
                            if !request.include_hidden && is_hidden(&name) {
                                continue;
                            }
                            if excluded(&name, &request.exclusions) {
                                continue;
                            }
                            let Ok(file_type) = entry.file_type() else {
                                continue;
                            };
                            let path = entry.path();
                            let is_dir = file_type.is_dir();
                            let is_symlink = file_type.is_symlink();
                            if !request.query.trim().is_empty() {
                                let rel = path.strip_prefix(&request.root).unwrap_or(&path);
                                let rel_text = String::from_utf8_lossy(rel.as_os_str().as_bytes());
                                let name_text = String::from_utf8_lossy(name.as_bytes());
                                let query_lower = request.query.to_lowercase();
                                let name_lower = name_text.to_lowercase();
                                let score = match request.mode {
                                    NavigatorMode::Fuzzy => fuzzy_score(&query_lower, &rel_text),
                                    NavigatorMode::Content => {
                                        if name_lower.contains(&query_lower) {
                                            Some(1200 + name_lower.len().min(200) as i32)
                                        } else {
                                            fuzzy_score(&query_lower, &rel_text).map(|s| s / 4)
                                        }
                                    }
                                };
                                if let Some(score) = score
                                    && reserve_result(&stats)
                                {
                                    pending_results.push(NavigatorResult {
                                        path: path.clone(),
                                        name: name.clone(),
                                        is_dir,
                                        match_kind: NavigatorMatch::Name,
                                        line: None,
                                        snippet: None,
                                        score,
                                    });
                                }
                                if request.mode == NavigatorMode::Content
                                    && file_type.is_file()
                                    && !is_symlink
                                    && let Some(result) = search_file_content(
                                        &path,
                                        &name,
                                        &request.query,
                                        &stats,
                                        is_stopped,
                                    )
                                    && reserve_result(&stats)
                                {
                                    pending_results.push(result);
                                }
                            }
                            if let Some(delay) = request.test_delay_per_entry {
                                thread::sleep(delay);
                            }
                            if is_dir && !is_symlink {
                                if depth < MAX_DEPTH {
                                    let (lock, cv) = &*queue;
                                    if let Ok(mut q) = lock.lock() {
                                        q.stack.push((path, depth + 1));
                                        cv.notify_one();
                                    }
                                } else {
                                    stats.note_truncated(&format!(
                                        "depth limit ({MAX_DEPTH}) reached"
                                    ));
                                }
                            }
                            local_since_progress += 1;
                            if pending_results.len() >= 16 {
                                let batch = std::mem::take(&mut pending_results);
                                if !emitter.send(NavigatorEvent::Batch {
                                    request_id,
                                    results: batch,
                                    done: false,
                                }) {
                                    break;
                                }
                            }
                            if local_since_progress >= 128 {
                                local_since_progress = 0;
                                let _ = emitter.send(NavigatorEvent::Progress {
                                    request_id,
                                    scanned_entries: stats.entries.load(Ordering::Relaxed),
                                    scanned_bytes: stats.bytes.load(Ordering::Relaxed),
                                    results: stats.results.load(Ordering::Relaxed),
                                    truncated: stats.truncated(),
                                });
                            }
                            if stats.entries.load(Ordering::Relaxed) >= MAX_ENTRIES {
                                break;
                            }
                        }
                    }
                    let (lock, cv) = &*queue;
                    if let Ok(mut q) = lock.lock() {
                        q.active = q.active.saturating_sub(1);
                        if q.stack.is_empty() && q.active == 0 {
                            cv.notify_all();
                        }
                    }
                }
                if !pending_results.is_empty() && !is_stopped() {
                    let _ = emitter.send(NavigatorEvent::Batch {
                        request_id,
                        results: pending_results,
                        done: true,
                    });
                }
            });
        }
    });
    let was_cancelled = is_stopped();
    let _ = emitter.send(NavigatorEvent::Finished {
        request_id,
        scanned_entries: stats.entries.load(Ordering::Relaxed),
        scanned_bytes: stats.bytes.load(Ordering::Relaxed),
        results: stats.results.load(Ordering::Relaxed),
        truncated: stats.truncated(),
        cancelled: was_cancelled,
    });
}

fn reserve_result(stats: &SharedStats) -> bool {
    let mut current = stats.results.load(Ordering::Relaxed);
    loop {
        if current >= MAX_RESULTS {
            stats.note_truncated(&format!("result limit ({MAX_RESULTS}) reached"));
            return false;
        }
        match stats.results.compare_exchange_weak(
            current,
            current + 1,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return true,
            Err(next) => current = next,
        }
    }
}

fn search_file_content(
    path: &Path,
    name: &OsStr,
    query: &str,
    stats: &SharedStats,
    is_stopped: impl Fn() -> bool,
) -> Option<NavigatorResult> {
    if is_stopped() {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_CONTENT_FILE_BYTES {
        return None;
    }
    let len = meta.len();
    let prev = stats.bytes.fetch_add(len, Ordering::Relaxed);
    if prev.saturating_add(len) > MAX_SCAN_BYTES {
        stats.note_truncated(&format!(
            "content scan byte limit ({MAX_SCAN_BYTES}) reached"
        ));
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_CONTENT_FILE_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.iter().take(8192).any(|&b| b == 0) {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    let query_lower = query.to_lowercase();
    if query_lower.is_empty() {
        return None;
    }
    let haystack_lower = text.to_lowercase();
    let index = haystack_lower.find(&query_lower)?;
    // Locate the matching line from the byte/char position in lowercased text.
    let prefix = &haystack_lower[..index];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() as u64 + 1;
    let line_start = prefix.rfind('\n').map(|p| p + 1).unwrap_or(0);
    let original_line = text
        .split('\n')
        .nth(line.saturating_sub(1) as usize)
        .unwrap_or("");
    let _ = line_start;
    let mut snippet: String = original_line
        .trim()
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(180)
        .collect();
    if original_line.trim().chars().count() > 180 {
        snippet.push('…');
    }
    if is_stopped() {
        return None;
    }
    Some(NavigatorResult {
        path: path.to_path_buf(),
        name: name.to_os_string(),
        is_dir: false,
        match_kind: NavigatorMatch::Content,
        line: Some(line),
        snippet: Some(snippet),
        score: 2000,
    })
}

fn is_hidden(name: &OsStr) -> bool {
    name.as_bytes().first() == Some(&b'.')
}

fn excluded(name: &OsStr, patterns: &[String]) -> bool {
    let text = String::from_utf8_lossy(name.as_bytes());
    patterns.iter().any(|pattern| {
        if pattern.is_empty() {
            false
        } else if pattern.contains('*') || pattern.contains('?') {
            wildcard_match(pattern, &text)
        } else {
            pattern == text.as_ref()
        }
    })
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut mark = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Fuzzy subsequence score: higher is better. Returns None if query is not a
/// case-insensitive subsequence of candidate. Contiguous matches, word
/// boundaries and shorter paths score higher.
pub fn fuzzy_score(query_lower: &str, candidate: &str) -> Option<i32> {
    if query_lower.is_empty() {
        return None;
    }
    let q: Vec<char> = query_lower.chars().collect();
    let cand: Vec<char> = candidate.to_lowercase().chars().collect();
    if q.len() > cand.len() {
        return None;
    }
    let mut qi = 0usize;
    let mut score = 0i32;
    let mut last_match: Option<usize> = None;
    for (ci, ch) in cand.iter().enumerate() {
        if qi >= q.len() {
            break;
        }
        if *ch == q[qi] {
            let mut add = 80;
            if let Some(last) = last_match {
                if ci == last + 1 {
                    add += 70;
                } else {
                    add -= ((ci - last - 1).min(20) as i32) * 5;
                }
            }
            if ci == 0
                || matches!(
                    cand.get(ci.saturating_sub(1)),
                    Some('/') | Some('_') | Some('-') | Some('.') | Some(' ') | Some(':')
                )
            {
                add += 60;
            }
            if qi == q.len() - 1 {
                add += 20;
            }
            score += add;
            last_match = Some(ci);
            qi += 1;
        }
    }
    if qi == q.len() {
        let len_penalty = (cand.len().saturating_sub(q.len()) as i32 / 4).min(120);
        Some((score - len_penalty).max(1))
    } else {
        None
    }
}

/// Sort/deduplicate incremental results for display. Pure UI-side ordering,
/// no filesystem access.
pub fn sort_results(results: &mut Vec<NavigatorResult>) {
    results.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.path.cmp(&b.path)));
    results.dedup_by(|a, b| a.path == b.path && a.match_kind == b.match_kind);
}

/// Trim a queue of completed results to the configured bound, keeping the
/// highest-scoring entries. Used by UI state and tests.
pub fn trim_results(results: &mut Vec<NavigatorResult>) {
    if results.len() > MAX_RESULTS {
        results.sort_by_key(|r| std::cmp::Reverse(r.score));
        results.truncate(MAX_RESULTS);
    }
    sort_results(results);
}

/// Helper for tests/UI: whether a node result should be ignored for mutation
/// authority. Navigator results are never used as mutation targets.
pub fn is_mutation_authority(_result: &NavigatorResult) -> bool {
    false
}
