#!/usr/bin/env python3
"""Métricas de comparación/aislamiento para la validación local del slim decoder.

Subcomandos:
  compare --a A.h264 --b B.h264 --width W --height H
      Compara dos flujos H.264 decodificados con FFmpeg, frame a frame y byte a
      byte. Salida 0 solo si son idénticos (útil para baseline ffmpeg vs slim).

  iso --noop noop.h264 --edited edited.h264 --width W --height H \
      --stripe-y Y --stripe-h SH [--expect-frames N]
      Aislamiento en 8 zonas (top/bot, guard/estricta, Y/C) y deriva por GOP.
      Salida 0 solo si las 8 zonas tienen max_abs=0 y frames_con_diff=0.

  stream-check --input out.h264 --expect-frames 2880 --expect-keyframes 60 \
      --fps 24 --expect-key-interval-s 2.0
      Verifica decode limpio con `ffmpeg -v error -f null -`, cuenta frames y
      keyframes con ffprobe y comprueba que los keyframes empiezan en 0 y están
      espaciados exactamente el intervalo esperado (48 frames = 2 s a 24 fps).

Requiere `ffmpeg`/`ffprobe` locales (n6.1.6 para la validación del orquestador).
"""
import argparse
import math
import subprocess
import sys
from itertools import zip_longest

GOP = 48


