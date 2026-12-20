# ZF-00 — Native Foundation & Signature Identity

**Owner:** Sid Richmond  
**Status:** Planning authorized 2026-12-20; this execution contract is proposed for approval.  
**Authority:** [Approved charter and roadmap](../ZET-FILES-GAMEPLAN.md).  
**Objective:** Prove a genuinely native, responsive, visually ZET-family read-only explorer on the owner's Omarchy machine; select the long-term UI stack before building the daily-driver features.

## 1. Milestone boundaries

Two sequential slices, only one engineering candidate:

- **ZF-00A — Design & technical contract (architect):** Review ZET's real UI sources; prepare two flagship visual directions and a narrow/tiled screen-state study, choose proposed native stack and testable viability criteria. Owner selects the visual direction before implementation. This document establishes the proposal; visual reference still needs owner selection.
- **ZF-00B — Read-only native vertical slice (implementer, independent auditor):** Construct the smallest functional native app implementing the selected reference; run the experiments and gather actual evidence. This is not ZF-01 and does not ship as a default file manager.

Explicitly excluded: file mutations, file creation, deletion, rename, copy/move, live indexing, file watchers, persistent tabs/bookmarks, media decoding, Git/terminal bridge, AI, remote mounts, extensions, default-handler changes, system installation, daemon. Clipboard and drag/drop experiments operate only on harmless temporary fixture data and must not write destination files. No feature stubs pretending to work.

## 2. Architecture investigation and recommendation

Source authority: ZET's current [executable manifest](https://github.com/kryptek2000/zet/blob/master/crates/zet/Cargo.toml), [GPU manifest](https://github.com/kryptek2000/zet/blob/master/crates/zet-gpu/Cargo.toml), [native window composition](https://github.com/kryptek2000/zet/blob/master/crates/zet/src/window/mod.rs), and [presentation primitives](https://github.com/kryptek2000/zet/blob/master/crates/zet-gpu/src/presentation.rs). Fetch exact source SHAs at implementation start; the cited branches can change. Observed: winit 0.30, wgpu 30, cosmic-text 0.19; existing zet-gpu depends on zet-term and zet-pty, so a direct import couples file manager to terminal implementation.

Recommended first experiment: standalone Rust binary, native event loop and wgpu-based rendering, independent semantic presentation roles informed by ZET's designs; use known compatible dependency versions validated against actual Rust toolchain. Do not require ZET installed, add a dependency on ZET terminal/PTY, copy terminal-specific code, or change ZET itself. Do not create shared crates across repositories yet. A separate Markdown ADR records evaluated alternatives (e.g. a native toolkit such as GTK4 or Iced), actual evidence, dependency/licenses, keyboard, accessibility, clipboard, drag/drop, Unicode text, rendering/startup/RSS tradeoffs and selection. If the preferred custom renderer cannot demonstrate a credible native accessibility or platform-integration path, stop and present a pivot before committing to ZF-01. Visual similarity does not justify inaccessible UI.

Initial single project with explicit modules for app/event loop, presentation/window, theme, filesystem read model, platform probes. Avoid multi-crate structure until warranted. Lock dependencies; no hardcoded owner paths, no giant UI framework stacks, no root, no network at runtime.

## 3. Signature identity — design acceptance

Design two original directions in the same ZET family: **Aperture Explorer** (precise compact graphite, high-contrast technical typography and restrained accent) and **Deep Space Explorer** (more cinematic surfaces and subtle depth, equally dense readable file list). These are working concept names, not competing product names. Both use three-pane Explorer anatomy (not a dashboard):
- top compact brand/app identity, back/up controls, editable path later; only functional controls appear in native prototype;
- left Places rail (Home and real user directories, no hardcoded fake entries), central details list (name, size, modification date, kind), right collapsible Inspector (actual metadata and truthful unavailable values);
- status area displays actual location, discovered count/counting and selection or error; no fake progress, CPU charts, telemetry, decorative section numbers or oversized hero;
- file names take priority; monospace for metadata and paths, readable labels; real focus and selection state, clear errors, optional hidden file indication;
- baseline native at 1440x900 and narrower tile 760x860 logical px (provisional sizes), plus 100%/150%/200% scaling checks. Collapse rail/inspector to preserve central filename area; clipping and overlap are failures.
- Omarchy theme following: observe current local theme on real installation; read palette without changing global configuration; map semantic bg/surface/text/muted/selection/accent/error/border with contrast; theme probe loads a new palette or demonstrates reload, safe fallback on malformed/incomplete/missing palette. Design includes light mode, not only dark.

Owner chooses A/B or directs revision, and approves actual native capture after implementation. Concept renders are not software screenshots.

## 4. Bounded native prototype behavior

