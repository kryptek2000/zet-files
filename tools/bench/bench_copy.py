#!/usr/bin/env python3
"""Reproducible 1 GiB copy benchmark: ZF-02 engine vs native `cp`.

Creates an isolated pseudo-random 1 GiB file on the project filesystem, runs
the release binary's headless engine copy (`--copy-benchmark`) and coreutils
`cp --reflink=never --preserve=mode,timestamps` into fresh directories,
verifies SHA-256 equality after every copy, removes destination files between
runs, and records per-run timings plus warm medians. Owner files, config,
state and Trash are never touched (isolated ZET_FILES_* temp dirs).
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

SIZE_MB = 1024
CHUNK = 1024 * 1024


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            b = f.read(CHUNK)
            if not b:
                break
            h.update(b)
    return h.hexdigest()


def make_random_file(path: Path, size_mb: int) -> None:
    remaining = size_mb * 1024 * 1024
    with path.open("wb") as f:
        while remaining > 0:
            chunk = os.urandom(min(CHUNK, remaining))
            f.write(chunk)
            remaining -= len(chunk)
        f.flush()
        os.fsync(f.fileno())


def run_engine(binary: Path, src: Path, dest_dir: Path, state_dir: Path) -> tuple[float, dict]:
    dest_dir.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["ZET_FILES_STATE_DIR"] = str(state_dir)
    env["ZET_FILES_CONFIG_DIR"] = str(state_dir / "cfg")
    env["ZET_FILES_TRASH_DIR"] = str(state_dir / "trash")
    start = time.perf_counter()
    proc = subprocess.run(
        [str(binary), "--copy-benchmark", str(src), "--copy-benchmark-dest", str(dest_dir)],
        env=env,
        capture_output=True,
        text=True,
        timeout=300,
    )
    wall_ms = (time.perf_counter() - start) * 1000.0
    if proc.returncode != 0:
        raise RuntimeError(f"engine copy failed rc={proc.returncode}\n{proc.stdout}\n{proc.stderr}")
    line = next((l for l in proc.stdout.splitlines() if l.startswith("COPY_BENCH_JSON ")), None)
    if line is None:
        raise RuntimeError(f"engine copy emitted no JSON: {proc.stdout}\n{proc.stderr}")
    data = json.loads(line.split(" ", 1)[1])
    data["wall_ms"] = round(wall_ms, 3)
    return wall_ms, data


def run_cp(src: Path, dest_dir: Path) -> float:
    dest_dir.mkdir(parents=True, exist_ok=True)
    start = time.perf_counter()
    proc = subprocess.run(
        ["cp", "--reflink=never", "--preserve=mode,timestamps", str(src), str(dest_dir)],
        capture_output=True,
        text=True,
        timeout=300,
    )
    wall_ms = (time.perf_counter() - start) * 1000.0
    if proc.returncode != 0:
        # Older coreutils fallback (still native cp).
        start = time.perf_counter()
        subprocess.run(["cp", "-p", str(src), str(dest_dir)], check=True, timeout=300)
        wall_ms = (time.perf_counter() - start) * 1000.0
    return wall_ms


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/release/zet-files")
    parser.add_argument("--out", default="docs/evidence/zf02/benchmarks")
    parser.add_argument("--size-mb", type=int, default=SIZE_MB)
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--keep", action="store_true")
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.exists():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 1
    out_dir = Path(args.out).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    work_parent = Path(tempfile.mkdtemp(prefix="zf02-copy-bench-", dir=str(binary.parent.parent)))
    try:
        src = work_parent / "zf02-1gb-source.bin"
        print(f"creating {args.size_mb} MiB pseudo-random source in {work_parent}", flush=True)
        make_random_file(src, args.size_mb)
        src_hash = sha256_file(src)
        total_bytes = src.stat().st_size
        engine_runs = []
        cp_runs = []
        for i in range(1, args.runs + 1):
            state_dir = work_parent / f"state-{i}"
            eng_dest = work_parent / f"engine-{i}"
            print(f"run {i}/{args.runs}: ZF-02 engine copy", flush=True)
            wall_ms, data = run_engine(binary, src, eng_dest, state_dir)
            dest_file = eng_dest / src.name
            eng_hash = sha256_file(dest_file)
            if eng_hash != src_hash:
                raise RuntimeError("engine copy hash mismatch")
            engine_runs.append({
                "run": i,
                "wall_ms": round(wall_ms, 3),
                "engine_ms": data.get("elapsed_ms"),
                "bytes": data.get("bytes"),
                "state": data.get("state"),
                "mib_per_s": round((total_bytes / (1024 * 1024)) / (wall_ms / 1000.0), 2),
                "sha256_match": True,
            })
            shutil.rmtree(eng_dest, ignore_errors=True)
            shutil.rmtree(state_dir, ignore_errors=True)

            cp_dest = work_parent / f"cp-{i}"
            print(f"run {i}/{args.runs}: native cp baseline", flush=True)
            cp_ms = run_cp(src, cp_dest)
            cp_file = cp_dest / src.name
            cp_hash = sha256_file(cp_file)
            if cp_hash != src_hash:
                raise RuntimeError("cp copy hash mismatch")
            cp_runs.append({
                "run": i,
                "wall_ms": round(cp_ms, 3),
                "bytes": total_bytes,
                "mib_per_s": round((total_bytes / (1024 * 1024)) / (cp_ms / 1000.0), 2),
                "sha256_match": True,
            })
            shutil.rmtree(cp_dest, ignore_errors=True)

        def median(values):
            return round(statistics.median(values), 3) if values else None

        hw = {
            "date_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "platform": platform.platform(),
            "kernel": platform.release(),
            "cpu_model": next(
                (l.split(":", 1)[1].strip() for l in Path("/proc/cpuinfo").read_text().splitlines() if l.startswith("model name")),
                "",
            ),
            "filesystem": subprocess.check_output(["stat", "-f", "-c", "%T", str(work_parent)], text=True).strip(),
            "mount": subprocess.check_output(["df", "-T", str(work_parent)], text=True).splitlines()[-1],
            "binary": str(binary),
            "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
            "size_mb": args.size_mb,
            "source_bytes": total_bytes,
            "source_sha256": src_hash,
            "page_cache": "not dropped; source + previous runs may be in page cache (warm comparison)",
        }
        summary = {
            "schema": "zet-files-copy-benchmark-v1",
            "hardware": hw,
            "method": __doc__,
            "engine_runs": engine_runs,
            "cp_runs": cp_runs,
            "engine_wall_ms_median": median([r["wall_ms"] for r in engine_runs]),
            "cp_wall_ms_median": median([r["wall_ms"] for r in cp_runs]),
            "engine_mib_per_s_median": median([r["mib_per_s"] for r in engine_runs]),
            "cp_mib_per_s_median": median([r["mib_per_s"] for r in cp_runs]),
        }
        if summary["engine_wall_ms_median"] and summary["cp_wall_ms_median"]:
            summary["engine_vs_cp_ratio"] = round(
                summary["engine_wall_ms_median"] / summary["cp_wall_ms_median"], 3
            )
        (out_dir / "copy-1gb.json").write_text(json.dumps(summary, indent=2) + "\n")
        md = [
            "# ZF-02 1 GiB copy benchmark: operation engine vs native cp",
            "",
            f"- Date (UTC): {hw['date_utc']}",
            f"- Binary: `{binary}` (SHA-256 `{hw['binary_sha256']}`)",
            f"- Source: `{args.size_mb} MiB` pseudo-random file, SHA-256 `{src_hash}`; verified identical after every copy.",
            f"- Filesystem: {hw['filesystem']} ({hw['mount']})",
            f"- Host: {hw['cpu_model']} / {hw['kernel']} / {hw['platform']}",
            f"- Cache: {hw['page_cache']}",
            f"- Isolated state/config/trash per run; no owner files touched.",
            "",
            "| Method | Runs | Median wall ms | Median MiB/s | Min ms | Max ms | Hash verified |",
            "|---|---:|---:|---:|---:|---:|---|",
        ]
        for name, runs in (("ZF-02 engine copy", engine_runs), ("native cp --reflink=never --preserve", cp_runs)):
            times = [r["wall_ms"] for r in runs]
            md.append(
                f"| {name} | {len(runs)} | {median(times)} | {median([r['mib_per_s'] for r in runs])} | {min(times)} | {max(times)} | yes ({len(runs)}/{len(runs)}) |"
            )
        md += [
            "",
            f"Engine/native wall-time ratio (median): {summary.get('engine_vs_cp_ratio')} (1.0 = equal).",
            "",
            "Notes: warm page-cache comparison on the project btrfs filesystem; engine copies include journal intents/results and metadata (mode, times, ownership best-effort, xattrs); baseline cp uses `--reflink=never --preserve=mode,timestamps`. No cold-cache or cross-filesystem claim is made by this table.",
            "",
        ]
        (out_dir / "COPY-1GB.md").write_text("\n".join(md))
        print(f"wrote {out_dir / 'copy-1gb.json'} and {out_dir / 'COPY-1GB.md'}")
        print(f"engine median {summary['engine_wall_ms_median']} ms ({summary['engine_mib_per_s_median']} MiB/s); cp median {summary['cp_wall_ms_median']} ms ({summary['cp_mib_per_s_median']} MiB/s); ratio {summary.get('engine_vs_cp_ratio')}")
        return 0
    finally:
        if not args.keep:
            shutil.rmtree(work_parent, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
