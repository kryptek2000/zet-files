//! ZET Batch Rename: pure, byte-safe rename planning and validation.
//!
//! Planning never mutates the filesystem. The UI previews this exact plan and
//! submits only ready items to the authoritative operation engine as a
//! `BatchRename` request, which stages chains/cycles and records receipts.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use regex::bytes::RegexBuilder;

use crate::ops::fsops::validate_new_name;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseMode {
    Keep,
    Lower,
    Upper,
    Title,
}

impl CaseMode {
    pub const ALL: [CaseMode; 4] = [
        CaseMode::Keep,
        CaseMode::Lower,
        CaseMode::Upper,
        CaseMode::Title,
    ];
    pub fn label(self) -> &'static str {
        match self {
            CaseMode::Keep => "Keep",
            CaseMode::Lower => "lowercase",
            CaseMode::Upper => "UPPERCASE",
            CaseMode::Title => "Title Case",
        }
    }
    pub fn next(self) -> Self {
        match self {
            CaseMode::Keep => CaseMode::Lower,
            CaseMode::Lower => CaseMode::Upper,
            CaseMode::Upper => CaseMode::Title,
            CaseMode::Title => CaseMode::Keep,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionMode {
    Keep,
    Lower,
    Upper,
    Remove,
    Replace(String),
}

impl ExtensionMode {
    pub fn label(&self) -> String {
        match self {
            ExtensionMode::Keep => "Keep".to_string(),
            ExtensionMode::Lower => "lower".to_string(),
            ExtensionMode::Upper => "UPPER".to_string(),
            ExtensionMode::Remove => "Remove".to_string(),
            ExtensionMode::Replace(ext) if ext.is_empty() => "Replace…".to_string(),
            ExtensionMode::Replace(ext) => format!(".{ext}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberPosition {
    Start,
    End,
}

impl NumberPosition {
    pub fn label(self) -> &'static str {
        match self {
            NumberPosition::Start => "Prefix",
            NumberPosition::End => "Before ext",
        }
    }
    pub fn next(self) -> Self {
        match self {
            NumberPosition::Start => NumberPosition::End,
            NumberPosition::End => NumberPosition::Start,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameRules {
    pub find: String,
    pub replace: String,
    pub use_regex: bool,
    pub match_case: bool,
    pub prefix: String,
    pub suffix: String,
    pub numbering: bool,
    pub number_start: u64,
    pub number_step: u64,
    pub number_padding: usize,
    pub number_position: NumberPosition,
    pub name_case: CaseMode,
    pub extension: ExtensionMode,
}

impl Default for RenameRules {
    fn default() -> Self {
        Self {
            find: String::new(),
            replace: String::new(),
            use_regex: false,
            match_case: true,
            prefix: String::new(),
            suffix: String::new(),
            numbering: false,
            number_start: 1,
            number_step: 1,
            number_padding: 2,
            number_position: NumberPosition::End,
            name_case: CaseMode::Keep,
            extension: ExtensionMode::Keep,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameItemStatus {
    Ready,
    Unchanged,
    InvalidName,
    Collision,
    TargetExists,
}

impl RenameItemStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::Unchanged => "Unchanged",
            Self::InvalidName => "Invalid name",
            Self::Collision => "Duplicate target",
            Self::TargetExists => "Target exists",
        }
    }
    pub fn is_ready(self) -> bool {
        self == Self::Ready
    }
    pub fn is_blocking(self) -> bool {
        matches!(
            self,
            Self::InvalidName | Self::Collision | Self::TargetExists
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameItemPlan {
    pub source: PathBuf,
    pub old_name: OsString,
    pub new_name: Option<OsString>,
    pub status: RenameItemStatus,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BatchRenamePlan {
    pub root: Option<PathBuf>,
    pub items: Vec<RenameItemPlan>,
    pub ready_count: usize,
    pub unchanged_count: usize,
    pub invalid_count: usize,
    pub collision_count: usize,
    pub exists_count: usize,
    pub error: Option<String>,
    /// Verified source identities/content/destination conditions captured
    /// when this exact preview was produced. The engine rejects execution
    /// when this authorization is missing, stale or does not match the plan.
    pub authorization: Option<crate::ops::preconditions::BatchRenamePreconditions>,
}

impl BatchRenamePlan {
    pub fn can_apply(&self) -> bool {
        self.error.is_none()
            && self.ready_count > 0
            && self.invalid_count == 0
            && self.collision_count == 0
            && self.exists_count == 0
    }

    pub fn ready_pairs(&self) -> Vec<(PathBuf, PathBuf)> {
        self.items
            .iter()
            .filter(|item| item.status == RenameItemStatus::Ready)
            .filter_map(|item| {
                let parent = item.source.parent()?;
                let name = item.new_name.as_ref()?;
                Some((item.source.clone(), parent.join(name)))
            })
            .collect()
    }
}

fn split_name(name: &[u8]) -> (&[u8], Option<&[u8]>) {
    match name.iter().rposition(|&b| b == b'.') {
        Some(pos) if pos > 0 && pos + 1 < name.len() => (&name[..pos], Some(&name[pos + 1..])),
        _ => (name, None),
    }
}

fn apply_case_utf8(text: &str, mode: CaseMode) -> String {
    match mode {
        CaseMode::Keep => text.to_string(),
        CaseMode::Lower => text.to_lowercase(),
        CaseMode::Upper => text.to_uppercase(),
        CaseMode::Title => {
            let mut out = String::with_capacity(text.len());
            let mut start_word = true;
            for ch in text.chars() {
                if ch.is_alphanumeric() {
                    if start_word {
                        out.extend(ch.to_uppercase());
                        start_word = false;
                    } else {
                        out.extend(ch.to_lowercase());
                    }
                } else {
                    out.push(ch);
                    start_word = true;
                }
            }
            out
        }
    }
}

fn apply_case_bytes(bytes: &[u8], mode: CaseMode) -> Vec<u8> {
    if mode == CaseMode::Keep {
        return bytes.to_vec();
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return apply_case_utf8(text, mode).into_bytes();
    }
    // Preserve non-UTF-8 bytes; apply safe ASCII case conversion only.
    let mut out = Vec::with_capacity(bytes.len());
    let mut start_word = true;
    for &b in bytes {
        let is_alpha = b.is_ascii_alphabetic();
        let mapped = match mode {
            CaseMode::Keep => b,
            CaseMode::Lower => b.to_ascii_lowercase(),
            CaseMode::Upper => b.to_ascii_uppercase(),
            CaseMode::Title => {
                if is_alpha {
                    if start_word {
                        b.to_ascii_uppercase()
                    } else {
                        b.to_ascii_lowercase()
                    }
                } else {
                    b
                }
            }
        };
        start_word = !b.is_ascii_alphanumeric();
        out.push(mapped);
    }
    out
}

/// Transform one filename according to rules. Byte-exact for non-UTF-8 names.
pub fn transform_name(old: &OsStr, rules: &RenameRules, sequence: u64) -> Result<OsString, String> {
    let raw = old.as_bytes();
    let (stem, ext) = split_name(raw);
    let mut stem_bytes = stem.to_vec();

    if !rules.find.is_empty() {
        let pattern = if rules.use_regex {
            rules.find.clone()
        } else {
            regex::escape(&rules.find)
        };
        let re = RegexBuilder::new(&pattern)
            .case_insensitive(!rules.match_case)
            .size_limit(256 * 1024)
            .build()
            .map_err(|err| format!("Invalid pattern: {err}"))?;
        stem_bytes = re
            .replace_all(&stem_bytes, rules.replace.as_bytes())
            .into_owned();
    }
    stem_bytes = apply_case_bytes(&stem_bytes, rules.name_case);

    let mut new_stem = Vec::new();
    if rules.numbering && rules.number_position == NumberPosition::Start {
        let digits = format_number(sequence, rules.number_padding);
        new_stem.extend_from_slice(digits.as_bytes());
        if !rules.prefix.is_empty() || !rules.number_padding_has_separator() {
            new_stem.extend_from_slice(rules.prefix.as_bytes());
        }
    } else {
        new_stem.extend_from_slice(rules.prefix.as_bytes());
    }
    new_stem.extend_from_slice(&stem_bytes);
    if rules.numbering && rules.number_position == NumberPosition::End {
        new_stem.extend_from_slice(format_number(sequence, rules.number_padding).as_bytes());
    }
    new_stem.extend_from_slice(rules.suffix.as_bytes());

    let new_ext: Option<Vec<u8>> = match &rules.extension {
        ExtensionMode::Keep => ext.map(|e| e.to_vec()),
        ExtensionMode::Lower => ext.map(|e| e.to_ascii_lowercase()),
        ExtensionMode::Upper => ext.map(|e| e.to_ascii_uppercase()),
        ExtensionMode::Remove => None,
        ExtensionMode::Replace(replacement) => {
            let trimmed = replacement.trim_start_matches('.');
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.as_bytes().to_vec())
            }
        }
    };

    let mut out = new_stem;
    if let Some(ext) = new_ext {
        out.push(b'.');
        out.extend_from_slice(&ext);
    }
    let name = OsString::from_vec(out);
    validate_new_name(&name)?;
    Ok(name)
}

impl RenameRules {
    fn number_padding_has_separator(&self) -> bool {
        // Prefix numbering is concatenated with user prefix/name for explicit
        // control; no implicit separator is injected.
        false
    }
}

fn format_number(value: u64, padding: usize) -> String {
    if padding == 0 {
        value.to_string()
    } else {
        format!("{value:0width$}", width = padding)
    }
}

/// Build a live dry-run plan for selected raw-byte paths in one directory.
pub fn build_plan(sources: &[PathBuf], rules: &RenameRules) -> BatchRenamePlan {
    let mut plan = BatchRenamePlan::default();
    if sources.is_empty() {
        plan.error = Some("Select one or more items to batch rename".to_string());
        return plan;
    }
    let first_parent = sources
        .first()
        .and_then(|p| p.parent())
        .map(Path::to_path_buf);
    if first_parent.as_deref().is_none_or(|p| !p.is_absolute()) {
        plan.error = Some("Batch rename requires absolute source paths".to_string());
        return plan;
    }
    if sources
        .iter()
        .any(|p| p.parent() != first_parent.as_deref())
    {
        plan.error = Some("Batch rename requires all selected items in one folder".to_string());
        return plan;
    }
    plan.root = first_parent.clone();
    let root = first_parent.unwrap_or_default();
    let source_set: std::collections::HashSet<&Path> =
        sources.iter().map(PathBuf::as_path).collect();
    let mut names = Vec::with_capacity(sources.len());
    for (index, source) in sources.iter().enumerate() {
        let old_name = source
            .file_name()
            .map(OsStr::to_os_string)
            .unwrap_or_default();
        let sequence = rules
            .number_start
            .saturating_add((index as u64).saturating_mul(rules.number_step.max(1)));
        let mut item = RenameItemPlan {
            source: source.clone(),
            old_name: old_name.clone(),
            new_name: None,
            status: RenameItemStatus::Ready,
            reason: None,
        };
        if old_name.is_empty() {
            item.status = RenameItemStatus::InvalidName;
            item.reason = Some("Source has no filename".to_string());
            names.push(None);
            plan.items.push(item);
            continue;
        }
        match transform_name(&old_name, rules, sequence) {
            Err(err) => {
                item.status = RenameItemStatus::InvalidName;
                item.reason = Some(err);
                names.push(None);
            }
            Ok(new_name) => {
                if new_name == old_name {
                    item.status = RenameItemStatus::Unchanged;
                    item.reason = Some("Name unchanged by rules".to_string());
                    names.push(Some(new_name.clone()));
                    item.new_name = Some(new_name);
                } else {
                    names.push(Some(new_name.clone()));
                    item.new_name = Some(new_name.clone());
                    let target = root.join(&new_name);
                    if !source_set.contains(target.as_path()) {
                        match std::fs::symlink_metadata(&target) {
                            Ok(_) => {
                                item.status = RenameItemStatus::TargetExists;
                                item.reason = Some("A destination item already exists".to_string());
                            }
                            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                            Err(err) => {
                                item.status = RenameItemStatus::InvalidName;
                                item.reason = Some(format!("Cannot inspect destination: {err}"));
                            }
                        }
                    }
                }
            }
        }
        plan.items.push(item);
    }
    // Duplicate target detection among selected items.
    let mut counts: std::collections::HashMap<Vec<u8>, usize> = std::collections::HashMap::new();
    for name in names.iter().flatten() {
        *counts.entry(name.as_bytes().to_vec()).or_default() += 1;
    }
    for item in &mut plan.items {
        if let Some(name) = &item.new_name
            && counts.get(name.as_bytes()).copied().unwrap_or(0) > 1
            && item.status != RenameItemStatus::InvalidName
        {
            item.status = RenameItemStatus::Collision;
            item.reason = Some("Multiple items produce the same target name".to_string());
        }
    }
    for item in &plan.items {
        match item.status {
            RenameItemStatus::Ready => plan.ready_count += 1,
            RenameItemStatus::Unchanged => plan.unchanged_count += 1,
            RenameItemStatus::InvalidName => plan.invalid_count += 1,
            RenameItemStatus::Collision => plan.collision_count += 1,
            RenameItemStatus::TargetExists => plan.exists_count += 1,
        }
    }
    if plan.error.is_none() && plan.can_apply() {
        let pairs = plan.ready_pairs();
        let mut budget = crate::ops::preconditions::MAX_PRECONDITION_HASH_BYTES;
        match crate::ops::preconditions::BatchRenamePreconditions::capture(
            &pairs,
            &mut budget,
            &|| false,
        ) {
            Ok(authorization) => plan.authorization = Some(authorization),
            Err(err) => {
                plan.error = Some(format!(
                    "Cannot bind confirmed preview to current source state: {err}"
                ));
            }
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(sources: &[&str], rules: &RenameRules) -> Vec<String> {
        let paths: Vec<PathBuf> = sources.iter().map(PathBuf::from).collect();
        build_plan(&paths, rules)
            .items
            .into_iter()
            .map(|i| {
                i.new_name
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "<invalid>".to_string())
            })
            .collect()
    }

    #[test]
    fn find_replace_regex_prefix_suffix_numbering_case_extension() {
        let rules = RenameRules {
            find: r"(\d+)".into(),
            replace: "item$1".into(),
            use_regex: true,
            prefix: "pre_".into(),
            suffix: "_suf".into(),
            numbering: true,
            number_start: 7,
            number_step: 2,
            number_padding: 3,
            number_position: NumberPosition::End,
            name_case: CaseMode::Upper,
            extension: ExtensionMode::Lower,
            ..RenameRules::default()
        };
        let out = names(&["/tmp/a/Photo 12.JPG", "/tmp/a/Photo 13.JPG"], &rules);
        assert_eq!(
            out,
            vec!["pre_PHOTO ITEM12007_suf.jpg", "pre_PHOTO ITEM13009_suf.jpg"]
        );
    }

    #[test]
    fn non_utf8_names_remain_byte_exact() {
        use std::os::unix::ffi::OsStringExt;
        let raw_source = PathBuf::from(OsString::from_vec(b"/tmp/dir/\xfffile.txt".to_vec()));
        let rules = RenameRules {
            prefix: "x_".into(),
            extension: ExtensionMode::Upper,
            ..RenameRules::default()
        };
        let plan = build_plan(&[raw_source], &rules);
        let expected = OsString::from_vec(b"x_\xfffile.TXT".to_vec());
        assert_eq!(plan.items[0].status, RenameItemStatus::Ready);
        assert_eq!(plan.items[0].new_name.as_ref(), Some(&expected));
        // Raw bytes preserved in the actual filesystem source path too.
        assert_eq!(
            plan.items[0].source.as_os_str().as_bytes(),
            b"/tmp/dir/\xfffile.txt"
        );
    }

    #[test]
    fn detects_collisions_unchanged_invalid_and_regex_errors() {
        let rules = RenameRules {
            find: "a".into(),
            replace: "x".into(),
            ..RenameRules::default()
        };
        let out = names(&["/tmp/a/aa.txt", "/tmp/a/xa.txt"], &rules);
        assert_eq!(out.len(), 2);
        let paths = vec![
            PathBuf::from("/tmp/a/aa.txt"),
            PathBuf::from("/tmp/a/xa.txt"),
        ];
        let plan = build_plan(&paths, &rules);
        assert_eq!(plan.collision_count, 2);
        assert!(!plan.can_apply());

        let unchanged = build_plan(&[PathBuf::from("/tmp/a/same.txt")], &RenameRules::default());
        assert_eq!(unchanged.items[0].status, RenameItemStatus::Unchanged);
        assert_eq!(unchanged.unchanged_count, 1);
        assert!(!unchanged.can_apply());

        let bad = RenameRules {
            find: "(bad".into(),
            use_regex: true,
            ..RenameRules::default()
        };
        let plan = build_plan(&[PathBuf::from("/tmp/a/file.txt")], &bad);
        assert_eq!(plan.items[0].status, RenameItemStatus::InvalidName);
        assert!(!plan.can_apply());
    }

    #[test]
    fn target_exists_and_case_transform() {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("foo.txt");
        let b = temp.path().join("foo_new.txt");
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        let rules = RenameRules {
            suffix: "_new".into(),
            name_case: CaseMode::Keep,
            extension: ExtensionMode::Keep,
            ..RenameRules::default()
        };
        // External existing target is blocked (no silent overwrite).
        let plan = build_plan(std::slice::from_ref(&a), &rules);
        assert_eq!(plan.items[0].status, RenameItemStatus::TargetExists);
        assert!(!plan.can_apply());
        // When the existing target is another selected source, it is a safe
        // rename chain and remains ready for two-phase engine execution.
        let chain = build_plan(&[a.clone(), b.clone()], &rules);
        assert_eq!(chain.ready_count, 2);
        assert!(chain.can_apply());
        let rules2 = RenameRules {
            extension: ExtensionMode::Remove,
            ..RenameRules::default()
        };
        let plan = build_plan(&[b], &rules2);
        assert_eq!(
            plan.items[0].new_name.as_deref(),
            Some(OsStr::new("foo_new"))
        );
        assert!(plan.items[0].status.is_ready());
    }
}

// ---------------------------------------------------------------------------
// Off-UI-thread planner worker for live preview plans
// ---------------------------------------------------------------------------

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::thread::{self, JoinHandle};

pub const PLAN_COMMAND_CAPACITY: usize = 8;
pub const PLAN_RESULT_CAPACITY: usize = 8;

#[derive(Debug, Clone)]
pub struct RenamePlanRequest {
    pub request_id: u64,
    pub sources: Vec<PathBuf>,
    pub rules: RenameRules,
}

#[derive(Debug, Clone)]
pub enum RenamePlanEvent {
    Finished {
        request_id: u64,
        plan: BatchRenamePlan,
    },
}

#[derive(Debug)]
enum BatchCommand {
    Plan(RenamePlanRequest),
}

pub struct BatchRenameClient {
    commands: SyncSender<BatchCommand>,
    results: Receiver<RenamePlanEvent>,
    latest_request: Arc<AtomicU64>,
    wake_pending: Arc<AtomicBool>,
    _worker: JoinHandle<()>,
}

impl BatchRenameClient {
    pub fn spawn(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (cmd_tx, cmd_rx) = sync_channel::<BatchCommand>(PLAN_COMMAND_CAPACITY);
        let (res_tx, res_rx) = sync_channel::<RenamePlanEvent>(PLAN_RESULT_CAPACITY);
        let latest_request = Arc::new(AtomicU64::new(0));
        let wake_pending = Arc::new(AtomicBool::new(false));
        let worker_latest = Arc::clone(&latest_request);
        let worker_wake_pending = Arc::clone(&wake_pending);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let worker = thread::Builder::new()
            .name("zet-files-batch-rename".to_string())
            .spawn(move || {
                while let Ok(BatchCommand::Plan(request)) = cmd_rx.recv() {
                    if worker_latest.load(Ordering::Acquire) != request.request_id {
                        continue;
                    }
                    let plan = build_plan(&request.sources, &request.rules);
                    let event = RenamePlanEvent::Finished {
                        request_id: request.request_id,
                        plan,
                    };
                    if res_tx.send(event).is_ok()
                        && !worker_wake_pending.swap(true, Ordering::AcqRel)
                    {
                        (wake)();
                    }
                }
            })
            .expect("spawn batch rename planner");
        Self {
            commands: cmd_tx,
            results: res_rx,
            latest_request,
            wake_pending,
            _worker: worker,
        }
    }

    pub fn request(&self, request: RenamePlanRequest) -> Result<(), String> {
        self.latest_request
            .store(request.request_id, Ordering::Release);
        match self.commands.try_send(BatchCommand::Plan(request)) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err("Rename planner is busy; try again".to_string()),
            Err(TrySendError::Disconnected(_)) => Err("Rename planner is unavailable".to_string()),
        }
    }

    pub fn cancel(&self) {
        self.latest_request.store(u64::MAX, Ordering::Release);
    }

    pub fn begin_drain(&self) {
        self.wake_pending.store(false, Ordering::Release);
    }

    pub fn try_recv(&self) -> Option<RenamePlanEvent> {
        self.results.try_recv().ok()
    }
}

impl Drop for BatchRenameClient {
    fn drop(&mut self) {
        self.cancel();
    }
}
