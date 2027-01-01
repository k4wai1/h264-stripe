#!/usr/bin/env python3
"""Probe RTMP loopback mínimo para validar Ping Response y Acknowledgement durante media.

Actúa como servidor RTMP local (solo loopback) para un cliente h264-stripe:
- handshake simple C0+C1/S0+S1+S2/C2
- connect/releaseStream/FCPublish/createStream/publish
- recibe tags FLV audio/vídeo como mensajes RTMP y los escribe a un FLV
- opcionalmente envía User Control Ping Request (evento 6) durante media y
  exige recibir Ping Response (evento 7) con el mismo timestamp
- opcionalmente envía Window Acknowledgement Size (tipo 5, message stream id 0),
  rellena con User Control Stream Begin (tipo 4 evento 0) hasta cruzar el umbral
  y exige recibir Acknowledgement (tipo 3) del cliente con timeout acotado
No usa dependencias externas ni red externa; solo sockets loopback.

Opciones relevantes (ver --help):
  --window-ack-size BYTES  Window Acknowledgement Size; 0 desactiva (default 262144)
  --ack-timeout SEGUNDOS   timeout acotado esperando Acknowledgement tipo 3 (default 10)
  --ping-after-media N     envía Ping Request tras N mensajes de media; 0 desactiva

Salidas relevantes:
  PING_RESPONSE_OK timestamp=0x12345678
  ACK_RECEIVED_OK seq=<u32>
"""
import argparse
import os
import socket
import struct
import sys
import time


class RtmpError(Exception):
    pass


class Undefined:
    pass


UNDEFINED = Undefined()


class SocketReader:
    def __init__(self, sock):
        self.sock = sock

    def read_exact(self, n):
        chunks = []
        remaining = n
        while remaining > 0:
            try:
                b = self.sock.recv(remaining)
            except socket.timeout:
                raise RtmpError("timeout esperando datos")
            if not b:
                raise RtmpError("EOF")
            chunks.append(b)
            remaining -= len(b)
        return b"".join(chunks)


class ChunkReader:
    def __init__(self, sock):
        self.sr = SocketReader(sock)
        self.chunk_size = 128
        self.streams = {}

    def read_message(self):
        while True:
            b = self.sr.read_exact(1)[0]
            fmt = b >> 6
            csid = b & 0x3F
            if csid == 0:
                csid = 64 + self.sr.read_exact(1)[0]
            elif csid == 1:
                x = self.sr.read_exact(2)
                csid = 64 + x[0] + x[1] * 256
            st = self.streams.setdefault(csid, {
                "init": False, "timestamp": 0, "delta": 0, "length": 0,
                "type": 0, "stream_id": 0, "ext": False, "last_fmt": 0,
                "buf": bytearray(),
            })
            if fmt != 3 and len(st["buf"]) > 0:
                raise RtmpError("nuevo mensaje antes de completar el anterior")
            if fmt == 0:
                h = self.sr.read_exact(11)
                ts3 = int.from_bytes(h[0:3], "big")
                length = int.from_bytes(h[3:6], "big")
                mtype = h[6]
                sid = int.from_bytes(h[7:11], "little")
                if ts3 == 0xFFFFFF:
                    ts = int.from_bytes(self.sr.read_exact(4), "big")
                    ext = True
                else:
                    ts = ts3
                    ext = False
                st.update({
                    "init": True, "timestamp": ts, "delta": 0, "length": length,
                    "type": mtype, "stream_id": sid, "ext": ext, "last_fmt": 0,
                    "buf": bytearray(),
                })
            elif fmt == 1:
                h = self.sr.read_exact(7)
                if not st["init"]:
                    raise RtmpError("fmt1 sin cabecera previa")
                d3 = int.from_bytes(h[0:3], "big")
                length = int.from_bytes(h[3:6], "big")
                mtype = h[6]
                if d3 == 0xFFFFFF:
                    delta = int.from_bytes(self.sr.read_exact(4), "big")
                    ext = True
                else:
                    delta = d3
                    ext = False
                st["timestamp"] = (st["timestamp"] + delta) & 0xFFFFFFFF
                st["delta"] = delta
                st["length"] = length
                st["type"] = mtype
                st["ext"] = ext
                st["last_fmt"] = 1
                st["buf"] = bytearray()
            elif fmt == 2:
                h = self.sr.read_exact(3)
                if not st["init"]:
                    raise RtmpError("fmt2 sin cabecera previa")
                d3 = int.from_bytes(h[0:3], "big")
                if d3 == 0xFFFFFF:
                    delta = int.from_bytes(self.sr.read_exact(4), "big")
                    ext = True
                else:
                    delta = d3
                    ext = False
                st["timestamp"] = (st["timestamp"] + delta) & 0xFFFFFFFF
                st["delta"] = delta
                st["ext"] = ext
                st["last_fmt"] = 2
                st["buf"] = bytearray()
            else:
                if not st["init"]:
                    raise RtmpError("fmt3 sin cabecera previa")
                ext_val = None
                if st["ext"]:
                    ext_val = int.from_bytes(self.sr.read_exact(4), "big")
                if len(st["buf"]) == 0:
                    if st["last_fmt"] == 0:
                        if ext_val is not None:
                            st["timestamp"] = ext_val
                    elif st["last_fmt"] in (1, 2):
                        if ext_val is not None:
                            st["delta"] = ext_val
                        st["timestamp"] = (st["timestamp"] + st["delta"]) & 0xFFFFFFFF
            remaining = st["length"] - len(st["buf"])
            to_read = min(self.chunk_size, remaining)
            if to_read > 0:
                st["buf"].extend(self.sr.read_exact(to_read))
            if len(st["buf"]) == st["length"]:
                msg = {
                    "csid": csid,
                    "type": st["type"],
                    "stream_id": st["stream_id"],
                    "timestamp": st["timestamp"],
                    "payload": bytes(st["buf"]),
                }
                st["buf"] = bytearray()
                return msg


