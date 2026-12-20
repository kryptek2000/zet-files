# ZET Files — Flagship Game Plan & Delivery Roadmap

**Status:** Product charter and roadmap approved by Sid Richmond on 2026-12-20. ZF-00 planning authorized; implementation, merge, installation and release require separate owner authorization.
**Product owner:** Sid Richmond
**Product:** ZET Files
**Proposed descriptor:** The Outcome-Aware File Manager (not trademark-cleared).
**Brand family:** ZET — Old-school roots. Next-generation intelligence.
**License:** MIT, consistent with the repository README.

## 1. Product charter

ZET Files is a native Linux-first file manager that makes files, projects, changes, and file operations fast to navigate, transparent to understand, and safe to control. It must be excellent even when ZET terminal is not installed, there is no network, and no AI provider is configured.

The defining experience is a file manager that understands the user's *workspace*, not merely the path: navigate a project, inspect files without launching other programs, compare and organize changes, stage real file operations, and see their actual outcomes. ZET terminal context is an optional, evidence-backed extension, never a dependency.

### Non-negotiables

- Native desktop application, keyboard and mouse, Wayland/Hyprland first; no Electron or webview shell. General Linux and X11 compatibility are later gates.
- Preserve ZET's dark graphite, refined precision, typography, restrained accents, collapsible context panels and honest status; adapt to actual Omarchy colors including light themes.
- No forced accounts, cloud sync, telemetry, AI, or background whole-disk indexing. Explicit opt-in for external data access.
- Never silently overwrite, permanently delete, follow destructive symlinks, or claim an operation is reversible when it isn't. Unsupported operations are honest failures, never success.
- Native usability: paths, clipboard, drag/drop, selection, refresh, navigation, opening files, mounts and standard Trash are first-class.
- No implementation by speculative feature checklist; each phase is separately scoped and accepted.

## 2. Flagship UX

One real native window, multiple layouts:
- **Explorer:** collapsible Places/Projects/Devices/Smart Collections rail; central file list, grid or compact columns; optional Inspector with metadata and preview.
- **Commander:** dual independently navigable panes, explicit focus/source/target, cross-pane copy/move/compare; no modal wall for ordinary work.
- **Focus:** expanded files and optional quick preview; all core commands still accessible.
- **Project:** repository-aware files, workspace bookmarks, changes, recent activity and optional evidence from ZET.
- **Operations:** persistent but dismissible job drawer containing plans, progress, conflicts, cancel/retry and accurate receipts. Navigation never blocks on file jobs or previews.

Use one navigation model for all views. Breadcrumbs editable as a real path, tabs with per-tab history, status bar with meaningful selection/path/storage information, command palette, quick preview on Space, conventional shortcuts plus opt-in Vim-style navigation, keyboard remapping with conflict checking, keyboard focus indicators, high contrast and reduced motion. Show actions next to their object; no fake metrics, decorative dashboards, huge branding or forced AI pane. Establish screen-state designs at normal and narrow Hyprland tile sizes before implementation.

## 3. Flagship differentiators

| Capability | User value | Safety / authority |
|---|---|---|
| Instant Navigator | Fuzzy path/file jump, recent places, bookmarks and filters; filename/content search with explicit roots | Cancellable, bounded workers; hidden files and exclusions honored; index never authority for mutations |
| ZET Lens | Space preview for images, text/code, Markdown, PDF, then media; file properties, EXIF (where available), checksum on demand | Read-only; untrusted renderers isolated; no auto-fetch, script execution or automatic executable launch |
| Operation Ledger | Stage copy, move, rename, Trash and conflict decisions; see exact source/target/outcomes and safe undo where possible | Typed operation plan, per-item results, durable journal, revalidation and recovery; no claim of universal rollback |
| Projects / Workspaces | Named paths/tabs/layouts, recents, Git branch and changed files, scratch/worktree context | No implicit Git writes; distinguish observed metadata from explicit links, stale or unknown states |
| Compare & Organize | Folder/file diff, verified duplicates, storage map, batch rename dry-run, archive browse/extract | Exact preview, explicit approval for destructive changes; duplicate hashes rechecked; never delete automatically |
| ZET Bridge | Open terminal at selected location, reveal command-related file or project, optionally attach actual evidence | Versioned narrow read-only context protocol initially; user intent and same-user auth; terminal DB not shared writable; no fabricated events |
| Optional File Intelligence | Natural-language local search or proposed organization plans; explain metadata and suggest actions | Optional local/BYOK, selected scope, data egress preview, no credentials/secrets by default; no autonomous destructive tools |

### An example outcome-aware workflow

Open a development workspace; see actual Git status; select a changed file and inspect the local diff. Open ZET at the project's path, inspect an observed command when integration is available, then return to the same file selection. If a rename is needed, preview the exact changes, authorize them, and inspect the real before/after receipt. File history outside observed app actions must be labeled unknown; Git history is not a general file-operation timeline.

