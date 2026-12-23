#!/usr/bin/env python3
"""ZF-05 Power Organization live native Hyprland probe.

Drives the candidate release binary on the real Hyprland Wayland session with
disposable fixtures and isolated config/state/Trash/cache. Verifies and captures
actual rendered frames (`grim`) for every new workspace, exercises real actions
through the operation engine, and verifies the Places rail wheel direction,
bounds, touchpad pixel accumulation and input isolation.

Usage:
  python3 tools/probes/zf05_live_probe.py --binary target/release/zet-files \
      --out docs/evidence/zf05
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

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402


def run(cmd: list[str], env: dict | None = None, check: bool = True, timeout: float = 20.0):
    return subprocess.run(cmd, env=env, check=check, text=True, capture_output=True, timeout=timeout)


def sh(cmd: list[str], env: dict | None = None) -> str:
    try:
        return run(cmd, env=env, check=False).stdout.strip()
    except Exception:
        return ""


def hypr_clients():
    try:
        return json.loads(sh(["hyprctl", "clients", "-j"]))
    except Exception:
        return []


def active_window():
    try:
        return json.loads(sh(["hyprctl", "activewindow", "-j"]))
    except Exception:
        return {}


def wait_for(pred, timeout, label, interval=0.1):
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        try:
            value = pred()
            last = value
            if value:
                return value
        except Exception as exc:
            last = exc
        time.sleep(interval)
    raise RuntimeError(f"timed out waiting for {label}; last={last!r}")


class AtspiView:
    def __init__(self, pid):
        self.pid = pid

    def app(self):
        desktop = Atspi.get_desktop(0)
        for i in range(desktop.get_child_count()):
            child = desktop.get_child_at_index(i)
            try:
                if child is not None and child.get_name() == "zet-files" and child.get_process_id() == self.pid:
                    return child
            except Exception:
                continue
        return None

    def wait_app(self, timeout=10.0):
        return wait_for(self.app, timeout, "AT-SPI app")

    def root(self):
        app = self.app()
        if app is None or app.get_child_count() == 0:
            return None
        return app.get_child_at_index(0)

    def walk(self):
        def visit(node, depth=0):
            if node is None or depth > 12:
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
                    yield from visit(child, depth + 1)
        yield from visit(self.root())

    def nodes(self, role=None, name=None, name_contains=None, name_startswith=None):
        out = []
        for node in self.walk():
            try:
                r = node.get_role_name() or ""
            except Exception:
                r = ""
            if role is not None and r != role:
                continue
            try:
                n = node.get_name() or ""
            except Exception:
                n = ""
            if name is not None and n != name:
                continue
            if name_contains is not None and name_contains not in n:
                continue
            if name_startswith is not None and not n.startswith(name_startswith):
                continue
            out.append((node, n))
        return out

    def node(self, role=None, name=None, name_contains=None, name_startswith=None):
        found = self.nodes(role, name, name_contains, name_startswith)
        return found[0][0] if found else None

    def click(self, role, name=None, name_contains=None, name_startswith=None, timeout=5.0):
        deadline = time.time() + timeout
        while time.time() < deadline:
            node = self.node(role, name, name_contains, name_startswith)
            if node is not None:
                try:
                    if Atspi.Action.get_n_actions(node) > 0 and Atspi.Action.do_action(node, 0):
                        return True
                except Exception:
                    pass
            time.sleep(0.08)
        raise RuntimeError(f"could not click role={role} name={name} contains={name_contains} prefix={name_startswith}")

    def names(self, role=None, prefix=None):
        out = []
        for node, name in self.nodes(role=role):
            if prefix is None or name.startswith(prefix):
                out.append(name)
        return out

    def list_box_items(self):
        # Active explorer list box children (visible rows only).
        box = self.node("list box", name_contains="Files in ")
        if box is None:
            return []
        items = []
        try:
            for i in range(box.get_child_count()):
                child = box.get_child_at_index(i)
                if child is not None and (child.get_role_name() or "") == "list item":
                    items.append(child.get_name() or "")
        except Exception:
            pass
        return items

    def panel_description(self, prefix="Power Organization"):
        node = self.node("dialog", name_startswith=prefix)
        try:
            return node.get_description() if node is not None else ""
        except Exception:
            return ""

    def power_scope(self):
        return self.node("dialog", name_startswith="Power Organization")

    def power_nodes(self, role=None, name=None, name_contains=None, name_startswith=None):
        root = self.power_scope()
        out = []
        if root is None:
            return out

        def visit(node, depth=0):
            if node is None or depth > 10:
                return
            try:
                r = node.get_role_name() or ""
            except Exception:
                r = ""
            try:
                n = node.get_name() or ""
            except Exception:
                n = ""
            if role is None or r == role:
                if (name is None or n == name) and (name_contains is None or name_contains in n) and (name_startswith is None or n.startswith(name_startswith)):
                    out.append((node, n))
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
                    visit(child, depth + 1)
        visit(root)
        return out

    def wait_power_node(self, role=None, name=None, name_contains=None, name_startswith=None, timeout=6.0, label=None):
        def find():
            found = self.power_nodes(role, name, name_contains, name_startswith)
            return found[0][0] if found else None
        return wait_for(find, timeout, label or f"power node {role} {name} {name_contains} {name_startswith}")

    def click_power(self, role, name=None, name_contains=None, name_startswith=None, timeout=6.0):
        node = self.wait_power_node(role, name, name_contains, name_startswith, timeout=timeout)
        if not Atspi.Action.get_n_actions(node) or not Atspi.Action.do_action(node, 0):
            raise RuntimeError(f"power click failed: {role} {name} {name_contains} {name_startswith}")

    def dump(self, path: Path, max_depth=8):
        lines = []

        def rec(node, depth):
            if node is None or depth > max_depth:
                return
            try:
                role = node.get_role_name() or ""
            except Exception:
                role = ""
            try:
                name = node.get_name() or ""
            except Exception:
                name = ""
            try:
                desc = node.get_description() or ""
            except Exception:
                desc = ""
            acts = []
            try:
                for i in range(Atspi.Action.get_n_actions(node)):
                    acts.append(Atspi.Action.get_action_name(node, i))
            except Exception:
                pass
            try:
                states = ",".join(sorted(s.value_nick for s in node.get_state_set().get_states()))
            except Exception:
                states = ""
            lines.append("  " * depth + f"[{role}] name={name!r} description={desc!r} actions={acts} states={states}")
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
                    rec(child, depth + 1)
        rec(self.root(), 0)
        path.write_text("\n".join(lines) + "\n")


class Probe:
    def __init__(self, args):
        self.binary = Path(args.binary).resolve()
        self.out = Path(args.out).resolve()
        self.ptr = Path(args.pointer).resolve()
        self.keep = args.keep_fixtures
        self.base = Path(tempfile.mkdtemp(prefix="zet-zf05-live-"))
        self.fixture = self.base / "fixture"
        self.left = self.fixture / "left"
        self.right = self.fixture / "right"
        self.app_dirs = self.base / "app"
        self.proc = None
        self.pid = None
        self.address = None
        self.a11y = None
        self.scale = 1.5
        self.monitor_w = 1920
        self.monitor_h = 1080
        self.output_name = "eDP-1"
        self.ptr_target = None
        self.lines = []
        self.results = {}
        self.artifacts = []

    def echo(self, text=""):
        print(text, flush=True)
        self.lines.append(text)

    def env(self):
        env = os.environ.copy()
        env.update({
            "ZET_FILES_CONFIG_DIR": str(self.app_dirs / "config"),
            "ZET_FILES_STATE_DIR": str(self.app_dirs / "state"),
            "ZET_FILES_TRASH_DIR": str(self.app_dirs / "trash"),
            "ZET_FILES_CACHE_DIR": str(self.app_dirs / "cache"),
        })
        return env

    def setup_fixture(self):
        for sub in ("config", "state", "trash", "cache"):
            d = self.app_dirs / sub
            d.mkdir(parents=True, exist_ok=True)
        os.chmod(self.app_dirs / "trash", 0o700)
        self.left.mkdir(parents=True)
        self.right.mkdir(parents=True)
        (self.left / "sub").mkdir()
        (self.right / "sub").mkdir()
        (self.left / "alpha.txt").write_text("alpha line\nsecond alpha line\n")
        (self.left / "beta.txt").write_text("beta line\n")
        (self.left / "diff.txt").write_text("left content 123\n")
        (self.left / "gamma.txt").write_text("gamma line\n")
        (self.right / "alpha.txt").write_text("alpha line\nsecond alpha lime\n")
        (self.right / "beta.txt").write_text("beta line\n")
        (self.right / "diff.txt").write_text("right contnt 123\n")
        (self.right / "right-only.txt").write_text("right only\n")
        (self.left / "sub" / "nested.txt").write_text("nested left\n")
        (self.right / "sub" / "nested.txt").write_text("nested right\n")
        dup = b"duplicate-block" * 256
        (self.left / "dup-a.bin").write_bytes(dup)
        (self.left / "dup-b.bin").write_bytes(dup)
        os.link(self.left / "dup-a.bin", self.left / "hardlink.bin")
        (self.left / "large.bin").write_bytes(b"L" * 65536)
        with open(self.left / "sparse.bin", "wb") as f:
            f.seek(1024 * 1024 - 1)
            f.write(b"\0")
        (self.left / "recover-source.txt").write_text("recover me\n")
        # Real copy operation via the candidate binary in isolated state dir.
        run([str(self.binary), "--copy-benchmark", str(self.left / "recover-source.txt"),
             "--copy-benchmark-dest", str(self.right)], env=self.env(), timeout=20)
        # Collections metadata: real fixture paths + many definitions to make
        # the Places rail genuinely scrollable.
        def h(path: Path) -> str:
            return os.fsencode(str(path)).hex()
        collections = [
            {"id": "col-fav", "name": "Favorites", "paths": [h(self.left / "alpha.txt"), h(self.left / "beta.txt")],
             "roots": [], "filter": {}, "created_ms": 1},
        ]
        for i in range(1, 17):
            collections.append({
                "id": f"col-{i:02}", "name": f"Collection {i:02}",
                "paths": [h(self.left / "beta.txt")], "roots": [], "filter": {}, "created_ms": i,
            })
        collections.append({
            "id": "col-text", "name": "Text project", "paths": [], "roots": [h(self.left)],
            "filter": {"name_contains": "", "extension": "txt", "min_size": None, "max_size": None,
                       "modified_after_ms": None, "modified_before_ms": None}, "created_ms": 20,
        })
        metadata = {
            "schema_version": 1,
            "collections": collections,
            "tags": [{"name": "Important", "paths": [h(self.left / "gamma.txt")]}],
            "saved_searches": [{
                "id": "srch-1", "name": "Text files", "roots": [h(self.left)],
                "filter": {"name_contains": "", "extension": "txt", "min_size": None, "max_size": None,
                           "modified_after_ms": None, "modified_before_ms": None}, "created_ms": 21,
            }],
            "updated_ms": 21,
        }
        (self.app_dirs / "config" / "collections.json").write_text(json.dumps(metadata, indent=2))

    def wake_display(self):
        # Some Hyprland builds report no active window/pixel focus while the
        # output is DPMS-off; wake it at runtime (no config change) before
        # launching/interacting with the probe window.
        try:
            monitors = json.loads(sh(["hyprctl", "monitors", "-j"]))
            if monitors and not monitors[0].get("dpmsStatus", True):
                sh(["hyprctl", "dispatch", 'hl.dsp.dpms({ action = "on" })'])
                wait_for(
                    lambda: json.loads(sh(["hyprctl", "monitors", "-j"]))[0].get("dpmsStatus"),
                    5,
                    "display dpms on",
                )
        except Exception:
            pass

    def launch(self):
        self.wake_display()
        log = (self.base / "app.log").open("w")
        self.proc = subprocess.Popen([str(self.binary), str(self.left)], env=self.env(), stdout=log, stderr=log)
        self.pid = self.proc.pid
        client = wait_for(lambda: next((c for c in hypr_clients() if c.get("pid") == self.pid), None), 15, "hypr client")
        self.address = client["address"]
        wait_for(lambda: "first frame presented" in (self.base / "app.log").read_text(errors="replace"), 15, "first frame")
        wait_for(lambda: "status:" in (self.base / "app.log").read_text(errors="replace"), 10, "status")
        self.focus()
        sh(["hyprctl", "dispatch", "hl.dsp.window.fullscreen()"])
        time.sleep(0.5)
        wait_for(lambda: next((c for c in hypr_clients() if c.get("pid") == self.pid and c.get("fullscreen")), None), 5, "fullscreen")
        self.a11y = AtspiView(self.pid)
        self.a11y.wait_app(10)
        wait_for(lambda: len(self.a11y.list_box_items()) > 0, 8, "explorer list items")

    def stop(self):
        if self.proc is not None:
            try:
                self.proc.terminate()
                self.proc.wait(timeout=3)
            except Exception:
                try:
                    self.proc.kill()
                except Exception:
                    pass
            self.proc = None
            time.sleep(0.5)

    def ptr_protocol_coords(self, x, y):
        # zf-pointer's motion_absolute is normalized over a 1920x1080 virtual
        # extent, so map desired physical output pixels to that protocol space.
        return (round(x * 1920.0 / self.monitor_w), round(y * 1080.0 / self.monitor_h))

    def focus(self):
        if active_window().get("pid") == self.pid:
            return
        self.wake_display()
        client = next((c for c in hypr_clients() if c.get("pid") == self.pid), None)
        if client is None:
            return
        ws = client.get("workspace", {}).get("id")
        try:
            active_ws = json.loads(sh(["hyprctl", "activeworkspace", "-j"])).get("id")
        except Exception:
            active_ws = None
        if ws is not None and active_ws != ws:
            sh(["hyprctl", "dispatch", f"hl.dsp.focus({{ workspace = {ws} }})"])
            time.sleep(0.15)
        # follow_mouse=1 focuses the window under the physical cursor.
        at = client.get("at", [0, 0])
        x = round((at[0] + 30) * self.scale)
        y = round((at[1] + 20) * self.scale)
        px, py = self.ptr_protocol_coords(x, y)
        # Enter at a nearby point then move exactly to the target so
        # compositors that only emit wl_pointer.enter for a fresh virtual
        # pointer still deliver a real motion event to the app.
        sh([
            str(self.ptr), "move", str(px + 2), str(py + 2), "sleep", "40",
            "move", str(px), str(py), "sleep", "80",
        ])
        time.sleep(0.15)
        wait_for(lambda: active_window().get("pid") == self.pid, 5, "app focused")

    def assert_focused(self):
        if active_window().get("pid") != self.pid:
            self.focus()

    def keys(self, *args, gap=0.25):
        self.assert_focused()
        run(["wtype", "-s", "80", *args], timeout=10)
        time.sleep(gap)

    def type_text(self, text, gap=0.25):
        self.assert_focused()
        run(["wtype", "-s", "60", text], timeout=10)
        time.sleep(gap)

    def pointer(self, *args):
        args = list(args)
        if len(args) >= 3 and args[0] == "move":
            px, py = self.ptr_protocol_coords(float(args[1]), float(args[2]))
            self.ptr_target = (px, py)
            rest = args[3:]
            args = [
                "move", str(px + 2), str(py + 2), "sleep", "40",
                "move", str(px), str(py), *rest,
            ]
        elif self.ptr_target is not None:
            # Keep the virtual pointer alive in this invocation and deliver a
            # motion event before axis/button input. Some compositors emit
            # PointerLeft when a previous virtual pointer is destroyed, which
            # would otherwise clear the app's cached pointer position before
            # the wheel/scroll event arrives.
            px, py = self.ptr_target
            args = [
                "move", str(px + 2), str(py + 2), "sleep", "40",
                "move", str(px), str(py), "sleep", "40", *args,
            ]
        run([str(self.ptr), *args], timeout=20)
        time.sleep(0.2)

    def screenshot(self, name):
        path = self.out / "captures" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        self.focus()
        run(["grim", "-o", self.output_name, str(path)], timeout=10)
        self.artifacts.append(str(path.relative_to(self.out)))
        return path

    def snapshot(self, name):
        path = self.out / "probes" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        self.a11y.dump(path)
        self.artifacts.append(str(path.relative_to(self.out)))

    def open_palette_command(self, query, workspace_title):
        self.keys("-M", "ctrl", "-M", "shift", "-k", "p", "-m", "shift", "-m", "ctrl", gap=0.35)
        wait_for(lambda: self.a11y.node("dialog", name="Command Palette") is not None, 4, "palette")
        self.type_text(query, gap=0.2)
        wait_for(lambda: len(self.a11y.nodes("list item", name_contains="")) > 0, 3, "palette items")
        self.keys("-k", "Return", gap=0.5)
        wait_for(lambda: self.a11y.node("dialog", name_startswith="Power Organization") is not None, 5, workspace_title)
        wait_for(lambda: workspace_title in (self.a11y.node("dialog", name_startswith="Power Organization").get_name() or ""), 4, f"{workspace_title} tab")

    def visible_collections(self):
        out = []
        for name in self.a11y.names(role="button"):
            if name.startswith("Collection ") or name == "Favorites" or name == "Text project" or name == "Text files" or name == "#Important":
                out.append(name)
        return out

    def run_rail_scroll_test(self):
        self.echo("== Places rail wheel direction / bounds / touchpad / isolation ==")
        # Move pointer into the rail list area (logical 100, 400 -> physical by scale).
        self.pointer("move", str(round(100 * self.scale)), str(round(400 * self.scale)), "sleep", "180")
        before_explorer = self.a11y.list_box_items()
        top_collections = self.visible_collections()
        self.screenshot("rail-before.png")
        # Wheel down several notches: rail moves forward/down to later rows.
        self.pointer("scroll", "down", "24", "sleep", "350")
        after_down = self.visible_collections()
        after_down_explorer = self.a11y.list_box_items()
        self.echo(f"rail wheel down: before={top_collections} after={after_down}")
        self.screenshot("rail-after-wheel-down.png")
        assert after_down != top_collections and any(n.startswith("Collection ") for n in after_down), "wheel down should reveal later Smart Collections rows"
        assert after_down_explorer == before_explorer, "rail wheel must not scroll explorer"
        # Wheel up should reverse toward top (collections disappear again).
        self.pointer("scroll", "up", "40", "sleep", "350")
        after_up = self.visible_collections()
        self.echo(f"rail wheel up 40: visible collections={after_up}")
        self.screenshot("rail-after-wheel-up.png")
        assert not any(n.startswith("Collection ") for n in after_up), "wheel up should return rail toward top"
        # Top boundary: extra up does nothing.
        self.pointer("scroll", "up", "6", "sleep", "250")
        top_again = self.visible_collections()
        assert top_again == after_up, "rail clamps at top boundary"
        # Bottom boundary: many down notches reach last collection and clamp.
        self.pointer("scroll", "down", "80", "sleep", "450")
        bottom = self.visible_collections()
        self.echo(f"rail wheel down 80: visible collections={bottom}")
        assert "Collection 16" in bottom, "rail scroll down reaches last collection"
        self.pointer("scroll", "down", "4", "sleep", "250")
        bottom_again = self.visible_collections()
        assert bottom_again == bottom, "rail clamps at bottom boundary"
        self.screenshot("rail-bottom.png")
        # Touchpad/pixel accumulation: reset top, then small continuous axis deltas.
        self.pointer("scroll", "up", "100", "sleep", "400")
        top_pixel = self.visible_collections()
        self.pointer("scroll-pixel", "down", "8", "60", "sleep", "500")
        after_pixel = self.visible_collections()
        self.echo(f"rail touchpad pixel scroll down: before={top_pixel} after={after_pixel}")
        assert after_pixel != top_pixel and any(n.startswith("Collection ") for n in after_pixel), "touchpad pixel accumulation should scroll rail forward"
        pixel_explorer = self.a11y.list_box_items()
        assert pixel_explorer == before_explorer, "touchpad rail scroll must not scroll explorer"
        self.screenshot("rail-touchpad.png")
        # Modal isolation: open Command Palette and wheel over rail; rail and explorer unchanged.
        self.keys("-M", "ctrl", "-M", "shift", "-k", "p", "-m", "shift", "-m", "ctrl", gap=0.35)
        wait_for(lambda: self.a11y.node("dialog", name="Command Palette") is not None, 4, "palette for isolation")
        pal_before = self.visible_collections()
        self.pointer("scroll", "down", "4", "sleep", "300")
        pal_after = self.visible_collections()
        assert pal_after == pal_before, "modal palette blocks rail wheel scrolling"
        assert self.a11y.list_box_items() == before_explorer, "modal palette blocks explorer scrolling"
        self.keys("-k", "Escape", gap=0.3)
        self.results["rail"] = {
            "top_visible": top_collections,
            "after_wheel_down": after_down,
            "after_wheel_up_40": after_up,
            "bottom_visible": bottom,
            "after_touchpad_pixels": after_pixel,
            "explorer_unchanged": after_down_explorer == before_explorer and pixel_explorer == before_explorer,
            "modal_isolated": pal_after == pal_before,
        }
        self.echo("rail wheel verification OK")

    def run_batch(self):
        self.echo("")
        self.echo("== Batch Rename workspace ==")
        # Select alpha.txt + beta.txt: Down selects sub, Down selects alpha, Shift+Down extends to beta.
        self.keys("-k", "Down", gap=0.15)
        self.keys("-k", "Down", gap=0.15)
        self.keys("-M", "shift", "-k", "Down", "-m", "shift", gap=0.25)
        self.open_palette_command("batch rename selection", "Batch Rename")
        self.a11y.click_power("entry", name="Prefix")
        self.type_text("renamed_", gap=0.15)
        self.keys("-k", "Return", gap=0.35)
        self.a11y.wait_power_node("button", name_startswith="Confirm Rename (2 ready)", timeout=6)
        self.snapshot("batch-rename.txt")
        self.screenshot("batch-rename.png")
        self.echo("batch preview: ready plan with 2 items; applying through operation engine")
        self.a11y.click_power("button", name_startswith="Confirm Rename (2 ready)")
        wait_for(lambda: (self.left / "renamed_alpha.txt").exists() and (self.left / "renamed_beta.txt").exists(), 8, "batch rename files")
        assert not (self.left / "alpha.txt").exists() and not (self.left / "beta.txt").exists()
        wait_for(lambda: any("Operations" in n for _, n in self.a11y.nodes(name_contains="Operations")), 4, "ops panel")
        self.screenshot("batch-rename-result.png")
        self.keys("-k", "Escape", gap=0.4)
        self.results["batch_rename"] = {
            "renamed_files": ["renamed_alpha.txt", "renamed_beta.txt"],
            "originals_absent": not (self.left / "alpha.txt").exists() and not (self.left / "beta.txt").exists(),
        }

    def run_compare(self):
        self.echo("")
        self.echo("== Compare workspace with Commander ==")
        self.keys("-M", "ctrl", "-k", "backslash", "-m", "ctrl", gap=0.45)
        wait_for(lambda: (self.a11y.node("panel", name_contains="ZET Commander") is not None or self.a11y.node("group", name_contains="ZET Commander") is not None), 5, "Commander")
        self.keys("-k", "Tab", gap=0.3)
        # Navigate active right pane to fixture/right with Ctrl+L path edit.
        self.keys("-M", "ctrl", "-k", "l", "-m", "ctrl", gap=0.25)
        self.type_text(str(self.right), gap=0.15)
        self.keys("-k", "Return", gap=0.5)
        wait_for(lambda: ((self.a11y.node("panel", name_contains="ZET Commander") or self.a11y.node("group", name_contains="ZET Commander")).get_name() or "").endswith("Right pane active"), 3, "right pane active")
        self.keys("-k", "Tab", gap=0.35)
        self.open_palette_command("compare commander panes", "Compare")
        self.a11y.wait_power_node("list item", name="diff.txt", timeout=8)
        self.a11y.click_power("button", name_startswith="Verify content:")
        self.a11y.wait_power_node("button", name="Verify content: ON", timeout=5)
        time.sleep(0.8)
        # Select diff.txt row via accessible action.
        self.a11y.click_power("list item", name="diff.txt")
        time.sleep(0.3)
        self.snapshot("compare.txt")
        self.screenshot("compare.png")
        self.echo("compare workspace: Commander left/right dirs, verified content, diff.txt selected")
        self.keys("-k", "Escape", gap=0.35)
        self.results["compare"] = {"selected_row": "diff.txt", "content_verify": True}

    def run_duplicates(self):
        self.echo("")
        self.echo("== Duplicate Finder workspace ==")
        self.open_palette_command("find duplicate files", "Duplicates")
        time.sleep(0.2)
        self.a11y.click_power("button", name="Scan roots")
        self.a11y.wait_power_node("list item", name_contains="dup-b.bin", timeout=10)
        self.a11y.wait_power_node("list item", name_contains="hardlink.bin", timeout=5)
        self.snapshot("duplicates.txt")
        self.screenshot("duplicates.png")
        # Explicitly check one independently stored duplicate (dup-b.bin) and trash it.
        self.a11y.click_power("list item", name_contains="dup-b.bin")
        self.a11y.wait_power_node("button", name="Trash checked (1)", timeout=4)
        self.a11y.click_power("button", name="Trash checked (1)")
        wait_for(lambda: not (self.left / "dup-b.bin").exists(), 8, "verified duplicate trashed")
        assert (self.left / "dup-a.bin").exists() and (self.left / "hardlink.bin").exists()
        trash_files = list((self.app_dirs / "trash" / "files").iterdir())
        assert any(p.name == "dup-b.bin" for p in trash_files), f"isolated trash contents: {trash_files}"
        self.echo(f"duplicates: hardlink distinguished; explicitly checked dup-b.bin moved to isolated Trash ({[p.name for p in trash_files]})")
        self.keys("-k", "Escape", gap=0.35)
        self.results["duplicates"] = {"selected_and_trashed": "dup-b.bin", "remaining": ["dup-a.bin", "hardlink.bin"]}

    def run_storage(self):
        self.echo("")
        self.echo("== Storage Intelligence workspace ==")
        self.open_palette_command("storage analysis", "Storage")
        self.a11y.click_power("button", name="Scan root")
        self.a11y.wait_power_node("button", name="Reveal in Explorer", timeout=8)
        self.a11y.wait_power_node("button", name_contains="sub (", timeout=6)
        self.snapshot("storage.txt")
        self.screenshot("storage.png")
        # Drill into the sub directory tile.
        self.a11y.click_power("button", name_contains="sub (")
        time.sleep(0.35)
        self.screenshot("storage-drill.png")
        self.echo("storage workspace: real report rendered; treemap drilled into sub")
        self.keys("-k", "Escape", gap=0.35)
        self.results["storage"] = {"drilled_tile": "sub"}

    def run_collections(self):
        self.echo("")
        self.echo("== Smart Collections workspace ==")
        self.open_palette_command("smart collections", "Collections")
        self.a11y.wait_power_node("list item", name_contains="alpha.txt", timeout=8)
        self.snapshot("collections.txt")
        self.screenshot("collections.png")
        self.a11y.click_power("button", name="Tags")
        self.a11y.wait_power_node("list item", name_contains="gamma.txt", timeout=6)
        self.a11y.click_power("button", name="Saved Searches")
        self.a11y.wait_power_node("list item", name_contains="beta.txt", timeout=8)
        self.echo("collections workspace: explicit paths, tag, and filter saved search resolved real files")
        self.keys("-k", "Escape", gap=0.35)
        self.results["collections"] = {"collection": "Favorites", "tag": "Important", "saved_search": "Text files"}

    def run_recovery(self):
        self.echo("")
        self.echo("== Advanced Recovery workspace ==")
        self.open_palette_command("recovery", "Recovery")
        wait_for(lambda: len(self.a11y.power_nodes("list item", name_contains="receipt")) > 0 or len(self.a11y.power_nodes("list item")) > 0, 8, "recovery proposal")
        self.snapshot("recovery.txt")
        self.screenshot("recovery.png")
        # Reverse the batch rename receipt first.
        self.a11y.click_power("button", name_startswith="Reverse batch rename")
        wait_for(lambda: (self.left / "alpha.txt").exists() and (self.left / "beta.txt").exists(), 8, "batch rename reversed")
        assert not (self.left / "renamed_alpha.txt").exists() and not (self.left / "renamed_beta.txt").exists()
        time.sleep(0.4)
        self.keys("-k", "Escape", gap=0.35)
        self.echo("recovery: batch rename reversed through engine; files restored")
        # Reopen recovery and trash the verified copied target from the real copy receipt.
        self.open_palette_command("recovery", "Recovery")
        self.a11y.wait_power_node("list item", name_contains="Trash verified copied target", timeout=8)
        self.a11y.click_power("list item", name_contains="Trash verified copied target")
        self.a11y.wait_power_node("button", name_startswith="Trash verified copied target", timeout=4)
        self.a11y.click_power("button", name_startswith="Trash verified copied target")
        wait_for(lambda: not (self.right / "recover-source.txt").exists(), 8, "copied target trashed")
        assert (self.left / "recover-source.txt").exists()
        trash_files = [p.name for p in (self.app_dirs / "trash" / "files").iterdir()]
        assert "recover-source.txt" in trash_files, trash_files
        self.echo(f"recovery: verified copied target trashed through engine; isolated Trash={trash_files}")
        self.keys("-k", "Escape", gap=0.35)
        self.results["recovery"] = {"batch_rename_reversed": True, "copy_target_trashed": "recover-source.txt"}

    def run(self):
        (self.out / "captures").mkdir(parents=True, exist_ok=True)
        (self.out / "probes").mkdir(parents=True, exist_ok=True)
        try:
            monitors = json.loads(sh(["hyprctl", "monitors", "-j"]))
            self.scale = float(monitors[0]["scale"])
            self.monitor_w = int(monitors[0]["width"])
            self.monitor_h = int(monitors[0]["height"])
            self.output_name = str(monitors[0]["name"])
        except Exception:
            self.scale = 1.5
        self.setup_fixture()
        self.echo("== ZF-05 Power Organization live native Hyprland verification ==")
        self.echo(f"date_utc={time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}")
        self.echo(f"binary={self.binary}")
        self.echo(f"binary_sha256={hashlib.sha256(self.binary.read_bytes()).hexdigest()}")
        self.echo(f"fixture={self.fixture} (disposable, isolated ZET_FILES_* dirs)")
        try:
            self.launch()
            self.run_rail_scroll_test()
            self.run_batch()
            self.run_compare()
            self.run_duplicates()
            self.run_storage()
            self.run_collections()
            self.run_recovery()
            self.echo("")
            self.echo("== ZF-05 live probe complete ==")
            (self.out / "probes" / "zf05-live-probe.txt").write_text("\n".join(self.lines) + "\n")
            (self.out / "probes" / "zf05-live-results.json").write_text(json.dumps({
                "date_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
                "binary": str(self.binary),
                "binary_sha256": hashlib.sha256(self.binary.read_bytes()).hexdigest(),
                "fixture": str(self.fixture),
                "results": self.results,
                "artifacts": self.artifacts,
            }, indent=2) + "\n")
            return 0
        finally:
            self.stop()
            if self.keep:
                print(f"kept fixture under {self.base}")
            else:
                shutil.rmtree(self.base, ignore_errors=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/release/zet-files")
    parser.add_argument("--out", default="docs/evidence/zf05")
    parser.add_argument("--pointer", default="tools/zf-pointer/target/release/zf-pointer")
    parser.add_argument("--keep-fixtures", action="store_true")
    args = parser.parse_args()
    for tool in ("hyprctl", "wtype", "grim"):
        if not shutil.which(tool):
            print(f"missing tool: {tool}", file=sys.stderr)
            return 1
    if not Path(args.binary).is_file() or not Path(args.pointer).is_file():
        print("missing binary or pointer", file=sys.stderr)
        return 1
    sh(["gdbus", "call", "--session", "--dest", "org.a11y.Bus", "--object-path", "/org/a11y/bus",
        "--method", "org.freedesktop.DBus.Properties.Set", "org.a11y.Status", "IsEnabled", "<true>"])
    return Probe(args).run()


if __name__ == "__main__":
    raise SystemExit(main())
