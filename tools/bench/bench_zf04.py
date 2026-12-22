#!/usr/bin/env python3
"""Reproducible ZF-04 preview/thumbnail/Instant Navigator benchmark.

Builds a disposable fixture under the system temp directory, invokes the
release binary in `--benchmark-zf04-json` mode (production PreviewClient,
ThumbnailClient and NavigatorClient workers + sandbox + isolated XDG cache),
and writes raw JSON plus a Markdown/JSON summary. It never touches the
owner's config, state, Trash, cache or personal files.

Usage:
  python3 tools/bench/bench_zf04.py --binary target/release/zet-files \
      --out docs/evidence/zf04/benchmarks/preview-search
"""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import platform
import shutil
import statistics
import struct
import subprocess
import sys
import tempfile
import time
import wave
from pathlib import Path

from PIL import Image, ImageDraw

FIXED_MTIME = 1767225600


def sh(cmd: list[str]) -> str:
    try:
        return subprocess.check_output(cmd, text=True, stderr=subprocess.STDOUT).strip()
    except Exception:
        return ""


def write(path: Path, data: bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    os.utime(path, (FIXED_MTIME, FIXED_MTIME))


def make_pdf(path: Path, pages: list[str]) -> None:
    page_ids = [3 + i * 2 for i in range(len(pages))]
    content_ids = [4 + i * 2 for i in range(len(pages))]
    font_id = 3 + len(pages) * 2
    kids = " ".join(f"{pid} 0 R" for pid in page_ids)
    objects: list[bytes] = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        f"<< /Type /Pages /Kids [{kids}] /Count {len(pages)} >>".encode(),
    ]
    for index, text in enumerate(pages):
        stream = f"BT /F1 14 Tf 36 140 Td ({text}) Tj ET".encode()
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
    data += f"xref\n0 {len(objects) + 1}\n".encode() + b"0000000000 65535 f \n"
    for offset in offsets:
        data += f"{offset:010} 00000 n \n".encode()
    data += (
        f"trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\n"
        f"startxref\n{xref}\n%%EOF\n"
    ).encode()
    write(path, bytes(data))


