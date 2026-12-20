# ZF-01 Native Explorer evidence

All artifacts here were produced from the ZF-01 candidate release binary
`target/release/zet-files`
(worktree binary SHA-256
`ac129f4cedf9036b0a74bae22169924a47360bf69710fc23166540a81ed35b4e`; the
committed build is reproducible from the tagged commit with
`cargo build --release --locked`) on the owner's Hyprland session unless noted
as a deterministic offscreen capture.

Nothing in this directory is a substitute for the independent audit or owner
visual/live acceptance; those gates remain separate.

## Contents

- [`captures/`](captures/CAPTURES.md) — 52 deterministic native renderer
  captures (list/grid, dark/light/current/fallback themes, hidden, multi-select,
  context menus, 100%/150%/200% scaling, narrow 760×860 and minimum 560×600,
  overlays, empty/hidden-only/permission/missing/hostile states) plus live
  compositor screenshots from the final release binary (wide grid/list,
  multi-selection, context menus, hidden counts, sort, path editing/bounded
  paste, restart persistence, Back/Forward/Up/Home, bounded DnD).
- [`probes/`](probes/) — live transcripts:
  - `environment.txt` — Omarchy 4.6.1 (`/etc/os-release`) vs legacy
    `/usr/share/omarchy/version` 4.0.0.alpha, Hyprland 0.57.2, monitor/scale,
    GPU/CPU, theme paths, final binary hash.
  - `preferences-navigation-selection.txt` — live preference persistence,
    view/hidden/sort/multi-selection/context-menu/navigation/path-bar flows,
    with isolated `ZET_FILES_CONFIG_DIR` (owner config never created/modified).
  - `live-session-*.log` — raw app diagnostics from the final live runs.
  - `a11y-zf01-tree.txt`, `a11y-zf01-actions.txt` — AT-SPI tree with new
    controls, multi-select Inspector summary, view/hidden actions, row action
    selection and stale-node rejection (AT-SPI runtime enabled then reset to
    false).
  - `clipboard-bounded.txt` — bounded clipboard reads: plaintext, URI list,
    >64 KiB plaintext/URI-list rejection, >256 URI-entry rejection.
  - `drag-drop-bounded.txt` — bounded incoming DnD (directory opens read-only;
    >64 KiB and 300-entry payloads rejected with honest toasts), plus outgoing
    read-only drag to a cooperating GTK4 drop target.
- [`benchmarks/`](benchmarks/SUMMARY.md) — 10k/100k list+grid benchmarks on the
  final binary with isolated config, compared against the recorded ZF-00 100k
  baseline (`docs/evidence/benchmarks/summary.json`). Raw JSON for every run
  is alongside the summary.

## Audit-fix verification

- Tracked `tools/bench/__pycache__/run_benchmarks.cpython-314.pyc` removed and
  `__pycache__/`, `*.pyc` added to `.gitignore`; no bytecode is tracked.
- `docs/adr/0001-native-ui.md` owner environment now states Omarchy 4.6.1 from
  `/etc/os-release` and explains the legacy 4.0.0.alpha version marker;
  confirmed in `probes/environment.txt`.
- The former vacuous narrow-layout assertion (`|| true`) is gone; UI and
  integration tests assert concrete non-overlap/breadcrumb/column facts at
  760×860 and 560×600.
- Incoming clipboard/DnD payloads use bounded readers/caps in
  `src/platform/data.rs` (`MAX_PAYLOAD_BYTES` 64 KiB, `MAX_URI_ENTRIES` 256,
  `MAX_PATH_PASTE_BYTES` 4 KiB); live oversize/entry-cap probes and unit tests
  cover them.
- Accessibility row node ids encode both navigation generation and content
  revision; `resolve_row_action` rejects stale actions and tests cover filter
  changes and navigation to a fresh directory. Live AT-SPI stale-node calls
  are rejected and leave selection unchanged.
- Sorting runs on the scan worker with retained keys kept in display order;
  UI applies permutations without comparing keys. 100k grid/list scroll p95
  CPU stays under 1 ms in the recorded benchmark and the worker test covers
  rapid queued sort requests.
- Approved reference PNGs untouched:
  grid `8097f7d456b86fb7ba0fbf932d3f24ca9e4fdfa1354c1bd4bdf04ae949fb22c0`,
  list `579c1751a93fff3c3a97381dfc4fcc0e6a8097dc71c473dc78010eb361a67adf`.

## Reproduce

```bash
tools/capture/run_zf01_captures.sh docs/evidence/zf01/captures
python3 tools/bench/run_benchmarks.py --binary target/release/zet-files \
  --out docs/evidence/zf01/benchmarks --sizes 10000,100000 --views list,grid \
  --warm-runs 3 --baseline-summary docs/evidence/benchmarks/summary.json
```

Live probes require the owner's Hyprland session, `wtype`, `wl-copy`/`wl-paste`,
`grim`, GTK4 Python bindings and `tools/zf-pointer` (probe-only, not shipped);
always set a disposable `ZET_FILES_CONFIG_DIR`.
