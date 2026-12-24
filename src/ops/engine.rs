//! Asynchronous safe operation engine: bounded queue + single operation
//! worker thread, persistent journal, conflict resolution, progress events.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::archive::{self, ArchiveEntry, ArchiveEntryKind, ArchiveLimits};
use super::fsops::{
    self, FaultConfig, StagedCopy, StatInfo, lstat_info, path_is_within, unique_name,
    validate_new_name,
};
use super::journal::{self, Journal};
use super::preconditions::{
    ContentFingerprint, MAX_PRECONDITION_HASH_BYTES, OperationPreconditions,
    RecoveryDestinationCondition,
};
use super::trash;
use super::{
    ConflictPolicy, ItemOutcome, JobProgress, JobState, JournalRecord, OpEvent, OperationKind,
    OperationReceipt, OperationRequest, ReceiptItem, RecoveryFingerprint, encode_path, now_unix_ms,
    state_dir,
};

const COMMAND_QUEUE_CAPACITY: usize = 64;
const EVENT_QUEUE_CAPACITY: usize = 512;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictChoice {
    Replace,
    Skip,
    KeepBoth,
}

impl ConflictChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Replace => "Replace",
            Self::Skip => "Skip",
            Self::KeepBoth => "Keep Both",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConflictDecision {
    pub choice: ConflictChoice,
    pub apply_to_remaining: bool,
}

#[derive(Debug, Clone)]
pub struct ConflictPrompt {
    pub job_id: u64,
    pub conflict_id: u64,
    pub item_index: usize,
    pub total_items: usize,
    pub source: PathBuf,
    pub target: PathBuf,
    pub source_is_dir: bool,
    pub source_label: String,
    pub target_label: String,
    pub kind: OperationKind,
}

enum WorkerCommand {
    Submit {
        job_id: u64,
        request: Box<OperationRequest>,
    },
    ListTrash {
        request_id: u64,
    },
}

#[derive(Clone)]
struct Emitter {
    results: SyncSender<OpEvent>,
    wake_pending: Arc<AtomicBool>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Emitter {
    fn send(&self, event: OpEvent) -> bool {
        if self.results.send(event).is_err() {
            return false;
        }
        if !self.wake_pending.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
        true
    }
}

type ConflictRegistry = Arc<(Mutex<HashMap<(u64, u64), ConflictDecision>>, Condvar)>;

/// UI-side handle to the operations worker. All methods are non-blocking;
/// submissions are rejected honestly when the bounded queue is full.
pub struct OperationEngine {
    commands: SyncSender<WorkerCommand>,
    events: Receiver<OpEvent>,
    next_job: AtomicU64,
    cancels: Arc<Mutex<HashMap<u64, Arc<AtomicBool>>>>,
    conflicts: ConflictRegistry,
    wake_pending: Arc<AtomicBool>,
    _worker: JoinHandle<()>,
}

/// Test-only deterministic fault-injection configuration. Never set by the
/// real application constructor.
#[doc(hidden)]
#[derive(Clone, Default)]
pub struct TestFaults {
    pub copy_delay: Option<Duration>,
    pub write_fail_after: Option<u64>,
    pub fail_journal_call: Option<u32>,
    pub post_publish_delay: Option<Duration>,
    pub fail_exchange_call: Option<u32>,
    pub simulate_exchange_race: bool,
    pub batch_rename_delay: Option<Duration>,
}

#[derive(Clone, Default)]
struct EngineConfig {
    copy_delay: Option<Duration>,
    write_fail_after: Option<u64>,
    fail_journal_call: Option<u32>,
    post_publish_delay: Option<Duration>,
    fail_exchange_call: Option<u32>,
    simulate_exchange_race: bool,
    batch_rename_delay: Option<Duration>,
}

impl From<TestFaults> for EngineConfig {
    fn from(faults: TestFaults) -> Self {
        Self {
            copy_delay: faults.copy_delay,
            write_fail_after: faults.write_fail_after,
            fail_journal_call: faults.fail_journal_call,
            post_publish_delay: faults.post_publish_delay,
            fail_exchange_call: faults.fail_exchange_call,
            simulate_exchange_race: faults.simulate_exchange_race,
            batch_rename_delay: faults.batch_rename_delay,
        }
    }
}

impl OperationEngine {
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self::spawn_with_config(wake, EngineConfig::default())
    }

    /// Deterministic test/probe constructor that slows copy chunks and/or
    /// injects an ENOSPC write failure after N bytes. Never used by the app.
    #[doc(hidden)]
    pub fn spawn_for_tests(
        wake: impl Fn() + Send + Sync + 'static,
        copy_delay: Option<Duration>,
        write_fail_after: Option<u64>,
    ) -> Self {
        Self::spawn_with_config(
            wake,
            EngineConfig {
                copy_delay,
                write_fail_after,
                ..EngineConfig::default()
            },
        )
    }

    /// Deterministic test/probe constructor with additional safety fault
    /// injection (journal failure, post-publish cancel window, exchange races).
    #[doc(hidden)]
    pub fn spawn_for_tests_with_faults(
        wake: impl Fn() + Send + Sync + 'static,
        faults: TestFaults,
    ) -> Self {
        Self::spawn_with_config(wake, faults.into())
    }

    fn spawn_with_config(wake: impl Fn() + Send + Sync + 'static, config: EngineConfig) -> Self {
        let (cmd_tx, cmd_rx) = sync_channel::<WorkerCommand>(COMMAND_QUEUE_CAPACITY);
        let (res_tx, res_rx) = sync_channel::<OpEvent>(EVENT_QUEUE_CAPACITY);
        let wake_pending = Arc::new(AtomicBool::new(false));
        let cancels = Arc::new(Mutex::new(HashMap::new()));
        let conflicts: ConflictRegistry = Arc::new((Mutex::new(HashMap::new()), Condvar::new()));
        let emitter = Emitter {
            results: res_tx,
            wake_pending: Arc::clone(&wake_pending),
            wake: Arc::new(wake),
        };
        let worker_emitter = emitter;
        let worker_cancels = Arc::clone(&cancels);
        let worker_conflicts = Arc::clone(&conflicts);
        let worker = thread::Builder::new()
            .name("zet-files-ops".to_string())
            .spawn(move || {
                worker_loop(
                    cmd_rx,
                    worker_emitter,
                    worker_cancels,
                    worker_conflicts,
                    config,
                )
            })
            .expect("spawn operations worker");
        static ENGINE_SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let now_ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let sequence = ENGINE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let seed = now_ns.rotate_left(17)
            ^ ((std::process::id() as u64) << 32)
            ^ sequence.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        Self {
            commands: cmd_tx,
            events: res_rx,
            next_job: AtomicU64::new(seed),
            cancels,
            conflicts,
            wake_pending,
            _worker: worker,
        }
    }

    /// Queue an operation. The worker plans and executes it asynchronously;
    /// `ConflictPolicy::Ask` pauses on conflicts until `resolve_conflict`.
    pub fn submit(&self, request: OperationRequest) -> Result<u64, String> {
        let job_id = self.next_job.fetch_add(1, Ordering::Relaxed) + 1;
        let cancel = Arc::new(AtomicBool::new(false));
        if let Ok(mut map) = self.cancels.lock() {
            map.insert(job_id, cancel);
        }
        match self.commands.try_send(WorkerCommand::Submit {
            job_id,
            request: Box::new(request),
        }) {
            Ok(()) => Ok(job_id),
            Err(TrySendError::Full(_)) => {
                if let Ok(mut map) = self.cancels.lock() {
                    map.remove(&job_id);
                }
                Err("Operation queue is full; wait for current jobs to finish".to_string())
            }
            Err(TrySendError::Disconnected(_)) => {
                Err("Operation worker is unavailable".to_string())
            }
        }
    }

    pub fn cancel(&self, job_id: u64) {
        if let Ok(map) = self.cancels.lock()
            && let Some(flag) = map.get(&job_id)
        {
            flag.store(true, Ordering::Release);
        }
    }

    pub fn resolve_conflict(&self, job_id: u64, conflict_id: u64, decision: ConflictDecision) {
        let (lock, cv) = &*self.conflicts;
        if let Ok(mut map) = lock.lock() {
            map.insert((job_id, conflict_id), decision);
            cv.notify_all();
        }
    }

    pub fn list_trash(&self, request_id: u64) -> Result<(), String> {
        self.commands
            .try_send(WorkerCommand::ListTrash { request_id })
            .map_err(|_| "Operation worker queue is full".to_string())
    }

    pub fn begin_drain(&self) {
        self.wake_pending.store(false, Ordering::Release);
    }

    pub fn try_recv(&self) -> Option<OpEvent> {
        self.events.try_recv().ok()
    }
}

fn worker_loop(
    commands: Receiver<WorkerCommand>,
    emitter: Emitter,
    cancels: Arc<Mutex<HashMap<u64, Arc<AtomicBool>>>>,
    conflicts: ConflictRegistry,
    config: EngineConfig,
) {
    let jpath = journal::journal_file_path();
    match journal::recover_journal(&jpath) {
        Ok(recovered) => {
            let all = journal::load_receipts(&jpath).unwrap_or_else(|_| recovered.clone());
            if !all.is_empty() {
                let _ = emitter.send(OpEvent::Recovered(all));
            } else if !recovered.is_empty() {
                let _ = emitter.send(OpEvent::Recovered(recovered));
            }
        }
        Err(err) => {
            eprintln!(
                "zet-files: operations journal recovery unavailable ({}): {err}",
                crate::fs::sanitize_os_str(jpath.as_os_str())
            );
        }
    }
    while let Ok(command) = commands.recv() {
        match command {
            WorkerCommand::Submit { job_id, request } => {
                let cancel = cancels
                    .lock()
                    .ok()
                    .and_then(|map| map.get(&job_id).cloned())
                    .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
                let runner = Runner::new(
                    job_id,
                    *request,
                    cancel,
                    emitter.clone(),
                    conflicts.clone(),
                    config.clone(),
                );
                runner.run();
                if let Ok(mut map) = cancels.lock() {
                    map.remove(&job_id);
                }
            }
            WorkerCommand::ListTrash { request_id } => {
                let result = trash::list_trash();
                let _ = emitter.send(OpEvent::TrashList { request_id, result });
            }
        }
    }
}

struct PlanStats {
    bytes: u64,
    entries: u64,
}

struct BatchStaged {
    plan_index: usize,
    source: PathBuf,
    target: PathBuf,
    temp: PathBuf,
    expected: StatInfo,
}

fn uf_find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

fn uf_union(parent: &mut [usize], a: usize, b: usize) {
    let ra = uf_find(parent, a);
    let rb = uf_find(parent, b);
    if ra != rb {
        parent[rb] = ra;
    }
}

struct PlanItem {
    index: usize,
    source: PathBuf,
    target: Option<PathBuf>,
    source_stat: Option<StatInfo>,
    stats: PlanStats,
    plan_error: Option<String>,
    trash_dir: Option<PathBuf>,
    restore_original: Option<PathBuf>,
    archive_entry: Option<ArchiveEntry>,
}

struct JobPlan {
    items: Vec<PlanItem>,
    dest_dir: Option<(PathBuf, StatInfo)>,
    total_bytes: u64,
}

enum ConflictPlan {
    Normal(PathBuf),
    KeptBoth(PathBuf),
    Replace(PathBuf, StatInfo),
    Skip,
}

struct ItemExec {
    outcome: ItemOutcome,
    target: Option<PathBuf>,
    bytes: u64,
    error: Option<String>,
    notes: Vec<String>,
}

impl ItemExec {
    fn failed(error: impl Into<String>) -> Self {
        Self {
            outcome: ItemOutcome::Failed,
            target: None,
            bytes: 0,
            error: Some(error.into()),
            notes: Vec::new(),
        }
    }
}

struct Runner {
    job_id: u64,
    request: OperationRequest,
    cancel: Arc<AtomicBool>,
    emitter: Emitter,
    conflicts: ConflictRegistry,
    policy_override: Option<ConflictChoice>,
    next_conflict: u64,
    journal: Option<Journal>,
    journal_calls: u32,
    exchange_calls: Cell<u32>,
    items: Vec<ReceiptItem>,
    notes: Vec<String>,
    started_ms: u64,
    progress: JobProgress,
    last_emit: Instant,
    tracker: HashMap<(u64, u64), PathBuf>,
    dest_dir: Option<(PathBuf, StatInfo)>,
    preconditions: Option<OperationPreconditions>,
    duplicate_trashed_inodes: HashSet<(u64, u64)>,
    config: EngineConfig,
}

