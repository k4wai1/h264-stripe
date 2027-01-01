#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${H264_STRIPE_BIN:-$ROOT/target/release/h264-stripe}"
X264="${X264_BIN:-$ROOT/bin/x264-stripe-enc}"
ASSET="${ASSET_DIR:-$ROOT/benchmarks/work/yt_lite/asset}"
WORK="${WORK_DIR:-$ROOT/benchmarks/work/live}"
TEXT="${LIVE_TEXT:-}"
if [ -z "$TEXT" ]; then
    TEXT='EN VIVO · #{chunk} · {time}'
fi
REGION="${LIVE_REGION:-0,16,480,32}"
AUDIO_120="${AUDIO_120:-$WORK/audio_120s_exact.aac}"
TELEM_LOG="${TELEMETRY_LOG:-$WORK/telemetry.log}"
FF_LOG="${FFMPEG_LOG:-$WORK/ffmpeg.log}"

usage() {
    cat <<'EOF'
Uso:
  scripts/live_test_yt.sh --dry-run <archivo.flv> [--dry-run-s <segundos>]
  YT_KEY=<clave> scripts/live_test_yt.sh

Opciones:
  --dry-run <archivo.flv>  Ejecuta el pipeline completo hacia un FLV local y lo valida.
  --dry-run-s <segundos>   Duración del dry-run (múltiplo de 10 recomendado; 120 = emisión completa).
  --text <plantilla>       Texto con {chunk}, {loop}, {time} (por defecto: "EN VIVO · #{chunk} · {time}").
  -h, --help               Muestra esta ayuda.

Variables de entorno:
  YT_KEY                   Clave de emisión de YouTube (obligatoria solo en modo real; nunca se hardcodea).
  H264_STRIPE_BIN, X264_BIN, ASSET_DIR, WORK_DIR, AUDIO_120, LIVE_TEXT, LIVE_REGION, TELEMETRY_LOG, FFMPEG_LOG
EOF
}

die() { echo "error: $*" >&2; exit 2; }

DRY_OUT=""
DRY_SECS=""
while [ $# -gt 0 ]; do
    case "$1" in
        --dry-run)
            [ $# -ge 2 ] || die "--dry-run requiere archivo"
            DRY_OUT="$2"; shift 2 ;;
        --dry-run-s)
            [ $# -ge 2 ] || die "--dry-run-s requiere segundos"
            DRY_SECS="$2"; shift 2 ;;
        --text)
            [ $# -ge 2 ] || die "--text requiere valor"
            TEXT="$2"; shift 2 ;;
        -h|--help)
            usage; exit 0 ;;
        *)
            die "opción desconocida '$1' (use --help)" ;;
    esac
done

mkdir -p "$WORK" "$WORK/tmp"
export TMPDIR="$WORK/tmp"

if [ -n "$DRY_SECS" ]; then
    case "$DRY_SECS" in
        ''|*[!0-9]*) die "--dry-run-s debe ser entero positivo" ;;
    esac
    [ "$DRY_SECS" -gt 0 ] || die "--dry-run-s debe ser > 0"
    LOOPS=$(( (DRY_SECS + 9) / 10 ))
    DURATION="$DRY_SECS"
    if [ -z "$DRY_OUT" ]; then
        DRY_OUT="$WORK/dryrun_${DRY_SECS}s.flv"
    fi
fi

if [ -n "$DRY_OUT" ]; then
    if [ -z "$DRY_SECS" ]; then
        LOOPS=12
        DURATION=120
    fi
    OUT="$DRY_OUT"
    mkdir -p "$(dirname "$OUT")"
    IS_DRY=1
else
    if [ -z "${YT_KEY:-}" ]; then
        die "define YT_KEY para emitir a YouTube (o usa --dry-run <archivo.flv>)"
    fi
    LOOPS=12
    DURATION=120
    OUT="rtmp://a.rtmp.youtube.com/live2/$YT_KEY"
    IS_DRY=0
fi

[ -x "$BIN" ] || die "no existe binario $BIN (ejecute cargo build --release)"
[ -f "$X264" ] || die "no existe x264 $X264"
[ -f "$ASSET/manifest.json" ] || die "no existe asset $ASSET"

# Audio AAC continuo de 120 s: se prepara una sola vez (no es vídeo pre-renderizado).
# Se recorta el audio del asset a exactamente 10.000 s y se repite en un único AAC continuo.
if [ ! -s "$AUDIO_120" ]; then
    if [ -f "$ASSET/audio.aac" ]; then
        ffmpeg -v error -y -i "$ASSET/audio.aac" -t 10.000 -ar 44100 -ac 2 -c:a pcm_s16le "$WORK/audio_10s_exact.wav"
        ffmpeg -v error -y -stream_loop -1 -i "$WORK/audio_10s_exact.wav" -t 120.000 -c:a aac -b:a 160k -ar 44100 -ac 2 -f adts "$AUDIO_120"
    else
        ffmpeg -v error -y -f lavfi -i "anullsrc=r=44100:cl=stereo" -t 120.000 -c:a aac -b:a 160k -ar 44100 -ac 2 -f adts "$AUDIO_120"
    fi
fi

: > "$TELEM_LOG"
: > "$FF_LOG"
T0=$(date +%s.%N)

set +e
"$BIN" splice \
    --asset-dir "$ASSET" \
    --out - \
    --encoder x264-patched \
    --x264-bin "$X264" \
    --mode text \
    --region "$REGION" \
    --text "$TEXT" \
    --text-bg transparent \
    --dynamic-text \
    --loop "$LOOPS" \
    --telemetry \
    --deblock-idc2 \
    2> "$TELEM_LOG" |
ffmpeg -hide_banner -v error -y \
    -re -f h264 -r 24 -i pipe:0 \
    -i "$AUDIO_120" \
    -map 0:v:0 -map 1:a:0 \
    -c:v copy -c:a copy \
    -t "$DURATION" \
    -f flv "$OUT" \
    2> "$FF_LOG"
PIPE_RC=$?
set -e
T1=$(date +%s.%N)
WALL=$(awk -v a="$T0" -v b="$T1" 'BEGIN { printf "%.3f", b - a }')

if [ "$PIPE_RC" -ne 0 ]; then
    echo "pipeline falló (rc=$PIPE_RC)" >&2
    echo "--- últimas líneas de telemetría ---" >&2
    tail -n 20 "$TELEM_LOG" >&2 || true
    echo "--- stderr ffmpeg ---" >&2
    cat "$FF_LOG" >&2 || true
    exit "$PIPE_RC"
fi

if [ "$IS_DRY" = 1 ]; then
    if [ -s "$FF_LOG" ]; then
        echo "error: stderr de ffmpeg no está vacío:" >&2
        cat "$FF_LOG" >&2
        exit 1
    fi
    python3 "$ROOT/scripts/validate_live_flv.py" "$OUT" "$TELEM_LOG" \
        --expected-seconds "$DURATION" --expected-loops "$LOOPS" --wall "$WALL"
else
    echo "emisión finalizada OK; telemetría en $TELEM_LOG"
    tail -n 5 "$TELEM_LOG"
fi
