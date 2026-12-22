//! Bounded background directory enumeration and off-UI-thread sorting.
//!
//! One worker thread performs all `read_dir`/`lstat` work and computes sort
//! permutations; the UI thread never walks the filesystem and never sorts
//! large directories. Entries arrive in bounded batches tagged with the
//! request generation. Navigation increments the generation; stale requests
//! stop at the next entry and stale messages are ignored by the caller.
//! Results flow through a bounded channel so a slow consumer applies
//! backpressure instead of letting memory grow without limit.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::{Entry, EntryMeta, ScanError, SortKey, SortSpec, build_entry, sorted_order};

/// Maximum entries carried by one batch.
pub const BATCH_SIZE: usize = 256;
/// Maximum time the worker holds a partial batch before flushing it, so even
/// huge directories produce a first usable batch quickly.
pub const BATCH_INTERVAL: Duration = Duration::from_millis(4);
/// Bounded result queue between worker and UI.
pub const RESULT_QUEUE_CAPACITY: usize = 24;

#[derive(Debug)]
enum WorkerRequest {
    Scan {
        generation: u64,
        path: PathBuf,
        sort: SortSpec,
    },
    /// Re-sort the most recently completed scan on the worker thread for a
    /// newer user sort preference without re-reading the filesystem.
    Sort {
        generation: u64,
        request_id: u64,
        sort: SortSpec,
    },
}

/// Messages sent from the scan worker to the UI.
#[derive(Debug)]
pub enum ScanMessage {
    DirMeta {
        generation: u64,
        meta: Option<EntryMeta>,
    },
    Batch {
        generation: u64,
        entries: Vec<Entry>,
    },
    Complete {
        generation: u64,
        outcome: ScanOutcome,
    },
    /// A worker-computed permutation for a requested sort preference.
    Sorted {
        generation: u64,
        request_id: u64,
        sort: SortSpec,
        order: Vec<u32>,
    },
}

impl ScanMessage {
    /// Scan generation carried by every message variant, used for centralized
    /// active/inactive/stale routing before dispatching the payload.
    pub fn generation(&self) -> u64 {
        match self {
            ScanMessage::DirMeta { generation, .. }
            | ScanMessage::Batch { generation, .. }
            | ScanMessage::Complete { generation, .. }
            | ScanMessage::Sorted { generation, .. } => *generation,
        }
    }
}

/// Final state of one scan. `fatal` means `read_dir` itself failed, so no
/// entries exist and the directory is unreadable/missing rather than empty.
/// `partial` means iteration stopped after some entries were produced.
/// `order` is the permutation for the scan's requested sort, computed on the
/// worker thread so the UI does not sort 100k rows on its first paint.
#[derive(Debug, Clone, Default)]
pub struct ScanOutcome {
    pub fatal: Option<ScanError>,
    pub partial: Option<ScanError>,
    pub order: Option<Vec<u32>>,
}

struct Emitter {
    results: SyncSender<ScanMessage>,
    wake_pending: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Emitter {
    fn send(&self, message: ScanMessage) -> bool {
        if self.results.send(message).is_err() {
            return false;
        }
        if !self.wake_pending.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
        true
    }
}

/// Handle held by the UI thread. Dropping it closes the request channel and
/// the result receiver, which lets the worker exit.
pub struct ScanClient {
    requests: Sender<WorkerRequest>,
    results: Receiver<ScanMessage>,
    latest: Arc<AtomicU64>,
    wake_pending: Arc<AtomicBool>,
    _worker: JoinHandle<()>,
}

impl ScanClient {
    /// Spawn the single scan worker. `wake` is invoked (coalesced) after a
    /// message is queued so the caller can wake its event loop.
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (request_tx, request_rx) = channel::<WorkerRequest>();
        let (result_tx, result_rx) = sync_channel::<ScanMessage>(RESULT_QUEUE_CAPACITY);
        let latest = Arc::new(AtomicU64::new(0));
        let wake_pending = Arc::new(AtomicBool::new(false));

