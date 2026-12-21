#!/usr/bin/env python3
"""Create the disposable ZF-03 acceptance fixture (real files and archives).

Usage: make_zf03_fixture.py <workspace-dir>

The fixture is intentionally small and deterministic. It lives only in a
disposable temp directory for captures/probes; no owner files are touched.
"""
from __future__ import annotations

import io
import os
import sys
import tarfile
import zipfile
from pathlib import Path


def write(path: Path, data: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    os.utime(path, (1767225600, 1767225600))


def make_tar(path: Path, entries: list[tuple[str, bytes | None]], compressed: bool = False) -> None:
    def build(fileobj: io.BytesIO) -> None:
        with tarfile.open(fileobj=fileobj, mode="w", format=tarfile.GNU_FORMAT) as tar:
            for name, data in entries:
                info = tarfile.TarInfo(name.rstrip("/") if name.endswith("/") and name != "/" else name)
                info.uid = 1000
                info.gid = 1000
                info.uname = "bandit"
                info.gname = "bandit"
                info.mtime = 1767225600
                if data is None:
                    info.type = tarfile.DIRTYPE
                    info.mode = 0o755
                    info.size = 0
                    tar.addfile(info)
                else:
                    info.type = tarfile.REGTYPE
                    info.mode = 0o644
                    info.size = len(data)
                    tar.addfile(info, io.BytesIO(data))

    raw = io.BytesIO()
    build(raw)
    if compressed:
        import gzip

        with path.open("wb") as out:
            with gzip.GzipFile(filename="", mode="wb", fileobj=out, mtime=0) as gz:
                gz.write(raw.getvalue())
    else:
        path.write_bytes(raw.getvalue())
    os.utime(path, (1767225600, 1767225600))


def make_zip(path: Path, entries: list[tuple[str, bytes | None]]) -> None:
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as zf:
        for name, data in entries:
            info = zipfile.ZipInfo(filename=name, date_time=(2026, 1, 1, 0, 0, 0))
            info.external_attr = (0o40755 << 16) if data is None else (0o100644 << 16)
            info.compress_type = zipfile.ZIP_STORED if data is None else zipfile.ZIP_DEFLATED
            zf.writestr(info, b"" if data is None else data)
    os.utime(path, (1767225600, 1767225600))


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: make_zf03_fixture.py <workspace-dir>", file=sys.stderr)
        return 2
    ws = Path(sys.argv[1])
    if ws.exists():
        raise SystemExit(f"refusing to overwrite existing fixture dir: {ws}")
    ws.mkdir(parents=True)

    # Documents: normal, nested and hidden files for search/hidden toggles.
    docs = ws / "Documents"
    write(docs / ".draft-notes.txt", b"draft note\n\n")
    write(docs / "Meeting Notes.txt", b"Meeting notes for the ZF-03 everyday file manager probe.\n")
    write(
        docs / "README.md",
        b"# Documents\n\nDisposable ZF-03 fixture documents for capture and live probe runs.\n",
    )
    write(docs / "Reports" / "Q4-report.txt", b"Quarterly report fixture\n")
    write(docs / "Reports" / "2026" / "summary.txt", b"Annual summary fixture\n")

    # Projects bookmark target.
    write(ws / "Projects" / "zet-files" / "README.md", b"# zet-files\n\nFixture project folder.\n")

    # Properties-Demo: one nested folder and forty files (41 entries, 41 files).
    props = ws / "Properties-Demo" / "nested"
    write(props / "item.txt", b"nested item\n")
    for i in range(1, 41):
        write(ws / "Properties-Demo" / f"file-{i}.txt", f"fixture file {i}\n".encode())

    # Open-With-Demo: text file and symlink target.
    ow = ws / "Open-With-Demo"
    write(ow / "Hello Report.txt", b"Hello from Open With fixture\n")
    os.symlink("Hello Report.txt", ow / "link-to-report")

    # Archive-Tests: valid TAR/TGZ/ZIP plus a traversal archive.
    archives = ws / "Archive-Tests"
    archives.mkdir(parents=True)
    entries: list[tuple[str, bytes | None]] = [
        ("docs/", None),
        ("docs/readme.txt", b"hello from zip\n"),
        ("docs/nested/", None),
        ("docs/nested/notes.txt", b"nested archive notes\n"),
        ("empty-folder/", None),
    ]
    make_zip(archives / "sample.zip", entries)
    make_tar(archives / "sample.tar", entries)
    make_tar(archives / "sample.tar.gz", entries, compressed=True)
    make_tar(archives / "unsafe-traversal.tar", [("../escape.txt", b"must be rejected\n")])

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
