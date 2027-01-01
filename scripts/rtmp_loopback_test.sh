#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${H264_STRIPE_BIN:-$ROOT/target/release/h264-stripe}"
X264_BIN="${X264_BIN:-$ROOT/bin/x264-stripe-enc}"
ENCODER="${ENCODER:-x264-patched}"
ASSET="${ASSET_DIR:-$ROOT/benchmarks/work/yt_lite/asset}"
AUDIO="${AUDIO_AAC:-$ASSET/audio.aac}"
PORT="${RTMP_PORT:-1935}"
URL="${RTMP_URL:-rtmp://127.0.0.1:${PORT}/live/test}"
WORK="${WORK_DIR:-$ROOT/benchmarks/work/exp_rtmp_loopback}"
OUT="${OUT_FLV:-$WORK/loopback.flv}"
LOOPS="${LOOPS:-1}"
MODE="${MODE:-noop}"
REGION="${LIVE_REGION:-0,16,480,32}"
TEXT="${LIVE_TEXT:-}"
if [ -z "$TEXT" ]; then
    TEXT='EN VIVO · #{chunk} · {time}'
fi
NO_PACING="${NO_PACING:-0}"
PING_DURING_MEDIA="${PING_DURING_MEDIA:-0}"
PING_AFTER_MEDIA="${PING_AFTER_MEDIA:-10}"
WINDOW_ACK_SIZE="${WINDOW_ACK_SIZE:-262144}"
ACK_TIMEOUT="${ACK_TIMEOUT:-10}"
SERVER_KIND="${SERVER_KIND:-auto}"
CLIENT_TIMEOUT="${CLIENT_TIMEOUT:-300}"
LISTENER_WAIT_TIMEOUT="${LISTENER_WAIT_TIMEOUT:-15}"
FF_LOG="${FFMPEG_LOG:-$WORK/ffmpeg_listen.log}"
TELEM_LOG="${TELEMETRY_LOG:-$WORK/telemetry.log}"
CLIENT_LOG="${CLIENT_LOG:-$WORK/client.log}"
PROBE_LOG="${PROBE_LOG:-$WORK/ping_probe.log}"
DECODE_LOG="${DECODE_LOG:-$WORK/ffmpeg_decode.log}"