## 4. Technical architecture proposal

Rust workspace. Prefer ZET's existing wgpu/winit-style native rendering and shared visual vocabulary, but validate actual toolkit, text rendering, accessibility, native drag/drop, clipboard and context menus with an isolated prototype. Compare native toolkit alternatives if the custom rendering route fails these gates. Do not fork the terminal engine or create a dependency on terminal internals. Extract narrowly reusable design tokens/components only after both projects prove stable interfaces.

Suggested initial boundaries (modules first; split into crates only when useful):
- app/ui — native event loop, layouts, accessibility and typed commands; virtualized lists/grids; no blocking filesystem IO.
- fs — real Linux path identities, bounded directory enumeration, metadata, mount boundaries, watchers and reconciliation.
- ops — plans, preconditions, execution, conflict strategy, progress, cancellation, recovery and durable per-item journal.
- preview — bounded worker pool, explicit content type, sandbox/process isolation for risky codecs/documents, thumbnail cache.
- search — scoped streaming traversal, fuzzy search, optional local SQLite metadata/index and explicit indexing settings.
- platform — XDG MIME/default apps, desktop entry, Trash, clipboard URI formats, removable devices, Wayland/Hyprland and theme adapter.
- projects — bookmarks, Git status, saved layouts, local evidence associations.
- bridge — explicit versioned integration contract with ZET; offline standalone support.

Use Rust OsStr/OsString and byte-safe paths, never lossy display strings for mutations; generation-tagged navigation requests; stable selection identities; async jobs and bounded channels; demand-driven rendering. SQLite may hold user preferences, workspace history/index and operation ledger with migrations, XDG directories and retention; filesystem remains authoritative. No background daemon required for v1.

### File-operation correctness

Plan → inspect → authorize (as appropriate) → revalidate paths/identity → execute per item → record result → reconcile visible state. Create temporary destination safely and atomically publish when feasible; for cross-filesystem moves, copy/verify and commit destination before source removal, preserve supported metadata, explicitly report failures and partial outcomes. Never remove source on failed copy. Handle ENOSPC, permissions, disconnects, cancellation, symlink loops, hardlinks, sparse files, non-UTF8 names, case sensitivity, replacement races and external changes; use descriptor-relative operations and no-follow semantics where warranted. Destructive actions never trust stale search/index entries. Conflicts default to ask, skip or rename; overwrite requires explicit choice. Standard Trash and restore per freedesktop; permanent deletion is a separate confirmation. Undo only when prerequisites still hold, with clear conflicts; no automatic destructive cleanup or privileged root GUI. Journal persistence is not a backup and cannot make arbitrary deletions reversible.

## 5. Omarchy / Linux integration

First target owner’s actual installed Omarchy version, not assumptions about the default file manager. Discover current theme and map verified colors.toml/palette and light-mode settings to semantic design tokens; safely reload on theme changes, with ZET fallback and manual override. Do not alter global theme from the app. Provide a native window app ID, .desktop launcher, MIME associations and optional user-approved Hyprland keybinding/default-manager changes with rollback instructions; existing manager remains available until acceptance. Install via Arch-compatible PKGBUILD and a reproducible release binary; optional AUR publication only after owner approval. Test native Wayland, HiDPI/fractional scaling, tiled/floating windows, keyboard shortcuts, clipboard, drag/drop, removable media, icon themes and external app opening. Respect XDG directory conventions, .desktop, MIME, Trash and thumbnail standards. UDisks2/desktop integration for device actions is a candidate, subject to testing; do not invent a privileged mount service.

