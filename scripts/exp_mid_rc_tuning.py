#!/usr/bin/env python3
"""Medición serializada de sintonía RC/preset SOLO para la franja mid.

No ejecuta nada al importarse. Los subcomandos `screen` y `final` ejecutan
h264-stripe/ffmpeg de forma estrictamente secuencial y escriben resultados en
benchmarks/work/exp_mid (ignorado por git). Requiere Python 3 estándar,
ffmpeg/ffprobe y el binario h264-stripe compilado por el orquestador.
"""

import argparse
import hashlib
import json
import math
import os
import re
import statistics
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MID_PRESETS = ("medium", "faster", "veryfast", "superfast")
X264_EXPECTED_SHA256 = "5b7dad2e05877ebca20bc54989a0639a5a544923076a2d29ecf62c81c126df64"
X264_COMMIT = "0480cb05fa188d37ae87e8f4fd8f1aea3711f7ee"
DEFAULT_REGION = "0,16,480,32"
DEFAULT_TEXT = "EN VIVO · #{chunk} · {time}"
DEFAULT_ASSET_720 = ROOT / "benchmarks" / "work" / "yt_lite" / "asset"
DEFAULT_FIXTURE_1080 = ROOT / "fixtures" / "stress_motion_1080p_10s.mp4"
PREPARE_BITRATE_KBPS = 980
ZONE_NAMES = (
    "top_guard_Y", "top_strict_Y", "top_guard_C", "top_strict_C",
    "bot_guard_Y", "bot_strict_Y", "bot_guard_C", "bot_strict_C",
)


class ExperimentError(RuntimeError):
    pass


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def tail_text(path, limit=2000):
    try:
        txt = Path(path).read_text(errors="replace").strip()
    except OSError:
        return ""
    return txt[-limit:]


def run_capture(cmd, cwd=None):
    return subprocess.run(
        [str(c) for c in cmd],
        cwd=str(cwd) if cwd else None,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )


def run_to_file(cmd, out_path, err_path):
    with open(out_path, "wb") as fo, open(err_path, "wb") as fe:
        p = subprocess.run(
            [str(c) for c in cmd],
            stdin=subprocess.DEVNULL,
            stdout=fo,
            stderr=fe,
        )
    return p.returncode


def verify_x264(x264_bin, allow_mismatch=False):
    if not Path(x264_bin).is_file():
        raise ExperimentError(f"x264 binario no existe: {x264_bin}")
    digest = sha256_file(x264_bin)
    if digest != X264_EXPECTED_SHA256 and not allow_mismatch:
        raise ExperimentError(
            f"sha256 de x264 inesperado: {digest} != {X264_EXPECTED_SHA256} "
            f"(use --allow-x264-sha-mismatch solo si es intencional)"
        )
    return digest


def load_manifest(asset_dir):
    path = Path(asset_dir) / "manifest.json"
    if not path.is_file():
        raise ExperimentError(f"falta manifest: {path}")
    m = json.loads(path.read_text())
    if m.get("encoder") != "x264-patched":
        raise ExperimentError(f"{path}: encoder={m.get('encoder')} != x264-patched")
    if not m.get("strict_vertical_bounds"):
        raise ExperimentError(f"{path}: strict_vertical_bounds no es true")
    mid = next((s for s in m.get("stripes", []) if s.get("name") == "mid"), None)
    if not mid:
        raise ExperimentError(f"{path}: manifest sin franja mid")
    return m, mid


def prepare_asset(prepare_bin, x264_bin, fixture, asset_dir):
    fixture = Path(fixture)
    asset_dir = Path(asset_dir)
    if not Path(prepare_bin).is_file():
        raise ExperimentError(f"binario de prepare no existe: {prepare_bin}")
    if (asset_dir / "manifest.json").is_file():
        return load_manifest(asset_dir)[0]
    if not fixture.is_file():
        raise ExperimentError(f"fixture no existe: {fixture}")
    asset_dir.parent.mkdir(parents=True, exist_ok=True)
    cmd = [
        str(prepare_bin), "prepare",
        "--input", str(fixture),
        "--asset-dir", str(asset_dir),
        "--stripe-y", "128", "--stripe-h", "64",
        "--fps", "24", "--gop", "48",
        "--bitrate", str(PREPARE_BITRATE_KBPS),
        "--encoder", "x264-patched", "--x264-bin", str(x264_bin),
        "--deblock", "boundary", "--overwrite",
    ]
    p = run_capture(cmd)
    if p.returncode != 0:
        raise ExperimentError(f"prepare falló ({p.returncode}): {p.stderr.strip()}")
    return load_manifest(asset_dir)[0]


def resolve_asset(args, which, work_dir, bin_path, x264_bin):
    prepare_bin = Path(getattr(args, "prepare_bin", None)).resolve() if getattr(args, "prepare_bin", None) else bin_path
    if which == "720":
        explicit_asset = getattr(args, "asset_dir", None)
        explicit_fixture = getattr(args, "fixture", None)
        if explicit_asset:
            asset_dir = Path(explicit_asset).resolve()
            if not (asset_dir / "manifest.json").is_file():
                raise ExperimentError(f"asset explícito sin manifest: {asset_dir}")
            m, _ = load_manifest(asset_dir)
            info = {
                "source": "explicit_asset_dir",
                "asset_dir": str(asset_dir),
                "asset_realpath": str(asset_dir),
                "bitrate_kbps": m.get("bitrate_kbps"),
                "deblock_idc": m.get("deblock_idc"),
            }
            return asset_dir, m, info
        if explicit_fixture:
            fixture = Path(explicit_fixture).resolve()
            asset_dir = (work_dir / "assets" / f"{fixture.stem}_idc2_{PREPARE_BITRATE_KBPS}").resolve()
            prepared = not (asset_dir / "manifest.json").is_file()
            if prepared:
                prepare_asset(prepare_bin, x264_bin, fixture, asset_dir)
            m, _ = load_manifest(asset_dir)
            info = {
                "source": "explicit_fixture_prepared" if prepared else "explicit_fixture_reused",
                "fixture": str(fixture),
                "asset_dir": str(asset_dir),
                "asset_realpath": str(asset_dir),
                "bitrate_kbps": m.get("bitrate_kbps"),
                "deblock_idc": m.get("deblock_idc"),
                "prepare_bin": str(prepare_bin),
                "prepare_bin_sha256": sha256_file(prepare_bin) if prepared else None,
            }
            return asset_dir, m, info
        asset_dir = DEFAULT_ASSET_720
        if not (asset_dir / "manifest.json").is_file():
            raise ExperimentError(f"falta asset 720p por defecto (solo lectura): {asset_dir}")
        m, _ = load_manifest(asset_dir)
        if m.get("bitrate_kbps") != PREPARE_BITRATE_KBPS or m.get("deblock_idc") != 2:
            raise ExperimentError(
                f"asset 720p por defecto inesperado: bitrate_kbps={m.get('bitrate_kbps')} "
                f"deblock_idc={m.get('deblock_idc')} (se esperaba {PREPARE_BITRATE_KBPS} y 2)"
            )
        info = {
            "source": "default_read_only_yt_lite",
            "asset_dir": str(asset_dir),
            "asset_realpath": str(asset_dir.resolve()),
            "bitrate_kbps": m.get("bitrate_kbps"),
            "deblock_idc": m.get("deblock_idc"),
        }
        return asset_dir, m, info

    explicit_asset = getattr(args, "asset_dir_1080", None)
    explicit_fixture = getattr(args, "fixture_1080", None)
    if explicit_asset:
        asset_dir = Path(explicit_asset).resolve()
        if not (asset_dir / "manifest.json").is_file():
            raise ExperimentError(f"asset 1080p explícito sin manifest: {asset_dir}")
        m, _ = load_manifest(asset_dir)
        info = {
            "source": "explicit_asset_dir_1080",
            "asset_dir": str(asset_dir),
            "asset_realpath": str(asset_dir),
            "bitrate_kbps": m.get("bitrate_kbps"),
            "deblock_idc": m.get("deblock_idc"),
        }
        return asset_dir, m, info
    fixture = Path(explicit_fixture).resolve() if explicit_fixture else DEFAULT_FIXTURE_1080.resolve()
    asset_dir = (work_dir / "assets" / f"{fixture.stem}_idc2_{PREPARE_BITRATE_KBPS}").resolve()
    prepared = not (asset_dir / "manifest.json").is_file()
    if prepared:
        prepare_asset(prepare_bin, x264_bin, fixture, asset_dir)
    m, _ = load_manifest(asset_dir)
    info = {
        "source": "prepared_1080" if prepared else "reused_1080",
        "fixture": str(fixture),
        "asset_dir": str(asset_dir),
        "asset_realpath": str(asset_dir),
        "bitrate_kbps": m.get("bitrate_kbps"),
        "deblock_idc": m.get("deblock_idc"),
        "prepare_bin": str(prepare_bin),
        "prepare_bin_sha256": sha256_file(prepare_bin) if prepared else None,
    }
    return asset_dir, m, info