        let worker_latest = Arc::clone(&latest);
        let worker_wake_pending = Arc::clone(&wake_pending);
        let worker_wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let worker = thread::Builder::new()
            .name("zet-files-scan".to_string())
            .spawn(move || {
                let emitter = Emitter {
                    results: result_tx,
                    wake_pending: worker_wake_pending,
                    wake: worker_wake,
                };
                // Sort keys for the most recent completed generation, retained
                // so header sort changes are computed off the UI thread.
                let mut last_keys: Option<(u64, Vec<SortKey>)> = None;
                while let Ok(request) = request_rx.recv() {
                    match request {
                        WorkerRequest::Scan {
                            generation,
                            path,
                            sort,
                        } => {
                            if generation != worker_latest.load(Ordering::Acquire) {
                                continue;
                            }
                            // Free the previous directory's keys before scanning.
                            last_keys = None;
                            let is_current = || worker_latest.load(Ordering::Acquire) == generation;
                            let mut emit = |message: ScanMessage| emitter.send(message);
                            let mut no_hook = |_: &Path, _: &std::ffi::OsStr, _: usize| {};
                            if let Some((outcome, keys)) = scan_core(
                                &path,
                                generation,
                                &is_current,
                                sort,
                                &mut emit,
                                &mut no_hook,
                            ) && outcome.fatal.is_none()
                                && worker_latest.load(Ordering::Acquire) == generation
                            {
                                // Reorder the retained keys into the display
                                // order the UI applies, so later sort requests
                                // index the UI's current entry order.
                                let ordered_keys = match &outcome.order {
                                    Some(order) => apply_order_to_keys(&keys, order),
                                    None => keys,
                                };
                                last_keys = Some((generation, ordered_keys));
                            }
                        }
                        WorkerRequest::Sort {
                            generation,
                            request_id,
                            sort,
                        } => {
                            if let Some((keys_generation, keys)) = &mut last_keys
                                && *keys_generation == generation
                            {
                                let order = sorted_order(keys, sort);
                                let reordered = apply_order_to_keys(keys, &order);
                                *keys = reordered;
                                if !emitter.send(ScanMessage::Sorted {
                                    generation,
                                    request_id,
                                    sort,
                                    order,
                                }) {
                                    break;
                                }
                            }
                        }
                    }
                }
            })
            .expect("spawn scan worker");

        Self {
            requests: request_tx,
            results: result_rx,
            latest,
            wake_pending,
            _worker: worker,
        }
    }

    /// Request a scan for `generation` with the desired sort. The newest
    /// generation wins: older queued or running scans are abandoned.
    pub fn request(&self, generation: u64, path: PathBuf, sort: SortSpec) {
        self.latest.store(generation, Ordering::Release);
        let _ = self.requests.send(WorkerRequest::Scan {
            generation,
            path,
            sort,
        });
    }

    /// Ask the worker to compute a new permutation for the most recently
    /// completed scan of `generation`. Stale generations / request ids are
    /// ignored by the caller.
    pub fn request_sort(&self, generation: u64, request_id: u64, sort: SortSpec) {
        let _ = self.requests.send(WorkerRequest::Sort {
            generation,
            request_id,
            sort,
        });
    }

    /// Mark the wake notification handled. Call once before draining.
    pub fn begin_drain(&self) {
        self.wake_pending.store(false, Ordering::Release);
    }

    /// Non-blocking receive of the next scan message.
    pub fn try_recv(&self) -> Option<ScanMessage> {
        self.results.try_recv().ok()
    }

    /// Blocking receive with timeout, used by headless tests.
    #[cfg(test)]
    pub fn recv_timeout(&self, timeout: Duration) -> Option<ScanMessage> {
        self.results.recv_timeout(timeout).ok()
    }
}

/// Reorder retained sort keys to match a permutation (`order[new] = old`)
/// applied to the UI entries.
fn apply_order_to_keys(keys: &[SortKey], order: &[u32]) -> Vec<SortKey> {
    let mut out = Vec::with_capacity(keys.len());
    for &old in order {
        if let Some(key) = keys.get(old as usize) {
            out.push(key.clone());
        }
    }
    out
}

