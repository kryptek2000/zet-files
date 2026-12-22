# ZF-04-F1 Focused Preview Isolation Repair — Closure Report

**Status:** implementation + focused regression/evidence complete; **stopped
at targeted independent audit handoff**. Not merged, installed system-wide,
released, default-handler switched, or self-audited. No ZF-05 work started.

- Repository: `kryptek2000/zet-files`
- Existing draft PR: #7 — https://github.com/kryptek2000/zet-files/pull/7
- Branch: `feat/zf04-lens-commander`
- Repair baseline: `d56a4bce4998f7fe3cef16227b4d49a9a6d78569`
- Audit input:
  `/home/bandit/Documents/Obsidian-Vault/OpenCode Chats/ZF-04-INDEPENDENT-AUDIT.md`
  (PASS WITH NONBLOCKING NOTES; ffmpeg indirect-file-access finding and
  Commander arrow direction note repaired here)
- Repair implementation/evidence commit(s) and exact final closure head:
  recorded in the vault closure copy and PR #7 history
- Vault closure report:
  `/home/bandit/Documents/Obsidian-Vault/OpenCode Chats/ZF-04-F1-CLOSURE.md`
- Candidate release binary SHA-256:
  `18ffceffd6b365e3e3f08e0eef975e7708fd988f0bd976a4dcd5227674c2ae7e`
  (`cargo build --release --locked --offline` from the repaired source tree)
- Preserved installed system package: `/usr/bin/zet-files` remains ZF-03-F1
  `zet-files 0.1.0-1` SHA-256
  `ef3f39fa27735a4408d0ec8a01e2d9d2d74e87544caac0d5696d052042d8f275`;
  default `inode/directory=folio.desktop`; owner config hashes unchanged; no
  owner cache created; no Omarchy/Hyprland changes.

## 1. Confirmed finding repaired

The ZF-04 audit reproduced a crafted ffmpeg ffconcat media file (`evil.mp4`
with `file 'secret.wav'`) causing the production `--preview-worker` to read a
sibling local file: metadata returned `format: concat`, `audio_codec: flac`
(or `pcm_s16le` for a WAV sibling). The worker was resource-limited and
network-denied but had no filesystem isolation, so untrusted media/PDF/thumb
decoders could open unrelated local files. The audit also noted Commander
header controls always displayed `Copy →`/`Move →` even when the right pane was
active and would transfer left.

## 2. Repairs implemented

### 2.1 Kernel-enforced filesystem isolation (Landlock)

- `src/preview.rs` now validates/creates a per-request private mode-0700
  workspace (owned by the current euid) and installs a Linux **Landlock**
  filesystem ruleset inside the worker **before** any parsing/decoding:
  - selected input: exact regular file opened `O_PATH|O_NOFOLLOW`, **read-only**
    (`LANDLOCK_ACCESS_FS_READ_FILE`) — siblings/parent directories are not
    opened for reading;
  - private workspace: the **only** writable hierarchy (read/write/read-dir/
    create regular/dir/remove/rename/truncate; no device/fifo/socket/symlink
    creation) for PDF/decoder temporary output;
  - trusted runtime resources: read(/execute) for `/usr/bin`, `/bin`,
    `/usr/local/bin`, `/usr/lib`, `/usr/lib64`, `/lib`, `/lib64`,
    `/usr/local/lib`, fontconfig/poppler/font paths, `/etc/ld.so.cache`,
    `/etc/ld.so.conf`, `/proc/cpuinfo`, `/dev/null`, `/dev/urandom`, plus the
    current worker executable read/execute.
- The ruleset is installed after `PR_SET_NO_NEW_PRIVS` (already inherited from
  `pre_exec`, also ensured in-worker and applied automatically for direct hidden
  worker invocation) and is inherited by every subsequent `exec` (pdfinfo,
  pdftoppm, ffprobe, ffmpeg). Landlock ABI is queried at runtime; unsupported
  ABI/syscall/add-rule failure returns an honest **unsupported** wire notice
  (`Filesystem isolation unavailable ...; preview refused`) and the worker
  never falls back to unrestricted decoding. Thumbnail worker exits nonzero
  with the same isolation refusal and yields a safe fallback icon in the UI.
