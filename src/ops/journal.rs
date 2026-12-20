//! Durable append-only operation journal and crash reconciliation.
//!
//! Every job records `JobStarted`, per-item intents (source, target, staging
//! temp path), per-item results and a final `JobFinished` receipt. Lines are
//! JSON with raw paths encoded as hex so non-UTF-8 names survive exactly.
//!
//! Crash recovery synthesizes `Interrupted` receipts for unfinished jobs and
//! lists the recorded/staging artifacts for manual review. It never deletes or
//! renames ambiguous artifacts automatically.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use super::{
    ConflictPolicy, ItemOutcome, JobState, JournalRecord, OperationKind, OperationReceipt,
    ReceiptItem, StoredReceipt, decode_path, now_unix_ms,
};

pub(crate) struct Journal {
    file: File,
}

impl Journal {
    pub fn open(path: &Path) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        // A crash can leave a final line truncated without a newline. Start a
        // fresh line before appending recovered records so the truncated line
        // does not corrupt the next complete record.
        let needs_newline = match fs::read(path) {
            Ok(bytes) => bytes.last().is_some_and(|&b| b != b'\n'),
            Err(_) => false,
        };
        if needs_newline {
            file.write_all(b"\n")?;
            file.sync_data()?;
        }
        Ok(Self { file })
    }

    pub fn append(&mut self, record: &JournalRecord) -> io::Result<()> {
        let line = serde_json::to_string(record)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        self.file.write_all(line.as_bytes())?;
        self.file.write_all(b"\n")?;
        self.file.flush()?;
        self.file.sync_data()
    }
}

/// Read all parseable records. A truncated final line from a crash is ignored
/// (it was never synced as a complete record).
pub(crate) fn read_records(path: &Path) -> io::Result<Vec<JournalRecord>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    };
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
    Ok(out)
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

/// Reconcile unfinished jobs from a previous process/run and append recovered
/// receipts. Returns only newly recovered receipts. Ambiguous temp/target
/// artifacts are reported, never removed automatically.
pub fn recover_journal(path: &Path) -> io::Result<Vec<OperationReceipt>> {
    let records = read_records(path)?;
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
    let mut to_append = Vec::new();
    for job_id in order {
        if finished.contains(&job_id) {
            continue;
        }
        let Some((start_ms, kind, _policy, summary)) = started.get(&job_id).cloned() else {
            continue;
        };
        let now = now_unix_ms();
        let mut items = Vec::new();
        let mut item_ids: Vec<u64> = Vec::new();
        for (jid, iid) in intents.keys() {
            if *jid == job_id && !item_ids.contains(iid) {
                item_ids.push(*iid);
            }
        }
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
        to_append.push(receipt.clone());
        recovered.push(receipt);
    }

    if !recovered.is_empty()
        && let Ok(mut journal) = Journal::open(path)
    {
        for receipt in &recovered {
            let record = JournalRecord::JobFinished {
                receipt: StoredReceipt::from_receipt(receipt),
                recovered: true,
            };
            let _ = journal.append(&record);
        }
    }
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
}
