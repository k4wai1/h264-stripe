#!/usr/bin/env python3
"""Prueba el protocolo persistente HSD1 contra FFmpeg local, frame a frame.

Uso:
  python3 scripts/slim_decoder_protocol_test.py \
    --decoder-bin benchmarks/work/exp_slim/ci-bin/h264-stripe-dec \
    --ffmpeg ffmpeg \
    --case stress_motion_720p:1280:720:streams/stress_motion_720p_10s.h264 \
    --chunked-case stress_motion_720p_mid:benchmarks/work/yt_lite/asset:48:fixed

Cada `--case` es NAME:WIDTH:HEIGHT:PATH_H264_ANNEX_B (pista completa en un DATA).
Cada `--chunked-case` es NAME:ASSET_DIR:CHUNK_FRAMES[:fixed|legacy] y divide
`mid.h264` usando los offsets FrameIdx de `manifest.json` en chunks de
CHUNK_FRAMES frames, cada uno con DATA_FLAG_END_OF_CHUNK:
  - fixed: framing corregido de PersistentMidChunks::read_chunk (fronteras al
    final de la última VCL de cada chunk; el prefijo SPS/PPS/AUD/SEI del
    siguiente IDR va al inicio del chunk siguiente).
  - legacy: framing antiguo (primer chunk 0..frames[48].offset; siguientes
    data[..header_len] + span de 48 frames) para reproducir el bug de flush
    con SPS/PPS colgantes.

El script replica la política del adaptador Rust: reutiliza el proceso mientras
la geometría no cambia (p. ej. 720p -> 720p) y lo reinicia cuando cambia
(p. ej. 720p -> 1080p). Compara byte a byte contra `ffmpeg -f rawvideo
-pix_fmt yuv420p`, verifica el número de frames esperado, mismo PID dentro de
cada caso y FLUSH final sin frames extra.
"""
import argparse
import hashlib
import json
import os
import struct
import subprocess
import sys

MAGIC = b"HSD1"
CMD_CONFIG = b"C"
CMD_DATA = b"D"
CMD_FLUSH = b"F"
CMD_QUIT = b"Q"
RESP_ACK = b"A"
RESP_FRAME = b"F"
RESP_ERROR = b"E"


class ProtocolError(RuntimeError):
    pass


class PersistentDecoder:
    def __init__(self, path):
        self.path = path
        self.proc = None
        self.format = None

    def start(self):
        self.proc = subprocess.Popen(
            [self.path],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=None,
        )
        magic = self._read_exact(4)
        if magic != MAGIC:
            self.kill()
            raise ProtocolError(f"magic inválido {magic!r} de {self.path}")
        return self.proc.pid

    @property
    def pid(self):
        return self.proc.pid if self.proc else None

    def _read_exact(self, n):
        if n == 0:
            return b""
        out = bytearray()
        while len(out) < n:
            chunk = self.proc.stdout.read(n - len(out))
            if not chunk:
                raise ProtocolError(f"EOF inesperado leyendo {n} bytes del decoder")
            out.extend(chunk)
        return bytes(out)

    def _read_error(self):
        ln = struct.unpack("<I", self._read_exact(4))[0]
        msg = self._read_exact(ln).decode("utf-8", "replace")
        return msg.strip()

    def _read_until_ack(self, expected_fmt):
        frames = 0
        while True:
            tag = self._read_exact(1)
            if tag == RESP_ACK:
                return frames
            if tag == RESP_FRAME:
                hdr = self._read_exact(14)
                w, h, pix, reserved, ln = struct.unpack("<IIBBI", hdr)
                if reserved != 0 or pix != 0 or (w, h) != expected_fmt:
                    raise ProtocolError(
                        f"cabecera frame inválida: {w}x{h} pix={pix} reserved={reserved} len={ln}"
                    )
                frame_size = w * h * 3 // 2
                if ln != frame_size:
                    raise ProtocolError(f"payload frame {ln} != {frame_size}")
                payload = self._read_exact(ln)
                frames += 1
                yield payload
            elif tag == RESP_ERROR:
                msg = self._read_error()
                raise ProtocolError(f"decoder error: {msg}")
            else:
                raise ProtocolError(f"tag inesperado {tag!r}")

    def configure(self, w, h):
        fmt = (w, h)
        if self.proc is not None and self.format == fmt:
            return False  # mismo formato: se reutiliza el proceso sin CONFIG
        if self.proc is not None:
            self.quit()
        self.start()
        self.proc.stdin.write(CMD_CONFIG + struct.pack("<IIBB", w, h, 0, 0))
        self.proc.stdin.flush()
        tag = self._read_exact(1)
        if tag == RESP_ERROR:
            raise ProtocolError(f"CONFIG error: {self._read_error()}")
        if tag != RESP_ACK:
            raise ProtocolError(f"CONFIG respuesta inesperada {tag!r}")
        self.format = fmt
        return True

    def send_data(self, data, end_of_chunk=True):
        if self.format is None:
            raise ProtocolError("send_data sin CONFIG")
        flags = 1 if end_of_chunk else 0
        self.proc.stdin.write(CMD_DATA + struct.pack("<BI", flags, len(data)))
        self.proc.stdin.write(data)
        self.proc.stdin.flush()
        yield from self._read_until_ack(self.format)

    def flush_frames(self):
        if self.proc is None:
            return
        self.proc.stdin.write(CMD_FLUSH)
        self.proc.stdin.flush()
        yield from self._read_until_ack(self.format)

    def flush(self):
        return sum(1 for _ in self.flush_frames())

    def quit(self):
        if self.proc is None:
            return
        try:
            self.proc.stdin.write(CMD_QUIT)
            self.proc.stdin.flush()
            self.proc.stdin.close()
        except (BrokenPipeError, OSError):
            pass
        rc = self.proc.wait()
        self.proc = None
        self.format = None
        if rc != 0:
            raise ProtocolError(f"decoder terminó con rc={rc}")

    def kill(self):
        if self.proc is not None:
            try:
                self.proc.kill()
            except OSError:
                pass
            try:
                self.proc.wait()
            except OSError:
                pass
            self.proc = None
            self.format = None


