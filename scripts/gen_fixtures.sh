#!/usr/bin/env bash
# Reproducible fixture generator for h264-stripe.
#
# Inputs:  fixtures/raw/test_720p_10s.mp4, fixtures/raw/test_1080p_10s.mp4
# Outputs: fixtures/norm_720p_10s.mp4, fixtures/norm_1080p_10s.mp4,
#          fixtures/stress_motion_720p_10s.mp4, fixtures/stress_motion_1080p_10s.mp4
#
# Standard base: H.264 High, yuv420p, 24 fps, closed GOP 48, no B-frames,
# 1 ref, no weighted prediction, no MB-tree, slices=1, CABAC, AAC 160k 44.1 kHz stereo.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

RAW="$ROOT/fixtures/raw"
OUT="$ROOT/fixtures"
mkdir -p "$OUT"

# Common x264 parameters for Route 1 slices.
X264="keyint=48:min-keyint=48:scenecut=0:open-gop=0:bframes=0:ref=1:weightp=0:weightb=0:mbtree=0:slices=1:cabac=1"

encode_norm() {
  local input="$1" out="$2" size="$3" level="$4"
  ffmpeg -y -hide_banner -v error -i "$input" -t 10 \
    -vf "fps=24,scale=${size}:flags=lanczos,format=yuv420p" \
    -c:v libx264 -preset medium -crf 18 -profile:v high -level:v "$level" \
    -g 48 -bf 0 -refs 1 -x264-params "$X264" \
    -c:a aac -b:a 160k -ar 44100 -ac 2 \
    -movflags +faststart "$out"
}

encode_stress() {
  local size="$1" level="$2" out="$3"
  ffmpeg -y -hide_banner -v error \
    -f lavfi -i "testsrc2=s=${size}:r=24:d=10" \
    -f lavfi -i "color=c=black:s=360x48:r=24:d=10,drawbox=x=0:y=0:w=180:h=48:color=white:t=fill,drawbox=x=180:y=0:w=180:h=48:color=black:t=fill" \
    -f lavfi -i "color=c=black:s=280x40:r=24:d=10,drawbox=x=0:y=0:w=140:h=40:color=white:t=fill,drawbox=x=140:y=0:w=140:h=40:color=black:t=fill" \
    -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=10" \
    -filter_complex "[0:v][1:v]overlay=x='(W-w)/2+260*sin(2*PI*t/2.5)':y='128+72*sin(2*PI*t/2)':eval=frame:shortest=1[tmp];[tmp][2:v]overlay=x='(W-w)/2+340*sin(2*PI*t/2.2+1)':y='192+48*sin(2*PI*t/1.5+0.5)':eval=frame:shortest=1,format=yuv420p[v]" \
    -map "[v]" -map 3:a -c:v libx264 -preset medium -crf 18 -profile:v high -level:v "$level" \
    -g 48 -bf 0 -refs 1 -x264-params "$X264" \
    -c:a aac -b:a 160k -ar 44100 -ac 2 \
    -movflags +faststart "$out"
}

if [[ -f "$RAW/test_720p_10s.mp4" ]]; then
  encode_norm "$RAW/test_720p_10s.mp4" "$OUT/norm_720p_10s.mp4" "1280:720" "3.2"
else
  echo "WARN: missing $RAW/test_720p_10s.mp4 (skip norm_720p)" >&2
fi

if [[ -f "$RAW/test_1080p_10s.mp4" ]]; then
  encode_norm "$RAW/test_1080p_10s.mp4" "$OUT/norm_1080p_10s.mp4" "1920:1080" "4.0"
else
  echo "WARN: missing $RAW/test_1080p_10s.mp4 (skip norm_1080p)" >&2
fi

encode_stress "1280x720" "3.2" "$OUT/stress_motion_720p_10s.mp4"
encode_stress "1920x1080" "4.0" "$OUT/stress_motion_1080p_10s.mp4"

(cd "$OUT" && sha256sum norm_*.mp4 stress_motion_*.mp4 > SHA256SUMS)
echo "Fixtures generated in $OUT"
