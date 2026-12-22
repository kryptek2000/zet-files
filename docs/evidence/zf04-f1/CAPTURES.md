# ZF-04-F1 captures

The 21 offscreen captures were produced by `tools/capture/run_zf04_captures.sh`
using the repaired final release binary through the real wgpu Vulkan renderer
on Omarchy (`Intel HD Graphics 620`, Mesa 26.3.1) with disposable fixtures and
isolated config/state/Trash/cache. The 22 live screenshots were produced by
`tools/probes/zf04_live_probe.sh` in nested headless Sway (1440×900, real
`wtype` keyboard input and `grim`).

Security/direction repair captures:

- `captures/lens-isolation-blocked.png` — `Security/evil.mp4` ffconcat playlist
  referencing sibling `secret.wav`; Lens displays the isolated worker's
  `Permission denied` error and no decoded metadata/image.
- `captures/live/live-commander-right.png` — right pane active; header controls
  read `← Copy` / `← Move` (pointing at the left destination pane).
- `captures/live/live-commander.png` / `live-commander-copy.png` — left pane
  active; controls read `Copy →` / `Move →`; engine copy receipt still succeeds.
- `captures/live/live-lens-video.png`, `live-lens-pdf-page2.png`,
  `live-lens-markdown.png`, `live-lens-image.png`, `live-thumbnails-grid.png`,
  `live-navigator-*.png`, `live-palette*.png`,
  `live-session-restored-commander.png` — preserved features verified under the
  new isolation policy; selected video poster/PDF page/thumbnails still decode
  with trusted runtime access only.

The remaining captures mirror the preserved ZF-04 offscreen suite
(`commander-*`, `lens-*`, `navigator-*`, `palette-*`, `thumbnails-grid-*`) at
wide/fractional/100%/HiDPI 2.0/narrow layouts.
