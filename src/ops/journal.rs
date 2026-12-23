//! Durable append-only operation journal and crash reconciliation.
//!
//! Every job records `JobStarted`, per-item intents (source, target, staging
//! temp path), per-item results and a final `JobFinished` receipt. Lines are
//! JSON with raw paths encoded as hex so non-UTF-8 names survive exactly.
//!
//! Crash recovery synthesizes `Interrupted` receipts for unfinished jobs and
//! lists the recorded/staging artifacts for manual review. It never deletes or
//! renames ambiguous artifacts automatically. Each active job holds a
//! per-job advisory lock so concurrent application instances neither
//! interleave journal lines nor recover another live instance's active jobs.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use super::{
    ConflictPolicy, ItemOutcome, JobState, JournalRecord, OperationKind, OperationReceipt,
    ReceiptItem, StoredReceipt, decode_path, now_unix_ms,
};

struct FileLockGuard {
    fd: RawFd,
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.fd, libc::LOCK_UN);
        }
    }
}

fn flock_file(file: &File, op: libc::c_int) -> io::Result<FileLockGuard> {
    loop {
        let rc = unsafe { libc::flock(file.as_raw_fd(), op) };
        if rc == 0 {
            return Ok(FileLockGuard {
                fd: file.as_raw_fd(),
            });
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return Err(err);
    }
}

fn lock_exclusive(file: &File) -> io::Result<FileLockGuard> {
    flock_file(file, libc::LOCK_EX)
}

fn lock_shared(file: &File) -> io::Result<FileLockGuard> {
    flock_file(file, libc::LOCK_SH)
}

/// Returns Ok(true) when the lock was acquired, Ok(false) on contention.
fn try_lock_exclusive(file: &File) -> io::Result<bool> {
    loop {
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        if err.kind() == io::ErrorKind::WouldBlock {
            return Ok(false);
        }
        return Err(err);
    }
}

pub(crate) struct Journal {
    file: File,
}

impl Journal {
    pub fn open(path: &Path) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .read(true)
            .create(true)
            .append(true)
            .open(path)?;
        {
            let _lock = lock_exclusive(&file)?;
            ensure_newline_locked(&mut file)?;
        }
        Ok(Self { file })
    }

    pub fn append(&mut self, record: &JournalRecord) -> io::Result<()> {
        let line = encode_line(record)?;
        let _lock = lock_exclusive(&self.file)?;
        append_line_locked(&mut self.file, &line)
    }
}

/// A crash can leave a final line truncated without a newline. Start a fresh
/// line under the journal lock before appending records so the truncated line
/// does not corrupt the next complete record.
fn ensure_newline_locked(file: &mut File) -> io::Result<()> {
    let len = file.metadata()?.len();
    if len == 0 {
        return Ok(());
    }
    file.seek(SeekFrom::Start(len - 1))?;
    let mut last = [0u8; 1];
    file.read_exact(&mut last)?;
    if last[0] != b'\n' {
        file.write_all(b"\n")?;
        file.sync_data()?;
    }
    Ok(())
}

fn encode_line(record: &JournalRecord) -> io::Result<Vec<u8>> {
    let mut line = serde_json::to_string(record)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?
        .into_bytes();
    line.push(b'\n');
    Ok(line)
}

/// Write one complete JSONL record under the journal lock. O_APPEND plus a
/// single write path keeps concurrent instances' lines intact; on a short or
/// failed write the file length is rolled back where possible so a partial
/// line cannot be mixed with later records.
fn append_line_locked(file: &mut File, line: &[u8]) -> io::Result<()> {
    let before = file.metadata()?.len();
    let mut written = 0usize;
    while written < line.len() {
        let rc = unsafe {
            libc::write(
                file.as_raw_fd(),
                line[written..].as_ptr() as *const libc::c_void,
                line.len() - written,
            )
        };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            let _ = file.set_len(before);
            return Err(err);
        }
        if rc == 0 {
            let _ = file.set_len(before);
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "journal write made no progress",
            ));
        }
        written += rc as usize;
    }
    file.sync_data()
}

