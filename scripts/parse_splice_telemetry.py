#!/usr/bin/env python3
"""Resume el log `[telemetry]` de splice y el JSON de monitor_proc_tree.py.

Calcula estadísticas de encode_ms (min/mediana/p95/máx/primero/último y deriva
como último-primero, rango y máximo salto consecutivo) y RSS/PSS pico/mediana/
estabilidad. Uso:
  python3 scripts/parse_splice_telemetry.py \
      --telemetry-log run/stderr.log --monitor-json run/monitor.json \
      [--json-out run/summary.json]
"""
import argparse
import json
import re
import statistics
import sys

TELEM_RE = re.compile(
    r"\[telemetry\]\s+chunk=(\d+)\s+encode_ms=([0-9.]+)\s+bytes=(\d+)\s+"
    r"chunk_kbps=([0-9.]+)\s+rss_rust_mb=([0-9.]+)\s+"
    r"rss_x264_mb=([0-9.]+)\s+rss_dec_mb=([0-9.]+)"
)


def pct(sorted_vals, p):
    if not sorted_vals:
        return 0.0
    idx = int(round((len(sorted_vals) - 1) * p))
    return sorted_vals[idx]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--telemetry-log", required=True)
    ap.add_argument("--monitor-json", default=None)
    ap.add_argument("--json-out", default=None)
    args = ap.parse_args()

    rows = []
    with open(args.telemetry_log, "r", encoding="utf-8", errors="replace") as f:
        for line in f:
            m = TELEM_RE.search(line)
            if m:
                rows.append({
                    "chunk": int(m.group(1)),
                    "encode_ms": float(m.group(2)),
                    "bytes": int(m.group(3)),
                    "chunk_kbps": float(m.group(4)),
                    "rss_rust_mb": float(m.group(5)),
                    "rss_x264_mb": float(m.group(6)),
                    "rss_dec_mb": float(m.group(7)),
                })
    summary = {"chunks": len(rows)}
    if rows:
        enc = [r["encode_ms"] for r in rows]
        se = sorted(enc)
        deltas = [abs(enc[i] - enc[i - 1]) for i in range(1, len(enc))]
        summary["encode_ms"] = {
            "min": min(enc),
            "median": statistics.median(enc),
            "p95": pct(se, 0.95),
            "max": max(enc),
            "first": enc[0],
            "last": enc[-1],
            "drift_last_minus_first": enc[-1] - enc[0],
            "range_max_minus_min": max(enc) - min(enc),
            "max_abs_step": max(deltas) if deltas else 0.0,
            "mean": statistics.fmean(enc),
        }
        for key in ("rss_rust_mb", "rss_x264_mb", "rss_dec_mb"):
            vals = [r[key] for r in rows]
            summary[key] = {
                "max": max(vals),
                "median": statistics.median(vals),
                "first": vals[0],
                "last": vals[-1],
            }
        summary["bytes_total"] = sum(r["bytes"] for r in rows)

    if args.monitor_json:
        with open(args.monitor_json, "r", encoding="utf-8") as f:
            mon = json.load(f)
        summary["monitor"] = {
            "exit_code": mon.get("exit_code"),
            "wall_s": mon.get("wall_s"),
            "rss": mon.get("rss"),
            "pss": mon.get("pss"),
        }
        if mon.get("exit_code") not in (0, None):
            print(f"monitor exit_code={mon.get('exit_code')} != 0", file=sys.stderr)
            return 1

    if args.json_out:
        with open(args.json_out, "w", encoding="utf-8") as f:
            json.dump(summary, f, indent=2, sort_keys=True)
            f.write("\n")

    if rows:
        e = summary["encode_ms"]
        print(
            "telemetry: chunks={chunks} encode_ms min={mn:.2f} med={md:.2f} p95={p95:.2f} "
            "max={mx:.2f} first={first:.2f} last={last:.2f} drift={drift:.2f} "
            "range={rng:.2f} max_step={step:.2f}".format(
                chunks=summary["chunks"], mn=e["min"], md=e["median"], p95=e["p95"],
                mx=e["max"], first=e["first"], last=e["last"],
                drift=e["drift_last_minus_first"], rng=e["range_max_minus_min"],
                step=e["max_abs_step"],
            )
        )
    else:
        print("telemetry: sin líneas [telemetry]")
    if "monitor" in summary:
        m = summary["monitor"]
        rss = m.get("rss") or {}
        pss = m.get("pss") or {}
        print(
            "monitor: wall={:.3f}s rss_peak_kb={} rss_med_kb={} rss_peak/med={:.2f} "
            "pss_peak_kb={} pss_med_kb={} pss_peak/med={:.2f}".format(
                m.get("wall_s") or 0.0,
                rss.get("peak_kb", 0), rss.get("median_kb", 0),
                rss.get("peak_over_median", 0.0),
                pss.get("peak_kb", 0), pss.get("median_kb", 0),
                pss.get("peak_over_median", 0.0),
            )
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
