#!/usr/bin/env bash
# Validación local SERIALIZADA del decodificador slim (la ejecuta el orquestador).
#
# No compila nada ni descarga FFmpeg: usa el binario h264-stripe ya construido,
# el artifact CI h264-stripe-dec (musl estático), FFmpeg n6.1.6 local, ffprobe
# y el x264 parcheado existente. Todo lo generado va bajo
# benchmarks/work/exp_slim/local (ignorado por Git); no escribe en bin/,
# fixtures/ ni en los symlinks de solo lectura (asset base, audio, validate_iso).
#
# Fases (por defecto ejecuta AMBAS; variables solo para depuración acotada):
#   - Fase corta: bit-exactitud protocolo/full+mid, transiciones 720p->720p y
#     reinicio por geometría; splice baseline ffmpeg vs slim en los 3 fixtures;
#     modos blink y text aprobado (transparente/dinámico); aislamiento cero 8
#     zonas; RSS/PSS y encode_ms.
#   - Fase larga: 120 s (loop=12) sobre el asset base 720p, baseline vs slim,
#     texto transparente/dinámico, bit-exacto/píxeles, 2880 frames / 60
#     keyframes / intervalos de 2 s / decode limpio, RSS/PSS y deriva entre loops.
#
# Variables:
#   H264_STRIPE_BIN  (def target/release/h264-stripe)
#   PREPARE_BIN      (def $H264_STRIPE_BIN; binario base para prepare si falta asset)
#   SLIM_DEC         (def benchmarks/work/exp_slim/ci-bin/h264-stripe-dec)
#   FFMPEG           (def ffmpeg; debe ser n6.1.6 en PATH)
#   FFPROBE          (def ffprobe)
#   X264_BIN         (def bin/x264-stripe-enc; SHA esperado fijado abajo)
#   WORK_DIR         (def benchmarks/work/exp_slim/local; no puede ser symlink)
#   FIXTURES_DIR     (def fixtures)
#   ASSET_DIR_STRESS (def benchmarks/work/yt_lite/asset; solo lectura, 980k/idc2)
#   ASSET_DIR_NORM   (def $WORK_DIR/assets/norm_720p)
#   ASSET_DIR_1080   (def $WORK_DIR/assets/stress_motion_1080p)
#   STRIPE_Y=128 STRIPE_H=64 STRIPE_CHUNK_FRAMES=48
#   TASKSET          (opcional, p.ej. "taskset -c 0")
#   RUN_SHORT=1 RUN_LONG=1
#   SHORT_FIXTURES=stress_motion_720p,norm_720p,stress_motion_1080p
#   SHORT_MODES=blink,text
#   LONG_LOOPS=12
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${H264_STRIPE_BIN:-$ROOT/target/release/h264-stripe}"
PREPARE_BIN="${PREPARE_BIN:-$BIN}"
DEC="${SLIM_DEC:-$ROOT/benchmarks/work/exp_slim/ci-bin/h264-stripe-dec}"
FFMPEG="${FFMPEG:-ffmpeg}"
FFPROBE="${FFPROBE:-ffprobe}"
X264="${X264_BIN:-$ROOT/bin/x264-stripe-enc}"
WORK="${WORK_DIR:-$ROOT/benchmarks/work/exp_slim/local}"
FIXTURES="${FIXTURES_DIR:-$ROOT/fixtures}"
ASSET_STRESS="${ASSET_DIR_STRESS:-$ROOT/benchmarks/work/yt_lite/asset}"
ASSET_NORM="${ASSET_DIR_NORM:-$WORK/assets/norm_720p}"
ASSET_1080="${ASSET_DIR_1080:-$WORK/assets/stress_motion_1080p}"
STRIPE_Y="${STRIPE_Y:-128}"
STRIPE_H="${STRIPE_H:-64}"
STRIPE_CHUNK_FRAMES="${STRIPE_CHUNK_FRAMES:-48}"
TASKSET="${TASKSET:-}"
RUN_SHORT="${RUN_SHORT:-1}"
RUN_LONG="${RUN_LONG:-1}"
SHORT_FIXTURES="${SHORT_FIXTURES:-stress_motion_720p,norm_720p,stress_motion_1080p}"
SHORT_MODES="${SHORT_MODES:-blink,text}"
LONG_LOOPS="${LONG_LOOPS:-12}"
TEXT_TEMPLATE='EN VIVO · #{chunk} · {time}'
TEXT_REGION='0,16,480,32'
BLINK_REGION='100,8,200,32'
EXPECTED_X264_SHA="5b7dad2e05877ebca20bc54989a0639a5a544923076a2d29ecf62c81c126df64"

