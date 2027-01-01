#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="$ROOT/target/debug/h264-stripe"
X264="${X264_BIN:-$ROOT/bin/x264-stripe-enc}"
WORK="${WORK_DIR:-$ROOT/benchmarks/work/route2_synthetic}"
export TMPDIR="$WORK/tmp"
mkdir -p "$TMPDIR"
rm -rf "$WORK/cases" "$WORK/reports" "$WORK/bench"
mkdir -p "$WORK/cases" "$WORK/reports" "$WORK/bench"

# C helper unit test.
gcc -std=c99 -Wall -Wextra -Werror -o "$TMPDIR/test_mv_bounds" "$ROOT/tests/x264_mv_bounds_test.c"
"$TMPDIR/test_mv_bounds"

make_case() {
    local name="$1" w="$2" h="$3" video_filter="$4"
    local out="$WORK/cases/$name.mp4"
    ffmpeg -v error -y \
        -f lavfi -i "$video_filter" \
        -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=2" \
        -c:v libx264 -pix_fmt yuv420p -c:a aac -shortest "$out"
}

run_case() {
    local name="$1" fixture="$2" y="$3" sh="$4"
    local rep="$WORK/reports/$name.md"
    local bdir="$WORK/bench/$name"
    rm -rf "$bdir" "$rep"
    echo "== caso sintético $name (y=$y h=$sh) =="
    "$BIN" bench-route2 --fixture "$fixture" --stripe-y "$y" --stripe-h "$sh" \
        --runs 1 --x264-bin "$X264" --report "$rep" --work-dir "$bdir" >/dev/null
    grep -q 'RUTA 2 ACEPTADA' "$rep"
    grep -q 'CERO EXACTO' "$rep"
}

make_case static_720 640 96 \
    "color=c=gray:s=640x96:r=24:d=2,drawbox=x=100:y=10:w=80:h=60:color=white:t=fill"
make_case vertical_motion_720 640 160 \
    "testsrc2=s=640x160:r=24:d=2,scroll=vertical=0.03"
make_case horizontal_motion_h16 640 96 \
    "testsrc2=s=640x96:r=24:d=2,scroll=horizontal=0.03"
make_case synthetic_1080 1920 1080 \
    "testsrc2=s=1920x1080:r=24:d=2"

run_case static_720 "$WORK/cases/static_720.mp4" 16 64
run_case vertical_motion_720 "$WORK/cases/vertical_motion_720.mp4" 16 64
run_case horizontal_motion_h16 "$WORK/cases/horizontal_motion_h16.mp4" 16 16
run_case synthetic_1080 "$WORK/cases/synthetic_1080.mp4" 128 64

M1080="$WORK/bench/synthetic_1080/assets/primary_r2_idc2/manifest.json"
grep -q '"coded_h": 1088' "$M1080"
grep -q '"crop_bottom": 4' "$M1080"
echo "route2 synthetic tests: OK (static, vertical motion, horizontal stripe_h=16, 1080 crop/padding)"