- Existing protections are preserved: RLIMIT CPU 6 s / AS 1,536 MiB / FSIZE
  32 MiB / NOFILE 64 / CORE 0, `no_new_privs`, x86_64 seccomp network-socket
  denial, process group isolation and kill on cancel/timeout/stale, bounded
  pipes/80 MiB output/timeout, request-id stale rejection, and direct-argv
  external decoders with `file`-only protocol whitelist. Direct hidden worker
  invocation applies the same rlimits/no_new_privs/seccomp if not inherited.
- Production preview/thumbnail clients create the private workspace per
  request (RAII cleanup on normal exit/cancel/timeout), pass it to the worker,
  and all PDF temporary output now lives inside that allowed workspace (no
  ad-hoc `/tmp` path outside the domain).
- Evidence: `tests/zf04_f1_isolation.rs` and `preview::sandbox_tests` verify
  kernel denial of sibling/absolute/symlink reads and outside writes while
  allowing selected input/workspace; `f1-isolation-probe.txt` reproduces
  sibling/symlink/absolute/file-URL concat rejection on release binary;
  `lens-isolation-blocked.png` captures the Permission-denied Lens notice.

### 2.2 ffmpeg indirect-file finding eliminated

- Reproduced before repair (baseline release `ccef5eb…`): ffconcat
  `evil.mp4`/`evil-sym.mp4` referencing sibling/symlink WAV returned
  `kind=media, format=concat, audio_codec=pcm_s16le`; absolute/file-URL forms
  were rejected by ffmpeg's unsafe-name rule.
- After repair (`18ffcef…`): sibling and symlink references fail with
  `Permission denied`; absolute path and `file://` fail with
  `Unsafe file name`/`Operation not permitted`; no secret metadata is returned.
  Direct Landlock child test additionally proves absolute-path and symlink
  opens are denied by the kernel. The same domain protects PDF/poppler and
  thumbnail workers (selected normal video and PDF page 2 still decode
  successfully under the sandbox; malicious concat video preview and thumbnail
  fail).

### 2.3 Commander directional indicators

- `src/ui.rs` adds `commander_transfer_labels(active)`: left active →
  `Copy →` / `Move →`; right active → `← Copy` / `← Move`; compact Move icon
  flips to `IconId::ArrowLeft` for right active. `src/platform/a11y.rs` exposes
  contextual labels `Copy selection to right/left pane` and `Move selection to
  right/left pane`. `tests/zf04_ui.rs` covers label flip and accessible labels;
  `docs/evidence/zf04-f1/captures/live/live-commander-right.png` captures the
  right-active header showing `← Copy` / `← Move`.

### 2.4 Concurrent resource measurement

- `tools/bench/bench_zf04_f1_concurrency.py` launches the repaired release app
  under disposable nested headless Sway with 12 large 3200×2400 PNG grid
  images, 900 filler files in the parent secondary pane, and isolated
  config/state/Trash/cache; it samples `/proc` every 10 ms while selecting/opening
  Lens and toggling Commander. Recorded in
  `docs/evidence/zf04-f1/benchmarks/concurrency/`:
  - 1,174 samples over 13.78 s; Commander enabled; 9 lazy thumbnails cached.
  - Peak combined RSS 457.7 MB (app 208.1 MB, child worker peak 145.2 MB);
    peak app threads 28; max descendant processes 2; peak concurrent
    preview/thumbnail workers 1/1; 54 samples with preview+thumbnail active
    concurrently and dual-pane Commander enabled.
  - Observed child limits/status: RLIMIT_CPU 6 s, AS 1,536 MiB, FSIZE 32 MiB,
    NOFILE 64, CORE 0; `Seccomp=2`/`Seccomp_filters=1`; `NoNewPrivs=1`.
  - Nested headless Sway uses software GL llvmpipe, so app RSS includes software
    GL allocations and is not comparable to native Vulkan idle-RSS; this is a
    single resource sample, not general performance optimization.