die() { echo "ERROR: $*" >&2; exit 1; }
need_file() { [[ -f "$1" ]] || die "falta archivo: $1"; }
need_exec() { command -v "$1" >/dev/null 2>&1 || [[ -x "$1" ]] || die "no ejecutable: $1"; }

need_exec "$BIN"
need_exec "$DEC"
need_exec "$FFMPEG"
need_exec "$FFPROBE"
need_exec "$X264"
need_exec python3
[[ -f "$ROOT/scripts/slim_decoder_protocol_test.py" ]] || die "falta script protocolo"
[[ -f "$ROOT/scripts/slim_decoder_metrics.py" ]] || die "falta script métricas"
[[ -f "$ROOT/scripts/monitor_proc_tree.py" ]] || die "falta script monitor"
[[ -f "$ROOT/scripts/parse_splice_telemetry.py" ]] || die "falta script telemetría"
[[ ! -L "$WORK" ]] || die "WORK_DIR no puede ser symlink: $WORK"
[[ "$LONG_LOOPS" =~ ^[1-9][0-9]*$ ]] || die "LONG_LOOPS inválido: $LONG_LOOPS"

mkdir -p "$WORK"/{assets,streams,splice,reports,logs}
SUMMARY="$WORK/reports/summary.txt"
: > "$SUMMARY"

CUR_ASSET=""
CUR_W=""
CUR_H=""
CUR_FIXTURE=""

{
  echo "== Entorno =="
  date -u +"UTC %Y-%m-%dT%H:%M:%SZ"
  echo "h264-stripe: $BIN"
  "$BIN" version || true
  echo "prepare_bin: $PREPARE_BIN"
  echo "slim-decoder: $DEC"
  file "$DEC"
  sha256sum "$DEC"
  ldd "$DEC" || true
  echo "ffmpeg: $("$FFMPEG" -version | head -1)"
  echo "ffprobe: $("$FFPROBE" -version | head -1)"
  echo "x264: $X264"
  sha256sum "$X264"
  got_x264="$(sha256sum "$X264" | awk '{print $1}')"
  [[ "$got_x264" == "$EXPECTED_X264_SHA" ]] || die "SHA x264 inesperado: $got_x264"
  echo "nproc=$(nproc 2>/dev/null || echo '?')"
  echo "RUN_SHORT=$RUN_SHORT RUN_LONG=$RUN_LONG SHORT_FIXTURES=$SHORT_FIXTURES SHORT_MODES=$SHORT_MODES LONG_LOOPS=$LONG_LOOPS"
  echo "TEXT_TEMPLATE=$TEXT_TEMPLATE TEXT_REGION=$TEXT_REGION"
  echo
} | tee -a "$SUMMARY"

prepare_if_missing() {
  local key="$1" fixture="$2" asset="$3"
  need_file "$fixture"
  if [[ ! -f "$asset/manifest.json" ]]; then
    if [[ "$key" == "stress_motion_720p" ]]; then
      die "falta asset base de solo lectura: $asset/manifest.json"
    fi
    [[ ! -L "$asset" ]] || die "no se prepara a través de symlink: $asset"
    need_exec "$PREPARE_BIN"
    echo "== prepare $key -> $asset (bitrate 980, deblock boundary) ==" | tee -a "$SUMMARY"
    "$PREPARE_BIN" prepare --input "$fixture" --asset-dir "$asset" \
      --stripe-y "$STRIPE_Y" --stripe-h "$STRIPE_H" \
      --bitrate 980 --deblock boundary \
      --encoder x264-patched --x264-bin "$X264" --overwrite \
      >"$WORK/logs/prepare_$key.log" 2>&1
    tail -n 3 "$WORK/logs/prepare_$key.log" | tee -a "$SUMMARY"
  fi
  need_file "$asset/manifest.json"
  need_file "$asset/mid.h264"
}

