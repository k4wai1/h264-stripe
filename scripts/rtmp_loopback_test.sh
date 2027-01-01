#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${H264_STRIPE_BIN:-$ROOT/target/release/h264-stripe}"
ASSET="${ASSET_DIR:-$ROOT/benchmarks/work/yt_lite/asset}"
AUDIO="${AUDIO_AAC:-$ASSET/audio.aac}"
PORT="${RTMP_PORT:-1935}"
URL="${RTMP_URL:-rtmp://127.0.0.1:${PORT}/live/test}"
WORK="${WORK_DIR:-$ROOT/benchmarks/work/exp_rtmp_loopback}"
OUT="${OUT_FLV:-$WORK/loopback.flv}"
LOOPS="${LOOPS:-1}"
MODE="${MODE:-noop}"
REGION="${LIVE_REGION:-0,16,480,32}"
TEXT="${LIVE_TEXT:-EN VIVO · #{chunk} · {time}}"
NO_PACING="${NO_PACING:-0}"
FF_LOG="${FFMPEG_LOG:-$WORK/ffmpeg_listen.log}"
TELEM_LOG="${TELEMETRY_LOG:-$WORK/telemetry.log}"
CLIENT_LOG="${CLIENT_LOG:-$WORK/client.log}"

usage() {
    cat <<'EOF'
Uso: scripts/rtmp_loopback_test.sh [--help]

Prueba loopback local RTMP Rust -> FFmpeg listener (sin YouTube, sin YT_KEY, sin red externa).
Requiere que el puerto elegido esté libre. El orquestador es quien ejecuta este script.

Variables:
  H264_STRIPE_BIN  binario h264-stripe (defecto target/release/h264-stripe)
  ASSET_DIR        asset preparado con manifest.json
  AUDIO_AAC        AAC ADTS de entrada (defecto $ASSET_DIR/audio.aac)
  RTMP_PORT        puerto loopback (defecto 1935)
  RTMP_URL         URL (defecto rtmp://127.0.0.1:$RTMP_PORT/live/test)
  WORK_DIR         directorio de logs/salida (defecto benchmarks/work/exp_rtmp_loopback)
  OUT_FLV          FLV recibido por ffmpeg (defecto $WORK_DIR/loopback.flv)
  LOOPS            --loop N (defecto 1)
  MODE             noop|text|blink (defecto noop)
  LIVE_REGION      región para text/blink (defecto 0,16,480,32)
  LIVE_TEXT        plantilla para --dynamic-text
  NO_PACING=1      añade --no-pacing al cliente
EOF
}

if [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ]; then
    usage
    exit 0
fi
if [ $# -gt 0 ]; then
    echo "error: opción desconocida '$1' (use --help)" >&2
    exit 2
fi

die() { echo "error: $*" >&2; exit 1; }

[ -x "$BIN" ] || die "no existe binario ejecutable $BIN"
[ -f "$ASSET/manifest.json" ] || die "no existe asset $ASSET/manifest.json"
[ -f "$AUDIO" ] || die "no existe audio AAC $AUDIO"
mkdir -p "$WORK" "$(dirname "$OUT")"
rm -f "$OUT" "$FF_LOG" "$TELEM_LOG" "$CLIENT_LOG"

FF_PID=""
cleanup() {
    if [ -n "$FF_PID" ] && kill -0 "$FF_PID" 2>/dev/null; then
        kill "$FF_PID" 2>/dev/null || true
        wait "$FF_PID" 2>/dev/null || true
    fi
}
trap cleanup EXIT

ffmpeg -hide_banner -v error -y -listen 1 -i "$URL" -c copy -f flv "$OUT" \
    >"$FF_LOG" 2>&1 &
FF_PID=$!
sleep 0.5
if ! kill -0 "$FF_PID" 2>/dev/null; then
    echo "error: el listener ffmpeg terminó antes de conectar:" >&2
    cat "$FF_LOG" >&2 || true
    exit 1
fi

ARGS=(splice --asset-dir "$ASSET" --out "$URL" --mux-engine rust --audio "$AUDIO"
      --mode "$MODE" --loop "$LOOPS" --telemetry)
if [ "$MODE" != "noop" ]; then
    ARGS+=(--region "$REGION" --text "$TEXT" --text-bg transparent --dynamic-text)
fi
if [ "$NO_PACING" = "1" ]; then
    ARGS+=(--no-pacing)
fi

set +e
"$BIN" "${ARGS[@]}" >"$CLIENT_LOG" 2>"$TELEM_LOG"
BIN_RC=$?
set -e

wait "$FF_PID"
FF_RC=$?
FF_PID=""
trap - EXIT

if [ "$BIN_RC" -ne 0 ]; then
    echo "error: h264-stripe falló (rc=$BIN_RC)" >&2
    tail -n 30 "$TELEM_LOG" >&2 || true
    exit "$BIN_RC"
fi
if [ "$FF_RC" -ne 0 ]; then
    echo "error: ffmpeg listener falló (rc=$FF_RC)" >&2
    cat "$FF_LOG" >&2 || true
    exit "$FF_RC"
fi
if [ -s "$FF_LOG" ]; then
    echo "error: stderr de ffmpeg no está vacío:" >&2
    cat "$FF_LOG" >&2
    exit 1
fi
[ -s "$OUT" ] || die "ffmpeg no escribió FLV en $OUT"

python3 "$ROOT/scripts/validate_rust_flv.py" "$OUT" --fps 24
echo "loopback RTMP local OK: $OUT ($(stat -c '%s' "$OUT") bytes)"