fn parse_records(bytes: &[u8]) -> Vec<JournalRecord> {
    let text = String::from_utf8_lossy(bytes);
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Ok(record) = serde_json::from_str::<JournalRecord>(line) {
            out.push(record);
        }
    }
    out
}

fn read_records_from_file(file: &mut File) -> io::Result<Vec<JournalRecord>> {
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(parse_records(&bytes))
}

/// Read all parseable records. A truncated final line from a crash is ignored
/// (it was never synced as a complete record).
pub(crate) fn read_records(path: &Path) -> io::Result<Vec<JournalRecord>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let _lock = lock_shared(&file)?;
    read_records_from_file(&mut file)
}

/// Load finished receipts (most recent last) without altering the journal.
pub fn load_receipts(path: &Path) -> io::Result<Vec<OperationReceipt>> {
    let mut receipts = Vec::new();
    for record in read_records(path)? {
        if let JournalRecord::JobFinished { receipt, .. } = record {
            match receipt.into_receipt() {
                Ok(r) => receipts.push(r),
                Err(_) => continue,
            }
        }
    }
    Ok(receipts)
}

fn job_locks_dir(journal_path: &Path) -> PathBuf {
    journal_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(".ops-job-locks")
}

fn job_lock_path(journal_path: &Path, job_id: u64) -> PathBuf {
    job_locks_dir(journal_path).join(format!("{job_id}.lock"))
}

/// Held for the lifetime of one operation job. Recovery probes the same path:
/// a live lock means the job belongs to an active instance and is not
/// recovered; an unlocked leftover file belongs to a crashed/interrupted job.
pub(crate) struct JobLock {
    file: File,
    path: PathBuf,
}

impl JobLock {
    pub fn acquire(journal_path: &Path, job_id: u64) -> io::Result<Self> {
        fs::create_dir_all(job_locks_dir(journal_path))?;
        let path = job_lock_path(journal_path, job_id);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)?;
        if !try_lock_exclusive(&file)? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "operation journal job lock is already active",
            ));
        }
        Ok(Self { file, path })
    }

    #[cfg(test)]
    fn file(&self) -> &File {
        &self.file
    }
}

impl Drop for JobLock {
    fn drop(&mut self) {
        // Remove while the advisory lock is still held; recovery holds the
        // journal lock while probing so it observes either the lock or the
        // persisted JobFinished receipt.
        let _ = fs::remove_file(&self.path);
        let _keep = &self.file;
    }
}

struct StaleJobLockGuard {
    file: File,
    path: PathBuf,
}

impl Drop for StaleJobLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let _keep = &self.file;
    }
}

enum JobLockProbe {
    Active,
    Inactive(Option<StaleJobLockGuard>),
}

fn probe_job_lock(journal_path: &Path, job_id: u64) -> io::Result<JobLockProbe> {
    let path = job_lock_path(journal_path, job_id);
    let file = match OpenOptions::new().read(true).write(true).open(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(JobLockProbe::Inactive(None));
        }
        Err(err) => return Err(err),
    };
    if try_lock_exclusive(&file)? {
        Ok(JobLockProbe::Inactive(Some(StaleJobLockGuard {
            file,
            path,
        })))
    } else {
        Ok(JobLockProbe::Active)
    }
}