impl Runner {
    fn new(
        job_id: u64,
        request: OperationRequest,
        cancel: Arc<AtomicBool>,
        emitter: Emitter,
        conflicts: ConflictRegistry,
        config: EngineConfig,
    ) -> Self {
        let started_ms = now_unix_ms();
        let kind = request.kind;
        Self {
            job_id,
            request,
            cancel,
            emitter,
            conflicts,
            policy_override: None,
            next_conflict: 1,
            journal: None,
            journal_calls: 0,
            exchange_calls: Cell::new(0),
            items: Vec::new(),
            notes: Vec::new(),
            started_ms,
            progress: JobProgress {
                job_id,
                kind,
                state: JobState::Planning,
                total_items: 0,
                completed_items: 0,
                total_bytes: 0,
                done_bytes: 0,
                current: Some("Planning…".to_string()),
                started_ms,
                errors: Vec::new(),
            },
            last_emit: Instant::now() - PROGRESS_INTERVAL,
            tracker: HashMap::new(),
            dest_dir: None,
            preconditions: None,
            duplicate_trashed_inodes: HashSet::new(),
            config,
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    fn prepare_preconditions(&mut self, req: &OperationRequest) -> Result<(), String> {
        let normalized = req.preconditions.as_ref().map(|p| p.normalize_paths());
        let cancel = Arc::clone(&self.cancel);
        let cancelled = move || cancel.load(Ordering::Acquire);
        let journal_path = super::journal_path();
        match req.kind {
            OperationKind::BatchRename => {
                let pre = match normalized.as_ref() {
                    Some(OperationPreconditions::VerifiedBatchRename(pre)) => pre,
                    Some(_) => {
                        return Err(
                            "operation authorization does not match confirmed batch rename"
                                .to_string(),
                        );
                    }
                    None => {
                        return Err(
                            "batch rename requires a confirmed verified preview; refresh the plan"
                                .to_string(),
                        );
                    }
                };
                if req.sources.len() != pre.entries.len() || req.targets.len() != pre.entries.len()
                {
                    return Err(
                        "batch rename request does not match the confirmed preview".to_string()
                    );
                }
                for (index, entry) in pre.entries.iter().enumerate() {
                    if req.sources.get(index) != Some(&entry.source.path)
                        || req.targets.get(index) != Some(&entry.target)
                    {
                        return Err(
                            "batch rename raw paths changed from the confirmed preview".to_string()
                        );
                    }
                }
                pre.verify_all(&cancelled).map_err(|err| {
                    format!("confirmed batch rename preview is stale; refresh the plan: {err}")
                })?;
            }
            OperationKind::VerifiedDuplicateCleanup => {
                let pre = match normalized.as_ref() {
                    Some(OperationPreconditions::VerifiedDuplicateCleanup(pre)) => pre,
                    Some(_) => {
                        return Err(
                            "operation authorization does not match verified duplicate cleanup"
                                .to_string(),
                        );
                    }
                    None => {
                        return Err(
                            "verified duplicate cleanup is missing its authorized target set"
                                .to_string(),
                        );
                    }
                };
                if req.sources.len() != pre.items.len()
                    || pre
                        .items
                        .iter()
                        .enumerate()
                        .any(|(i, item)| req.sources.get(i) != Some(&item.target.path))
                {
                    return Err(
                        "duplicate cleanup request does not match the authorized cleanup set"
                            .to_string(),
                    );
                }
                pre.verify_all(&cancelled).map_err(|err| {
                    format!("duplicate cleanup authorization is stale or unsafe: {err}")
                })?;
            }
            OperationKind::RecoveryRename => {
                let pre = Self::recovery_precondition(
                    normalized.as_ref(),
                    super::preconditions::RecoveryActionKind::RenameBack,
                    "recovery rename",
                )?;
                if pre.items.len() != 1 || req.sources.len() != 1 {
                    return Err("recovery rename authorization item mismatch".to_string());
                }
                let item = &pre.items[0];
                if req.sources[0] != item.target.path {
                    return Err(
                        "recovery rename source changed from verified authorization".to_string()
                    );
                }
                let RecoveryDestinationCondition::RestoreTo { path, .. } = &item.destination else {
                    return Err("invalid recovery rename destination authorization".to_string());
                };
                let Some(name) = path.file_name() else {
                    return Err("recovery rename original path has no filename".to_string());
                };
                if req.name.as_deref() != Some(name) {
                    return Err("recovery rename destination name mismatch".to_string());
                }
                pre.verify_receipt_binding(&journal_path)
                    .map_err(|err| format!("recovery rename authorization invalid: {err}"))?;
                pre.verify_filesystem(&cancelled)
                    .map_err(|err| format!("recovery rename target/destination changed: {err}"))?;
            }
            OperationKind::RecoveryMove => {
                let pre = Self::recovery_precondition(
                    normalized.as_ref(),
                    super::preconditions::RecoveryActionKind::MoveBack,
                    "recovery move",
                )?;
                if pre.items.len() != 1 || req.sources.len() != 1 {
                    return Err("recovery move authorization item mismatch".to_string());
                }
                let item = &pre.items[0];
                if req.sources[0] != item.target.path {
                    return Err(
                        "recovery move source changed from verified authorization".to_string()
                    );
                }
                let RecoveryDestinationCondition::RestoreTo { path, .. } = &item.destination else {
                    return Err("invalid recovery move destination authorization".to_string());
                };
                let Some(dest_parent) = req.destination.as_ref() else {
                    return Err("recovery move destination folder missing".to_string());
                };
                let Some(name) = item.target.path.file_name() else {
                    return Err("recovery move source has no filename".to_string());
                };
                if dest_parent != &path.parent().map(Path::to_path_buf).unwrap_or_default()
                    || dest_parent.join(name) != *path
                {
                    return Err(
                        "recovery move destination changed from verified authorization".to_string(),
                    );
                }
                pre.verify_receipt_binding(&journal_path)
                    .map_err(|err| format!("recovery move authorization invalid: {err}"))?;
                pre.verify_filesystem(&cancelled)
                    .map_err(|err| format!("recovery move target/destination changed: {err}"))?;
            }
            OperationKind::RecoveryBatchRename => {
                let pre = Self::recovery_precondition(
                    normalized.as_ref(),
                    super::preconditions::RecoveryActionKind::BatchRenameBack,
                    "recovery batch rename",
                )?;
                if req.sources.len() != pre.items.len() || req.targets.len() != pre.items.len() {
                    return Err("recovery batch rename authorization item mismatch".to_string());
                }
                for (index, item) in pre.items.iter().enumerate() {
                    if req.sources.get(index) != Some(&item.target.path) {
                        return Err("recovery batch rename raw source mismatch".to_string());
                    }
                    let RecoveryDestinationCondition::RestoreTo { path, .. } = &item.destination
                    else {
                        return Err("invalid recovery batch destination authorization".to_string());
                    };
                    if req.targets.get(index) != Some(path) {
                        return Err("recovery batch rename raw target mismatch".to_string());
                    }
                }
                pre.verify_receipt_binding(&journal_path)
                    .map_err(|err| format!("recovery batch rename authorization invalid: {err}"))?;
                pre.verify_filesystem(&cancelled)
                    .map_err(|err| format!("recovery batch rename state changed: {err}"))?;
            }
            OperationKind::RecoveryTrash => {
                let pre = Self::recovery_precondition(
                    normalized.as_ref(),
                    super::preconditions::RecoveryActionKind::TrashCopiedTargets,
                    "recovery Trash",
                )?;
                if req.sources.len() != pre.items.len()
                    || pre
                        .items
                        .iter()
                        .enumerate()
                        .any(|(i, item)| req.sources.get(i) != Some(&item.target.path))
                {
                    return Err("recovery Trash authorization item mismatch".to_string());
                }
                pre.verify_receipt_binding(&journal_path)
                    .map_err(|err| format!("recovery Trash authorization invalid: {err}"))?;
                pre.verify_filesystem(&cancelled)
                    .map_err(|err| format!("recovery Trash target/retained copy changed: {err}"))?;
            }
            OperationKind::Copy | OperationKind::Move => match normalized.as_ref() {
                None => {}
                Some(OperationPreconditions::VerifiedCompareTransfer(pre)) => {
                    if req.kind != pre.transfer_kind {
                        return Err("compare transfer authorization kind mismatch".to_string());
                    }
                    if req.sources.len() != 1 || req.sources[0] != pre.source.path {
                        return Err(
                            "compare transfer request does not match verified source".to_string()
                        );
                    }
                    if req.destination.as_deref() != Some(pre.destination_dir.as_path()) {
                        return Err(
                            "compare transfer destination changed from verified result".to_string()
                        );
                    }
                    pre.verify_filesystem(&cancelled)
                        .map_err(|err| format!("compare transfer authorization is stale: {err}"))?;
                }
                Some(_) => {
                    return Err("operation authorization type does not match copy/move".to_string());
                }
            },
            _ => {
                if normalized.is_some() {
                    return Err(format!(
                        "{} does not accept verified operation preconditions",
                        req.kind.label()
                    ));
                }
            }
        }
        self.preconditions = normalized;
        Ok(())
    }

    fn recovery_precondition<'a>(
        pre: Option<&'a OperationPreconditions>,
        action: super::preconditions::RecoveryActionKind,
        label: &str,
    ) -> Result<&'a super::preconditions::RecoveryPreconditions, String> {
        match pre {
            Some(OperationPreconditions::VerifiedRecovery(pre)) if pre.action == action => Ok(pre),
            Some(_) => Err(format!("{label} authorization type mismatch")),
            None => Err(format!(
                "{label} requires verified journal-bound authorization; refresh recovery proposals"
            )),
        }
    }

    fn verify_precondition_for_item(&self, index: usize, phase: &str) -> Result<(), String> {
        let cancel = Arc::clone(&self.cancel);
        let cancelled = move || cancel.load(Ordering::Acquire);
        match &self.preconditions {
            None => Ok(()),
            Some(OperationPreconditions::VerifiedBatchRename(pre)) => pre
                .verify_entry_source(index, &cancelled)
                .map_err(|err| format!("verified batch entry changed {phase}: {err}")),
            Some(OperationPreconditions::VerifiedDuplicateCleanup(pre)) => if index == 0 {
                pre.verify_all(&cancelled)
            } else {
                pre.verify_item_with_prior(index, &self.duplicate_trashed_inodes, &cancelled)
            }
            .map_err(|err| format!("duplicate cleanup authorization changed {phase}: {err}")),
            Some(OperationPreconditions::VerifiedRecovery(pre)) => {
                pre.verify_receipt_binding(&super::journal_path())
                    .map_err(|err| format!("recovery receipt binding changed {phase}: {err}"))?;
                if index == 0 {
                    pre.verify_filesystem(&cancelled)
                } else {
                    pre.verify_item(index, &cancelled)
                }
                .map_err(|err| format!("recovery authorization changed {phase}: {err}"))
            }
            Some(OperationPreconditions::VerifiedCompareTransfer(pre)) => pre
                .verify_filesystem(&cancelled)
                .map_err(|err| format!("verified compare transfer changed {phase}: {err}")),
        }
    }

    fn note_successful_precondition_mutation(&mut self, index: usize, outcome: ItemOutcome) {
        if outcome.is_success()
            && matches!(self.request.kind, OperationKind::VerifiedDuplicateCleanup)
            && let Some(OperationPreconditions::VerifiedDuplicateCleanup(pre)) = &self.preconditions
            && let Some(item) = pre.items.get(index)
        {
            self.duplicate_trashed_inodes
                .insert((item.target.identity.dev, item.target.identity.ino));
        }
    }

    fn verify_batch_component_preconditions(
        &self,
        comp: &[usize],
        phase: &str,
    ) -> Result<(), String> {
        let cancel = Arc::clone(&self.cancel);
        let cancelled = move || cancel.load(Ordering::Acquire);
        match &self.preconditions {
            None => Err("batch rename is missing verified authorization".to_string()),
            Some(OperationPreconditions::VerifiedBatchRename(pre)) => {
                let allowed = pre.allowed_sources();
                for &idx in comp {
                    let entry = pre
                        .entries
                        .get(idx)
                        .ok_or_else(|| "verified batch entry missing".to_string())?;
                    entry
                        .source
                        .verify(&cancelled)
                        .map_err(|err| format!("verified batch source changed {phase}: {err}"))?;
                    entry
                        .destination
                        .verify(&entry.target, &allowed, &cancelled)
                        .map_err(|err| {
                            format!("verified batch destination changed {phase}: {err}")
                        })?;
                }
                Ok(())
            }
            Some(OperationPreconditions::VerifiedRecovery(pre)) => {
                pre.verify_receipt_binding(&super::journal_path())
                    .map_err(|err| {
                        format!("recovery batch receipt binding changed {phase}: {err}")
                    })?;
                let allowed = pre.allowed_targets();
                for &idx in comp {
                    let item = pre
                        .items
                        .get(idx)
                        .ok_or_else(|| "recovery batch precondition item missing".to_string())?;
                    item.target
                        .verify(&cancelled)
                        .map_err(|err| format!("recovery batch target changed {phase}: {err}"))?;
                    match &item.destination {
                        RecoveryDestinationCondition::RestoreTo { path, condition } => {
                            condition
                                .verify(path, &allowed, &cancelled)
                                .map_err(|err| {
                                    format!("recovery batch destination changed {phase}: {err}")
                                })?;
                        }
                        _ => {
                            return Err(
                                "invalid recovery batch destination authorization".to_string()
                            );
                        }
                    }
                }
                Ok(())
            }
            Some(_) => Err("batch rename authorization type mismatch".to_string()),
        }
    }

    fn verify_batch_source_precondition(&self, index: usize, phase: &str) -> Result<(), String> {
        let cancel = Arc::clone(&self.cancel);
        let cancelled = move || cancel.load(Ordering::Acquire);
        match &self.preconditions {
            None => Err("batch rename is missing verified authorization".to_string()),
            Some(OperationPreconditions::VerifiedBatchRename(pre)) => pre
                .verify_entry_source(index, &cancelled)
                .map_err(|err| format!("verified batch source changed {phase}: {err}")),
            Some(OperationPreconditions::VerifiedRecovery(pre)) => pre
                .items
                .get(index)
                .ok_or_else(|| "recovery batch precondition item missing".to_string())?
                .target
                .verify(&cancelled)
                .map_err(|err| format!("recovery batch target changed {phase}: {err}")),
            Some(_) => Err("batch rename authorization type mismatch".to_string()),
        }
    }

    fn append_journal(&mut self, record: &JournalRecord) -> io::Result<()> {
        self.journal_calls = self.journal_calls.wrapping_add(1);
        if self.config.fail_journal_call == Some(self.journal_calls) {
            return Err(io::Error::other("injected journal write failure"));
        }
        match self.journal.as_mut() {
            Some(journal) => journal.append(record),
            None => Err(io::Error::other("operation journal unavailable")),
        }
    }

    fn exchange_paths(&self, a: &Path, b: &Path) -> io::Result<()> {
        let call = self.exchange_calls.get().saturating_add(1);
        self.exchange_calls.set(call);
        if self.config.fail_exchange_call == Some(call) {
            return Err(io::Error::other("injected atomic exchange failure"));
        }
        fsops::rename_exchange(a, b)
    }

    fn maybe_mutate_exchanged_destination(&self, old_destination_path: &Path) {
        if self.config.simulate_exchange_race
            && let Ok(mut file) = fs::OpenOptions::new()
                .append(true)
                .open(old_destination_path)
        {
            let _ = file.write_all(b"externally-modified");
        }
    }

    fn emit_progress(&mut self, force: bool) {
        if !force && self.last_emit.elapsed() < PROGRESS_INTERVAL {
            return;
        }
        self.last_emit = Instant::now();
        let _ = self.emitter.send(OpEvent::JobUpdate(self.progress.clone()));
    }

    fn progress_sink(&self) -> (Emitter, JobProgress, Cell<u64>, Cell<Instant>) {
        (
            self.emitter.clone(),
            self.progress.clone(),
            Cell::new(self.progress.done_bytes),
            Cell::new(Instant::now() - PROGRESS_INTERVAL),
        )
    }

    fn run(mut self) {
        let jpath = super::journal_path();
        let _job_lock = match journal::JobLock::acquire(&jpath, self.job_id) {
            Ok(lock) => lock,
            Err(err) => {
                let receipt = OperationReceipt {
                    job_id: self.job_id,
                    kind: self.request.kind,
                    state: JobState::Failed,
                    started_ms: self.started_ms,
                    finished_ms: now_unix_ms(),
                    items: Vec::new(),
                    total_bytes: 0,
                    attempted_bytes: 0,
                    summary: format!(
                        "{} failed before mutation: operation journal job lock unavailable: {err}",
                        self.request.kind.label()
                    ),
                    notes: vec![
                        "No filesystem mutation was attempted because durable journal ownership was unavailable."
                            .to_string(),
                    ],
                    recovered: false,
                };
                self.emit_progress_terminal(&receipt);
                let _ = self.emitter.send(OpEvent::JobFinished(receipt));
                return;
            }
        };
        let journal = match Journal::open(&jpath) {
            Ok(j) => j,
            Err(err) => {
                let receipt = OperationReceipt {
                    job_id: self.job_id,
                    kind: self.request.kind,
                    state: JobState::Failed,
                    started_ms: self.started_ms,
                    finished_ms: now_unix_ms(),
                    items: Vec::new(),
                    total_bytes: 0,
                    attempted_bytes: 0,
                    summary: format!(
                        "{} failed before mutation: operation journal unavailable: {err}",
                        self.request.kind.label()
                    ),
                    notes: vec![
                        "No filesystem mutation was attempted because durable receipting was unavailable."
                            .to_string(),
                    ],
                    recovered: false,
                };
                self.emit_progress_terminal(&receipt);
                let _ = self.emitter.send(OpEvent::JobFinished(receipt));
                return;
            }
        };
        self.journal = Some(journal);
        self.emit_progress(true);

        let plan = match self.build_plan() {
            Ok(plan) => plan,
            Err(err) => {
                let (state, summary) = if err == "cancelled" {
                    (
                        JobState::Cancelled,
                        format!("{} cancelled during planning", self.request.kind.label()),
                    )
                } else {
                    (
                        JobState::Failed,
                        format!("{} failed: {err}", self.request.kind.label()),
                    )
                };
                let receipt = self.finish_receipt(state, summary, 0);
                self.emit_progress_terminal(&receipt);
                let _ = self.emitter.send(OpEvent::JobFinished(receipt));
                return;
            }
        };
        self.progress.total_items = plan.items.len();
        self.progress.total_bytes = plan.total_bytes;
        self.dest_dir = plan.dest_dir.clone();
        self.progress.state = JobState::Running;
        self.emit_progress(true);

        let started_summary = self.request_summary();
        let record = JournalRecord::JobStarted {
            job_id: self.job_id,
            time_ms: self.started_ms,
            kind: self.request.kind,
            policy: self.request.policy,
            summary: started_summary,
        };
        if let Err(err) = self.append_journal(&record) {
            let summary = format!(
                "{} failed before mutation: journal write failed: {err}",
                self.request.kind.label()
            );
            let receipt = self.finish_receipt(JobState::Failed, summary, 0);
            self.emit_progress_terminal(&receipt);
            let _ = self.emitter.send(OpEvent::JobFinished(receipt));
            return;
        }

        if matches!(
            self.request.kind,
            OperationKind::BatchRename | OperationKind::RecoveryBatchRename
        ) {
            self.run_batch_rename(&plan);
        } else {
            let mut cancelled_at: Option<usize> = None;
            for (index, item) in plan.items.iter().enumerate() {
                if self.cancelled() {
                    cancelled_at = Some(index);
                    break;
                }
                self.progress.current = Some(item_label(&item.source, &item.target));
                let exec = self.execute_item(index, item);
                self.note_successful_precondition_mutation(index, exec.outcome);
                let target = exec.target.clone().or_else(|| item.target.clone());
                let receipt_item = ReceiptItem {
                    source: item.source.clone(),
                    target: target.clone(),
                    outcome: exec.outcome,
                    error: exec.error.clone(),
                    bytes: exec.bytes,
                    notes: exec.notes.clone(),
                    target_fingerprint: target.as_deref().and_then(RecoveryFingerprint::capture),
                    target_content_fingerprint: receipt_content_fingerprint(
                        self.request.kind,
                        exec.outcome,
                        target.as_deref(),
                    ),
                };
                if let Some(err) = &exec.error {
                    self.progress.errors.push(err.clone());
                }
                self.items.push(receipt_item.clone());
                self.progress.completed_items += 1;
                self.emit_progress(false);
                let record = JournalRecord::ItemResult {
                    job_id: self.job_id,
                    item_id: item.index as u64,
                    source: encode_path(&receipt_item.source),
                    target: receipt_item.target.as_ref().map(|p| encode_path(p)),
                    outcome: receipt_item.outcome,
                    error: receipt_item.error.clone(),
                    bytes: receipt_item.bytes,
                    notes: receipt_item.notes.clone(),
                };
                if let Err(err) = self.append_journal(&record) {
                    let note = format!("item result could not be persisted: {err}");
                    if let Some(last) = self.items.last_mut() {
                        last.notes.push(note.clone());
                    }
                    self.notes.push(note);
                }
                self.last_emit = Instant::now();
            }
            if let Some(start) = cancelled_at {
                for item in &plan.items[start..] {
                    self.items.push(ReceiptItem {
                        source: item.source.clone(),
                        target: item.target.clone(),
                        outcome: ItemOutcome::Cancelled,
                        error: Some("cancelled before starting".to_string()),
                        bytes: 0,
                        notes: Vec::new(),
                        target_fingerprint: None,
                        target_content_fingerprint: None,
                    });
                }
                self.progress.completed_items = plan.items.len();
            }
        }

        let (state, summary) = self.summarize_state();
        let receipt = self.finish_receipt(state, summary, plan.total_bytes);
        self.emit_progress_terminal(&receipt);
        let _ = self.emitter.send(OpEvent::JobFinished(receipt));
    }

