#!/usr/bin/env python3
"""Validador estructural reproducible del FLV generado por --mux-engine rust.

Comprueba cabecera FLV v1, flags, PreviousTagSize, timestamps de 24+8 bits,
AVCDecoderConfigurationRecord, ausencia de SPS/PPS/AUD en AVCC, ASC de audio
y DTS exactos de audio (frame_idx * 1024 * 1000 // sample_rate).
No invoca FFmpeg; es intencionadamente offline y sin dependencias externas.
"""
import argparse
import sys

AAC_RATES = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000,
    22050, 16000, 12000, 11025, 8000, 7350,
]


def fail(msg):
    print(f"FAIL: {msg}", file=sys.stderr)
    sys.exit(1)


def parse_flv(path, expect_flags):
    with open(path, "rb") as f:
        data = f.read()
    if len(data) < 13:
        fail(f"archivo FLV demasiado corto ({len(data)} bytes)")
    if data[0:3] != b"FLV" or data[3] != 1:
        fail("cabecera FLV v1 inválida")
    flags = data[4]
    if expect_flags is not None and flags != expect_flags:
        fail(f"flags FLV 0x{flags:02x} != esperado 0x{expect_flags:02x}")
    if int.from_bytes(data[5:9], "big") != 9:
        fail("DataOffset FLV != 9")
    if int.from_bytes(data[9:13], "big") != 0:
        fail("PreviousTagSize0 != 0")
    pos = 13
    tags = []
    while pos < len(data):
        if pos + 11 > len(data):
            fail(f"tag truncado en offset {pos}")
        tag_type = data[pos]
        size = int.from_bytes(data[pos + 1:pos + 4], "big")
        ts_lower = int.from_bytes(data[pos + 4:pos + 7], "big")
        ts_ext = data[pos + 7]
        ts = ts_lower | (ts_ext << 24)
        stream_id = int.from_bytes(data[pos + 8:pos + 11], "big")
        if stream_id != 0:
            fail(f"StreamID != 0 en offset {pos}")
        start = pos + 11
        end = start + size
        if end + 4 > len(data):
            fail(f"payload/PreviousTagSize truncado en offset {pos}")
        payload = data[start:end]
        prev = int.from_bytes(data[end:end + 4], "big")
        if prev != 11 + size:
            fail(f"PreviousTagSize {prev} != {11 + size} en offset {end}")
        tags.append((tag_type, ts, payload))
        pos = end + 4
    if pos != len(data):
        fail("sobrantes al final del FLV")
    return flags, tags