/// Core scan loop, generic over message delivery and cancellation so tests
/// can drive it deterministically. Returns the outcome plus the sort keys for
/// the completed scan, or `None` when cancelled or when the consumer stopped
/// accepting messages.
fn scan_core(
    path: &Path,
    generation: u64,
    is_current: &dyn Fn() -> bool,
    sort: SortSpec,
    emit: &mut dyn FnMut(ScanMessage) -> bool,
    after_entry: &mut dyn FnMut(&Path, &std::ffi::OsStr, usize),
) -> Option<(ScanOutcome, Vec<SortKey>)> {
    if !is_current() {
        return None;
    }
    let read_dir = match std::fs::read_dir(path) {
        Ok(read_dir) => read_dir,
        Err(err) => {
            let outcome = ScanOutcome {
                fatal: Some(ScanError::from_io(&err)),
                partial: None,
                order: None,
            };
            if emit(ScanMessage::Complete {
                generation,
                outcome: outcome.clone(),
            }) {
                return Some((outcome, Vec::new()));
            }
            return None;
        }
    };
    let dir_meta = std::fs::metadata(path)
        .ok()
        .map(|meta| EntryMeta::from_metadata(&meta));
    if !emit(ScanMessage::DirMeta {
        generation,
        meta: dir_meta,
    }) {
        return None;
    }

    let mut batch: Vec<Entry> = Vec::with_capacity(BATCH_SIZE);
    let mut keys: Vec<SortKey> = Vec::new();
    let mut partial: Option<ScanError> = None;
    let mut last_flush = Instant::now();

    for item in read_dir {
        if !is_current() {
            return None;
        }
        match item {
            Ok(dir_entry) => {
                let entry = build_entry(&dir_entry);
                let index = keys.len();
                after_entry(path, &entry.name, index);
                keys.push(SortKey::from_entry(&entry));
                batch.push(entry);
                if batch.len() >= BATCH_SIZE || last_flush.elapsed() >= BATCH_INTERVAL {
                    let entries = std::mem::replace(&mut batch, Vec::with_capacity(BATCH_SIZE));
                    if !emit(ScanMessage::Batch {
                        generation,
                        entries,
                    }) {
                        return None;
                    }
                    last_flush = Instant::now();
                }
            }
            Err(err) => {
                partial = Some(ScanError::from_io(&err));
                break;
            }
        }
    }
    if !is_current() {
        return None;
    }
    if !batch.is_empty() {
        let entries = std::mem::take(&mut batch);
        if !emit(ScanMessage::Batch {
            generation,
            entries,
        }) {
            return None;
        }
    }
    if !is_current() {
        return None;
    }
    let order = sorted_order(&keys, sort);
    let outcome = ScanOutcome {
        fatal: None,
        partial,
        order: Some(order),
    };
    if emit(ScanMessage::Complete {
        generation,
        outcome: outcome.clone(),
    }) {
        Some((outcome, keys))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::{EntryKind, ScanErrorKind};
    use std::ffi::{OsStr, OsString};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicUsize;

    fn collect(path: &Path) -> Vec<ScanMessage> {
        let mut messages = Vec::new();
        let mut emit = |message: ScanMessage| {
            messages.push(message);
            true
        };
        let mut no_hook = |_: &Path, _: &OsStr, _: usize| {};
        let _ = scan_core(
            path,
            1,
            &|| true,
            SortSpec::default(),
            &mut emit,
            &mut no_hook,
        );
        messages
    }

    fn outcome(messages: &[ScanMessage]) -> ScanOutcome {
        messages
            .iter()
            .rev()
            .find_map(|m| match m {
                ScanMessage::Complete { outcome, .. } => Some(outcome.clone()),
                _ => None,
            })
            .expect("Complete message")
    }

    fn flatten(messages: &[ScanMessage]) -> Vec<Entry> {
        let mut entries = Vec::new();
        for message in messages {
            if let ScanMessage::Batch { entries: batch, .. } = message {
                entries.extend(batch.iter().cloned());
            }
        }
        entries
    }

    #[test]
    fn empty_directory_is_loaded_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let messages = collect(dir.path());
        let outcome = outcome(&messages);
        assert!(outcome.fatal.is_none());
        assert!(outcome.partial.is_none());
        assert_eq!(outcome.order.as_ref().unwrap().len(), 0);
        assert!(flatten(&messages).is_empty());
        let dir_meta = messages.iter().find_map(|m| match m {
            ScanMessage::DirMeta { meta, .. } => Some(*meta),
            _ => None,
        });
        assert!(
            dir_meta.flatten().is_some(),
            "directory's own metadata present"
        );
    }

    #[test]
    fn missing_path_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("does-not-exist");
        let messages = collect(&missing);
        let outcome = outcome(&messages);
        let fatal = outcome.fatal.expect("fatal error");
        assert_eq!(fatal.kind, ScanErrorKind::NotFound);
        assert!(flatten(&messages).is_empty());
    }

    #[test]
    fn file_path_is_not_a_directory() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("plain.txt");
        std::fs::write(&file, b"x").unwrap();
        let messages = collect(&file);
        let fatal = outcome(&messages).fatal.expect("fatal error");
        assert_eq!(fatal.kind, ScanErrorKind::NotADirectory);
    }

    #[test]
    fn permission_denied_is_distinct_from_empty() {
        if unsafe { libc::geteuid() } == 0 {
            eprintln!("skipping permission test as root");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let messages = collect(&locked);
        let fatal = outcome(&messages).fatal.expect("fatal error");
        assert_eq!(fatal.kind, ScanErrorKind::PermissionDenied);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn non_utf8_and_unicode_names_keep_raw_identity() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let raw = OsString::from_vec(b"bad\xffname\xfe.txt".to_vec());
        std::fs::write(dir.path().join(&raw), b"data").unwrap();
        let jp = "日本語のファイル.txt";
        std::fs::write(dir.path().join(jp), b"data").unwrap();
        std::fs::write(dir.path().join("line\nbreak"), b"data").unwrap();
        symlink("missing-target", dir.path().join("dangling")).unwrap();

        let entries = flatten(&collect(dir.path()));
        let bad = entries
            .iter()
            .find(|e| e.name.as_bytes() == b"bad\xffname\xfe.txt")
            .expect("raw byte name preserved");
        assert_eq!(bad.display_name(), "bad\\xffname\\xfe.txt");
        assert_eq!(bad.kind, EntryKind::File);
        assert_eq!(bad.meta.unwrap().len, 4);

        let jp_entry = entries
            .iter()
            .find(|e| e.name == OsStr::new(jp))
            .expect("unicode name");
        assert_eq!(jp_entry.display_name(), jp);

        let line = entries
            .iter()
            .find(|e| e.name.as_bytes() == b"line\nbreak")
            .expect("control char name");
        assert_eq!(line.display_name(), "line\\nbreak");

        let dangling = entries.iter().find(|e| e.name == "dangling").unwrap();
        assert_eq!(dangling.kind, EntryKind::Symlink);
        assert_eq!(dangling.kind_label, "Symbolic link");
        assert_eq!(
            dangling.link_target.as_deref(),
            Some(OsStr::new("missing-target"))
        );
        assert!(dangling.meta.is_some(), "lstat metadata of the link itself");
    }

    #[test]
    fn symlinks_are_not_followed_or_recursed() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("inside.txt"), b"x").unwrap();
        symlink(&real, dir.path().join("link_dir")).unwrap();
        symlink(".", dir.path().join("loop")).unwrap();
        symlink("/definitely/not/here", dir.path().join("dangling")).unwrap();

        let entries = flatten(&collect(dir.path()));
        assert_eq!(entries.len(), 4, "only direct children are enumerated");
        for name in ["link_dir", "loop", "dangling"] {
            let entry = entries.iter().find(|e| e.name == name).unwrap();
            assert_eq!(entry.kind, EntryKind::Symlink, "{name}");
        }
        let link = entries.iter().find(|e| e.name == "link_dir").unwrap();
        assert_eq!(link.link_target.as_deref(), Some(real.as_os_str()));
    }

    #[test]
    fn disappearing_entry_during_scan_keeps_scan_alive() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a_first.txt"), b"a").unwrap();
        std::fs::write(dir.path().join("b_vanish.txt"), b"b").unwrap();

        // Directory iteration order is not defined, so after the first entry
        // is scanned delete whichever file has not been seen yet.
        let mut deleted_name: Option<OsString> = None;
        let mut messages = Vec::new();
        let mut emit = |message: ScanMessage| {
            messages.push(message);
            true
        };
        let mut hook = |dir: &Path, name: &OsStr, index: usize| {
            if index == 0 {
                let other = if name == OsStr::new("a_first.txt") {
                    "b_vanish.txt"
                } else {
                    "a_first.txt"
                };
                deleted_name = Some(OsString::from(other));
                let _ = std::fs::remove_file(dir.join(other));
            }
        };
        let result = scan_core(
            dir.path(),
            7,
            &|| true,
            SortSpec::default(),
            &mut emit,
            &mut hook,
        );
        assert!(result.is_some());
        let outcome = outcome(&messages);
        assert!(outcome.fatal.is_none());
        assert!(outcome.partial.is_none());
        let entries = flatten(&messages);
        let vanished_name = deleted_name.expect("hook ran");
        let vanished = entries
            .iter()
            .find(|e| e.name == vanished_name)
            .expect("entry still observed from the directory buffer");
        assert!(vanished.meta.is_none(), "metadata honestly unknown");
        let survivor_name = if vanished_name == "a_first.txt" {
            "b_vanish.txt"
        } else {
            "a_first.txt"
        };
        let survivor = entries.iter().find(|e| e.name == survivor_name).unwrap();
        assert_eq!(survivor.meta.unwrap().len, 1);
    }

    #[test]
    fn scan_cancels_when_generation_changes() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..600 {
            std::fs::write(dir.path().join(format!("f{i:04}.txt")), b"").unwrap();
        }
        let current = AtomicBool::new(true);
        let mut complete_seen = false;
        let mut batches = 0;
        let mut emit = |message: ScanMessage| {
            match &message {
                ScanMessage::Batch { .. } => {
                    batches += 1;
                    // Simulate navigation after the first batch.
                    current.store(false, Ordering::Release);
                }
                ScanMessage::Complete { .. } => complete_seen = true,
                _ => {}
            }
            true
        };
        let mut no_hook = |_: &Path, _: &OsStr, _: usize| {};
        let result = scan_core(
            dir.path(),
            1,
            &|| current.load(Ordering::Acquire),
            SortSpec::default(),
            &mut emit,
            &mut no_hook,
        );
        assert!(result.is_none(), "stale scan returns no outcome");
        assert!(!complete_seen, "stale scan never reports completion");
        assert_eq!(batches, 1, "worker stops after the in-flight batch");
    }

    fn drain_until_complete(
        client: &ScanClient,
        generation: u64,
    ) -> (Vec<ScanMessage>, ScanOutcome) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut messages = Vec::new();
        loop {
            assert!(Instant::now() < deadline, "timed out waiting for scan");
            let message = client
                .recv_timeout(Duration::from_millis(500))
                .expect("scan message");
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
                    .unwrap();
                return (messages, outcome);
            }
        }
    }

    #[test]
    fn worker_streams_bounded_batches_in_default_order() {
        let dir = tempfile::tempdir().unwrap();
        let total = BATCH_SIZE * 2 + 37;
        for i in 0..total {
            let name = format!("file-{i:04}.txt");
            std::fs::write(dir.path().join(&name), b"x").unwrap();
        }
        std::fs::create_dir(dir.path().join("zeta-dir")).unwrap();
        std::fs::create_dir(dir.path().join("alpha-dir")).unwrap();

        let wakes = Arc::new(AtomicUsize::new(0));
        let wake_counter = Arc::clone(&wakes);
        let client = ScanClient::spawn(move || {
            wake_counter.fetch_add(1, Ordering::Relaxed);
        });
        client.request(42, dir.path().to_path_buf(), SortSpec::default());
        let (messages, outcome) = drain_until_complete(&client, 42);
        assert!(wakes.load(Ordering::Relaxed) >= 1, "worker woke the UI");
        assert!(outcome.fatal.is_none());
        for message in &messages {
            if let ScanMessage::Batch { entries, .. } = message {
                assert!(entries.len() <= BATCH_SIZE, "batch is bounded");
            }
        }
        let arrival = flatten(&messages);
        assert_eq!(arrival.len(), total + 2);
        let order = outcome.order.expect("default order");
        assert_eq!(order.len(), arrival.len());
        let names: Vec<&OsStr> = order
            .iter()
            .take(3)
            .map(|&i| arrival[i as usize].name.as_os_str())
            .collect();
        assert_eq!(
            names,
            vec![
                OsStr::new("alpha-dir"),
                OsStr::new("zeta-dir"),
                OsStr::new("file-0000.txt")
            ]
        );
    }

    #[test]
    fn newer_generation_wins_over_rapid_requests() {
        let big = tempfile::tempdir().unwrap();
        for i in 0..1500 {
            std::fs::write(big.path().join(format!("f{i:04}.txt")), b"").unwrap();
        }
        let small = tempfile::tempdir().unwrap();
        std::fs::write(small.path().join("only.txt"), b"").unwrap();

        let client = ScanClient::spawn(|| {});
        // Queue a large scan first, then immediately supersede it.
        client.request(1, big.path().to_path_buf(), SortSpec::default());
        client.request(2, small.path().to_path_buf(), SortSpec::default());
        let (messages, outcome) = drain_until_complete(&client, 2);
        assert!(outcome.fatal.is_none());
        let entries: Vec<Entry> = messages
            .iter()
            .filter_map(|m| match m {
                ScanMessage::Batch {
                    generation: 2,
                    entries,
                } => Some(entries.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "only.txt");
        assert!(
            !messages
                .iter()
                .any(|m| matches!(m, ScanMessage::Complete { generation: 1, .. })),
            "stale generation never completes"
        );
    }

    #[test]
    fn worker_computes_scan_and_followup_sorts_off_ui_thread() {
        let dir = tempfile::tempdir().unwrap();
        for (name, size) in [("beta.txt", 30u64), ("alpha.txt", 10), ("gamma.txt", 20)] {
            std::fs::write(dir.path().join(name), vec![b'x'; size as usize]).unwrap();
        }
        std::fs::create_dir(dir.path().join("folder")).unwrap();

        let client = ScanClient::spawn(|| {});
        // Scan with size-descending requested up front.
        let size_desc = SortSpec {
            column: crate::fs::SortColumn::Size,
            descending: true,
        };
        client.request(100, dir.path().to_path_buf(), size_desc);
        let (messages, outcome) = drain_until_complete(&client, 100);
        assert!(outcome.fatal.is_none());
        let arrival = flatten(&messages);
        let order = outcome.order.expect("scan order");
        let scan_names: Vec<String> = order
            .iter()
            .map(|&i| arrival[i as usize].display_name())
            .collect();
        assert_eq!(
            scan_names,
            vec!["folder", "beta.txt", "gamma.txt", "alpha.txt"]
        );

        // Follow-up sort request for the same generation: directories first,
        // then name ascending, no filesystem rescan.
        let type_spec = SortSpec::default();
        client.request_sort(100, 7, type_spec);
        let deadline = Instant::now() + Duration::from_secs(5);
        let sorted = loop {
            assert!(Instant::now() < deadline, "timed out waiting for Sorted");
            client.begin_drain();
            let mut found = None;
            while let Some(message) = client.try_recv() {
                if let ScanMessage::Sorted {
                    generation,
                    request_id,
                    sort,
                    order,
                } = message
                {
                    assert_eq!(generation, 100);
                    assert_eq!(sort, type_spec);
                    found = Some((request_id, order));
                }
            }
            if let Some(found) = found {
                break found;
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(sorted.0, 7);
        let sorted_names: Vec<String> = sorted
            .1
            .iter()
            .map(|&i| scan_names[i as usize].clone())
            .collect();
        assert_eq!(
            sorted_names,
            vec!["folder", "alpha.txt", "beta.txt", "gamma.txt"]
        );

        // A second sort request indexes the updated display order.
        let size_asc = SortSpec {
            column: crate::fs::SortColumn::Size,
            descending: false,
        };
        client.request_sort(100, 8, size_asc);
        let deadline = Instant::now() + Duration::from_secs(5);
        let second = loop {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for second Sorted"
            );
            client.begin_drain();
            let mut found = None;
            while let Some(message) = client.try_recv() {
                if let ScanMessage::Sorted {
                    request_id, order, ..
                } = message
                    && request_id == 8
                {
                    found = Some(order);
                }
            }
            if let Some(order) = found {
                break order;
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        let second_names: Vec<String> = second
            .iter()
            .map(|&i| sorted_names[i as usize].clone())
            .collect();
        assert_eq!(
            second_names,
            vec!["folder", "alpha.txt", "gamma.txt", "beta.txt"]
        );

        // Two queued sort requests must return permutations relative to the
        // evolving key order so applying both sequentially lands on the last.
        client.request_sort(100, 10, size_desc);
        client.request_sort(100, 11, size_asc);
        let mut names_now = second_names;
        let mut got = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while got.len() < 2 {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for queued Sorted"
            );
            client.begin_drain();
            while let Some(message) = client.try_recv() {
                if let ScanMessage::Sorted {
                    request_id, order, ..
                } = message
                    && matches!(request_id, 10 | 11)
                {
                    let next: Vec<String> = order
                        .iter()
                        .map(|&i| names_now[i as usize].clone())
                        .collect();
                    names_now = next;
                    got.push(request_id);
                }
            }
            if got.len() < 2 {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert_eq!(got, vec![10, 11], "permutations arrive in request order");
        assert_eq!(
            names_now,
            vec!["folder", "alpha.txt", "gamma.txt", "beta.txt"]
        );

        // A sort request for a stale generation is ignored (no message).
        client.request_sort(99, 9, size_desc);
        std::thread::sleep(Duration::from_millis(30));
        client.begin_drain();
        while let Some(message) = client.try_recv() {
            assert!(
                !matches!(message, ScanMessage::Sorted { request_id: 9, .. }),
                "stale generation sort must be ignored"
            );
        }
    }
}