def encode_message(csid, mtype, sid, ts, payload, chunk_size):
    ts &= 0xFFFFFFFF
    ext = ts >= 0xFFFFFF
    ts_field = 0xFFFFFF if ext else ts
    out = bytearray()
    out.append(csid & 0x3F)
    out.extend(ts_field.to_bytes(3, "big"))
    out.extend(len(payload).to_bytes(3, "big"))
    out.append(mtype)
    out.extend(sid.to_bytes(4, "little"))
    if ext:
        out.extend(ts.to_bytes(4, "big"))
    first = min(chunk_size, len(payload))
    out.extend(payload[:first])
    off = first
    while off < len(payload):
        out.append(0xC0 | (csid & 0x3F))
        if ext:
            out.extend(ts.to_bytes(4, "big"))
        n = min(chunk_size, len(payload) - off)
        out.extend(payload[off:off + n])
        off += n
    return bytes(out)


def amf0_encode_value(v):
    out = bytearray()
    if isinstance(v, bool):
        out.append(0x01)
        out.append(1 if v else 0)
    elif isinstance(v, (int, float)):
        out.append(0x00)
        out.extend(struct.pack(">d", float(v)))
    elif isinstance(v, str):
        b = v.encode("utf-8")
        if len(b) > 0xFFFF:
            out.append(0x0C)
            out.extend(len(b).to_bytes(4, "big"))
            out.extend(b)
        else:
            out.append(0x02)
            out.extend(len(b).to_bytes(2, "big"))
            out.extend(b)
    elif v is None:
        out.append(0x05)
    elif isinstance(v, Undefined):
        out.append(0x06)
    elif isinstance(v, dict):
        out.append(0x03)
        for k, val in v.items():
            kb = k.encode("utf-8")
            out.extend(len(kb).to_bytes(2, "big"))
            out.extend(kb)
            out.extend(amf0_encode_value(val))
        out.extend(b"\x00\x00\x09")
    elif isinstance(v, list):
        out.append(0x0A)
        out.extend(len(v).to_bytes(4, "big"))
        for item in v:
            out.extend(amf0_encode_value(item))
    else:
        raise RtmpError(f"AMF0 encode tipo no soportado: {type(v)}")
    return bytes(out)


