#!/usr/bin/env python3
"""Reproducible ZF-05 feature-worker benchmark harness.

Creates a disposable fixture with compare directories, duplicate/hardlink/
sparse files and runs the production duplicate/storage/compare/collections
workers via `zet-files --benchmark-zf05-json`. Also optionally runs the shared
explorer benchmark harness against the installed baseline and candidate.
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


def make_fixture(root: Path, files_per_side: int) -> Path:
    fixture = root / "fixture"
    left = fixture / "left"
    right = fixture / "right"
    dups = fixture / "dups"
    for d in (left, right, dups):
        d.mkdir(parents=True, exist_ok=True)
    for i in range(files_per_side):
        name = f"f-{i:05d}.txt" if i % 3 else f"f-{i:05d}.bin"
        if i % 2 == 0:
            data = (f"shared-{i}\n" * 8).encode()
        else:
            data = (f"unique-left-{i}\n" * 5).encode()
        (left / name).write_bytes(data)
        if i % 2 == 0:
            (right / name).write_bytes(data)
        else:
            other = data[:-2] + b"R\n"
            (right / name).write_bytes(other)
    for i in range(60):
        block = (f"duplicate-payload-{i:03d}-" * 16).encode()
        a = dups / f"dup-{i:03d}-a.bin"
        b = dups / f"dup-{i:03d}-b.bin"
        a.write_bytes(block)
        b.write_bytes(block)
        if i % 5 == 0:
            os.link(a, dups / f"dup-{i:03d}-hardlink.bin")
    for i in range(20):
        with open(dups / f"sparse-{i:02d}.dat", "wb") as f:
            f.seek(512 * 1024 - 1)
            f.write(b"\0")
    os.symlink(left / "f-00000.txt", dups / "symlink-sample")
    total = sum(1 for _ in fixture.rglob("*"))
    return fixture


def run(cmd: list[str], cwd: Path | None = None, timeout: float = 180.0):
    return subprocess.run(cmd, cwd=cwd, text=True, capture_output=True, timeout=timeout)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/release/zet-files")
    parser.add_argument("--out", default="docs/evidence/zf05/benchmarks")
    parser.add_argument("--files-per-side", type=int, default=1200)
    parser.add_argument("--keep-fixtures", action="store_true")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="zet-zf05-bench-"))
    try:
        fixture = make_fixture(root, args.files_per_side)
        worker_json = out / "zf05-workers.json"
        started = time.monotonic()
        proc = run([str(binary), "--benchmark-zf05-json", str(worker_json), str(fixture)])
        wall_ms = (time.monotonic() - started) * 1000.0
        if proc.returncode != 0:
            print(proc.stdout)
            print(proc.stderr, file=sys.stderr)
            return proc.returncode
        files = [p for p in fixture.rglob("*") if p.is_file()]
        workers = json.loads(worker_json.read_text())
        data = {
            "date_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "binary": str(binary),
            "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
            "fixture": str(fixture),
            "fixture_entries": sum(1 for _ in fixture.rglob("*")),
            "fixture_files": len(files),
            "fixture_bytes": sum(p.stat().st_size for p in files),
            "worker_process_wall_ms": round(wall_ms, 3),
            "workers": workers,
        }
        (out / "zf05-workers-summary.json").write_text(json.dumps(data, indent=2) + "\n")
        dup = workers["duplicates"]
        storage = workers["storage"]
        cmp_ = workers["compare"]
        col = workers["collections_filter"]
        md = f"""# ZET Files ZF-05 feature-worker benchmark

- Date (UTC): {data['date_utc']}
- Binary: `{data['binary']}`
- Binary SHA-256: `{data['binary_sha256']}`
- Fixture: {data['fixture_entries']} entries / {data['fixture_files']} files / {data['fixture_bytes']} logical bytes (disposable; compare left/right, duplicate pairs, hardlinks, sparse files, symlink)
- Method: `zet-files --benchmark-zf05-json` exercising the production headless workers (`DuplicateClient`, `StorageClient`, `CompareClient`, `CollectionClient`) twice each: cold = first request after fixture creation, warm = immediate repeat. Page cache is not dropped; timings are wall-clock from request submission to `Finished` and include worker scheduling and bounded-channel delivery.
- Worker process wall time for all four cold+warm queries: {data['worker_process_wall_ms']} ms.

| Worker | Cold ms | Warm ms | Result |
|---|---:|---:|---|
| Duplicate discovery (size → hash → byte verify) | {dup['cold_ms']} | {dup['warm_ms']} | {dup['groups']} groups; conservative reclaimable estimate {dup['reclaimable_estimate']} bytes; hardlink paths distinguished |
| Storage Intelligence scan | {storage['cold_ms']} | {storage['warm_ms']} | {storage['nodes']} nodes; logical {storage['logical_bytes']} B; allocated {storage['allocated_bytes']} B (hardlinks counted once, sparse savings reported separately) |
| Directory compare (verified content) | {cmp_['cold_ms']} | {cmp_['warm_ms']} | {cmp_['entries']} entries; {cmp_['content_verified']} content-verified |
| Smart Collections filter resolution | {col['cold_ms']} | {col['warm_ms']} | {col['matched']} matched files |

Scope note: this is a headless production-worker benchmark for the new ZF-05 operations; it does not measure UI compositor frame pacing. Explorer responsiveness against the accepted baseline is measured separately with `tools/bench/run_benchmarks.py` and recorded under `../explorer/`.
"""
        (out / "SUMMARY.md").write_text(md)
        print(json.dumps(data, indent=2))
        if args.keep_fixtures:
            print(f"kept fixture at {fixture}")
        return 0
    finally:
        if not args.keep_fixtures:
            shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
