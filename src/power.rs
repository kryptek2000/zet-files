//! ZF-05 Power Organization workspace UI state.
//!
//! Pure data models updated by worker events and rendered by `ui.rs`; all
//! filesystem mutations are emitted by the app layer through `src/ops/`.

use std::collections::HashSet;
use std::path::PathBuf;

use crate::batch_rename::{BatchRenamePlan, ExtensionMode, RenameRules};
use crate::collections::{
    CollectionEntry, CollectionEvent, CollectionQuery, FileFilter, parse_date_ms, parse_size_text,
};
use crate::compare::{CompareEntry, CompareEvent, CompareSummary};
use crate::duplicates::{DuplicateEvent, DuplicateGroup, DuplicateSummary};
use crate::recovery::{RecoveryEvent, RecoveryProposal};
use crate::storage::{StorageEvent, StorageReport};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PowerTab {
    BatchRename,
    Compare,
    Duplicates,
    Storage,
    Collections,
    Recovery,
}

impl PowerTab {
    pub const ALL: [PowerTab; 6] = [
        PowerTab::BatchRename,
        PowerTab::Compare,
        PowerTab::Duplicates,
        PowerTab::Storage,
        PowerTab::Collections,
        PowerTab::Recovery,
    ];
    pub fn index(self) -> usize {
        match self {
            PowerTab::BatchRename => 0,
            PowerTab::Compare => 1,
            PowerTab::Duplicates => 2,
            PowerTab::Storage => 3,
            PowerTab::Collections => 4,
            PowerTab::Recovery => 5,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            PowerTab::BatchRename => "Batch Rename",
            PowerTab::Compare => "Compare",
            PowerTab::Duplicates => "Duplicates",
            PowerTab::Storage => "Storage",
            PowerTab::Collections => "Collections",
            PowerTab::Recovery => "Recovery",
        }
    }
    pub fn subtitle(self) -> &'static str {
        match self {
            PowerTab::BatchRename => "Dry-run preview, collisions and safe chains",
            PowerTab::Compare => "Commander side-by-side diff, read-only until authorized",
            PowerTab::Duplicates => "Size → hash → byte equality; hardlinks distinguished",
            PowerTab::Storage => "Scoped treemap, largest items and type breakdown",
            PowerTab::Collections => "Collections, tags, saved searches and reusable filters",
            PowerTab::Recovery => "Journal-backed narrow reversal with verification",
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "batch" | "batch-rename" | "rename" => Some(PowerTab::BatchRename),
            "compare" => Some(PowerTab::Compare),
            "duplicates" | "duplicate" | "dups" => Some(PowerTab::Duplicates),
            "storage" => Some(PowerTab::Storage),
            "collections" | "collection" => Some(PowerTab::Collections),
            "recovery" | "recover" => Some(PowerTab::Recovery),
            _ => None,
        }
    }
    pub fn next(self) -> Self {
        let i = (self.index() + 1) % Self::ALL.len();
        Self::ALL[i]
    }
    pub fn prev(self) -> Self {
        let i = (self.index() + Self::ALL.len() - 1) % Self::ALL.len();
        Self::ALL[i]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CollectionSection {
    #[default]
    Collections,
    Tags,
    SavedSearches,
}

impl CollectionSection {
    pub const ALL: [CollectionSection; 3] = [
        CollectionSection::Collections,
        CollectionSection::Tags,
        CollectionSection::SavedSearches,
    ];
    pub fn label(self) -> &'static str {
        match self {
            CollectionSection::Collections => "Collections",
            CollectionSection::Tags => "Tags",
            CollectionSection::SavedSearches => "Saved Searches",
        }
    }
    pub fn index(self) -> usize {
        match self {
            CollectionSection::Collections => 0,
            CollectionSection::Tags => 1,
            CollectionSection::SavedSearches => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PowerField {
    BatchFind,
    BatchReplace,
    BatchPrefix,
    BatchSuffix,
    BatchNumberStart,
    BatchNumberPadding,
    BatchExtensionReplace,
    DuplicateRoot,
    StorageRoot,
    CollectionName,
    FilterNameContains,
    FilterExtension,
    FilterMinSize,
    FilterMaxSize,
    FilterAfterDate,
    FilterBeforeDate,
}

impl PowerField {
    pub fn label(self) -> &'static str {
        match self {
            PowerField::BatchFind => "Find",
            PowerField::BatchReplace => "Replace",
            PowerField::BatchPrefix => "Prefix",
            PowerField::BatchSuffix => "Suffix",
            PowerField::BatchNumberStart => "Start",
            PowerField::BatchNumberPadding => "Padding",
            PowerField::BatchExtensionReplace => "Extension",
            PowerField::DuplicateRoot => "Add root",
            PowerField::StorageRoot => "Scan root",
            PowerField::CollectionName => "Name",
            PowerField::FilterNameContains => "Name contains",
            PowerField::FilterExtension => "Extension",
            PowerField::FilterMinSize => "Min size",
            PowerField::FilterMaxSize => "Max size",
            PowerField::FilterAfterDate => "After YYYY-MM-DD",
            PowerField::FilterBeforeDate => "Before YYYY-MM-DD",
        }
    }
    pub fn is_batch(self) -> bool {
        matches!(
            self,
            PowerField::BatchFind
                | PowerField::BatchReplace
                | PowerField::BatchPrefix
                | PowerField::BatchSuffix
                | PowerField::BatchNumberStart
                | PowerField::BatchNumberPadding
                | PowerField::BatchExtensionReplace
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompareTransfer {
    CopyLeftToRight,
    MoveLeftToRight,
    CopyRightToLeft,
    MoveRightToLeft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PowerAction {
    Close,
    Tab(PowerTab),
    FocusField(PowerField),
    ToggleRegex,
    ToggleCase,
    ToggleNumbering,
    CycleNameCase,
    CycleExtension,
    CycleNumberPosition,
    BatchApply,
    CompareToggleContent,
    CompareRun,
    CompareSelect(usize),
    CompareTransfer(CompareTransfer),
    DuplicatesAddRoot,
    DuplicatesRemoveRoot,
    DuplicatesScan,
    DuplicatesCancel,
    DuplicatesRow(usize),
    DuplicatesInspect,
    DuplicatesReveal,
    DuplicatesTrashSelected,
    StorageScan,
    StorageCancel,
    StorageUp,
    StorageNode(usize),
    StorageReveal,
    StorageToggleHidden,
    StorageToggleBoundaries,
    CollectionsSection(CollectionSection),
    CollectionsSelect(usize),
    CollectionsSelectEntry(usize),
    CollectionsNew,
    CollectionsNewFilter,
    CollectionsAddSelection,
    CollectionsRemoveEntry,
    CollectionsDelete,
    CollectionsRename,
    CollectionsAssignTag,
    CollectionsUnassignEntry,
    CollectionsRunQuery,
    CollectionsInspect,
    CollectionsReveal,
    RecoveryRefresh,
    RecoverySelect(usize),
    RecoveryExecute,
    OpenCollectionsManage,
    OpenCollection(usize),
    OpenTag(usize),
    OpenSavedSearch(usize),
}

#[derive(Debug, Clone, Default)]
pub struct BatchRenameUi {
    pub sources: Vec<PathBuf>,
    pub rules: RenameRules,
    pub plan: BatchRenamePlan,
    pub request_id: u64,
    pub loading: bool,
    pub error: Option<String>,
    pub applied_plan_signature: Option<String>,
}

impl BatchRenameUi {
    pub fn new(sources: Vec<PathBuf>) -> Self {
        Self {
            sources,
            rules: RenameRules::default(),
            plan: BatchRenamePlan::default(),
            request_id: 0,
            loading: false,
            error: None,
            applied_plan_signature: None,
        }
    }
    pub fn signature(&self) -> String {
        format!(
            "{}-{}",
            self.request_id,
            self.rules.find.len() + self.rules.prefix.len()
        )
    }
}

#[derive(Debug, Clone, Default)]
pub struct CompareUi {
    pub left: Option<PathBuf>,
    pub right: Option<PathBuf>,
    pub compare_content: bool,
    pub include_hidden: bool,
    pub entries: Vec<CompareEntry>,
    pub summary: CompareSummary,
    pub selected: usize,
    pub request_id: u64,
    pub loading: bool,
    pub error: Option<String>,
}

impl CompareUi {
    pub fn selected_entry(&self) -> Option<&CompareEntry> {
        self.entries.get(self.selected)
    }
}

#[derive(Debug, Clone, Default)]
pub struct DuplicateUi {
    pub roots: Vec<PathBuf>,
    pub root_input: String,
    pub groups: Vec<DuplicateGroup>,
    pub summary: DuplicateSummary,
    pub phase: String,
    pub scanned_entries: usize,
    pub hashed_bytes: u64,
    pub request_id: u64,
    pub verify_request_id: u64,
    pub loading: bool,
    pub checking: bool,
    pub selected_row: Option<usize>,
    pub checked: HashSet<PathBuf>,
    pub status: Option<String>,
    pub partial: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplicateRow {
    Group(usize),
    File(usize, usize),
}

impl DuplicateUi {
    pub fn rows(&self) -> Vec<DuplicateRow> {
        let mut rows = Vec::new();
        for (gi, group) in self.groups.iter().enumerate() {
            rows.push(DuplicateRow::Group(gi));
            for fi in 0..group.files.len() {
                rows.push(DuplicateRow::File(gi, fi));
            }
        }
        rows
    }
    pub fn focused_file(&self) -> Option<(usize, usize)> {
        match self.rows().get(self.selected_row?) {
            Some(DuplicateRow::File(gi, fi)) => Some((*gi, *fi)),
            _ => None,
        }
    }
    pub fn checked_estimate(&self) -> u64 {
        let mut total = 0u64;
        for group in &self.groups {
            for file in &group.files {
                if self.checked.contains(&file.path) {
                    total = total.saturating_add(file.size);
                }
            }
        }
        total
    }
}

#[derive(Debug, Clone, Default)]
pub struct StorageUi {
    pub root_input: String,
    pub include_hidden: bool,
    pub respect_boundaries: bool,
    pub request_id: u64,
    pub loading: bool,
    pub scanned_entries: usize,
    pub apparent_bytes: u64,
    pub partial: Option<String>,
    pub report: Option<StorageReport>,
    pub current_node: Option<usize>,
    pub selected_node: Option<usize>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct CollectionsUi {
    pub section: CollectionSection,
    pub selected: usize,
    pub entries: Vec<CollectionEntry>,
    pub selected_entry: Option<usize>,
    pub request_id: u64,
    pub loading: bool,
    pub partial: Option<String>,
    pub error: Option<String>,
    pub name_input: String,
    pub filter_name_contains: String,
    pub filter_extension: String,
    pub filter_min_size: String,
    pub filter_max_size: String,
    pub filter_after_date: String,
    pub filter_before_date: String,
    pub status: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct RecoveryUi {
    pub request_id: u64,
    pub loading: bool,
    pub proposals: Vec<RecoveryProposal>,
    pub selected: usize,
    pub status: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PowerUi {
    pub tab: PowerTab,
    pub editing: Option<PowerField>,
    pub edit_buffer: String,
    pub batch: BatchRenameUi,
    pub compare: CompareUi,
    pub duplicates: DuplicateUi,
    pub storage: StorageUi,
    pub collections: CollectionsUi,
    pub recovery: RecoveryUi,
    pub status: Option<String>,
}

impl PowerUi {
    pub fn new(tab: PowerTab) -> Self {
        Self {
            tab,
            editing: None,
            edit_buffer: String::new(),
            batch: BatchRenameUi::default(),
            compare: CompareUi::default(),
            duplicates: DuplicateUi::default(),
            storage: StorageUi::default(),
            collections: CollectionsUi::default(),
            recovery: RecoveryUi::default(),
            status: None,
        }
    }

    pub fn set_status(&mut self, text: impl Into<String>) {
        self.status = Some(text.into());
        if self.status.as_deref() == Some("") {
            self.status = None;
        }
    }

    pub fn field_value(&self, field: PowerField) -> String {
        match field {
            PowerField::BatchFind => self.batch.rules.find.clone(),
            PowerField::BatchReplace => self.batch.rules.replace.clone(),
            PowerField::BatchPrefix => self.batch.rules.prefix.clone(),
            PowerField::BatchSuffix => self.batch.rules.suffix.clone(),
            PowerField::BatchNumberStart => self.batch.rules.number_start.to_string(),
            PowerField::BatchNumberPadding => self.batch.rules.number_padding.to_string(),
            PowerField::BatchExtensionReplace => match &self.batch.rules.extension {
                ExtensionMode::Replace(ext) => ext.clone(),
                _ => String::new(),
            },
            PowerField::DuplicateRoot => self.duplicates.root_input.clone(),
            PowerField::StorageRoot => self.storage.root_input.clone(),
            PowerField::CollectionName => self.collections.name_input.clone(),
            PowerField::FilterNameContains => self.collections.filter_name_contains.clone(),
            PowerField::FilterExtension => self.collections.filter_extension.clone(),
            PowerField::FilterMinSize => self.collections.filter_min_size.clone(),
            PowerField::FilterMaxSize => self.collections.filter_max_size.clone(),
            PowerField::FilterAfterDate => self.collections.filter_after_date.clone(),
            PowerField::FilterBeforeDate => self.collections.filter_before_date.clone(),
        }
    }

    pub fn set_field(&mut self, field: PowerField, value: String) -> Result<bool, String> {
        let before = self.field_value(field);
        if before == value {
            return Ok(false);
        }
        match field {
            PowerField::BatchFind => self.batch.rules.find = value,
            PowerField::BatchReplace => self.batch.rules.replace = value,
            PowerField::BatchPrefix => self.batch.rules.prefix = value,
            PowerField::BatchSuffix => self.batch.rules.suffix = value,
            PowerField::BatchNumberStart => {
                self.batch.rules.number_start = value
                    .trim()
                    .parse::<u64>()
                    .map_err(|_| "Start number must be a non-negative integer".to_string())?;
            }
            PowerField::BatchNumberPadding => {
                let parsed = value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| "Padding must be a non-negative integer".to_string())?;
                if parsed > 32 {
                    return Err("Padding is limited to 32 digits".to_string());
                }
                self.batch.rules.number_padding = parsed;
            }
            PowerField::BatchExtensionReplace => {
                self.batch.rules.extension = ExtensionMode::Replace(value);
            }
            PowerField::DuplicateRoot => self.duplicates.root_input = value,
            PowerField::StorageRoot => self.storage.root_input = value,
            PowerField::CollectionName => self.collections.name_input = value,
            PowerField::FilterNameContains => self.collections.filter_name_contains = value,
            PowerField::FilterExtension => self.collections.filter_extension = value,
            PowerField::FilterMinSize => self.collections.filter_min_size = value,
            PowerField::FilterMaxSize => self.collections.filter_max_size = value,
            PowerField::FilterAfterDate => self.collections.filter_after_date = value,
            PowerField::FilterBeforeDate => self.collections.filter_before_date = value,
        }
        Ok(true)
    }

    pub fn begin_edit(&mut self, field: PowerField) {
        self.edit_buffer = self.field_value(field);
        self.editing = Some(field);
    }

    pub fn commit_edit(&mut self) -> Result<bool, String> {
        let Some(field) = self.editing.take() else {
            return Ok(false);
        };
        let value = std::mem::take(&mut self.edit_buffer);
        self.set_field(field, value)
    }

    pub fn cancel_edit(&mut self) {
        self.editing = None;
        self.edit_buffer.clear();
    }

    pub fn collection_filter(&self) -> Result<FileFilter, String> {
        let filter = FileFilter {
            name_contains: self.collections.filter_name_contains.trim().to_string(),
            extension: self.collections.filter_extension.trim().to_string(),
            min_size: parse_size_text(&self.collections.filter_min_size)?,
            max_size: parse_size_text(&self.collections.filter_max_size)?,
            modified_after_ms: parse_date_ms(&self.collections.filter_after_date, false)?,
            modified_before_ms: parse_date_ms(&self.collections.filter_before_date, true)?,
        };
        filter.validate()?;
        Ok(filter)
    }

    // ---- worker event application (request-id validated) ----
    pub fn apply_batch_plan(&mut self, request_id: u64, plan: BatchRenamePlan) -> bool {
        if request_id != self.batch.request_id {
            return false;
        }
        self.batch.loading = false;
        self.batch.error = plan.error.clone();
        self.batch.plan = plan;
        self.batch.applied_plan_signature = None;
        true
    }

    pub fn apply_compare_event(&mut self, event: CompareEvent) -> bool {
        match event {
            CompareEvent::Progress {
                request_id,
                summary,
                ..
            } => {
                if request_id != self.compare.request_id {
                    return false;
                }
                self.compare.summary = summary;
                true
            }
            CompareEvent::Batch {
                request_id,
                entries,
            } => {
                if request_id != self.compare.request_id {
                    return false;
                }
                self.compare.entries.extend(entries);
                true
            }
            CompareEvent::Finished {
                request_id,
                summary,
            } => {
                if request_id != self.compare.request_id {
                    return false;
                }
                self.compare.summary = summary;
                self.compare.loading = false;
                true
            }
        }
    }

    pub fn apply_duplicate_event(&mut self, event: DuplicateEvent) -> bool {
        match event {
            DuplicateEvent::Progress {
                request_id,
                phase,
                scanned_entries,
                hashed_bytes,
                partial,
                ..
            } => {
                if request_id != self.duplicates.request_id || self.duplicates.checking {
                    return false;
                }
                self.duplicates.phase = phase.to_string();
                self.duplicates.scanned_entries = scanned_entries;
                self.duplicates.hashed_bytes = hashed_bytes;
                self.duplicates.partial = partial;
                true
            }
            DuplicateEvent::Batch {
                request_id,
                groups,
                done,
            } => {
                if request_id != self.duplicates.request_id || self.duplicates.checking {
                    return false;
                }
                self.duplicates.groups.extend(groups);
                if done {
                    self.duplicates.loading = false;
                }
                true
            }
            DuplicateEvent::Finished {
                request_id,
                summary,
            } => {
                if request_id != self.duplicates.request_id || self.duplicates.checking {
                    return false;
                }
                self.duplicates.summary = summary;
                self.duplicates.loading = false;
                true
            }
            DuplicateEvent::Verified {
                request_id,
                verified,
                rejected,
                authorization,
                cancelled,
            } => {
                if request_id != self.duplicates.verify_request_id {
                    return false;
                }
                self.duplicates.checking = false;
                self.duplicates.status = Some(if cancelled {
                    "Duplicate cleanup verification cancelled".to_string()
                } else if !rejected.is_empty() {
                    format!(
                        "{} verified, {} refused: {}",
                        verified.len(),
                        rejected.len(),
                        rejected.first().map(|r| r.reason.as_str()).unwrap_or("")
                    )
                } else if authorization.is_none() {
                    "Duplicate cleanup authorization incomplete; run a fresh verification"
                        .to_string()
                } else {
                    format!(
                        "{} copied target(s) verified for safe Trash",
                        verified.len()
                    )
                });
                true
            }
        }
    }

    pub fn apply_storage_event(&mut self, event: StorageEvent) -> bool {
        match event {
            StorageEvent::Progress {
                request_id,
                scanned_entries,
                apparent_bytes,
                partial,
            } => {
                if request_id != self.storage.request_id {
                    return false;
                }
                self.storage.scanned_entries = scanned_entries;
                self.storage.apparent_bytes = apparent_bytes;
                self.storage.partial = partial;
                true
            }
            StorageEvent::Finished { request_id, report } => {
                if request_id != self.storage.request_id {
                    return false;
                }
                self.storage.loading = false;
                self.storage.partial = report.partial.clone();
                self.storage.scanned_entries = report.nodes.len();
                self.storage.apparent_bytes = report.total_apparent_bytes;
                self.storage.current_node = Some(0);
                self.storage.selected_node = Some(0);
                self.storage.report = Some(report);
                true
            }
        }
    }

    pub fn apply_collection_event(&mut self, event: CollectionEvent) -> bool {
        match event {
            CollectionEvent::Progress {
                request_id,
                scanned_entries: _,
                matched: _,
                partial,
            } => {
                if request_id != self.collections.request_id {
                    return false;
                }
                self.collections.partial = partial;
                true
            }
            CollectionEvent::Batch {
                request_id,
                entries,
                done: _,
            } => {
                if request_id != self.collections.request_id {
                    return false;
                }
                self.collections.entries.extend(entries);
                true
            }
            CollectionEvent::Finished {
                request_id,
                matched: _,
                partial,
                cancelled,
                ..
            } => {
                if request_id != self.collections.request_id {
                    return false;
                }
                self.collections.loading = false;
                self.collections.partial = partial;
                if cancelled {
                    self.collections.status = Some("Collection query cancelled".to_string());
                }
                true
            }
        }
    }

    pub fn apply_recovery_event(&mut self, event: RecoveryEvent) -> bool {
        match event {
            RecoveryEvent::Progress {
                request_id,
                checked,
                total,
            } => {
                if request_id != self.recovery.request_id {
                    return false;
                }
                self.recovery.status = Some(format!("Verifying receipts {checked}/{total}…"));
                true
            }
            RecoveryEvent::Finished {
                request_id,
                proposals,
                cancelled,
            } => {
                if request_id != self.recovery.request_id {
                    return false;
                }
                self.recovery.loading = false;
                self.recovery.proposals = proposals;
                self.recovery.selected = self
                    .recovery
                    .selected
                    .min(self.recovery.proposals.len().saturating_sub(1));
                self.recovery.status = Some(if cancelled {
                    "Recovery verification cancelled".to_string()
                } else {
                    format!(
                        "{} journal receipt(s) verified — reversal is never universal undo",
                        self.recovery.proposals.len()
                    )
                });
                true
            }
        }
    }
}

/// Build a CollectionQuery from the current collections selection (called by
/// the app layer; state mutation/filter resolution stays off the UI thread).
pub fn collection_query_for(
    store: &crate::collections::CollectionsStore,
    section: CollectionSection,
    selected: usize,
    request_id: u64,
    include_hidden: bool,
) -> Option<CollectionQuery> {
    match section {
        CollectionSection::Collections => {
            let collection = store.collections.get(selected)?;
            Some(CollectionQuery {
                request_id,
                explicit_paths: collection.raw_paths(),
                roots: if collection.is_filter() {
                    collection.raw_roots()
                } else {
                    Vec::new()
                },
                filter: collection.filter.clone(),
                include_hidden,
                test_delay_per_entry: None,
            })
        }
        CollectionSection::Tags => {
            let tag = store.tags.get(selected)?;
            Some(CollectionQuery {
                request_id,
                explicit_paths: tag.raw_paths(),
                roots: Vec::new(),
                filter: FileFilter::default(),
                include_hidden,
                test_delay_per_entry: None,
            })
        }
        CollectionSection::SavedSearches => {
            let search = store.saved_searches.get(selected)?;
            Some(CollectionQuery {
                request_id,
                explicit_paths: Vec::new(),
                roots: search.raw_roots(),
                filter: search.filter.clone(),
                include_hidden,
                test_delay_per_entry: None,
            })
        }
    }
}