setup_asset() {
  local key="$1"
  case "$key" in
    stress_motion_720p)
      CUR_ASSET="$ASSET_STRESS"; CUR_W=1280; CUR_H=720
      CUR_FIXTURE="$FIXTURES/stress_motion_720p_10s.mp4" ;;
    norm_720p)
      CUR_ASSET="$ASSET_NORM"; CUR_W=1280; CUR_H=720
      CUR_FIXTURE="$FIXTURES/norm_720p_10s.mp4" ;;
    stress_motion_1080p)
      CUR_ASSET="$ASSET_1080"; CUR_W=1920; CUR_H=1080
      CUR_FIXTURE="$FIXTURES/stress_motion_1080p_10s.mp4" ;;
    *) die "fixture desconocido: $key" ;;
  esac
  prepare_if_missing "$key" "$CUR_FIXTURE" "$CUR_ASSET"
}

record_asset() {
  local key="$1" asset="$2"
  echo "-- asset $key: $asset --" | tee -a "$SUMMARY"
  sha256sum "$asset/manifest.json" | tee -a "$SUMMARY"
  local f
  for f in top.h264 mid.h264 bot.h264 sps_pps.h264 audio.aac; do
    if [[ -f "$asset/$f" ]]; then
      sha256sum "$asset/$f" | tee -a "$SUMMARY"
    fi
  done
  python3 - "$asset/manifest.json" "$key" "$STRIPE_Y" "$STRIPE_H" "$CUR_W" "$CUR_H" <<'PY' | tee -a "$SUMMARY"
import json, sys
path, key = sys.argv[1], sys.argv[2]
sy, sh, ew, eh = map(int, sys.argv[3:7])
with open(path, "r", encoding="utf-8") as f:
    m = json.load(f)
fields = {k: m.get(k) for k in (
    "logical_w", "logical_h", "frame_count", "fps", "gop", "stripe_y", "stripe_h",
    "bitrate_kbps", "deblock_idc", "encoder", "strict_vertical_bounds",
)}
print(f"manifest[{key}]: {fields}")
if (m.get("frame_count") != 240 or m.get("fps") != 24 or m.get("gop") != 48
        or m.get("stripe_y") != sy or m.get("stripe_h") != sh
        or m.get("logical_w") != ew or m.get("logical_h") != eh):
    raise SystemExit(f"manifest inesperado para {key}: {fields}")
if key == "stress_motion_720p" and (m.get("bitrate_kbps") != 980 or m.get("deblock_idc") != 2):
    raise SystemExit(f"asset base 720p debe ser 980 kbps / deblock idc2: {fields}")
PY
}

# 1. Assets: stress_motion_720p usa por defecto el asset base de solo lectura.
for key in stress_motion_720p norm_720p stress_motion_1080p; do
  setup_asset "$key"
  record_asset "$key" "$CUR_ASSET"
done

# 2. Extraer flujos Annex B completos (solo lectura de fixtures).
for key in stress_motion_720p norm_720p stress_motion_1080p; do
  setup_asset "$key"
  stream="$WORK/streams/$key.h264"
  if [[ ! -f "$stream" ]]; then
    "$FFMPEG" -v error -y -i "$CUR_FIXTURE" -an -c:v copy -f h264 "$stream"
  fi
done

# 3. Bit-exactitud frame a frame + transiciones 720p->720p y reinicio geometría.
#    Orden deliberado: full 720p, full 720p (reutiliza PID), full 1080p
#    (reinicia PID), full 720p (reinicia PID), mid 720p/mid 720p (reutiliza),
#    mid 1080p (reinicia).
echo "== Protocolo HSD1: bit-exactitud vs FFmpeg ==" | tee -a "$SUMMARY"
setup_asset stress_motion_720p; MID_STRESS="$CUR_ASSET/mid.h264"
setup_asset norm_720p; MID_NORM="$CUR_ASSET/mid.h264"
setup_asset stress_motion_1080p; MID_1080="$CUR_ASSET/mid.h264"
python3 "$ROOT/scripts/slim_decoder_protocol_test.py" \
  --decoder-bin "$DEC" --ffmpeg "$FFMPEG" \
  --case "stress_motion_720p_full:1280:720:$WORK/streams/stress_motion_720p.h264" \
  --case "norm_720p_full:1280:720:$WORK/streams/norm_720p.h264" \
  --case "stress_motion_1080p_full:1920:1080:$WORK/streams/stress_motion_1080p.h264" \
  --case "stress_motion_720p_full_again:1280:720:$WORK/streams/stress_motion_720p.h264" \
  --case "stress_motion_720p_mid:1280:$STRIPE_H:$MID_STRESS" \
  --case "norm_720p_mid:1280:$STRIPE_H:$MID_NORM" \
  --case "stress_motion_1080p_mid:1920:$STRIPE_H:$MID_1080" \
  --chunked-case "stress_motion_720p_mid_chunked_legacy:$ASSET_STRESS:$STRIPE_CHUNK_FRAMES:legacy" \
  --chunked-case "stress_motion_720p_mid_chunked_fixed:$ASSET_STRESS:$STRIPE_CHUNK_FRAMES:fixed" \
  --chunked-case "norm_720p_mid_chunked_fixed:$ASSET_NORM:$STRIPE_CHUNK_FRAMES:fixed" \
  --chunked-case "stress_motion_1080p_mid_chunked_fixed:$ASSET_1080:$STRIPE_CHUNK_FRAMES:fixed" \
  | tee "$WORK/logs/protocol_bit_exact.log" | tee -a "$SUMMARY"
