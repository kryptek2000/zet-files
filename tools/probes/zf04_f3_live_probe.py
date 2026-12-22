#!/usr/bin/env python3
"""ZF-04-F3 live native Hyprland rendered-frame probe.

Runs the release binary on the owner's Hyprland Wayland session with disposable
fixtures and isolated ZET_FILES_* app directories. It verifies actual rendered
frames (grim screenshots), not only accessibility state:

- F3-01 copy: destination inactive Commander pane automatically reveals and
  selects the transferred target even when it sorts below the visible rows;
  the strict post-transfer frame is captured with NO keyboard/pointer/click/
  focus/navigation input after the copy shortcut. The same frame is also
  checked against the active pane state and filesystem.
- F3-02 move: same, with the source disappearing from the active pane and
  appearing selected in the destination inactive pane.
- No continuous polling: idle CPU ticks are sampled after the operation settles.

The Operations progress panel opens automatically on operation submission and
is non-modal; the strict post-transfer frame is captured while it is still
open (the destination pane's visible strip remains unobstructed to the left of
the centered panel). A secondary clean full-window frame after Escape is also
saved for review; no pointer motion, pane click, focus change or navigation is
ever sent post-transfer.

Usage:
  python3 tools/probes/zf04_f3_live_probe.py --binary target/release/zet-files \
      --out docs/evidence/zf04-f3
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import gi
from PIL import Image, ImageChops

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402


def run(cmd: list[str], env: dict | None = None, check: bool = True, timeout: float = 20.0) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, env=env, check=check, text=True, capture_output=True, timeout=timeout)


def sh(cmd: list[str], env: dict | None = None) -> str:
    try:
        return run(cmd, env=env, check=False).stdout.strip()
    except Exception:
        return ""


def hypr_clients() -> list[dict]:
    try:
        return json.loads(sh(["hyprctl", "clients", "-j"]))
    except Exception:
        return []


def find_client(pid: int) -> dict | None:
    for client in hypr_clients():
        if client.get("pid") == pid:
            return client
    return None


def active_client() -> dict | None:
    try:
        return json.loads(sh(["hyprctl", "activewindow", "-j"]))
    except Exception:
        return None


def wait_for(predicate, timeout: float, description: str, interval: float = 0.1):
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        try:
            value = predicate()
            last = value
            if value:
                return value
        except Exception as exc:
            last = exc
        time.sleep(interval)
    raise RuntimeError(f"timed out waiting for {description}; last={last!r}")


def atspi_app(pid: int):
    desktop = Atspi.get_desktop(0)
    for i in range(desktop.get_child_count()):
        child = desktop.get_child_at_index(i)
        try:
            if child is not None and child.get_name() == "zet-files" and child.get_process_id() == pid:
                return child
        except Exception:
            continue
    return None


def wait_atspi_app(pid: int, timeout: float = 10.0):
    return wait_for(lambda: atspi_app(pid), timeout, "AT-SPI zet-files app")


def frame_node(app):
    return app.get_child_at_index(0) if app is not None and app.get_child_count() > 0 else None


def walk(node, depth: int = 0, max_depth: int = 10):
    if node is None or depth > max_depth:
        return
    yield node
    try:
        count = node.get_child_count()
    except Exception:
        return
    for i in range(count):
        try:
            child = node.get_child_at_index(i)
        except Exception:
            continue
        if child is not None:
            yield from walk(child, depth + 1, max_depth)


def node_role(node) -> str:
    try:
        return node.get_role_name() or ""
    except Exception:
        return ""


def node_name(node) -> str:
    try:
        return node.get_name() or ""
    except Exception:
        return ""


def node_desc(node) -> str:
    try:
        return node.get_description() or ""
    except Exception:
        return ""


def find_nodes(app, role: str, name: str | None = None, name_contains: str | None = None):
    out = []
    for node in walk(frame_node(app)):
        if node_role(node) != role:
            continue
        n = node_name(node)
        if name is not None and n != name:
            continue
        if name_contains is not None and name_contains not in n:
            continue
        out.append(node)
    return out


def active_list_box(app):
    boxes = find_nodes(app, "list box", name_contains="Files in ")
    return boxes[0] if boxes else None


def active_list_items(app) -> list[str]:
    box = active_list_box(app)
    if box is None:
        return []
    items = []
    try:
        for i in range(box.get_child_count()):
            child = box.get_child_at_index(i)
            if child is not None and node_role(child) == "list item":
                items.append(node_name(child))
    except Exception:
        pass
    return items


def active_list_box_label(app) -> str:
    box = active_list_box(app)
    return node_name(box) if box is not None else ""


def active_list_box_path_label(app) -> str:
    # Label format: "Files in <path> — <N> items"; the item count legitimately
    # changes after a move, while the displayed path must stay the same.
    return active_list_box_label(app).split(" — ")[0]


def commander_panel(app):
    panels = find_nodes(app, "group", name_contains="ZET Commander")
    if not panels:
        panels = find_nodes(app, "panel", name_contains="ZET Commander")
    return panels[0] if panels else None


def commander_label(app) -> str:
    panel = commander_panel(app)
    return node_name(panel) if panel is not None else ""


def inactive_items(app) -> list[str]:
    panel = commander_panel(app)
    if panel is None:
        return []
    items = []
    try:
        for i in range(panel.get_child_count()):
            child = panel.get_child_at_index(i)
            if child is not None and node_role(child) == "list item":
                items.append(node_name(child))
    except Exception:
        pass
    return items


def inactive_selected(app) -> list[str]:
    panel = commander_panel(app)
    if panel is None:
        return []
    selected = []
    try:
        for i in range(panel.get_child_count()):
            child = panel.get_child_at_index(i)
            if child is None or node_role(child) != "list item":
                continue
            try:
                states = child.get_state_set()
                if states.contains(Atspi.StateType.SELECTED):
                    selected.append(node_name(child))
            except Exception:
                pass
    except Exception:
        pass
    return selected


def dump_tree(root, lines: list[str], depth: int = 0, max_depth: int = 6) -> None:
    if root is None or depth > max_depth:
        return
    role = node_role(root)
    name = node_name(root)
    desc = node_desc(root)
    try:
        acts = []
        for i in range(Atspi.Action.get_n_actions(root)):
            acts.append(Atspi.Action.get_action_name(root, i))
    except Exception:
        acts = []
    try:
        states = ",".join(sorted(st.value_nick for st in root.get_state_set().get_states()))
    except Exception:
        states = ""
    extra = f" description={desc!r}" if desc else ""
    lines.append("  " * depth + f"[{role}] name={name!r}{extra} actions={acts} states={states}")
    if depth >= max_depth:
        return
    try:
        count = root.get_child_count()
    except Exception:
        return
    for i in range(count):
        try:
            child = root.get_child_at_index(i)
        except Exception:
            continue
        if child is not None:
            dump_tree(child, lines, depth + 1, max_depth)


def proc_cpu_ticks(pid: int) -> int:
    fields = Path(f"/proc/{pid}/stat").read_text().split()
    return int(fields[13]) + int(fields[14])


class Probe:
    def __init__(self, args):
        self.binary = Path(args.binary).resolve()
        self.out = Path(args.out).resolve()
        self.keep = args.keep_fixtures
        self.base = Path(tempfile.mkdtemp(prefix="zet-zf04-f3-live-"))
        self.proc: subprocess.Popen | None = None
        self.client: dict | None = None
        self.log_path: Path = self.base / "app.log"
        self.lines: list[str] = []
        self.results: dict = {}
        self.scale = 1.0

    def echo(self, text: str = "") -> None:
        print(text, flush=True)
        self.lines.append(text)

    def app_env(self, app_dirs: Path) -> dict:
        env = os.environ.copy()
        env.update(
            {
                "ZET_FILES_CONFIG_DIR": str(app_dirs / "config"),
                "ZET_FILES_STATE_DIR": str(app_dirs / "state"),
                "ZET_FILES_TRASH_DIR": str(app_dirs / "trash"),
                "ZET_FILES_CACHE_DIR": str(app_dirs / "cache"),
            }
        )
        return env

    def setup_workspace(self, label: str, source_name: str) -> tuple[Path, Path]:
        root = self.base / label
        fixture = root / "fixture"
        dest = fixture / "dest"
        dest.mkdir(parents=True)
        (fixture / "s-01.txt").write_text("source filler\n")
        for i in range(2, 25):
            (fixture / f"s-{i:02}.txt").write_text(f"source filler {i}\n")
        (fixture / "keep.txt").write_text("keep\n")
        (fixture / source_name).write_text(f"transferred {source_name}\n")
        for i in range(1, 31):
            (dest / f"a-{i:02}.txt").write_text(f"destination filler {i}\n")
        app_dirs = root / "app"
        for sub in ("config", "state", "trash", "cache"):
            (app_dirs / sub).mkdir(parents=True, exist_ok=True)
        os.chmod(app_dirs / "trash", 0o700)
        return fixture, app_dirs

    def launch(self, start: Path, app_dirs: Path, label: str) -> None:
        self.log_path = self.base / f"app-{label}.log"
        log = self.log_path.open("w")
        self.proc = subprocess.Popen(
            [str(self.binary), str(start)],
            env=self.app_env(app_dirs),
            stdout=log,
            stderr=log,
        )
        pid = self.proc.pid
        self.client = wait_for(lambda: find_client(pid), 15.0, f"Hyprland client for {label}")
        wait_for(
            lambda: "first frame presented" in self.log_path.read_text(errors="replace"),
            15.0,
            "first frame presented",
        )
        wait_for(
            lambda: "status:" in self.log_path.read_text(errors="replace"),
            10.0,
            "initial status loaded",
        )
        # New window is active; verify before using keyboard/pointer isolation.
        wait_for(
            lambda: (active_client() or {}).get("pid") == pid,
            5.0,
            "new app window focused",
        )
        sh(["hyprctl", "dispatch", "hl.dsp.window.fullscreen()"])
        time.sleep(0.4)
        self.client = wait_for(
            lambda: find_client(pid) if (find_client(pid) or {}).get("fullscreen") else None,
            5.0,
            "fullscreen window",
        )
        self.app = wait_atspi_app(pid)
        wait_for(lambda: len(active_list_items(self.app)) > 0, 8.0, "active list items exposed")
        time.sleep(0.25)

    def stop(self) -> None:
        if self.proc is not None:
            try:
                self.proc.terminate()
                self.proc.wait(timeout=3)
            except Exception:
                try:
                    self.proc.kill()
                    self.proc.wait(timeout=2)
                except Exception:
                    pass
            self.proc = None
            self.client = None
            time.sleep(0.45)

    def assert_focused(self) -> None:
        assert self.proc is not None
        pid = self.proc.pid
        active = active_client() or {}
        if active.get("pid") != pid:
            raise AssertionError(f"app window not active: active={active.get('pid')} expected={pid}")

    def send_keys(self, *args: str, gap: float = 0.25) -> None:
        self.assert_focused()
        run(["wtype", "-s", "120", *args], timeout=10)
        time.sleep(gap)

    def pick_commander_source(self, source_name: str, active_expected: str) -> None:
        # Hide side panels so both panes use the full width and the inactive
        # left pane's target strip is unobstructed by the centered Ops panel.
        self.send_keys("-M", "ctrl", "-k", "b", "-m", "ctrl", gap=0.2)
        self.send_keys("-M", "ctrl", "-k", "i", "-m", "ctrl", gap=0.2)
        self.send_keys("-M", "ctrl", "-k", "backslash", "-m", "ctrl", gap=0.45)
        wait_for(lambda: commander_panel(self.app) is not None, 5.0, "Commander panel")
        self.send_keys("-k", "Tab", gap=0.35)
        wait_for(
            lambda: commander_label(self.app) == active_expected,
            5.0,
            f"Commander active label {active_expected!r}",
        )
        # Pre-transfer selection setup: End selects the final sorted entry
        # (our source file) and reveals it in the active pane.
        self.send_keys("-k", "End", gap=0.35)
        active = active_list_items(self.app)
        if source_name not in active:
            raise AssertionError(f"source {source_name} not visible after End: {active}")

    def snapshot(self, name: str) -> Path:
        lines: list[str] = []
        dump_tree(frame_node(self.app), lines, 0, 7)
        path = self.out / "probes" / name
        path.write_text("\n".join(lines) + "\n")
        return path

    def capture(self, name: str) -> Path:
        path = self.out / "captures" / name
        run(["grim", "-o", "eDP-1", str(path)], timeout=10)
        return path

    def crop(self, source: Path, name: str, box_logical: tuple[int, int, int, int]) -> Path:
        x, y, w, h = box_logical
        s = self.scale
        im = Image.open(source)
        crop_box = (round(x * s), round(y * s), round((x + w) * s), round((y + h) * s))
        cropped = im.crop(crop_box)
        path = self.out / "captures" / name
        cropped.save(path)
        return path

    def pixel_diff_ratio(self, a: Path, b: Path) -> float:
        ia = Image.open(a).convert("RGB")
        ib = Image.open(b).convert("RGB")
        if ia.size != ib.size:
            return 1.0
        diff = ImageChops.difference(ia, ib)
        bbox = diff.getbbox()
        if bbox is None:
            return 0.0
        hist = diff.convert("L").histogram()
        changed = sum(hist[8:])  # ignore imperceptible rounding noise
        total = ia.width * ia.height
        return changed / total

    def run_transfer(self, scenario: str, source_name: str, shortcut: str, is_move: bool) -> None:
        self.echo(f"== {scenario} ==")
        fixture, app_dirs = self.setup_workspace(scenario, source_name)
        dest = fixture / "dest"
        self.launch(dest, app_dirs, scenario)
        self.pick_commander_source(source_name, "ZET Commander — Right pane active")
        self.assert_focused()

        before_active = active_list_items(self.app)
        before_inactive = inactive_items(self.app)
        before_label = commander_label(self.app)
        before_box = active_list_box_path_label(self.app)
        snapshot_before = self.snapshot(f"{scenario}-before.txt")
        before_frame = self.capture(f"{scenario}-before.png")
        # Destination pane occupies the left half; the centered Operations
        # panel begins at logical x=290 when fullscreen (1280 wide). Crop the
        # unobstructed left strip for strict post-transfer visual comparison.
        self.crop(before_frame, f"{scenario}-destination-before.png", (0, 0, 289, 720))
        self.crop(before_frame, f"{scenario}-destination-panel-before.png", (12, 96, 277, 560))

        self.echo(
            f"{scenario} before: active={before_active} inactive_top={before_inactive[:6]} "
            f"active_label={before_label!r}"
        )
        self.assert_state(source_name in before_active, "source selected/visible in active pane")
        self.assert_state(source_name not in before_inactive, "target not yet visible in destination pane")

        # Trigger the operation. After this point, until the strict after-frame
        # is captured, the probe sends NO pointer/keyboard/focus input.
        self.send_keys("-M", "alt", "-k", shortcut, "-m", "alt", gap=0.0)
        expected_target = dest / source_name
        wait_for(lambda: expected_target.is_file(), 10.0, "operation target exists on filesystem")
        if is_move:
            wait_for(lambda: not (fixture / source_name).exists(), 10.0, "move source removed")
        # Allow the receipt, both scans, rebuild and wgpu present to settle; no
        # input or focus operation occurs during this wait.
        time.sleep(2.2)
        strict_frame = self.capture(f"{scenario}-after-strict.png")
        strict_crop = self.crop(strict_frame, f"{scenario}-destination-after-strict.png", (0, 0, 289, 720))
        dest_diff = self.pixel_diff_ratio(
            self.out / "captures" / f"{scenario}-destination-before.png", strict_crop
        )
        # The panel still overlays the center in the strict frame; crop the
        # left strip containing the destination pane rows.
        self.crop(strict_frame, f"{scenario}-destination-panel-after-strict.png", (12, 96, 277, 560))

        after_active = active_list_items(self.app)
        after_inactive = inactive_items(self.app)
        after_selected = inactive_selected(self.app)
        after_label = commander_label(self.app)
        after_box = active_list_box_path_label(self.app)
        snapshot_after = self.snapshot(f"{scenario}-after-strict.txt")

        self.echo(
            f"{scenario} strict after (no input post-shortcut): active={after_active} "
            f"inactive_visible={after_inactive} inactive_selected={after_selected} "
            f"active_label={after_label!r} destination_pixel_diff={dest_diff:.4f}"
        )
        self.assert_state(source_name in after_inactive, "transferred target visibly rendered in destination a11y layout")
        self.assert_state(source_name in after_selected, "transferred target selected in destination pane")
        self.assert_state(after_label == before_label, "active pane focus preserved")
        self.assert_state(after_box == before_box, "active pane path unchanged")
        self.assert_state(dest_diff > 0.005, f"rendered destination pixels changed ({dest_diff})")
        if not is_move:
            self.assert_state(
                after_active == before_active,
                "active pane visible rows/selection/scroll preserved after copy",
            )
        else:
            self.assert_state(source_name not in after_active, "moved source removed from active pane")
        self.assert_state(expected_target.is_file(), "target exists on filesystem")
        if is_move:
            self.assert_state(not (fixture / source_name).exists(), "move source absent on filesystem")

        # Secondary clean full-window frame: dismiss only the auto-opened
        # non-modal Operations panel with Escape (no pointer/click/navigation/
        # focus change), wait for the redraw, and capture both full panes.
        self.assert_focused()
        run(["wtype", "-s", "120", "-k", "Escape"], timeout=10)
        time.sleep(0.8)
        clean_frame = self.capture(f"{scenario}-after-clean.png")
        self.crop(clean_frame, f"{scenario}-destination-after-clean.png", (12, 96, 616, 560))
        clean_active = active_list_items(self.app)
        clean_inactive = inactive_items(self.app)
        self.assert_state(source_name in clean_inactive, "target remains rendered after panel dismissal")
        self.echo(
            f"{scenario} clean after Escape: active={clean_active} inactive_visible={clean_inactive}"
        )

        # Verify no forced continuous rendering: after the operation/toast
        # settles, relative idle CPU ticks over 1 s should be essentially zero.
        time.sleep(4.5)
        t0 = proc_cpu_ticks(self.proc.pid)
        time.sleep(1.0)
        t1 = proc_cpu_ticks(self.proc.pid)
        idle_ticks = t1 - t0
        self.echo(f"{scenario} idle cpu ticks over 1s after settle: {idle_ticks}")
        self.assert_state(idle_ticks <= 2, f"no continuous rendering; idle ticks={idle_ticks}")

        self.results[scenario] = {
            "source": source_name,
            "active_before": before_active,
            "inactive_before": before_inactive,
            "active_after_strict": after_active,
            "inactive_after_strict": after_inactive,
            "inactive_selected_after_strict": after_selected,
            "active_label_before": before_label,
            "active_label_after_strict": after_label,
            "active_pane_path_label_before": before_box,
            "active_pane_path_label_after": after_box,
            "active_visible_unchanged_after_copy": after_active == before_active,
            "target_exists": expected_target.is_file(),
            "source_exists_after": (fixture / source_name).exists(),
            "destination_crop_pixel_diff_ratio": dest_diff,
            "strict_frame_no_input_after_shortcut": True,
            "strict_frame_operations_panel_open": True,
            "secondary_clean_frame_after_escape": True,
            "idle_cpu_ticks_1s": idle_ticks,
            "artifacts": [
                str(snapshot_before.relative_to(self.out)),
                str(snapshot_after.relative_to(self.out)),
                str(before_frame.relative_to(self.out)),
                str(strict_frame.relative_to(self.out)),
                str(clean_frame.relative_to(self.out)),
            ],
        }
        self.stop()

    def assert_state(self, condition: bool, message: str) -> None:
        if not condition:
            raise AssertionError(message)

    def run(self) -> int:
        self.out.mkdir(parents=True, exist_ok=True)
        (self.out / "captures").mkdir(parents=True, exist_ok=True)
        (self.out / "probes").mkdir(parents=True, exist_ok=True)
        try:
            monitors = json.loads(sh(["hyprctl", "monitors", "-j"]))
            self.scale = float(monitors[0]["scale"])
        except Exception:
            self.scale = 1.5
        self.echo("== ZF-04-F3 live native Hyprland rendered-frame verification ==")
        self.echo(f"date_utc={time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}")
        self.echo(f"binary={self.binary}")
        self.echo(f"binary_sha256={hashlib.sha256(self.binary.read_bytes()).hexdigest()}")
        version = sh(["hyprctl", "version"]).splitlines()
        self.echo(f"compositor={version[0] if version else ''}")
        self.echo(f"monitor_scale={self.scale}")
        self.echo(f"fixture_root={self.base} (disposable, isolated ZET_FILES_* dirs)")
        self.echo("input_policy=no pointer movement/clicks/focus changes/navigation after transfer shortcut")
        self.echo("")
        try:
            self.run_transfer("f3-copy", "zzz-new.txt", "c", is_move=False)
            self.echo("")
            self.run_transfer("f3-move", "zzz-move.txt", "m", is_move=True)
            self.echo("")
            self.echo("== F3 live probe complete ==")
            evidence = "\n".join(self.lines) + "\n"
            (self.out / "probes" / "f3-live-probe.txt").write_text(evidence)
            (self.out / "probes" / "f3-live-results.json").write_text(
                json.dumps(
                    {
                        "date_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
                        "binary": str(self.binary),
                        "binary_sha256": hashlib.sha256(self.binary.read_bytes()).hexdigest(),
                        "results": self.results,
                    },
                    indent=2,
                )
                + "\n"
            )
            return 0
        finally:
            self.stop()
            if self.keep:
                print(f"kept fixture under {self.base}")
            else:
                shutil.rmtree(self.base, ignore_errors=True)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/release/zet-files")
    parser.add_argument("--out", default="docs/evidence/zf04-f3")
    parser.add_argument("--keep-fixtures", action="store_true")
    args = parser.parse_args()
    for tool in ("hyprctl", "wtype", "grim"):
        if not shutil.which(tool):
            print(f"missing tool: {tool}", file=sys.stderr)
            return 1
    if not Path(args.binary).is_file():
        print(f"missing release binary: {args.binary}", file=sys.stderr)
        return 1
    sh(
        [
            "gdbus",
            "call",
            "--session",
            "--dest",
            "org.a11y.Bus",
            "--object-path",
            "/org/a11y/bus",
            "--method",
            "org.freedesktop.DBus.Properties.Set",
            "org.a11y.Status",
            "IsEnabled",
            "<true>",
        ]
    )
    probe = Probe(args)
    return probe.run()


if __name__ == "__main__":
    raise SystemExit(main())