def read_exact_stream(stream, n):
    buf = bytearray()
    while len(buf) < n:
        chunk = stream.read(n - len(buf))
        if not chunk:
            break
        buf.extend(chunk)
    return bytes(buf)


def load_mid_asset(asset_dir):
    with open(os.path.join(asset_dir, "manifest.json"), "r", encoding="utf-8") as f:
        m = json.load(f)
    mid = next((s for s in m["stripes"] if s.get("name") == "mid"), None)
    if mid is None:
        raise ProtocolError(f"{asset_dir}: manifest sin stripe mid")
    frames = []
    for g in m["gops"]:
        st = next((s for s in g["stripes"] if s.get("name") == "mid"), None)
        if st is None:
            raise ProtocolError(f"{asset_dir}: GOP sin stripe mid")
        frames.extend(st["frames"])
    if len(frames) != int(m["frame_count"]):
        raise ProtocolError(
            f"{asset_dir}: frames mid {len(frames)} != frame_count {m['frame_count']}"
        )
    mid_path = os.path.join(asset_dir, mid["file"])
    with open(mid_path, "rb") as f:
        data = f.read()
    return int(m["logical_w"]), int(mid["visible_h"]), frames, data, mid_path


def build_mid_chunks(asset_dir, chunk_frames, mode):
    w, h, frames, data, mid_path = load_mid_asset(asset_dir)
    if chunk_frames <= 0:
        raise ProtocolError("CHUNK_FRAMES debe ser > 0")
    if mode not in ("fixed", "legacy"):
        raise ProtocolError(f"modo de chunk inválido: {mode}")
    chunks = []
    if mode == "fixed":
        for start in range(0, len(frames), chunk_frames):
            count = min(chunk_frames, len(frames) - start)
            start_byte = 0 if start == 0 else frames[start - 1]["offset"] + frames[start - 1]["length"]
            if start + count == len(frames):
                end_byte = len(data)  # incluye cualquier trailing final
            else:
                last = frames[start + count - 1]
                end_byte = last["offset"] + last["length"]
            if not (0 <= start_byte <= end_byte <= len(data)):
                raise ProtocolError(
                    f"rango fixed inválido {start_byte}..{end_byte} para {mid_path}"
                )
            chunks.append(data[start_byte:end_byte])
    else:
        header_len = frames[0]["offset"]
        for start in range(0, len(frames), chunk_frames):
            count = min(chunk_frames, len(frames) - start)
            end_idx = start + count
            end_byte = frames[end_idx]["offset"] if end_idx < len(frames) else len(data)
            if start == 0:
                chunks.append(data[0:end_byte])
            else:
                start_byte = frames[start]["offset"]
                chunks.append(data[:header_len] + data[start_byte:end_byte])
    return w, h, frames, data, mid_path, chunks