grep -q 'ALL_BIT_EXACT' "$WORK/logs/protocol_bit_exact.log"

run_splice() {
  local tag="$1" out="$2" chunks_per_loop="$3" expect_chunks="$4"; shift 4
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
  local parse_args=(
    --telemetry-log "$rdir/stderr.log"
    --monitor-json "$rdir/monitor.json"
    --json-out "$rdir/summary.json"
    --expect-chunks "$expect_chunks"
  )
  if [[ "$chunks_per_loop" -gt 0 ]]; then
    parse_args+=(--chunks-per-loop "$chunks_per_loop")
  fi
  python3 "$ROOT/scripts/parse_splice_telemetry.py" "${parse_args[@]}" > "$rdir/summary.txt"
  echo "-- $tag --" | tee -a "$SUMMARY"
  cat "$rdir/summary.txt" | tee -a "$SUMMARY"
}

compare_outputs() {
  local tag="$1" w="$2" h="$3" a="$4" b="$5"
  sha256sum "$a" "$b" | tee -a "$SUMMARY"
  if cmp -s "$a" "$b"; then
    echo "$tag: BIT_EXACT_FILE" | tee -a "$SUMMARY"
  else
    echo "$tag: archivos difieren; comparando píxeles frame a frame" | tee -a "$SUMMARY"
    local log="$WORK/logs/${tag}_pixels.log"
    python3 "$ROOT/scripts/slim_decoder_metrics.py" compare \
      --ffmpeg "$FFMPEG" --width "$w" --height "$h" --a "$a" --b "$b" \
      | tee "$log" | tee -a "$SUMMARY"
    grep -q 'BIT_EXACT' "$log"
  fi
}

# 4. Fase corta: integración splice baseline FFmpeg vs slim bit-exacto,
#    texto aprobado (transparente/dinámico) y blink adicional, aislamiento
#    8 zonas, RSS/PSS pico/estable, encode_ms y deriva.
if [[ "$RUN_SHORT" == "1" ]]; then
  echo "== Fase corta ==" | tee -a "$SUMMARY"
  IFS=',' read -ra short_fixtures <<< "$SHORT_FIXTURES"
  IFS=',' read -ra short_modes <<< "$SHORT_MODES"
  for key in "${short_fixtures[@]}"; do
    setup_asset "$key"
    asset="$CUR_ASSET"; w="$CUR_W"; h="$CUR_H"
    outdir="$WORK/splice/$key"
    mkdir -p "$outdir"
    echo "== Splice corto $key (${w}x${h}) asset=$asset ==" | tee -a "$SUMMARY"

    run_splice "${key}_noop_ffmpeg" "$outdir/noop_ffmpeg.h264" 0 5 \
      --asset-dir "$asset" --mode noop --chunk-frames 48 \
      --x264-bin "$X264" --decoder-bin ffmpeg
    run_splice "${key}_noop_slim" "$outdir/noop_slim.h264" 0 5 \
      --asset-dir "$asset" --mode noop --chunk-frames 48 \
      --x264-bin "$X264" --decoder-bin "$DEC"
    compare_outputs "${key}_noop" "$w" "$h" "$outdir/noop_ffmpeg.h264" "$outdir/noop_slim.h264"
    sha256sum "$outdir/noop_slim.h264" | tee -a "$SUMMARY"

    for mode in "${short_modes[@]}"; do
      if [[ "$mode" == "blink" ]]; then
        extra=(--mode blink --region "$BLINK_REGION")
      elif [[ "$mode" == "text" ]]; then
        extra=(--mode text --text-bg transparent --dynamic-text --deblock-idc2 \
          --region "$TEXT_REGION" --text "$TEXT_TEMPLATE")
      else
        die "modo corto desconocido: $mode"
      fi
      run_splice "${key}_${mode}_ffmpeg" "$outdir/${mode}_ffmpeg.h264" 0 5 \
        --asset-dir "$asset" --chunk-frames 48 --x264-bin "$X264" \
        --decoder-bin ffmpeg "${extra[@]}"
      run_splice "${key}_${mode}_slim" "$outdir/${mode}_slim.h264" 0 5 \
        --asset-dir "$asset" --chunk-frames 48 --x264-bin "$X264" \
        --decoder-bin "$DEC" "${extra[@]}"
      compare_outputs "${key}_${mode}" "$w" "$h" \
        "$outdir/${mode}_ffmpeg.h264" "$outdir/${mode}_slim.h264"
      python3 "$ROOT/scripts/slim_decoder_metrics.py" iso \
        --ffmpeg "$FFMPEG" --width "$w" --height "$h" \
        --stripe-y "$STRIPE_Y" --stripe-h "$STRIPE_H" --expect-frames 240 \
        --noop "$outdir/noop_slim.h264" --edited "$outdir/${mode}_slim.h264" \
        | tee "$WORK/logs/${key}_${mode}_iso.log" | tee -a "$SUMMARY"
      grep -q 'ALL_ZERO_8_ZONES' "$WORK/logs/${key}_${mode}_iso.log"
    done
  done