usage() {
    cat <<'EOF'
Uso: scripts/rtmp_loopback_test.sh [--print-config | --help]

Prueba loopback local RTMP Rust -> FFmpeg listener (o probe de ping) sin YouTube,
sin YT_KEY y sin red externa. El orquestador es quien ejecuta este script.

Por seguridad, RTMP_URL debe apuntar a un host loopback: 127.0.0.1, localhost o ::1.
Cualquier otro host se rechaza antes de abrir sockets o lanzar procesos.

Variables:
  H264_STRIPE_BIN     binario h264-stripe (defecto target/release/h264-stripe)
  X264_BIN            binario x264 parcheado (defecto bin/x264-stripe-enc)
  ENCODER             x264-patched|ffmpeg (defecto x264-patched)
  ASSET_DIR           asset preparado con manifest.json
  AUDIO_AAC           AAC ADTS de entrada (defecto $ASSET_DIR/audio.aac)
  RTMP_PORT           puerto loopback (defecto 1935)
  RTMP_URL            URL (defecto rtmp://127.0.0.1:$RTMP_PORT/live/test; host loopback)
  WORK_DIR            directorio de logs/salida
  OUT_FLV             FLV recibido/decodificado (defecto $WORK_DIR/loopback.flv)
  LOOPS               --loop N (defecto 1)
  MODE                noop|text|blink (defecto noop)
  LIVE_REGION         región para text/blink (defecto 0,16,480,32)
  LIVE_TEXT           plantilla para --dynamic-text (defecto 'EN VIVO · #{chunk} · {time}')
  NO_PACING=1         añade --no-pacing al cliente
  SERVER_KIND         auto|probe|ffmpeg (defecto auto: usa ffmpeg si soporta -listen;
                      si el FFmpeg local es librtmp sin -listen usa probe automáticamente)
  PING_DURING_MEDIA=1 activa el probe RTMP que envía Ping Request durante media y
                      exige recibir Ping Response (evento 7); el FLV se valida igual
                      (fuerza SERVER_KIND=probe; incompatible con SERVER_KIND=ffmpeg)
  PING_AFTER_MEDIA    mensajes de media recibidos antes de enviar el ping (defecto 10)
  WINDOW_ACK_SIZE     Window Acknowledgement Size del probe en bytes; 0 desactiva
                      (defecto 262144); el probe rellena con User Control Stream Begin
                      hasta cruzar el umbral y exige ACK_RECEIVED_OK (tipo 3)
  ACK_TIMEOUT         timeout (s) del probe esperando Acknowledgement (defecto 10)
  CLIENT_TIMEOUT      timeout (s) del cliente (defecto 300; usar timeout externo también)
  LISTENER_WAIT_TIMEOUT timeout (s) de espera del listener/probe al cerrar (defecto 15)
  --print-config      imprime configuración/plantilla sin tocar red ni binarios

Detección de soporte -listen del protocolo RTMP de FFmpeg:
  ffmpeg -hide_banner -h protocol=rtmp 2>&1 | grep -E -- '^[[:space:]]*-?listen([[:space:]]|$)'
  Si no aparece -listen (p. ej. FFmpeg n6.1.6 con --enable-librtmp), use probe.
EOF
}

die() { echo "error: $*" >&2; exit 1; }

validate_loopback_url() {
    case "$1" in
        rtmp://127.0.0.1[:/]*) ;;
        rtmp://localhost[:/]*) ;;
        rtmp://\[::1\][:/]*) ;;
        rtmp://*) die "RTMP_URL debe apuntar a loopback (127.0.0.1, localhost o ::1): $1" ;;
        rtmps://*) die "rtmps:// no soportado: este cliente no implementa TLS" ;;
        *) die "RTMP_URL inválida: $1" ;;
    esac
}

PRINT_CONFIG=0
while [ $# -gt 0 ]; do
    case "$1" in
        -h|--help) usage; exit 0 ;;
        --print-config) PRINT_CONFIG=1; shift ;;
        *) die "opción desconocida '$1' (use --help)" ;;
    esac
done

validate_loopback_url "$URL"

if [ "$PRINT_CONFIG" = "1" ]; then
    printf 'RTMP_URL=%s\nTEXT=%s\nX264_BIN=%s\nENCODER=%s\nWINDOW_ACK_SIZE=%s\nACK_TIMEOUT=%s\n' \
        "$URL" "$TEXT" "$X264_BIN" "$ENCODER" "$WINDOW_ACK_SIZE" "$ACK_TIMEOUT"
    exit 0
fi

[ -x "$BIN" ] || die "no existe binario ejecutable $BIN"
[ -f "$ASSET/manifest.json" ] || die "no existe asset $ASSET/manifest.json"
[ -f "$AUDIO" ] || die "no existe audio AAC $AUDIO"
case "$ENCODER" in
    x264-patched)
        [ -f "$X264_BIN" ] || die "no existe x264 parcheado $X264_BIN"
        ;;
    ffmpeg) ;;
    *) die "ENCODER inválido '$ENCODER' (x264-patched|ffmpeg)" ;;
esac
case "$PING_DURING_MEDIA" in
    0|1) ;;
    *) die "PING_DURING_MEDIA debe ser 0 o 1" ;;
esac
case "$WINDOW_ACK_SIZE" in
    ''|*[!0-9]*) die "WINDOW_ACK_SIZE debe ser un entero >= 0" ;;
esac
case "$SERVER_KIND" in
    auto|probe|ffmpeg) ;;
    *) die "SERVER_KIND inválido '$SERVER_KIND' (auto|probe|ffmpeg)" ;;
