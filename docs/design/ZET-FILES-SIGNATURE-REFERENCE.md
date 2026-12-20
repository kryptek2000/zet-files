# ZET Files — Signature Edition Visual Reference

**Owner-approved:** Sid Richmond, 2026-12-20.  
**Status:** Unified wide-window design selected as official reference for ZF-00A; native implementation and narrow-window acceptance are separate gates.  
**Authority:** [Flagship game plan](../ZET-FILES-GAMEPLAN.md) and [ZF-00 contract](../phases/ZF-00-NATIVE-FOUNDATION.md).

## Approved artwork

| View | Exact asset | SHA-256 |
|---|---|---|
| List | [Signature list](assets/zet-files-signature-list.png) | `579c1751a93fff3c3a97381dfc4fcc0e6a8097dc71c473dc78010eb361a67adf` |
| Grid | [Signature grid](assets/zet-files-signature-grid.png) | `8097f7d456b86fb7ba0fbf932d3f24ca9e4fdfa1354c1bd4bdf04ae949fb22c0` |

Both unmodified PNGs are 1585 × 992. AI-generated concept art produced from two original ZET Files concepts and Sid's previously approved ZET Mission Control visual reference. Filesystem paths, timestamps, sizes, permissions, projects and icon imagery are example content, not real application state. These are not screenshots of a shipped app.

![Approved list concept](assets/zet-files-signature-list.png)

![Approved grid concept](assets/zet-files-signature-grid.png)

## Visual identity contract

One native window, one shared navigation model and semantic theme, interchangeable content presentations. Preserve the compact geometric ZET FILES identity, graphite/deep-space palette, blue-violet selection and subtle restrained teal accent, high-contrast readable type, clear focus, thin separators, hierarchical Places and Projects rail, aligned center content, dismissible Inspector, compact status, and coherent dimensional icon system. Grid and list modes share current location, selection, sort, history, file icon semantics and inspector. The sidebar, toolbar and inspector should not jump or resize merely from switching views.

Respect current Omarchy theme colors and light mode. Signature dark is a visual reference, not proof the exact gradients or accents work for every palette. Use semantic theme tokens and a safe contrast fallback; reduce decorative gradients if they undermine visibility, performance or accessibility. Use an actual coherent icon asset set or native theme icons; do not hardcode icon assignment by example filenames, imitate graphical artifacts in generated art, or treat the displayed GitHub logo as a generic folder icon. Metadata must come from filesystem and show unknown if unavailable. Consistent sizes and units, no mock paths, timestamps, projects, permission values or item counts. No need to reproduce example content. Brand mark and icon assets need implementation-grade sourcing/verification; the PNG itself is not a production icon asset.

## Narrow/tiled adaptation (proposed, not yet visual-tested)

Target ~760 × 860 logical px: collapse Inspector first to user-toggleable overlay or drawer, then Places rail to compact navigation or overlay if the file region cannot accommodate it. Keep back/up and usable file area; path may elide middle segments with full path accessible, secondary controls in overflow. In list mode prioritize filename and kind, hide optional metadata columns as needed; grid reflows to fewer columns with consistent icon sizes and readable labels. At extreme widths prefer a usable central region and keyboard-accessible navigation over visual fidelity to wide mockups. No horizontal clipping or overlap. Tab focus and selection persist through resize, mode switch and drawer toggle. Validate on actual native Hyprland windows and light theme; owner approval of native captures required.

## Scope authority

Wide-window concept selected; **no implementation, installation, merge, or release authorized merely by visual approval**. The ZF-00 read-only slice remains binding; features depicted that belong to later phases (project persistence, search, grid browsing if deferred) are visual direction only. Never ship inert controls pretending to function. Wide reference plus narrow/tile layout spec inform the candidate; native feasibility, accessibility, measured performance and owner acceptance remain open.