/// Reconcile unfinished jobs from a previous process/run and append recovered
/// receipts. Returns only newly recovered receipts. Ambiguous temp/target
/// artifacts are reported, never removed automatically. Jobs still locked by
/// another live application instance are skipped and left untouched.
pub fn recover_journal(path: &Path) -> io::Result<Vec<OperationReceipt>> {
    let mut file = match OpenOptions::new().read(true).append(true).open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
    let _lock = lock_exclusive(&file)?;
    ensure_newline_locked(&mut file)?;
    let records = read_records_from_file(&mut file)?;
    let mut order: Vec<u64> = Vec::new();
    let mut started: HashMap<u64, (u64, OperationKind, ConflictPolicy, String)> = HashMap::new();
    let mut intents: HashMap<(u64, u64), JournalRecord> = HashMap::new();
    let mut results: HashMap<(u64, u64), JournalRecord> = HashMap::new();
    let mut finished: HashSet<u64> = HashSet::new();
    for record in &records {
        match record {
            JournalRecord::JobStarted {
                job_id,
                time_ms,
                kind,
                policy,
                summary,
            } => {
                if !order.contains(job_id) {
                    order.push(*job_id);
                }
                started.insert(*job_id, (*time_ms, *kind, *policy, summary.clone()));
            }
            JournalRecord::ItemIntent {
                job_id, item_id, ..
            } => {
                intents.insert((*job_id, *item_id), record.clone());
            }
            JournalRecord::ItemResult {
                job_id, item_id, ..
            } => {
                results.insert((*job_id, *item_id), record.clone());
            }
            JournalRecord::JobFinished { receipt, .. } => {
                finished.insert(receipt.job_id);
            }
        }
    }

    let mut recovered = Vec::new();
    let mut stale_guards: Vec<StaleJobLockGuard> = Vec::new();
    for job_id in order {
        if finished.contains(&job_id) {
            continue;
        }
        let Some((start_ms, kind, _policy, summary)) = started.get(&job_id).cloned() else {
            continue;
        };
        match probe_job_lock(path, job_id) {
            Ok(JobLockProbe::Active) => continue,
            Ok(JobLockProbe::Inactive(guard)) => {
                if let Some(guard) = guard {
                    stale_guards.push(guard);
                }
            }
            // Conservative: if ownership cannot be determined, do not
            // synthesize an Interrupted receipt for a possibly active job.
            Err(_) => continue,
        }
        let now = now_unix_ms();
        let mut items = Vec::new();
        let mut item_ids: Vec<u64> = intents
            .keys()
            .filter_map(|(jid, iid)| (*jid == job_id).then_some(*iid))
            .collect();
        item_ids.sort_unstable();
        for iid in item_ids {
            let Some(JournalRecord::ItemIntent {
                kind,
                source,
                target,
                temp,
                note,
                ..
            }) = intents.get(&(job_id, iid)).cloned()
            else {
                continue;
            };
            let source_path = decode_path(&source).unwrap_or_default();
            let target_path = target.as_deref().and_then(|t| decode_path(t).ok());
            let mut notes = vec![format!(
                "recovered from journal intent ({}) for {}: {}",
                kind.label(),
                note,
                iid
            )];
            if let Some(temp) = temp.as_deref().and_then(|t| decode_path(t).ok())
                && fs::symlink_metadata(&temp).is_ok()
            {
                notes.push(format!(
                    "staged artifact exists and was not removed automatically: {}",
                    crate::fs::sanitize_os_str(temp.as_os_str())
                ));
            }
            if let Some(target) = &target_path
                && fs::symlink_metadata(target).is_ok()
            {
                notes.push(format!(
                    "target exists and was not modified by recovery: {}",
                    crate::fs::sanitize_os_str(target.as_os_str())
                ));
            }
            match results.get(&(job_id, iid)) {
                Some(JournalRecord::ItemResult {
                    outcome,
                    error,
                    bytes,
                    notes: result_notes,
                    ..
                }) => {
                    let mut all_notes = result_notes.clone();
                    all_notes.extend(notes);
                    all_notes.push(
                        "job ended before a final receipt; outcome taken from recorded result"
                            .to_string(),
                    );
                    items.push(ReceiptItem {
                        source: source_path,
                        target: target_path,
                        outcome: *outcome,
                        error: error.clone(),
                        bytes: *bytes,
                        notes: all_notes,
                        target_fingerprint: None,
                        target_content_fingerprint: None,
                    });
                }
                _ => {
                    let artifact = temp
                        .as_deref()
                        .and_then(|t| decode_path(t).ok())
                        .filter(|p| fs::symlink_metadata(p).is_ok());
                    let error = match artifact {
                        Some(path) => format!(
                            "interrupted before item result; staged artifact retained at {} (not removed automatically)",
                            crate::fs::sanitize_os_str(path.as_os_str())
                        ),
                        None => "operation was interrupted before this item recorded a result; inspect for partial artifacts".to_string(),
                    };
                    items.push(ReceiptItem {
                        source: source_path,
                        target: target_path,
                        outcome: ItemOutcome::Interrupted,
                        error: Some(error),
                        bytes: 0,
                        notes,
                        target_fingerprint: None,
                        target_content_fingerprint: None,
                    });
                }
            }
        }
        let receipt = OperationReceipt {
            job_id,
            kind,
            state: JobState::Interrupted,
            started_ms: start_ms,
            finished_ms: now,
            total_bytes: items.iter().map(|i| i.bytes).sum(),
            attempted_bytes: items.iter().map(|i| i.bytes).sum(),
            items,
            summary: format!(
                "Recovered interrupted {} operation: {summary}",
                kind.label()
            ),
            notes: vec![
                "Journal persistence is not a backup; recovery reports unfinished work without automatic destructive cleanup."
                    .to_string(),
            ],
            recovered: true,
        };
        recovered.push(receipt);
    }

    if !recovered.is_empty() {
        let mut lines = Vec::with_capacity(recovered.len());
        for receipt in &recovered {
            let record = JournalRecord::JobFinished {
                receipt: StoredReceipt::from_receipt(receipt),
                recovered: true,
            };
            lines.push(encode_line(&record)?);
        }
        for line in lines {
            append_line_locked(&mut file, &line)?;
        }
    }
    drop(stale_guards);
    Ok(recovered)
}

