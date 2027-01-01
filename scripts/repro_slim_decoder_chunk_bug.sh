#!/usr/bin/env bash
# Reproducción local versionable del bug de framing por chunks del decoder slim.
#
# Divide `mid.h264` del asset base 720p en chunks de 48 frames usando los
# offsets FrameIdx de manifest.json, con DATA_FLAG_END_OF_CHUNK en cada chunk,
# y compara frame a frame contra FFmpeg local:
#   - fixed: framing corregido de PersistentMidChunks::read_chunk (fronteras al
#     final de la última VCL; prefijos no-VCL al inicio del chunk siguiente;
#     trailing final incluido en el último chunk).
#   - legacy: framing antiguo (primer chunk 0..frames[48].offset; siguientes
#     data[..header_len] + span de 48 frames) que dejaba SPS/PPS colgantes al
#     final de cada chunk.
#
# El script ejecuta SIEMPRE fixed de forma independiente y reporta legacy por
# separado (sin usar el resultado de legacy para afirmar que fixed pasa). El
# código de salida depende solo de fixed.
#
# No compila ni ejecuta benchmarks; solo habla HSD1 con el artifact CI y lee
# el asset de solo lectura. Variables: SLIM_DEC, FFMPEG, ASSET_DIR_STRESS,
# CHUNK_FRAMES (def 48).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEC="${SLIM_DEC:-$ROOT/benchmarks/work/exp_slim/ci-bin/h264-stripe-dec}"
FFMPEG="${FFMPEG:-ffmpeg}"
ASSET="${ASSET_DIR_STRESS:-$ROOT/benchmarks/work/yt_lite/asset}"
CHUNK_FRAMES="${CHUNK_FRAMES:-48}"

die() { echo "ERROR: $*" >&2; exit 1; }
[[ -x "$DEC" ]] || die "decoder no ejecutable: $DEC"
command -v "$FFMPEG" >/dev/null 2>&1 || [[ -x "$FFMPEG" ]] || die "ffmpeg no ejecutable: $FFMPEG"
[[ -f "$ASSET/manifest.json" ]] || die "falta manifest del asset base: $ASSET/manifest.json"
[[ -f "$ASSET/mid.h264" ]] || die "falta mid.h264 del asset base: $ASSET/mid.h264"
command -v python3 >/dev/null 2>&1 || die "falta python3"

run_mode() {
  local mode="$1"
  python3 "$ROOT/scripts/slim_decoder_protocol_test.py" \
    --decoder-bin "$DEC" \
    --ffmpeg "$FFMPEG" \
    --chunked-case "stress_motion_720p_mid_chunked_${mode}:$ASSET:$CHUNK_FRAMES:$mode"
}

fixed_rc=0
echo "=== FIXED (resultado vinculante) ==="
set +e
run_mode fixed
fixed_rc=$?
set -e
if [[ "$fixed_rc" -eq 0 ]]; then
  echo "FIXED_RESULT=OK"
else
  echo "FIXED_RESULT=FAIL rc=$fixed_rc"
fi

legacy_rc=0
echo "=== LEGACY (informativo, se ejecuta siempre) ==="
set +e
run_mode legacy
legacy_rc=$?
set -e
if [[ "$legacy_rc" -eq 0 ]]; then
  echo "LEGACY_RESULT=OK"
else
  echo "LEGACY_RESULT=FAIL rc=$legacy_rc"
fi

fixed_status="FAIL"
legacy_status="FAIL"
[[ "$fixed_rc" -eq 0 ]] && fixed_status="OK"
[[ "$legacy_rc" -eq 0 ]] && legacy_status="OK"
echo "SUMMARY: fixed=$fixed_status legacy=$legacy_status"
exit "$fixed_rc"
