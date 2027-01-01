#!/usr/bin/env bash
# Validación local SERIALIZADA del decodificador slim (la ejecuta el orquestador).
#
# No compila nada ni descarga FFmpeg: usa el binario h264-stripe ya construido,
# el artifact CI h264-stripe-dec (musl estático), FFmpeg n6.1.6 local y el x264
# parcheado existente. Todo lo generado va bajo benchmarks/work/exp_slim/local
# (ignorado por Git); no escribe en bin/, fixtures/ ni symlinks.
#
# Variables:
#   H264_STRIPE_BIN  (def target/release/h264-stripe)
#   SLIM_DEC         (def benchmarks/work/exp_slim/ci-bin/h264-stripe-dec)
#   FFMPEG           (def ffmpeg; debe ser n6.1.6 en PATH)
#   X264_BIN         (def bin/x264-stripe-enc; SHA esperado fijado abajo)
#   WORK_DIR         (def benchmarks/work/exp_slim/local)
#   FIXTURES_DIR     (def fixtures)
#   STRIPE_Y=128 STRIPE_H=64
#   TASKSET          (opcional, p.ej. "taskset -c 0")
#   RUNS             (repeticiones de benchmarks; por defecto 3)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${H264_STRIPE_BIN:-$ROOT/target/release/h264-stripe}"
DEC="${SLIM_DEC:-$ROOT/benchmarks/work/exp_slim/ci-bin/h264-stripe-dec}"
FFMPEG="${FFMPEG:-ffmpeg}"
X264="${X264_BIN:-$ROOT/bin/x264-stripe-enc}"
WORK="${WORK_DIR:-$ROOT/benchmarks/work/exp_slim/local}"
FIXTURES="${FIXTURES_DIR:-$ROOT/fixtures}"
STRIPE_Y="${STRIPE_Y:-128}"
STRIPE_H="${STRIPE_H:-64}"
RUNS="${RUNS:-3}"
TASKSET="${TASKSET:-}"
EXPECTED_X264_SHA="5b7dad2e05877ebca20bc54989a0639a5a544923076a2d29ecf62c81c126df64"

die() { echo "ERROR: $*" >&2; exit 1; }
need_file() { [[ -f "$1" ]] || die "falta archivo: $1"; }
need_exec() { command -v "$1" >/dev/null 2>&1 || [[ -x "$1" ]] || die "no ejecutable: $1"; }

need_exec "$BIN"
need_exec "$DEC"
need_exec "$FFMPEG"
need_exec "$X264"
need_exec python3
[[ -f "$ROOT/scripts/slim_decoder_protocol_test.py" ]] || die "falta script protocolo"
[[ -f "$ROOT/scripts/slim_decoder_metrics.py" ]] || die "falta script métricas"
[[ -f "$ROOT/scripts/monitor_proc_tree.py" ]] || die "falta script monitor"
[[ -f "$ROOT/scripts/parse_splice_telemetry.py" ]] || die "falta script telemetría"

mkdir -p "$WORK"/{assets,streams,splice,reports,logs}
SUMMARY="$WORK/reports/summary.txt"
: > "$SUMMARY"

{
  echo "== Entorno =="
  date -u +"UTC %Y-%m-%dT%H:%M:%SZ"
  echo "h264-stripe: $BIN"
  "$BIN" version || true
  echo "slim-decoder: $DEC"
  file "$DEC"
  sha256sum "$DEC"
  ldd "$DEC" || true
  echo "ffmpeg: $("$FFMPEG" -version | head -1)"
  echo "x264: $X264"
  sha256sum "$X264"
  got_x264="$(sha256sum "$X264" | awk '{print $1}')"
  [[ "$got_x264" == "$EXPECTED_X264_SHA" ]] || die "SHA x264 inesperado: $got_x264"
  echo "nproc=$(nproc 2>/dev/null || echo '?')"
  echo
} | tee -a "$SUMMARY"

# 1. Preparar assets (solo si faltan) con x264-patched para Ruta 2.
for name in stress_motion_720p_10s norm_720p_10s stress_motion_1080p_10s; do
  fixture="$FIXTURES/$name.mp4"
  need_file "$fixture"
  asset="$WORK/assets/$name"
  if [[ ! -f "$asset/manifest.json" ]]; then
    echo "== prepare $name ==" | tee -a "$SUMMARY"
    "$BIN" prepare --input "$fixture" --asset-dir "$asset" \
      --stripe-y "$STRIPE_Y" --stripe-h "$STRIPE_H" \
      --encoder x264-patched --x264-bin "$X264" --overwrite \
      >"$WORK/logs/prepare_$name.log" 2>&1
    tail -n 3 "$WORK/logs/prepare_$name.log" | tee -a "$SUMMARY"
  fi
  need_file "$asset/mid.h264"
done

# 2. Extraer flujos Annex B completos (solo lectura de fixtures).
for name in stress_motion_720p_10s norm_720p_10s stress_motion_1080p_10s; do
  stream="$WORK/streams/$name.h264"
  if [[ ! -f "$stream" ]]; then
    "$FFMPEG" -v error -y -i "$FIXTURES/$name.mp4" -an -c:v copy -f h264 "$stream"
  fi
