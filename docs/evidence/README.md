# ZF-00B evidence index

> ZF-00B evidence in this directory is preserved unchanged. ZF-01 Native
> Explorer evidence lives in [`zf01/README.md`](zf01/README.md). ZF-02 Safe
> File Operations Engine evidence (dialogs, conflicts, Trash, progress/cancel,
> crash recovery, bounded clipboard/DnD, accessibility, explorer repeat and
> 1 GiB copy benchmark) lives in [`zf02/README.md`](zf02/README.md).

All evidence here was collected on the owner's Omarchy/Hyprland machine
(`Hyprland 0.57.2`, 1920×1080 at scale 1.5, Intel HD Graphics 620 / Mesa
26.3.1 Vulkan, Wayland session) from the release binary built at the candidate
commit. Headless CI proves parsing/state/scene logic only; it does not claim
compositor behaviour.

## Directory map

- `captures/` — light/dark, current-theme, fallback, 100/150/200 % scaling,
  wide 1440×900, narrow 760×860, minimum 560×600, overlay drawers, empty /
  permission-denied / missing / hostile-name states, and live Hyprland
  `grim` captures of real tiled windows. Commands and checksums in
  `captures/CAPTURES.md`; deterministic suite in
  `tools/capture/run_captures.sh`.
- `probes/` — raw probe transcripts:
  - `theme-adapter.txt` (`tools/probes/theme_probe.sh`): live theme, installed
    dark/light themes, missing/malformed/incomplete fixtures, swap-reload.
  - `a11y-atspi.txt` (`tools/probes/a11y_probe.py`): real AT-SPI tree of the
    running app and an accessibility click action that navigated Up.
  - `clipboard.txt`: clipboard write via `Ctrl+C` read by `wl-paste`
    (UTF-8 and non-UTF-8 paths) and clipboard read by
    `zet-files --probe-clipboard-read` after `wl-copy` text / URI-list.
  - `drag-drop.txt`: outgoing drag to a cooperating GTK4 drop target and
    incoming drag from a cooperating GTK4 source (directory and regular
    file), logs + read-only confirmation.
  - `environment.txt`: `uname`, Hyprland version, monitor/GPU info, theme
    state, tool versions.
- `benchmarks/` — `SUMMARY.md`, `summary.json`, per-run raw JSON and the
  reproducible harness `tools/bench/run_benchmarks.py` over 1 000 / 10 000 /
  100 000-entry disposable directories.

## Reproduce

```bash
cargo build --release --locked
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

tools/capture/run_captures.sh docs/evidence/captures
tools/probes/theme_probe.sh ./target/release/zet-files > docs/evidence/probes/theme-adapter.txt
python3 tools/bench/run_benchmarks.py --out docs/evidence/benchmarks --warm-runs 3
```

Live clipboard, drag-and-drop, accessibility and `grim` capture steps require
a running Hyprland session, `wtype`, `wl-copy`/`wl-paste`, GTK4 Python
bindings, and the probe-only `tools/zf-pointer` binary; those steps and their
raw logs are recorded under `probes/` and `captures/`.
