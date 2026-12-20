#!/usr/bin/env python3
"""Cooperating GTK4 drag source for ZF-00B drag-and-drop probes.

Advertises exactly one text/uri-list entry. Dragging from this window to the
ZET Files window exercises incoming Wayland drag-and-drop without any file
copy. Run on the same Wayland session:  python3 gtk_drag_source.py <uri> <logfile>
"""
import sys
import time

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Gdk", "4.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402

URI = sys.argv[1] if len(sys.argv) > 1 else "file:///tmp/"
LOG = sys.argv[2] if len(sys.argv) > 2 else "/tmp/zet-drag-source.log"


def log(message: str) -> None:
    line = f"{time.strftime('%H:%M:%S')} {message}"
    print(line, flush=True)
    with open(LOG, "a", encoding="utf-8") as handle:
        handle.write(line + "\n")


class DragSourceApp(Gtk.Application):
    def __init__(self) -> None:
        super().__init__(application_id="dev.zetfiles.ProbeDragSource")

    def do_activate(self) -> None:
        win = Gtk.ApplicationWindow(application=self, title="ZET Drag Source (probe)")
        win.set_default_size(420, 320)
        area = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        for side in ("top", "bottom", "start", "end"):
            getattr(area, f"set_margin_{side}")(24)
        title = Gtk.Label(label="Cooperating GTK4 drag source")
        title.add_css_class("title-1")
        hint = Gtk.Label(label="Press and drag the label below onto the ZET Files window.")
        hint.set_wrap(True)
        payload = Gtk.Label(label=f"DRAG ME\n{URI}")
        payload.set_wrap(True)
        payload.set_selectable(False)
        payload.set_size_request(340, 140)
        self.status = Gtk.Label(label="ready")
        area.append(title)
        area.append(hint)
        area.append(payload)
        area.append(self.status)
        win.set_child(area)

        source = Gtk.DragSource.new()
        source.set_actions(Gdk.DragAction.COPY)

        def prepare(_source, _x, _y):
            log(f"DRAG prepare uri={URI}")
            return Gdk.ContentProvider.new_for_bytes(
                "text/uri-list", GLib.Bytes.new((URI + "\r\n").encode("utf-8"))
            )

        def begin(_source, _drag):
            log("DRAG begin")
            self.status.set_text("dragging…")

        def end(_source, _drag, delete):
            log(f"DRAG end delete={delete}")
            self.status.set_text("drag ended")
            GLib.timeout_add(800, self.quit)

        source.connect("prepare", prepare)
        source.connect("drag-begin", begin)
        source.connect("drag-end", end)
        payload.add_controller(source)
        win.present()
        log("READY drag source window presented")


if __name__ == "__main__":
    DragSourceApp().run(None)