def make_gradient_png(path: Path, width: int, height: int, seed: int) -> None:
    img = Image.new("RGB", (width, height), (28, 32, 34))
    px = img.load()
    for y in range(height):
        for x in range(width):
            px[x, y] = (
                (30 + seed * 17 + x * 40 // width) % 256,
                (40 + seed * 11 + y * 35 // height) % 256,
                (45 + seed * 7 + (x + y) * 30 // (width + height)) % 256,
            )
    draw = ImageDraw.Draw(img)
    draw.rectangle((16, 16, width - 16, height - 16), outline=(200, 200, 200), width=3)
    draw.text((32, 32), f"ZF-04 fixture #{seed}", fill=(240, 230, 200))
    img.save(path, optimize=True)
    os.utime(path, (FIXED_MTIME, FIXED_MTIME))


def make_jpeg(path: Path, width: int, height: int, seed: int) -> None:
    img = Image.new("RGB", (width, height), (22 + seed * 3, 26, 28))
    draw = ImageDraw.Draw(img)
    for i in range(8):
        left = 20 + i * (width - 40) // 8
        right = left + (width - 40) // 16
        draw.rectangle(
            (left, 30, right, height - 30),
            fill=((45 + i * 20 + seed * 5) % 256, (75 + i * 12) % 256, 90),
        )
    draw.text((36, 42), f"JPEG #{seed}", fill=(250, 220, 120))
    img.save(path, quality=86)
    os.utime(path, (FIXED_MTIME, FIXED_MTIME))


def make_svg(path: Path, seed: int) -> None:
    write(
        path,
        (
            '<svg xmlns="http://www.w3.org/2000/svg" width="800" height="500">'
            '<rect width="800" height="500" rx="20" fill="#282a36"/>'
            f'<circle cx="{200 + seed * 30}" cy="250" r="140" fill="#7dae9c"/>'
            '<rect x="430" y="160" width="220" height="50" rx="8" fill="#d3869b"/>'
            f'<text x="430" y="300" fill="#ebdbb2" font-size="32">SVG #{seed}</text>'
            "</svg>\n"
        ).encode(),
    )


def make_wav(path: Path) -> None:
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(8000)
        frames = bytearray()
        for i in range(8000 * 10):
            value = int(12000 * math.sin(i * 0.09) * (0.5 + 0.5 * math.sin(i * 0.013)))
            frames += struct.pack("<h", value)
        wf.writeframes(frames)
    os.utime(path, (FIXED_MTIME, FIXED_MTIME))


def make_video(path: Path) -> bool:
    ffmpeg = shutil.which("ffmpeg")
    if not ffmpeg:
        return False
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
                "testsrc2=size=640x360:rate=24",
                "-t",
                "2",
                "-pix_fmt",
                "yuv420p",
                str(path),
                "-y",
            ],
            check=True,
            timeout=30,
        )
    except Exception:
        path.unlink(missing_ok=True)
        return False
    os.utime(path, (FIXED_MTIME, FIXED_MTIME))
    return True


def make_fixture(root: Path) -> Path:
    fixture = root / "zf04-fixture"
    preview = fixture / "preview"
    thumbs = fixture / "thumbs"
    search = fixture / "search"
    for d in (preview, thumbs, search):
        d.mkdir(parents=True, exist_ok=True)

    # Preview fixtures: real image/document/media/source/markdown/text files.
    make_gradient_png(preview / "image.png", 1600, 1200, 1)
    make_jpeg(preview / "photo.jpg", 1600, 1000, 2)
    make_svg(preview / "vector.svg", 3)
    make_pdf(
        preview / "report.pdf",
        [f"ZF-04 benchmark PDF page {n}" for n in range(1, 4)],
    )
    make_wav(preview / "tone.wav")
    has_video = make_video(preview / "clip.mp4")
    source_block = (
        "use std::path::Path;\n\n"
        "pub fn compute(value: usize) -> usize {\n"
        "    // ZF-04 source preview benchmark filler.\n"
        "    let mut total = 0usize;\n"
        "    for i in 0..value {\n"
        "        total += i.wrapping_mul(3);\n"
        "    }\n"
        "    total\n"
        "}\n\n"
    )
    write(preview / "source.rs", (source_block * 420).encode())  # ~128 KiB
    markdown_block = (
        "## Benchmark section\n\n"
        "Native **Markdown** preview with `inline code`, a [safe link](https://example.invalid/x), "
        "and a list:\n\n- item one\n- item two\n\n"
        "```rust\nfn safe() -> bool { true }\n```\n\n"
    )
    write(preview / "guide.md", (markdown_block * 420).encode())  # ~64 KiB
    notes_block = (
        "ZF-04 plain text preview benchmark line with enough characters to exercise "
        "the bounded highlighter and text shaping path.\n"
    )
    write(preview / "notes.txt", (notes_block * 1000).encode())  # ~150 KiB

    # Thumbnail fixtures: 24 supported candidates with distinct identities.
    for i in range(12):
        make_gradient_png(thumbs / f"img-{i:02d}.png", 640, 400, 10 + i)
    for i in range(6):
        make_jpeg(thumbs / f"photo-{i:02d}.jpg", 640, 400, 20 + i)
    for i in range(2):
        make_svg(thumbs / f"vector-{i:02d}.svg", 30 + i)
    for i in range(2):
        make_pdf(
            thumbs / f"document-{i:02d}.pdf",
            [f"ZF-04 thumbnail PDF page {i + 1}"],
        )
    if has_video:
        for i in range(2):
            shutil.copy2(preview / "clip.mp4", thumbs / f"clip-{i:02d}.mp4")
            os.utime(thumbs / f"clip-{i:02d}.mp4", (FIXED_MTIME, FIXED_MTIME))

    # Navigator fixture: bounded nested tree with hidden/excluded noise,
    # filename matches for "needle" and content matches for "target payload".
    counter = 0
    for a in range(8):
        for b in range(10):
            sub = search / f"group-{a:02d}" / f"sub-{b:02d}"
            for c in range(80):
                counter += 1
                name = (
                    f"needle-{counter:05d}.txt"
                    if counter % 80 == 0
                    else f"file-{counter:05d}.txt"
                )
                filler = "routine navigator benchmark filler line\n" * 7
                if counter % 16 == 0:
                    body = "prefix\ncontains target payload on line two\n" + filler
                else:
                    body = filler
                write(sub / name, body.encode())
    for i in range(20):
        write(search / f".hidden-{i:02d}-needle.txt", b"hidden hidden-needle\n")
    excluded = search / "node_modules"
    for i in range(40):
        write(excluded / f"needle-excluded-{i:02d}.txt", b"target payload excluded\n")
    return fixture


def first_line(text: str) -> str:
    return text.splitlines()[0] if text else ""


def hardware_info(binary: Path, fixture: Path) -> dict:
    cpu_model = ""
    try:
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.startswith("model name"):
                cpu_model = line.split(":", 1)[1].strip()
                break
    except Exception:
        pass
    memtotal = ""
    try:
        for line in Path("/proc/meminfo").read_text().splitlines():
            if line.startswith("MemTotal"):
                memtotal = line.split(":", 1)[1].strip()
                break
    except Exception:
        pass
    return {
        "date_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "platform": platform.platform(),
        "kernel": platform.release(),
        "architecture": platform.machine(),
        "cpu_model": cpu_model,
        "cpu_count": os.cpu_count(),
        "mem_total": memtotal,
        "filesystem": sh(["stat", "-f", "-c", "%T", str(fixture)]),
        "rustc": sh(["rustc", "--version"]),
        "cargo": sh(["cargo", "--version"]),
        "binary": str(binary),
        "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
        "decoders": {
            "pdfinfo": first_line(sh(["pdfinfo", "-v"])),
            "pdftoppm": first_line(sh(["pdftoppm", "-v"])),
            "ffprobe": first_line(sh(["ffprobe", "-version"])),
            "ffmpeg": first_line(sh(["ffmpeg", "-version"])),
        },
        "isolation": "disposable fixture + fresh ZET_FILES_CONFIG_DIR/STATE_DIR/TRASH_DIR/CACHE_DIR under temp dir",
        "page_cache": "not dropped (requires root); preview runs repeat 3x and thumbnails record cold + warm cache hits",
    }


def median(values: list) -> float | None:
    vals = [v for v in values if isinstance(v, (int, float))]
    return round(statistics.median(vals), 3) if vals else None


def summarize(raw: dict) -> dict:
    preview_rows = []
    for item in raw["preview"]["files"]:
        runs = item.get("runs_ms", [])
        preview_rows.append(
            {
                "name": item["name"],
                "bytes": item["bytes"],
                "ok": item["ok"],
                "kind": item.get("kind", ""),
                "error": item.get("error"),
                "runs_ms": runs,
                "median_ms": median(runs),
                "min_ms": min(runs) if runs else None,
                "max_ms": max(runs) if runs else None,
            }
        )
    cold = raw["thumbnails"]["cold"]
    warm = raw["thumbnails"]["warm"]
    thumbs = {
        "count": len(cold),
        "cold_total_ms": round(sum(i.get("elapsed_ms", 0) for i in cold), 3),
        "cold_median_ms": median([i.get("elapsed_ms") for i in cold]),
        "cold_ok": sum(1 for i in cold if i.get("ok")),
        "warm_total_ms": round(sum(i.get("elapsed_ms", 0) for i in warm), 3),
        "warm_median_ms": median([i.get("elapsed_ms") for i in warm]),
        "warm_ok": sum(1 for i in warm if i.get("ok")),
        "warm_cache_hits": sum(1 for i in warm if i.get("from_cache")),
        "cache_files_after": raw["thumbnails"]["cache_files_after"],
        "cache_bytes_after": raw["thumbnails"]["cache_bytes_after"],
    }
    navigator = {}
    for mode in ("fuzzy", "content"):
        runs = raw["navigator"][mode]
        navigator[mode] = {
            "runs": len(runs),
            "total_medians_ms": median([r["total_ms"] for r in runs]),
            "total_runs_ms": [r["total_ms"] for r in runs],
            "first_batch_medians_ms": median([r.get("first_batch_ms") for r in runs]),
            "first_progress_medians_ms": median([r.get("first_progress_ms") for r in runs]),
            "results": runs[-1]["results"] if runs else None,
            "scanned_entries": runs[-1]["scanned_entries"] if runs else None,
            "scanned_bytes": runs[-1]["scanned_bytes"] if runs else None,
            "truncated": runs[-1]["truncated"] if runs else None,
        }
    return {
        "preview": {"runs_per_file": raw["preview"]["runs_per_file"], "files": preview_rows},
        "thumbnails": thumbs,
        "navigator": navigator,
        "limits": raw["limits"],
    }


def summary_markdown(raw: dict, summary: dict, hw: dict) -> str:
    lines = ["# ZET Files ZF-04 preview / thumbnail / Instant Navigator benchmark", ""]
    lines.append(f"- Date (UTC): {hw['date_utc']}")
    lines.append(f"- Hardware: {hw['cpu_model']} ({hw['cpu_count']} threads), MemTotal {hw['mem_total']}")
    lines.append(f"- Kernel: {hw['kernel']} {hw['architecture']}; fixture filesystem: `{hw['filesystem']}`")
    lines.append(f"- Toolchain: {hw['rustc']}; cargo: {hw['cargo']}")
    lines.append(f"- Binary SHA-256: `{hw['binary_sha256']}`")
    lines.append(f"- Decoders: pdfinfo `{hw['decoders']['pdfinfo']}`; pdftoppm `{hw['decoders']['pdftoppm']}`; ffprobe `{hw['decoders']['ffprobe']}`; ffmpeg `{hw['decoders']['ffmpeg']}`")
    lines.append(f"- Isolation: {hw['isolation']}")
    lines.append(f"- Cache: {hw['page_cache']}")
    lines.append(
        f"- Binary-reported limits: preview child timeout {raw['limits']['preview_child_timeout_seconds']} s, "
        f"address-space cap {raw['limits']['preview_address_space_bytes']} B, max image pixels {raw['limits']['max_image_pixels']}, "
        f"max text bytes {raw['limits']['max_text_bytes']}; thumbnail disk cap {raw['limits']['thumbnail_max_files']} files / "
        f"{raw['limits']['thumbnail_max_bytes']} B; navigator depth {raw['limits']['navigator_max_depth']}, entries "
        f"{raw['limits']['navigator_max_entries']}, bytes {raw['limits']['navigator_max_scan_bytes']}, results "
        f"{raw['limits']['navigator_max_results']}, workers {raw['limits']['navigator_workers']}."
    )
    lines.append("")
    lines.append("## ZET Lens isolated preview worker (3 requests per file)")
    lines.append("")
    lines.append("| File | Bytes | Kind | Runs ms | Median ms | Min/Max ms | Result |")
    lines.append("|---|---:|---|---:|---:|---:|---|")
    for row in summary["preview"]["files"]:
        runs = ", ".join(f"{v:.3f}" for v in row["runs_ms"])
        result = "ok" if row["ok"] else f"error: {row.get('error')}"
        lines.append(
            f"| {row['name']} | {row['bytes']} | {row['kind']} | {runs} | {row['median_ms']} | "
            f"{row['min_ms']}/{row['max_ms']} | {result} |"
        )
    lines.append("")
    lines.append("## Lazy thumbnails (cold generation + warm disk-cache hit)")
    lines.append("")
    t = summary["thumbnails"]
    lines.append(
        f"- Candidates: {t['count']}; cold ok {t['cold_ok']}/{t['count']} in {t['cold_total_ms']} ms total "
        f"(median {t['cold_median_ms']} ms/file); warm ok {t['warm_ok']}/{t['count']} with "
        f"{t['warm_cache_hits']}/{t['count']} disk-cache hits in {t['warm_total_ms']} ms total "
        f"(median {t['warm_median_ms']} ms/file); cache after run: {t['cache_files_after']} files / {t['cache_bytes_after']} B."
    )
    lines.append("")
    lines.append("## Instant Navigator (bounded recursive worker, no persistent index)")
    lines.append("")
    lines.append("| Mode | Runs | Total ms (runs) | Median total ms | Median first batch ms | Median first progress ms | Results | Entries scanned | Bytes scanned | Truncated |")
    lines.append("|---|---:|---|---:|---:|---:|---:|---:|---:|---|")
    for mode in ("fuzzy", "content"):
        n = summary["navigator"][mode]
        runs = ", ".join(f"{v:.3f}" for v in n["total_runs_ms"])
        lines.append(
            f"| {mode} | {n['runs']} | {runs} | {n['total_medians_ms']} | "
            f"{n['first_batch_medians_ms']} | {n['first_progress_medians_ms']} | {n['results']} | "
            f"{n['scanned_entries']} | {n['scanned_bytes']} | {n['truncated'] or 'none'} |"
        )
    lines.append("")
    lines.append(
        "Reliability notes: preview and thumbnail decodes run through the isolated child workers "
        "(RLIMIT CPU/AS/FSIZE/NOFILE/CORE, no_new_privs, network-denying seccomp, direct argv external "
        "decoders with file-only protocol whitelist) and the production bounded channels; the Navigator "
        "walks the explicit root fresh with 2 workers, hidden/exclusion filtering, depth/entry/byte/result "
        "caps and no persistent index. These are headless worker/search timings on the shared host, not a "
        "GPU render or cold-page-cache claim."
    )
    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/release/zet-files")
    parser.add_argument("--out", default="docs/evidence/zf04/benchmarks/preview-search")
    parser.add_argument("--keep-fixtures", action="store_true")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.exists():
        print(f"binary not found: {binary}; run cargo build --release", file=sys.stderr)
        return 1
    out_dir = Path(args.out).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    tmp_root = Path(tempfile.mkdtemp(prefix="zet-zf04-bench-"))
    try:
        fixture = make_fixture(tmp_root)
        subprocess.run(["sync"], check=False)
        hw = hardware_info(binary, fixture)
        cache_dir = tmp_root / "cache"
        config_dir = tmp_root / "config"
        state_dir = tmp_root / "state"
        trash_dir = tmp_root / "trash"
        for d in (cache_dir, config_dir, state_dir, trash_dir):
            d.mkdir(parents=True, exist_ok=True)
        os.chmod(trash_dir, 0o700)
        env = os.environ.copy()
        env["ZET_FILES_CONFIG_DIR"] = str(config_dir)
        env["ZET_FILES_STATE_DIR"] = str(state_dir)
        env["ZET_FILES_TRASH_DIR"] = str(trash_dir)
        env["ZET_FILES_CACHE_DIR"] = str(cache_dir)
        raw_path = out_dir / "raw.json"
        raw_path.unlink(missing_ok=True)
        print(f"== running ZF-04 benchmark on {fixture}", flush=True)
        proc = subprocess.run(
            [str(binary), "--benchmark-zf04-json", str(raw_path), str(fixture)],
            env=env,
            capture_output=True,
            text=True,
            timeout=300,
        )
        if proc.stdout:
            print(proc.stdout.rstrip())
        if proc.stderr:
            print(proc.stderr.rstrip(), file=sys.stderr)
        if proc.returncode != 0 or not raw_path.exists():
            print(f"benchmark failed rc={proc.returncode}", file=sys.stderr)
            return 1
        raw = json.loads(raw_path.read_text())
        raw["hardware"] = hw
        raw_path.write_text(json.dumps(raw, indent=2) + "\n")
        summary = summarize(raw)
        (out_dir / "summary.json").write_text(
            json.dumps({"hardware": hw, "summary": summary, "raw": raw}, indent=2) + "\n"
        )
        md = summary_markdown(raw, summary, hw)
        (out_dir / "SUMMARY.md").write_text(md)
        print(md)
        return 0
    finally:
        if not args.keep_fixtures:
            shutil.rmtree(tmp_root, ignore_errors=True)
        else:
            print(f"kept fixture under {tmp_root}")


if __name__ == "__main__":
    raise SystemExit(main())
