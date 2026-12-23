//! Real command catalog for the searchable ZET Files command palette.
//!
//! Every entry maps to an existing application action; contextual
//! availability and shortcut labels are derived from live state so disabled
//! commands explain why they are unavailable instead of pretending to work.

use crate::navigator::fuzzy_score;
use crate::preview::PreviewData;
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandId {
    ToggleCommander,
    ToggleLens,
    OpenFuzzyNavigator,
    OpenContentNavigator,
    SearchFolder,
    ToggleHidden,
    ViewList,
    ViewGrid,
    ToggleRail,
    ToggleInspector,
    NewTab,
    DuplicateTab,
    CloseTab,
    ReopenClosedTab,
    NewFolder,
    NewFile,
    Rename,
    Properties,
    OpenWith,
    BrowseArchive,
    AddBookmark,
    CopySelection,
    CutSelection,
    Paste,
    MoveToTrash,
    CommanderCopyOther,
    CommanderMoveOther,
    SwitchPane,
    LensZoomIn,
    LensZoomOut,
    LensPrevPage,
    LensNextPage,
    Refresh,
    OperationsCenter,
    OpenBatchRename,
    OpenCompare,
    OpenDuplicates,
    OpenStorage,
    OpenCollections,
    OpenRecovery,
}

#[derive(Debug, Clone)]
pub struct PaletteCommand {
    pub id: CommandId,
    pub label: &'static str,
    pub category: &'static str,
    pub shortcut: &'static str,
    pub enabled: bool,
    pub reason: Option<&'static str>,
}

fn cmd(
    id: CommandId,
    label: &'static str,
    category: &'static str,
    shortcut: &'static str,
    enabled: bool,
    reason: &'static str,
) -> PaletteCommand {
    PaletteCommand {
        id,
        label,
        category,
        shortcut,
        enabled,
        reason: (!enabled).then_some(reason),
    }
}