def noop_meta_path(noop_path):
    p = Path(noop_path)
    return p.with_name(p.name + ".meta.json")


def make_noop(bin_path, asset_dir, noop_path):
    noop_path = Path(noop_path).resolve()
    meta_path = noop_meta_path(noop_path)
    bin_sha = sha256_file(bin_path)
    manifest_sha = sha256_file(Path(asset_dir) / "manifest.json")
    if noop_path.is_file():
        if not meta_path.is_file():
            raise ExperimentError(
                f"noop existente sin metadatos de procedencia: {noop_path} "
                f"(use un --out-dir nuevo o --noop explícito)"
            )
        try:
            meta = json.loads(meta_path.read_text())
        except Exception as e:  # noqa: BLE001
            raise ExperimentError(f"metadatos de noop inválidos: {meta_path}: {e}") from e
        if meta.get("binary_sha256") != bin_sha:
            raise ExperimentError(
                f"noop {noop_path} fue generado por otro binario "
                f"({meta.get('binary_sha256')} != {bin_sha}); use un --out-dir nuevo o --noop explícito"
            )
        if meta.get("asset_manifest_sha256") != manifest_sha:
            raise ExperimentError(
                f"noop {noop_path} fue generado con otro manifiesto de asset; "
                f"use un --out-dir nuevo o --noop explícito"
            )
        return
    noop_path.parent.mkdir(parents=True, exist_ok=True)
    cmd = [str(bin_path), "splice", "--asset-dir", str(asset_dir),
           "--out", str(noop_path), "--mode", "noop"]
    p = run_capture(cmd)
    if p.returncode != 0:
        raise ExperimentError(f"splice noop falló ({p.returncode}): {p.stderr.strip()}")
    if not noop_path.is_file():
        raise ExperimentError(f"noop no generado: {noop_path}")
    meta = {
        "binary_path": str(bin_path),
        "binary_sha256": bin_sha,
        "asset_dir": str(asset_dir),
        "asset_manifest_sha256": manifest_sha,
        "noop_sha256": sha256_file(noop_path),
    }
    meta_path.write_text(json.dumps(meta, indent=2, ensure_ascii=False))


def verify_noop_generated(bin_path, asset_dir, noop_path):
    noop_path = Path(noop_path).resolve()
    meta_path = noop_meta_path(noop_path)
    if not meta_path.is_file():
        raise ExperimentError(
            f"noop sin metadatos de procedencia: {noop_path} "
            f"(use un --out-dir nuevo o --noop explícito)"
        )
    meta = json.loads(meta_path.read_text())
    bin_sha = sha256_file(bin_path)
    manifest_sha = sha256_file(Path(asset_dir) / "manifest.json")
    if meta.get("binary_sha256") != bin_sha:
        raise ExperimentError(
            f"noop {noop_path} generado por otro binario "
            f"({meta.get('binary_sha256')} != {bin_sha})"
        )
    if meta.get("asset_manifest_sha256") != manifest_sha:
        raise ExperimentError(f"noop {noop_path} generado con otro manifiesto de asset")
    return meta


def describe_noop(bin_path, noop_path, explicit):
    noop_path = Path(noop_path).resolve()
    meta_path = noop_meta_path(noop_path)
    meta = None
    if meta_path.is_file():
        try:
            meta = json.loads(meta_path.read_text())
        except Exception:  # noqa: BLE001
            meta = None
    bin_sha = sha256_file(bin_path)
    return {
        "path": str(noop_path),
        "sha256": sha256_file(noop_path),
        "source": "explicit" if explicit else "generated",
        "generated_with_current_binary": bool(meta and meta.get("binary_sha256") == bin_sha),
        "binary_sha256_recorded": meta.get("binary_sha256") if meta else None,
        "meta_path": str(meta_path) if meta_path.is_file() else None,
    }


def decode_check(path):
    p = run_capture(["ffmpeg", "-v", "error", "-i", str(path), "-f", "null", "-"])
    err = p.stderr.strip()
    return p.returncode == 0 and err == "", err


def validate_fixed_region(mid_info):
    mid_h = int(mid_info["visible_h"])
    if 16 + 32 > mid_h:
        raise ExperimentError(f"región fija {DEFAULT_REGION} no cabe en mid de alto {mid_h}")
    return DEFAULT_REGION


def splice_stream_cmd(bin_path, x264_bin, asset_dir, preset, lookahead, loops, text, telemetry,
                      dynamic_text=True):
    # Modo aprobado de la base: texto transparente + plantilla dinámica + deblock-idc2.
    cmd = [
        str(bin_path), "splice",
        "--asset-dir", str(asset_dir),
        "--out", "-",
        "--mode", "text",
        "--region", DEFAULT_REGION,
        "--text", text,
        "--text-bg", "transparent",
        "--x264-bin", str(x264_bin),
        "--deblock-idc2",
        "--mid-preset", preset,
        "--mid-rc-lookahead", str(lookahead),
        "--loop", str(loops),
    ]
    if dynamic_text:
        cmd.append("--dynamic-text")
    if telemetry:
        cmd.append("--telemetry")
    return cmd


def read_proc_info(pid):
    try:
        stat = Path(f"/proc/{pid}/stat").read_text()
        rparen = stat.rfind(")")
        if rparen < 0:
            return None
        toks = stat[rparen + 2:].split()
        if len(toks) < 15:
            return None
        ticks = int(toks[11]) + int(toks[12])
        rss_kb = 0
        status = Path(f"/proc/{pid}/status").read_text()
        for line in status.splitlines():
            if line.startswith("VmRSS:"):
                rss_kb = int(line.split()[1])
                break
        pss_kb = 0
        try:
            rolls = Path(f"/proc/{pid}/smaps_rollup").read_text()
            for line in rolls.splitlines():
                if line.startswith("Pss:"):
                    pss_kb = int(line.split()[1])
                    break
        except OSError:
            pass
        return rss_kb, pss_kb, ticks
    except (OSError, ValueError, IndexError):
        return None


def tree_pids(root):
    out = []
    seen = set()
    stack = [root]
    while stack:
        pid = stack.pop()
        if pid in seen:
            continue
        seen.add(pid)
        out.append(pid)
        try:
            children = Path(f"/proc/{pid}/task/{pid}/children").read_text()
            for tok in children.split():
                child = int(tok)
                if child not in seen:
                    stack.append(child)
        except (OSError, ValueError):
            pass
    return out


def process_role(pid, root):
    if pid == root:
        return "rust"
    try:
        raw = Path(f"/proc/{pid}/cmdline").read_bytes()
    except OSError:
        return "other"
    first = raw.split(b"\0")[0].decode("utf-8", "replace")
    base = os.path.basename(first)
    if "x264" in base:
        return "x264"
    if "ffmpeg" in base:
        return "ffmpeg"
    return "other"