def check_avcc(payload):
    avcc = payload[5:]
    if len(avcc) < 8:
        fail("AVCDecoderConfigurationRecord demasiado corto")
    if avcc[0] != 1:
        fail(f"configurationVersion={avcc[0]} != 1")
    if (avcc[4] & 0xFC) != 0xFC or (avcc[4] & 0x03) != 3:
        fail("lengthSizeMinusOne != 3 en avcC")
    if (avcc[5] & 0x1F) != 1:
        fail(f"numOfSequenceParameterSets={avcc[5] & 0x1F} != 1")
    pos = 6
    if pos + 2 > len(avcc):
        fail("avcC: falta longitud SPS")
    sps_len = int.from_bytes(avcc[pos:pos + 2], "big")
    pos += 2
    if sps_len == 0 or pos + sps_len > len(avcc):
        fail("avcC: longitud SPS inválida")
    if (avcc[pos] & 0x1F) != 7:
        fail("avcC: SPS no tiene NAL type 7")
    pos += sps_len
    if pos >= len(avcc):
        fail("avcC: falta numOfPictureParameterSets")
    if avcc[pos] != 1:
        fail(f"numOfPictureParameterSets={avcc[pos]} != 1")
    pos += 1
    if pos + 2 > len(avcc):
        fail("avcC: falta longitud PPS")
    pps_len = int.from_bytes(avcc[pos:pos + 2], "big")
    pos += 2
    if pps_len == 0 or pos + pps_len > len(avcc):
        fail("avcC: longitud PPS inválida")
    if (avcc[pos] & 0x1F) != 8:
        fail("avcC: PPS no tiene NAL type 8")
    pos += pps_len
    # Perfil High: extensión opcional de 4 bytes (chroma/bit depths + num SPS ext).
    if avcc[1] in (100, 110, 122, 144, 244):
        if pos + 4 != len(avcc):
            fail("avcC High: extensión de perfil con longitud inesperada")
        if avcc[pos + 3] != 0:
            fail("avcC High: numOfSequenceParameterSetExt != 0")
    elif pos != len(avcc):
        fail("avcC: bytes extra inesperados")
    return avcc[1], avcc[3]


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("flv")
    ap.add_argument("--expect-flags", type=lambda x: int(x, 0), default=0x05,
                    help="flags esperados en cabecera FLV (por defecto 0x05 audio+vídeo)")
    ap.add_argument("--fps", type=int, default=None,
                    help="si se indica, valida DTS de vídeo exactos frame_idx*1000//fps")
    args = ap.parse_args()

    flags, tags = parse_flv(args.flv, args.expect_flags)
    if not tags:
        fail("FLV sin tags")
    last_ts = 0
    for i, (_, ts, _) in enumerate(tags):
        if i == 0 and ts != 0:
            fail(f"primer tag con timestamp {ts} != 0")
        if ts < last_ts:
            fail(f"timestamps no monótonos: {ts} < {last_ts}")
        last_ts = ts

    video_seq = 0
    audio_seq = 0
    video_dts = []
    video_keyframes = []
    audio_raw_dts = []
    audio_cfg = None
    video_profile = None
    video_level = None

    for tag_type, ts, payload in tags:
        if tag_type == 9:  # video
            if len(payload) < 5:
                fail(f"tag vídeo demasiado corto en ts={ts}")
            frame_type = (payload[0] >> 4) & 0x0F
            codec = payload[0] & 0x0F
            if codec != 7:
                fail(f"CodecID={codec} != 7 (AVC)")
            packet_type = payload[1]
            if int.from_bytes(payload[2:5], "big") != 0:
                fail(f"CompositionTime != 0 en ts={ts}")
            if packet_type == 0:
                if video_seq > 0:
                    fail("AVC sequence header duplicado")
                if frame_type != 1:
                    fail("AVC sequence header sin FrameType keyframe")
                video_profile, video_level = check_avcc(payload)
                video_seq += 1
            elif packet_type == 1:
                if video_seq == 0:
                    fail("AVC NALU antes del sequence header")
                if frame_type not in (1, 2):
                    fail(f"FrameType vídeo inválido {frame_type}")
                pos = 5
                vcl = 0
                while pos < len(payload):
                    if pos + 4 > len(payload):
                        fail(f"AVCC truncado en ts={ts}")
                    nal_len = int.from_bytes(payload[pos:pos + 4], "big")
                    pos += 4
                    if nal_len == 0 or pos + nal_len > len(payload):
                        fail(f"longitud NAL AVCC inválida en ts={ts}")
                    nal_type = payload[pos] & 0x1F
                    if nal_type in (7, 8, 9):
                        fail(f"NAL duplicado type={nal_type} en payload AVCC ts={ts}")
                    if nal_type in (1, 5):
                        vcl += 1
                    pos += nal_len
                if vcl == 0:
                    fail(f"access unit sin VCL en ts={ts}")
                video_dts.append(ts)
                video_keyframes.append(frame_type == 1)
            else:
                fail(f"AVCPacketType={packet_type} inválido")
        elif tag_type == 8:  # audio
            if len(payload) < 2:
                fail(f"tag audio demasiado corto en ts={ts}")
            if (payload[0] >> 4) != 10:
                fail(f"SoundFormat={payload[0] >> 4} != 10 (AAC)")
            packet_type = payload[1]
            if packet_type == 0:
                if audio_seq > 0:
                    fail("AAC sequence header duplicado")
                if len(payload) != 4:
                    fail(f"ASC con longitud {len(payload) - 2} != 2")
                asc = payload[2:4]
                object_type = (asc[0] >> 3) & 0x1F
                sf_index = ((asc[0] & 0x07) << 1) | (asc[1] >> 7)
                ch_cfg = (asc[1] >> 3) & 0x0F
                if sf_index >= len(AAC_RATES):
                    fail(f"samplingFrequencyIndex={sf_index} inválido en ASC")
                if ch_cfg == 0:
                    fail("channelConfiguration=0 (PCE) en ASC")
                audio_cfg = {
                    "object_type": object_type,
                    "sf_index": sf_index,
                    "sample_rate": AAC_RATES[sf_index],
                    "channels": 8 if ch_cfg == 7 else ch_cfg,
                    "asc": asc.hex(),
                }
                audio_seq += 1
            elif packet_type == 1:
                if audio_seq == 0:
                    fail("AAC raw antes del sequence header")
                if len(payload) <= 2:
                    fail(f"payload AAC vacío en ts={ts}")
                audio_raw_dts.append(ts)
            else:
                fail(f"AACPacketType={packet_type} inválido")
        elif tag_type == 18:
            pass
        else:
            fail(f"TagType={tag_type} inesperado")

    if video_seq != 1:
        fail(f"AVC sequence headers={video_seq} != 1")
    if audio_seq != 1:
        fail(f"AAC sequence headers={audio_seq} != 1")
    if not video_dts:
        fail("FLV sin frames de vídeo")
    if video_dts[0] != 0:
        fail(f"primer frame de vídeo en ts={video_dts[0]} != 0")
    if not video_keyframes[0]:
        fail("primer frame de vídeo no es keyframe")
    if args.fps is not None:
        if args.fps <= 0:
            fail("--fps debe ser > 0")
        for idx, ts in enumerate(video_dts):
            expect = (idx * 1000) // args.fps
            if ts != expect:
                fail(f"DTS vídeo frame {idx}={ts} != {expect}")
    if not audio_raw_dts:
        fail("FLV sin frames raw AAC")
    if audio_raw_dts[0] != 0:
        fail(f"primer frame de audio en ts={audio_raw_dts[0]} != 0")
    sr = audio_cfg["sample_rate"]
    for idx, ts in enumerate(audio_raw_dts):
        expect = (idx * 1024 * 1000) // sr
        if ts != expect:
            fail(f"DTS audio frame {idx}={ts} != {expect} (sr={sr})")

    print(
        f"FLV OK: flags=0x{flags:02x} tags={len(tags)} video_frames={len(video_dts)} "
        f"video_ts={video_dts[0]}..{video_dts[-1]}ms audio_frames={len(audio_raw_dts)} "
        f"audio_ts={audio_raw_dts[0]}..{audio_raw_dts[-1]}ms "
        f"avcC=profile {video_profile}/level {video_level} "
        f"asc={audio_cfg['asc']} object_type={audio_cfg['object_type']} "
        f"sr={sr} channels={audio_cfg['channels']} last_ts={last_ts}ms"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
