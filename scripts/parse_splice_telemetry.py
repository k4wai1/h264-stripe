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
    r"(?:\s+n_edit=(\d+)\s+rss_dec_total_mb=([0-9.]+))?"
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
    ap.add_argument("--chunks-per-loop", type=int, default=0)
    ap.add_argument("--expect-chunks", type=int, default=None)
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
                    "n_edit": int(m.group(8)) if m.group(8) is not None else None,
                    "rss_dec_total_mb": float(m.group(9)) if m.group(9) is not None else None,
                })
    summary = {"chunks": len(rows)}
    if args.expect_chunks is not None and len(rows) != args.expect_chunks:
        print(
            f"telemetry: chunks={len(rows)} != esperados {args.expect_chunks}",
            file=sys.stderr,
        )
        return 1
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
        if args.chunks_per_loop > 0:
            cpl = args.chunks_per_loop
            groups = []
            for start in range(0, len(rows), cpl):
                part = rows[start:start + cpl]
                enc = [r["encode_ms"] for r in part]
                groups.append({
                    "loop": len(groups) + 1,
                    "chunks": len(part),
                    "encode_ms_mean": statistics.fmean(enc),
                    "encode_ms_median": statistics.median(enc),
                    "encode_ms_max": max(enc),
                    "bytes": sum(r["bytes"] for r in part),
                })
            means = [g["encode_ms_mean"] for g in groups]
            medians = [g["encode_ms_median"] for g in groups]
            steps = [abs(means[i] - means[i - 1]) for i in range(1, len(means))]
            summary["loops"] = {
                "count": len(groups),
                "chunks_per_loop": cpl,
                "encode_ms_mean_per_loop": means,
                "encode_ms_median_per_loop": medians,
                "first_mean": means[0],
                "last_mean": means[-1],
                "drift_last_minus_first": means[-1] - means[0],
                "median_drift_last_minus_first": medians[-1] - medians[0],
                "range_max_minus_min": max(means) - min(means),
                "max_abs_step": max(steps) if steps else 0.0,
                "median_of_loop_means": statistics.median(means),
                "groups": groups,
            }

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
    if "loops" in summary:
        lp = summary["loops"]
        print(
            "loops: count={} chunks_per_loop={} mean_first={:.2f} mean_last={:.2f} "
            "drift_last_minus_first={:.2f} median_drift_last_minus_first={:.2f} "
            "range={:.2f} max_step={:.2f} median_of_means={:.2f}".format(
                lp["count"], lp["chunks_per_loop"], lp["first_mean"], lp["last_mean"],
                lp["drift_last_minus_first"], lp["median_drift_last_minus_first"],
                lp["range_max_minus_min"], lp["max_abs_step"],
                lp["median_of_loop_means"],
            )
        )
        print(
            "loops.encode_ms_mean=" + ",".join(f"{v:.2f}" for v in lp["encode_ms_mean_per_loop"])
        )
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
