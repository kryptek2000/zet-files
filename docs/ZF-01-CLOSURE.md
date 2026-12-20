# ZF-01 Native Explorer & Signature Refinement — Closure Report

**Status:** implementation + evidence candidate complete; **stopped at
independent audit handoff**. Not merged, installed system-wide, or released.
Owner visual acceptance and independent audit remain separate gates and are not
self-granted here.

- Branch: `feat/zf01-native-explorer`
- Pull request: draft #4 — https://github.com/kryptek2000/zet-files/pull/4
- Implementation + evidence commit:
  `73ebfc7067871f6bc59b78ac8292976bdd4ce358`
- Base approved baseline: `b3379cc7aad9c9334fc1441dbf0599cec4196587`
  (`origin/main`, merge of ZF-00B PR #3)
- Candidate release binary SHA-256:
  `ac129f4cedf9036b0a74bae22169924a47360bf69710fc23166540a81ed35b4e`
  (`cargo build --release` from the implementation commit; CI builds with
  `--locked`)
- This closure document is appended as a follow-up commit; exact final head
  SHA and exact-head CI run URLs are recorded in the vault copy at
  `/home/bandit/Documents/Obsidian-Vault/OpenCode Chats/ZF-01-CLOSURE.md`.

## 1. Scope delivered

All items from the ZF-01 mission are implemented while preserving the native
architecture and read-only boundary:

1. **Signature Edition grid + list views** with a functional list/grid toggle;
   virtualized cards/rows; directory, selection and sort preserved across view
   changes; multi-select check badges; primary/non-primary selection styling.
2. **Read-only context menus** for entries and empty space with only working
   actions: Open folder (folders), Inspect, Copy path, Copy N paths, Copy folder
   path, Refresh, Select all, Show/Hide hidden files, Switch list/grid view;
   keyboard accessible via `Shift+F10` / `ContextMenu`, arrows, `Home`/`End`,
   `Enter`, `Esc`; no fake actions.
3. **Hidden files**: dotfiles hidden by default; `Ctrl+H` and discoverable eye
   toggle; visible/hidden counts accurate in status, Inspector and a11y.
4. **Navigation**: Back + Forward history, Up, Home place, Refresh
   (`F5`/`Ctrl+R`), breadcrumbs and editable path/address bar (`Ctrl+L` or
   click path pill) with relative/`~`/absolute resolution, bounded clipboard
   paste, syntax validation and honest missing/unreadable states;
   `Alt+Left`/`Alt+Right`/`Alt+Up`/`Alt+Home`.
5. **Selection**: single, Ctrl-click, Shift-click range, `Ctrl+A`, `Space`,
   view-aware keyboard navigation (`Shift` extends), accurate counts and a
   multi-select Inspector summary (kinds, location, file bytes, unknown sizes).
6. **Visual refinement**: compact 36px list rows, narrower 236px rail / 304px
   Inspector, prioritized Name/Size/Modified/Type columns with subtle header
   separators, wider type column, readable narrow layouts down to 560×600,
   dark/light/current/fallback Omarchy palettes, remembered UI preferences.
7. **Preferences** (`src/prefs.rs`): application-owned
   `$XDG_CONFIG_HOME/zet-files/config.toml` (default `~/.config/zet-files/`,
   diagnostic override `ZET_FILES_CONFIG_DIR`), atomic save, permissive parse;
   remembers view, hidden visibility, sort column/direction, rail dock and
   Inspector dock. Never touches Omarchy/Hyprland configuration.
8. **Off-UI-thread sorting**: `SortSpec` carried by scans; worker retains sort
   keys in the UI's current display order and answers header sort changes with
   O(n) permutations; UI applies permutation in O(n) and preserves raw-name
   selection identities. Rapid queued sort requests stay in lockstep.

## 2. Audit-fix checklist

| Audit item | Resolution | Evidence |
|---|---|---|
| Remove tracked Python bytecode + ignore it | Deleted `tools/bench/__pycache__/run_benchmarks.cpython-314.pyc`; added `__pycache__/` and `*.pyc` to `.gitignore` | Git tree; `.gitignore` |
| ADR environment discrepancy | `docs/adr/0001-native-ui.md:45` now states Omarchy 4.6.1 from `/etc/os-release` and explains legacy `/usr/share/omarchy/version` = `4.0.0.alpha` | `docs/evidence/zf01/probes/environment.txt` |
| Vacuous narrow-layout assertion (`|| true`) | Replaced with concrete non-overlap, breadcrumb width, column-priority and bounds assertions at 560×600/760×860 | `src/ui.rs` tests, `tests/zf01_explorer.rs` |
| Bound incoming clipboard/DnD payloads | Hard caps in `src/platform/data.rs`: 64 KiB payload bytes, 256 URI entries, 4 KiB path paste; bounded reader/parsers used everywhere instead of winit's unbounded helpers; honest rejection toasts | `clipboard-bounded.txt`, `drag-drop-bounded.txt`, unit/integration tests |
| Reject stale accessibility row actions | Row NodeIds encode both navigation generation and content revision; `resolve_row_action` rejects mismatch/out-of-range; unit tests cover filter change + fresh directory; live AT-SPI stale node rejected with selection unchanged | `a11y-zf01-actions.txt`, `src/platform/a11y.rs`, `tests/zf01_explorer.rs` |
| Avoid expensive UI-thread sorting | Worker retains display-ordered keys and returns permutations; UI `apply_order` is O(n); benchmark scroll CPU p95 <1 ms at 100k in both views | `src/fs/scan.rs`, `src/state.rs`, `docs/evidence/zf01/benchmarks/SUMMARY.md` |
| Preserve native architecture/byte safety/a11y/read-only | Raw `OsString` identities preserved; unmodified non-UTF-8 path edit keeps raw bytes; new icons via existing embedded SVG atlas; no filesystem mutation calls added | Tests + review; reference PNG hashes unchanged |

Reference PNG hashes verified untouched:
- grid `8097f7d456b86fb7ba0fbf932d3f24ca9e4fdfa1354c1bd4bdf04ae949fb22c0`
- list `579c1751a93fff3c3a97381dfc4fcc0e6a8097dc71c473dc78010eb361a67adf`

Non-goals kept out: no file mutation/copy/move/delete/rename/Trash, no AI,
Git integration, previews, remote filesystems, default-manager changes,
canonical install, merge or release.

## 3. Validation (local, before handoff)

On implementation commit `73ebfc7` and release binary `ac129f4c…`:

```bash
cargo fmt --all -- --check        # pass
cargo check --workspace --all-targets   # pass
cargo clippy --workspace --all-targets -- -D warnings  # pass, no warnings
cargo test --workspace            # pass: 76 lib + 7 zf00_fixtures + 3 zf01_explorer = 86 tests
cargo build --release             # pass
```

Coverage includes existing ZF-00 fixtures (raw bytes, symlinks, errors, rapid
navigation, bounded queue, theme/contrast) plus ZF-01 fixtures (real scan
hidden counts, worker sort + selection identity, grid virtualization, view
switch preservation, context menu honesty, preferences round-trip, bounded
payloads, non-vacuous minimum-width layout, stale a11y revision rejection).

Exact-head CI: see the final PR #4 checks / vault closure copy for the run on
the final commit containing this report. The implementation commit's CI runs
are linked from draft PR #4; no merge/install/release was performed.

## 4. Gate-by-gate evidence

### G1 — Native release window, themes, startup

- Final release binary launched live on Hyprland 0.57.2 / Omarchy 4.6.1
  (Wayland, 1920×1080 scale 1.5, Intel HD 620 Mesa 26.3.1 Vulkan) at
  `[12,38] 1256×670` logical, and tiled narrow `621×670` for DnD probes.
- 54 captures under `docs/evidence/zf01/captures/` (29 deterministic native
  renderer captures + 25 live compositor captures from the final binary):
  wide list/grid dark/light/current-gruvbox/fallback, hidden shown, multi-select,
  entry/empty context menus, 100%/150%/200% scaling, narrow 760×860, minimum
  560×600, Inspector/rail overlays, empty/hidden-only/permission-denied/
  missing/hostile-name states, and live flows. Details in
  `captures/CAPTURES.md`.
- Offscreen suite reproducible with `tools/capture/run_zf01_captures.sh`,
  using isolated `ZET_FILES_CONFIG_DIR`. `docs/evidence/captures/` (ZF-00) was
  left intact.
- Startup on 100k warm: list 154.3 ms / grid 150.3 ms first frame (ZF-00
  baseline 146.8 ms); first rows presented 184.9/178.8 ms.

### G2 — List + grid views, virtualization, visual refinement

- Functional segmented toggle (top bar, context menu, AT-SPI), persisted.
- Grid adapts columns to available width (3 columns at 621/760 narrow, 4 at
  1440 wide) with virtualized cards; list virtualizes rows. 100k-entry tests
  assert <60 visible capacity and bounded scene primitives; only visible
  items are shaped/uploaded.
- Grid cards use dimensional folder/file icons, two-line name ellipsis,
  primary gradient border/glow, stronger non-primary selection + check badge
  in multi-select, hover state. List rows compact 36 px with Name/Size/
  Modified/Type priority and header separators; narrow layouts drop columns in
  order Modified then Size while keeping usable breadcrumb/path width; rail and
  Inspector collapse to overlays below dock thresholds.
- Omarchy dark (`catppuccin`, live `gruvbox`) and light (`catppuccin-latte`)
  plus Signature fallback captures confirm readable contrast; theme is loaded
  read-only and `F5`/Refresh reloads it without touching Omarchy files.

### G3 — Hidden visibility and accurate counts

- Default hides dotfiles: fixture 5 entries -> status `3 items · 2 hidden` and
  Inspector `3 items · 2 hidden`; list/grid show 3 items. Eye toggle (slashed
  eye) and `Ctrl+H` show all 5 (`5 items`, eye open/active); hiding returns to
  `3 items · 2 hidden`.
- Hidden-only fixture renderer state shows "No visible items · 1 hidden item ·
  press Ctrl+H or use the eye toggle" and status "No visible items · 1 hidden".
- Counts are derived from `visible`/hidden scan data; a11y list label includes
  hidden count (`3 items, 2 hidden items`) and hidden toggle description.
  Selection of newly hidden entries is reconciled (dropped); visible selected
  entries survive toggling.

### G4 — Navigation and editable path bar

- Live final-binary verification: double-click folder, Enter, Back button,
  Forward button, Up button, Home place, Refresh button (`theme loaded:
  catppuccin` + rescan), Back returning from Home; `Alt+Left`/`Alt+Right`/
  `Alt+Up`, Backspace, F5. History pushes/clears Forward on new navigation and
  restores Forward on Back (revisited directory); refresh preserves selection
  identities and sort.
- Editable path bar via `Ctrl+L` or clicking the path pill: shows current
  absolute path with caret/clipping; Enter submits; Esc cancels; red border +
  status for syntax error (`Invalid path: Enter a folder path`); missing path
  shows honest failed state (`Folder not found · /tmp/opencode/no-such-zf01`,
  OS error, Inspector Unavailable/Unknown); valid relative/`~`/absolute paths
  resolve lexically. Bounded `Ctrl+V` paste navigated to a pasted folder and
  rejected a 70 KiB clipboard payload with `Invalid path: payload exceeds the
  allowed size limit`.
- Preferences restart test: after setting grid/list, hidden, size sort, dock
  state, relaunch with same config dir restored saved view/hidden/sort/panels;
  malformed/missing config values fall back to defaults (unit tested).

### G5 — Selection and Inspector

- Pointer single click, Ctrl-click toggle (2 selected), `Ctrl+A` (5 selected),
  Shift+Arrow range (3 selected), Shift-click range, keyboard arrows/grid
  movement, Space toggle; primary vs non-primary styling; selection counts in
  status (`5 items · 2 selected`) and Inspector multi summary (`2 items
  selected`, kinds, file size bytes, selected of visible).
- Selection follows raw filename identities across worker re-sort (tested with
  real scan + queued sorts), view switch, hidden-filter reconcile, and refresh
  (O(n) restore; avoids O(n²) on 100k Select All). New scans drop vanished
  identities and reconcile primary/anchor positions.

### G6 — Context menus

- Entry-specific items: folder has Open folder + Inspect + Copy path/paths +
  Refresh; file omits Open folder; multi-selection replaces Copy path with
  `Copy N paths`; empty area has Refresh, Select all, Copy folder path, hidden
  toggle, view switch. Hidden entries are not valid entry targets.
- Live final-binary actions verified: Open folder navigated to `alpha-dir`;
  Inspect reopened a collapsed Inspector (config `inspector_docked` false→true);
  Copy 2 paths wrote exactly two `file:///` URIs to clipboard (wl-paste
  verified) and showed `Copied 2 paths` toast; Copy folder path wrote the real
  folder path; Select all selected 3 visible entries; Switch to list view
  changed view/persisted; Refresh reloaded theme/folder and restored selection;
  Hide hidden files filtered to `3 items, 2 hidden items`.
- Keyboard: `Shift+F10` / `ContextMenu` opens menu anchored to primary item or
  empty area; menu hover/arrow/Home/End/Enter/Esc handling; live Shift+F10
  capture showed file menu with Inspect highlighted. AT-SPI exposes Role::Menu
  and Role::MenuItem with Click actions and validates current menu index.

### G7 — Accessibility, bounded clipboard and DnD

- `a11y-zf01-tree.txt`: AT-SPI toolbar exposes Back/Forward/Up/Refresh,
  List/Grid toggle buttons (pressed state), hidden toggle with description,
  crumb links, Edit folder path button; Places landmark; visible ListBox items
  with selected/focused states and raw metadata; multi-select Inspector labels;
  status bar.
- `a11y-zf01-actions.txt`: AT-SPI Click on Grid view persisted `view="grid"`;
  Click on Hide hidden files changed label to `3 items, 2 hidden items`;
  revision-encoded row action selected beta.txt; after Show hidden changed the
  content revision, the old alpha-dir node action was rejected by
  AccessKit/AT-SPI and beta remained primary/selected. AT-SPI runtime enable
  reset to `false` after probes.
- Bounded clipboard probe (`clipboard-bounded.txt`): plaintext and URI-list
  decode; 70 KiB plaintext and URI-list rejected with
  `payload exceeds the allowed size limit`; 300-entry URI-list rejected with
  `payload has more than 256 entries`. Path paste 4 KiB cap checked live.
- Bounded DnD (`drag-drop-bounded.txt`, `live-dnd-*.png`): real GTK4 drag source
  -> ZET Files opened dropped directory read-only and showed honest toast for
  70,014-byte (>64 KiB) and 300-entry payloads while staying in place; outgoing
  drag of selected child.txt delivered the file URI to a cooperating GTK4
  target with read-only source semantics.

### G8 — Performance benchmark: ZF-01 list/grid vs ZF-00 baseline (100k entries)

Harness: `tools/bench/run_benchmarks.py --sizes 10000,100000 --views list,grid
--warm-runs 3 --baseline-summary docs/evidence/benchmarks/summary.json`, fresh
temporary `ZET_FILES_CONFIG_DIR` and `--view` per run, final binary hash
`ac129f4c…`, 100,001 entries (100k files + `sub/` with 100 files) on tmpfs,
Mailbox present mode, Hyprland scale 1.5, warm median of 3 runs after one
first-run sample. Raw JSON + summary under `docs/evidence/zf01/benchmarks/`.

| Metric (100k, warm median) | ZF-00 baseline (list) | ZF-01 list | ZF-01 grid |
|---|---:|---:|---:|
| Startup first frame ms | 146.765 | 154.320 | 150.270 |
| First rows presented ms | 178.204 | 184.919 | 178.754 |
| Listing complete ms | 327.333 | 343.471 | 331.800 |
| Scroll CPU p50 ms | 0.823 | 0.669 | 0.637 |
| Scroll CPU p95 ms | 1.118 | 0.958 | 0.939 |
| Scroll total p50 ms | 2.054 | 1.940 | 1.996 |
| Scroll total p95 ms | 3.459 | 3.346 | 3.558 |
| Scene rebuild p95 ms | 0.430 | 0.325 | 0.237 |
| Navigation first rows ms | 8.105 | 9.709 | 8.238 |
| Idle CPU % (in-app) | 0.009 | 0.008 | 0.008 |
| Idle VmRSS MB | 87.3 | 96.1 | 95.9 |
| Peak VmHWM MB | 100.6 | 111.6 | 110.3 |
| Threads | 11 | 11 | 11 |

Interpretation: both list and grid stay responsive at 100k with sub-1 ms
scroll input-to-submit CPU p95 and ~3.4–3.6 ms total including Mailbox present
acquire; scene rebuild p95 is lower than ZF-00. Startup/listing increase is
~2–6% in line with the added UI/persistence work; RSS increases ~9 MB because
the worker retains sort keys for off-thread re-sorting. 10k grid first rows
were 169 ms; 10k list warm first rows were 292 ms in this noisy run (host load
average ~3–5; 100k list/grid rows were 185/179 ms), so the provisional <200 ms
10k list target is recorded honestly as unmet in that sample, not hidden.
Cold-cache startup remains UNVERIFIED (requires root page-cache drop).

## 5. Limitations / unverified items (honest)

- Independent audit and owner visual/live acceptance are pending.
- File open/preview/media remains out of scope; only folders open (file
  double-click/Enter/Open folder on files absent); read-only boundary intact.
- Search, pinned project lists, custom window-chrome buttons and per-file-type
  icon art from concept mockups are future direction; no inert controls were
  added in their place.
- Symlinked directories render as symlinks and are not entered from the list;
  explicit path/CLI navigation is kernel-resolved.
- Non-UTF-8 path editing stays UTF-8 in the text field; unchanged current path
  preserves raw bytes, but editing/pasting non-UTF-8 names is rejected
  honestly.
- Cold-cache startup unverified; X11/other compositors unvalidated;
  winit 0.31.0-beta.5 pinned pre-release remains (documented in ADR 0001);
  outgoing DnD has no custom drag icon; only visible virtualized a11y rows are
  exposed.
- Host load during the benchmark run affected 10k list first-row sample as
  noted above; 100k comparison is against the recorded ZF-00 baseline on the
  same machine/session but not a simultaneous A/B run.

## 6. Handoff

Implementation, evidence, and draft PR #4 are ready for **independent audit**.
No merge, system install, default-handler change, or release has been done.
The auditor should verify the audit-fix checklist, inspect captures/probes and
benchmark JSON, run the required checks on the exact PR head, and report
findings separately.