fi

# 5. Fase larga serial: 120 s (loop=12) sobre el asset base 720p, baseline
#    ffmpeg vs slim con texto transparente/dinámico, 2880 frames / 60
#    keyframes / intervalos de 2 s / decode limpio, RSS/PSS y deriva entre loops.
if [[ "$RUN_LONG" == "1" ]]; then
  echo "== Fase larga (loop=$LONG_LOOPS, texto transparente/dinámico) ==" | tee -a "$SUMMARY"
  setup_asset stress_motion_720p
  asset="$CUR_ASSET"; w="$CUR_W"; h="$CUR_H"
  outdir="$WORK/splice/long_720p"
  mkdir -p "$outdir"
  echo "== Splice largo 720p (${w}x${h}) asset=$asset ==" | tee -a "$SUMMARY"
  long_text=(
    --mode text --text-bg transparent --dynamic-text --deblock-idc2
    --region "$TEXT_REGION" --text "$TEXT_TEMPLATE"
    --chunk-frames 48 --loop "$LONG_LOOPS" --x264-bin "$X264"
  )
  chunks_per_loop=$((240 / 48))
  expect_chunks=$((LONG_LOOPS * chunks_per_loop))
  run_splice "long_${LONG_LOOPS}loops_text_ffmpeg" "$outdir/text_ffmpeg.h264" \
    "$chunks_per_loop" "$expect_chunks" \
    --asset-dir "$asset" --decoder-bin ffmpeg "${long_text[@]}"
  run_splice "long_${LONG_LOOPS}loops_text_slim" "$outdir/text_slim.h264" \
    "$chunks_per_loop" "$expect_chunks" \
    --asset-dir "$asset" --decoder-bin "$DEC" "${long_text[@]}"
  compare_outputs "long_${LONG_LOOPS}loops_text" "$w" "$h" \
    "$outdir/text_ffmpeg.h264" "$outdir/text_slim.h264"

  expected_frames=$((240 * LONG_LOOPS))
  expected_keyframes=$((5 * LONG_LOOPS))
  python3 "$ROOT/scripts/slim_decoder_metrics.py" stream-check \
    --ffmpeg "$FFMPEG" --ffprobe "$FFPROBE" --input "$outdir/text_slim.h264" \
    --expect-frames "$expected_frames" --expect-keyframes "$expected_keyframes" \
    --fps 24 --expect-key-interval-s 2.0 \
    | tee "$WORK/logs/long_stream_check.log" | tee -a "$SUMMARY"
  grep -q 'STREAM_OK' "$WORK/logs/long_stream_check.log"
  if ! cmp -s "$outdir/text_ffmpeg.h264" "$outdir/text_slim.h264"; then
    python3 "$ROOT/scripts/slim_decoder_metrics.py" stream-check \
      --ffmpeg "$FFMPEG" --ffprobe "$FFPROBE" --input "$outdir/text_ffmpeg.h264" \
      --expect-frames "$expected_frames" --expect-keyframes "$expected_keyframes" \
      --fps 24 --expect-key-interval-s 2.0 | tee -a "$SUMMARY"
  fi
fi

echo
echo "Validación local completada. Resumen: $SUMMARY"