    fn emit_progress_terminal(&mut self, receipt: &OperationReceipt) {
        self.progress.state = receipt.state;
        self.progress.done_bytes = self.progress.done_bytes.min(self.progress.total_bytes);
        self.progress.current = None;
        self.progress.errors = receipt
            .items
            .iter()
            .filter_map(|i| i.error.clone())
            .take(8)
            .collect();
        self.emit_progress(true);
    }

    fn summarize_state(&self) -> (JobState, String) {
        let total = self.items.len();
        let success = self.items.iter().filter(|i| i.outcome.is_success()).count();
        let skipped = self
            .items
            .iter()
            .filter(|i| i.outcome == ItemOutcome::Skipped)
            .count();
        let cancelled = self
            .items
            .iter()
            .filter(|i| i.outcome == ItemOutcome::Cancelled)
            .count();
        let failed = self
            .items
            .iter()
            .filter(|i| matches!(i.outcome, ItemOutcome::Failed | ItemOutcome::Interrupted))
            .count();
        let state = if cancelled > 0 {
            JobState::Cancelled
        } else if failed == 0 {
            JobState::Succeeded
        } else if success == 0 && skipped == 0 {
            JobState::Failed
        } else {
            JobState::Partial
        };
        let bytes = self.items.iter().map(|i| i.bytes).sum::<u64>();
        let mut summary = format!(
            "{}: {} done, {} skipped, {} failed{} ({})",
            self.request.kind.label(),
            success,
            skipped,
            failed,
            if cancelled > 0 {
                format!(", {cancelled} cancelled")
            } else {
                String::new()
            },
            crate::fs::format_size_detail(bytes)
        );
        if let Some(error) = self.items.iter().find_map(|i| {
            i.error
                .as_ref()
                .filter(|_| i.outcome == ItemOutcome::Failed)
        }) {
            summary.push_str(&format!(" — {error}"));
        }
        let _ = total;
        (state, summary)
    }

    fn run_batch_rename(&mut self, plan: &JobPlan) {
        let mut valid = Vec::new();
        for (idx, item) in plan.items.iter().enumerate() {
            if let Some(err) = &item.plan_error {
                self.push_batch_item_result(
                    plan,
                    idx,
                    ItemOutcome::Failed,
                    Some(err.clone()),
                    Vec::new(),
                );
            } else {
                valid.push(idx);
            }
        }
        let source_to_index: HashMap<PathBuf, usize> = valid
            .iter()
            .filter_map(|&idx| plan.items.get(idx).map(|item| (item.source.clone(), idx)))
            .collect();
        let mut parent: Vec<usize> = (0..plan.items.len()).collect();
        for &idx in &valid {
            let Some(item) = plan.items.get(idx) else {
                continue;
            };
            if let Some(target) = &item.target
                && let Some(&other) = source_to_index.get(target)
                && other != idx
            {
                uf_union(&mut parent, idx, other);
            }
        }
        let mut groups: Vec<(usize, Vec<usize>)> = Vec::new();
        for &idx in &valid {
            let root = uf_find(&mut parent, idx);
            if let Some((_, group)) = groups.iter_mut().find(|(r, _)| *r == root) {
                group.push(idx);
            } else {
                groups.push((root, vec![idx]));
            }
        }
        groups.sort_by_key(|(_, group)| group.iter().copied().min().unwrap_or(usize::MAX));
        for (_, group) in groups {
            self.execute_batch_component(plan, &group);
        }
    }

    fn push_batch_item_result(
        &mut self,
        plan: &JobPlan,
        plan_index: usize,
        outcome: ItemOutcome,
        error: Option<String>,
        notes: Vec<String>,
    ) {
        let Some(item) = plan.items.get(plan_index) else {
            return;
        };
        let receipt_item = ReceiptItem {
            source: item.source.clone(),
            target: item.target.clone(),
            outcome,
            error: error.clone(),
            bytes: 0,
            notes: notes.clone(),
            target_fingerprint: item
                .target
                .as_deref()
                .and_then(RecoveryFingerprint::capture),
            target_content_fingerprint: receipt_content_fingerprint(
                self.request.kind,
                outcome,
                item.target.as_deref(),
            ),
        };
        if let Some(err) = &error {
            self.progress.errors.push(err.clone());
        }
        self.items.push(receipt_item.clone());
        self.progress.completed_items += 1;
        self.emit_progress(false);
        let record = JournalRecord::ItemResult {
            job_id: self.job_id,
            item_id: item.index as u64,
            source: encode_path(&receipt_item.source),
            target: receipt_item.target.as_ref().map(|p| encode_path(p)),
            outcome: receipt_item.outcome,
            error: receipt_item.error.clone(),
            bytes: 0,
            notes: receipt_item.notes.clone(),
        };
        if let Err(err) = self.append_journal(&record) {
            let note = format!("item result could not be persisted: {err}");
            if let Some(last) = self.items.last_mut() {
                last.notes.push(note.clone());
            }
            self.notes.push(note);
        }
        self.last_emit = Instant::now();
    }