def amf0_decode_value(data, pos):
    if pos >= len(data):
        raise RtmpError("AMF0 truncado")
    marker = data[pos]
    pos += 1

    def need(n):
        nonlocal pos
        if pos + n > len(data):
            raise RtmpError("AMF0 truncado")
        s = data[pos:pos + n]
        pos += n
        return s

    if marker == 0x00:
        return struct.unpack(">d", need(8))[0], pos
    if marker == 0x01:
        return need(1)[0] != 0, pos
    if marker == 0x02:
        n = int.from_bytes(need(2), "big")
        return need(n).decode("utf-8"), pos
    if marker == 0x03:
        props = {}
        while True:
            klen = int.from_bytes(need(2), "big")
            if klen == 0 and pos < len(data) and data[pos] == 0x09:
                pos += 1
                break
            key = need(klen).decode("utf-8")
            val, pos = amf0_decode_value(data, pos)
            props[key] = val
        return props, pos
    if marker == 0x05:
        return None, pos
    if marker == 0x06:
        return UNDEFINED, pos
    if marker == 0x08:
        _count = int.from_bytes(need(4), "big")
        props = {}
        while True:
            klen = int.from_bytes(need(2), "big")
            if klen == 0 and pos < len(data) and data[pos] == 0x09:
                pos += 1
                break
            key = need(klen).decode("utf-8")
            val, pos = amf0_decode_value(data, pos)
            props[key] = val
        return props, pos
    if marker == 0x0A:
        count = int.from_bytes(need(4), "big")
        if count > len(data):
            raise RtmpError("AMF0 array count excesivo")
        arr = []
        for _ in range(count):
            val, pos = amf0_decode_value(data, pos)
            arr.append(val)
        return arr, pos
    if marker == 0x0C:
        n = int.from_bytes(need(4), "big")
        return need(n).decode("utf-8"), pos
    raise RtmpError(f"AMF0 tipo 0x{marker:02x} no soportado")


def amf0_decode_all(data):
    pos = 0
    vals = []
    while pos < len(data):
        val, pos = amf0_decode_value(data, pos)
        vals.append(val)
    return vals


def command_payload(name, txid, cmd_obj, args):
    vals = [name, txid, cmd_obj] + list(args)
    return b"".join(amf0_encode_value(v) for v in vals)


