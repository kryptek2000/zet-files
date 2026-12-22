# ZF-04 captures

All offscreen captures were produced by `tools/capture/run_zf04_captures.sh`
using the final `target/release/zet-files` binary through the real wgpu Vulkan
renderer on the owner's Omarchy session (`Vulkan / IntegratedGpu / Intel(R) HD
Graphics 620 (KBL GT2)`, Mesa 26.3.1), with disposable fixture files and
isolated config/state/Trash/cache. Live screenshots were produced by
`tools/probes/zf04_live_probe.sh` in a nested headless Sway session with real
virtual keyboard input and `grim` (1440×900).

## Offscreen native Vulkan captures (20)

| File | Logical / scale / pixels | Shows |
|---|---|---|
| `commander-wide.png` | 1440×900 @1.5 → 2160×1350 | Commander dual panes, active-left border, divider handle, Copy/Move controls, right pane list |
| `commander-wide-125pc.png` | 1280×800 @1.25 → 1600×1000 | Fractional 125% Commander with selected left entry |
| `commander-wide-200pc.png` | 1100×760 @2.0 → 2200×1520 | HiDPI 200% Commander narrow-fit panes, rail + inspector retained |
| `commander-narrow.png` | 560×600 @1.5 → 840×900 | Narrow minimum Commander with icon Copy/Move controls |
| `lens-image-wide.png` | 1440×900 @1.5 | Lens decoded PNG preview, zoom controls, `100% · 640×400 · read-only` |
| `lens-image-narrow.png` | 560×600 @1.5 | Narrow Lens overlay image preview, controls inside viewport |
| `lens-source-wide.png` | 1440×900 @1.5 | Lens syntax-highlighted Rust source with line numbers and footer |
| `lens-source-100pc.png` | 1280×720 @1.0 | 100% scale Lens source preview |
| `lens-markdown-wide.png` | 1440×900 @1.5 | Safe native Markdown headings/paragraph/quote; footer `links inert` |
| `lens-pdf-page2-wide.png` | 1440×900 @1.5 | PDF page 2 rendered via isolated poppler worker, `Page 2 of 2` |
| `lens-audio-wide.png` | 1440×900 @1.5 | WAV pure-Rust waveform + metadata |
| `lens-video-wide.png` | 1440×900 @1.5 | MP4 poster frame + metadata via isolated ffmpeg/ffprobe |
| `lens-unsupported-wide.png` | 1440×900 @1.5 | Honest unsupported binary notice with byte size |
| `navigator-fuzzy-wide.png` | 1440×900 @1.5 | Fuzzy filename search (`rdm`) across explicit root, results with `NAME` badge |
| `navigator-content-wide.png` | 1440×900 @1.5 | Scoped content search (`target content`), line/snippet result and `CONTENT` badge |
| `navigator-fuzzy-narrow.png` | 560×600 @1.5 | Narrow Navigator layout with truncated subtitle and separated exclusion/status lines |
| `palette-wide.png` | 1440×900 @1.5 | Command Palette filtered by `commander`, enabled/disabled reasons + shortcut labels |
| `palette-narrow.png` | 560×600 @1.5 | Narrow Command Palette layout |
| `thumbnails-grid-wide.png` | 1440×900 @1.5 | Grid with real PNG/JPEG/SVG/PDF/video thumbnails and safe fallback icon for text |
| `thumbnails-grid-narrow.png` | 560×600 @1.5 | Narrow grid showing real thumbnails with vertical scroll |

## Live Wayland interaction screenshots (22)

`live-initial`, `live-lens-image`, `live-lens-image-zoom`, `live-lens-source`,
`live-lens-pdf-page2`, `live-lens-markdown`, `live-lens-video`,
`live-lens-audio`, `live-navigator-fuzzy`, `live-navigator-fuzzy-result`,
`live-navigator-content`, `live-navigator-content-result`,
`live-navigator-hidden-skipped`, `live-navigator-hidden-shown`,
`live-palette`, `live-thumbnails-grid`, `live-palette-commander`,
`live-commander`, `live-palette-list-view`, `live-commander-copy`,
`live-commander-right`, `live-session-restored-commander`.

These demonstrate real keyboard-driven flows in a live Wayland compositor,
including the engine copy receipt (`Copy · Completed`, 1 done / 0 failed /
120 bytes), lazy thumbnail cache creation (5 files), hidden Navigator toggle,
Commander pane switch and persisted Commander restore after relaunch.