    fn execute_batch_component(&mut self, plan: &JobPlan, comp: &[usize]) {
        let comp_sources: HashSet<PathBuf> = comp
            .iter()
            .filter_map(|&idx| plan.items.get(idx).map(|item| item.source.clone()))
            .collect();
        if let Err(reason) = self.verify_batch_component_preconditions(comp, "before component") {
            for &idx in comp {
                self.push_batch_item_result(
                    plan,
                    idx,
                    ItemOutcome::Failed,
                    Some(reason.clone()),
                    vec![
                        "source preserved; verified authorization rejected before staging"
                            .to_string(),
                    ],
                );
            }
            return;
        }
        // Preflight all identities and destination conditions for this
        // connected chain/cycle component before staging anything.
        let mut abort: Option<(bool, String)> = None;
        for &idx in comp {
            if self.cancelled() {
                abort = Some((true, "cancelled".to_string()));
                break;
            }
            let item = &plan.items[idx];
            let Some(expected) = &item.source_stat else {
                abort = Some((false, "source was unavailable at planning".to_string()));
                break;
            };
            match lstat_info(&item.source) {
                Ok(cur) if expected.unchanged(&cur) => {}
                Ok(_) => {
                    abort = Some((false, "source changed since planning".to_string()));
                    break;
                }
                Err(err) => {
                    abort = Some((false, format!("source unavailable: {err}")));
                    break;
                }
            }
            let Some(parent) = item.source.parent() else {
                abort = Some((false, "source has no parent folder".to_string()));
                break;
            };
            match lstat_info(parent) {
                Ok(stat) if stat.is_dir() => {}
                Ok(_) => {
                    abort = Some((false, "source parent is not a folder".to_string()));
                    break;
                }
                Err(err) => {
                    abort = Some((false, format!("source folder unavailable: {err}")));
                    break;
                }
            }
            let Some(target) = &item.target else {
                abort = Some((false, "rename target missing".to_string()));
                break;
            };
            match lstat_info(target) {
                Ok(_) if comp_sources.contains(target) => {}
                Ok(_) => {
                    abort = Some((
                        false,
                        format!(
                            "destination already exists, overwrite refused: {}",
                            crate::fs::sanitize_os_str(target.as_os_str())
                        ),
                    ));
                    break;
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => {
                    abort = Some((false, format!("cannot inspect destination: {err}")));
                    break;
                }
            }
        }
        if let Some((cancelled, reason)) = abort {
            for &idx in comp {
                let (outcome, error, notes) = if cancelled {
                    (
                        ItemOutcome::Cancelled,
                        None,
                        vec!["source preserved; no staged changes".to_string()],
                    )
                } else {
                    (
                        ItemOutcome::Failed,
                        Some(reason.clone()),
                        vec!["source preserved; no staged changes".to_string()],
                    )
                };
                self.push_batch_item_result(plan, idx, outcome, error, notes);
            }
            return;
        }

        // Phase 1: stage every member to a unique hidden sibling temp path.
        let mut staged: Vec<BatchStaged> = Vec::new();
        let mut stage_abort: Option<(bool, String)> = None;
        for &idx in comp {
            if self.cancelled() {
                stage_abort = Some((true, "cancelled".to_string()));
                break;
            }
            let item = &plan.items[idx];
            let Some(expected) = item.source_stat else {
                stage_abort = Some((false, "source was unavailable at planning".to_string()));
                break;
            };
            match lstat_info(&item.source) {
                Ok(cur) if expected.unchanged(&cur) => {}
                Ok(_) => {
                    stage_abort = Some((false, "source changed before staging".to_string()));
                    break;
                }
                Err(err) => {
                    stage_abort = Some((false, format!("source unavailable: {err}")));
                    break;
                }
            }
            let Some(target) = item.target.clone() else {
                stage_abort = Some((false, "rename target missing".to_string()));
                break;
            };
            if let Err(err) = self.verify_batch_source_precondition(idx, "before staging") {
                stage_abort = Some((false, err));
                break;
            }
            let Some(parent) = item.source.parent() else {
                stage_abort = Some((false, "source has no parent folder".to_string()));
                break;
            };
            let base =
                OsString::from_vec(format!(".zfbatch-{}-{}", self.job_id, item.index).into_bytes());
            let temp = parent.join(fsops::unique_name(parent, &base));
            if let Err(err) = self.journal_intent(
                item.index,
                &item.source,
                Some(&target),
                Some(&temp),
                "batch rename staging",
            ) {
                stage_abort = Some((false, err));
                break;
            }
            match fsops::rename_noreplace(&item.source, &temp) {
                Ok(()) => {
                    staged.push(BatchStaged {
                        plan_index: idx,
                        source: item.source.clone(),
                        target,
                        temp,
                        expected,
                    });
                    if let Some(delay) = self.config.batch_rename_delay {
                        thread::sleep(delay);
                    }
                }
                Err(err) => {
                    stage_abort = Some((false, format!("staging rename failed: {err}")));
                    break;
                }
            }
        }
        if let Some((cancelled, reason)) = stage_abort {
            self.rollback_batch(plan, comp, &staged, &[], cancelled, reason);
            return;
        }

        // Phase 2: publish staged temps to final targets without overwrite.
        let mut published: Vec<(usize, PathBuf, PathBuf)> = Vec::new();
        let mut publish_abort: Option<(bool, String)> = None;
        for s in &staged {
            if self.cancelled() {
                publish_abort = Some((true, "cancelled".to_string()));
                break;
            }
            match lstat_info(&s.target) {
                Ok(_) => {
                    publish_abort = Some((
                        false,
                        format!(
                            "destination appeared during batch rename: {}",
                            crate::fs::sanitize_os_str(s.target.as_os_str())
                        ),
                    ));
                    break;
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => {
                    publish_abort = Some((false, format!("cannot inspect destination: {err}")));
                    break;
                }
            }
            match lstat_info(&s.temp) {
                Ok(cur) if s.expected.same_content(&cur) => {}
                Ok(_) => {
                    publish_abort =
                        Some((false, "staged item changed during batch rename".to_string()));
                    break;
                }
                Err(err) => {
                    publish_abort = Some((false, format!("staged item unavailable: {err}")));
                    break;
                }
            }
            match fsops::rename_noreplace(&s.temp, &s.target) {
                Ok(()) => published.push((s.plan_index, s.temp.clone(), s.target.clone())),
                Err(err) => {
                    publish_abort = Some((false, format!("publishing rename failed: {err}")));
                    break;
                }
            }
        }
        if let Some((cancelled, reason)) = publish_abort {
            self.rollback_batch(plan, comp, &staged, &published, cancelled, reason);
            return;
        }
        for s in &staged {
            self.push_batch_item_result(
                plan,
                s.plan_index,
                ItemOutcome::Succeeded,
                None,
                vec!["renamed atomically as a verified chain/cycle component".to_string()],
            );
        }
    }

    fn rollback_batch(
        &mut self,
        plan: &JobPlan,
        comp: &[usize],
        staged: &[BatchStaged],
        published: &[(usize, PathBuf, PathBuf)],
        cancelled: bool,
        reason: String,
    ) {
        let mut current: HashMap<usize, PathBuf> = staged
            .iter()
            .map(|s| (s.plan_index, s.temp.clone()))
            .collect();
        let published_set: HashSet<usize> = published.iter().map(|(idx, _, _)| *idx).collect();
        for (idx, _, target) in published {
            current.insert(*idx, target.clone());
        }
        let mut rollback_errors: HashMap<usize, String> = HashMap::new();
        for (idx, temp, target) in published.iter().rev() {
            match fsops::rename_noreplace(target, temp) {
                Ok(()) => {
                    current.insert(*idx, temp.clone());
                }
                Err(err) => {
                    rollback_errors.insert(*idx, format!("could not un-publish target: {err}"));
                }
            }
        }
        for s in staged.iter().rev() {
            if published_set.contains(&s.plan_index) {
                // Only un-publish successful items are back at temp.
                let at_temp = current.get(&s.plan_index).is_some_and(|p| p == &s.temp);
                if !at_temp {
                    continue;
                }
            }
            match fsops::rename_noreplace(&s.temp, &s.source) {
                Ok(()) => {
                    current.insert(s.plan_index, s.source.clone());
                }
                Err(err) => {
                    rollback_errors
                        .entry(s.plan_index)
                        .or_insert_with(|| format!("could not restore source: {err}"));
                }
            }
        }
        let staged_indices: HashSet<usize> = staged.iter().map(|s| s.plan_index).collect();
        for &idx in comp {
            let item = &plan.items[idx];
            if !staged_indices.contains(&idx) {
                let (outcome, error, notes) = if cancelled {
                    (
                        ItemOutcome::Cancelled,
                        None,
                        vec!["cancelled before mutation; source preserved".to_string()],
                    )
                } else {
                    (
                        ItemOutcome::Failed,
                        Some(reason.clone()),
                        vec!["aborted before mutation; source preserved".to_string()],
                    )
                };
                self.push_batch_item_result(plan, idx, outcome, error, notes);
                continue;
            }
            let at_source = current.get(&idx).is_some_and(|path| path == &item.source);
            if at_source {
                let (outcome, error, notes) = if cancelled {
                    (
                        ItemOutcome::Cancelled,
                        None,
                        vec![
                            "batch rename cancelled; atomic rollback restored original path"
                                .to_string(),
                        ],
                    )
                } else {
                    (
                        ItemOutcome::Failed,
                        Some(reason.clone()),
                        vec![
                            "batch rename aborted; atomic rollback restored original path"
                                .to_string(),
                        ],
                    )
                };
                self.push_batch_item_result(plan, idx, outcome, error, notes);
            } else {
                let remaining = current
                    .get(&idx)
                    .cloned()
                    .unwrap_or_else(|| item.source.clone());
                let extra = rollback_errors
                    .get(&idx)
                    .cloned()
                    .unwrap_or_else(|| "rollback could not restore original path".to_string());
                let notes = vec![format!(
                    "ROLLBACK INCOMPLETE: item remains at {}; manual recovery required ({extra})",
                    crate::fs::sanitize_os_str(remaining.as_os_str())
                )];
                self.push_batch_item_result(
                    plan,
                    idx,
                    ItemOutcome::Failed,
                    Some(format!("{reason}; rollback incomplete: {extra}")),
                    notes,
                );
            }
        }
    }

    fn finish_receipt(
        &mut self,
        state: JobState,
        summary: String,
        total_bytes: u64,
    ) -> OperationReceipt {
        let mut receipt = OperationReceipt {
            job_id: self.job_id,
            kind: self.request.kind,
            state,
            started_ms: self.started_ms,
            finished_ms: now_unix_ms(),
            items: self.items.clone(),
            total_bytes,
            attempted_bytes: self.items.iter().map(|i| i.bytes).sum(),
            summary,
            notes: self.notes.clone(),
            recovered: false,
        };
        let stored = super::StoredReceipt::from_receipt(&receipt);
        let record = JournalRecord::JobFinished {
            receipt: stored,
            recovered: false,
        };
        if let Err(err) = self.append_journal(&record) {
            let note = format!("final receipt could not be persisted: {err}");
            self.notes.push(note.clone());
            receipt.notes.push(note);
        }
        receipt
    }

    fn request_summary(&self) -> String {
        match self.request.kind {
            OperationKind::CreateFile | OperationKind::CreateFolder => format!(
                "{} in {}",
                crate::fs::sanitize_os_str(self.request.name.as_deref().unwrap_or_default()),
                crate::fs::sanitize_os_str(
                    self.request
                        .destination
                        .as_deref()
                        .unwrap_or(Path::new(""))
                        .as_os_str()
                )
            ),
            OperationKind::Rename | OperationKind::RecoveryRename => format!(
                "{} {} -> {}",
                self.request.kind.label(),
                crate::fs::sanitize_os_str(
                    self.request
                        .sources
                        .first()
                        .map(|p| p.as_os_str())
                        .unwrap_or_default()
                ),
                crate::fs::sanitize_os_str(self.request.name.as_deref().unwrap_or_default())
            ),
            OperationKind::BatchRename | OperationKind::RecoveryBatchRename => {
                format!(
                    "{} {} item(s)",
                    self.request.kind.label(),
                    self.request.sources.len()
                )
            }
            OperationKind::Copy | OperationKind::Move | OperationKind::RecoveryMove => format!(
                "{} {} item(s) to {}",
                self.request.kind.label(),
                self.request.sources.len(),
                crate::fs::sanitize_os_str(
                    self.request
                        .destination
                        .as_deref()
                        .unwrap_or(Path::new(""))
                        .as_os_str()
                )
            ),
            OperationKind::Trash
            | OperationKind::VerifiedDuplicateCleanup
            | OperationKind::RecoveryTrash => format!(
                "{} {} item(s) to Trash",
                self.request.kind.label(),
                self.request.sources.len()
            ),
            OperationKind::Restore => format!(
                "Restore {} from Trash",
                self.request
                    .sources
                    .first()
                    .map(|p| crate::fs::sanitize_os_str(p.as_os_str()))
                    .unwrap_or_default()
            ),
            OperationKind::ExtractArchive => format!(
                "Extract {} to {}",
                self.request
                    .sources
                    .first()
                    .map(|p| crate::fs::sanitize_os_str(p.as_os_str()))
                    .unwrap_or_default(),
                crate::fs::sanitize_os_str(
                    self.request
                        .destination
                        .as_deref()
                        .unwrap_or(Path::new(""))
                        .as_os_str()
                )
            ),
        }
    }

    fn normalize_request(&self) -> OperationRequest {
        let mut req = self.request.clone();
        req.sources = req
            .sources
            .iter()
            .map(|p| fsops::lexical_absolute(p))
            .collect();
        req.destination = req.destination.as_ref().map(|p| fsops::lexical_absolute(p));
        req.restore_to = req.restore_to.as_ref().map(|p| fsops::lexical_absolute(p));
        req.targets = req
            .targets
            .iter()
            .map(|p| fsops::lexical_absolute(p))
            .collect();
        req
    }

    fn build_plan(&mut self) -> Result<JobPlan, String> {
        let req = self.normalize_request();
        self.prepare_preconditions(&req)?;
        match req.kind {
            OperationKind::CreateFile | OperationKind::CreateFolder => {
                let dest = req
                    .destination
                    .clone()
                    .ok_or_else(|| "destination folder missing".to_string())?;
                let dest_stat = lstat_info(&dest)
                    .map_err(|e| format!("destination folder unavailable: {e}"))?;
                if !dest_stat.is_dir() {
                    return Err("destination is not a folder".to_string());
                }
                let name = req.name.clone().unwrap_or_default();
                let mut plan_error = None;
                if let Err(err) = validate_new_name(&name) {
                    plan_error = Some(err);
                }
                let target = Some(dest.join(&name));
                Ok(JobPlan {
                    items: vec![PlanItem {
                        index: 0,
                        source: PathBuf::new(),
                        target,
                        source_stat: None,
                        stats: PlanStats {
                            bytes: 0,
                            entries: 1,
                        },
                        plan_error,
                        trash_dir: None,
                        restore_original: None,
                        archive_entry: None,
                    }],
                    dest_dir: Some((dest, dest_stat)),
                    total_bytes: 0,
                })
            }
            OperationKind::Rename | OperationKind::RecoveryRename => {
                if req.sources.len() != 1 {
                    return Err("rename requires exactly one source".to_string());
                }
                let source = req.sources[0].clone();
                let name = req.name.clone().unwrap_or_default();
                let mut plan_error = None;
                if let Err(err) = validate_new_name(&name) {
                    plan_error = Some(err);
                }
                let Some(parent) = source.parent() else {
                    return Err("source has no parent folder".to_string());
                };
                let parent = parent.to_path_buf();
                let parent_stat =
                    lstat_info(&parent).map_err(|e| format!("source folder unavailable: {e}"))?;
                if !parent_stat.is_dir() {
                    return Err("source parent is not a folder".to_string());
                }
                let target = parent.join(&name);
                let source_stat = match lstat_info(&source) {
                    Ok(s) => Some(s),
                    Err(err) => {
                        if plan_error.is_none() {
                            plan_error = Some(format!("source unavailable: {err}"));
                        }
                        None
                    }
                };
                if source_stat.is_some() && target == source && plan_error.is_none() {
                    plan_error = Some("new name is the same as the current name".to_string());
                }
                Ok(JobPlan {
                    items: vec![PlanItem {
                        index: 0,
                        source,
                        target: Some(target),
                        source_stat,
                        stats: PlanStats {
                            bytes: 0,
                            entries: 1,
                        },
                        plan_error,
                        trash_dir: None,
                        restore_original: None,
                        archive_entry: None,
                    }],
                    dest_dir: Some((parent, parent_stat)),
                    total_bytes: 0,
                })
            }
            OperationKind::Copy | OperationKind::Move | OperationKind::RecoveryMove => {
                if req.sources.is_empty() {
                    return Err("no items selected".to_string());
                }
                let dest = req
                    .destination
                    .clone()
                    .ok_or_else(|| "destination folder missing".to_string())?;
                let dest_stat = lstat_info(&dest)
                    .map_err(|e| format!("destination folder unavailable: {e}"))?;
                if !dest_stat.is_dir() {
                    return Err("destination is not a folder".to_string());
                }
                let mut items = Vec::with_capacity(req.sources.len());
                let mut total_bytes = 0u64;
                for (index, source) in req.sources.iter().enumerate() {
                    let Some(name) = source.file_name() else {
                        items.push(PlanItem {
                            index,
                            source: source.clone(),
                            target: None,
                            source_stat: None,
                            stats: PlanStats {
                                bytes: 0,
                                entries: 0,
                            },
                            plan_error: Some("source has no filename".to_string()),
                            trash_dir: None,
                            restore_original: None,
                            archive_entry: None,
                        });
                        continue;
                    };
                    let target = dest.join(name);
                    let mut plan_error = None;
                    let source_stat = match lstat_info(source) {
                        Ok(s) => Some(s),
                        Err(err) => {
                            plan_error = Some(format!("source unavailable: {err}"));
                            None
                        }
                    };
                    if let Some(stat) = &source_stat {
                        if stat.mode & libc::S_IFMT == libc::S_IFDIR
                            && path_is_within(source, &target)
                        {
                            plan_error = Some(
                                "cannot copy or move a folder into itself or its descendants"
                                    .to_string(),
                            );
                        }
                        if lstat_info(&target)
                            .ok()
                            .is_some_and(|existing| stat.same_object(&existing))
                        {
                            plan_error.get_or_insert_with(|| {
                                "source and destination are the same file identity; self-copy or self-move is rejected"
                                    .to_string()
                            });
                        }
                        if matches!(req.kind, OperationKind::Move | OperationKind::RecoveryMove)
                            && target == *source
                        {
                            plan_error.get_or_insert_with(|| {
                                "source and destination are the same path".to_string()
                            });
                        }
                    }
                    let stats = if plan_error.is_none()
                        && source_stat.as_ref().is_some_and(|s| s.is_dir())
                    {
                        match measure_source(source, &self.cancel) {
                            Ok(s) => s,
                            Err(err) if err == "cancelled" => return Err("cancelled".to_string()),
                            Err(err) => {
                                plan_error = Some(err);
                                PlanStats {
                                    bytes: 0,
                                    entries: 0,
                                }
                            }
                        }
                    } else if let Some(stat) = &source_stat {
                        match stat.mode & libc::S_IFMT {
                            libc::S_IFREG => PlanStats {
                                bytes: stat.size,
                                entries: 1,
                            },
                            libc::S_IFLNK | libc::S_IFDIR => PlanStats {
                                bytes: 0,
                                entries: 1,
                            },
                            _ => {
                                plan_error.get_or_insert_with(|| {
                                    format!(
                                        "unsupported special file type ({}) — not operated on",
                                        stat.kind_name()
                                    )
                                });
                                PlanStats {
                                    bytes: 0,
                                    entries: 0,
                                }
                            }
                        }
                    } else {
                        PlanStats {
                            bytes: 0,
                            entries: 0,
                        }
                    };
                    if plan_error.is_none() {
                        total_bytes = total_bytes.saturating_add(stats.bytes);
                    }
                    items.push(PlanItem {
                        index,
                        source: source.clone(),
                        target: Some(target),
                        source_stat,
                        stats,
                        plan_error,
                        trash_dir: None,
                        restore_original: None,
                        archive_entry: None,
                    });
                }
                Ok(JobPlan {
                    items,
                    dest_dir: Some((dest, dest_stat)),
                    total_bytes,
                })
            }
            OperationKind::BatchRename | OperationKind::RecoveryBatchRename => {
                if req.sources.is_empty() {
                    return Err("no items selected for batch rename".to_string());
                }
                if req.sources.len() != req.targets.len() {
                    return Err("batch rename requires one target per source".to_string());
                }
                let source_set: std::collections::HashSet<PathBuf> =
                    req.sources.iter().cloned().collect();
                let mut target_counts: std::collections::HashMap<PathBuf, usize> =
                    std::collections::HashMap::new();
                for target in &req.targets {
                    *target_counts.entry(target.clone()).or_default() += 1;
                }
                let mut items = Vec::with_capacity(req.sources.len());
                for (index, (source, target)) in
                    req.sources.iter().zip(req.targets.iter()).enumerate()
                {
                    let mut plan_error = None;
                    let Some(parent) = source.parent() else {
                        return Err("batch rename source has no parent folder".to_string());
                    };
                    let parent = parent.to_path_buf();
                    if target.parent() != Some(parent.as_path()) {
                        plan_error =
                            Some("batch rename targets must stay in the source folder".to_string());
                    }
                    if let Some(name) = target.file_name() {
                        if let Err(err) = fsops::validate_new_name(name) {
                            plan_error = Some(err);
                        }
                    } else {
                        plan_error = Some("batch rename target has no filename".to_string());
                    }
                    if source == target && plan_error.is_none() {
                        plan_error = Some("new name is unchanged".to_string());
                    }
                    if target_counts.get(target).copied().unwrap_or(0) > 1 && plan_error.is_none() {
                        plan_error =
                            Some("multiple items produce the same target name".to_string());
                    }
                    let source_stat = match lstat_info(source) {
                        Ok(stat) => {
                            if !matches!(
                                stat.mode & libc::S_IFMT,
                                libc::S_IFREG | libc::S_IFDIR | libc::S_IFLNK
                            ) {
                                plan_error.get_or_insert_with(|| {
                                    format!(
                                        "unsupported special file type ({}) — not renamed",
                                        stat.kind_name()
                                    )
                                });
                            }
                            Some(stat)
                        }
                        Err(err) => {
                            plan_error.get_or_insert_with(|| format!("source unavailable: {err}"));
                            None
                        }
                    };
                    if plan_error.is_none()
                        && !source_set.contains(target)
                        && lstat_info(target).is_ok()
                    {
                        plan_error =
                            Some("destination already exists; overwrite refused".to_string());
                    }
                    items.push(PlanItem {
                        index,
                        source: source.clone(),
                        target: Some(target.clone()),
                        source_stat,
                        stats: PlanStats {
                            bytes: 0,
                            entries: 1,
                        },
                        plan_error,
                        trash_dir: None,
                        restore_original: None,
                        archive_entry: None,
                    });
                }
                Ok(JobPlan {
                    items,
                    dest_dir: None,
                    total_bytes: 0,
                })
            }
            OperationKind::Trash
            | OperationKind::RecoveryTrash
            | OperationKind::VerifiedDuplicateCleanup => {
                if req.sources.is_empty() {
                    return Err("no items selected".to_string());
                }
                let mut items = Vec::with_capacity(req.sources.len());
                let mut total_bytes = 0u64;
                for (index, source) in req.sources.iter().enumerate() {
                    let trash_dir = trash::trash_dir_for_source(source);
                    let mut plan_error = None;
                    let source_stat = match lstat_info(source) {
                        Ok(s) => Some(s),
                        Err(err) => {
                            plan_error = Some(format!("source unavailable: {err}"));
                            None
                        }
                    };
                    if let Some(stat) = &source_stat {
                        if !matches!(
                            stat.mode & libc::S_IFMT,
                            libc::S_IFREG | libc::S_IFDIR | libc::S_IFLNK
                        ) {
                            plan_error = Some(format!(
                                "unsupported special file type ({}) — not trashed",
                                stat.kind_name()
                            ));
                        }
                        if stat.is_dir() && path_is_within(source, &trash_dir) {
                            plan_error = Some(
                                "cannot move a folder that contains the Trash into Trash"
                                    .to_string(),
                            );
                        }
                    }
                    let stats = if plan_error.is_none()
                        && source_stat.as_ref().is_some_and(|s| s.is_dir())
                    {
                        match measure_source(source, &self.cancel) {
                            Ok(s) => s,
                            Err(err) if err == "cancelled" => return Err("cancelled".to_string()),
                            Err(err) => {
                                plan_error = Some(err);
                                PlanStats {
                                    bytes: 0,
                                    entries: 0,
                                }
                            }
                        }
                    } else if let Some(stat) = &source_stat {
                        PlanStats {
                            bytes: if stat.is_regular() { stat.size } else { 0 },
                            entries: 1,
                        }
                    } else {
                        PlanStats {
                            bytes: 0,
                            entries: 0,
                        }
                    };
                    if plan_error.is_none() {
                        total_bytes = total_bytes.saturating_add(stats.bytes);
                    }
                    items.push(PlanItem {
                        index,
                        source: source.clone(),
                        target: None,
                        source_stat,
                        stats,
                        plan_error,
                        trash_dir: Some(trash_dir),
                        restore_original: None,
                        archive_entry: None,
                    });
                }
                Ok(JobPlan {
                    items,
                    dest_dir: None,
                    total_bytes,
                })
            }
            OperationKind::Restore => {
                if req.sources.len() != 1 {
                    return Err("restore requires exactly one trashed item per request".to_string());
                }
                let source = req.sources[0].clone();
                let Some(trash_dir) = source
                    .parent()
                    .filter(|p| p.file_name() == Some(std::ffi::OsStr::new("files")))
                    .and_then(|p| p.parent())
                    .map(Path::to_path_buf)
                else {
                    return Err("source is not inside a Trash files folder".to_string());
                };
                if let Err(err) = trash::validate_trash_root(&trash_dir) {
                    return Err(format!("Trash directory failed safety validation: {err}"));
                }
                let Some(name) = source.file_name().map(|n| n.to_os_string()) else {
                    return Err("trashed item has no filename".to_string());
                };
                let mut info_name = name.as_bytes().to_vec();
                info_name.extend_from_slice(b".trashinfo");
                let info_path = trash_dir
                    .join("info")
                    .join(std::ffi::OsString::from_vec(info_name));
                let mut plan_error = None;
                let source_stat = match lstat_info(&source) {
                    Ok(s) => Some(s),
                    Err(err) => {
                        plan_error = Some(format!("trashed item unavailable: {err}"));
                        None
                    }
                };
                let original = match trash::read_trash_info(&info_path) {
                    Ok((path, _)) => Some(path),
                    Err(err) => {
                        plan_error
                            .get_or_insert_with(|| format!("trash metadata unavailable: {err}"));
                        None
                    }
                };
                let target = req.restore_to.clone().or(original.clone());
                if target.is_none() && plan_error.is_none() {
                    plan_error = Some("original location unknown".to_string());
                }
                if source_stat.as_ref().is_some_and(|s| {
                    !matches!(
                        s.mode & libc::S_IFMT,
                        libc::S_IFREG | libc::S_IFDIR | libc::S_IFLNK
                    )
                }) {
                    plan_error = Some("unsupported special file type in Trash".to_string());
                }
                let stats =
                    if plan_error.is_none() && source_stat.as_ref().is_some_and(|s| s.is_dir()) {
                        match measure_source(&source, &self.cancel) {
                            Ok(s) => s,
                            Err(err) if err == "cancelled" => return Err("cancelled".to_string()),
                            Err(err) => {
                                plan_error = Some(err);
                                PlanStats {
                                    bytes: 0,
                                    entries: 0,
                                }
                            }
                        }
                    } else if let Some(stat) = &source_stat {
                        PlanStats {
                            bytes: if stat.is_regular() { stat.size } else { 0 },
                            entries: 1,
                        }
                    } else {
                        PlanStats {
                            bytes: 0,
                            entries: 0,
                        }
                    };
                let total_bytes = if plan_error.is_none() { stats.bytes } else { 0 };
                Ok(JobPlan {
                    items: vec![PlanItem {
                        index: 0,
                        source,
                        target,
                        source_stat,
                        stats,
                        plan_error,
                        trash_dir: Some(trash_dir),
                        restore_original: original,
                        archive_entry: None,
                    }],
                    dest_dir: None,
                    total_bytes,
                })
            }
            OperationKind::ExtractArchive => {
                if req.sources.len() != 1 {
                    return Err("extract requires exactly one archive file".to_string());
                }
                let archive_path = req.sources[0].clone();
                let dest = req
                    .destination
                    .clone()
                    .ok_or_else(|| "extraction destination folder missing".to_string())?;
                let dest_stat = lstat_info(&dest)
                    .map_err(|e| format!("extraction destination unavailable: {e}"))?;
                if !dest_stat.is_dir() {
                    return Err("extraction destination is not a folder".to_string());
                }
                let archive_stat =
                    lstat_info(&archive_path).map_err(|e| format!("archive unavailable: {e}"))?;
                if !archive_stat.is_regular() {
                    return Err("archive is not a regular file".to_string());
                }
                let _kind = archive::detect_archive_kind(&archive_path).ok_or_else(|| {
                    "Unsupported archive format (supported: .tar, .tar.gz/.tgz, .zip)".to_string()
                })?;
                let limits = ArchiveLimits::default();
                let cancel = self.cancel.clone();
                let (_detected, all_entries) =
                    archive::list_archive(&archive_path, &limits, &move || {
                        cancel.load(Ordering::Acquire)
                    })?;
                let selected: Vec<ArchiveEntry> = match &req.archive_entries {
                    None => all_entries.clone(),
                    Some(names) => {
                        if names.is_empty() {
                            return Err("no archive entries selected".to_string());
                        }
                        let mut selected = Vec::new();
                        let mut seen = std::collections::HashSet::new();
                        for name in names {
                            let Some(entry) = all_entries.iter().find(|e| &e.name == name) else {
                                return Err(format!(
                                    "selected archive entry not found: {}",
                                    crate::fs::sanitize_os_str(std::ffi::OsStr::from_bytes(name))
                                ));
                            };
                            if seen.insert(entry.index) {
                                selected.push(entry.clone());
                            }
                        }
                        selected
                    }
                };
                if selected.is_empty() {
                    return Err("archive contains no entries to extract".to_string());
                }
                for entry in &selected {
                    if let Some(reason) = &entry.unsafe_reason {
                        return Err(format!(
                            "unsafe archive entry {} rejected: {reason}",
                            entry.display_name()
                        ));
                    }
                    if !entry.is_extractable() {
                        return Err(format!(
                            "archive entry {} cannot be extracted safely",
                            entry.display_name()
                        ));
                    }
                }
                let mut items = Vec::with_capacity(selected.len());
                let mut total_bytes = 0u64;
                for (index, entry) in selected.into_iter().enumerate() {
                    let target = archive::safe_join(&dest, &entry.name)?;
                    let bytes = if entry.kind == ArchiveEntryKind::File {
                        entry.size
                    } else {
                        0
                    };
                    total_bytes = total_bytes.saturating_add(bytes);
                    items.push(PlanItem {
                        index,
                        source: archive_path.clone(),
                        target: Some(target),
                        source_stat: Some(archive_stat),
                        stats: PlanStats { bytes, entries: 1 },
                        plan_error: None,
                        trash_dir: None,
                        restore_original: None,
                        archive_entry: Some(entry),
                    });
                }
                if total_bytes > limits.max_total_uncompressed {
                    return Err(format!(
                        "selected archive entries exceed total extraction limit ({} bytes)",
                        limits.max_total_uncompressed
                    ));
                }
                Ok(JobPlan {
                    items,
                    dest_dir: Some((dest, dest_stat)),
                    total_bytes,
                })
            }
        }
    }

    fn wait_conflict(
        &mut self,
        item_index: usize,
        total_items: usize,
        source: &Path,
        target: &Path,
        source_is_dir: bool,
    ) -> Option<ConflictChoice> {
        if let Some(choice) = self.policy_override {
            return Some(choice);
        }
        let initial = match self.request.policy {
            ConflictPolicy::Ask => None,
            ConflictPolicy::Skip => Some(ConflictChoice::Skip),
            ConflictPolicy::KeepBoth => Some(ConflictChoice::KeepBoth),
            ConflictPolicy::ReplaceAuthorized => Some(ConflictChoice::Replace),
        };
        if let Some(choice) = initial {
            return Some(choice);
        }
        let conflict_id = self.next_conflict;
        self.next_conflict += 1;
        let prompt = ConflictPrompt {
            job_id: self.job_id,
            conflict_id,
            item_index,
            total_items,
            source: source.to_path_buf(),
            target: target.to_path_buf(),
            source_is_dir,
            source_label: crate::fs::sanitize_os_str(source.as_os_str()),
            target_label: crate::fs::sanitize_os_str(target.as_os_str()),
            kind: self.request.kind,
        };
        let _ = self.emitter.send(OpEvent::Conflict(prompt));
        self.progress.state = JobState::WaitingConflict;
        self.progress.current = Some(format!(
            "Waiting for conflict decision: {}",
            crate::fs::sanitize_os_str(target.as_os_str())
        ));
        self.emit_progress(true);
        let (lock, cv) = &*self.conflicts;
        loop {
            if self.cancelled() {
                self.progress.state = JobState::Running;
                return None;
            }
            let mut map = match lock.lock() {
                Ok(map) => map,
                Err(poisoned) => poisoned.into_inner(),
            };
            if let Some(decision) = map.remove(&(self.job_id, conflict_id)) {
                if decision.apply_to_remaining {
                    self.policy_override = Some(decision.choice);
                }
                drop(map);
                self.progress.state = JobState::Running;
                self.emit_progress(true);
                return Some(decision.choice);
            }
            let (new_map, _timeout) = match cv.wait_timeout(map, Duration::from_millis(25)) {
                Ok(result) => result,
                Err(poisoned) => poisoned.into_inner(),
            };
            drop(new_map);
        }
    }

    fn plan_conflict(
        &mut self,
        item_index: usize,
        total_items: usize,
        source: &Path,
        target: &Path,
        source_is_dir: bool,
    ) -> Result<ConflictPlan, String> {
        let existing = match lstat_info(target) {
            Ok(stat) => Some(stat),
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => return Err(format!("cannot inspect destination: {err}")),
        };
        let Some(existing_stat) = existing else {
            return Ok(ConflictPlan::Normal(target.to_path_buf()));
        };
        let choice = self
            .wait_conflict(item_index, total_items, source, target, source_is_dir)
            .ok_or_else(|| "cancelled".to_string())?;
        match choice {
            ConflictChoice::Skip => Ok(ConflictPlan::Skip),
            ConflictChoice::KeepBoth => {
                let parent = target
                    .parent()
                    .ok_or_else(|| "destination has no parent".to_string())?;
                let name = target
                    .file_name()
                    .ok_or_else(|| "destination has no filename".to_string())?;
                let unique = unique_name(parent, name);
                Ok(ConflictPlan::KeptBoth(parent.join(unique)))
            }
            ConflictChoice::Replace => {
                if target == source {
                    return Err("cannot replace a source item with itself".to_string());
                }
                Ok(ConflictPlan::Replace(target.to_path_buf(), existing_stat))
            }
        }
    }

    fn execute_item(&mut self, index: usize, item: &PlanItem) -> ItemExec {
        if let Some(err) = &item.plan_error {
            return ItemExec::failed(err.clone());
        }
        let _planned_entries = item.stats.entries;
        let result = match self.request.kind {
            OperationKind::CreateFile => self.exec_create(index, item, false),
            OperationKind::CreateFolder => self.exec_create(index, item, true),
            OperationKind::Rename | OperationKind::RecoveryRename => self.exec_rename(index, item),
            OperationKind::BatchRename | OperationKind::RecoveryBatchRename => {
                Err("batch rename executes through staged components".to_string())
            }
            OperationKind::Copy | OperationKind::Move | OperationKind::RecoveryMove => {
                self.exec_copy_move(index, item)
            }
            OperationKind::Trash
            | OperationKind::VerifiedDuplicateCleanup
            | OperationKind::RecoveryTrash => self.exec_trash(index, item),
            OperationKind::Restore => self.exec_restore(index, item),
            OperationKind::ExtractArchive => self.exec_archive_entry(index, item),
        };
        result.unwrap_or_else(|err| {
            if err == "cancelled" || self.cancelled() && err.contains("cancelled") {
                ItemExec {
                    outcome: ItemOutcome::Cancelled,
                    target: item.target.clone(),
                    bytes: 0,
                    error: None,
                    notes: vec!["cancelled; source preserved".to_string()],
                }
            } else {
                ItemExec::failed(err)
            }
        })
    }

    fn journal_intent(
        &mut self,
        item_id: usize,
        source: &Path,
        target: Option<&Path>,
        temp: Option<&Path>,
        note: &str,
    ) -> Result<(), String> {
        let record = JournalRecord::ItemIntent {
            job_id: self.job_id,
            item_id: item_id as u64,
            kind: self.request.kind,
            source: encode_path(source),
            target: target.map(encode_path),
            temp: temp.map(encode_path),
            note: note.to_string(),
        };
        self.append_journal(&record).map_err(|err| {
            format!("operation journal intent could not be persisted; no mutation performed: {err}")
        })
    }

    fn exec_create(
        &mut self,
        index: usize,
        item: &PlanItem,
        folder: bool,
    ) -> Result<ItemExec, String> {
        let (dest, dest_stat) = self.dest_dir_ref()?.clone();
        // Revalidate destination directory immediately before mutation.
        match lstat_info(&dest) {
            Ok(cur) if dest_stat.same_object(&cur) => {}
            _ => return Err("destination folder changed; operation cancelled".to_string()),
        }
        let target = item
            .target
            .clone()
            .ok_or_else(|| "destination missing".to_string())?;
        let plan = self.plan_conflict(
            index,
            self.progress.total_items,
            Path::new(""),
            &target,
            folder,
        )?;
        let (final_target, replace_stat, kept_both, skipped) = match plan {
            ConflictPlan::Skip => {
                return Ok(ItemExec {
                    outcome: ItemOutcome::Skipped,
                    target: Some(target),
                    bytes: 0,
                    error: None,
                    notes: vec!["existing destination skipped".to_string()],
                });
            }
            ConflictPlan::Normal(t) => (t, None, false, false),
            ConflictPlan::KeptBoth(t) => (t, None, true, false),
            ConflictPlan::Replace(t, s) => (t, Some(s), false, false),
        };
        let _ = skipped;
        match lstat_info(&dest) {
            Ok(cur) if dest_stat.same_object(&cur) => {}
            Ok(_) | Err(_) => {
                return Err("destination folder changed while waiting for conflict decision; operation cancelled".to_string());
            }
        }
        let parent = final_target
            .parent()
            .ok_or_else(|| "destination has no parent".to_string())?
            .to_path_buf();
        if folder {
            let (temp, _) = {
                let mut prepare = |path: &Path| {
                    self.journal_intent(
                        index,
                        Path::new(""),
                        Some(&final_target),
                        Some(path),
                        "create folder staging",
                    )
                };
                fsops::create_temp_dir_with_prepare(&parent, &mut prepare)
            }
            .map_err(|e| format!("cannot create staging folder: {e}"))?;
            if self.cancelled() {
                let _ = fsops::remove_any(&temp);
                return Ok(ItemExec {
                    outcome: ItemOutcome::Cancelled,
                    target: Some(final_target),
                    bytes: 0,
                    error: None,
                    notes: Vec::new(),
                });
            }
            match self.publish_temp(&temp, &final_target, replace_stat.as_ref()) {
                Ok(published) => Ok(ItemExec {
                    outcome: if replace_stat.is_some() {
                        ItemOutcome::Replaced
                    } else if kept_both {
                        ItemOutcome::KeptBoth
                    } else {
                        ItemOutcome::Succeeded
                    },
                    target: Some(final_target),
                    bytes: 0,
                    error: published.cleanup_error,
                    notes: published.notes,
                }),
                Err(err) => self.publish_failure_exec(&temp, &final_target, err, 0),
            }
        } else {
            let (temp, _name, _file) = {
                let mut prepare = |path: &Path| {
                    self.journal_intent(
                        index,
                        Path::new(""),
                        Some(&final_target),
                        Some(path),
                        "create file staging",
                    )
                };
                fsops::create_temp_file_with_prepare(&parent, 0o666, &mut prepare)
            }
            .map_err(|e| format!("cannot create new file: {e}"))?;
            drop(_file);
            if self.cancelled() {
                let _ = fsops::remove_any(&temp);
                return Ok(ItemExec {
                    outcome: ItemOutcome::Cancelled,
                    target: Some(final_target),
                    bytes: 0,
                    error: None,
                    notes: Vec::new(),
                });
            }
            match self.publish_temp(&temp, &final_target, replace_stat.as_ref()) {
                Ok(published) => Ok(ItemExec {
                    outcome: if replace_stat.is_some() {
                        ItemOutcome::Replaced
                    } else if kept_both {
                        ItemOutcome::KeptBoth
                    } else {
                        ItemOutcome::Succeeded
                    },
                    target: Some(final_target),
                    bytes: 0,
                    error: published.cleanup_error,
                    notes: published.notes,
                }),
                Err(err) => self.publish_failure_exec(&temp, &final_target, err, 0),
            }
        }
    }

    fn publish_failure_exec(
        &self,
        temp: &Path,
        target: &Path,
        failure: PublishFailure,
        bytes: u64,
    ) -> Result<ItemExec, String> {
        if !failure.retain_temp {
            let _ = fsops::remove_any(temp);
        }
        if failure.retain_temp {
            Ok(ItemExec {
                outcome: ItemOutcome::Failed,
                target: Some(target.to_path_buf()),
                bytes,
                error: Some(failure.message),
                notes: vec![
                    "ambiguous replacement artifacts retained and not removed automatically; manual review needed"
                        .to_string(),
                ],
            })
        } else {
            Err(failure.message)
        }
    }

    fn dest_dir_ref(&self) -> Result<&(PathBuf, StatInfo), String> {
        self.dest_dir
            .as_ref()
            .ok_or_else(|| "destination folder missing".to_string())
    }

    fn exec_rename(&mut self, index: usize, item: &PlanItem) -> Result<ItemExec, String> {
        let source = &item.source;
        let target = item
            .target
            .clone()
            .ok_or_else(|| "rename target missing".to_string())?;
        let plan_source = item
            .source_stat
            .ok_or_else(|| "source unavailable".to_string())?;
        let parent = target
            .parent()
            .ok_or_else(|| "rename target has no parent".to_string())?
            .to_path_buf();
        let (plan_parent, parent_stat) = self.dest_dir_ref()?.clone();
        if parent != *plan_parent {
            return Err("rename parent changed; operation cancelled".to_string());
        }
        match lstat_info(&parent) {
            Ok(cur) if parent_stat.same_object(&cur) => {}
            _ => return Err("destination folder changed; operation cancelled".to_string()),
        }
        let cur_source = lstat_info(source).map_err(|e| format!("source unavailable: {e}"))?;
        if !plan_source.unchanged(&cur_source) {
            return Err("source changed since planning; operation cancelled".to_string());
        }
        self.verify_precondition_for_item(index, "before rename mutation")?;
        let plan = self.plan_conflict(
            index,
            self.progress.total_items,
            source,
            &target,
            plan_source.is_dir(),
        )?;
        let (final_target, replace_stat, kept_both) = match plan {
            ConflictPlan::Skip => {
                return Ok(ItemExec {
                    outcome: ItemOutcome::Skipped,
                    target: Some(target),
                    bytes: 0,
                    error: None,
                    notes: vec!["existing destination skipped".to_string()],
                });
            }
            ConflictPlan::Normal(t) => (t, None, false),
            ConflictPlan::KeptBoth(t) => (t, None, true),
            ConflictPlan::Replace(t, s) => (t, Some(s), false),
        };
        match lstat_info(&parent) {
            Ok(now) if parent_stat.same_object(&now) => {}
            Ok(_) | Err(_) => {
                return Err("destination folder changed while waiting for conflict decision; operation cancelled".to_string());
            }
        }
        match lstat_info(source) {
            Ok(now) if plan_source.unchanged(&now) => {}
            Ok(_) | Err(_) => {
                return Err(
                    "source changed while waiting for conflict decision; operation cancelled"
                        .to_string(),
                );
            }
        }
        self.verify_precondition_for_item(index, "after conflict decision before rename")?;
        self.journal_intent(index, source, Some(&final_target), None, "rename")?;
        if self.cancelled() {
            return Ok(ItemExec {
                outcome: ItemOutcome::Cancelled,
                target: Some(final_target),
                bytes: 0,
                error: None,
                notes: Vec::new(),
            });
        }
        match self.rename_with_conflict(source, &final_target, replace_stat.as_ref()) {
            Ok((replaced, notes, cleanup_error)) => Ok(ItemExec {
                outcome: if replaced {
                    ItemOutcome::Replaced
                } else if kept_both {
                    ItemOutcome::KeptBoth
                } else {
                    ItemOutcome::Succeeded
                },
                target: Some(final_target),
                bytes: 0,
                error: cleanup_error,
                notes,
            }),
            Err(err) if err.starts_with("EXDEV:") => {
                // Rare (bind mount inside same folder); fall back to verified
                // cross-filesystem move semantics.
                self.cross_fs_transfer(
                    index,
                    source,
                    &final_target,
                    replace_stat.as_ref(),
                    kept_both,
                    true,
                    None,
                )
            }
            Err(err) => Err(err),
        }
    }

    fn rename_with_conflict(
        &self,
        source: &Path,
        target: &Path,
        replace: Option<&StatInfo>,
    ) -> Result<(bool, Vec<String>, Option<String>), String> {
        if let Some(expected) = replace {
            match lstat_info(target) {
                Ok(cur) if expected.unchanged(&cur) => {}
                Ok(_) => {
                    return Err(
                        "destination changed before replacement; operation cancelled".to_string(),
                    );
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    fsops::rename_noreplace(source, target)
                        .map_err(|e| format!("rename failed: {e}"))?;
                    return Ok((
                        false,
                        vec!["destination disappeared before publish".to_string()],
                        None,
                    ));
                }
                Err(err) => return Err(format!("inspect destination: {err}")),
            }
            match self.exchange_paths(source, target) {
                Ok(()) => {}
                Err(err) if err.raw_os_error() == Some(libc::EXDEV) => {
                    return Err(format!("EXDEV:{}", err));
                }
                Err(err) => return Err(format!("rename exchange failed: {err}")),
            }
            let mut notes = vec!["explicitly authorized replacement".to_string()];
            self.maybe_mutate_exchanged_destination(source);
            let verification = match lstat_info(source) {
                Ok(old) if expected.same_content(&old) => Ok(()),
                Ok(_) => Err("destination changed during replacement"),
                Err(_) => Err("replaced destination could not be verified"),
            };
            if let Err(reason) = verification {
                return match self.exchange_paths(source, target) {
                    Ok(()) => Err(format!(
                        "{reason} during atomic replacement; exchanged back"
                    )),
                    Err(rollback_err) => Err(format!(
                        "{reason} during atomic replacement and rollback failed; ambiguous artifacts retained: target {} and original source path {}; manual review needed: {rollback_err}",
                        crate::fs::sanitize_os_str(target.as_os_str()),
                        crate::fs::sanitize_os_str(source.as_os_str())
                    )),
                };
            }
            let cleanup_error = match fsops::remove_any(source) {
                Ok(()) => None,
                Err(err) => Some(format!(
                    "destination replaced but old destination could not be removed at source path: {err}"
                )),
            };
            if cleanup_error.is_none() {
                notes.push("old destination removed after atomic exchange".to_string());
            } else {
                notes.push(
                    "old destination remains at source path; manual review needed".to_string(),
                );
            }
            Ok((true, notes, cleanup_error))
        } else {
            match fsops::rename_noreplace(source, target) {
                Ok(()) => Ok((false, Vec::new(), None)),
                Err(err) if err.raw_os_error() == Some(libc::EXDEV) => {
                    Err(format!("EXDEV:{}", err))
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    Err("destination appeared before publish; operation cancelled".to_string())
                }
                Err(err) => Err(format!("rename failed: {err}")),
            }
        }
    }

    fn exec_copy_move(&mut self, index: usize, item: &PlanItem) -> Result<ItemExec, String> {
        let source = item.source.clone();
        let target = item
            .target
            .clone()
            .ok_or_else(|| "destination missing".to_string())?;
        let is_move = matches!(
            self.request.kind,
            OperationKind::Move | OperationKind::RecoveryMove
        );
        self.exec_copy_move_impl(index, item, &source, &target, is_move)
    }

    fn exec_copy_move_impl(
        &mut self,
        index: usize,
        item: &PlanItem,
        source: &Path,
        target: &Path,
        is_move: bool,
    ) -> Result<ItemExec, String> {
        let dest_dir = self.dest_dir_ref()?.clone();
        match lstat_info(&dest_dir.0) {
            Ok(cur) if dest_dir.1.same_object(&cur) => {}
            _ => return Err("destination folder changed; operation cancelled".to_string()),
        }
        if !dest_dir.1.is_dir() {
            return Err("destination is not a folder".to_string());
        }
        let plan_source = item
            .source_stat
            .ok_or_else(|| "source unavailable".to_string())?;
        let cur_source = lstat_info(source).map_err(|e| format!("source unavailable: {e}"))?;
        if !plan_source.unchanged(&cur_source) {
            return Err("source changed since planning; operation cancelled".to_string());
        }
        match cur_source.mode & libc::S_IFMT {
            libc::S_IFREG | libc::S_IFDIR | libc::S_IFLNK => {}
            _ => {
                return Err(format!(
                    "unsupported special file type ({}) — not operated on",
                    cur_source.kind_name()
                ));
            }
        }
        if cur_source.is_dir() && path_is_within(source, target) {
            return Err("cannot copy or move a folder into itself or its descendants".to_string());
        }
        if is_move && target == source {
            return Err("source and destination are the same path".to_string());
        }
        if lstat_info(target)
            .ok()
            .is_some_and(|existing| cur_source.same_object(&existing))
        {
            return Err(
                "source and destination are the same file identity; self-copy or self-move is rejected"
                    .to_string(),
            );
        }
        self.verify_precondition_for_item(index, "before copy/move mutation")?;
        let plan = self.plan_conflict(
            index,
            self.progress.total_items,
            source,
            target,
            cur_source.is_dir(),
        )?;
        let (final_target, replace_stat, kept_both) = match plan {
            ConflictPlan::Skip => {
                return Ok(ItemExec {
                    outcome: ItemOutcome::Skipped,
                    target: Some(target.to_path_buf()),
                    bytes: 0,
                    error: None,
                    notes: vec!["existing destination skipped".to_string()],
                });
            }
            ConflictPlan::Normal(t) => (t, None, false),
            ConflictPlan::KeptBoth(t) => (t, None, true),
            ConflictPlan::Replace(t, s) => (t, Some(s), false),
        };
        match lstat_info(&dest_dir.0) {
            Ok(now) if dest_dir.1.same_object(&now) => {}
            Ok(_) | Err(_) => {
                return Err("destination folder changed while waiting for conflict decision; operation cancelled".to_string());
            }
        }
        match lstat_info(source) {
            Ok(now) if plan_source.unchanged(&now) => {}
            Ok(_) | Err(_) => {
                return Err(
                    "source changed while waiting for conflict decision; operation cancelled"
                        .to_string(),
                );
            }
        }
        self.verify_precondition_for_item(index, "after conflict decision before copy/move")?;
        let target = final_target;
        let parent = target
            .parent()
            .ok_or_else(|| "destination has no parent".to_string())?
            .to_path_buf();
        let source_parent = source.parent().unwrap_or(source);

        // Same-filesystem move: atomic rename(s).
        if is_move
            && lstat_info(source_parent).ok().map(|s| s.dev)
                == lstat_info(&parent).ok().map(|s| s.dev)
        {
            self.journal_intent(index, source, Some(&target), None, "move rename")?;
            if self.cancelled() {
                return Ok(ItemExec {
                    outcome: ItemOutcome::Cancelled,
                    target: Some(target),
                    bytes: 0,
                    error: None,
                    notes: Vec::new(),
                });
            }
            return match self.rename_with_conflict(source, &target, replace_stat.as_ref()) {
                Ok((replaced, mut notes, cleanup_error)) => {
                    if cleanup_error.is_some() {
                        Ok(ItemExec {
                            outcome: ItemOutcome::Replaced,
                            target: Some(target),
                            bytes: 0,
                            error: cleanup_error,
                            notes,
                        })
                    } else {
                        notes.push("atomic same-filesystem move".to_string());
                        Ok(ItemExec {
                            outcome: if replaced {
                                ItemOutcome::Replaced
                            } else if kept_both {
                                ItemOutcome::KeptBoth
                            } else {
                                ItemOutcome::Succeeded
                            },
                            target: Some(target),
                            bytes: 0,
                            error: None,
                            notes,
                        })
                    }
                }
                Err(err) if err.starts_with("EXDEV:") => {
                    // fall through to cross-filesystem copy/verify/remove
                    self.cross_fs_transfer(
                        index,
                        source,
                        &target,
                        replace_stat.as_ref(),
                        kept_both,
                        true,
                        Some(&cur_source),
                    )
                }
                Err(err) => Err(err),
            };
        }
        self.cross_fs_transfer(
            index,
            source,
            &target,
            replace_stat.as_ref(),
            kept_both,
            is_move,
            Some(&cur_source),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn cross_fs_transfer(
        &mut self,
        index: usize,
        source: &Path,
        target: &Path,
        replace_stat: Option<&StatInfo>,
        kept_both: bool,
        remove_source_after: bool,
        _expected_source: Option<&StatInfo>,
    ) -> Result<ItemExec, String> {
        let parent = target
            .parent()
            .ok_or_else(|| "destination has no parent".to_string())?
            .to_path_buf();
        let mut nodes: Vec<fsops::CopiedNode> = Vec::new();
        let mut done_bytes = 0u64;
        let mut tracker = std::mem::take(&mut self.tracker);
        let cancel_flag = Arc::clone(&self.cancel);
        let cancel = move || cancel_flag.load(Ordering::Acquire);
        let (emitter, mut progress_snapshot, done_cell, last_cell) = self.progress_sink();
        let mut progress_cb = |delta: u64| {
            let val = done_cell.get().saturating_add(delta);
            done_cell.set(val);
            progress_snapshot.done_bytes = val;
            if last_cell.get().elapsed() >= PROGRESS_INTERVAL {
                let _ = emitter.send(OpEvent::JobUpdate(progress_snapshot.clone()));
                last_cell.set(Instant::now());
            }
        };
        let job_id = self.job_id;
        let kind = self.request.kind;
        let source_hex = encode_path(source);
        let target_hex = encode_path(target);
        let mut journal_ref = self.journal.take();
        let mut journal_calls = self.journal_calls;
        let fail_journal_call = self.config.fail_journal_call;
        let mut on_temp = |temp: &Path| -> Result<(), String> {
            if let Some(journal) = journal_ref.as_mut() {
                journal_calls = journal_calls.wrapping_add(1);
                if fail_journal_call == Some(journal_calls) {
                    return Err(
                        "operation journal intent could not be persisted; no mutation performed: injected journal write failure"
                            .to_string(),
                    );
                }
                let record = JournalRecord::ItemIntent {
                    job_id,
                    item_id: index as u64,
                    kind,
                    source: source_hex.clone(),
                    target: Some(target_hex.clone()),
                    temp: Some(encode_path(temp)),
                    note: if remove_source_after {
                        "cross-filesystem move staging".to_string()
                    } else {
                        "copy staging".to_string()
                    },
                };
                journal.append(&record).map_err(|err| {
                    format!(
                        "operation journal intent could not be persisted; no mutation performed: {err}"
                    )
                })?;
            }
            Ok(())
        };
        let faults = FaultConfig {
            write_fail_after: self.config.write_fail_after,
            chunk_delay: self.config.copy_delay,
        };
        let staged: Result<StagedCopy, String> = fsops::stage_copy(
            source,
            &parent,
            &mut tracker,
            &cancel,
            &mut progress_cb,
            self.progress.total_bytes,
            &mut done_bytes,
            Some(&mut nodes),
            &faults,
            &mut on_temp,
        );
        self.journal = journal_ref;
        self.journal_calls = journal_calls;
        self.tracker = tracker;
        self.progress.done_bytes = done_cell.get();
        let staged = match staged {
            Ok(s) => s,
            Err(err) if err == "cancelled" => {
                return Ok(ItemExec {
                    outcome: ItemOutcome::Cancelled,
                    target: Some(target.to_path_buf()),
                    bytes: 0,
                    error: None,
                    notes: vec!["cancelled before publication; source preserved".to_string()],
                });
            }
            Err(err) => return Err(err),
        };
        let temp = staged.temp.clone();
        if self.cancelled() {
            let _ = fsops::remove_any(&temp);
            return Ok(ItemExec {
                outcome: ItemOutcome::Cancelled,
                target: Some(target.to_path_buf()),
                bytes: 0,
                error: None,
                notes: vec!["cancelled before destination publication; staging removed and source preserved".to_string()],
            });
        }
        let published = match self.publish_temp(&temp, target, replace_stat) {
            Ok(p) => p,
            Err(err) => return self.publish_failure_exec(&temp, target, err, 0),
        };
        fsops::rebase_tracker(&mut self.tracker, &temp, target);
        let mut notes = staged.notes.clone();
        notes.extend(published.notes);
        let mut error = published.cleanup_error;
        let outcome_base = if replace_stat.is_some() {
            ItemOutcome::Replaced
        } else if kept_both {
            ItemOutcome::KeptBoth
        } else {
            ItemOutcome::Succeeded
        };
        if let Some(delay) = self.config.post_publish_delay {
            thread::sleep(delay);
        }
        if self.cancelled() {
            if remove_source_after {
                notes.push(
                    "cancellation requested after destination publication; complete destination retained and source preserved"
                        .to_string(),
                );
                return Ok(ItemExec {
                    outcome: ItemOutcome::Cancelled,
                    target: Some(target.to_path_buf()),
                    bytes: staged.bytes,
                    error: None,
                    notes,
                });
            }
            notes.push(
                "cancellation arrived after complete destination publication; complete destination retained"
                    .to_string(),
            );
        }
        if remove_source_after {
            // Durability barrier before any source removal.
            if let Err(err) = fsops::sync_tree(target) {
                error = Some(format!(
                    "destination published but durability sync failed; source preserved: {err}"
                ));
                return Ok(ItemExec {
                    outcome: ItemOutcome::Failed,
                    target: Some(target.to_path_buf()),
                    bytes: staged.bytes,
                    error,
                    notes,
                });
            }
            if let Err(err) = fsops::fsync_dir(&parent) {
                error = Some(format!(
                    "destination published but parent sync failed; source preserved: {err}"
                ));
                return Ok(ItemExec {
                    outcome: ItemOutcome::Failed,
                    target: Some(target.to_path_buf()),
                    bytes: staged.bytes,
                    error,
                    notes,
                });
            }
            if self.cancelled() {
                notes.push(
                    "cancellation requested before source removal; complete destination retained and source preserved"
                        .to_string(),
                );
                return Ok(ItemExec {
                    outcome: ItemOutcome::Cancelled,
                    target: Some(target.to_path_buf()),
                    bytes: staged.bytes,
                    error: None,
                    notes,
                });
            }
            if let Err(err) = self.verify_precondition_for_item(index, "before source removal") {
                return Ok(ItemExec {
                    outcome: ItemOutcome::Failed,
                    target: Some(target.to_path_buf()),
                    bytes: staged.bytes,
                    error: Some(format!(
                        "{err}; source preserved, destination retained for review"
                    )),
                    notes,
                });
            }
            match fsops::verify_and_remove_source_nodes(&nodes) {
                Ok(()) => {
                    if self.cancelled() {
                        notes.push(
                            "cancellation arrived after source removal commit; operation completed"
                                .to_string(),
                        );
                    }
                    notes.push(
                        "cross-filesystem move: destination published, synced and verified before source removal"
                            .to_string(),
                    );
                    Ok(ItemExec {
                        outcome: outcome_base,
                        target: Some(target.to_path_buf()),
                        bytes: staged.bytes,
                        error,
                        notes,
                    })
                }
                Err(err) => Ok(ItemExec {
                    outcome: ItemOutcome::Failed,
                    target: Some(target.to_path_buf()),
                    bytes: staged.bytes,
                    error: Some(format!(
                        "destination published; source preservation outcome: {err}"
                    )),
                    notes: {
                        notes.push(
                            "destination copy is intact; source may remain at original path"
                                .to_string(),
                        );
                        notes
                    },
                }),
            }
        } else {
            Ok(ItemExec {
                outcome: outcome_base,
                target: Some(target.to_path_buf()),
                bytes: staged.bytes,
                error,
                notes,
            })
        }
    }

    fn exec_trash(&mut self, index: usize, item: &PlanItem) -> Result<ItemExec, String> {
        let source = &item.source;
        let plan_source = item
            .source_stat
            .ok_or_else(|| "source unavailable".to_string())?;
        let cur = lstat_info(source).map_err(|e| format!("source unavailable: {e}"))?;
        let hardlink_alias_after_own_trash =
            matches!(self.request.kind, OperationKind::VerifiedDuplicateCleanup)
                && self
                    .duplicate_trashed_inodes
                    .contains(&(plan_source.dev, plan_source.ino));
        let source_matches_plan = if hardlink_alias_after_own_trash {
            plan_source.same_content(&cur)
        } else {
            plan_source.unchanged(&cur)
        };
        if !source_matches_plan {
            return Err("source changed since planning; operation cancelled".to_string());
        }
        self.verify_precondition_for_item(index, "before Trash mutation")?;
        let trash_dir = item
            .trash_dir
            .clone()
            .unwrap_or_else(|| trash::trash_dir_for_source(source));
        // Recompute actual trash dir/ensure layout (may differ if filesystem
        // changed since planning).
        trash::ensure_trash_layout(&trash_dir).map_err(|e| format!("cannot prepare Trash: {e}"))?;
        let name = source
            .file_name()
            .ok_or_else(|| "source has no filename".to_string())?;
        let unique = trash::unique_trash_name(&trash_dir, name);
        let dest = trash::trash_files_dir(&trash_dir).join(&unique);
        if cur.is_dir() && path_is_within(source, &trash_dir) {
            return Err("cannot move a folder that contains the Trash into Trash".to_string());
        }
        let info_path = {
            let mut bytes = unique.as_bytes().to_vec();
            bytes.extend_from_slice(b".trashinfo");
            trash_dir
                .join("info")
                .join(std::ffi::OsString::from_vec(bytes))
        };
        let info_text = trash::format_trash_info(source, &trash::utc_timestamp());
        let same_dev = lstat_info(source.parent().unwrap_or(source))
            .ok()
            .map(|s| s.dev)
            == lstat_info(&trash::trash_files_dir(&trash_dir))
                .ok()
                .map(|s| s.dev);
        if same_dev {
            self.journal_intent(index, source, Some(&dest), None, "move to trash")?;
            if self.cancelled() {
                return Ok(ItemExec {
                    outcome: ItemOutcome::Cancelled,
                    target: Some(dest),
                    bytes: 0,
                    error: None,
                    notes: vec!["cancelled before Trash mutation; source preserved".to_string()],
                });
            }
            self.verify_precondition_for_item(index, "immediately before Trash publication")?;
            // Write info atomically first, then rename source; rollback info
            // if the rename fails so no orphan metadata is left.
            write_info_atomic(&trash_dir, &info_path, info_text.as_bytes())?;
            if let Err(err) = fsops::rename_noreplace(source, &dest) {
                let _ = fs::remove_file(&info_path);
                return Err(format!("move to Trash failed: {err}"));
            }
            let _ = fsops::fsync_dir(&trash::trash_files_dir(&trash_dir));
            let _ = fsops::fsync_dir(&trash_dir.join("info"));
            Ok(ItemExec {
                outcome: ItemOutcome::Succeeded,
                target: Some(dest),
                bytes: 0,
                error: None,
                notes: vec![format!(
                    "moved atomically to {}",
                    crate::fs::sanitize_os_str(trash_dir.as_os_str())
                )],
            })
        } else {
            // Cross-filesystem trash: copy into trash staging, publish, write
            // info, sync, then remove source after verification.
            let files_dir = trash::trash_files_dir(&trash_dir);
            let mut done = 0u64;
            let mut tracker = std::mem::take(&mut self.tracker);
            let cancel_flag = Arc::clone(&self.cancel);
            let cancel = move || cancel_flag.load(Ordering::Acquire);
            let mut progress_cb = |_delta: u64| {};
            let mut nodes = Vec::new();
            let source_hex = encode_path(source);
            let dest_hex = encode_path(&dest);
            let mut journal_ref = self.journal.take();
            let mut journal_calls = self.journal_calls;
            let fail_journal_call = self.config.fail_journal_call;
            let mut on_temp = |temp: &Path| -> Result<(), String> {
                if let Some(journal) = journal_ref.as_mut() {
                    journal_calls = journal_calls.wrapping_add(1);
                    if fail_journal_call == Some(journal_calls) {
                        return Err(
                            "operation journal intent could not be persisted; no mutation performed: injected journal write failure"
                                .to_string(),
                        );
                    }
                    let record = JournalRecord::ItemIntent {
                        job_id: self.job_id,
                        item_id: index as u64,
                        kind: self.request.kind,
                        source: source_hex.clone(),
                        target: Some(dest_hex.clone()),
                        temp: Some(encode_path(temp)),
                        note: "cross-filesystem trash staging".to_string(),
                    };
                    journal.append(&record).map_err(|err| {
                        format!(
                            "operation journal intent could not be persisted; no mutation performed: {err}"
                        )
                    })?;
                }
                Ok(())
            };
            let faults = FaultConfig {
                write_fail_after: self.config.write_fail_after,
                chunk_delay: self.config.copy_delay,
            };
            self.verify_precondition_for_item(index, "before cross-filesystem Trash staging")?;
            let staged = fsops::stage_copy(
                source,
                &files_dir,
                &mut tracker,
                &cancel,
                &mut progress_cb,
                self.progress.total_bytes,
                &mut done,
                Some(&mut nodes),
                &faults,
                &mut on_temp,
            );
            self.journal = journal_ref;
            self.journal_calls = journal_calls;
            self.tracker = tracker;
            let staged = match staged {
                Ok(s) => s,
                Err(err) if err == "cancelled" => {
                    return Ok(ItemExec {
                        outcome: ItemOutcome::Cancelled,
                        target: Some(dest),
                        bytes: 0,
                        error: None,
                        notes: vec!["cancelled before publication; source preserved".to_string()],
                    });
                }
                Err(err) => return Err(err),
            };
            let temp = staged.temp.clone();
            if self.cancelled() {
                let _ = fsops::remove_any(&temp);
                return Ok(ItemExec {
                    outcome: ItemOutcome::Cancelled,
                    target: Some(dest),
                    bytes: 0,
                    error: None,
                    notes: vec![
                        "cancelled before Trash publication; staging removed and source preserved"
                            .to_string(),
                    ],
                });
            }
            let published = match self.publish_temp(&temp, &dest, None) {
                Ok(p) => p,
                Err(err) => return self.publish_failure_exec(&temp, &dest, err, 0),
            };
            if let Err(err) = write_info_atomic(&trash_dir, &info_path, info_text.as_bytes()) {
                let _ = fsops::remove_any(&dest);
                return Err(format!(
                    "cannot write Trash metadata; source preserved: {err}"
                ));
            }
            if let Err(err) = fsops::sync_tree(&dest).and_then(|_| fsops::fsync_dir(&files_dir)) {
                let _ = fs::remove_file(&info_path);
                let _ = fsops::remove_any(&dest);
                return Err(format!(
                    "Trash copy durability failed; source preserved: {err}"
                ));
            }
            if let Some(delay) = self.config.post_publish_delay {
                thread::sleep(delay);
            }
            let mut notes = staged.notes;
            notes.extend(published.notes);
            if self.cancelled() {
                notes.push(
                    "cancellation requested after Trash publication; complete Trash copy and metadata retained and source preserved"
                        .to_string(),
                );
                return Ok(ItemExec {
                    outcome: ItemOutcome::Cancelled,
                    target: Some(dest),
                    bytes: staged.bytes,
                    error: None,
                    notes,
                });
            }
            if let Err(err) = self
                .verify_precondition_for_item(index, "before cross-filesystem Trash source removal")
            {
                let _ = fs::remove_file(&info_path);
                let _ = fsops::remove_any(&dest);
                return Err(format!(
                    "{err}; source preserved and unpublished Trash copy removed"
                ));
            }
            notes.push(
                "cross-filesystem Trash copy verified and synced before source removal".to_string(),
            );
            match fsops::verify_and_remove_source_nodes(&nodes) {
                Ok(()) => {
                    if self.cancelled() {
                        notes.push(
                            "cancellation arrived after source removal commit; operation completed"
                                .to_string(),
                        );
                    }
                    Ok(ItemExec {
                        outcome: ItemOutcome::Succeeded,
                        target: Some(dest),
                        bytes: staged.bytes,
                        error: None,
                        notes,
                    })
                }
                Err(err) => Ok(ItemExec {
                    outcome: ItemOutcome::Failed,
                    target: Some(dest),
                    bytes: staged.bytes,
                    error: Some(format!(
                        "Trash copy written but source removal incomplete: {err}"
                    )),
                    notes,
                }),
            }
        }
    }

    fn exec_restore(&mut self, index: usize, item: &PlanItem) -> Result<ItemExec, String> {
        let source = &item.source;
        let plan_source = item
            .source_stat
            .ok_or_else(|| "trashed item unavailable".to_string())?;
        let cur = lstat_info(source).map_err(|e| format!("trashed item unavailable: {e}"))?;
        if !plan_source.unchanged(&cur) {
            return Err("trashed item changed since planning; operation cancelled".to_string());
        }
        let original = item
            .restore_original
            .clone()
            .or_else(|| item.target.clone())
            .ok_or_else(|| "original location unknown".to_string())?;
        let target = item.target.clone().unwrap_or_else(|| original.clone());
        let Some(parent) = target.parent().map(Path::to_path_buf) else {
            return Err("restore target has no parent folder".to_string());
        };
        let parent_stat =
            lstat_info(&parent).map_err(|e| format!("original folder unavailable: {e}"))?;
        if !parent_stat.is_dir() {
            return Err("original location is not a folder".to_string());
        }
        let plan = self.plan_conflict(
            index,
            self.progress.total_items,
            source,
            &target,
            cur.is_dir(),
        )?;
        let (final_target, replace_stat, kept_both) = match plan {
            ConflictPlan::Skip => {
                return Ok(ItemExec {
                    outcome: ItemOutcome::Skipped,
                    target: Some(target),
                    bytes: 0,
                    error: None,
                    notes: vec!["existing destination skipped; item remains in Trash".to_string()],
                });
            }
            ConflictPlan::Normal(t) => (t, None, false),
            ConflictPlan::KeptBoth(t) => (t, None, true),
            ConflictPlan::Replace(t, s) => (t, Some(s), false),
        };
        match lstat_info(&parent) {
            Ok(now) if parent_stat.same_object(&now) => {}
            Ok(_) | Err(_) => {
                return Err("original folder changed while waiting for conflict decision; operation cancelled".to_string());
            }
        }
        match lstat_info(source) {
            Ok(now) if plan_source.unchanged(&now) => {}
            Ok(_) | Err(_) => {
                return Err(
                    "trashed item changed while waiting for conflict decision; operation cancelled"
                        .to_string(),
                );
            }
        }
        let trash_dir = item
            .trash_dir
            .clone()
            .unwrap_or_else(|| trash::trash_dir_for_source(source));
        if let Err(err) = trash::validate_trash_root(&trash_dir) {
            return Err(format!("Trash directory failed safety validation: {err}"));
        }
        let same_dev = lstat_info(source.parent().unwrap_or(source))
            .ok()
            .map(|s| s.dev)
            == lstat_info(target.parent().unwrap_or(Path::new("/")))
                .ok()
                .map(|s| s.dev);
        let mut exec_result = if same_dev {
            self.journal_intent(index, source, Some(&final_target), None, "restore rename")?;
            if self.cancelled() {
                return Ok(ItemExec {
                    outcome: ItemOutcome::Cancelled,
                    target: Some(final_target),
                    bytes: 0,
                    error: None,
                    notes: Vec::new(),
                });
            }
            match self.rename_with_conflict(source, &final_target, replace_stat.as_ref()) {
                Ok((replaced, mut notes, cleanup_error)) => Ok(ItemExec {
                    outcome: if cleanup_error.is_some() || replaced {
                        ItemOutcome::Replaced
                    } else if kept_both {
                        ItemOutcome::KeptBoth
                    } else {
                        ItemOutcome::Succeeded
                    },
                    target: Some(final_target.clone()),
                    bytes: 0,
                    error: cleanup_error,
                    notes: {
                        notes.push("restored from Trash".to_string());
                        notes
                    },
                }),
                Err(err) if err.starts_with("EXDEV:") => self.cross_fs_transfer(
                    index,
                    source,
                    &final_target,
                    replace_stat.as_ref(),
                    kept_both,
                    true,
                    None,
                ),
                Err(err) => Err(err),
            }
        } else {
            self.cross_fs_transfer(
                index,
                source,
                &final_target,
                replace_stat.as_ref(),
                kept_both,
                true,
                None,
            )
        }?;
        if exec_result.outcome.is_success() {
            let mut info_bytes = source
                .file_name()
                .map(|n| n.as_bytes().to_vec())
                .unwrap_or_default();
            info_bytes.extend_from_slice(b".trashinfo");
            let info_path = trash_dir
                .join("info")
                .join(std::ffi::OsString::from_vec(info_bytes));
            if let Err(err) = fs::remove_file(&info_path)
                && err.kind() != io::ErrorKind::NotFound
            {
                exec_result.notes.push(format!(
                    "restored item but trash metadata could not be removed: {err}"
                ));
            }
        }
        Ok(exec_result)
    }

    fn ensure_archive_parent_dirs(&self, dest_root: &Path, target: &Path) -> Result<(), String> {
        let parent = target
            .parent()
            .ok_or_else(|| "archive entry target has no parent folder".to_string())?;
        if !parent.starts_with(dest_root) {
            return Err("archive entry destination escapes the extraction folder".to_string());
        }
        if parent == dest_root {
            return Ok(());
        }
        let rel = parent
            .strip_prefix(dest_root)
            .map_err(|_| "archive entry destination escapes the extraction folder".to_string())?;
        let mut cur = dest_root.to_path_buf();
        for component in rel.components() {
            let std::path::Component::Normal(part) = component else {
                return Err("unsafe archive destination path component rejected".to_string());
            };
            cur.push(part);
            match lstat_info(&cur) {
                Ok(stat) if stat.is_symlink() => {
                    return Err(format!(
                        "destination parent is a symbolic link; extraction rejected: {}",
                        crate::fs::sanitize_os_str(cur.as_os_str())
                    ));
                }
                Ok(stat) if stat.is_dir() => {}
                Ok(_) => {
                    return Err(format!(
                        "destination parent is not a folder; extraction rejected: {}",
                        crate::fs::sanitize_os_str(cur.as_os_str())
                    ));
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir(&cur).map_err(|e| {
                        format!(
                            "cannot create extraction parent folder {}: {e}",
                            crate::fs::sanitize_os_str(cur.as_os_str())
                        )
                    })?;
                }
                Err(err) => {
                    return Err(format!(
                        "destination parent unavailable ({}): {err}",
                        crate::fs::sanitize_os_str(cur.as_os_str())
                    ));
                }
            }
        }
        match lstat_info(parent) {
            Ok(stat) if stat.is_dir() => Ok(()),
            _ => {
                Err("destination parent changed during extraction; operation cancelled".to_string())
            }
        }
    }

    fn exec_archive_entry(&mut self, index: usize, item: &PlanItem) -> Result<ItemExec, String> {
        let entry = item
            .archive_entry
            .as_ref()
            .ok_or_else(|| "archive entry plan missing".to_string())?
            .clone();
        let archive_path = item.source.clone();
        let target = item
            .target
            .clone()
            .ok_or_else(|| "archive entry target missing".to_string())?;
        let (dest_root, dest_stat) = self.dest_dir_ref()?.clone();
        match lstat_info(&dest_root) {
            Ok(cur) if dest_stat.same_object(&cur) => {}
            _ => return Err("destination folder changed; operation cancelled".to_string()),
        }
        if !target.starts_with(&dest_root) {
            return Err("archive entry would escape extraction folder".to_string());
        }
        let plan_archive = item
            .source_stat
            .ok_or_else(|| "archive unavailable".to_string())?;
        let cur_archive =
            lstat_info(&archive_path).map_err(|e| format!("archive unavailable: {e}"))?;
        if !plan_archive.unchanged(&cur_archive) {
            return Err("archive changed since planning; operation cancelled".to_string());
        }
        let kind = archive::detect_archive_kind(&archive_path).ok_or_else(|| {
            "Unsupported archive format (supported: .tar, .tar.gz/.tgz, .zip)".to_string()
        })?;
        let limits = ArchiveLimits {
            chunk_delay: self.config.copy_delay,
            ..ArchiveLimits::default()
        };
        if entry.kind == ArchiveEntryKind::Directory {
            if let Ok(existing) = lstat_info(&target)
                && existing.is_dir()
            {
                return Ok(ItemExec {
                    outcome: ItemOutcome::Succeeded,
                    target: Some(target),
                    bytes: 0,
                    error: None,
                    notes: vec!["folder already exists; archive folder merged".to_string()],
                });
            }
            let plan = self.plan_conflict(
                index,
                self.progress.total_items,
                &archive_path,
                &target,
                true,
            )?;
            let (final_target, replace_stat, kept_both) = match plan {
                ConflictPlan::Skip => {
                    return Ok(ItemExec {
                        outcome: ItemOutcome::Skipped,
                        target: Some(target),
                        bytes: 0,
                        error: None,
                        notes: vec!["existing destination skipped".to_string()],
                    });
                }
                ConflictPlan::Normal(t) => (t, None, false),
                ConflictPlan::KeptBoth(t) => (t, None, true),
                ConflictPlan::Replace(t, s) => (t, Some(s), false),
            };
            match lstat_info(&dest_root) {
                Ok(now) if dest_stat.same_object(&now) => {}
                _ => {
                    return Err(
                        "destination folder changed while waiting for conflict decision; operation cancelled"
                            .to_string(),
                    );
                }
            }
            self.ensure_archive_parent_dirs(&dest_root, &final_target)?;
            let parent = final_target
                .parent()
                .ok_or_else(|| "archive folder target has no parent".to_string())?
                .to_path_buf();
            let (temp, _) = {
                let mut prepare = |path: &Path| {
                    self.journal_intent(
                        index,
                        &archive_path,
                        Some(&final_target),
                        Some(path),
                        "extract archive folder staging",
                    )
                };
                fsops::create_temp_dir_with_prepare(&parent, &mut prepare)
            }
            .map_err(|e| format!("cannot create extraction staging folder: {e}"))?;
            if self.cancelled() {
                let _ = fsops::remove_any(&temp);
                return Ok(ItemExec {
                    outcome: ItemOutcome::Cancelled,
                    target: Some(final_target),
                    bytes: 0,
                    error: None,
                    notes: vec!["cancelled before publication; source preserved".to_string()],
                });
            }
            if let Ok(after) = lstat_info(&archive_path)
                && !plan_archive.unchanged(&after)
            {
                let _ = fsops::remove_any(&temp);
                return Err(
                    "archive changed during extraction; destination not published".to_string(),
                );
            }
            return match self.publish_temp(&temp, &final_target, replace_stat.as_ref()) {
                Ok(published) => Ok(ItemExec {
                    outcome: if replace_stat.is_some() {
                        ItemOutcome::Replaced
                    } else if kept_both {
                        ItemOutcome::KeptBoth
                    } else {
                        ItemOutcome::Succeeded
                    },
                    target: Some(final_target),
                    bytes: 0,
                    error: published.cleanup_error,
                    notes: {
                        let mut notes = vec!["archive folder extracted".to_string()];
                        notes.extend(published.notes);
                        notes
                    },
                }),
                Err(err) => self.publish_failure_exec(&temp, &final_target, err, 0),
            };
        }
        let plan = self.plan_conflict(
            index,
            self.progress.total_items,
            &archive_path,
            &target,
            false,
        )?;
        let (final_target, replace_stat, kept_both) = match plan {
            ConflictPlan::Skip => {
                return Ok(ItemExec {
                    outcome: ItemOutcome::Skipped,
                    target: Some(target),
                    bytes: 0,
                    error: None,
                    notes: vec!["existing destination skipped".to_string()],
                });
            }
            ConflictPlan::Normal(t) => (t, None, false),
            ConflictPlan::KeptBoth(t) => (t, None, true),
            ConflictPlan::Replace(t, s) => (t, Some(s), false),
        };
        match lstat_info(&dest_root) {
            Ok(now) if dest_stat.same_object(&now) => {}
            _ => {
                return Err(
                    "destination folder changed while waiting for conflict decision; operation cancelled"
                        .to_string(),
                );
            }
        }
        let parent = final_target
            .parent()
            .ok_or_else(|| "archive entry target has no parent".to_string())?
            .to_path_buf();
        self.journal_intent(
            index,
            &archive_path,
            Some(&final_target),
            None,
            "extract archive entry",
        )?;
        self.ensure_archive_parent_dirs(&dest_root, &final_target)?;
        let (temp, _name, mut file) = fsops::create_temp_file(&parent, 0o600)
            .map_err(|e| format!("cannot create extraction staging file: {e}"))?;
        if let Err(err) = self.journal_intent(
            index,
            &archive_path,
            Some(&final_target),
            Some(&temp),
            "extract archive entry staging",
        ) {
            drop(file);
            let _ = fsops::remove_any(&temp);
            return Err(err);
        }
        let cancel_flag = Arc::clone(&self.cancel);
        let cancel = move || cancel_flag.load(Ordering::Acquire);
        let data = match archive::extract_entry_bytes(
            &archive_path,
            kind,
            entry.index,
            &limits,
            &cancel,
        ) {
            Ok(data) => data,
            Err(err) => {
                drop(file);
                let _ = fsops::remove_any(&temp);
                return Err(err);
            }
        };
        if data.len() as u64 != entry.size {
            drop(file);
            let _ = fsops::remove_any(&temp);
            return Err(
                "archive entry size changed during extraction; destination not published"
                    .to_string(),
            );
        }
        if let Err(err) = file.write_all(&data) {
            drop(file);
            let _ = fsops::remove_any(&temp);
            return Err(format!("write extracted file: {err}"));
        }
        if let Err(err) = file.sync_all() {
            drop(file);
            let _ = fsops::remove_any(&temp);
            return Err(format!("sync extracted file: {err}"));
        }
        drop(file);
        if entry.mode & 0o777 != 0 {
            let _ = fs::set_permissions(&temp, fs::Permissions::from_mode(entry.mode & 0o777));
        }
        if self.cancelled() {
            let _ = fsops::remove_any(&temp);
            return Ok(ItemExec {
                outcome: ItemOutcome::Cancelled,
                target: Some(final_target),
                bytes: 0,
                error: None,
                notes: vec![
                    "cancelled before publication; staging removed and source preserved"
                        .to_string(),
                ],
            });
        }
        if let Ok(after) = lstat_info(&archive_path)
            && !plan_archive.unchanged(&after)
        {
            let _ = fsops::remove_any(&temp);
            return Err("archive changed during extraction; destination not published".to_string());
        }
        let bytes = data.len() as u64;
        match self.publish_temp(&temp, &final_target, replace_stat.as_ref()) {
            Ok(published) => Ok(ItemExec {
                outcome: if replace_stat.is_some() {
                    ItemOutcome::Replaced
                } else if kept_both {
                    ItemOutcome::KeptBoth
                } else {
                    ItemOutcome::Succeeded
                },
                target: Some(final_target),
                bytes,
                error: published.cleanup_error,
                notes: {
                    let mut notes = vec![format!(
                        "extracted {} from archive {}",
                        entry.display_name(),
                        crate::fs::sanitize_os_str(archive_path.as_os_str())
                    )];
                    notes.extend(published.notes);
                    notes
                },
            }),
            Err(err) => self.publish_failure_exec(&temp, &final_target, err, 0),
        }
    }

    fn publish_temp(
        &self,
        temp: &Path,
        target: &Path,
        replace: Option<&StatInfo>,
    ) -> Result<Published, PublishFailure> {
        let mut notes = Vec::new();
        let cleanup_error;
        if let Some(expected) = replace {
            match lstat_info(target) {
                Ok(cur) if expected.unchanged(&cur) => {}
                Ok(_) => {
                    return Err(PublishFailure::new(
                        "destination changed before replacement; operation cancelled",
                    ));
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    fsops::rename_noreplace(temp, target)
                        .map_err(|e| PublishFailure::new(format!("publish failed: {e}")))?;
                    return Ok(Published {
                        notes: vec!["destination disappeared before publish".to_string()],
                        cleanup_error: None,
                    });
                }
                Err(err) => {
                    return Err(PublishFailure::new(format!("inspect destination: {err}")));
                }
            }
            match self.exchange_paths(temp, target) {
                Ok(()) => {}
                Err(err) => {
                    return Err(PublishFailure::new(format!(
                        "atomic replacement failed: {err}"
                    )));
                }
            }
            self.maybe_mutate_exchanged_destination(temp);
            let verification = match lstat_info(temp) {
                Ok(old) if expected.same_content(&old) => Ok(()),
                Ok(_) => Err("destination changed during atomic replacement"),
                Err(_) => Err("replaced destination could not be verified"),
            };
            if let Err(reason) = verification {
                return match self.exchange_paths(temp, target) {
                    Ok(()) => Err(PublishFailure::new(format!("{reason}; exchanged back"))),
                    Err(rollback_err) => Err(PublishFailure::retained(format!(
                        "{reason} and rollback failed; ambiguous artifacts retained: target {} and staging {}; manual review needed: {rollback_err}",
                        crate::fs::sanitize_os_str(target.as_os_str()),
                        crate::fs::sanitize_os_str(temp.as_os_str())
                    ))),
                };
            }
            cleanup_error = match fsops::remove_any(temp) {
                Ok(()) => None,
                Err(err) => Some(format!(
                    "destination replaced but old destination could not be removed at staging path: {err}"
                )),
            };
            if cleanup_error.is_none() {
                notes.push("explicitly authorized replacement".to_string());
            } else {
                notes.push(
                    "old destination remains at the recorded staging path; manual review needed"
                        .to_string(),
                );
            }
        } else {
            match fsops::rename_noreplace(temp, target) {
                Ok(()) => cleanup_error = None,
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(PublishFailure::new(
                        "destination appeared before publication; operation cancelled",
                    ));
                }
                Err(err) => {
                    return Err(PublishFailure::new(format!("publish failed: {err}")));
                }
            }
        }
        Ok(Published {
            notes,
            cleanup_error,
        })
    }
}

struct PublishFailure {
    message: String,
    retain_temp: bool,
}

impl PublishFailure {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retain_temp: false,
        }
    }
    fn retained(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retain_temp: true,
        }
    }
}