done

# 3. Bit-exactitud frame a frame + transiciones 720p->720p y reinicio geometría.
#    Orden deliberado: full 720p, full 720p (reutiliza PID), full 1080p
#    (reinicia PID), full 720p (reinicia PID), mid 720p/mid 720p (reutiliza),
#    mid 1080p (reinicia).
echo "== Protocolo HSD1: bit-exactitud vs FFmpeg ==" | tee -a "$SUMMARY"
python3 "$ROOT/scripts/slim_decoder_protocol_test.py" \
  --decoder-bin "$DEC" --ffmpeg "$FFMPEG" \
  --case "stress_motion_720p_full:1280:720:$WORK/streams/stress_motion_720p_10s.h264" \
  --case "norm_720p_full:1280:720:$WORK/streams/norm_720p_10s.h264" \
  --case "stress_motion_1080p_full:1920:1080:$WORK/streams/stress_motion_1080p_10s.h264" \
  --case "stress_motion_720p_full_again:1280:720:$WORK/streams/stress_motion_720p_10s.h264" \
  --case "stress_motion_720p_mid:1280:$STRIPE_H:$WORK/assets/stress_motion_720p_10s/mid.h264" \
  --case "norm_720p_mid:1280:$STRIPE_H:$WORK/assets/norm_720p_10s/mid.h264" \
  --case "stress_motion_1080p_mid:1920:$STRIPE_H:$WORK/assets/stress_motion_1080p_10s/mid.h264" \
  | tee "$WORK/logs/protocol_bit_exact.log" | tee -a "$SUMMARY"
grep -q 'ALL_BIT_EXACT' "$WORK/logs/protocol_bit_exact.log"

run_splice() {
  local tag="$1" out="$2"; shift 2
  local rdir="$WORK/reports/$tag"
  mkdir -p "$rdir"
  local tcmd=()
  if [[ -n "$TASKSET" ]]; then
    # shellcheck disable=SC2206
    tcmd=($TASKSET)
  fi
  "${tcmd[@]}" python3 "$ROOT/scripts/monitor_proc_tree.py" \
    --interval-ms 5 --report "$rdir/monitor.json" -- \
    "$BIN" splice "$@" --out "$out" --telemetry \
    2>"$rdir/stderr.log"
  python3 "$ROOT/scripts/parse_splice_telemetry.py" \
    --telemetry-log "$rdir/stderr.log" --monitor-json "$rdir/monitor.json" \
    --json-out "$rdir/summary.json" >> "$rdir/summary.txt"
  echo "-- $tag --" | tee -a "$SUMMARY"
  cat "$rdir/summary.txt" | tee -a "$SUMMARY"
}

# 4. Integración splice: baseline FFmpeg vs slim bit-exacto, aislamiento 8 zonas,
#    RSS/PSS pico/estable, encode_ms y deriva.
for spec in \
  "stress_motion_720p_10s:1280:720" \
  "norm_720p_10s:1280:720" \
  "stress_motion_1080p_10s:1920:1080"; do
  IFS=: read -r name w h <<< "$spec"
  asset="$WORK/assets/$name"
  outdir="$WORK/splice/$name"
  mkdir -p "$outdir"
  echo "== Splice $name (${w}x${h}) ==" | tee -a "$SUMMARY"

  run_splice "${name}_noop_slim" "$outdir/noop_slim.h264" \
    --asset-dir "$asset" --mode noop --chunk-frames 48 \
    --x264-bin "$X264" --decoder-bin "$DEC"

  for mode in blink text; do
    if [[ "$mode" == "blink" ]]; then
      extra=(--mode blink --region "100,8,200,32")
    else
      extra=(--mode text --region "100,8,200,32" --text "SLIM")
    fi
    run_splice "${name}_${mode}_ffmpeg" "$outdir/${mode}_ffmpeg.h264" \
      --asset-dir "$asset" --chunk-frames 48 --x264-bin "$X264" \
      --decoder-bin ffmpeg "${extra[@]}"
    run_splice "${name}_${mode}_slim" "$outdir/${mode}_slim.h264" \
      --asset-dir "$asset" --chunk-frames 48 --x264-bin "$X264" \
      --decoder-bin "$DEC" "${extra[@]}"

    python3 "$ROOT/scripts/slim_decoder_metrics.py" compare \
      --ffmpeg "$FFMPEG" --width "$w" --height "$h" \
      --a "$outdir/${mode}_ffmpeg.h264" --b "$outdir/${mode}_slim.h264" \
      | tee -a "$SUMMARY"

    python3 "$ROOT/scripts/slim_decoder_metrics.py" iso \
      --ffmpeg "$FFMPEG" --width "$w" --height "$h" \
      --stripe-y "$STRIPE_Y" --stripe-h "$STRIPE_H" --expect-frames 240 \
      --noop "$outdir/noop_slim.h264" --edited "$outdir/${mode}_slim.h264" \
      | tee -a "$SUMMARY"
  done
done

echo
echo "Validación local completada. Resumen: $SUMMARY"