pub fn commands(state: &AppState) -> Vec<PaletteCommand> {
    let trash = state.is_trash();
    let selected = state.dir.selected_count();
    let primary = state.dir.selected_entry();
    let is_file = primary.is_some_and(|e| e.kind == crate::fs::EntryKind::File);
    let archive_selected = primary.is_some_and(|e| {
        crate::ops::archive::kind_from_extension(std::path::Path::new(&e.name)).is_some()
    });
    let in_commander = state.commander.enabled;
    let lens_image = state.lens.open && matches!(state.lens.data, Some(PreviewData::Image { .. }));
    let lens_pdf = state.lens.open && matches!(state.lens.data, Some(PreviewData::Pdf { .. }));
    let lens_zoomable = lens_image || lens_pdf;
    let pdf_pages = match &state.lens.data {
        Some(PreviewData::Pdf { page_count, .. }) => *page_count,
        _ => 1,
    };
    let pdf_page = match &state.lens.data {
        Some(PreviewData::Pdf { page, .. }) => *page,
        _ => 1,
    };
    let out = vec![
        cmd(
            CommandId::ToggleCommander,
            "Toggle ZET Commander",
            "Layout",
            "Ctrl+\\",
            true,
            "",
        ),
        cmd(
            CommandId::SwitchPane,
            "Focus other Commander pane",
            "Commander",
            "Tab",
            in_commander,
            "Commander is not active",
        ),
        cmd(
            CommandId::CommanderCopyOther,
            "Copy selection to other pane",
            "Commander",
            "Alt+C",
            in_commander && selected > 0 && !trash,
            if in_commander {
                "Select one or more items first"
            } else {
                "Commander is not active"
            },
        ),
        cmd(
            CommandId::CommanderMoveOther,
            "Move selection to other pane",
            "Commander",
            "Alt+M",
            in_commander && selected > 0 && !trash,
            if in_commander {
                "Select one or more items first"
            } else {
                "Commander is not active"
            },
        ),
        cmd(
            CommandId::ToggleLens,
            if state.lens.open {
                "Close ZET Lens"
            } else {
                "Preview selection with ZET Lens"
            },
            "ZET Lens",
            "Space",
            if state.lens.open {
                true
            } else {
                primary.is_some() && !trash
            },
            if trash {
                "Trash items cannot be previewed"
            } else {
                "Select an item first"
            },
        ),
        cmd(
            CommandId::LensZoomIn,
            "Lens: zoom in",
            "ZET Lens",
            "+",
            lens_zoomable,
            "Open an image or PDF in ZET Lens first",
        ),
        cmd(
            CommandId::LensZoomOut,
            "Lens: zoom out",
            "ZET Lens",
            "-",
            lens_zoomable,
            "Open an image or PDF in ZET Lens first",
        ),
        cmd(
            CommandId::LensPrevPage,
            "Lens: previous PDF page",
            "ZET Lens",
            "PageUp",
            lens_pdf && pdf_page > 1,
            "Open a multi-page PDF in ZET Lens first",
        ),
        cmd(
            CommandId::LensNextPage,
            "Lens: next PDF page",
            "ZET Lens",
            "PageDown",
            lens_pdf && pdf_page < pdf_pages,
            "No next PDF page available",
        ),
        cmd(
            CommandId::OpenFuzzyNavigator,
            "Instant Navigator: fuzzy file jump",
            "Navigate",
            "Ctrl+P",
            !trash,
            "Navigator is unavailable in Trash",
        ),
        cmd(
            CommandId::OpenContentNavigator,
            "Instant Navigator: search names and content",
            "Navigate",
            "Ctrl+Shift+F",
            !trash,
            "Navigator is unavailable in Trash",
        ),
        cmd(
            CommandId::SearchFolder,
            "Quick search this folder",
            "Navigate",
            "Ctrl+F",
            !trash,
            "Quick search is unavailable in Trash",
        ),
        cmd(CommandId::Refresh, "Refresh", "Navigate", "F5", true, ""),
        cmd(
            CommandId::ToggleHidden,
            "Toggle hidden files",
            "View",
            "Ctrl+H",
            true,
            "",
        ),
        cmd(
            CommandId::ViewList,
            "Switch to list view",
            "View",
            "",
            state.view != crate::state::ViewMode::List,
            "Already in list view",
        ),
        cmd(
            CommandId::ViewGrid,
            "Switch to grid view",
            "View",
            "",
            state.view != crate::state::ViewMode::Grid,
            "Already in grid view",
        ),
        cmd(
            CommandId::ToggleRail,
            "Toggle places rail",
            "View",
            "Ctrl+B",
            true,
            "",
        ),
        cmd(
            CommandId::ToggleInspector,
            "Toggle inspector",
            "View",
            "Ctrl+I",
            true,
            "",
        ),
        cmd(CommandId::NewTab, "New tab", "Tabs", "Ctrl+T", true, ""),
        cmd(
            CommandId::DuplicateTab,
            "Duplicate tab",
            "Tabs",
            "Ctrl+Shift+D",
            true,
            "",
        ),
        cmd(
            CommandId::CloseTab,
            "Close tab",
            "Tabs",
            "Ctrl+W",
            state.tabs.len() > 1,
            "At least one tab must remain",
        ),
        cmd(
            CommandId::ReopenClosedTab,
            "Reopen closed tab",
            "Tabs",
            "Ctrl+Shift+T",
            !state.closed_tabs.is_empty(),
            "No closed tabs to reopen",
        ),
        cmd(
            CommandId::NewFolder,
            "New folder…",
            "File",
            "Ctrl+Shift+N",
            !trash,
            "Cannot create items in Trash",
        ),
        cmd(
            CommandId::NewFile,
            "New file…",
            "File",
            "Ctrl+Alt+N",
            !trash,
            "Cannot create items in Trash",
        ),
        cmd(
            CommandId::Rename,
            "Rename…",
            "File",
            "F2",
            selected == 1 && !trash,
            "Select exactly one item outside Trash",
        ),
        cmd(
            CommandId::Properties,
            "Properties…",
            "File",
            "Alt+Enter",
            primary.is_some(),
            "Select an item first",
        ),
        cmd(
            CommandId::OpenWith,
            "Open With…",
            "File",
            "",
            is_file && !trash,
            "Select a file outside Trash",
        ),
        cmd(
            CommandId::BrowseArchive,
            "Browse archive…",
            "File",
            "",
            archive_selected && !trash,
            "Select a ZIP/TAR archive first",
        ),
        cmd(
            CommandId::AddBookmark,
            "Add current folder to bookmarks",
            "File",
            "Ctrl+D",
            !trash,
            "Cannot bookmark Trash",
        ),
        cmd(
            CommandId::CopySelection,
            "Copy selection",
            "File",
            "Ctrl+C",
            selected > 0 && !trash,
            "Select one or more items outside Trash",
        ),
        cmd(
            CommandId::CutSelection,
            "Cut selection",
            "File",
            "Ctrl+X",
            selected > 0 && !trash,
            "Select one or more items outside Trash",
        ),
        cmd(
            CommandId::Paste,
            "Paste",
            "File",
            "Ctrl+V",
            state.clipboard.is_some() && !trash,
            "Clipboard is empty or current view is Trash",
        ),
        cmd(
            CommandId::MoveToTrash,
            "Move selection to Trash",
            "File",
            "Delete",
            selected > 0 && !trash,
            "Select one or more items outside Trash",
        ),
        cmd(
            CommandId::OperationsCenter,
            "Open Operations center",
            "File",
            "Ctrl+J",
            true,
            "",
        ),
        cmd(
            CommandId::OpenBatchRename,
            "Batch rename selection…",
            "Organize",
            "",
            selected > 0 && !trash,
            if trash {
                "Batch rename is unavailable in Trash"
            } else {
                "Select one or more items first"
            },
        ),
        cmd(
            CommandId::OpenCompare,
            "Compare Commander panes",
            "Organize",
            "",
            in_commander && !trash,
            if in_commander {
                "Compare is unavailable in Trash"
            } else {
                "Enable ZET Commander first"
            },
        ),
        cmd(
            CommandId::OpenDuplicates,
            "Find duplicate files…",
            "Organize",
            "",
            !trash,
            "Duplicate Finder is unavailable in Trash",
        ),
        cmd(
            CommandId::OpenStorage,
            "Storage analysis…",
            "Organize",
            "",
            !trash,
            "Storage analysis is unavailable in Trash",
        ),
        cmd(
            CommandId::OpenCollections,
            "Smart Collections, tags & saved searches…",
            "Organize",
            "",
            true,
            "",
        ),
        cmd(
            CommandId::OpenRecovery,
            "Recovery: verify reversible journal receipts…",
            "Organize",
            "",
            !state.ops.receipts.is_empty(),
            "No journal receipts yet",
        ),
    ];
    out
}

pub fn filter_commands(state: &AppState, query: &str) -> Vec<PaletteCommand> {
    let all = commands(state);
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return all;
    }
    let tokens: Vec<&str> = query.split_whitespace().collect();
    let mut scored: Vec<(i32, PaletteCommand)> = all
        .into_iter()
        .filter_map(|command| {
            let haystack = format!(
                "{} {} {}",
                command.label, command.category, command.shortcut
            );
            let score: i32 = if tokens.len() > 1 {
                tokens.iter().try_fold(0i32, |acc, token| {
                    fuzzy_score(token, &haystack).map(|s| acc + s)
                })?
            } else {
                fuzzy_score(&query, &haystack)?
            };
            Some((score + if command.enabled { 20 } else { 0 }, command))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.label.cmp(b.1.label)));
    scored.into_iter().map(|(_, c)| c).collect()
}