struct Published {
    notes: Vec<String>,
    cleanup_error: Option<String>,
}

fn measure_source(path: &Path, cancel: &Arc<AtomicBool>) -> Result<PlanStats, String> {
    fn walk(
        path: &Path,
        cancel: &Arc<AtomicBool>,
        depth: usize,
        stats: &mut PlanStats,
    ) -> Result<(), String> {
        if cancel.load(Ordering::Acquire) {
            return Err("cancelled".to_string());
        }
        if depth > 256 {
            return Err("source folder is too deep to operate on safely".to_string());
        }
        let meta = lstat_info(path).map_err(|e| format!("source unavailable: {e}"))?;
        stats.entries = stats.entries.saturating_add(1);
        match meta.mode & libc::S_IFMT {
            libc::S_IFREG => {
                stats.bytes = stats.bytes.saturating_add(meta.size);
                Ok(())
            }
            libc::S_IFDIR => {
                let read = fs::read_dir(path).map_err(|e| {
                    format!(
                        "cannot read source folder {}: {e}",
                        crate::fs::sanitize_os_str(path.as_os_str())
                    )
                })?;
                let mut names = Vec::new();
                for entry in read {
                    let entry = entry.map_err(|e| format!("read source folder: {e}"))?;
                    names.push(entry.file_name());
                }
                names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
                for name in names {
                    if cancel.load(Ordering::Acquire) {
                        return Err("cancelled".to_string());
                    }
                    walk(&path.join(name), cancel, depth + 1, stats)?;
                }
                Ok(())
            }
            libc::S_IFLNK => Ok(()),
            _ => Err(format!(
                "unsupported special file type ({}) — not operated on: {}",
                meta.kind_name(),
                crate::fs::sanitize_os_str(path.as_os_str())
            )),
        }
    }
    let mut stats = PlanStats {
        bytes: 0,
        entries: 0,
    };
    walk(path, cancel, 0, &mut stats)?;
    Ok(stats)
}