def run_compare(dec, ffmpeg, name, w, h, path, chunks=None, expected_frames=None, chunk_mode=None):
    frame_size = w * h * 3 // 2
    pid_start = dec.pid
    ref = subprocess.Popen(
        [ffmpeg, "-v", "error", "-i", path, "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    frames = 0
    digest = hashlib.sha256()
    max_abs = 0

    def compare_frame(frame):
        nonlocal frames, max_abs
        if len(frame) != frame_size:
            raise ProtocolError(f"{name}: frame {len(frame)} != {frame_size}")
        expected = read_exact_stream(ref.stdout, frame_size)
        if len(expected) != frame_size:
            raise ProtocolError(
                f"{name}: FFmpeg devolvió frame incompleto en frame {frames} ({len(expected)})"
            )
        if frame != expected:
            for a, b in zip(frame, expected):
                d = abs(a - b)
                if d > max_abs:
                    max_abs = d
            raise ProtocolError(f"{name}: MISMATCH en frame {frames} (max_abs={max_abs})")
        digest.update(frame)
        frames += 1

    try:
        if chunks is None:
            with open(path, "rb") as f:
                data = f.read()
            for frame in dec.send_data(data, end_of_chunk=True):
                compare_frame(frame)
        else:
            for ci, chunk in enumerate(chunks):
                for frame in dec.send_data(chunk, end_of_chunk=True):
                    compare_frame(frame)
                if dec.pid != pid_start:
                    raise ProtocolError(
                        f"{name}: PID cambió durante chunk {ci}: {pid_start} -> {dec.pid}"
                    )
        for frame in dec.flush_frames():
            compare_frame(frame)
        extra = ref.stdout.read(1)
        ref_err = ref.stderr.read().decode("utf-8", "replace").strip()
        rc = ref.wait()
        if extra:
            raise ProtocolError(f"{name}: FFmpeg devolvió frames extra")
        if rc != 0 or ref_err:
            raise ProtocolError(f"{name}: FFmpeg rc={rc} stderr={ref_err!r}")
        if dec.pid != pid_start:
            raise ProtocolError(f"{name}: PID cambió ({pid_start} -> {dec.pid})")
        if expected_frames is not None and frames != expected_frames:
            raise ProtocolError(
                f"{name}: frames={frames} != esperados {expected_frames}"
            )
    except Exception:
        try:
            ref.kill()
        except OSError:
            pass
        raise
    info = f"frames={frames}"
    if chunks is not None:
        info += f" chunks={len(chunks)} chunk_frames={chunk_mode[1]} chunk_mode={chunk_mode[0]}"
    return frames, digest.hexdigest(), info


def parse_case(spec):
    parts = spec.split(":", 3)
    if len(parts) != 4:
        raise SystemExit(f"--case inválido '{spec}' (NAME:WIDTH:HEIGHT:PATH)")
    name, w, h, path = parts
    return name, int(w), int(h), path


def parse_chunked_case(spec):
    parts = spec.split(":")
    if len(parts) not in (3, 4):
        raise SystemExit(f"--chunked-case inválido '{spec}' (NAME:ASSET_DIR:CHUNK_FRAMES[:fixed|legacy])")
    name, asset_dir, cf = parts[0], parts[1], int(parts[2])
    mode = parts[3] if len(parts) == 4 else "fixed"
    return name, asset_dir, cf, mode


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--decoder-bin", required=True)
    ap.add_argument("--ffmpeg", default="ffmpeg")
    ap.add_argument("--case", action="append", default=[], metavar="NAME:W:H:PATH")
    ap.add_argument("--chunked-case", action="append", default=[],
                    metavar="NAME:ASSET_DIR:CHUNK_FRAMES[:fixed|legacy]")
    args = ap.parse_args()
    if not args.case and not args.chunked_case:
        raise SystemExit("falta --case o --chunked-case")

    jobs = []
    for spec in args.case:
        name, w, h, path = parse_case(spec)
        jobs.append({"name": name, "w": w, "h": h, "path": path, "chunks": None})
    for spec in args.chunked_case:
        name, asset_dir, cf, mode = parse_chunked_case(spec)
        w, h, frames, _data, path, chunks = build_mid_chunks(asset_dir, cf, mode)
        jobs.append({
            "name": name, "w": w, "h": h, "path": path, "chunks": chunks,
            "expected_frames": len(frames), "chunk_info": (mode, cf),
        })

    dec = PersistentDecoder(args.decoder_bin)
    last_fmt = None
    last_pid = None
    ok = True
    try:
        for job in jobs:
            name, w, h, path = job["name"], job["w"], job["h"], job["path"]
            fmt = (w, h)
            restarted = dec.configure(w, h)
            pid = dec.pid
            if last_fmt == fmt and pid != last_pid:
                raise ProtocolError(
                    f"{name}: mismo formato {w}x{h} pero cambió el PID ({last_pid} -> {pid})"
                )
            if last_fmt is not None and last_fmt != fmt and not restarted:
                raise ProtocolError(f"{name}: cambio de geometría sin reinicio")
            if last_fmt is not None and last_fmt != fmt and pid == last_pid:
                raise ProtocolError(f"{name}: cambio de geometría reutilizó el PID {pid}")
            frames, digest, info = run_compare(
                dec, args.ffmpeg, name, w, h, path,
                chunks=job["chunks"],
                expected_frames=job.get("expected_frames"),
                chunk_mode=job.get("chunk_info"),
            )
            transition = (
                "start" if last_fmt is None
                else ("same-format-reuse" if last_fmt == fmt else "geometry-restart")
            )
            print(
                f"{name}: {w}x{h} {info} pid={pid} transition={transition} "
                f"sha256={digest} bit_exact=OK"
            )
            last_fmt = fmt
            last_pid = pid
    except Exception as e:
        ok = False
        print(f"FAIL: {e}", file=sys.stderr)
    finally:
        try:
            dec.quit()
        except Exception as e:
            ok = False
            print(f"FAIL cierre decoder: {e}", file=sys.stderr)
        dec.kill()
    print("ALL_BIT_EXACT" if ok else "FAILED")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