/// Public helper for tests/diagnostics: read receipts including recovered ones.
pub fn load_or_recover(path: &Path) -> io::Result<Vec<OperationReceipt>> {
    let _ = recover_journal(path)?;
    load_receipts(path)
}

/// Public path helper used in tests.
pub fn journal_file_path() -> PathBuf {
    super::journal_path()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{ItemOutcome, JobState, OperationKind, encode_path};

    #[test]
    fn recovery_reports_interrupted_jobs_without_deleting_artifacts() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("ops-journal.jsonl");
        let artifact = tmp.path().join(".zet-staging-file-artifact");
        fs::write(&artifact, b"partial staging").unwrap();
        let target = tmp.path().join("target.txt");
        fs::write(&target, b"existing").unwrap();
        let mut journal = Journal::open(&path).unwrap();
        journal
            .append(&JournalRecord::JobStarted {
                job_id: 9,
                time_ms: 1,
                kind: OperationKind::Copy,
                policy: ConflictPolicy::ReplaceAuthorized,
                summary: "finished before crash".into(),
            })
            .unwrap();
        journal
            .append(&JournalRecord::JobFinished {
                receipt: StoredReceipt::from_receipt(&OperationReceipt {
                    job_id: 9,
                    kind: OperationKind::Copy,
                    state: JobState::Succeeded,
                    started_ms: 1,
                    finished_ms: 2,
                    items: Vec::new(),
                    total_bytes: 0,
                    attempted_bytes: 0,
                    summary: "finished".into(),
                    notes: Vec::new(),
                    recovered: false,
                }),
                recovered: false,
            })
            .unwrap();
        journal
            .append(&JournalRecord::JobStarted {
                job_id: 10,
                time_ms: 3,
                kind: OperationKind::Copy,
                policy: ConflictPolicy::Ask,
                summary: "interrupted".into(),
            })
            .unwrap();
        journal
            .append(&JournalRecord::ItemIntent {
                job_id: 10,
                item_id: 0,
                kind: OperationKind::Copy,
                source: encode_path(&tmp.path().join("source.txt")),
                target: Some(encode_path(&target)),
                temp: Some(encode_path(&artifact)),
                note: "copy staging".into(),
            })
            .unwrap();
        journal
            .append(&JournalRecord::ItemResult {
                job_id: 10,
                item_id: 1,
                source: encode_path(&tmp.path().join("source2.txt")),
                target: None,
                outcome: ItemOutcome::Succeeded,
                error: None,
                bytes: 12,
                notes: vec!["recorded before interrupt".into()],
            })
            .unwrap();
        drop(journal);
        // Truncated final line from a crash is ignored.
        let mut raw = fs::read_to_string(&path).unwrap();
        raw.push_str("{\"record\":\"job_started\",");
        fs::write(&path, raw).unwrap();

        let recovered = recover_journal(&path).unwrap();
        assert_eq!(recovered.len(), 1);
        let r = &recovered[0];
        assert_eq!(r.job_id, 10);
        assert_eq!(r.state, JobState::Interrupted);
        assert!(r.recovered);
        assert_eq!(r.items.len(), 1);
        assert_eq!(r.items[0].outcome, ItemOutcome::Interrupted);
        assert!(
            r.items[0]
                .notes
                .iter()
                .any(|n| n.contains("not removed automatically"))
        );
        assert!(
            artifact.exists(),
            "recovery never deletes ambiguous staging"
        );
        assert!(target.exists(), "recovery never mutates targets");
        assert_eq!(fs::read(&artifact).unwrap(), b"partial staging");

        // Recovered receipt is persisted; a second recovery has no duplicates.
        assert!(recover_journal(&path).unwrap().is_empty());
        let receipts = load_receipts(&path).unwrap();
        assert!(
            receipts
                .iter()
                .any(|x| x.job_id == 9 && x.state == JobState::Succeeded)
        );
        assert!(
            receipts
                .iter()
                .any(|x| x.job_id == 10 && x.state == JobState::Interrupted)
        );
    }

    #[test]
    fn active_job_lock_prevents_false_recovery_until_released() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("ops-journal.jsonl");
        let mut journal = Journal::open(&path).unwrap();
        journal
            .append(&JournalRecord::JobStarted {
                job_id: 77,
                time_ms: 3,
                kind: OperationKind::Copy,
                policy: ConflictPolicy::Ask,
                summary: "live job".into(),
            })
            .unwrap();
        journal
            .append(&JournalRecord::ItemIntent {
                job_id: 77,
                item_id: 0,
                kind: OperationKind::Copy,
                source: encode_path(&tmp.path().join("live-source.bin")),
                target: Some(encode_path(&tmp.path().join("target.bin"))),
                temp: Some(encode_path(&tmp.path().join(".zet-staging-live"))),
                note: "copy staging".into(),
            })
            .unwrap();
        drop(journal);

        let lock = JobLock::acquire(&path, 77).unwrap();
        assert!(
            recover_journal(&path).unwrap().is_empty(),
            "active job must not be recovered as interrupted"
        );
        assert!(load_receipts(&path).unwrap().iter().all(|r| r.job_id != 77));
        // A second independent handle cannot claim the active lock.
        assert!(JobLock::acquire(&path, 77).is_err());
        let _ = lock.file();
        drop(lock);
        let recovered = recover_journal(&path).unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].job_id, 77);
        assert_eq!(recovered[0].state, JobState::Interrupted);
    }

    #[test]
    fn stale_unlocked_job_lock_is_recovered_and_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("ops-journal.jsonl");
        let mut journal = Journal::open(&path).unwrap();
        journal
            .append(&JournalRecord::JobStarted {
                job_id: 88,
                time_ms: 3,
                kind: OperationKind::Move,
                policy: ConflictPolicy::Ask,
                summary: "crashed job".into(),
            })
            .unwrap();
        drop(journal);
        fs::create_dir_all(job_locks_dir(&path)).unwrap();
        let lock_path = job_lock_path(&path, 88);
        fs::write(&lock_path, b"").unwrap();
        let recovered = recover_journal(&path).unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].job_id, 88);
        assert!(!lock_path.exists(), "stale lock cleaned after recovery");
    }

    #[test]
    fn concurrent_journal_appends_remain_whole_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("ops-journal.jsonl");
        let mut handles = Vec::new();
        for thread_id in 0..4u64 {
            let path = path.clone();
            handles.push(std::thread::spawn(move || {
                let mut journal = Journal::open(&path).unwrap();
                for index in 0..25u64 {
                    let job_id = 1000 + thread_id * 100 + index;
                    journal
                        .append(&JournalRecord::JobStarted {
                            job_id,
                            time_ms: index,
                            kind: OperationKind::Copy,
                            policy: ConflictPolicy::Skip,
                            summary: "concurrent writer".into(),
                        })
                        .unwrap();
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let records = read_records(&path).unwrap();
        assert_eq!(records.len(), 100);
        let unique: HashSet<u64> = records
            .iter()
            .filter_map(|r| match r {
                JournalRecord::JobStarted { job_id, .. } => Some(*job_id),
                _ => None,
            })
            .collect();
        assert_eq!(unique.len(), 100);
    }
}