fn receipt_content_fingerprint(
    kind: OperationKind,
    outcome: ItemOutcome,
    target: Option<&Path>,
) -> Option<ContentFingerprint> {
    if !outcome.is_success()
        || !matches!(
            kind,
            OperationKind::Rename
                | OperationKind::Move
                | OperationKind::BatchRename
                | OperationKind::Copy
        )
    {
        return None;
    }
    const MAX_RECEIPT_CONTENT_BYTES: u64 = 128 * 1024 * 1024;
    let path = target?;
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_file()
        && meta.len() > MAX_RECEIPT_CONTENT_BYTES
    {
        // Recovery for very large targets remains explicitly unavailable
        // rather than adding an unbounded post-copy read to every operation.
        return None;
    }
    let mut budget = MAX_RECEIPT_CONTENT_BYTES.min(MAX_PRECONDITION_HASH_BYTES);
    super::preconditions::capture_content_fingerprint(path, &mut budget, &|| false).ok()
}

fn item_label(source: &Path, target: &Option<PathBuf>) -> String {
    if let Some(target) = target {
        crate::fs::sanitize_os_str(target.as_os_str())
    } else if !source.as_os_str().is_empty() {
        crate::fs::sanitize_os_str(source.as_os_str())
    } else {
        String::new()
    }
}

fn write_info_atomic(trash_dir: &Path, info_path: &Path, content: &[u8]) -> Result<(), String> {
    let info_dir = trash_dir.join("info");
    let (temp, _name, mut file) = fsops::create_temp_file(&info_dir, 0o600)
        .map_err(|e| format!("cannot create trash metadata: {e}"))?;
    use std::io::Write;
    if let Err(err) = file.write_all(content).and_then(|_| file.sync_all()) {
        let _ = fs::remove_file(&temp);
        return Err(format!("write trash metadata: {err}"));
    }
    drop(file);
    match fsops::rename_noreplace(&temp, info_path) {
        Ok(()) => {
            let _ = fsops::fsync_dir(&info_dir);
            Ok(())
        }
        Err(err) => {
            let _ = fs::remove_file(&temp);
            Err(format!("publish trash metadata: {err}"))
        }
    }
}

/// Test/diagnostic helper: return state directory metadata without creating it.
pub fn operations_state_dir() -> PathBuf {
    state_dir()
}