def run_monitored(cmd, out_path, stderr_path, sample_ms=5.0):
    out_path = Path(out_path)
    stderr_path = Path(stderr_path)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    stderr_path.parent.mkdir(parents=True, exist_ok=True)
    try:
        clk_tck = os.sysconf("SC_CLK_TCK")
    except (ValueError, OSError, AttributeError):
        clk_tck = 100
    peaks = {
        "tree_rss_kb": 0, "tree_pss_kb": 0,
        "x264_rss_kb": 0, "x264_pss_kb": 0,
        "rust_rss_kb": 0, "ffmpeg_rss_kb": 0,
    }
    tree_peak_snapshot = {
        "tree_rss_kb": 0, "tree_pss_kb": 0,
        "x264_rss_kb": 0, "x264_pss_kb": 0,
        "rust_rss_kb": 0, "ffmpeg_rss_kb": 0,
    }
    x264_peak_snapshot = dict(tree_peak_snapshot)
    latest_ticks = {}
    samples = 0
    t0 = time.monotonic()
    with open(out_path, "wb") as fo, open(stderr_path, "wb") as fe:
        proc = subprocess.Popen(
            [str(c) for c in cmd],
            stdin=subprocess.DEVNULL,
            stdout=fo,
            stderr=fe,
        )
        root = proc.pid
        interval = sample_ms / 1000.0
        while True:
            pids = tree_pids(root)
            sum_rss = 0
            sum_pss = 0
            role_rss = {"rust": 0, "ffmpeg": 0, "x264": 0, "other": 0}
            role_pss = {"rust": 0, "ffmpeg": 0, "x264": 0, "other": 0}
            for pid in pids:
                info = read_proc_info(pid)
                if not info:
                    continue
                rss_kb, pss_kb, ticks = info
                latest_ticks[pid] = ticks
                role = process_role(pid, root)
                sum_rss += rss_kb
                sum_pss += pss_kb
                role_rss[role] += rss_kb
                role_pss[role] += pss_kb
            samples += 1
            if sum_rss > peaks["tree_rss_kb"]:
                peaks["tree_rss_kb"] = sum_rss
                tree_peak_snapshot = {
                    "tree_rss_kb": sum_rss, "tree_pss_kb": sum_pss,
                    "x264_rss_kb": role_rss["x264"], "x264_pss_kb": role_pss["x264"],
                    "rust_rss_kb": role_rss["rust"], "ffmpeg_rss_kb": role_rss["ffmpeg"],
                }
            if sum_pss > peaks["tree_pss_kb"]:
                peaks["tree_pss_kb"] = sum_pss
            if role_rss["x264"] > peaks["x264_rss_kb"]:
                peaks["x264_rss_kb"] = role_rss["x264"]
                x264_peak_snapshot = {
                    "tree_rss_kb": sum_rss, "tree_pss_kb": sum_pss,
                    "x264_rss_kb": role_rss["x264"], "x264_pss_kb": role_pss["x264"],
                    "rust_rss_kb": role_rss["rust"], "ffmpeg_rss_kb": role_rss["ffmpeg"],
                }
            if role_pss["x264"] > peaks["x264_pss_kb"]:
                peaks["x264_pss_kb"] = role_pss["x264"]
            if role_rss["rust"] > peaks["rust_rss_kb"]:
                peaks["rust_rss_kb"] = role_rss["rust"]
            if role_rss["ffmpeg"] > peaks["ffmpeg_rss_kb"]:
                peaks["ffmpeg_rss_kb"] = role_rss["ffmpeg"]
            rc = proc.poll()
            if rc is not None:
                break
            time.sleep(interval)
        returncode = proc.wait()
    wall_s = time.monotonic() - t0
    total_ticks = sum(latest_ticks.values())
    cpu_pct = (total_ticks / clk_tck / wall_s * 100.0) if wall_s > 0 else 0.0
    return {
        "returncode": returncode,
        "wall_s": wall_s,
        "cpu_pct": cpu_pct,
        "samples": samples,
        "peaks_kb": peaks,
        "tree_peak_snapshot_kb": tree_peak_snapshot,
        "x264_peak_snapshot_kb": x264_peak_snapshot,
        "clk_tck": clk_tck,
    }


def parse_telemetry(stderr_path):
    chunks = []
    text = Path(stderr_path).read_text(errors="replace")
    for line in text.splitlines():
        if "[telemetry]" not in line:
            continue
        kv = dict(re.findall(r"([A-Za-z0-9_]+)=([^\s]+)", line))
        if "chunk" not in kv:
            continue
        chunks.append({
            "chunk": int(kv["chunk"]),
            "encode_ms": float(kv["encode_ms"]),
            "bytes": int(kv["bytes"]),
            "chunk_kbps": float(kv["chunk_kbps"]),
            "rss_rust_mb": float(kv.get("rss_rust_mb", 0.0)),
            "rss_x264_mb": float(kv.get("rss_x264_mb", 0.0)),
            "rss_dec_mb": float(kv.get("rss_dec_mb", 0.0)),
        })
    return chunks


def p95(vals):
    if not vals:
        return 0.0
    s = sorted(vals)
    idx = max(0, math.ceil(0.95 * len(s)) - 1)
    return s[idx]


def pstdev(vals):
    if len(vals) < 2:
        return 0.0
    return statistics.pstdev(vals)


def median(vals):
    return statistics.median(vals) if vals else 0.0


def summarize_reps(reps_data, total_frames):
    all_chunks = [c for r in reps_data for c in r["chunks"]]
    encode_ms = [c["encode_ms"] for c in all_chunks]
    kbps = [c["chunk_kbps"] for c in all_chunks]
    walls = [r["wall_s"] for r in reps_data]
    cpus = [r["cpu_pct"] for r in reps_data]
    # Snapshot simultáneo del muestreo que alcanzó el pico de RSS de árbol.
    tree_peak_rep = max(reps_data, key=lambda r: r["peaks_kb"]["tree_rss_kb"])
    x264_peak_rep = max(reps_data, key=lambda r: r["peaks_kb"]["x264_rss_kb"])
    summary = {
        "reps": len(reps_data),
        "total_frames": total_frames,
        "wall_s_median": median(walls),
        "wall_s_min": min(walls),
        "wall_s_max": max(walls),
        "fps_median": median([total_frames / w for w in walls if w > 0]),
        "cpu_pct_median": median(cpus),
        "cpu_pct_max": max(cpus),
        "encode_ms_median": median(encode_ms),
        "encode_ms_p95": p95(encode_ms),
        "encode_ms_max": max(encode_ms) if encode_ms else 0.0,
        "encode_ms_chunks": len(encode_ms),
        "chunk_kbps_min": min(kbps) if kbps else 0.0,
        "chunk_kbps_max": max(kbps) if kbps else 0.0,
        "chunk_kbps_mean": (sum(kbps) / len(kbps)) if kbps else 0.0,
        "chunk_kbps_stddev": pstdev(kbps),
        "rss_x264_mb_peak": max(r["peaks_kb"]["x264_rss_kb"] for r in reps_data) / 1024.0,
        "pss_x264_mb_peak": max(r["peaks_kb"]["x264_pss_kb"] for r in reps_data) / 1024.0,
        "rss_tree_mb_peak": max(r["peaks_kb"]["tree_rss_kb"] for r in reps_data) / 1024.0,
        "pss_tree_mb_peak": max(r["peaks_kb"]["tree_pss_kb"] for r in reps_data) / 1024.0,
        "rss_rust_mb_peak": max(r["peaks_kb"]["rust_rss_kb"] for r in reps_data) / 1024.0,
        "rss_ffmpeg_mb_peak": max(r["peaks_kb"]["ffmpeg_rss_kb"] for r in reps_data) / 1024.0,
        "simultaneous_tree_peak_sample": {
            k: v / 1024.0 for k, v in tree_peak_rep["tree_peak_snapshot_kb"].items()
        },
        "simultaneous_x264_peak_sample": {
            k: v / 1024.0 for k, v in x264_peak_rep["x264_peak_snapshot_kb"].items()
        },
    }
    return summary


def ffmpeg_metric(cmd, what):
    p = run_capture(cmd)
    if p.returncode != 0:
        raise ExperimentError(f"{what} falló ({p.returncode}): {p.stderr.strip()}")
    return p.stderr


def compute_quality(perf_out, original_mid, w, mid_h, stripe_y, frames):
    base_inputs = ["ffmpeg", "-hide_banner", "-v", "info", "-i", str(perf_out), "-i", str(original_mid)]
    psnr_filter = (
        f"[0:v]trim=end_frame={frames},setpts=PTS-STARTPTS,"
        f"crop={w}:{mid_h}:0:{stripe_y},format=yuv420p[a];"
        f"[1:v]trim=end_frame={frames},setpts=PTS-STARTPTS,format=yuv420p[b];[a][b]psnr"
    )
    ssim_filter = psnr_filter[:-4] + "ssim"
    psnr_err = ffmpeg_metric(base_inputs + ["-filter_complex", psnr_filter, "-f", "null", "-"], "PSNR mid")
    ssim_err = ffmpeg_metric(base_inputs + ["-filter_complex", ssim_filter, "-f", "null", "-"], "SSIM mid")
    psnr_val = None
    for line in psnr_err.splitlines():
        if "PSNR" in line and "average:" in line:
            m = re.search(r"average:([^\s]+)", line)
            if m:
                psnr_val = m.group(1)
    ssim_val = None
    for line in ssim_err.splitlines():
        if "SSIM" in line and "All:" in line:
            m = re.search(r"All:([^\s]+)", line)
            if m:
                ssim_val = m.group(1)
    if psnr_val is None or ssim_val is None:
        raise ExperimentError(f"no se pudo parsear PSNR/SSIM: psnr={psnr_val} ssim={ssim_val}")
    return {"psnr": psnr_val, "ssim": ssim_val, "frames": frames}


def parse_psnr_stats(path):
    rows = []
    for line in Path(path).read_text().splitlines():
        if not line.strip():
            continue
        kv = dict(re.findall(r"([A-Za-z0-9_]+):([^\s]+)", line))
        if "mse_y" in kv:
            rows.append({
                "mse_y": float(kv["mse_y"]),
                "mse_u": float(kv.get("mse_u", "0")),
                "mse_v": float(kv.get("mse_v", "0")),
            })
    return rows


