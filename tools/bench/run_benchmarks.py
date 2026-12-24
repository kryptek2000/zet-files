#!/usr/bin/env python3
"""Reproducible ZET Files explorer benchmark harness (ZF-00B baseline; reused for ZF-01..ZF-04 list/grid).

Generates disposable 1k / 10k / 100k-entry directories under the system temp
directory, runs the release binary in --benchmark-json mode (optionally per
view via --views list,grid with isolated ZET_FILES_CONFIG_DIR), samples idle
CPU and RSS from /proc, and writes raw + summary JSON and a Markdown table.
--baseline-summary optionally compares 100k warm medians against a previous
summary.json (for example the accepted ZF-04 baseline).

Honesty notes recorded in the output:
- Page cache is NOT dropped (requires root). Run 0 is a "first run after
  fixture creation + sync" and subsequent runs are "warm"; neither is claimed
  as a true cold-cache measurement.
- "cpu_input_to_submit_ms" excludes waiting for a swapchain image (vsync
  pacing); "total_ms" includes it.
- GPU allocations on this integrated GPU are not separately isolatable from
  process RSS and are reported as part of VmRSS/VmHWM.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

CLK_TCK = os.sysconf("SC_CLK_TCK")


def sh(cmd: list[str]) -> str:
    try:
        return subprocess.check_output(cmd, text=True, stderr=subprocess.DEVNULL).strip()
    except Exception:
        return ""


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
    sha = hashlib.sha256(binary.read_bytes()).hexdigest()
    return {
        "date_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "platform": platform.platform(),
        "kernel": platform.release(),
        "architecture": platform.machine(),
        "cpu_model": cpu_model,
        "cpu_count": os.cpu_count(),
        "mem_total": memtotal,
        "filesystem": sh(["stat", "-f", "-c", "%T", str(fixture)]),
        "mount": sh(["df", "-T", str(fixture)]).splitlines()[-1] if sh(["df", "-T", str(fixture)]) else "",
        "rustc": sh(["rustc", "--version"]),
        "cargo": sh(["cargo", "--version"]),
        "binary": str(binary),
        "binary_sha256": sha,
        "display": os.environ.get("WAYLAND_DISPLAY", ""),
        "session": os.environ.get("XDG_SESSION_TYPE", ""),
        "compositor": sh(["hyprctl", "version"]).splitlines()[0] if sh(["hyprctl", "version"]) else "",
        "monitor": sh(["hyprctl", "monitors"]).splitlines()[0] if sh(["hyprctl", "monitors"]) else "",
        "scale": next((line.strip() for line in sh(["hyprctl", "monitors"]).splitlines() if line.strip().startswith("scale:")), ""),
        "page_cache": "not dropped (requires root); run 0 = first run after fixture creation + sync, later runs = warm",
    }


def make_fixture(root: Path, count: int) -> Path:
    fixture = root / f"fixture-{count}"
    fixture.mkdir(parents=True, exist_ok=True)
    sub = fixture / "sub"
    sub.mkdir(exist_ok=True)
    for i in range(count):
        (fixture / f"file-{i:06d}.txt").touch()
    for i in range(100):
        (sub / f"nested-{i:03d}.md").touch()
    return fixture


def proc_metrics(pid: int) -> dict:
    out: dict = {}
    try:
        status = Path(f"/proc/{pid}/status").read_text()
        for key in ("VmRSS", "VmHWM", "Threads", "VmSize"):
            m = re.search(rf"^{key}:\s+(\d+)", status, re.MULTILINE)
            if m:
                out[key] = int(m.group(1))
        stat = Path(f"/proc/{pid}/stat").read_text()
        rest = stat.rsplit(")", 1)[1].split()
        out["utime_ticks"] = int(rest[11])
        out["stime_ticks"] = int(rest[12])
    except Exception:
        pass
    return out


def run_once(
    binary: Path,
    fixture: Path,
    out_json: Path,
    label: str,
    view: str = "list",
    config_dir: Path | None = None,
    timeout: float = 60.0,
) -> dict:
    if out_json.exists():
        out_json.unlink()
    env = os.environ.copy()
    if config_dir is not None:
        config_dir.mkdir(parents=True, exist_ok=True)
        env["ZET_FILES_CONFIG_DIR"] = str(config_dir)
        env["ZET_FILES_STATE_DIR"] = str(config_dir / "state")
        env["ZET_FILES_TRASH_DIR"] = str(config_dir / "trash")
    start = time.monotonic()
    proc = subprocess.Popen(
        [
            str(binary),
            "--benchmark-json",
            str(out_json),
            "--view",
            view,
            str(fixture),
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        bufsize=1,
        env=env,
    )
    samples: dict = {}
    first_frame_wall = None
    lines: list[str] = []
    done = threading.Event()

    def read_stderr() -> None:
        nonlocal first_frame_wall
        assert proc.stderr is not None
        for line in proc.stderr:
            line = line.rstrip("\n")
            lines.append(line)
            if "first frame presented" in line:
                first_frame_wall = (time.monotonic() - start) * 1000.0
            if line.startswith("BENCH idle_start"):
                samples["idle_start"] = proc_metrics(proc.pid)
            elif line.startswith("BENCH idle_end"):
                samples["idle_end"] = proc_metrics(proc.pid)
            if "status:" not in line:
                print(f"  [{label}] {line}", flush=True)

    def read_stdout() -> None:
        assert proc.stdout is not None
        for line in proc.stdout:
            print(f"  [{label}] {line.rstrip()}", flush=True)

    t1 = threading.Thread(target=read_stderr, daemon=True)
    t2 = threading.Thread(target=read_stdout, daemon=True)
    t1.start()
    t2.start()
    try:
        proc.wait(timeout=timeout)
    except subprocess.TimeoutExpired:
        proc.kill()
        raise RuntimeError(f"benchmark timed out for {fixture}")
    done.set()
    t1.join(timeout=2)
    t2.join(timeout=2)
    wall_ms = (time.monotonic() - start) * 1000.0
    if proc.returncode != 0 or not out_json.exists():
        raise RuntimeError(f"benchmark failed rc={proc.returncode}\n" + "\n".join(lines[-20:]))
    data = json.loads(out_json.read_text())

    ext: dict = {"wall_process_ms": round(wall_ms, 3), "wall_startup_first_frame_ms": first_frame_wall}
    s0 = samples.get("idle_start", {})
    s1 = samples.get("idle_end", {})
    if s0:
        ext["rss_idle_start_kb"] = s0.get("VmRSS")
        ext["threads_idle"] = s0.get("Threads")
        ext["vmsize_kb"] = s0.get("VmSize")
    if s1:
        ext["rss_idle_end_kb"] = s1.get("VmRSS")
        ext["vm_hwm_kb"] = s1.get("VmHWM")
    if s0 and s1 and data.get("idle", {}).get("wall_ms"):
        dt = s1["utime_ticks"] + s1["stime_ticks"] - s0["utime_ticks"] - s0["stime_ticks"]
        cpu_ms = dt / CLK_TCK * 1000.0
        wall = data["idle"]["wall_ms"]
        ext["idle_cpu_ms"] = round(cpu_ms, 3)
        ext["idle_cpu_percent"] = round(cpu_ms / wall * 100.0, 4)
        ext["idle_wall_ms"] = round(wall, 3)
    data["external"] = ext
    data["run"] = {"label": label, "view": view}
    return data


def flat_run(run: dict) -> dict:
    return {
        "label": run["run"]["label"],
        "view": run.get("view") or run["run"].get("view"),
        "startup_first_frame_ms": run["startup"]["first_frame_ms"],
        "listing_first_batch_ms": run["listing"]["first_batch_ms"],
        "listing_first_rows_ms": run["listing"]["first_rows_presented_ms"],
        "listing_complete_ms": run["listing"]["complete_ms"],
        "listing_first_rows_process_ms": run["listing"]["first_rows_from_process_ms"],
        "scroll_cpu_p95_ms": run["scroll"]["cpu_input_to_submit_ms"].get("p95"),
        "scroll_cpu_p50_ms": run["scroll"]["cpu_input_to_submit_ms"].get("p50"),
        "scroll_total_p95_ms": run["scroll"]["total_ms"].get("p95"),
        "scroll_total_p50_ms": run["scroll"]["total_ms"].get("p50"),
        "scroll_rebuild_p95_ms": run["scroll"]["rebuild_scene_ms"].get("p95"),
        "scroll_presented": run["scroll"]["presented"],
        "nav_first_rows_ms": (run.get("navigation") or {}).get("first_rows_presented_ms"),
        "nav_complete_ms": (run.get("navigation") or {}).get("complete_ms"),
        "idle_cpu_percent_in_app": run["idle"]["in_app_cpu_percent"],
        "idle_cpu_percent_external": run.get("external", {}).get("idle_cpu_percent"),
        "rss_idle_kb": run.get("external", {}).get("rss_idle_end_kb"),
        "vm_hwm_kb": run.get("external", {}).get("vm_hwm_kb"),
        "threads": run.get("external", {}).get("threads_idle"),
        "entries": run["entries"],
        "batches": run["batches"],
        "max_batch_entries": run["max_batch_entries"],
    }


def median(values: list) -> float | None:
    vals = [v for v in values if isinstance(v, (int, float))]
    return round(statistics.median(vals), 3) if vals else None


def build_summary(all_runs: dict) -> dict:
    summary: dict = {"sizes": {}}
    for size, by_view in all_runs.items():
        summary["sizes"][size] = {}
        for view, runs in by_view.items():
            warm = [r for r in runs if r["run"]["label"] != "first-run"]
            first = [r for r in runs if r["run"]["label"] == "first-run"]
            flats = [flat_run(r) for r in runs]
            warm_flats = [flat_run(r) for r in warm]
            summary["sizes"][size][view] = {
                "runs": len(runs),
                "warm_median": {k: median([f[k] for f in warm_flats]) for k in warm_flats[0]}
                if warm_flats
                else {},
                "first_run": flat_run(first[0]) if first else None,
                "all_runs": flats,
            }
    return summary


def markdown(
    summary: dict,
    hw: dict,
    baseline: dict | None = None,
    baseline_label: str = "baseline",
) -> str:
    lines = []
    lines.append("# ZET Files ZF-04 explorer benchmark results\n")
    lines.append(f"- Date (UTC): {hw['date_utc']}")
    lines.append(
        f"- Hardware: {hw['cpu_model']} ({hw['cpu_count']} threads), MemTotal {hw['mem_total']}"
    )
    lines.append(
        f"- Display: {hw['monitor']} {hw['scale']} ({hw['session']} / {hw['compositor']})"
    )
    lines.append(
        f"- Kernel: {hw['kernel']} {hw['architecture']}; filesystem: {hw['filesystem']} ({hw['mount']})"
    )
    lines.append(f"- Toolchain: {hw['rustc']}; cargo: {hw['cargo']}")
    lines.append(f"- Binary SHA-256: `{hw['binary_sha256']}`")
    lines.append(f"- Cache: {hw['page_cache']}")
    lines.append(
        "- Config isolation: each run gets a fresh temporary `ZET_FILES_CONFIG_DIR`; "
        "`--view` selects list or grid without touching the owner's preferences.\n"
    )
    lines.append("## Per-directory per-view results (median of warm runs)\n")
    lines.append(
        "| Entries | View | Runs (warm/first) | Startup first frame ms | First batch ms | First rows presented ms | Listing complete ms | Scroll CPU p50/p95 ms | Scroll total p50/p95 ms | Scroll rebuild p95 ms | Nav first rows ms | Idle CPU % (in-app / ext max) | Idle VmRSS MB / VmHWM MB | Threads |"
    )
    lines.append(
        "|---:|:---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"
    )
    for size in sorted(summary["sizes"], key=lambda s: int(s)):
        for view in sorted(summary["sizes"][size]):
            s = summary["sizes"][size][view]
            wm = s["warm_median"]
            ext_cpu = [
                f["idle_cpu_percent_external"]
                for f in s["all_runs"]
                if isinstance(f["idle_cpu_percent_external"], (int, float))
            ]
            rss = wm.get("rss_idle_kb")
            hwm = wm.get("vm_hwm_kb")
            rss_txt = (
                f"{rss/1024:.1f} / {hwm/1024:.1f}"
                if isinstance(rss, (int, float)) and isinstance(hwm, (int, float))
                else "n/a"
            )
            lines.append(
                f"| {size} | {view} | {s['runs'] - (1 if s['first_run'] else 0)}/{1 if s['first_run'] else 0} | {wm.get('startup_first_frame_ms')} | {wm.get('listing_first_batch_ms')} | {wm.get('listing_first_rows_ms')} | {wm.get('listing_complete_ms')} | {wm.get('scroll_cpu_p50_ms')}/{wm.get('scroll_cpu_p95_ms')} | {wm.get('scroll_total_p50_ms')}/{wm.get('scroll_total_p95_ms')} | {wm.get('scroll_rebuild_p95_ms')} | {wm.get('nav_first_rows_ms')} | {wm.get('idle_cpu_percent_in_app')} / {max(ext_cpu) if ext_cpu else 'n/a'} | {rss_txt} | {wm.get('threads')} |"
            )
    lines.append("\n## First-run (not true cold cache) samples\n")
    lines.append(
        "| Entries | View | Startup ms | First batch ms | First rows ms | Complete ms | Scroll CPU p95 ms | VmHWM MB |"
    )
    lines.append("|---:|:---:|---:|---:|---:|---:|---:|---:|")
    for size in sorted(summary["sizes"], key=lambda s: int(s)):
        for view in sorted(summary["sizes"][size]):
            f = summary["sizes"][size][view]["first_run"]
            if not f:
                continue
            hwm = f"{f['vm_hwm_kb']/1024:.1f}" if f.get("vm_hwm_kb") else "n/a"
            lines.append(
                f"| {size} | {view} | {f['startup_first_frame_ms']} | {f['listing_first_batch_ms']} | {f['listing_first_rows_ms']} | {f['listing_complete_ms']} | {f['scroll_cpu_p95_ms']} | {hwm} |"
            )
    if baseline:
        base_sizes = baseline.get("summary", baseline).get("sizes", {})
        # Legacy ZF-00 summary shape: sizes[size] = {warm_median: ...}; accept
        # per-view shape by taking the list view when present.
        base_100k = base_sizes.get("100000")
        if isinstance(base_100k, dict) and "warm_median" not in base_100k:
            base_100k = base_100k.get("list") or next(iter(base_100k.values()), None)
        if base_100k and "warm_median" in base_100k:
            bm = base_100k["warm_median"]
            lines.append(f"\n## Comparison against {baseline_label} (100k entries, warm medians)\n")
            lines.append(
                "| Metric | " + baseline_label + " list | current list | current grid | Grid vs baseline |"
            )
            lines.append("|---|---:|---:|---:|---:|")
            metrics = [
                ("Startup first frame ms", "startup_first_frame_ms"),
                ("First rows presented ms", "listing_first_rows_ms"),
                ("Listing complete ms", "listing_complete_ms"),
                ("Scroll CPU p50 ms", "scroll_cpu_p50_ms"),
                ("Scroll CPU p95 ms", "scroll_cpu_p95_ms"),
                ("Scroll total p50 ms", "scroll_total_p50_ms"),
                ("Scroll total p95 ms", "scroll_total_p95_ms"),
                ("Scroll rebuild p95 ms", "scroll_rebuild_p95_ms"),
                ("Navigation first rows ms", "nav_first_rows_ms"),
                ("Navigation complete ms", "nav_complete_ms"),
                ("Idle CPU % (in-app)", "idle_cpu_percent_in_app"),
                ("Idle RSS MB", "rss_idle_kb"),
                ("Peak VmHWM MB", "vm_hwm_kb"),
            ]
            views_100k = summary["sizes"].get("100000", {})
            for title, key in metrics:
                def fmt(val, k=key):
                    if not isinstance(val, (int, float)):
                        return "n/a"
                    if k in ("rss_idle_kb", "vm_hwm_kb"):
                        return f"{val/1024:.1f}"
                    return f"{val:.3f}" if abs(val) < 1000 and k not in ("rss_idle_kb", "vm_hwm_kb") else str(val)

                list_wm = views_100k.get("list", {}).get("warm_median", {})
                grid_wm = views_100k.get("grid", {}).get("warm_median", {})
                base_v = bm.get(key)
                list_v = list_wm.get(key)
                grid_v = grid_wm.get(key)
                delta = "n/a"
                if isinstance(base_v, (int, float)) and isinstance(grid_v, (int, float)):
                    if key in ("idle_cpu_percent_in_app",):
                        delta = f"{(grid_v - base_v):+.4f} pp"
                    elif base_v != 0:
                        delta = f"{(grid_v - base_v) / base_v * 100.0:+.1f}%"
                    else:
                        delta = f"{grid_v - base_v:+.3f}"
                lines.append(
                    f"| {title} | {fmt(base_v)} | {fmt(list_v)} | {fmt(grid_v)} | {delta} |"
                )
    lines.append("\n## Target comparison (ZF-04 / charter provisional targets)\n")
    lines.append("| Target | Provisional goal | Measured | Disposition |")
    lines.append("|---|---|---|---|")
    rows = []
    for size in sorted(summary["sizes"], key=lambda s: int(s)):
        for view in sorted(summary["sizes"][size]):
            rows.append((size, view, summary["sizes"][size][view]))
    warm_starts = [
        r[2]["warm_median"].get("startup_first_frame_ms") for r in rows
    ]
    warm_starts = [v for v in warm_starts if v is not None]
    lines.append(
        f"| Warm startup to first frame | < 300 ms | {max(warm_starts) if warm_starts else 'n/a'} ms worst warm median across views and sizes | {'MET' if warm_starts and max(warm_starts) < 300 else 'UNMET/SEE NOTE'} |"
    )
    cold = [(r[0], r[1], r[2]["first_run"]) for r in rows if r[2]["first_run"]]
    cold_txt = (
        ", ".join(
            f"{f['entries']} {view}: {f['startup_first_frame_ms']} ms" for _, view, f in cold
        )
        if cold
        else "n/a"
    )
    lines.append(
        f"| Cold startup to first frame | < 700 ms | not measurable without root page-cache drop; first-run after fixture creation: {cold_txt} | UNVERIFIED (cold cache not dropped) |"
    )
    first_rows_10k = [
        (r[1], r[2]["warm_median"].get("listing_first_rows_ms"))
        for r in rows
        if r[0] == "10000"
    ]
    fr_txt = (
        ", ".join(f"{view}: {v} ms" for view, v in first_rows_10k if v is not None)
        if first_rows_10k
        else "n/a"
    )
    lines.append(
        f"| First usable 10k batch | < 200 ms | {fr_txt} (first presented frame with rows, from scan request) | {'MET' if first_rows_10k and all(v is not None and v < 200 for _, v in first_rows_10k) else 'SEE NOTE'} |"
    )
    scroll_p95 = [r[2]["warm_median"].get("scroll_cpu_p95_ms") for r in rows]
    scroll_p95 = [v for v in scroll_p95 if isinstance(v, (int, float))]
    lines.append(
        f"| p95 input-to-render while scrolling | < 16.7 ms | CPU input-to-submit p95 worst warm median {max(scroll_p95) if scroll_p95 else 'n/a'} ms across list+grid (excludes swapchain acquire/vsync and compositor scanout) | {'MET (CPU metric)' if scroll_p95 and max(scroll_p95) < 16.7 else 'SEE NOTE'} |"
    )
    idle = []
    for _, _, s in rows:
        for f in s["all_runs"]:
            if isinstance(f["idle_cpu_percent_external"], (int, float)):
                idle.append(f["idle_cpu_percent_external"])
    inapp_idle = [
        r[2]["warm_median"].get("idle_cpu_percent_in_app") for r in rows
    ]
    inapp_idle = [v for v in inapp_idle if isinstance(v, (int, float))]
    lines.append(
        f"| Idle CPU | near zero | in-app max warm median {max(inapp_idle) if inapp_idle else 'n/a'}%; external max sample {max(idle) if idle else 'n/a'}% (10 ms tick granularity) over 3 s idle window after 500 ms settle | {'MET (in-app steady idle < 0.1%)' if inapp_idle and max(inapp_idle) < 0.1 else 'SEE NOTE'} |"
    )
    rss_worst = []
    hwm_worst = []
    for size, view, s in rows:
        for f in s["all_runs"]:
            if isinstance(f["rss_idle_kb"], (int, float)):
                rss_worst.append((int(size), view, f["rss_idle_kb"] / 1024.0))
            if isinstance(f["vm_hwm_kb"], (int, float)):
                hwm_worst.append((int(size), view, f["vm_hwm_kb"] / 1024.0))
    rw = max(rss_worst, key=lambda x: x[2]) if rss_worst else None
    hw_row = max(hwm_worst, key=lambda x: x[2]) if hwm_worst else None
    lines.append(
        f"| Idle RSS | < 100 MB excluding GPU allocations | idle VmRSS worst {rw[2]:.1f} MB at {rw[0]} entries ({rw[1]}); peak VmHWM during scan {hw_row[2]:.1f} MB ({hw_row[1]}, shared GPU/process mappings included, GPU-only not isolatable) | {'MET (idle VmRSS)' if rw and rw[2] < 100 else 'UNMET/SEE NOTE'} |"
    )
    lines.append(
        "\nNotes: The display is a 1920x1080 monitor at Hyprland scale 1.5 (1280x720 logical); "
        "the benchmark window is tiled by Hyprland and the fixture lives on tmpfs. The renderer "
        "prefers Mailbox when offered, so `total_ms` covers scene rebuild, acquire, GPU submit and "
        "the present call, not compositor scanout; `cpu_input_to_submit_ms` is the input-to-submit "
        "CPU work. Grid scroll steps use grid-row pages; scene rebuild stays virtualized to visible "
        "cards. Cold-cache startup requires dropping the kernel page cache (root) and remains "
        "unverified here. External idle CPU is read from /proc tick counters (10 ms granularity), "
        "hence the in-app getrusage figure is the finer steady-state measure."
    )
    return "\n".join(lines) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/release/zet-files")
    parser.add_argument("--out", default="docs/evidence/benchmarks")
    parser.add_argument("--sizes", default="1000,10000,100000")
    parser.add_argument("--views", default="list")
    parser.add_argument("--warm-runs", type=int, default=3)
    parser.add_argument("--keep-fixtures", action="store_true")
    parser.add_argument("--baseline-summary", default=None)
    args = parser.parse_args()

    binary = Path(args.binary).resolve()
    if not binary.exists():
        print(f"binary not found: {binary}; run cargo build --release", file=sys.stderr)
        return 1
    out_dir = Path(args.out).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    sizes = [int(s) for s in args.sizes.split(",")]
    views = [v.strip() for v in args.views.split(",") if v.strip()]
    if any(v not in ("list", "grid") for v in views):
        print("--views accepts only list and grid", file=sys.stderr)
        return 2
    baseline = None
    if args.baseline_summary:
        baseline = json.loads(Path(args.baseline_summary).read_text())
    tmp_root = Path(tempfile.mkdtemp(prefix="zet-files-bench-"))
    all_runs: dict[str, dict[str, list[dict]]] = {}
    hw: dict = {}
    try:
        for count in sizes:
            print(f"== creating fixture with {count} files (+ sub/100) in {tmp_root}", flush=True)
            fixture = make_fixture(tmp_root, count)
            subprocess.run(["sync"], check=False)
            if not hw:
                hw = hardware_info(binary, fixture)
            all_runs[str(count)] = {}
            for view in views:
                runs: list[dict] = []
                for rep in range(args.warm_runs + 1):
                    label = "first-run" if rep == 0 else f"warm-{rep}"
                    out_json = out_dir / f"raw-{count}-{view}-{label}.json"
                    cfg_dir = tmp_root / f"cfg-{count}-{view}-{rep}"
                    print(f"== running {count} {view} {label}", flush=True)
                    run = run_once(
                        binary, fixture, out_json, label, view=view, config_dir=cfg_dir
                    )
                    run["run"]["repeat"] = rep
                    out_json.write_text(json.dumps(run, indent=2) + "\n")
                    runs.append(run)
                all_runs[str(count)][view] = runs
            # Free fixture before the next (larger) one to keep disk usage bounded.
            if not args.keep_fixtures:
                shutil.rmtree(fixture, ignore_errors=True)
    finally:
        if not args.keep_fixtures:
            shutil.rmtree(tmp_root, ignore_errors=True)

    summary = build_summary(all_runs)
    baseline_label = "baseline"
    if args.baseline_summary:
        lower = str(args.baseline_summary).lower()
        for phase in ("zf04", "zf03", "zf02", "zf01", "zf00"):
            if phase in lower:
                baseline_label = f"ZF-{phase[2:]} baseline"
                break
        else:
            baseline_label = Path(args.baseline_summary).parent.name or "baseline"
    result = {
        "hardware": hw,
        "method": __doc__,
        "views": views,
        "baseline_summary": args.baseline_summary,
        "baseline_label": baseline_label,
        "summary": summary,
    }
    (out_dir / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    (out_dir / "SUMMARY.md").write_text(
        markdown(summary, hw, baseline, baseline_label)
    )
    print(f"wrote {out_dir / 'summary.json'} and {out_dir / 'SUMMARY.md'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
