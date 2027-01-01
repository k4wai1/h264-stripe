#!/usr/bin/env python3
"""Ejecuta un comando y muestrea RSS/PSS del árbol de procesos Linux.

Uso:
  python3 scripts/monitor_proc_tree.py --interval-ms 5 --report out.json -- \
      target/release/h264-stripe splice ...

Escribe un JSON con RSS/PSS pico, mediana, p95, último valor, ratio
pico/mediana (estabilidad) y wall. El comando hereda stdout/stderr.
"""
import argparse
import json
import os
import statistics
import subprocess
import sys
import time


def read_children(pid):
    try:
        with open(f"/proc/{pid}/task/{pid}/children", "r", encoding="ascii") as f:
            return [int(x) for x in f.read().split()]
    except (FileNotFoundError, ProcessLookupError, ValueError, PermissionError):
        return []


def tree_pids(root):
    out = []
    stack = [root]
    seen = set()
    while stack:
        pid = stack.pop()
        if pid in seen:
            continue
        seen.add(pid)
        out.append(pid)
        stack.extend(read_children(pid))
    return out


def proc_rss_pss(pid):
    rss = 0
    pss = 0
    try:
        with open(f"/proc/{pid}/status", "r", encoding="ascii", errors="replace") as f:
            for line in f:
                if line.startswith("VmRSS:"):
                    parts = line.split()
                    if len(parts) >= 2:
                        rss = int(parts[1])
                    break
    except (FileNotFoundError, ProcessLookupError, PermissionError, ValueError):
        return 0, 0
    try:
        with open(f"/proc/{pid}/smaps_rollup", "r", encoding="ascii", errors="replace") as f:
            for line in f:
                if line.startswith("Pss:"):
                    parts = line.split()
                    if len(parts) >= 2:
                        pss = int(parts[1])
                    break
    except (FileNotFoundError, ProcessLookupError, PermissionError, ValueError):
        pass
    return rss, pss


def pct(sorted_vals, p):
    if not sorted_vals:
        return 0
    idx = int(round((len(sorted_vals) - 1) * p))
    return sorted_vals[idx]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--interval-ms", type=float, default=5.0)
    ap.add_argument("--report", default=None)
    ap.add_argument("cmd", nargs=argparse.REMAINDER)
    args = ap.parse_args()
    cmd = args.cmd
    if cmd and cmd[0] == "--":
        cmd = cmd[1:]
    if not cmd:
        raise SystemExit("falta comando tras --")

    t0 = time.monotonic()
    proc = subprocess.Popen(cmd)
    rss_samples = []
    pss_samples = []
    interval = max(args.interval_ms, 0.5) / 1000.0
    while True:
        pids = tree_pids(proc.pid)
        rss = 0
        pss = 0
        for pid in pids:
            r, p = proc_rss_pss(pid)
            rss += r
            pss += p
        if rss or pss:
            rss_samples.append(rss)
            pss_samples.append(pss)
        if proc.poll() is not None:
            break
        time.sleep(interval)
    rc = proc.wait()
    wall = time.monotonic() - t0

    def stats(vals):
        if not vals:
            return {
                "peak_kb": 0, "median_kb": 0, "p95_kb": 0, "last_kb": 0,
                "peak_over_median": 0.0, "samples": 0,
            }
        sv = sorted(vals)
        peak = sv[-1]
        med = statistics.median(sv)
        return {
            "peak_kb": peak,
            "median_kb": med,
            "p95_kb": pct(sv, 0.95),
            "last_kb": vals[-1],
            "peak_over_median": (peak / med) if med else 0.0,
            "samples": len(vals),
        }

    report = {
        "command": cmd,
        "exit_code": rc,
        "wall_s": wall,
        "interval_ms": args.interval_ms,
        "rss": stats(rss_samples),
        "pss": stats(pss_samples),
    }
    if args.report:
        os.makedirs(os.path.dirname(os.path.abspath(args.report)), exist_ok=True)
        with open(args.report, "w", encoding="utf-8") as f:
            json.dump(report, f, indent=2, sort_keys=True)
            f.write("\n")
    print(
        "monitor: rc={rc} wall={wall:.3f}s rss_peak={rp}kB rss_med={rm}kB "
        "rss_peak/med={rr:.2f} pss_peak={pp}kB pss_med={pm}kB pss_peak/med={pr:.2f} samples={ns}".format(
            rc=rc, wall=wall,
            rp=report["rss"]["peak_kb"], rm=report["rss"]["median_kb"], rr=report["rss"]["peak_over_median"],
            pp=report["pss"]["peak_kb"], pm=report["pss"]["median_kb"], pr=report["pss"]["peak_over_median"],
            ns=report["rss"]["samples"],
        ),
        file=sys.stderr,
    )
    return rc


if __name__ == "__main__":
    sys.exit(main())