def decode_frames(ffmpeg, path, w, h):
    frame_size = w * h * 3 // 2
    p = subprocess.Popen(
        [ffmpeg, "-v", "error", "-i", path, "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    while True:
        buf = bytearray()
        while len(buf) < frame_size:
            chunk = p.stdout.read(frame_size - len(buf))
            if not chunk:
                break
            buf.extend(chunk)
        if not buf:
            break
        if len(buf) != frame_size:
            p.kill()
            raise SystemExit(f"raw incompleto {len(buf)} != {frame_size} en {path}")
        yield bytes(buf)
    err = p.stderr.read().decode("utf-8", "replace").strip()
    rc = p.wait()
    if rc != 0 or err:
        raise SystemExit(f"decode {path}: rc={rc} stderr={err!r}")


def cmd_compare(args):
    frames = 0
    na = nb = 0
    max_abs = 0
    nz_frames = 0
    for fa, fb in zip_longest(
        decode_frames(args.ffmpeg, args.a, args.width, args.height),
        decode_frames(args.ffmpeg, args.b, args.width, args.height),
    ):
        if fa is not None:
            na += 1
        if fb is not None:
            nb += 1
        if fa is None or fb is None:
            continue
        frames += 1
        if fa != fb:
            nz_frames += 1
            for a, b in zip(fa, fb):
                d = abs(a - b)
                if d > max_abs:
                    max_abs = d
    if na != nb:
        raise SystemExit(f"número de frames distinto: {na} != {nb}")
    ok = max_abs == 0 and nz_frames == 0
    print(
        f"compare: frames={frames} frames_con_diff={nz_frames} max_abs={max_abs} "
        f"{'BIT_EXACT' if ok else 'DIFF'}"
    )
    return 0 if ok else 1


def cmd_iso(args):
    w, h, y, sh = args.width, args.height, args.stripe_y, args.stripe_h
    bot = y + sh
    cy = bot // 2
    specs = [
        ("top_guard_Y", False, y - 4, y),
        ("top_strict_Y", False, 0, y - 4),
        ("top_guard_C", True, y // 2 - 2, y // 2),
        ("top_strict_C", True, 0, y // 2 - 2),
        ("bot_guard_Y", False, bot, bot + 4),
        ("bot_strict_Y", False, bot + 4, h),
        ("bot_guard_C", True, cy, cy + 2),
        ("bot_strict_C", True, cy + 2, h // 2),
    ]
    stats = {n: {"max": 0, "nz": 0, "nf": 0, "n": 0, "sumsq": 0.0, "gops": []} for n, _, _, _ in specs}
    nframes = 0
    na = nb = 0
    cw, ch = w // 2, h // 2
    for fa, fb in zip_longest(
        decode_frames(args.ffmpeg, args.noop, w, h),
        decode_frames(args.ffmpeg, args.edited, w, h),
    ):
        if fa is not None:
            na += 1
        if fb is not None:
            nb += 1
        if fa is None or fb is None:
            continue
        frame_max = {n: 0 for n, _, _, _ in specs}
        for name, chroma, r0, r1 in specs:
            st = stats[name]
            if not chroma:
                for row in range(r0, r1):
                    sa = row * w
                    aa = fa[sa:sa + w]
                    bb = fb[sa:sa + w]
                    st["n"] += w
                    if aa != bb:
                        frame_max[name] = max(frame_max[name], max(abs(a - b) for a, b in zip(aa, bb)))
                        for av, bv in zip(aa, bb):
                            d = abs(av - bv)
                            if d:
                                st["max"] = max(st["max"], d)
                                st["nz"] += 1
                                st["sumsq"] += d * d
            else:
                for plane_off in (w * h, w * h + cw * ch):
                    for row in range(r0, r1):
                        sa = plane_off + row * cw
                        aa = fa[sa:sa + cw]
                        bb = fb[sa:sa + cw]
                        st["n"] += cw
                        if aa != bb:
                            frame_max[name] = max(frame_max[name], max(abs(a - b) for a, b in zip(aa, bb)))
                            for av, bv in zip(aa, bb):
                                d = abs(av - bv)
                                if d:
                                    st["max"] = max(st["max"], d)
                                    st["nz"] += 1
                                    st["sumsq"] += d * d
        for name, _, _, _ in specs:
            if frame_max[name] > 0:
                stats[name]["nf"] += 1
                stats[name]["gops"].append((nframes, frame_max[name]))
        nframes += 1
    print(f"frames={nframes} noop_frames={na} edited_frames={nb} gop={GOP}")
    ok = na == nb and nframes == na
    if args.expect_frames is not None:
        ok = ok and nframes == args.expect_frames
    for name, chroma, r0, r1 in specs:
        st = stats[name]
        exp = nframes * (r1 - r0) * (w if not chroma else w)
        mse = st["sumsq"] / st["n"] if st["n"] else 0.0
        psnr = "inf" if st["max"] == 0 else f"{10 * math.log10(255 * 255 / mse):.2f}"
        per_gop = []
        for g in range((nframes + GOP - 1) // GOP):
            gmax = 0
            for fi, fm in st["gops"]:
                if fi // GOP == g:
                    gmax = max(gmax, fm)
            per_gop.append(gmax)
        good = st["max"] == 0 and st["nf"] == 0 and st["nz"] == 0 and st["n"] == exp
        ok = ok and good
        print(
            f"{name}: max_abs={st['max']} frames_con_diff={st['nf']} nonzero={st['nz']} "
            f"samples={st['n']} expected={exp} PSNR={psnr} "
            f"max_abs_por_gop={'/'.join(map(str, per_gop))} drift={'no' if good else 'si'} "
            f"{'OK' if good else 'FAIL'}"
        )
    print("ALL_ZERO_8_ZONES" if ok else "FAILED")
    return 0 if ok else 1


def cmd_stream_check(args):
    dec = subprocess.run(
        [args.ffmpeg, "-v", "error", "-i", args.input, "-f", "null", "-"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    dec_err = dec.stderr.decode("utf-8", "replace").strip()
    decode_ok = dec.returncode == 0 and dec_err == ""
    pr = subprocess.run(
        [
            args.ffprobe, "-v", "error", "-f", "h264", "-select_streams", "v:0",
            "-show_frames", "-show_entries", "frame=key_frame",
            "-of", "csv=p=0", args.input,
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    probe_err = pr.stderr.strip()
    probe_ok = pr.returncode == 0 and probe_err == ""
    vals = []
    if probe_ok:
        for line in pr.stdout.splitlines():
            s = line.strip()
            if not s:
                continue
            vals.append(s.split(",")[0].strip())
    frames = len(vals)
    keys = [i for i, v in enumerate(vals) if v == "1"]
    key_count = len(keys)
    expected_interval_frames = round(args.fps * args.expect_key_interval_s)
    intervals = [b - a for a, b in zip(keys, keys[1:])]
    interval_s = [d / args.fps for d in intervals]
    first_key = keys[0] if keys else None
    intervals_ok = bool(intervals) and all(d == expected_interval_frames for d in intervals)
    ok = (
        decode_ok
        and probe_ok
        and frames == args.expect_frames
        and key_count == args.expect_keyframes
        and first_key == 0
        and intervals_ok
    )
    print(
        f"stream-check: input={args.input} decode_ok={decode_ok} decode_err={dec_err!r} "
        f"probe_ok={probe_ok} probe_err={probe_err!r} frames={frames} "
        f"keyframes={key_count} first_key_frame={first_key} "
        f"key_interval_frames={expected_interval_frames} "
        f"observed_interval_frames={sorted(set(intervals))} "
        f"observed_interval_s={[round(x, 6) for x in sorted(set(interval_s))]} "
        f"{'STREAM_OK' if ok else 'FAILED'}"
    )
    return 0 if ok else 1


def main():
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)

    c = sub.add_parser("compare")
    c.add_argument("--ffmpeg", default="ffmpeg")
    c.add_argument("--a", required=True)
    c.add_argument("--b", required=True)
    c.add_argument("--width", type=int, required=True)
    c.add_argument("--height", type=int, required=True)
    c.set_defaults(func=cmd_compare)

    i = sub.add_parser("iso")
    i.add_argument("--ffmpeg", default="ffmpeg")
    i.add_argument("--noop", required=True)
    i.add_argument("--edited", required=True)
    i.add_argument("--width", type=int, required=True)
    i.add_argument("--height", type=int, required=True)
    i.add_argument("--stripe-y", type=int, required=True)
    i.add_argument("--stripe-h", type=int, required=True)
    i.add_argument("--expect-frames", type=int, default=None)
    i.set_defaults(func=cmd_iso)

    s = sub.add_parser("stream-check")
    s.add_argument("--ffmpeg", default="ffmpeg")
    s.add_argument("--ffprobe", default="ffprobe")
    s.add_argument("--input", required=True)
    s.add_argument("--expect-frames", type=int, required=True)
    s.add_argument("--expect-keyframes", type=int, required=True)
    s.add_argument("--fps", type=float, default=24.0)
    s.add_argument("--expect-key-interval-s", type=float, default=2.0)
    s.set_defaults(func=cmd_stream_check)

    args = ap.parse_args()
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