## 3. Validation

- `cargo fmt --all -- --check` pass
- `cargo check --workspace --all-targets` pass
- `cargo clippy --workspace --all-targets -- -D warnings` pass
- `cargo test --workspace -- --test-threads=1` — **176 tests passed**
  (previously 172 + 1 Linux Landlock unit test + 3 ZF-04-F1 integration tests;
  preserved 172 tests all still pass with Landlock enabled, including PDF,
  WAV, SVG, source/Markdown, Commander, Navigator, thumbnail cache, palette)
- `cargo build --release --locked --offline` — pass, binary SHA-256
  `18ffceffd6b365e3e3f08e0eef975e7708fd988f0bd976a4dcd5227674c2ae7e`
- Repaired-binary evidence: isolated probe transcript, 21 offscreen native
  Vulkan captures (including `lens-isolation-blocked.png`), 22 live nested
  Wayland screenshots including right-active directional labels and still-working
  video/PDF/markdown/thumbnails/Commander copy/session restore, native
  Omarchy/Hyprland Vulkan + AT-SPI probe rerun, and concurrent resource sample.
- Exact-head CI result recorded in the vault closure copy after push to PR #7.
- Packaging recipe/source payload unchanged by this focused repair; ZF-04
  packaging verification remains preserved under `docs/evidence/zf04/probes/`
  (not rerun here; a clean disposable `makepkg` build takes ~20 minutes) and
  installed `/usr/bin/zet-files` remains the untouched ZF-03-F1 package.

## 4. Limitations / honest notes

- Landlock restricts filesystem open/read/write/execute policy; as documented
  by the kernel it does not restrict metadata-only syscalls such as `stat(2)`
  or `chdir(2)` for denied paths. Content reads, writes, decoder external
  resource opens and symlink-target opens are denied (`EACCES`), as tested.
- Trusted runtime directories (`/usr/bin`, `/usr/lib`, poppler/fontconfig
  paths, loader cache) are readable/executable by design so optional decoders
  work; crafted media referencing those exact runtime paths is constrained to
  those trusted resources, not arbitrary user files. The selected input is an
  exact inode read-only rule; sibling/absolute/symlink unrelated paths are
  denied.
- Kernel Landlock ABI >= 1 is required; absence fails closed with an honest
  unsupported notice (verified fail-closed path with an invalid private
  workspace; Landlock error path returns the same refusal). This repair targets
  Linux (the supported platform); non-Linux builds fail closed for previews.
- Address-space cap remains 1,536 MiB per worker; concurrent sample observed
  peak combined 457.7 MB under nested software GL for the fixture, bounded and
  measured but not a general performance claim. Direct hidden `--preview-worker`
  invocation without a workspace creates an empty mode-0700 `/tmp` workspace
  that cannot be unlinked after Landlock denies parent `/tmp` removal; production
  clients always create/clean their own workspace. This small direct-diagnostic
  leftover is documented rather than expanding `/tmp` write permissions.
- Independent audit, owner visual/live acceptance, merge, installation,
  default-manager change and release remain separate owner gates. No ZF-05
  feature was started.

## 5. Handoff

ZF-04-F1 repair, regression tests, security repair captures/probe, concurrent
resource sample, docs and PR #7 commits are ready for **targeted independent
audit**. The auditor should verify the Landlock allowlist/fail-closed path,
ffmpeg sibling/absolute/symlink rejection and PDF/thumbnail inheritance,
Commander right-active labels, test coverage, resource sample honesty and
exact-head CI, then report findings separately.