def compute_zones(noop_path, text_path, w, h, stripe_y, stripe_h, frames, out_dir):
    top_guard_y = stripe_y - 4
    top_strict_h = stripe_y - 4
    bot_y = stripe_y + stripe_h
    bot_strict_y = bot_y + 4
    bot_strict_h = h - bot_strict_y
    if min(top_guard_y, top_strict_h, bot_strict_h) <= 0:
        raise ExperimentError(
            f"geometría sin zonas de costura válidas: stripe_y={stripe_y} stripe_h={stripe_h} h={h}"
        )
    for label, val in (("w", w), ("top_strict_h", top_strict_h), ("bot_strict_h", bot_strict_h)):
        if val % 2 != 0:
            raise ExperimentError(f"zona {label} impar ({val}) no soportada en yuv420p")
    crops = [
        ("top_guard", f"crop={w}:4:0:{top_guard_y}"),
        ("top_strict", f"crop={w}:{top_strict_h}:0:0"),
        ("bot_guard", f"crop={w}:4:0:{bot_y}"),
        ("bot_strict", f"crop={w}:{bot_strict_h}:0:{bot_strict_y}"),
    ]
    out_dir = Path(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    parts = [
        f"[0:v]trim=end_frame={frames},setpts=PTS-STARTPTS,format=yuv420p,split=4[a0][a1][a2][a3]",
        f"[1:v]trim=end_frame={frames},setpts=PTS-STARTPTS,format=yuv420p,split=4[b0][b1][b2][b3]",
    ]
    logs = {}
    for i, (name, crop_expr) in enumerate(crops):
        log_name = f"zone_{name}.log"
        log_path = out_dir / log_name
        if log_path.exists():
            log_path.unlink()
        logs[name] = log_path
        parts.append(f"[a{i}]{crop_expr}[az{i}]")
        parts.append(f"[b{i}]{crop_expr}[bz{i}]")
        parts.append(f"[az{i}][bz{i}]psnr=stats_file={log_name}[p{i}]")
        parts.append(f"[p{i}]format=gray,scale=8:8[ps{i}]")
    parts.append("[ps0][ps1][ps2][ps3]hstack=inputs=4[out]")
    cmd = [
        "ffmpeg", "-hide_banner", "-v", "error", "-y",
        "-i", str(noop_path), "-i", str(text_path),
        "-filter_complex", ";".join(parts),
        "-map", "[out]", "-frames:v", str(frames), "-f", "null", "-",
    ]
    p = run_capture(cmd, cwd=out_dir)
    if p.returncode != 0:
        raise ExperimentError(f"zonas Y/C falló ({p.returncode}): {p.stderr.strip()}")
    parsed = {name: parse_psnr_stats(path) for name, path in logs.items()}
    zone_defs = [
        ("top_guard_Y", "top_guard", ("mse_y",)),
        ("top_strict_Y", "top_strict", ("mse_y",)),
        ("top_guard_C", "top_guard", ("mse_u", "mse_v")),
        ("top_strict_C", "top_strict", ("mse_u", "mse_v")),
        ("bot_guard_Y", "bot_guard", ("mse_y",)),
        ("bot_strict_Y", "bot_strict", ("mse_y",)),
        ("bot_guard_C", "bot_guard", ("mse_u", "mse_v")),
        ("bot_strict_C", "bot_strict", ("mse_u", "mse_v")),
    ]
    zones = {}
    for zname, crop_name, fields in zone_defs:
        rows = parsed[crop_name]
        if not rows:
            raise ExperimentError(f"stats PSNR vacío para zona {zname}")
        nonzero = sum(1 for r in rows if any(r[f] != 0.0 for f in fields))
        max_mse = max(max(r[f] for f in fields) for r in rows)
        zero_exact = len(rows) == frames and nonzero == 0 and max_mse == 0.0
        zones[zname] = {
            "frames": len(rows),
            "nonzero_frames": nonzero,
            "max_mse": max_mse,
            "max_abs": 0 if zero_exact else None,
            "zero_exact": zero_exact,
        }
    return {
        "frames_expected": frames,
        "all_zero_exact": all(z["zero_exact"] for z in zones.values()),
        "zones": zones,
    }


def extract_seams(path, out_prefix, w, frames, stripe_y, stripe_h):
    out_prefix = Path(out_prefix)
    top_raw = Path(str(out_prefix) + "_top.raw")
    bot_raw = Path(str(out_prefix) + "_bot.raw")
    top_row = stripe_y - 1
    bot_row = stripe_y + stripe_h - 1
    graph = (
        f"[0:v]trim=end_frame={frames},setpts=PTS-STARTPTS,extractplanes=y,split=2[a][b];"
        f"[a]crop={w}:2:0:{top_row}[top];[b]crop={w}:2:0:{bot_row}[bot]"
    )
    cmd = [
        "ffmpeg", "-hide_banner", "-v", "error", "-y", "-i", str(path),
        "-filter_complex", graph,
        "-map", "[top]", "-f", "rawvideo", "-pix_fmt", "gray", str(top_raw),
        "-map", "[bot]", "-f", "rawvideo", "-pix_fmt", "gray", str(bot_raw),
    ]
    p = run_capture(cmd)
    if p.returncode != 0:
        raise ExperimentError(f"extracción de costuras falló ({p.returncode}): {p.stderr.strip()}")
    return top_raw.read_bytes(), bot_raw.read_bytes()


def seam_pair_metrics(noop_raw, cand_raw, w, frames):
    frame_bytes = w * 2
    expected = frames * frame_bytes
    if len(noop_raw) != expected or len(cand_raw) != expected:
        raise ExperimentError(
            f"seam raw tamaño inesperado: noop={len(noop_raw)} cand={len(cand_raw)} esperado={expected}"
        )
    max_jump_delta = 0
    sum_jump_delta = 0
    frames_delta = 0
    max_pixel_delta = 0
    sum_pixel_delta = 0
    cand_jump_sum = 0
    noop_jump_sum = 0
    npix = frames * w
    for fi in range(frames):
        base = fi * frame_bytes
        row1 = base + w
        any_delta = False
        for x in range(w):
            n0 = noop_raw[base + x]
            n1 = noop_raw[row1 + x]
            c0 = cand_raw[base + x]
            c1 = cand_raw[row1 + x]
            jn = n1 - n0
            jc = c1 - c0
            d = abs(jc - jn)
            if d > max_jump_delta:
                max_jump_delta = d
            sum_jump_delta += d
            cand_jump_sum += abs(jc)
            noop_jump_sum += abs(jn)
            if d:
                any_delta = True
            pd = max(abs(c0 - n0), abs(c1 - n1))
            if pd > max_pixel_delta:
                max_pixel_delta = pd
            sum_pixel_delta += abs(c0 - n0) + abs(c1 - n1)
        if any_delta:
            frames_delta += 1
    return {
        "max_abs_jump_delta": max_jump_delta,
        "mean_abs_jump_delta": sum_jump_delta / npix,
        "frames_with_jump_delta": frames_delta,
        "cand_mean_abs_jump": cand_jump_sum / npix,
        "noop_mean_abs_jump": noop_jump_sum / npix,
        "max_abs_pixel_delta": max_pixel_delta,
        "mean_abs_pixel_delta": sum_pixel_delta / (npix * 2),
    }


def compute_seams(noop_path, cand_path, w, frames, out_dir, stripe_y, stripe_h):
    out_dir = Path(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    n_top, n_bot = extract_seams(noop_path, out_dir / "seam_noop", w, frames, stripe_y, stripe_h)
    c_top, c_bot = extract_seams(cand_path, out_dir / "seam_cand", w, frames, stripe_y, stripe_h)
    return {
        "top_127_128": seam_pair_metrics(n_top, c_top, w, frames),
        "bot_191_192": seam_pair_metrics(n_bot, c_bot, w, frames),
    }


def generate_crops(asset_dir, noop_path, notx_path, text_path, out_dir, m, mid_info, frames):
    crops_dir = Path(out_dir) / "crops"
    crops_dir.mkdir(parents=True, exist_ok=True)
    w = int(m["logical_w"])
    h = int(m["logical_h"])
    stripe_y = int(m["stripe_y"])
    stripe_h = int(m["stripe_h"])
    mid_h = int(mid_info["visible_h"])
    top_y = max(0, stripe_y - 16)
    top_h = min(32, h - top_y)
    bot_y = min(max(0, stripe_y + stripe_h - 16), h - 32)
    crop_exprs = [
        ("top_seam", f"crop={w}:{top_h}:0:{top_y}"),
        ("bot_seam", f"crop={w}:32:0:{bot_y}"),
        ("mid", f"crop={w}:{mid_h}:0:{stripe_y}"),
    ]
    streams = [
        ("noop", Path(noop_path)),
        ("notx", Path(notx_path)),
        ("text", Path(text_path)),
    ]
    entries = []
    for label, stream_path in streams:
        for frame in frames:
            graph_parts = [f"[0:v]select=eq(n\\,{frame}),split=3[a][b][c]"]
            out_names = []
            for i, (cname, expr) in enumerate(crop_exprs):
                tag = "abc"[i]
                png = crops_dir / f"{label}_{cname}_f{frame:04d}.png"
                graph_parts.append(f"[{tag}]{expr}[o{i}]")
                out_names.append((f"o{i}", png, label, cname, frame))
            graph = ";".join(graph_parts)
            cmd = [
                "ffmpeg", "-hide_banner", "-v", "error", "-y", "-i", str(stream_path),
                "-filter_complex", graph,
            ]
            for out_tag, png, _, _, _ in out_names:
                cmd.extend(["-map", f"[{out_tag}]", "-frames:v", "1", str(png)])
            p = run_capture(cmd)
            if p.returncode != 0:
                raise ExperimentError(f"crop {label} f{frame} falló: {p.stderr.strip()}")
            for _, png, lab, cname, fr in out_names:
                entries.append({"stream": lab, "crop": cname, "frame": fr, "path": str(png)})
    orig_mid = Path(asset_dir) / mid_info["file"]
    for frame in frames:
        png = crops_dir / f"original_mid_mid_f{frame:04d}.png"
        vf = f"select=eq(n\\,{frame}),crop={w}:{mid_h}:0:0"
        cmd = ["ffmpeg", "-hide_banner", "-v", "error", "-y", "-i", str(orig_mid),
               "-vf", vf, "-frames:v", "1", str(png)]
        p = run_capture(cmd)
        if p.returncode != 0:
            raise ExperimentError(f"crop original_mid f{frame} falló: {p.stderr.strip()}")
        entries.append({"stream": "original_mid", "crop": "mid", "frame": frame, "path": str(png)})
    return entries


def measure_case(bin_path, x264_bin, x264_sha, asset_dir, asset_info, noop_path, noop_explicit,
                 out_dir, preset, lookahead, reps, loops, validate_frames):
    asset_dir = Path(asset_dir)
    asset_realpath = asset_dir.resolve()
    out_dir = Path(out_dir).resolve()
    bin_path = Path(bin_path).resolve()
    x264_bin = Path(x264_bin).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    bin_sha = sha256_file(bin_path)
    m, mid_info = load_manifest(asset_dir)
    manifest_sha = sha256_file(asset_dir / "manifest.json")
    w = int(m["logical_w"])
    h = int(m["logical_h"])
    stripe_y = int(m["stripe_y"])
    stripe_h = int(m["stripe_h"])
    mid_h = int(mid_info["visible_h"])
    frame_count = int(m["frame_count"])
    gop = int(m["gop"])
    if w < 480:
        raise ExperimentError(f"ancho lógico {w} < 480 no admite la región fija {DEFAULT_REGION}")
    region = validate_fixed_region(mid_info)
    if frame_count % gop != 0:
        raise ExperimentError(f"frame_count {frame_count} no es múltiplo de GOP {gop}")
    if frame_count % 48 != 0:
        raise ExperimentError(f"frame_count {frame_count} no es múltiplo de chunk_frames=48")
    total_frames = frame_count * loops
    noop_path = Path(noop_path).resolve() if noop_path else out_dir / "noop.h264"
    if not noop_path.is_file():
        if noop_explicit:
            raise ExperimentError(f"noop explícito no existe: {noop_path}")
        make_noop(bin_path, asset_dir, noop_path)
    elif not noop_explicit:
        verify_noop_generated(bin_path, asset_dir, noop_path)
    noop_info = describe_noop(bin_path, noop_path, noop_explicit)
    if asset_info is None:
        asset_info = {
            "source": "explicit_asset_dir",
            "asset_dir": str(asset_dir),
            "asset_realpath": str(asset_realpath),
            "bitrate_kbps": m.get("bitrate_kbps"),
            "deblock_idc": m.get("deblock_idc"),
        }

    reps_data = []
    perf_out = out_dir / "perf_live.h264"
    for r in range(reps):
        stderr_log = out_dir / f"perf_rep{r}.stderr.log"
        cmd = splice_stream_cmd(bin_path, x264_bin, asset_dir, preset, lookahead, loops,
                                DEFAULT_TEXT, True, dynamic_text=True)
        mon = run_monitored(cmd, perf_out, stderr_log)
        if mon["returncode"] != 0:
            raise ExperimentError(
                f"splice mid falló (preset={preset} la={lookahead} rep={r}, rc={mon['returncode']}): "
                f"{tail_text(stderr_log)}"
            )
        chunks = parse_telemetry(stderr_log)
        expected_chunks = loops * (frame_count // 48)
        if len(chunks) != expected_chunks:
            raise ExperimentError(
                f"telemetría incompleta: {len(chunks)} chunks != {expected_chunks} esperados"
            )
        reps_data.append({
            "rep": r,
            "wall_s": mon["wall_s"],
            "cpu_pct": mon["cpu_pct"],
            "samples": mon["samples"],
            "peaks_kb": mon["peaks_kb"],
            "tree_peak_snapshot_kb": mon["tree_peak_snapshot_kb"],
            "x264_peak_snapshot_kb": mon["x264_peak_snapshot_kb"],
            "chunks": chunks,
        })
    summary = summarize_reps(reps_data, total_frames)

    # Validación de aislamiento con el modo aprobado real (transparent+dynamic, 10 s / 240 frames).
    validate_out = out_dir / "validate_text.h264"
    validate_log = out_dir / "validate_text.stderr.log"
    validate_cmd = splice_stream_cmd(
        bin_path, x264_bin, asset_dir, preset, lookahead, 1,
        DEFAULT_TEXT, False, dynamic_text=True,
    )
    rc = run_to_file(validate_cmd, validate_out, validate_log)
    if rc != 0:
        raise ExperimentError(
            f"splice validación falló (preset={preset} la={lookahead}, rc={rc}): {tail_text(validate_log)}"
        )

    # Pasada explícita sin texto para calidad: mismos flags estructurales y de deblock,
    # pero sin pintar texto ni --dynamic-text (no se usa dynamic-text con texto vacío).
    notx_out = out_dir / "quality_notx.h264"
    notx_log = out_dir / "quality_notx.stderr.log"
    notx_cmd = splice_stream_cmd(
        bin_path, x264_bin, asset_dir, preset, lookahead, 1,
        "", False, dynamic_text=False,
    )
    rc = run_to_file(notx_cmd, notx_out, notx_log)
    if rc != 0:
        raise ExperimentError(
            f"splice notx falló (preset={preset} la={lookahead}, rc={rc}): {tail_text(notx_log)}"
        )

    decode = {}
    for label, path in (("noop", noop_path), ("notx", notx_out),
                        ("text", validate_out), ("perf", perf_out)):
        ok, err = decode_check(path)
        decode[label] = {"ok": ok, "stderr": err}
    decode_ok = all(v["ok"] for v in decode.values())
    output_sha256 = {
        "perf_live": sha256_file(perf_out),
        "quality_notx": sha256_file(notx_out),
        "validate_text": sha256_file(validate_out),
        "noop": noop_info["sha256"],
    }

    zones = compute_zones(noop_path, validate_out, w, h, stripe_y, stripe_h,
                          min(validate_frames, frame_count), out_dir)
    quality = compute_quality(notx_out, asset_dir / mid_info["file"], w, mid_h, stripe_y,
                              min(validate_frames, frame_count))
    seams = compute_seams(noop_path, validate_out, w, min(validate_frames, frame_count),
                          out_dir, stripe_y, stripe_h)
    crop_frames = [f for f in (0, 47, 120) if f < frame_count]
    crops = generate_crops(asset_dir, noop_path, notx_out, validate_out, out_dir, m, mid_info, crop_frames)

    result = {
        "schema": 2,
        "status": "OK",
        "case": {
            "preset": preset,
            "lookahead": lookahead,
            "reps": reps,
            "loops": loops,
            "total_frames": total_frames,
            "validate_frames": min(validate_frames, frame_count),
            "asset_dir": str(asset_dir),
            "asset_realpath": str(asset_realpath),
            "asset_source": asset_info.get("source"),
            "asset_info": asset_info,
            "asset_manifest_sha256": manifest_sha,
            "manifest_preset": m.get("preset"),
            "manifest_bitrate_kbps": m.get("bitrate_kbps"),
            "deblock_idc": m.get("deblock_idc"),
            "logical_w": w,
            "logical_h": h,
            "stripe_y": stripe_y,
            "stripe_h": stripe_h,
            "fps": m.get("fps"),
            "gop": gop,
            "frame_count": frame_count,
            "region": region,
            "text_template": DEFAULT_TEXT,
            "text_bg": "transparent",
            "dynamic_text": True,
            "deblock_override": 2,
            "quality_notx_note": "mode=text --text '' --text-bg transparent --deblock-idc2 sin --dynamic-text; mismos flags x264 estructurales; no pinta texto",
        },
        "binary": str(bin_path),
        "binary_sha256": bin_sha,
        "noop": noop_info,
        "noop_sha256": noop_info["sha256"],
        "x264_bin": str(x264_bin),
        "x264_sha256": x264_sha,
        "x264_expected_sha256": X264_EXPECTED_SHA256,
        "x264_commit": X264_COMMIT,
        "perf": {
            "summary": summary,
            "reps": reps_data,
        },
        "decode": {
            "ok": decode_ok,
            "checks": decode,
        },
        "output_sha256": output_sha256,
        "zones": zones,
        "quality_mid_notx_vs_original": quality,
        "seams": seams,
        "crops": crops,
    }
    (out_dir / "metrics.json").write_text(json.dumps(result, indent=2, ensure_ascii=False))
    return result


def fmt(x, nd=2):
    if isinstance(x, float):
        return f"{x:.{nd}f}"
    return str(x)


def summary_row(metrics):
    if metrics.get("status") != "OK":
        return {
            "preset": metrics.get("preset", "?"),
            "lookahead": metrics.get("lookahead", "?"),
            "status": metrics.get("status", "ERROR"),
            "error": metrics.get("error", ""),
        }
    c = metrics["case"]
    s = metrics["perf"]["summary"]
    q = metrics["quality_mid_notx_vs_original"]
    seams = metrics["seams"]
    zones = metrics["zones"]
    return {
        "preset": c["preset"],
        "lookahead": c["lookahead"],
        "status": "OK",
        "wall_s_median": s["wall_s_median"],
        "fps_median": s["fps_median"],
        "encode_ms_median": s["encode_ms_median"],
        "encode_ms_p95": s["encode_ms_p95"],
        "encode_ms_max": s["encode_ms_max"],
        "cpu_pct_median": s["cpu_pct_median"],
        "cpu_pct_max": s["cpu_pct_max"],
        "rss_x264_mb_peak": s["rss_x264_mb_peak"],
        "pss_x264_mb_peak": s["pss_x264_mb_peak"],
        "rss_tree_mb_peak": s["rss_tree_mb_peak"],
        "pss_tree_mb_peak": s["pss_tree_mb_peak"],
        "chunk_kbps_min": s["chunk_kbps_min"],
        "chunk_kbps_max": s["chunk_kbps_max"],
        "chunk_kbps_stddev": s["chunk_kbps_stddev"],
        "psnr_mid": q["psnr"],
        "ssim_mid": q["ssim"],
        "seam_top_max_delta": seams["top_127_128"]["max_abs_jump_delta"],
        "seam_top_mean_delta": seams["top_127_128"]["mean_abs_jump_delta"],
        "seam_bot_max_delta": seams["bot_191_192"]["max_abs_jump_delta"],
        "seam_bot_mean_delta": seams["bot_191_192"]["mean_abs_jump_delta"],
        "decode_ok": metrics["decode"]["ok"],
        "zones_zero_exact": zones["all_zero_exact"],
        "zones_checked": f"{sum(1 for z in zones['zones'].values() if z['zero_exact'])}/{len(ZONE_NAMES)}",
        "zones_frames": zones["frames_expected"],
        "perf_live_sha256": metrics.get("output_sha256", {}).get("perf_live", ""),
        "quality_notx_sha256": metrics.get("output_sha256", {}).get("quality_notx", ""),
        "validate_text_sha256": metrics.get("output_sha256", {}).get("validate_text", ""),
        "equivalence_group": "",
        "binary_sha256": metrics.get("binary_sha256", ""),
        "noop_sha256": metrics.get("noop_sha256", ""),
        "asset_source": c.get("asset_source", ""),
        "metrics_path": metrics.get("metrics_path", ""),
    }


def render_table(rows):
    headers = [
        "preset", "la", "estado", "grupo", "sha256 perf/notx (12)",
        "wall_s", "fps", "encode_ms med/p95/max",
        "CPU% med/max", "RSS x264/árbol MB", "PSS x264/árbol MB",
        "chunk_kbps min/max/σ", "PSNR mid", "SSIM mid",
        "seam top Δmax/mean", "seam bot Δmax/mean", "decode", "8 zonas 240f",
    ]
    lines = [
        "| " + " | ".join(headers) + " |",
        "|" + "|".join(["---"] * len(headers)) + "|",
    ]
    for row in rows:
        if row.get("status") != "OK":
            err = str(row.get("error", "")).replace("\n", " ").replace("|", "\\|")[:200]
            cells = [str(row["preset"]), str(row["lookahead"]), row["status"]] + ["-"] * (len(headers) - 4)
            cells.append(f"ERROR: {err}" if err else "-")
            lines.append("| " + " | ".join(cells) + " |")
            continue
        perf_sha = str(row.get("perf_live_sha256", ""))
        notx_sha = str(row.get("quality_notx_sha256", ""))
        cells = [
            str(row["preset"]),
            str(row["lookahead"]),
            "OK",
            str(row.get("equivalence_group", "")),
            f"{perf_sha[:12]}/{notx_sha[:12]}",
            fmt(row["wall_s_median"], 3),
            fmt(row["fps_median"], 2),
            f"{fmt(row['encode_ms_median'], 1)}/{fmt(row['encode_ms_p95'], 1)}/{fmt(row['encode_ms_max'], 1)}",
            f"{fmt(row['cpu_pct_median'], 1)}/{fmt(row['cpu_pct_max'], 1)}",
            f"{fmt(row['rss_x264_mb_peak'], 1)}/{fmt(row['rss_tree_mb_peak'], 1)}",
            f"{fmt(row['pss_x264_mb_peak'], 1)}/{fmt(row['pss_tree_mb_peak'], 1)}",
            f"{fmt(row['chunk_kbps_min'], 1)}/{fmt(row['chunk_kbps_max'], 1)}/{fmt(row['chunk_kbps_stddev'], 2)}",
            str(row["psnr_mid"]),
            str(row["ssim_mid"]),
            f"{row['seam_top_max_delta']}/{fmt(row['seam_top_mean_delta'], 3)}",
            f"{row['seam_bot_max_delta']}/{fmt(row['seam_bot_mean_delta'], 3)}",
            "sí" if row["decode_ok"] else "NO",
            f"{row['zones_checked']} ({row['zones_frames']}f) {'OK' if row['zones_zero_exact'] else 'FALLO'}",
        ]
        lines.append("| " + " | ".join(cells) + " |")
    return "\n".join(lines)


def assign_equivalence_groups(rows):
    """Agrupa variantes OK por (sha256 perf_live, sha256 quality_notx)."""
    groups = {}
    ordered = []
    for row in rows:
        if row.get("status") != "OK":
            row["equivalence_group"] = ""
            continue
        key = (row.get("perf_live_sha256", ""), row.get("quality_notx_sha256", ""))
        if key not in groups:
            gid = f"G{len(groups) + 1}"
            group = {
                "group": gid,
                "perf_live_sha256": key[0],
                "quality_notx_sha256": key[1],
                "members": [],
            }
            groups[key] = group
            ordered.append(group)
        row["equivalence_group"] = groups[key]["group"]
        groups[key]["members"].append(f"{row['preset']}:la{row['lookahead']}")
    return ordered


def render_equivalence_section(groups):
    lines = [
        "| grupo | miembros | bitstream-idéntico | perf_live sha256 | quality_notx sha256 |",
        "|---|---|---|---|---|",
    ]
    for g in groups:
        same = "sí" if len(g["members"]) > 1 else "no (único)"
        lines.append(
            f"| {g['group']} | {', '.join(g['members'])} | {same} | "
            f"`{g['perf_live_sha256']}` | `{g['quality_notx_sha256']}` |"
        )
    return "\n".join(lines)


def write_summaries(out_dir, title, rows, sections):
    out_dir = Path(out_dir)
    md = [f"# {title}", ""]
    all_groups = []
    for heading, section_rows, note in sections:
        md.append(f"## {heading}")
        if note:
            md.append("")
            md.append(note)
        md.append("")
        groups = assign_equivalence_groups(section_rows)
        all_groups.extend(groups)
        md.append(render_table(section_rows))
        md.append("")
        md.append(f"### Equivalencia de bitstream — {heading}")
        md.append("")
        md.append(render_equivalence_section(groups))
        md.append("")
        md.append("Las variantes del mismo grupo producen `perf_live.h264` y `quality_notx.h264` bitstream-idénticos: no elegir dos finalistas del mismo grupo ni repetir la fase de 120 s con ellas.")
        md.append("")
    md.append("## Notas de métricas")
    md.append("")
    md.append("- `encode_ms` y `chunk_kbps` proceden de `--telemetry` por chunk (48 frames); mediana/p95/máx sobre todos los chunks de todas las repeticiones.")
    md.append("- Salida de rendimiento y validación: modo aprobado real `--mode text --region 0,16,480,32 --text 'EN VIVO · #{chunk} · {time}' --text-bg transparent --dynamic-text --deblock-idc2`.")
    md.append("- Salida `notx` de calidad: pasada explícita `--mode text --text '' --text-bg transparent --deblock-idc2` sin `--dynamic-text`, con los mismos flags x264 estructurales (preset/lookahead/bitrate/deblock); no pinta texto.")
    md.append("- Con `--no-mbtree` y sin VBV (ABR `--bitrate` sin maxrate/bufsize), x264 no usa `rc-lookahead` para el bitstream (no añade delay de lookahead ni análisis de keyframes/MB-tree); por eso lookaheads distintos del mismo preset pueden dar SHA-256 idénticos. La tabla de grupos lo verifica por variante.")
    md.append("- RSS/PSS de x264 y del árbol se muestrean simultáneamente cada 5 ms desde `/proc`; el JSON conserva el snapshot del pico de árbol y del pico de x264.")
    md.append("- PSNR/SSIM `mid sin texto` compara el crop mid de la salida `notx` frente a `mid.h264` original (primeros 240 frames).")
    md.append("- `seam top/bot Δ` es |(Y[y+1]-Y[y]) salida de aislamiento - (Y[y+1]-Y[y]) noop| en y=127/128 y y=191/192.")
    md.append("- Las 8 zonas Y/C se comparan contra `noop` con el filtro PSNR de ffmpeg; son equivalentes a `validate_iso.py` (guard/strict Y/C arriba/abajo, 240 frames) y `mse=0` equivale a `max_abs=0` exacto.")
    md.append("- `metrics.json` registra SHA-256 del binario h264-stripe, del noop (y su procedencia/binario generador), del manifiesto del asset, de x264 y de `perf_live.h264`/`quality_notx.h264`/`validate_text.h264`.")
    md.append("- Crops comparativos y `metrics.json` de cada caso quedan en el directorio de salida indicado.")
    md_path = out_dir / "summary.md"
    md_path.write_text("\n".join(md) + "\n")
    json_path = out_dir / "summary.json"
    json_path.write_text(json.dumps(rows, indent=2, ensure_ascii=False))
    return md_path, json_path


def cmd_measure(args):
    work_dir = Path(args.work_dir or os.environ.get("WORK_DIR") or (ROOT / "benchmarks" / "work" / "exp_mid")).resolve()
    bin_path = Path(args.bin or os.environ.get("H264_STRIPE_BIN") or (ROOT / "target" / "release" / "h264-stripe")).resolve()
    x264_bin = Path(args.x264_bin or os.environ.get("X264_BIN") or (ROOT / "bin" / "x264-stripe-enc")).resolve()
    if not bin_path.is_file():
        raise ExperimentError(f"binario h264-stripe no existe: {bin_path}")
    x264_sha = verify_x264(x264_bin, args.allow_x264_sha_mismatch)
    noop_explicit = args.noop is not None
    metrics = measure_case(
        bin_path, x264_bin, x264_sha, Path(args.asset_dir).resolve(), None,
        Path(args.noop).resolve() if args.noop else None, noop_explicit,
        Path(args.out_dir).resolve(), args.preset, args.lookahead, args.reps, args.loops, args.validate_frames,
    )
    print(json.dumps(summary_row(metrics), ensure_ascii=False))
    return 0


def cmd_screen(args):
    work_dir = Path(args.work_dir or os.environ.get("WORK_DIR") or (ROOT / "benchmarks" / "work" / "exp_mid")).resolve()
    bin_path = Path(args.bin or os.environ.get("H264_STRIPE_BIN") or (ROOT / "target" / "release" / "h264-stripe")).resolve()
    x264_bin = Path(args.x264_bin or os.environ.get("X264_BIN") or (ROOT / "bin" / "x264-stripe-enc")).resolve()
    if not bin_path.is_file():
        raise ExperimentError(f"binario h264-stripe no existe: {bin_path}")
    bin_sha = sha256_file(bin_path)
    x264_sha = verify_x264(x264_bin, args.allow_x264_sha_mismatch)
    asset_dir, m, asset_info = resolve_asset(args, "720", work_dir, bin_path, x264_bin)
    out_dir = (Path(args.out_dir) if args.out_dir else work_dir / "screen" / time.strftime("run-%Y%m%d-%H%M%S")).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    noop_explicit = args.noop is not None
    noop_path = Path(args.noop).resolve() if args.noop else out_dir / "noop.h264"
    if not noop_explicit:
        make_noop(bin_path, asset_dir, noop_path)
    matrix = [
        ("medium", 40), ("medium", 20), ("medium", 10), ("medium", 5), ("medium", 0),
        ("faster", 10), ("faster", 0),
        ("veryfast", 10), ("veryfast", 0),
        ("superfast", 0),
    ]
    rows = []
    had_error = False
    for preset, la in matrix:
        case_dir = out_dir / "cases" / f"{preset}_la{la}"
        print(f"[screen] {preset} la={la} reps={args.reps} ...", flush=True)
        try:
            metrics = measure_case(
                bin_path, x264_bin, x264_sha, asset_dir, asset_info, noop_path, noop_explicit,
                case_dir, preset, la, args.reps, 1, args.validate_frames,
            )
            metrics["metrics_path"] = str(case_dir / "metrics.json")
            (case_dir / "metrics.json").write_text(json.dumps(metrics, indent=2, ensure_ascii=False))
            rows.append(summary_row(metrics))
        except Exception as e:  # noqa: BLE001
            status = "INCOMPATIBLE" if (preset == "superfast" and la == 0) else "ERROR"
            if status == "ERROR":
                had_error = True
            err_metrics = {
                "schema": 2, "status": status, "preset": preset, "lookahead": la,
                "error": str(e), "metrics_path": str(case_dir / "metrics.json"),
            }
            case_dir.mkdir(parents=True, exist_ok=True)
            (case_dir / "metrics.json").write_text(json.dumps(err_metrics, indent=2, ensure_ascii=False))
            rows.append(summary_row(err_metrics))
            print(f"[screen] {preset} la={la}: {status}: {e}", file=sys.stderr, flush=True)
    noop_sha = sha256_file(noop_path) if noop_path.is_file() else "N/A"
    md_path, json_path = write_summaries(
        out_dir, "Cribado corto RC/preset mid (720p, 240 frames)",
        rows,
        [("Matriz ejecutada", rows,
          f"Asset: `{asset_dir}` (source={asset_info.get('source')}, bitrate_kbps={asset_info.get('bitrate_kbps')}, deblock_idc={asset_info.get('deblock_idc')}); repeticiones: {args.reps}; binario: `{bin_path}` sha256 `{bin_sha}`; noop: `{noop_path}` sha256 `{noop_sha}`; x264 sha256: `{x264_sha}`.")],
    )
    print(f"[screen] resumen: {md_path}")
    print(f"[screen] resumen json: {json_path}")
    return 1 if had_error else 0


def parse_spec(spec):
    if ":" not in spec:
        raise ExperimentError(f"spec inválida '{spec}' (use preset:lookahead)")
    preset, la_s = spec.split(":", 1)
    if preset not in MID_PRESETS:
        raise ExperimentError(f"preset inválido en spec '{spec}'")
    try:
        la = int(la_s)
    except ValueError as e:
        raise ExperimentError(f"lookahead inválido en spec '{spec}'") from e
    if la < 0:
        raise ExperimentError(f"lookahead negativo en spec '{spec}'")
    return preset, la


def cmd_final(args):
    work_dir = Path(args.work_dir or os.environ.get("WORK_DIR") or (ROOT / "benchmarks" / "work" / "exp_mid")).resolve()
    bin_path = Path(args.bin or os.environ.get("H264_STRIPE_BIN") or (ROOT / "target" / "release" / "h264-stripe")).resolve()
    x264_bin = Path(args.x264_bin or os.environ.get("X264_BIN") or (ROOT / "bin" / "x264-stripe-enc")).resolve()
    if not bin_path.is_file():
        raise ExperimentError(f"binario h264-stripe no existe: {bin_path}")
    bin_sha = sha256_file(bin_path)
    x264_sha = verify_x264(x264_bin, args.allow_x264_sha_mismatch)
    baseline = parse_spec(args.baseline)
    finalists = [parse_spec(s) for s in args.finalist]
    if len(finalists) != 2:
        raise ExperimentError("final requiere exactamente dos --finalist preset:la (baseline + dos finalistas)")
    if baseline in finalists or finalists[0] == finalists[1]:
        raise ExperimentError(
            "baseline y finalistas deben ser configuraciones distintas; "
            "elija finalistas de grupos de bitstream distintos en summary.json del cribado"
        )
    out_dir = (Path(args.out_dir) if args.out_dir else work_dir / "final" / time.strftime("run-%Y%m%d-%H%M%S")).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    asset720, m720, info720 = resolve_asset(args, "720", work_dir, bin_path, x264_bin)
    noop720_explicit = args.noop is not None
    noop720 = Path(args.noop).resolve() if args.noop else out_dir / "noop_720.h264"
    if not noop720_explicit:
        make_noop(bin_path, asset720, noop720)
    rows_120 = []
    had_error = False
    specs_120 = [("baseline", baseline), ("finalist1", finalists[0]), ("finalist2", finalists[1])]
    for label, (preset, la) in specs_120:
        case_dir = out_dir / "120s" / f"{preset}_la{la}"
        print(f"[final-120s] {label} {preset} la={la} reps={args.reps} ...", flush=True)
        try:
            metrics = measure_case(
                bin_path, x264_bin, x264_sha, asset720, info720, noop720, noop720_explicit,
                case_dir, preset, la, args.reps, args.loops_120, 240,
            )
            metrics["metrics_path"] = str(case_dir / "metrics.json")
            metrics["role"] = label
            (case_dir / "metrics.json").write_text(json.dumps(metrics, indent=2, ensure_ascii=False))
            row = summary_row(metrics)
            row["role"] = label
            rows_120.append(row)
        except Exception as e:  # noqa: BLE001
            had_error = True
            err_metrics = {
                "schema": 2, "status": "ERROR", "preset": preset, "lookahead": la,
                "role": label, "error": str(e), "metrics_path": str(case_dir / "metrics.json"),
            }
            case_dir.mkdir(parents=True, exist_ok=True)
            (case_dir / "metrics.json").write_text(json.dumps(err_metrics, indent=2, ensure_ascii=False))
            row = summary_row(err_metrics)
            row["role"] = label
            rows_120.append(row)
            print(f"[final-120s] {label}: ERROR: {e}", file=sys.stderr, flush=True)

    asset1080, m1080, info1080 = resolve_asset(args, "1080", work_dir, bin_path, x264_bin)
    noop1080_explicit = args.noop_1080 is not None
    noop1080 = Path(args.noop_1080).resolve() if args.noop_1080 else out_dir / "noop_1080.h264"
    if not noop1080_explicit:
        make_noop(bin_path, asset1080, noop1080)
    rows_1080 = []
    for label, (preset, la) in [("finalist1", finalists[0]), ("finalist2", finalists[1])]:
        case_dir = out_dir / "1080p" / f"{preset}_la{la}"
        print(f"[final-1080p] {label} {preset} la={la} reps={args.confirm_reps} ...", flush=True)
        try:
            metrics = measure_case(
                bin_path, x264_bin, x264_sha, asset1080, info1080, noop1080, noop1080_explicit,
                case_dir, preset, la, args.confirm_reps, 1, 240,
            )
            metrics["metrics_path"] = str(case_dir / "metrics.json")
            metrics["role"] = label
            (case_dir / "metrics.json").write_text(json.dumps(metrics, indent=2, ensure_ascii=False))
            row = summary_row(metrics)
            row["role"] = label
            rows_1080.append(row)
        except Exception as e:  # noqa: BLE001
            had_error = True
            err_metrics = {
                "schema": 2, "status": "ERROR", "preset": preset, "lookahead": la,
                "role": label, "error": str(e), "metrics_path": str(case_dir / "metrics.json"),
            }
            case_dir.mkdir(parents=True, exist_ok=True)
            (case_dir / "metrics.json").write_text(json.dumps(err_metrics, indent=2, ensure_ascii=False))
            row = summary_row(err_metrics)
            row["role"] = label
            rows_1080.append(row)
            print(f"[final-1080p] {label}: ERROR: {e}", file=sys.stderr, flush=True)

    noop720_sha = sha256_file(noop720) if noop720.is_file() else "N/A"
    noop1080_sha = sha256_file(noop1080) if noop1080.is_file() else "N/A"
    md_path, json_path = write_summaries(
        out_dir, "Final RC/preset mid (120 s 720p + confirmación 1080p)",
        rows_120,
        [
            ("120 s (720p, loop=12)", rows_120,
             f"Baseline `{args.baseline}` + finalistas `{args.finalist[0]}`, `{args.finalist[1]}`; asset: `{asset720}` (source={info720.get('source')}, bitrate_kbps={info720.get('bitrate_kbps')}, deblock_idc={info720.get('deblock_idc')}); repeticiones: {args.reps}; binario: `{bin_path}` sha256 `{bin_sha}`; noop: `{noop720}` sha256 `{noop720_sha}`; x264 sha256: `{x264_sha}`."),
            ("Confirmación 1080p (10 s, finalistas)", rows_1080,
             f"Asset 1080p: `{asset1080}` (source={info1080.get('source')}, bitrate_kbps={info1080.get('bitrate_kbps')}, deblock_idc={info1080.get('deblock_idc')}); repeticiones: {args.confirm_reps}; binario: `{bin_path}` sha256 `{bin_sha}`; noop: `{noop1080}` sha256 `{noop1080_sha}`; mismas métricas de validez sobre 240 frames."),
        ],
    )
    print(f"[final] resumen: {md_path}")
    print(f"[final] resumen json: {json_path}")
    return 1 if had_error else 0


def add_common(parser):
    parser.add_argument("--bin", default=None, help="ruta a h264-stripe (o env H264_STRIPE_BIN)")
    parser.add_argument("--x264-bin", default=None, help="ruta a x264-stripe-enc (o env X264_BIN)")
    parser.add_argument("--work-dir", default=None, help="directorio de trabajo (o env WORK_DIR)")
    parser.add_argument("--prepare-bin", default=None,
                        help="binario para preparar assets nuevos (default: --bin experimental)")
    parser.add_argument("--allow-x264-sha-mismatch", action="store_true",
                        help="permite x264 con sha256 distinto del esperado")


def build_parser():
    p = argparse.ArgumentParser(description="Medición serializada de tuning RC/preset solo para mid")
    sub = p.add_subparsers(dest="cmd", required=True)

    pm = sub.add_parser("measure", help="medir un caso aislado")
    add_common(pm)
    pm.add_argument("--asset-dir", required=True)
    pm.add_argument("--noop", default=None)
    pm.add_argument("--out-dir", required=True)
    pm.add_argument("--preset", required=True, choices=MID_PRESETS)
    pm.add_argument("--lookahead", required=True, type=int)
    pm.add_argument("--reps", type=int, default=1)
    pm.add_argument("--loops", type=int, default=1)
    pm.add_argument("--validate-frames", type=int, default=240)
    pm.set_defaults(func=cmd_measure)

    ps = sub.add_parser("screen", help="cribado corto 10-20 s con repeticiones")
    add_common(ps)
    ps.add_argument("--asset-dir", default=None)
    ps.add_argument("--fixture", default=None)
    ps.add_argument("--noop", default=None)
    ps.add_argument("--out-dir", default=None)
    ps.add_argument("--reps", type=int, default=3)
    ps.add_argument("--validate-frames", type=int, default=240)
    ps.set_defaults(func=cmd_screen)

    pf = sub.add_parser("final", help="120 s baseline+2 finalistas y confirmación 1080p")
    add_common(pf)
    pf.add_argument("--asset-dir", default=None)
    pf.add_argument("--fixture", default=None)
    pf.add_argument("--asset-dir-1080", default=None)
    pf.add_argument("--fixture-1080", default=None)
    pf.add_argument("--noop", default=None)
    pf.add_argument("--noop-1080", default=None)
    pf.add_argument("--out-dir", default=None)
    pf.add_argument("--baseline", default="medium:40")
    pf.add_argument("--finalist", action="append", default=[])
    pf.add_argument("--reps", type=int, default=1)
    pf.add_argument("--confirm-reps", type=int, default=1)
    pf.add_argument("--loops-120", type=int, default=12)
    pf.set_defaults(func=cmd_final)
    return p


def main(argv=None):
    parser = build_parser()
    args = parser.parse_args(argv)
    if getattr(args, "reps", 1) <= 0:
        parser.error("--reps debe ser > 0")
    if getattr(args, "confirm_reps", 1) <= 0:
        parser.error("--confirm-reps debe ser > 0")
    if getattr(args, "loops", 1) <= 0:
        parser.error("--loops debe ser > 0")
    if getattr(args, "loops_120", 12) <= 0:
        parser.error("--loops-120 debe ser > 0")
    if getattr(args, "lookahead", 0) < 0:
        parser.error("--lookahead debe ser >= 0")
    try:
        return args.func(args)
    except ExperimentError as e:
        print(f"error: {e}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
