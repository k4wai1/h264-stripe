#!/bin/sh
# Prueba VPS local / YouTube para h264-stripe (POSIX sh, BusyBox Alpine).
set -u

usage() {
    cat <<'EOF'
Uso: ./run_vps_test.sh local|yt

  local   Salida local ./out_vps_120s.flv (LOOPS=12 por defecto, 120 s).
  yt      Emisión RTMP a YouTube (LOOPS=60 por defecto; LOOPS=90 = 15 min).
          Requiere YT_KEY en el entorno; nunca se imprime ni se guarda.

Variables de entorno:
  LOOPS        Número de vueltas del asset de 10 s (entero > 0).
  CHUNK_FRAMES Número de frames por chunk para splice (entero > 0; por defecto 48).
  AUDIO_FILE   Nombre de archivo de audio dentro del bundle (por defecto audio_10s.aac).
  MID_PRESET   Preset del encoder intermedio: medium|faster|veryfast|superfast (por defecto veryfast).
  RAND_SEED    Semilla opcional u64 para {rand10} (añade --rand-seed).
  PIN_CPU=1    Fija la ejecución a CPU 0 con taskset -c 0 (si existe taskset).
  YT_KEY       Clave de emisión de YouTube (solo modo yt, obligatoria).
  SAMPLE_INTERVAL  Intervalo en segundos del muestreador (por defecto 1).

Salida:
  ./logs/env.log      uname -a, nproc, free -m y zramctl (si existe).
  ./logs/sampler.log  timestamp_s pid comm rss_kb pss_kb del árbol h264-stripe.
  ./logs/splice.log   salida combinada de h264-stripe (siempre redactada).
  ./logs/splice.rc    código de salida real de h264-stripe.
  ./logs/run.log      resumen de la ejecución.
EOF
}

die() {
    echo "error: $*" >&2
    exit 2
}

if [ $# -ne 1 ]; then
    usage >&2
    exit 2
fi

MODE=$1
case "$MODE" in
    local)
        LOOPS=${LOOPS:-12}
        OUT=./out_vps_120s.flv
        ;;
    yt)
        LOOPS=${LOOPS:-60}
        if [ -z "${YT_KEY:-}" ]; then
            die "define YT_KEY en el entorno para el modo yt"
        fi
        OUT="rtmp://a.rtmp.youtube.com/live2/$YT_KEY"
        ;;
    -h|--help)
        usage
        exit 0
        ;;
    *)
        usage >&2
        die "modo desconocido '$MODE' (local|yt)"
        ;;
esac

CHUNK_FRAMES=${CHUNK_FRAMES:-48}
AUDIO_FILE=${AUDIO_FILE:-audio_10s.aac}
MID_PRESET=${MID_PRESET:-veryfast}

case "$LOOPS" in
    ''|*[!0-9]*) die "LOOPS debe ser un entero positivo" ;;
esac
[ "$LOOPS" -gt 0 ] || die "LOOPS debe ser > 0"

case "$CHUNK_FRAMES" in
    ''|*[!0-9]*) die "CHUNK_FRAMES debe ser un entero positivo" ;;
esac
[ "$CHUNK_FRAMES" -gt 0 ] || die "CHUNK_FRAMES debe ser > 0"