Launch candidate as a development executable with optional directory argument, default actual home directory; no system-level registration. Real directory view:
1. open a legitimate local directory, including spaces/Unicode/non-UTF8 names;
2. show actual entries in a simple virtualized details list; navigation into a real folder and up/back, with mouse and keyboard;
3. use focused row selection and optional Inspector displaying actual name, kind, size where defined, modification date where available, raw identity preserved;
4. handle empty, loading/counting, permission denied, missing path and transient entries distinctly. Do not render errors as empty directories. Show unreadable metadata as unknown;
5. leave file activation read-only in this milestone; explicitly label unsupported opening for files, or omit that affordance;
6. cancel/ignore stale scans on rapid navigation, no IO on event/render thread. Worker sends bounded batches with request generation; selection must not act on previous directory results; list virtualized for long directories. Never recurse through symlinks. Non-UTF8 paths must retain exact bytes; disambiguated display may escape invalid bytes and control characters;
7. theme load and fallback; keyboard focus, resizing, scrolling, light/dark palette checks. Real theme reload can be demonstrated with explicit refresh; production watcher belongs later.

Native feasibility probes: demonstrate actual same-user clipboard text and URI-list exchange with a cooperating desktop program; demonstrate Wayland drag/drop of a harmless path from/to a cooperating test target without file copying; keyboard fallback, text shaping/Unicode and accessible roles/focus/name via relevant Linux accessibility mechanism. Distinguish what is proven from upstream documentation and what is blocked. If missing platform capability would make a daily-driver unusable, ADR must establish a viable evidence-backed path or recommend alternate toolkit. No simulation counted as a pass.

## 5. Security / correctness threat model

This slice is read-only except for disposable test fixtures, build artifacts and explicitly selected clipboard output. App must not modify browsed files, shell configuration, theme, associations, default manager or terminal DB. No automatic opening/execution on selection. Treat filenames as untrusted text (control sequences, newline, bidi, path bytes). No executable previews, no evaluating file contents, subprocess shell interpolation or automatic network. Handle symlinks by showing their kind and explicit directory navigation policy; no recursion, no invisible traversal of symlinks while enumerating. Later write engine must separately own operation preconditions, symlink races, conflict, source preservation, recovery, journal, error semantics; not implemented here.

## 6. Gates (candidate SHA, actual evidence)

| ID | Acceptance |
|---|---|
| G1 | Native Linux window launches without browser/webview or ZET terminal, from release build; real Wayland on owner's Hyprland. Record exact binary SHA and command. |
| G2 | Home, arbitrary supplied directory, nested path, back/up, keyboard selection and scrolling, Inspector displays actual metadata; empty vs permission denied vs disappearing path distinguishable. |
| G3 | Temporary fixture contains UTF-8, invalid bytes/control chars, long names, symlink, dangling link, empty directory and errors. Paths remain byte-safe; no user file mutation; rapid navigation stale-result test. |
| G4 | Capture real wide and narrow tiled views, at fractional scaling; focus visible, no clipping; owner approves chosen visual direction and real native capture separately. |
| G5 | Real Omarchy palette load and changed palette refresh; malformed/missing theme fallback and light mode. Never alter desktop configuration. |
| G6 | Clipboard / drag-drop / accessibility / text viability report with actual probes, known limitations and stack decision. Missing evidence is NOT PASS; owner approves pivot if required. |
| G7 | Benchmark local temp directories with 1k, 10k, 100k entries. Capture cold/warm startup, first usable batch, navigation and p95 input-to-render where measurable, scroll responsiveness, idle CPU/RSS and worker bounds. No fake counters; record hardware/FS/Rust/toolkit and repeat method. Compare charter targets: warm <300 ms, cold <700 ms, p95 <16.7 ms, first usable 10k cached <200 ms, near-zero idle CPU, idle RSS target <100 MB excluding separately reported GPU allocation/optional workers. Targets remain provisional; unmet/unmeasurable targets explicitly require owner disposition before advancing, not silent waivers. |
| G8 | fmt/check/clippy/test CI on exact head green; reproducible fixtures, decision record, build/run instructions and known limitations; independent auditor approves; owner tests and accepts. |

No release or default file manager installation. Do not claim hardware evidence from headless CI. If native tooling/hardware unavailable, provide honest BLOCKED/UNVERIFIED evidence and a reproducible owner test; obtain owner acceptance before advancing.

## 7. Repository and delivery

Planning PR #1 remains documentation-only and unmerged until explicit owner merge authorization. After approved and merged, start isolated feature branch `feat/zf00-native-foundation` from accepted main, separate worktree if using owner's workstation. Do not create/modify unrelated ZET branches. Proposed files: Cargo.toml/Cargo.lock, src/main.rs and narrowly scoped modules, tests/, CI workflow, engineering rules AGENTS.md (derived from approved charter), docs/adr/0001-native-ui.md, docs/design/ (owner-approved mockup and provenance), docs/phases/ZF-00-CLOSURE.md. Use actual working structure rather than creating empty modules.

Workflow: Architect defines contract and prepares mockups; owner selects design and authorizes implementation. Implementer pushes candidate and returns exact HEAD, PR, tests, captures, benchmark evidence and limitations. Independent auditor reviews that exact SHA and no unrelated issues except critical security/data loss. Architect reviews reports and CI; owner authorizes live testing/merge; verify main CI after authorized merge. No system install or default-manager change until separately authorized. Do not hand off next phase before owner finishes live testing.

## 8. Decision to start

Planning approval is recorded. Next authorization: select/approve visual design and approve ZF-00B engineering contract; authorize merging documentation-only PR #1 if desired. Implementation agent and auditor assignments are to be confirmed under the owner's ZET workflow. Do not start code during planning.
