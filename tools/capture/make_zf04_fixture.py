#!/usr/bin/env python3
"""Create the disposable ZF-04 acceptance fixture (real files for Lens,
thumbnails, Commander and Instant Navigator captures/probes).

Usage: make_zf04_fixture.py <workspace-dir>

The fixture is deterministic and lives only in a disposable temp directory;
no owner files, preferences, Trash or cache are touched.
"""
from __future__ import annotations

import math
import os
import shutil
import struct
import subprocess
import sys
import wave
from pathlib import Path

from PIL import Image, ImageDraw

FIXED_MTIME = 1767225600


def write(path: Path, data: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    os.utime(path, (FIXED_MTIME, FIXED_MTIME))


def make_png(path: Path, width: int, height: int, caption: str) -> None:
    img = Image.new("RGB", (width, height), (28, 32, 34))
    px = img.load()
    for y in range(height):
        for x in range(width):
            px[x, y] = (
                30 + x * 55 // width,
                40 + y * 45 // height,
                45 + (x + y) * 35 // (width + height),
            )
    draw = ImageDraw.Draw(img)
    draw.rectangle((18, 18, width - 18, height - 18), outline=(125, 174, 156), width=4)
    draw.rectangle((40, 44, width - 40, 96), fill=(36, 42, 46))
    draw.text((52, 60), caption, fill=(235, 219, 178))
    draw.text((52, 120), f"PNG fixture {width}x{height}", fill=(211, 134, 155))
    path.parent.mkdir(parents=True, exist_ok=True)
    img.save(path, optimize=True)
    os.utime(path, (FIXED_MTIME, FIXED_MTIME))


def make_jpeg(path: Path, width: int, height: int) -> None:
    img = Image.new("RGB", (width, height), (22, 26, 28))
    draw = ImageDraw.Draw(img)
    for i in range(10):
        draw.rectangle(
            (24 + i * (width - 48) // 10, 40, 62 + i * (width - 48) // 10, height - 40),
            fill=(45 + i * 15, 75 + i * 10, 70 + i * 9),
        )
    draw.text((44, 52), "ZET Lens JPEG fixture", fill=(250, 189, 47))
    path.parent.mkdir(parents=True, exist_ok=True)
    img.save(path, quality=88)
    os.utime(path, (FIXED_MTIME, FIXED_MTIME))


def make_pdf(path: Path, pages: list[str]) -> None:
    """Write a minimal deterministic PDF with one Helvetica text line per page."""
    page_ids = [3 + i * 2 for i in range(len(pages))]
    content_ids = [4 + i * 2 for i in range(len(pages))]
    font_id = 3 + len(pages) * 2
    kids = " ".join(f"{pid} 0 R" for pid in page_ids)
    objects: list[bytes] = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        f"<< /Type /Pages /Kids [{kids}] /Count {len(pages)} >>".encode(),
    ]
    for index, text in enumerate(pages):
        stream = f"BT /F1 16 Tf 36 140 Td ({text}) Tj ET".encode()
        objects.append(
            (
                f"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 180] "
                f"/Contents {content_ids[index]} 0 R "
                f"/Resources << /Font << /F1 {font_id} 0 R >> >> >>"
            ).encode()
        )
        objects.append(
            f"<< /Length {len(stream)} >>\nstream\n".encode()
            + stream
            + b"\nendstream"
        )
    objects.append(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>")
    data = bytearray(b"%PDF-1.4\n")
    offsets = []
    for index, body in enumerate(objects):
        offsets.append(len(data))
        data += f"{index + 1} 0 obj\n".encode() + body + b"\nendobj\n"
    xref = len(data)
    data += f"xref\n0 {len(objects) + 1}\n".encode()
    data += b"0000000000 65535 f \n"
    for offset in offsets:
        data += f"{offset:010} 00000 n \n".encode()
    data += f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n".encode()
    write(path, bytes(data))


def make_wav(path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(8000)
        frames = bytearray()
        for i in range(8000):
            value = int(
                12000 * math.sin(i * 0.12) * (0.5 + 0.5 * math.sin(i * 0.01))
            )
            frames += struct.pack("<h", value)
        wf.writeframes(frames)
    os.utime(path, (FIXED_MTIME, FIXED_MTIME))


def make_video(path: Path) -> bool:
    ffmpeg = shutil.which("ffmpeg")
    if not ffmpeg or not shutil.which("ffprobe"):
        return False
    path.parent.mkdir(parents=True, exist_ok=True)
    try:
        subprocess.run(
            [
                ffmpeg,
                "-hide_banner",
                "-loglevel",
                "error",
                "-fflags",
                "+bitexact",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=320x180:rate=12",
                "-t",
                "1",
                "-pix_fmt",
                "yuv420p",
                str(path),
                "-y",
            ],
            check=True,
            timeout=20,
        )
    except Exception:
        path.unlink(missing_ok=True)
        return False
    os.utime(path, (FIXED_MTIME, FIXED_MTIME))
    return True


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: make_zf04_fixture.py <workspace-dir>", file=sys.stderr)
        return 2
    ws = Path(sys.argv[1])
    if ws.exists():
        raise SystemExit(f"refusing to overwrite existing fixture dir: {ws}")
    ws.mkdir(parents=True)

    docs = ws / "Documents"
    write(
        docs / ".hidden-notes.txt",
        b"Hidden file for Navigator hidden preference: hidden-needle.\n",
    )
    write(
        docs / "Meeting Notes.txt",
        b"Meeting notes for ZF-04 Lens & Commander acceptance.\n\n"
        b"The instant navigator can search names and bounded file contents.\n",
    )
    write(
        docs / "Projects.txt",
        b"Project notes containing target content for scoped search.\n",
    )
    write(
        docs / "README.md",
        b"# ZF-04 Workspace\n\n"
        b"This **Markdown** fixture demonstrates safe native rendering.\n\n"
        b"- Headings and lists\n"
        b"- Inline `code` and **bold**\n\n"
        b"[Inert link](https://example.invalid/never-fetched)\n\n"
        b"<script>alert('never executed')</script>\n\n"
        b"```rust\n"
        b"fn main() {\n"
        b"    println!(\"safe native code preview\");\n"
        b"}\n"
        b"```\n",
    )
    write(
        docs / "Source" / "sample.rs",
        b"use std::path::Path;\n\n"
        b"pub fn greet(name: &str) -> String {\n"
        b"    // Syntax-highlighted source fixture for ZET Lens.\n"
        b"    let count = 42;\n"
        b"    format!(\"hello {name} {count}\")\n"
        b"}\n\n"
        b"fn main() {\n"
        b"    let _ = Path::new(\"/tmp/needle-example\");\n"
        b"    println!(\"{}\", greet(\"ZF-04\"));\n"
        b"}\n",
    )
    write(
        docs / "Docs" / "guide.md",
        b"# Guide\n\n"
        b"Plain text and source snippets are previewed read-only in isolated workers.\n\n"
        b"> Preview never executes scripts, embedded commands or external resources.\n\n"
        b"## Controls\n\n"
        b"- Space opens and closes ZET Lens\n"
        b"- + and - zoom image/PDF previews\n"
        b"- PageUp/PageDown browse PDF pages\n",
    )
    make_pdf(
        docs / "Docs" / "report.pdf",
        ["ZF-04 Lens PDF page one", "ZF-04 Lens PDF page two"],
    )
    make_png(docs / "Images" / "card.png", 640, 400, "ZET Lens - native image preview")
    make_jpeg(docs / "Images" / "photo.jpg", 800, 500)
    write(
        docs / "Images" / "vector.svg",
        b'<svg xmlns="http://www.w3.org/2000/svg" width="320" height="200">\n'
        b'<rect width="320" height="200" rx="18" fill="#282a36"/>\n'
        b'<circle cx="110" cy="100" r="56" fill="#7dae9c"/>\n'
        b'<rect x="190" y="62" width="90" height="24" rx="5" fill="#d3869b"/>\n'
        b'<text x="190" y="122" fill="#ebdbb2" font-size="18">SVG</text>\n'
        b"</svg>\n",
    )
    make_wav(docs / "Media" / "tone.wav")
    has_video = make_video(docs / "Media" / "clip.mp4")

    # Grid/thumbnail fixture: images + document + video poster + fallback icon.
    grid = ws / "Media-Grid"
    make_png(grid / "card.png", 640, 400, "Grid PNG thumbnail")
    make_jpeg(grid / "photo.jpg", 800, 500)
    write(
        grid / "vector.svg",
        b'<svg xmlns="http://www.w3.org/2000/svg" width="320" height="200">\n'
        b'<rect width="320" height="200" rx="18" fill="#282a36"/>\n'
        b'<circle cx="110" cy="100" r="56" fill="#7dae9c"/>\n'
        b'<rect x="190" y="62" width="90" height="24" rx="5" fill="#d3869b"/>\n'
        b'<text x="190" y="122" fill="#ebdbb2" font-size="18">SVG</text>\n'
        b"</svg>\n",
    )
    make_pdf(grid / "summary.pdf", ["ZF-04 thumbnail PDF page"])
    write(grid / "notes.txt", b"Plain text uses the safe fallback icon in grid view.\n")
    if has_video:
        shutil.copy2(docs / "Media" / "clip.mp4", grid / "clip.mp4")
        os.utime(grid / "clip.mp4", (FIXED_MTIME, FIXED_MTIME))

    write(
        docs / "Unsupported" / "blob.bin",
        bytes([0, 1, 2, 3, 0, 255, 12, 90, 80, 70, 0, 7]),
    )

    # Security regression fixture: ffmpeg concat playlist referencing a sibling
    # audio file; isolated workers must refuse the indirect open.
    security = ws / "Security"
    make_wav(security / "secret.wav")
    write(
        security / "evil.mp4",
        b"ffconcat version 1.0\nfile 'secret.wav'\n",
    )

    write(
        ws / "Projects" / "zf04" / "README.md",
        b"# zf04 project\n\nRight-pane fixture for ZET Commander.\n",
    )
    write(
        ws / "Projects" / "zf04" / "src" / "lib.rs",
        b"pub fn right_pane_fixture() -> usize {\n    4\n}\n",
    )
    write(
        ws / "Projects" / "Other Notes.txt",
        b"Right-pane transfer destination fixture.\n",
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