case "$AUDIO_FILE" in
    ''|.|..|*/*) die "AUDIO_FILE debe ser un nombre de archivo relativo seguro" ;;
esac

case "$MID_PRESET" in
    medium|faster|veryfast|superfast) ;;
    *) die "MID_PRESET debe ser medium|faster|veryfast|superfast" ;;
esac

if [ -n "${RAND_SEED:-}" ]; then
    case "$RAND_SEED" in
        *[!0-9]*) die "RAND_SEED debe ser un entero u64" ;;
    esac
fi

# Directorio raíz del bundle (donde se copia el script junto a los binarios).
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd) || die "no se pudo resolver el directorio del script"
cd "$ROOT" || die "no se pudo entrar en $ROOT"

for f in ./h264-stripe ./h264-stripe-dec ./x264-stripe-enc \
         ./asset/top.h264 ./asset/mid.h264 ./asset/bot.h264 \
         ./asset/sps_pps.h264 ./asset/manifest.json "./$AUDIO_FILE"; do
    [ -f "$f" ] || die "falta $f en el bundle"
done
[ -x ./h264-stripe ] || die "h264-stripe no es ejecutable"
[ -x ./h264-stripe-dec ] || die "h264-stripe-dec no es ejecutable"
[ -x ./x264-stripe-enc ] || die "x264-stripe-enc no es ejecutable"

PIN_PREFIX=""
if [ "${PIN_CPU:-0}" = "1" ]; then
    if command -v taskset >/dev/null 2>&1; then
        PIN_PREFIX="taskset -c 0"
    else
        die "PIN_CPU=1 solicitado pero taskset no está disponible"
    fi
fi

mkdir -p ./logs || die "no se pudo crear ./logs"

# Entorno de la prueba.
{
    echo "date=$(date -u 2>/dev/null || date)"
    echo "mode=$MODE"
    echo "loops=$LOOPS"
    echo "rand_seed=${RAND_SEED:-}"
    echo "pin_cpu=${PIN_CPU:-0}"
    uname -a
    if command -v nproc >/dev/null 2>&1; then
        echo "--- nproc ---"
        nproc
    else
        echo "nproc=no-disponible"
    fi
    if command -v free >/dev/null 2>&1; then
        echo "--- free -m ---"
        free -m
    else
        echo "free=no-disponible"
    fi
    if command -v zramctl >/dev/null 2>&1; then
        echo "--- zramctl ---"
        zramctl 2>&1 || true
    else
        echo "zramctl=no-disponible"
    fi
} > ./logs/env.log 2>&1

SAMPLER_PID=""
SAMPLER_SLEEP_PID=""

stop_sampler() {
    if [ -n "${SAMPLER_PID:-}" ]; then
        kill "$SAMPLER_PID" 2>/dev/null || true
        wait "$SAMPLER_PID" 2>/dev/null || true
        SAMPLER_PID=""
    fi
}

cleanup() {
    trap - 0 INT TERM HUP
    stop_sampler
    if [ -n "${SAMPLER_SLEEP_PID:-}" ]; then
        kill "$SAMPLER_SLEEP_PID" 2>/dev/null || true
        SAMPLER_SLEEP_PID=""
    fi
}

trap cleanup 0
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

sample_once() {
    out=$1
    ts=$(date +%s 2>/dev/null) || ts=0
    roots=""
    for d in /proc/[0-9]*; do
        [ -r "$d/comm" ] || continue
        c=$(cat "$d/comm" 2>/dev/null) || continue
        if [ "$c" = "h264-stripe" ]; then
            roots="$roots ${d#/proc/}"
        fi
    done
    queue="$roots"
    visited=" "
    while [ -n "$queue" ]; do
        set -- $queue
        pid=$1
        shift
        queue="$*"
        case "$visited" in
            *" $pid "*) continue ;;
        esac
        visited="$visited$pid "
        [ -d "/proc/$pid" ] || continue
        comm=$(cat "/proc/$pid/comm" 2>/dev/null) || comm="?"
        rss=$(awk '/^VmRSS:/ {print $2; exit}' "/proc/$pid/status" 2>/dev/null)
        [ -n "$rss" ] || rss=0
        pss=$(awk '/^Pss:/ {print $2; exit}' "/proc/$pid/smaps_rollup" 2>/dev/null)
        [ -n "$pss" ] || pss=na
        printf '%s %s %s %s %s\n' "$ts" "$pid" "$comm" "$rss" "$pss" >> "$out"
        children=$(cat "/proc/$pid/task/$pid/children" 2>/dev/null)
        if [ -n "$children" ]; then
            for c in $children; do
                case "$visited" in
                    *" $c "*) ;;
                    *) queue="$queue $c" ;;
                esac
            done
        fi
    done
}

sampler_loop() {
    set +e
    out=$1
    interval=${SAMPLE_INTERVAL:-1}
    case "$interval" in
        ''|*[!0-9]*) interval=1 ;;
    esac
    [ "$interval" -gt 0 ] || interval=1
    trap 'if [ -n "${SAMPLER_SLEEP_PID:-}" ]; then kill "$SAMPLER_SLEEP_PID" 2>/dev/null || true; fi; exit 0' TERM INT HUP
    while :; do
        sample_once "$out"
        sleep "$interval" &
        SAMPLER_SLEEP_PID=$!
        wait "$SAMPLER_SLEEP_PID" 2>/dev/null || true
        SAMPLER_SLEEP_PID=""
    done
}

printf '%s\n' "timestamp_s pid comm rss_kb pss_kb" > ./logs/sampler.log
sampler_loop ./logs/sampler.log &
SAMPLER_PID=$!

rm -f ./logs/splice.rc
: > ./logs/splice.log

# Construye la orden de splice sin imprimirla (en yt contiene la clave).
set -- ./h264-stripe splice \
    --asset-dir asset \
    --out "$OUT" \
    --mux-engine rust \
    --audio "$AUDIO_FILE" \
    --encoder x264-patched \
    --x264-bin ./x264-stripe-enc \
    --decoder-bin ./h264-stripe-dec \
    --mid-preset "$MID_PRESET" \
    --mid-rc-lookahead 10 \
    --mode text \
    --region 0,16,480,32 \
    --text 'LIVE · {rand10} · {time}' \
    --text-bg transparent \
    --dynamic-text \
    --deblock-idc2 \
    --loop "$LOOPS" \
    --chunk-frames "$CHUNK_FRAMES" \
    --loop-audio \
    --telemetry
if [ -n "${RAND_SEED:-}" ]; then
    set -- "$@" --rand-seed "$RAND_SEED"
fi
if [ -n "$PIN_PREFIX" ]; then
    # shellcheck disable=SC2086
    set -- $PIN_PREFIX "$@"
fi

# El rc real se escribe desde la subshell; el pipeline siempre pasa por awk
# con ENVIRON['YT_KEY'] y gsub(k,"[REDACTED]") + fflush() en ambos modos.
(
    set +e
    "$@"
    rc=$?
    printf '%s\n' "$rc" > ./logs/splice.rc
    exit 0
) 2>&1 | awk '
BEGIN { k = ENVIRON["YT_KEY"] }
{
    if (length(k) > 0) gsub(k,"[REDACTED]");
    print;
    fflush();
}
' | tee -a ./logs/splice.log

stop_sampler

RC=$(cat ./logs/splice.rc 2>/dev/null || true)
case "$RC" in
    ''|*[!0-9]*) RC=1 ;;
esac
printf 'mode=%s loops=%s rc=%s rand_seed=%s pin_cpu=%s\n' \
    "$MODE" "$LOOPS" "$RC" "${RAND_SEED:-}" "${PIN_CPU:-0}" >> ./logs/run.log
echo "run_vps_test: modo=$MODE loops=$LOOPS rc=$RC (logs en ./logs)"
exit "$RC"