esac

ffmpeg_supports_listen() {
    command -v ffmpeg >/dev/null 2>&1 || return 1
    local help
    help="$(ffmpeg -hide_banner -h protocol=rtmp 2>&1 || true)"
    printf '%s\n' "$help" \
        | grep -Eq -- '^[[:space:]]*-?listen([[:space:]]|$)'
}

if [ "$PING_DURING_MEDIA" = "1" ]; then
    if [ "$SERVER_KIND" = "ffmpeg" ]; then
        die "PING_DURING_MEDIA=1 requiere SERVER_KIND=probe (FFmpeg listener no inyecta Ping Request)"
    fi
    RESOLVED_SERVER=probe
elif [ "$SERVER_KIND" = "probe" ]; then
    RESOLVED_SERVER=probe
elif [ "$SERVER_KIND" = "ffmpeg" ]; then
    if ! ffmpeg_supports_listen; then
        die "FFmpeg local no soporta -listen en protocolo rtmp (posible build con librtmp); use SERVER_KIND=probe"
    fi
    RESOLVED_SERVER=ffmpeg
else
    if ffmpeg_supports_listen; then
        RESOLVED_SERVER=ffmpeg
    else
        RESOLVED_SERVER=probe
        echo "aviso: FFmpeg local sin -listen (librtmp u otro); usando SERVER_KIND=probe" >&2
    fi
fi

mkdir -p "$WORK" "$(dirname "$OUT")"
rm -f "$OUT" "$FF_LOG" "$TELEM_LOG" "$CLIENT_LOG" "$PROBE_LOG" "$DECODE_LOG"

SERVER_PID=""
cleanup() {
    if [ -n "$SERVER_PID" ] && kill -0 "$SERVER_PID" 2>/dev/null; then
        kill "$SERVER_PID" 2>/dev/null || true
        local i=0
        while kill -0 "$SERVER_PID" 2>/dev/null && [ "$i" -lt 20 ]; do
            sleep 0.1
            i=$((i + 1))
        done
        if kill -0 "$SERVER_PID" 2>/dev/null; then
            kill -9 "$SERVER_PID" 2>/dev/null || true
        fi
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    SERVER_PID=""
}
trap cleanup EXIT

wait_server() {
    local pid="$1"
    local timeout_s="$2"
    local ticks=0
    while kill -0 "$pid" 2>/dev/null; do
        if [ "$ticks" -ge $((timeout_s * 10)) ]; then
            echo "error: servidor loopback (pid $pid) no terminó en ${timeout_s}s; cerrando" >&2
            kill "$pid" 2>/dev/null || true
            sleep 0.2
            kill -9 "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
            return 124
        fi
        sleep 0.1
        ticks=$((ticks + 1))
    done
    set +e
    wait "$pid"
    local rc=$?
    set -e
    return "$rc"
}

if [ "$RESOLVED_SERVER" = "probe" ]; then
    AUTHORITY="${URL#rtmp://}"
    AUTHORITY="${AUTHORITY%%/*}"
    PROBE_PING_AFTER="$PING_AFTER_MEDIA"
    if [ "$PING_DURING_MEDIA" != "1" ]; then
        PROBE_PING_AFTER=0
    fi
    python3 "$ROOT/scripts/rtmp_ping_probe.py" \
        --listen "$AUTHORITY" --out "$OUT" --ping-after-media "$PROBE_PING_AFTER" \
        --window-ack-size "$WINDOW_ACK_SIZE" --ack-timeout "$ACK_TIMEOUT" \
        >"$PROBE_LOG" 2>&1 &
    SERVER_PID=$!
else
    ffmpeg -hide_banner -v error -y -listen 1 -i "$URL" -c copy -f flv "$OUT" \
        >"$FF_LOG" 2>&1 &
    SERVER_PID=$!
fi