def parse_listen(spec):
    if spec.startswith("["):
        end = spec.find("]")
        if end < 0:
            raise ValueError("IPv6 sin ']'")
        host = spec[1:end]
        rest = spec[end + 1:]
        port = int(rest[1:]) if rest.startswith(":") else 1935
    elif ":" in spec:
        host, port_s = spec.rsplit(":", 1)
        port = int(port_s)
    else:
        host, port = spec, 1935
    if host not in ("127.0.0.1", "localhost", "::1"):
        raise ValueError(f"listen host no loopback rechazado: {host}")
    if host == "localhost":
        host = "127.0.0.1"
    if not (1 <= port <= 65535):
        raise ValueError(f"puerto inválido: {port}")
    return host, port


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--listen", default="127.0.0.1:1935")
    ap.add_argument("--out", required=True)
    ap.add_argument("--ping-after-media", type=int, default=10)
    ap.add_argument("--window-ack-size", type=int, default=262144,
                    help="Window Acknowledgement Size en bytes; 0 desactiva (default 262144)")
    ap.add_argument("--ack-timeout", type=float, default=10.0,
                    help="timeout (s) esperando Acknowledgement tipo 3 (default 10)")
    ap.add_argument("--timeout", type=float, default=60.0)
    args = ap.parse_args()
    if args.window_ack_size < 0:
        print("error: --window-ack-size debe ser >= 0", file=sys.stderr)
        return 2
    if args.window_ack_size > 0 and args.ack_timeout <= 0:
        print("error: --ack-timeout debe ser > 0", file=sys.stderr)
        return 2

    try:
        host, port = parse_listen(args.listen)
    except ValueError as e:
        print(f"error: {e}", file=sys.stderr)
        return 2

    family = socket.AF_INET6 if ":" in host else socket.AF_INET
    srv = socket.socket(family, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind((host, port))
    srv.listen(1)
    print(f"probe listening on {host}:{port}", flush=True)

    conn, addr = srv.accept()
    sock_timeout = args.timeout
    if args.window_ack_size > 0:
        sock_timeout = min(args.timeout, max(3.0, args.ack_timeout))
    conn.settimeout(sock_timeout)
    print(f"probe accepted {addr}", flush=True)

    try:
        # Handshake simple.
        c0c1 = SocketReader(conn).read_exact(1537)
        if c0c1[0] != 3:
            raise RtmpError(f"C0 versión {c0c1[0]} != 3")
        c1 = c0c1[1:]
        s1 = b"\x00\x00\x00\x00\x00\x00\x00\x00" + os.urandom(1528)
        conn.sendall(b"\x03" + s1 + c1)
        c2 = SocketReader(conn).read_exact(1536)
        if c2 != s1:
            raise RtmpError("C2 no es eco de S1")
        print("probe handshake OK", flush=True)

        reader = ChunkReader(conn)
        server_chunk = 4096
        conn.sendall(encode_message(2, 1, 0, 0, server_chunk.to_bytes(4, "big"), 128))
        conn.sendall(encode_message(2, 5, 0, 0, (2_500_000).to_bytes(4, "big"), server_chunk))
        # Set Peer Bandwidth (tipo 6): el cliente debe responder Window Ack Size (tipo 5).
        conn.sendall(encode_message(2, 6, 0, 0, (2_500_000).to_bytes(4, "big") + b"\x02", server_chunk))

        stream_id = 1
        published = False
        while not published:
            msg = reader.read_message()
            if msg["type"] == 1 and len(msg["payload"]) == 4:
                reader.chunk_size = int.from_bytes(msg["payload"], "big") & 0x7FFFFFFF
                print(f"probe client chunk_size={reader.chunk_size}", flush=True)
                continue
            if msg["type"] == 2 and len(msg["payload"]) == 4:
                continue
            if msg["type"] not in (17, 20):
                continue
            payload = msg["payload"]
            if msg["type"] == 17 and payload[:1] == b"\x00":
                payload = payload[1:]
            vals = amf0_decode_all(payload)
            if len(vals) < 2:
                continue
            name = vals[0]
            txid = vals[1] if isinstance(vals[1], (int, float)) else 0.0
            if name == "connect":
                resp = command_payload(
                    "_result", txid,
                    {"fmsVer": "FMS/3,0,1,123", "capabilities": 31},
                    [{"level": "status", "code": "NetConnection.Connect.Success",
                      "description": "Connection succeeded.", "objectEncoding": 0}],
                )
                conn.sendall(encode_message(3, 20, 0, 0, resp, server_chunk))
                print("probe connect -> _result success", flush=True)
            elif name in ("releaseStream", "FCPublish"):
                resp = command_payload("_result", txid, None, [None])
                conn.sendall(encode_message(3, 20, 0, 0, resp, server_chunk))
                print(f"probe {name} -> _result", flush=True)
            elif name == "createStream":
                resp = command_payload("_result", txid, None, [1.0])
                conn.sendall(encode_message(3, 20, 0, 0, resp, server_chunk))
                print("probe createStream -> stream_id=1", flush=True)
            elif name == "publish":
                status = {"level": "status", "code": "NetStream.Publish.Start",
                          "description": "Start publishing"}
                resp = command_payload("onStatus", 0.0, None, [status])
                conn.sendall(encode_message(5, 20, stream_id, 0, resp, server_chunk))
                print("probe publish -> onStatus Publish.Start", flush=True)
                published = True
            else:
                print(f"probe ignoring command {name}", flush=True)

        window_ack_size = args.window_ack_size
        ack_ok = False
        ack_seq = None
        ack_deadline = None
        ack_fill_target = 0
        ack_fill_bytes = 0
        ack_fill_msg = encode_message(2, 4, 0, 0, b"\x00\x00\x00\x00\x00\x01", server_chunk)
        if window_ack_size > 0:
            conn.sendall(encode_message(
                2, 5, 0, 0, window_ack_size.to_bytes(4, "big"), server_chunk
            ))
            ack_fill_target = window_ack_size + 128
            print(f"probe sent Window Acknowledgement Size={window_ack_size}", flush=True)

        ping_after = args.ping_after_media
        ping_sent = False
        ping_ok = False
        ping_ts = b"\x12\x34\x56\x78"
        media_count = 0
        video_count = 0
        audio_count = 0
        flv_bytes = 0

        with open(args.out, "wb") as flv:
            flv.write(b"FLV\x01\x05" + (9).to_bytes(4, "big") + b"\x00\x00\x00\x00")
            flv_bytes += 13
            eof = False
            while not eof:
                try:
                    msg = reader.read_message()
                except RtmpError as e:
                    if str(e) == "EOF":
                        eof = True
                        break
                    raise
                if ack_deadline is not None and not ack_ok and time.monotonic() > ack_deadline:
                    raise RtmpError(
                        f"timeout esperando Acknowledgement tipo3 (window={window_ack_size}, "
                        f"fill_bytes={ack_fill_bytes}, target={ack_fill_target})"
                    )
                mtype = msg["type"]
                payload = msg["payload"]
                if mtype == 1 and len(payload) == 4:
                    reader.chunk_size = int.from_bytes(payload, "big") & 0x7FFFFFFF
                    print(f"probe client chunk_size={reader.chunk_size}", flush=True)
                    continue
                if mtype == 2:
                    continue
                if mtype in (8, 9):
                    ts = msg["timestamp"] & 0xFFFFFFFF
                    tag = bytearray()
                    tag.append(mtype)
                    tag.extend(len(payload).to_bytes(3, "big"))
                    tag.extend((ts & 0xFFFFFF).to_bytes(3, "big"))
                    tag.append((ts >> 24) & 0xFF)
                    tag.extend(b"\x00\x00\x00")
                    tag.extend(payload)
                    tag.extend((11 + len(payload)).to_bytes(4, "big"))
                    flv.write(tag)
                    flv_bytes += len(tag)
                    media_count += 1
                    if mtype == 8:
                        audio_count += 1
                    else:
                        video_count += 1
                    if ping_after > 0 and (not ping_sent) and media_count >= max(1, ping_after):
                        ping_payload = b"\x00\x06" + ping_ts
                        conn.sendall(encode_message(2, 4, 0, 0, ping_payload, server_chunk))
                        ping_sent = True
                        print(
                            f"probe sent Ping Request after media_count={media_count}",
                            flush=True,
                        )
                    if window_ack_size > 0 and (not ack_ok) and ack_fill_bytes < ack_fill_target:
                        for _ in range(64):
                            if ack_fill_bytes >= ack_fill_target:
                                break
                            conn.sendall(ack_fill_msg)
                            ack_fill_bytes += len(ack_fill_msg)
                        if ack_fill_bytes >= ack_fill_target and ack_deadline is None:
                            ack_deadline = time.monotonic() + args.ack_timeout
                            print(
                                f"probe window ack fill reached bytes={ack_fill_bytes} "
                                f"target={ack_fill_target}",
                                flush=True,
                            )
                elif mtype == 4:
                    if len(payload) >= 2:
                        event = int.from_bytes(payload[0:2], "big")
                        if event == 7 and len(payload) >= 6:
                            if payload[2:6] == ping_ts:
                                ping_ok = True
                                print(
                                    "PING_RESPONSE_OK timestamp=0x12345678",
                                    flush=True,
                                )
                            else:
                                print(
                                    f"probe Ping Response con timestamp distinto: {payload.hex()}",
                                    flush=True,
                                )
                elif mtype == 3:
                    if len(payload) >= 4:
                        seq = int.from_bytes(payload[0:4], "big")
                        if window_ack_size > 0:
                            if not ack_ok:
                                ack_ok = True
                                ack_seq = seq
                                print(f"ACK_RECEIVED_OK seq={seq}", flush=True)
                            else:
                                print(f"ACK_RECEIVED_EXTRA seq={seq}", flush=True)
                    else:
                        print("probe Acknowledgement truncado", flush=True)
                elif mtype == 5:
                    # Window Acknowledgement Size del cliente.
                    pass
                elif mtype in (17, 20):
                    try:
                        body = payload[1:] if (mtype == 17 and payload[:1] == b"\x00") else payload
                        vals = amf0_decode_all(body)
                        if vals and vals[0] in ("_error",):
                            print(f"probe client command {vals[0]}", flush=True)
                    except RtmpError:
                        pass

        if ping_sent and not ping_ok:
            print("error: no se recibió Ping Response durante media", file=sys.stderr)
            return 1
        if window_ack_size > 0 and not ack_ok:
            print(
                f"error: no se recibió Acknowledgement tipo3 "
                f"(window={window_ack_size}, fill_bytes={ack_fill_bytes}, "
                f"target={ack_fill_target})",
                file=sys.stderr,
            )
            return 1
        print(
            f"probe done media={media_count} video={video_count} audio={audio_count} "
            f"ping_sent={ping_sent} ping_ok={ping_ok} "
            f"window_ack_size={window_ack_size} ack_ok={ack_ok} ack_seq={ack_seq} "
            f"ack_fill_bytes={ack_fill_bytes} flv_bytes={flv_bytes}",
            flush=True,
        )
        return 0
    except RtmpError as e:
        print(f"probe error: {e}", file=sys.stderr)
        return 1
    finally:
        try:
            conn.close()
        except Exception:
            pass
        try:
            srv.close()
        except Exception:
            pass


if __name__ == "__main__":
    sys.exit(main())
