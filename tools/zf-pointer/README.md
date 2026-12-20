# zf-pointer (probe-only)

Small Wayland client that injects real pointer events through the Hyprland /
wlroots `zwlr_virtual_pointer_manager_v1` protocol. It is **not** part of the
ZET Files application or CI; it exists so pointer evidence (hover, click,
scrollbar, drag-start, drag-and-drop, wheel scroll) can be reproduced without
physical input.

```bash
cd tools/zf-pointer
cargo build --release
./target/release/zf-pointer move 468 474 click
./target/release/zf-pointer drag 198 852 1425 570 30   # press, move in steps, release
./target/release/zf-pointer scroll down 3
```

Coordinates are physical screen pixels (the 1920×1080 monitor at scale 1.5;
divide Hyprland logical coordinates by 1 and multiply by 1.5). The helper
talks only to the compositor and is compiled separately from the root crate
(`tools/zf-pointer/target/` is git-ignored).