sleep 0.5
if ! kill -0 "$SERVER_PID" 2>/dev/null; then
    echo "error: el servidor loopback terminó antes de conectar:" >&2
    if [ "$RESOLVED_SERVER" = "probe" ]; then
        cat "$PROBE_LOG" >&2 || true
    else
        cat "$FF_LOG" >&2 || true
    fi
    exit 1
fi

ARGS=(splice --asset-dir "$ASSET" --out "$URL" --mux-engine rust --audio "$AUDIO"
      --mode "$MODE" --loop "$LOOPS" --telemetry --deblock-idc2)
if [ "$ENCODER" = "x264-patched" ]; then
    ARGS+=(--encoder x264-patched --x264-bin "$X264_BIN")
else
    ARGS+=(--encoder ffmpeg)
fi
if [ "$MODE" != "noop" ]; then
    ARGS+=(--region "$REGION" --text "$TEXT" --text-bg transparent --dynamic-text)
fi
if [ "$NO_PACING" = "1" ]; then
    ARGS+=(--no-pacing)
fi

set +e
if command -v timeout >/dev/null 2>&1; then
    timeout --signal=TERM --kill-after=5 "$CLIENT_TIMEOUT" \
        "$BIN" "${ARGS[@]}" >"$CLIENT_LOG" 2>"$TELEM_LOG"
    BIN_RC=$?
else
    "$BIN" "${ARGS[@]}" >"$CLIENT_LOG" 2>"$TELEM_LOG"
    BIN_RC=$?
fi
set -e

if [ "$BIN_RC" -ne 0 ]; then
    echo "error: h264-stripe falló (rc=$BIN_RC)" >&2
    tail -n 30 "$TELEM_LOG" >&2 || true
    cleanup
    exit "$BIN_RC"
fi

set +e
wait_server "$SERVER_PID" "$LISTENER_WAIT_TIMEOUT"
SERVER_RC=$?
set -e
SERVER_PID=""

if [ "$SERVER_RC" -ne 0 ]; then
    echo "error: servidor loopback falló (rc=$SERVER_RC)" >&2
    if [ "$RESOLVED_SERVER" = "probe" ]; then
        cat "$PROBE_LOG" >&2 || true
    else
        cat "$FF_LOG" >&2 || true
    fi
    exit "$SERVER_RC"
fi

if [ "$RESOLVED_SERVER" = "probe" ]; then
    if [ "$PING_DURING_MEDIA" = "1" ] && ! grep -q 'PING_RESPONSE_OK' "$PROBE_LOG"; then
        echo "error: el probe no registró Ping Response durante media" >&2
        cat "$PROBE_LOG" >&2 || true
        exit 1
    fi
    if [ "$WINDOW_ACK_SIZE" != "0" ] && ! grep -q 'ACK_RECEIVED_OK' "$PROBE_LOG"; then
        echo "error: el probe no registró Acknowledgement (ACK_RECEIVED_OK) con WINDOW_ACK_SIZE=$WINDOW_ACK_SIZE" >&2
        cat "$PROBE_LOG" >&2 || true
        exit 1
    fi
else
    if [ -s "$FF_LOG" ]; then
        echo "error: stderr de ffmpeg no está vacío:" >&2
        cat "$FF_LOG" >&2
        exit 1
    fi
fi

[ -s "$OUT" ] || die "no se generó FLV en $OUT"

python3 "$ROOT/scripts/validate_rust_flv.py" "$OUT" --fps 24

if ! ffmpeg -hide_banner -v error -i "$OUT" -f null - >/dev/null 2>"$DECODE_LOG"; then
    echo "error: decode ffmpeg del FLV falló" >&2
    cat "$DECODE_LOG" >&2 || true
    exit 1
fi
if [ -s "$DECODE_LOG" ]; then
    echo "error: stderr de decode ffmpeg no está vacío:" >&2
    cat "$DECODE_LOG" >&2
    exit 1
fi

echo "loopback RTMP local OK: $OUT ($(stat -c '%s' "$OUT") bytes)"
