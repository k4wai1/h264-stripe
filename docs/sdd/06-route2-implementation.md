# 06 — Implementación Ruta 2 (`x264` con `--strict-vertical-bounds`)

## Componentes

- `scripts/build_x264_patched.sh`: fija x264 en `0480cb05fa188d37ae87e8f4fd8f1aea3711f7ee`, verifica el commit, aplica `patches/x264-strict-vertical-bounds.patch` con `git apply --check` y compila el CLI en `.vendor/build/`. El binario nativo queda en `bin/x264-stripe-enc`; si no es musl intenta además `bin/x264-stripe-enc-musl` como best-effort. En este entorno el compilador nativo ya genera musl.
- `patches/x264-strict-vertical-bounds.patch`: añade `b_strict_vertical_bounds` (default 0), el CLI `--strict-vertical-bounds`, el helper `x264_mv_y_strict_legal`, filtrado de candidatos ME/subpel/`qpel_rd`/chroma, prohibición de `P_SKIP` con predictor ilegal y guarda final sobre particiones activas de list 0.
- `src/encoder.rs`: argumentos x264, resolución de binario (`--x264-bin` > `H264_STRIPE_X264` > `bin/x264-stripe-enc`), hashes y pipes FFmpeg→x264 / raw→x264.
- `prepare --encoder x264-patched`: FFmpeg decodifica/cropea a YUV420p; x264 codifica cada franja y la referencia SPS/PPS por stdin.
- `splice`: el manifiesto decide el encoder. En modo `noop` no se recodifica. En `text`/`blink`, `mid` se decodifica con FFmpeg, se pinta en Rust y se recodifica directamente con x264.
- `manifest.json` v2: guarda `encoder`, `strict_vertical_bounds`, hashes de binario/parche y commit. Los manifiestos v1 se leen como FFmpeg.
- `src/overlay.rs` y `src/splice.rs`: plantillas de texto dinámico (`{chunk}`, `{loop}`, `{time}`) y `{rand10}` con `--rand-seed`; `{rand10}` fuerza expansión/streaming por chunk global.
- `src/flv.rs` y `src/rtmp.rs`: muxer FLV/RTMP en proceso; `--loop-audio` opt-in con rebobinado ADTS validado (solo muxer Rust con audio).
- `scripts/run_vps_test.sh`: prueba VPS POSIX/BusyBox en modos `local` y `yt`, con logs y sampler RSS/PSS.

## Validación

```sh
./scripts/build_x264_patched.sh --disable-asm
gcc -std=c99 -Wall -Wextra -Werror -o /tmp/test_mv tests/x264_mv_bounds_test.c
/tmp/test_mv
cargo test
./scripts/run_route2_synthetic.sh
./target/release/h264-stripe bench-route2 \
  --fixture fixtures/stress_motion_720p_10s.mp4 \
  --confirm-fixture fixtures/norm_720p_10s.mp4 \
  --confirm-fixture fixtures/stress_motion_1080p_10s.mp4 \
  --stripe-y 128 --stripe-h 64 --runs 3 \
  --x264-bin bin/x264-stripe-enc \
  --report benchmarks/route2_report.md \
  --work-dir benchmarks/work/route2
```

El criterio de aceptación es `max_abs=0`, `PSNR=inf` y `frames_con_diff=0` en las ocho zonas Y/C `guard` y `strict`, durante los 240 frames. El benchmark no sobrescribe `benchmarks/route1_report.md`.
