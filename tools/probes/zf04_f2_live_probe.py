#!/usr/bin/env python3
"""ZF-04-F2 live native Hyprland verification probe.

Launches the release binary on the owner's real Hyprland Wayland session with
disposable filesystem fixtures and isolated ZET_FILES_CONFIG_DIR/STATE_DIR/
TRASH_DIR/CACHE_DIR, then uses real AT-SPI actions, wtype keyboard input and
zf-pointer virtual pointer wheel events to verify:

- F2-01: Commander copy/move automatically refreshes both displayed panes
  (active source and inactive destination) without navigation, preserving
  active focus/pane; real filesystem state matches.
- F2-02: ZET Lens wheel direction matches the main explorer, touchpad/pixel
  delta mapping is covered by regression tests, Lens scrolling clamps at
  boundaries, underlying explorer is unchanged while Lens consumes wheel
  events, and modal Navigator isolates wheel scrolling.

Usage:
  python3 tools/probes/zf04_f2_live_probe.py --binary target/release/zet-files \
      --out docs/evidence/zf04-f2
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402


def run(cmd: list[str], env: dict | None = None, check: bool = True, timeout: float = 15.0) -> subprocess.CompletedProcess:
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


def wait_for(predicate, timeout: float, description: str, interval: float = 0.12):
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


def focus_client(client: dict) -> None:
    sh(["hyprctl", "dispatch", "focuswindow", f"address:{client['address']}"])


def atspi_app(pid: int) -> object | None:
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


def commander_panel(app):
    panels = find_nodes(app, "panel", name_contains="ZET Commander")
    return panels[0] if panels else None


def commander_label(app) -> str:
    panel = commander_panel(app)
    return node_name(panel) if panel is not None else ""


def commander_inactive_items(app) -> list[str]:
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


def lens_dialog(app):
    dialogs = find_nodes(app, "dialog", name_contains="ZET Lens")
    return dialogs[0] if dialogs else None


def lens_description(app) -> str:
    dialog = lens_dialog(app)
    return node_desc(dialog) if dialog is not None else ""


def lens_lines(app) -> tuple[int, int, int] | None:
    m = re.search(r"lines (\d+)-(\d+) of (\d+)", lens_description(app))
    if not m:
        return None
    return int(m.group(1)), int(m.group(2)), int(m.group(3))


def click_action(app, role: str, name: str) -> None:
    nodes = find_nodes(app, role, name=name)
    if not nodes:
        raise RuntimeError(f"AT-SPI node role={role!r} name={name!r} not found")
    node = nodes[0]
    if Atspi.Action.get_n_actions(node) < 1:
        raise RuntimeError(f"AT-SPI node {name!r} exposes no action")
    if not Atspi.Action.do_action(node, 0):
        raise RuntimeError(f"AT-SPI action failed for {name!r}")


class Probe:
    def __init__(self, args):
        self.binary = Path(args.binary).resolve()
        self.out = Path(args.out).resolve()
        self.ptr = Path(args.pointer).resolve()
        self.keep = args.keep_fixtures
        self.base = Path(tempfile.mkdtemp(prefix="zet-zf04-f2-live-"))
        self.workspace = self.base / "fixture"
        self.app_dirs = self.base / "app"
        self.proc: subprocess.Popen | None = None
        self.client: dict | None = None
        self.log_path: Path = self.base / "app.log"
        self.lines: list[str] = []
        self.artifacts: list[str] = []
        self.scale = 1.0
        self.system_scroll: dict = {}
        self.results: dict = {}

    def echo(self, text: str = "") -> None:
        print(text, flush=True)
        self.lines.append(text)

    def setup_fixture(self) -> None:
        left = self.workspace / "Left"
        lens = self.workspace / "Lens"
        left.mkdir(parents=True)
        lens.mkdir(parents=True)
        (left / "copy-me.txt").write_text("copy source fixture\n")
        (left / "move-me.txt").write_text("move source fixture\n")
        (left / "keep.txt").write_text("keep source fixture\n")
        (lens / "00-long.txt").write_text(
            "".join(
                f"Line {i:03d}: ZET Lens live scrolling direction verification.\n"
                for i in range(1, 121)
            )
        )
        for i in range(1, 41):
            (lens / f"filler-{i:02d}.txt").write_text(f"filler {i}\n")
        for sub in ("config", "state", "trash", "cache"):
            (self.app_dirs / sub).mkdir(parents=True, exist_ok=True)
        os.chmod(self.app_dirs / "trash", 0o700)

    def monitor_scale(self) -> float:
        try:
            monitors = json.loads(sh(["hyprctl", "monitors", "-j"]))
            return float(monitors[0].get("scale", 1.5))
        except Exception:
            return 1.5

    def app_env(self) -> dict:
        env = os.environ.copy()
        env.update(
            {
                "ZET_FILES_CONFIG_DIR": str(self.app_dirs / "config"),
                "ZET_FILES_STATE_DIR": str(self.app_dirs / "state"),
                "ZET_FILES_TRASH_DIR": str(self.app_dirs / "trash"),
                "ZET_FILES_CACHE_DIR": str(self.app_dirs / "cache"),
            }
        )
        return env

    def launch(self, start: Path, label: str) -> None:
        self.log_path = self.base / f"app-{label}.log"
        log = self.log_path.open("w")
        self.proc = subprocess.Popen(
            [str(self.binary), str(start)],
            env=self.app_env(),
            stdout=log,
            stderr=log,
        )
        pid = self.proc.pid
        self.client = wait_for(lambda: find_client(pid), 15.0, f"Hyprland client for {label}")
        focus_client(self.client)
        wait_for(
            lambda: "first frame presented" in self.log_path.read_text(errors="replace"),
            15.0,
            "first frame presented",
        )
        # Wait for the folder scan to finish.
        wait_for(
            lambda: "items" in self.log_path.read_text(errors="replace")
            and "status:" in self.log_path.read_text(errors="replace"),
            10.0,
            "initial status loaded",
        )
        self.app = wait_atspi_app(pid)
        wait_for(
            lambda: len(active_list_items(self.app)) > 0,
            8.0,
            "active list items exposed",
        )
        focus_client(self.client)
        time.sleep(0.3)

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
            time.sleep(0.5)

    def send_keys(self, *args: str) -> None:
        if self.client is not None:
            focus_client(self.client)
        time.sleep(0.15)
        run(["wtype", "-s", "200", *args], timeout=10)
        time.sleep(0.25)

    def pointer_position(self, rel_x: float, rel_y: float) -> tuple[int, int]:
        assert self.client is not None
        at = self.client["at"]
        size = self.client["size"]
        x = round((at[0] + size[0] * rel_x) * self.scale)
        y = round((at[1] + size[1] * rel_y) * self.scale)
        return x, y

    def move_pointer(self, rel_x: float, rel_y: float) -> tuple[int, int]:
        x, y = self.pointer_position(rel_x, rel_y)
        run([str(self.ptr), "move", str(x), str(y), "sleep", "250"], timeout=10)
        time.sleep(0.25)
        return x, y

    def wheel(self, direction: str, notches: int) -> None:
        # One zf-pointer invocation for the wheel gesture; pointer already
        # positioned over the target surface.
        run(
            [str(self.ptr), "scroll", direction, str(notches), "sleep", "450"],
            timeout=max(15.0, 0.06 * notches + 2.0),
        )
        time.sleep(0.35)

    def snapshot(self, name: str) -> None:
        app = self.app
        lines: list[str] = []
        dump_tree(frame_node(app), lines, 0, 7)
        path = self.out / "probes" / name
        path.write_text("\n".join(lines) + "\n")
        self.artifacts.append(str(path.relative_to(self.out.parent)))

    def record(self, **kwargs) -> None:
        self.results.update(kwargs)

    def run_f2_01(self) -> None:
        self.echo("== F2-01 Commander pane refresh live verification ==")
        self.launch(self.workspace / "Left", "f2-01")
        self.echo(f"launched pid={self.proc.pid} window={self.client['at']} size={self.client['size']}")
        self.snapshot("f2-01-before.txt")
        before_active = active_list_items(self.app)
        self.echo(f"active pane before: {before_active}")
        self.assert_state("copy-me.txt" in before_active and "move-me.txt" in before_active, "fixture entries visible")

        # Enable Commander (left active = Left, inactive = fixture parent).
        self.send_keys("-M", "ctrl", "-k", "backslash", "-m", "ctrl")
        wait_for(lambda: commander_panel(self.app) is not None, 4.0, "Commander panel")
        wait_for(
            lambda: "Left" in commander_inactive_items(self.app),
            4.0,
            "inactive pane scanned parent fixture",
        )
        self.echo(f"commander: {commander_label(self.app)}")
        self.echo(f"inactive pane initial: {commander_inactive_items(self.app)}")
        self.snapshot("f2-01-commander.txt")

        # Copy: select copy-me.txt in active Left, Alt+C.
        click_action(self.app, "list item", "copy-me.txt")
        time.sleep(0.2)
        self.send_keys("-M", "alt", "-k", "c", "-m", "alt")
        wait_for(lambda: (self.workspace / "copy-me.txt").is_file(), 10.0, "copy target on filesystem")
        wait_for(
            lambda: "copy-me.txt" in commander_inactive_items(self.app),
            6.0,
            "inactive pane refreshed with copied file",
        )
        active_after_copy = active_list_items(self.app)
        inactive_after_copy = commander_inactive_items(self.app)
        self.echo(f"after copy: active={active_after_copy} inactive={inactive_after_copy}")
        self.assert_state("copy-me.txt" in active_after_copy, "copy source still displayed in active pane")
        self.assert_state("copy-me.txt" in inactive_after_copy, "copy target automatically displayed in inactive pane")
        self.assert_state(commander_label(self.app) == "ZET Commander — Left pane active", "active pane focus preserved after copy")
        self.snapshot("f2-01-after-copy.txt")

        # Move: select move-me.txt in active Left, Alt+M.
        click_action(self.app, "list item", "move-me.txt")
        time.sleep(0.2)
        self.send_keys("-M", "alt", "-k", "m", "-m", "alt")
        wait_for(lambda: (self.workspace / "move-me.txt").is_file(), 10.0, "move target on filesystem")
        wait_for(lambda: not (self.workspace / "Left" / "move-me.txt").exists(), 5.0, "move source removed")
        wait_for(
            lambda: "move-me.txt" not in active_list_items(self.app)
            and "move-me.txt" in commander_inactive_items(self.app),
            6.0,
            "both panes refreshed after move without navigation",
        )
        active_after_move = active_list_items(self.app)
        inactive_after_move = commander_inactive_items(self.app)
        self.echo(f"after move: active={active_after_move} inactive={inactive_after_move}")
        self.assert_state("move-me.txt" not in active_after_move, "moved source removed from active pane")
        self.assert_state("move-me.txt" in inactive_after_move, "moved target automatically displayed in inactive pane")
        self.assert_state("keep.txt" in active_after_move, "unaffected item still displayed")
        self.assert_state(commander_label(self.app) == "ZET Commander — Left pane active", "active pane focus preserved after move")
        self.snapshot("f2-01-after-move.txt")
        self.record(
            f2_01={
                "before_active": before_active,
                "after_copy_active": active_after_copy,
                "after_copy_inactive": inactive_after_copy,
                "after_move_active": active_after_move,
                "after_move_inactive": inactive_after_move,
                "copy_target_exists": (self.workspace / "copy-me.txt").is_file(),
                "move_target_exists": (self.workspace / "move-me.txt").is_file(),
                "move_source_exists": (self.workspace / "Left" / "move-me.txt").exists(),
                "commander_label_after_move": commander_label(self.app),
            }
        )
        self.stop()

    def assert_state(self, condition: bool, message: str) -> None:
        if not condition:
            raise AssertionError(message)

    def run_f2_02(self) -> None:
        self.echo("")
        self.echo("== F2-02 ZET Lens scrolling live verification ==")
        self.launch(self.workspace / "Lens", "f2-02")
        self.echo(f"launched pid={self.proc.pid} window={self.client['at']} size={self.client['size']} scale={self.scale}")
        click_action(self.app, "list item", "00-long.txt")
        time.sleep(0.25)
        self.send_keys("-k", "space")
        wait_for(lambda: lens_dialog(self.app) is not None, 5.0, "Lens dialog")
        wait_for(lambda: lens_lines(self.app) is not None, 6.0, "Lens line range in accessibility description")
        start0, end0, total = lens_lines(self.app)
        explorer0 = active_list_items(self.app)
        self.echo(f"Lens open: lines {start0}-{end0} of {total}; explorer visible={explorer0}")
        self.echo(f"Lens description: {lens_description(self.app)}")
        self.assert_state(start0 == 1 and end0 == 19 and total == 120, "initial Lens line range")

        # Wheel down over main explorer: visible rows advance. This is the
        # reference direction for the same wheel input.
        self.move_pointer(0.12, 0.55)
        self.wheel("down", 1)
        explorer_down = active_list_items(self.app)
        lens_after_explorer_scroll = lens_lines(self.app)
        self.echo(f"wheel down over explorer: explorer visible={explorer_down}; Lens lines={lens_after_explorer_scroll}")
        self.assert_state(explorer_down != explorer0, "explorer wheel-down scrolls explorer list")
        self.assert_state(lens_after_explorer_scroll == (start0, end0, total), "Lens not scrolled when wheel is over explorer")
        self.snapshot("f2-02-explorer-down.txt")

        # Wheel down over Lens: preview lines advance in the same direction;
        # underlying explorer list remains exactly unchanged.
        self.move_pointer(0.62, 0.55)
        self.wheel("down", 1)
        start_down, end_down, total_down = lens_lines(self.app)
        explorer_after_lens = active_list_items(self.app)
        self.echo(f"wheel down over Lens: Lens lines={start_down}-{end_down} of {total_down}; explorer visible={explorer_after_lens}")
        self.assert_state(start_down > start0, "wheel down scrolls Lens content down (increases line offset)")
        self.assert_state(explorer_after_lens == explorer_down, "explorer does not scroll while Lens consumes wheel")
        self.snapshot("f2-02-lens-down.txt")

        # Wheel up over Lens: lines move back toward the top.
        self.wheel("up", 1)
        start_up, end_up, _ = lens_lines(self.app)
        explorer_after_up = active_list_items(self.app)
        self.echo(f"wheel up over Lens: Lens lines={start_up}-{end_up}; explorer visible={explorer_after_up}")
        self.assert_state(start_up < start_down, "wheel up scrolls Lens content back up")
        self.assert_state(explorer_after_up == explorer_down, "explorer stays unchanged on Lens wheel-up")

        # Boundaries: clamp at top and bottom, no unbounded offset.
        self.wheel("up", 30)
        top_lines = lens_lines(self.app)
        self.echo(f"Lens scroll up past boundary: lines={top_lines}")
        self.assert_state(top_lines[0] == 1, "Lens clamps at top boundary")
        self.wheel("up", 2)
        self.assert_state(lens_lines(self.app) == top_lines, "Lens stays clamped at top boundary")
        self.wheel("down", 80)
        bottom_lines = lens_lines(self.app)
        self.echo(f"Lens scroll down past boundary: lines={bottom_lines}")
        self.assert_state(bottom_lines[2] == 120 and bottom_lines[1] == 120, "Lens clamps at bottom boundary")
        self.assert_state(bottom_lines[0] + (bottom_lines[1] - bottom_lines[0]) == 120, "last visible line is final line")
        self.wheel("down", 2)
        self.assert_state(lens_lines(self.app) == bottom_lines, "Lens stays clamped at bottom boundary")
        self.snapshot("f2-02-lens-bounds.txt")

        # Modal input isolation: Navigator open while Lens is open consumes
        # wheel input; neither Lens nor explorer scrolls.
        explorer_before_modal = active_list_items(self.app)
        lens_before_modal = lens_lines(self.app)
        self.send_keys("-M", "ctrl", "-k", "p", "-m", "ctrl")
        wait_for(lambda: find_nodes(self.app, "dialog", name="Instant Navigator"), 4.0, "Navigator dialog")
        self.move_pointer(0.50, 0.50)
        self.wheel("down", 2)
        after_modal_explorer = active_list_items(self.app)
        after_modal_lens = lens_lines(self.app)
        self.echo(
            f"modal Navigator open + wheel: explorer={after_modal_explorer} (before={explorer_before_modal}); "
            f"Lens={after_modal_lens} (before={lens_before_modal})"
        )
        self.assert_state(after_modal_explorer == explorer_before_modal, "modal isolates explorer wheel scrolling")
        self.assert_state(after_modal_lens == lens_before_modal, "modal isolates Lens wheel scrolling")
        self.snapshot("f2-02-modal-isolation.txt")
        self.send_keys("-k", "Escape")
        time.sleep(0.3)

        self.echo(f"system scroll preferences: {self.system_scroll}")
        self.echo(
            "direction check: wheel down moves explorer row forward and Lens line offset forward; "
            "both share the same normalized wheel_scroll_units mapping, so compositor/system "
            "natural-scroll sign preferences apply identically to both."
        )
        self.record(
            f2_02={
                "lens_initial": [start0, end0, total],
                "explorer_initial_first": explorer0[0] if explorer0 else None,
                "explorer_after_wheel_down_first": explorer_down[0] if explorer_down else None,
                "lens_after_wheel_down": [start_down, end_down, total_down],
                "lens_after_wheel_up": [start_up, end_up],
                "lens_top_boundary": list(top_lines),
                "lens_bottom_boundary": list(bottom_lines),
                "explorer_unchanged_while_lens_consumes": explorer_after_lens == explorer_down,
                "modal_navigator_wheel_isolated": (
                    after_modal_explorer == explorer_before_modal
                    and after_modal_lens == lens_before_modal
                ),
                "system_scroll_preferences": self.system_scroll,
            }
        )
        self.stop()

    def run(self) -> int:
        self.out.mkdir(parents=True, exist_ok=True)
        (self.out / "probes").mkdir(parents=True, exist_ok=True)
        self.scale = self.monitor_scale()
        self.system_scroll = {
            "input:natural_scroll": sh(["hyprctl", "getoption", "input:natural_scroll"]).replace("\n", " | "),
            "input:touchpad:natural_scroll": sh(["hyprctl", "getoption", "input:touchpad:natural_scroll"]).replace("\n", " | "),
            "input:scroll_factor": sh(["hyprctl", "getoption", "input:scroll_factor"]).replace("\n", " | "),
            "input:touchpad:scroll_factor": sh(["hyprctl", "getoption", "input:touchpad:scroll_factor"]).replace("\n", " | "),
        }
        self.setup_fixture()
        try:
            self.echo("== ZF-04-F2 live native Hyprland verification ==")
            self.echo(f"date_utc={time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}")
            self.echo(f"binary={self.binary}")
            self.echo(f"binary_sha256={hashlib.sha256(self.binary.read_bytes()).hexdigest()}")
            self.echo(f"compositor={sh(['hyprctl', 'version']).splitlines()[0] if sh(['hyprctl', 'version']) else ''}")
            self.echo(f"monitor_scale={self.scale}")
            self.echo(f"fixture={self.workspace} (disposable)")
            self.echo(f"isolation=ZET_FILES_CONFIG_DIR/STATE_DIR/TRASH_DIR/CACHE_DIR under {self.app_dirs}")
            self.echo(f"system_scroll={self.system_scroll}")
            self.echo("")
            self.run_f2_01()
            self.run_f2_02()
            self.echo("")
            self.echo("== F2 live probe complete ==")
            evidence = "\n".join(self.lines) + "\n"
            (self.out / "probes" / "f2-live-probe.txt").write_text(evidence)
            (self.out / "probes" / "f2-live-results.json").write_text(
                json.dumps(
                    {
                        "date_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
                        "binary_sha256": hashlib.sha256(self.binary.read_bytes()).hexdigest(),
                        "fixture": str(self.workspace),
                        "system_scroll": self.system_scroll,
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
    parser.add_argument("--out", default="docs/evidence/zf04-f2")
    parser.add_argument(
        "--pointer",
        default="tools/zf-pointer/target/release/zf-pointer",
    )
    parser.add_argument("--keep-fixtures", action="store_true")
    args = parser.parse_args()
    for tool in ("hyprctl", "wtype"):
        if not shutil.which(tool):
            print(f"missing tool: {tool}", file=sys.stderr)
            return 1
    if not Path(args.pointer).is_file():
        print(f"missing zf-pointer binary: {args.pointer}", file=sys.stderr)
        return 1
    if not Path(args.binary).is_file():
        print(f"missing release binary: {args.binary}", file=sys.stderr)
        return 1
    # Enable AT-SPI runtime property for the current session (not persisted).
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
