#!/usr/bin/env python3
"""Prueba el protocolo persistente HSD1 contra FFmpeg local, frame a frame.

Uso:
  python3 scripts/slim_decoder_protocol_test.py \
    --decoder-bin benchmarks/work/exp_slim/ci-bin/h264-stripe-dec \
    --ffmpeg ffmpeg \
    --case stress_motion_720p:1280:720:streams/stress_motion_720p_10s.h264 \
    --case norm_720p:1280:720:streams/norm_720p_10s.h264 \
    --case stress_motion_1080p:1920:1080:streams/stress_motion_1080p_10s.h264

Cada caso es NAME:WIDTH:HEIGHT:PATH_H264_ANNEX_B. El script replica la
política del adaptador Rust: reutiliza el proceso mientras la geometría no
cambia (p. ej. 720p -> 720p) y lo reinicia cuando cambia (p. ej. 720p ->
1080p). Tras cada pista envía FLUSH y verifica que no sobran frames. La
comparación es byte a byte contra `ffmpeg -f rawvideo -pix_fmt yuv420p`.
"""
import argparse
import hashlib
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


def compare_case(dec, ffmpeg, name, w, h, path):
    frame_size = w * h * 3 // 2
    ref = subprocess.Popen(
        [ffmpeg, "-v", "error", "-i", path, "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    with open(path, "rb") as f:
        data = f.read()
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

    for frame in dec.send_data(data, end_of_chunk=True):
        compare_frame(frame)
    for frame in dec.flush_frames():
        compare_frame(frame)
    extra = ref.stdout.read(1)
    ref_err = ref.stderr.read().decode("utf-8", "replace").strip()
    rc = ref.wait()
    if extra:
        raise ProtocolError(f"{name}: FFmpeg devolvió frames extra")
    if rc != 0 or ref_err:
        raise ProtocolError(f"{name}: FFmpeg rc={rc} stderr={ref_err!r}")
    return frames, digest.hexdigest()


def parse_case(spec):
    parts = spec.split(":", 3)
    if len(parts) != 4:
        raise SystemExit(f"--case inválido '{spec}' (NAME:WIDTH:HEIGHT:PATH)")
    name, w, h, path = parts
    return name, int(w), int(h), path


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--decoder-bin", required=True)
    ap.add_argument("--ffmpeg", default="ffmpeg")
    ap.add_argument("--case", action="append", required=True, metavar="NAME:W:H:PATH")
    args = ap.parse_args()

    cases = [parse_case(c) for c in args.case]
    dec = PersistentDecoder(args.decoder_bin)
    last_fmt = None
    last_pid = None
    ok = True
    try:
        for name, w, h, path in cases:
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
            frames, digest = compare_case(dec, args.ffmpeg, name, w, h, path)
            transition = (
                "start" if last_fmt is None
                else ("same-format-reuse" if last_fmt == fmt else "geometry-restart")
            )
            print(
                f"{name}: {w}x{h} frames={frames} pid={pid} transition={transition} "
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
