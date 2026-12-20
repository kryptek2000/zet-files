#!/usr/bin/env python3
"""AT-SPI probe for ZET Files (ZF-00B evidence).

Prerequisites:
  - A running zet-files window on the same session.
  - AT-SPI enabled for the session, e.g.:
      gdbus call --session --dest org.a11y.Bus --object-path /org/a11y/bus \
        --method org.freedesktop.DBus.Properties.Set org.a11y.Status IsEnabled '<true>'
    (runtime session property only; not persisted and not an Omarchy change).

The probe finds the application named "zet-files", dumps the accessibility
tree (role, name, description, states, actions) and optionally invokes the
first "click" action on a named node and prints the frame name before/after.
"""
import argparse
import sys
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402


def state_names(node):
    names = []
    try:
        for st in node.get_state_set().get_states():
            names.append(st.value_nick)
    except Exception:
        pass
    return ",".join(sorted(names))


def action_names(node):
    names = []
    try:
        for i in range(node.get_n_actions()):
            names.append(Atspi.Action.get_action_name(node, i))
    except Exception:
        pass
    return names


def find_app(name="zet-files", timeout=6.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        desktop = Atspi.get_desktop(0)
        for i in range(desktop.get_child_count()):
            app = desktop.get_child_at_index(i)
            if app is not None and app.get_name() == name:
                return app
        time.sleep(0.2)
    return None


def frame_node(app):
    if app is None or app.get_child_count() == 0:
        return None
    return app.get_child_at_index(0)


def dump(node, depth, max_depth, lines):
    try:
        role = node.get_role_name()
        name = node.get_name() or ""
        desc = node.get_description() or ""
        acts = action_names(node)
        children = node.get_child_count()
    except Exception as exc:
        lines.append("  " * depth + f"<error {exc}>")
        return
    extra = f" description={desc!r}" if desc else ""
    lines.append(
        "  " * depth
        + f"[{role}] name={name!r}{extra} actions={acts} states={state_names(node)} children={children}"
    )
    if depth < max_depth:
        for i in range(children):
            child = node.get_child_at_index(i)
            if child is not None:
                dump(child, depth + 1, max_depth, lines)


def find_named(node, role, name):
    try:
        if node.get_role_name() == role and (node.get_name() or "") == name:
            return node
        for i in range(node.get_child_count()):
            found = find_named(node.get_child_at_index(i), role, name)
            if found is not None:
                return found
    except Exception:
        pass
    return None


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--max-depth", type=int, default=4)
    parser.add_argument("--click-role", default=None)
    parser.add_argument("--click-name", default=None)
    parser.add_argument("--select-row", default=None)
    parser.add_argument("--wait", type=float, default=0.8)
    args = parser.parse_args()

    app = find_app()
    if app is None:
        print("A11Y ERROR: zet-files application not found on AT-SPI bus")
        return 1
    frame = frame_node(app)
    if frame is None:
        print("A11Y ERROR: zet-files has no frame")
        return 1
    before = frame.get_name()
    print(f"A11Y frame before: {before!r}")
    lines = []
    dump(app, 0, args.max_depth, lines)
    print("\n".join(lines))

    target_name = args.click_name or args.select_row
    if target_name is not None:
        role = args.click_role or ("list item" if args.select_row else "button")
        node = find_named(frame, role, target_name)
        if node is None:
            print(f"A11Y ERROR: node role={role!r} name={target_name!r} not found")
            return 2
        if Atspi.Action.get_n_actions(node) < 1:
            print(f"A11Y ERROR: node {target_name!r} exposes no action")
            return 2
        ok = Atspi.Action.do_action(node, 0)
        print(f"A11Y action click on [{role}] {target_name!r}: result={ok}")
        time.sleep(args.wait)
        app = find_app()
        frame = frame_node(app)
        after = frame.get_name()
        print(f"A11Y frame after: {after!r}")
        lines = []
        dump(app, 0, 2, lines)
        print("\n".join(lines))
    return 0


if __name__ == "__main__":
    sys.exit(main())
