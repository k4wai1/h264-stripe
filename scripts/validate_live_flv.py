#!/usr/bin/env python3
import argparse
import json
import re
import statistics
import subprocess
import sys


def run(cmd):
    return subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)


def fail(msg):
    print(f"FAIL: {msg}")
    sys.exit(1)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("flv")
    ap.add_argument("telemetry")
    ap.add_argument("--expected-seconds", type=float, required=True)
    ap.add_argument("--expected-loops", type=int, required=True)
    ap.add_argument("--wall", type=float, default=None)
    args = ap.parse_args()

    # 1. Decode limpio.
    dec = run(["ffmpeg", "-v", "error", "-i", args.flv, "-f", "null", "-"])
    if dec.returncode != 0 or dec.stderr.strip():
        fail(f"decode no limpio: rc={dec.returncode} stderr={dec.stderr!r}")
    print("decode: OK (stderr vacío)")

    # 2. ffprobe streams/formato.
    pr = run(["ffprobe", "-v", "error", "-show_entries",
              "format=duration,size,bit_rate:stream=index,codec_name,codec_type,width,height,r_frame_rate,sample_rate,channels,bit_rate",
              "-of", "json", args.flv])
    if pr.returncode != 0:
        fail(f"ffprobe falló: {pr.stderr}")
    meta = json.loads(pr.stdout)
    streams = meta["streams"]
    vids = [s for s in streams if s["codec_type"] == "video"]
    auds = [s for s in streams if s["codec_type"] == "audio"]
    if len(vids) != 1 or vids[0]["codec_name"] != "h264":
        fail(f"se esperaba 1 pista h264, hay {vids}")
    if len(auds) != 1 or auds[0]["codec_name"] != "aac":
        fail(f"se esperaba 1 pista aac, hay {auds}")
    v, a, fmt = vids[0], auds[0], meta["format"]
    if (v.get("width"), v.get("height"), v.get("r_frame_rate")) != (1280, 720, "24/1"):
        fail(f"vídeo inesperado: {v}")
    if (str(a.get("sample_rate")), int(a.get("channels", 0))) != ("44100", 2):
        fail(f"audio inesperado: {a}")
    duration = float(fmt["duration"])
    size = int(fmt["size"])
    bitrate = float(fmt["bit_rate"])
    if abs(duration - args.expected_seconds) > 0.25:
        fail(f"duración {duration:.3f}s != esperada {args.expected_seconds:.3f}s")
    if not (1_850_000 <= bitrate <= 2_020_000):
        fail(f"bitrate {bitrate:.0f} fuera de 1.85–2.02 Mbps")
    print(f"streams: h264 1280x720 24fps + aac 44100 stereo; duration={duration:.3f}s size={size} bytes bitrate={bitrate:.0f} bps ({bitrate/1e6:.3f} Mbps)")

    # 3. Paquetes: PTS monótonos y keyframes exactos.
    pk = run(["ffprobe", "-v", "error", "-show_entries", "packet=stream_index,pts_time,dts_time,flags", "-of", "csv=p=0", args.flv])
    if pk.returncode != 0:
        fail(f"ffprobe packets falló: {pk.stderr}")
    last_pts = {}
    last_dts = {}
    video_packets = 0
    key_times = []
    for line in pk.stdout.strip().splitlines():
        parts = line.split(",")
        if len(parts) < 4:
            continue
        si = int(parts[0])
        pts = float(parts[1])
        dts = float(parts[2])
        flags = parts[3]
        if si in last_pts and pts < last_pts[si] - 1e-6:
            fail(f"PTS no monótono stream {si}: {pts} < {last_pts[si]}")
        if si in last_dts and dts < last_dts[si] - 1e-6:
            fail(f"DTS no monótono stream {si}: {dts} < {last_dts[si]}")
        last_pts[si] = pts
        last_dts[si] = dts
        if si == 0:
            video_packets += 1
            if "K" in flags:
                key_times.append(pts)
    expected_keys = int((args.expected_seconds - 1e-6) // 2) + 1
    if len(key_times) != expected_keys:
        fail(f"keyframes {len(key_times)} != esperados {expected_keys}: {key_times[:5]} ... {key_times[-3:]}")
    if abs(key_times[0]) > 0.0011:
        fail(f"primer keyframe en {key_times[0]:.3f}s, se esperaba 0.000s")
    bad_intervals = []
    for i in range(1, len(key_times)):
        iv = key_times[i] - key_times[i - 1]
        if abs(iv - 2.0) > 0.0011:
            bad_intervals.append((i, iv))
    if bad_intervals:
        fail(f"intervalos de keyframe no exactos: {bad_intervals[:5]}")
    print(f"keyframes: {len(key_times)} exactos en {key_times[0]:.3f}..{key_times[-1]:.3f}s, intervalo 2.000s; paquetes vídeo={video_packets}")

    # 4. Telemetría.
    pat = re.compile(
        r"^\[telemetry\] chunk=(\d+) encode_ms=([\d.]+) bytes=(\d+) chunk_kbps=([\d.]+) "
        r"rss_rust_mb=([\d.]+) rss_x264_mb=([\d.]+) rss_dec_mb=([\d.]+)"
        r"(?: n_edit=(\d+) rss_dec_total_mb=([\d.]+))?"
    )
    rows = []
    with open(args.telemetry, "r", encoding="utf-8", errors="replace") as f:
        for line in f:
            m = pat.match(line.strip())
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
    expected_chunks = args.expected_loops * 5
    if len(rows) != expected_chunks:
        fail(f"telemetría: {len(rows)} chunks != esperados {expected_chunks}")
    if [r["chunk"] for r in rows] != list(range(1, expected_chunks + 1)):
        fail("telemetría: numeración de chunks no consecutiva desde 1")
    enc = [r["encode_ms"] for r in rows]
    if max(enc) >= 2000.0:
        fail(f"encode_ms máximo {max(enc):.1f} >= 2000 ms")
    total_bytes = sum(r["bytes"] for r in rows)
    total_secs = len(rows) * 2.0
    video_kbps = total_bytes * 8.0 / total_secs / 1000.0
    print(f"telemetría: chunks={len(rows)} encode_ms mediana={statistics.median(enc):.1f} max={max(enc):.1f} (<2000); vídeo medio={video_kbps:.1f} kbps")
    for role in ("rss_rust_mb", "rss_x264_mb", "rss_dec_mb"):
        loop_avgs = []
        for li in range(args.expected_loops):
            vals = [r[role] for r in rows[li * 5:(li + 1) * 5]]
            loop_avgs.append(sum(vals) / len(vals))
        spread = max(loop_avgs) - min(loop_avgs)
        drift = loop_avgs[-1] - loop_avgs[0]
        print(f"{role}: loop1={loop_avgs[0]:.2f} último={loop_avgs[-1]:.2f} min={min(loop_avgs):.2f} max={max(loop_avgs):.2f} spread={spread:.2f} drift={drift:+.2f} MB")
        if spread > 8.0 or abs(drift) > 3.0:
            fail(f"{role} inestable entre loops (spread={spread:.2f}, drift={drift:+.2f})")

    # 5. Ritmo real.
    if args.wall is not None:
        speed = args.expected_seconds / args.wall if args.wall > 0 else 0.0
        fps = video_packets / args.wall if args.wall > 0 else 0.0
        print(f"ritmo: wall={args.wall:.3f}s speed={speed:.3f}x fps={fps:.2f}")
        if not (0.95 <= speed <= 1.05):
            fail(f"speed {speed:.3f}x fuera de 0.95–1.05x")
    print("VALIDACIÓN DRY-RUN OK")
    return 0


if __name__ == "__main__":
    sys.exit(main())