Sources: [Omarchy theme documentation](https://github.com/omacom/omarchy/blob/quattro/docs/theming.md), [freedesktop specifications](https://specifications.freedesktop.org/), [Trash](https://specifications.freedesktop.org/trash/1.0/), [MIME associations](https://specifications.freedesktop.org/mime-apps/), [ZET charter](https://github.com/kryptek2000/zet/blob/master/docs/ZET-PRODUCT-CHARTER.md), [ZET flagship reference](https://github.com/kryptek2000/zet/blob/master/docs/design/ZET-FLAGSHIP-UI-REFERENCE.md).

## 6. Ordered roadmap

No dates promised; advance on evidence, not feature counts.

| Phase | Scope | Exit gate |
|---|---|---|
| ZF-00 Charter & native technology decision | Owner approves charter, UI concept, performance budget, operation threat model; small real native spike, clipboard/drag-drop/render/accessibility viability | Approved architecture decision record; real native preview opens arbitrary local directory; no mutations or default-manager change |
| ZF-01 Native Explorer | Actual directory enumeration, breadcrumbs/history, list/grid, hidden toggle, sorting, selection, keyboard/mouse, optional inspector, configuration and theme adapter | Owner browses real directories on Omarchy; responsive 100k entries, real theme change and safe weird filename handling; green CI |
| ZF-02 Safe file engine | New file/folder, rename, copy/move, conflict handling, Trash/restore, job queue, metadata, clipboard/drag/drop, honest journal | Test forced failures, cancel, crash recovery, source preservation, cross-volume operations, no silent loss; audit and owner live test |
| ZF-03 Everyday replacement | Tabs, bookmarks, history/session restore, quick search, MIME/open with, properties, mounts/devices, archive browse/extract (bounded), standard desktop integration | Owner can replace ordinary daily file manager voluntarily, package and uninstall verified; default switch only if separately approved |
| ZF-04 ZET Lens & Commander | Split panes, scalable image/text/Markdown/PDF previews, thumbnail cache, then audio/video when supported, fuzzy/recursive search and commands | Preview does not execute content or freeze app; independent panes and focus; repeatable heavy-directory and preview benchmarks |
| ZF-05 Power organization | Batch rename preview, diff/compare, duplicate finder, storage visualization, smart collections, tags, saved searches; recovery expansion with explicit limits | Dry-runs match executed plans and stale state is rejected; never auto-delete duplicates; owner real organization task |
| ZF-06 Project Intelligence | Git badges/diffs, named workspaces, recent project activity, worktree awareness; ZET open/reveal contract and optional read-only evidence links | Same project works standalone; version mismatch fails gracefully; demonstrated fewer context switches, no false provenance |
| ZF-07 Advanced reach | Optional remote SFTP/SMB via vetted backend, resumable jobs only when real; multi-window, richer comparison, optional command/action extensions with manifest and scoped permissions | Remote latency/disconnect and untrusted archive tests, no UI stalls; feature can be disabled independently |
| ZF-08 Optional File Intelligence | Opt-in natural-language search, suggestions and dry-run organization plans (local-first; optional BYOK); never an autonomous file operator | Offline core unaffected; explicit egress and approval, prompt-injection tests, user can inspect every proposed mutation |
| ZF-09 v1.0 flagship release | Security and recovery review, accessibility, packaging, long-running performance, migration, documentation, broader Linux compatibility and external tests | Owner approval, exact-head CI green, independent audit, tested package from reviewed commit, no unresolved critical data-loss/security defects |

Daily-driver milestone is ZF-03; distinctive flagship milestone is ZF-06. Release can be staged earlier if agreed; optional remote/AI features are not allowed to delay core reliability. Phase labels are approved planning identifiers and can be re-baselined by owner.

## 7. Performance and verification

Provisional targets (not measured results), benchmark on owner's real Omarchy machine and documented CI fixture: first usable window <300 ms warm / <700 ms cold; p95 keyboard-to-render <16.7 ms in a loaded local directory; first usable batch in <200 ms for 10k entries cached on local SSD; 100k directory scroll/select without blocking; idle CPU near zero, target idle RSS <100 MB excluding GPU allocations and optional workers (record separately); cap preview jobs/cache; no unbounded work; 1 GB copy throughput near a baseline native copy on same storage. Test cold/warm separately; record hardware, filesystem, dataset, repeated samples and percentile. Adjust numeric gates only before implementation with owner approval if measured hardware demonstrates unrealistic constraints.

Testing: cargo fmt, cargo check --workspace --all-targets, cargo clippy --workspace --all-targets -- -D warnings, cargo test --workspace. Linux integration tests use temporary fixtures, never live user files: non-UTF8, permissions, symlinks, collisions, external mutations, cross-device copies, disk-full, failed publication, crashes, cancellation, archives with path traversal or decompression bombs and malformed preview input. Manual native checks on Omarchy for theme switching, scaling, clipboard, drag/drop, tiling, devices, open-with and uninstall. No mock screenshot or benchmark claim as real evidence.

## 8. Working protocol

Owner: Sid Richmond — final product, major design, scope, merge, install, deployment and release authority. Architect defines bounded acceptance contract and reviews repository docs/CI. Implementer builds in isolated feature branch. Independent auditor reviews exact candidate SHA; author never signs off on own work. Owner does live acceptance without premature next assignments. Push candidate regularly; verify PR CI and post-merge default branch CI. Reports include actual paths, commits, tests, residual findings and limits. Do not expand scope or block with unrelated backlog unless serious data-loss/security issue. No repository or system change beyond separately authorized milestone.

## 9. First decision

Owner approval recorded; proceed with planning **ZF-00 — Native Foundation & Signature Identity** only. See [ZF-00 execution contract](phases/ZF-00-NATIVE-FOUNDATION.md). Deliver a native technical spike using real directory metadata and an owner-approved visual reference, a documented decision on shared vs independent UI code, and a benchmark baseline. No file mutations, AI, custom indexing, remote transport or default file manager replacement in the first slice.
