#!/usr/bin/env python3
"""Cooperating GTK4 drop target for ZF-00B drag-and-drop probes.

Accepts text/uri-list (as Gdk.FileList) and logs the received URIs without
copying, creating or modifying any file. Run on the same Wayland session as
zet-files:  python3 gtk_drop_target.py <logfile>
"""
import sys
import time

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Gdk", "4.0")
from gi.repository import Gdk, Gio, Gtk  # noqa: E402

LOG = sys.argv[1] if len(sys.argv) > 1 else "/tmp/zet-drop-target.log"


def log(message: str) -> None:
    line = f"{time.strftime('%H:%M:%S')} {message}"
    print(line, flush=True)
    with open(LOG, "a", encoding="utf-8") as handle:
        handle.write(line + "\n")


class DropTargetApp(Gtk.Application):
    def __init__(self) -> None:
        super().__init__(application_id="dev.zetfiles.ProbeDropTarget")

    def do_activate(self) -> None:
        win = Gtk.ApplicationWindow(application=self, title="ZET Drop Target (probe)")
        win.set_default_size(420, 320)
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        for side in ("top", "bottom", "start", "end"):
            getattr(box, f"set_margin_{side}")(24)
        title = Gtk.Label(label="Cooperating GTK4 drop target")
        title.add_css_class("title-1")
        hint = Gtk.Label(label="Drop a URI list here. This probe never copies or writes files.")
        hint.set_wrap(True)
        self.result = Gtk.Label(label="waiting for drop…")
        self.result.set_wrap(True)
        self.result.set_selectable(True)
        box.append(title)
        box.append(hint)
        box.append(self.result)
        win.set_child(box)

        drop = Gtk.DropTarget.new(Gdk.FileList, Gdk.DragAction.COPY)
        drop.connect("accept", lambda _target, _data: True)
        drop.connect("drop", self.on_drop)
        box.add_controller(drop)
        win.present()
        log("READY drop target window presented")

    def on_drop(self, _target, value, x, y):
        try:
            if hasattr(value, "get_files"):
                files = value.get_files()
            else:
                files = list(value)
            uris = [f.get_uri() for f in files]
            log(f"DROP uri-list count={len(uris)} uris={uris!r} at=({x:.0f},{y:.0f})")
            self.result.set_text("Dropped:\n" + "\n".join(uris))
        except Exception as exc:  # evidence probe must never crash silently
            log(f"DROP error {exc!r}")
        return True


if __name__ == "__main__":
    DropTargetApp().run(None)
