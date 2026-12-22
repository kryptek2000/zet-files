#!/usr/bin/env python3
"""ZF-04-F1 concurrent preview + thumbnail + dual-pane resource measurement.

Runs the release application in a disposable nested headless Sway session
(software GL llvmpipe) with isolated config/state/Trash/cache, a heavy grid
folder (large images) and a heavy parent folder for the second Commander pane.
While sampling /proc for the application and all descendant processes, it
selects the first grid card, opens ZET Lens (preview worker) and toggles ZET
Commander (second scan client/pane), then records peak RSS/threads/worker
concurrency/limits. This is a resource measurement, not a performance
optimization claim.

Usage:
  python3 tools/bench/bench_zf04_f1_concurrency.py \
      --binary target/release/zet-files --out docs/evidence/zf04-f1/benchmarks/concurrency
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
import threading
import time
from pathlib import Path

from PIL import Image, ImageDraw

FIXED_MTIME = 1767225600


def sh(cmd: list[str]) -> str:
    try:
        return subprocess.check_output(cmd, text=True, stderr=subprocess.STDOUT).strip()
    except Exception:
        return ""


def make_fixture(base: Path) -> tuple[Path, Path]:
    ws = base / "workspace"
    left = ws / "Left"
    media = left / "Media"
    media.mkdir(parents=True, exist_ok=True)
    for i in range(12):
        img = Image.new("RGB", (3200, 2400), (24 + i * 3, 30, 34))
        draw = ImageDraw.Draw(img)
        for band in range(0, 3200, 160):
            color = ((band // 8 + i * 17) % 256, (band // 12 + 40) % 256, (140 - i * 7) % 256)
            draw.rectangle((band, 0, band + 80, 2400), fill=color)
        draw.rectangle((20, 20, 3180, 2380), outline=(235, 219, 178), width=8)
        draw.text((60, 60), f"ZF-04-F1 concurrent fixture #{i}", fill=(240, 232, 200))
        path = media / f"large-{i:02d}.png"
        img.save(path, compress_level=1)
        os.utime(path, (FIXED_MTIME, FIXED_MTIME))
    # Heavy parent for the inactive Commander pane (scanned by the second
    # generation-tagged ScanClient while thumbnails/preview are active).
    for i in range(900):
        p = left / f"filler-{i:04d}.txt"
        p.write_text(f"filler {i}\n")
    return ws, media


def direct_children(pid: int) -> list[int]:
    out: list[int] = []
    try:
        for task in os.listdir(f"/proc/{pid}/task"):
            try:
                text = Path(f"/proc/{pid}/task/{task}/children").read_text().strip()
            except Exception:
                continue
            for tok in text.split():
                try:
                    out.append(int(tok))
                except ValueError:
                    pass
    except Exception:
        pass
    return out


def descendants(root_pid: int) -> list[int]:
    seen = {root_pid}
    order = [root_pid]
    idx = 0
    while idx < len(order):
        for child in direct_children(order[idx]):
            if child not in seen:
                seen.add(child)
                order.append(child)
        idx += 1
    return order


def read_status(pid: int) -> dict:
    info: dict = {}
    try:
        for line in Path(f"/proc/{pid}/status").read_text().splitlines():
            key, _, value = line.partition(":")
            if key in (
                "VmRSS",
                "VmHWM",
                "VmSize",
                "Threads",
                "Seccomp",
                "Seccomp_filters",
                "NoNewPrivs",
                "PPid",
            ):
                info[key] = value.strip()
    except Exception:
        return {}
    for key in ("VmRSS", "VmHWM", "VmSize"):
        if key in info:
            try:
                info[key + "_kb"] = int(info[key].split()[0])
            except Exception:
                pass
    for key in ("Threads", "Seccomp", "Seccomp_filters", "NoNewPrivs"):
        if key in info:
            try:
                info[key] = int(info[key])
            except Exception:
                pass
    try:
        cmdline = Path(f"/proc/{pid}/cmdline").read_bytes().replace(b"\x00", b" ").decode(errors="replace").strip()
    except Exception:
        cmdline = ""
    info["cmdline"] = cmdline
    return info


def read_limits(pid: int) -> dict:
    out: dict = {}
    try:
        for line in Path(f"/proc/{pid}/limits").read_text().splitlines():
            if any(k in line for k in ("Max cpu time", "Max address space", "Max file size", "Max open files", "Max core file size")):
                parts = line.split(None, 1)
                # Parse "Max cpu time              unlimited            unlimited            seconds"
                name = line[:25].strip()
                if name in ("Max cpu time", "Max address space", "Max file size", "Max open files", "Max core file size"):
                    vals = line[25:].split()
                    out[name] = {"soft": vals[0] if len(vals) > 0 else "?", "hard": vals[1] if len(vals) > 1 else "?"}
    except Exception:
        pass
    return out


def sample_loop(root_pid: int, stop: threading.Event, result: dict) -> None:
    limits_by_pid: dict[int, dict] = {}
    worker_status: dict[str, dict] = {}
    peak = {
        "samples": 0,
        "peak_combined_rss_kb": 0,
        "peak_app_rss_kb": 0,
        "peak_app_hwm_kb": 0,
        "peak_child_rss_kb": 0,
        "peak_child_hwm_kb": 0,
        "peak_app_threads": 0,
        "peak_descendants": 0,
        "peak_preview_workers": 0,
        "peak_thumbnail_workers": 0,
        "samples_with_preview_and_thumbnail": 0,
        "samples_with_dual_pane_and_workers": 0,
        "worker_observations": {},
    }
    while not stop.is_set():
        pids = descendants(root_pid)
        app = None
        children = []
        for pid in pids:
            st = read_status(pid)
            if not st:
                continue
            if pid == root_pid:
                app = st
            else:
                children.append((pid, st))
        if app is None:
            time.sleep(0.005)
            continue
        preview = [c for c in children if "--preview-worker" in c[1].get("cmdline", "")]
        thumb = [c for c in children if "--thumbnail-worker" in c[1].get("cmdline", "")]
        combined = app.get("VmRSS_kb", 0) + sum(c[1].get("VmRSS_kb", 0) for c in children)
        peak["samples"] += 1
        peak["peak_combined_rss_kb"] = max(peak["peak_combined_rss_kb"], combined)
        peak["peak_app_rss_kb"] = max(peak["peak_app_rss_kb"], app.get("VmRSS_kb", 0))
        peak["peak_app_hwm_kb"] = max(peak["peak_app_hwm_kb"], app.get("VmHWM_kb", 0))
        peak["peak_app_threads"] = max(peak["peak_app_threads"], app.get("Threads", 0))
        peak["peak_descendants"] = max(peak["peak_descendants"], len(children))
        peak["peak_preview_workers"] = max(peak["peak_preview_workers"], len(preview))
        peak["peak_thumbnail_workers"] = max(peak["peak_thumbnail_workers"], len(thumb))
        if preview and thumb:
            peak["samples_with_preview_and_thumbnail"] += 1
        if preview and thumb and len(children) >= 2:
            peak["samples_with_dual_pane_and_workers"] += 1
        for kind, group in (("preview", preview), ("thumbnail", thumb)):
            for pid, st in group:
                peak["peak_child_rss_kb"] = max(peak["peak_child_rss_kb"], st.get("VmRSS_kb", 0))
                peak["peak_child_hwm_kb"] = max(peak["peak_child_hwm_kb"], st.get("VmHWM_kb", 0))
                if pid not in limits_by_pid:
                    limits_by_pid[pid] = read_limits(pid)
                obs = worker_status.setdefault(kind, {})
                for key in ("Seccomp", "Seccomp_filters", "NoNewPrivs", "Threads"):
                    if key in st:
                        obs[key] = max(obs.get(key, 0), st[key])
                obs["limits"] = limits_by_pid[pid]
                obs["peak_rss_kb"] = max(obs.get("peak_rss_kb", 0), st.get("VmRSS_kb", 0))
                obs["peak_hwm_kb"] = max(obs.get("peak_hwm_kb", 0), st.get("VmHWM_kb", 0))
                obs["max_concurrent"] = max(
                    obs.get("max_concurrent", 0),
                    len(preview) if kind == "preview" else len(thumb),
                )
        time.sleep(0.01)
    peak["worker_observations"] = worker_status
    result.update(peak)


def wait_log(path: Path, needle: str, timeout: float) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            if needle in path.read_text(errors="replace"):
                return True
        except Exception:
            pass
        time.sleep(0.03)
    return False


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/release/zet-files")
    parser.add_argument("--out", default="docs/evidence/zf04-f1/benchmarks/concurrency")
    parser.add_argument("--keep-fixtures", action="store_true")
    args = parser.parse_args()
    binary = Path(args.binary).resolve()
    if not binary.is_file():
        print(f"missing binary: {binary}", file=sys.stderr)
        return 1
    for tool in ("sway", "swaymsg", "wtype"):
        if not shutil.which(tool):
            print(f"missing tool: {tool}", file=sys.stderr)
            return 1
    out_dir = Path(args.out).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    base = Path(tempfile.mkdtemp(prefix="zet-zf04-f1-concurrency-"))
    sway_pid = None
    app_pid = None
    try:
        ws, media = make_fixture(base)
        for sub in ("rt", "config", "state", "trash", "cache"):
            (base / sub).mkdir(parents=True, exist_ok=True)
        os.chmod(base / "rt", 0o700)
        os.chmod(base / "trash", 0o700)
        (base / "sway.conf").write_text("output * resolution 1440x900\nxwayland disable\nbar { mode invisible }\nfocus_follows_mouse no\n")
        env = os.environ.copy()
        env["XDG_RUNTIME_DIR"] = str(base / "rt")
        env["WLR_BACKENDS"] = "headless"
        env["WLR_LIBINPUT_NO_DEVICES"] = "1"
        env["WLR_RENDERER"] = "pixman"
        env["WLR_HEADLESS_OUTPUTS"] = "1"
        sway_log = (base / "sway.log").open("w")
        sway_pid = subprocess.Popen(["setsid", "sway", "-c", str(base / "sway.conf")], env=env, stdout=sway_log, stderr=sway_log)
        socks = []
        for _ in range(100):
            socks = list((base / "rt").glob("sway-ipc.*.sock"))
            if socks:
                break
            time.sleep(0.05)
        if not socks:
            raise RuntimeError("sway did not start")
        env["SWAYSOCK"] = str(socks[0])
        waylands = list((base / "rt").glob("wayland-*"))
        if not waylands:
            raise RuntimeError("sway wayland socket missing")
        env["WAYLAND_DISPLAY"] = waylands[0].name
        app_log = base / "app.log"
        log_file = app_log.open("w")
        app_env = env.copy()
        app_env.update(
            {
                "ZET_FILES_CONFIG_DIR": str(base / "config"),
                "ZET_FILES_STATE_DIR": str(base / "state"),
                "ZET_FILES_TRASH_DIR": str(base / "trash"),
                "ZET_FILES_CACHE_DIR": str(base / "cache"),
                "WGPU_BACKEND": "gl",
            }
        )
        result: dict = {}
        stop = threading.Event()
        sampler = None
        started = time.monotonic()
        app_pid = subprocess.Popen(
            [str(binary), "--window-size", "1280x800", "--view", "grid", str(media)],
            env=app_env,
            stdout=log_file,
            stderr=log_file,
        ).pid
        sampler = threading.Thread(target=sample_loop, args=(app_pid, stop, result), daemon=True)
        sampler.start()
        if not wait_log(app_log, "first frame presented", 20.0):
            raise RuntimeError("app did not present first frame")
        # Wait until the media scan completes and the grid starts requesting
        # visible thumbnails.
        deadline = time.time() + 10.0
        while time.time() < deadline:
            text = app_log.read_text(errors="replace")
            if "items ·" in text or " items |" in text or "status: 13 items" in text:
                break
            time.sleep(0.03)
        time.sleep(0.08)
        def send(*keys: str) -> None:
            subprocess.run(["wtype", *keys], env=env, timeout=10, check=True)
        send("-s", "120", "-k", "Down")
        send("-s", "120", "-k", "space")
        send("-s", "120", "-M", "ctrl", "-k", "backslash", "-m", "ctrl")
        overlap_deadline = time.time() + 12.0
        while time.time() < overlap_deadline:
            if result.get("samples_with_preview_and_thumbnail", 0) > 3:
                break
            time.sleep(0.05)
        time.sleep(0.8)
        stop.set()
        sampler.join(timeout=2)
        session_file = base / "config" / "session.json"
        session = json.loads(session_file.read_text()) if session_file.exists() else {}
        commander = session.get("commander") or {}
        cache_files = list((base / "cache").rglob("*.png"))
        elapsed = time.monotonic() - started
        subprocess.run(
            ["swaymsg", '[app_id="org.zetfiles.ZetFiles"] kill'],
            env=env,
            timeout=10,
            capture_output=True,
        )
        raw = {
            "date_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            "binary": str(binary),
            "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
            "platform": platform.platform(),
            "kernel": platform.release(),
            "compositor": f"nested headless Sway ({sh(['sway', '--version']).splitlines()[0] if sh(['sway', '--version']) else 'unknown'})",
            "renderer": "WGPU_BACKEND=gl (llvmpipe software GL under headless wlroots)",
            "isolation": "disposable fixture and ZET_FILES_CONFIG_DIR/STATE_DIR/TRASH_DIR/CACHE_DIR under temp dir",
            "fixture": {
                "media_images": 12,
                "media_dimensions": "3200x2400 PNG",
                "parent_filler_files": 900,
                "dual_pane_commander_enabled": bool(commander.get("enabled")),
                "thumbnail_cache_files": len(cache_files),
            },
            "elapsed_seconds": round(elapsed, 3),
            "sampling_interval_ms": 10,
            **result,
        }
        (out_dir / "raw.json").write_text(json.dumps(raw, indent=2) + "\n")
        lines = [
            "# ZF-04-F1 concurrent preview / thumbnail / dual-pane resource sample",
            "",
            f"- Date (UTC): {raw['date_utc']}",
            f"- Binary SHA-256: `{raw['binary_sha256']}`",
            f"- Environment: {raw['platform']}; kernel {raw['kernel']}; {raw['compositor']}; {raw['renderer']}",
            f"- Isolation: {raw['isolation']}",
            f"- Fixture: {raw['fixture']}",
            f"- Samples ({raw['sampling_interval_ms']} ms interval): {raw['samples']}; elapsed {raw['elapsed_seconds']} s",
            "",
            "| Metric | Measured |",
            "|---|---:|",
            f"| Peak combined RSS (app + descendant workers) | {raw['peak_combined_rss_kb']/1024:.1f} MB |",
            f"| Peak app RSS / VmHWM | {raw['peak_app_rss_kb']/1024:.1f} / {raw['peak_app_hwm_kb']/1024:.1f} MB |",
            f"| Peak child worker RSS / VmHWM | {raw['peak_child_rss_kb']/1024:.1f} / {raw['peak_child_hwm_kb']/1024:.1f} MB |",
            f"| Peak app threads / descendant processes | {raw['peak_app_threads']} / {raw['peak_descendants']} |",
            f"| Peak concurrent preview / thumbnail workers | {raw['peak_preview_workers']} / {raw['peak_thumbnail_workers']} |",
            f"| Samples with preview + thumbnail concurrently | {raw['samples_with_preview_and_thumbnail']} |",
            f"| Samples with dual-pane Commander + active workers | {raw['samples_with_dual_pane_and_workers']} |",
            f"| Commander enabled / thumbnail cache files | {raw['fixture']['dual_pane_commander_enabled']} / {raw['fixture']['thumbnail_cache_files']} |",
            "",
            "Worker observations (first observed child limits/status):",
        ]
        for kind, obs in (raw.get("worker_observations") or {}).items():
            lines.append(
                f"- {kind}: max_concurrent={obs.get('max_concurrent')} peak_rss={obs.get('peak_rss_kb', 0)/1024:.1f} MB "
                f"peak_hwm={obs.get('peak_hwm_kb', 0)/1024:.1f} MB Seccomp={obs.get('Seccomp')} "
                f"Seccomp_filters={obs.get('Seccomp_filters')} NoNewPrivs={obs.get('NoNewPrivs')} limits={obs.get('limits')}"
            )
        lines += [
            "",
            "Notes: nested headless Sway uses software GL llvmpipe, so the app RSS includes software GPU/GL",
            "allocations and is not directly comparable to the native Vulkan idle-RSS benchmark. Values are a",
            "single concurrent resource sample for the focused repair, not a general performance optimization claim.",
        ]
        md = "\n".join(lines) + "\n"
        (out_dir / "SUMMARY.md").write_text(md)
        (out_dir / "summary.json").write_text(json.dumps(raw, indent=2) + "\n")
        print(md)
        return 0
    finally:
        try:
            if app_pid:
                os.kill(app_pid, 15)
        except Exception:
            pass
        if sway_pid:
            try:
                sway_pid.terminate()
                sway_pid.wait(timeout=2)
            except Exception:
                pass
        if not args.keep_fixtures:
            shutil.rmtree(base, ignore_errors=True)
        else:
            print(f"kept fixture under {base}")


if __name__ == "__main__":
    raise SystemExit(main())
