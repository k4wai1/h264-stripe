# Informe Ruta 2 — `h264-stripe` (x264 con `--strict-vertical-bounds`)

Fecha: 2027-01-01 (hora local del entorno de ejecución)

## Veredicto: **RUTA 2 ACEPTADA**

Todas las zonas `guard` y `strict` de luma y croma, en todos los frames, tienen `max_abs = 0`, `PSNR = inf` y `frames_con_diff = 0`; todos los flujos y remux decodifican sin errores.

## Entorno y encoder

- ffmpeg version 6.1.6 Copyright (c) 2000-2026 the FFmpeg developers
- x264 0.165.x
- rustc 1.101.0 (4fe83d837 2026-12-22)
- nproc=2; kernel=Linux version 6.18.71_1 (voidlinux@voidlinux) (gcc (GCC) 14.2.1 20250405, GNU ld (GNU Binutils) 2.44) #1 SMP PREEMPT_DYNAMIC Wed Dec 23 22:01:28 UTC 2026
- binario x264: /home/luis/mis-repos/h264-stripe/bin/x264-stripe-enc: ELF 64-bit LSB pie executable, x86-64, version 1 (SYSV), dynamically linked, interpreter /lib/ld-musl-x86_64.so.1, BuildID[sha1]=9c4174a4fe565d7ff6d56f8c381344ef9d4311aa, with debug_info, not stripped
- x264 build: asm=yes; nasm=NASM version 2.16.03 compiled on Jun  9 2025
- CLK_TCK=100
- referencia no-ASM: `benchmarks/route2_report.md` (sha256 `3f99cf64cb07f76361b2e96cd5e42036b661b1f810401a31508ffc02d2060927`)
- x264 commit: `0480cb05fa188d37ae87e8f4fd8f1aea3711f7ee`
- x264 binario: `/home/luis/mis-repos/h264-stripe/bin/x264-stripe-enc` (sha256 `5b7dad2e05877ebca20bc54989a0639a5a544923076a2d29ecf62c81c126df64`)
- parche: `patches/x264-strict-vertical-bounds.patch` (sha256 `584fef60abcf44895ddc946cc88affde04387cfed12bd72f2c177ad6e9739920`)
- `--rc-lookahead`: 40 (explícito en Ruta 2 y en baseline FFmpeg)
- build: `--disable-lavf --disable-ffms --disable-swscale --disable-gpac --disable-lsmash --disable-opencl --bit-depth=8 --chroma-format=420`; modo ASM y versión de NASM en las líneas de entorno anteriores

## Preparación

| asset | wall (s) | CPU% | RSS árbol (MB) | PSS árbol (MB) | RSS Rust (MB) | RSS ffmpeg (MB) | RSS x264 (MB) |
|---|---:|---:|---:|---:|---:|---:|---:|
| primary R1 idc=2 | 29.248 | 110.6 | 75.7 | 72.9 | 19.8 | 74.4 | 0.0 |
| primary R1 idc=1 | 28.699 | 114.8 | 75.8 | 73.0 | 19.9 | 74.5 | 0.0 |
| primary R2 idc=2 | 31.146 | 117.6 | 85.7 | 81.9 | 19.9 | 65.9 | 18.5 |
| primary R2 idc=1 | 30.501 | 118.2 | 85.8 | 82.0 | 19.9 | 65.9 | 18.6 |
| norm_720p_10s R2 idc=2 | 13.194 | 113.1 | 87.6 | 83.8 | 3.3 | 68.2 | 18.6 |
| norm_720p_10s R1 idc=2 | 11.670 | 108.1 | 75.1 | 72.0 | 2.1 | 74.2 | 0.0 |
| stress_motion_1080p_10s R2 idc=2 | 62.571 | 116.7 | 141.0 | 137.2 | 40.8 | 101.4 | 38.2 |

## T1 — Sintaxis, decodificación y cero exacto


### `stress_motion_720p_10s.mp4` (1280x720, 240 frames) — strict=true frames_diff=0 en todas las zonas

| stream | `ffmpeg -v error` OK | stderr | frames |
|---|---|---|---:|
| primary_r2_idc2:noop | sí | (vacío) | 240 |
| primary_r2_idc2:blink_top | sí | (vacío) | 240 |
| primary_r2_idc2:blink_bottom | sí | (vacío) | 240 |
| primary_r2_idc2:text | sí | (vacío) | 240 |
| primary_r2_idc1:noop | sí | (vacío) | 240 |
| primary_r2_idc1:blink_top | sí | (vacío) | 240 |
| primary_r2_idc1:blink_bottom | sí | (vacío) | 240 |
| primary_r2_idc1:text | sí | (vacío) | 240 |

`noop vs top/bot standalone` — celdas `max_abs / frames_con_diff`; resultado: **CERO EXACTO**

| zona | top_guard_Y | top_strict_Y | top_guard_C | top_strict_C | bot_guard_Y | bot_strict_Y | bot_guard_C | bot_strict_C |
|---|---|---|---|---|---|---|---|---|
| noop vs top/bot standalone | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

`blink_top vs noop` — celdas `max_abs / frames_con_diff`; resultado: **CERO EXACTO**

| zona | top_guard_Y | top_strict_Y | top_guard_C | top_strict_C | bot_guard_Y | bot_strict_Y | bot_guard_C | bot_strict_C |
|---|---|---|---|---|---|---|---|---|
| blink_top vs noop | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

`blink_bottom vs noop` — celdas `max_abs / frames_con_diff`; resultado: **CERO EXACTO**

| zona | top_guard_Y | top_strict_Y | top_guard_C | top_strict_C | bot_guard_Y | bot_strict_Y | bot_guard_C | bot_strict_C |
|---|---|---|---|---|---|---|---|---|
| blink_bottom vs noop | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

`text vs noop` — celdas `max_abs / frames_con_diff`; resultado: **CERO EXACTO**

| zona | top_guard_Y | top_strict_Y | top_guard_C | top_strict_C | bot_guard_Y | bot_strict_Y | bot_guard_C | bot_strict_C |
|---|---|---|---|---|---|---|---|---|
| text vs noop | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

`idc=1: noop vs top/bot standalone` — celdas `max_abs / frames_con_diff`; resultado: **CERO EXACTO**

| zona | top_guard_Y | top_strict_Y | top_guard_C | top_strict_C | bot_guard_Y | bot_strict_Y | bot_guard_C | bot_strict_C |
|---|---|---|---|---|---|---|---|---|
| idc=1: noop vs top/bot standalone | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

`idc=1: blink_top vs noop` — celdas `max_abs / frames_con_diff`; resultado: **CERO EXACTO**

| zona | top_guard_Y | top_strict_Y | top_guard_C | top_strict_C | bot_guard_Y | bot_strict_Y | bot_guard_C | bot_strict_C |
|---|---|---|---|---|---|---|---|---|
| idc=1: blink_top vs noop | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

`idc=1: blink_bottom vs noop` — celdas `max_abs / frames_con_diff`; resultado: **CERO EXACTO**

| zona | top_guard_Y | top_strict_Y | top_guard_C | top_strict_C | bot_guard_Y | bot_strict_Y | bot_guard_C | bot_strict_C |
|---|---|---|---|---|---|---|---|---|
| idc=1: blink_bottom vs noop | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

`idc=1: text vs noop` — celdas `max_abs / frames_con_diff`; resultado: **CERO EXACTO**

| zona | top_guard_Y | top_strict_Y | top_guard_C | top_strict_C | bot_guard_Y | bot_strict_Y | bot_guard_C | bot_strict_C |
|---|---|---|---|---|---|---|---|---|
| idc=1: text vs noop | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

### `norm_720p_10s.mp4` (1280x720, 240 frames) — strict=true frames_diff=0 en todas las zonas

| stream | `ffmpeg -v error` OK | stderr | frames |
|---|---|---|---:|
| norm_720p_10s_r2:noop | sí | (vacío) | 240 |
| norm_720p_10s_r2:blink_top | sí | (vacío) | 240 |
| norm_720p_10s_r2:blink_bottom | sí | (vacío) | 240 |
| norm_720p_10s_r2:text | sí | (vacío) | 240 |

`noop vs top/bot standalone` — celdas `max_abs / frames_con_diff`; resultado: **CERO EXACTO**

| zona | top_guard_Y | top_strict_Y | top_guard_C | top_strict_C | bot_guard_Y | bot_strict_Y | bot_guard_C | bot_strict_C |
|---|---|---|---|---|---|---|---|---|
| noop vs top/bot standalone | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

`blink_top vs noop` — celdas `max_abs / frames_con_diff`; resultado: **CERO EXACTO**

| zona | top_guard_Y | top_strict_Y | top_guard_C | top_strict_C | bot_guard_Y | bot_strict_Y | bot_guard_C | bot_strict_C |
|---|---|---|---|---|---|---|---|---|
| blink_top vs noop | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

`blink_bottom vs noop` — celdas `max_abs / frames_con_diff`; resultado: **CERO EXACTO**

| zona | top_guard_Y | top_strict_Y | top_guard_C | top_strict_C | bot_guard_Y | bot_strict_Y | bot_guard_C | bot_strict_C |
|---|---|---|---|---|---|---|---|---|
| blink_bottom vs noop | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

`text vs noop` — celdas `max_abs / frames_con_diff`; resultado: **CERO EXACTO**

| zona | top_guard_Y | top_strict_Y | top_guard_C | top_strict_C | bot_guard_Y | bot_strict_Y | bot_guard_C | bot_strict_C |
|---|---|---|---|---|---|---|---|---|
| text vs noop | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

### `stress_motion_1080p_10s.mp4` (1920x1080, 240 frames) — strict=true frames_diff=0 en todas las zonas

| stream | `ffmpeg -v error` OK | stderr | frames |
|---|---|---|---:|
| stress_motion_1080p_10s_r2:noop | sí | (vacío) | 240 |
| stress_motion_1080p_10s_r2:blink_top | sí | (vacío) | 240 |
| stress_motion_1080p_10s_r2:blink_bottom | sí | (vacío) | 240 |
| stress_motion_1080p_10s_r2:text | sí | (vacío) | 240 |

`noop vs top/bot standalone` — celdas `max_abs / frames_con_diff`; resultado: **CERO EXACTO**

| zona | top_guard_Y | top_strict_Y | top_guard_C | top_strict_C | bot_guard_Y | bot_strict_Y | bot_guard_C | bot_strict_C |
|---|---|---|---|---|---|---|---|---|
| noop vs top/bot standalone | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

`blink_top vs noop` — celdas `max_abs / frames_con_diff`; resultado: **CERO EXACTO**

| zona | top_guard_Y | top_strict_Y | top_guard_C | top_strict_C | bot_guard_Y | bot_strict_Y | bot_guard_C | bot_strict_C |
|---|---|---|---|---|---|---|---|---|
| blink_top vs noop | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

`blink_bottom vs noop` — celdas `max_abs / frames_con_diff`; resultado: **CERO EXACTO**

| zona | top_guard_Y | top_strict_Y | top_guard_C | top_strict_C | bot_guard_Y | bot_strict_Y | bot_guard_C | bot_strict_C |
|---|---|---|---|---|---|---|---|---|
| blink_bottom vs noop | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

`text vs noop` — celdas `max_abs / frames_con_diff`; resultado: **CERO EXACTO**

| zona | top_guard_Y | top_strict_Y | top_guard_C | top_strict_C | bot_guard_Y | bot_strict_Y | bot_guard_C | bot_strict_C |
|---|---|---|---|---|---|---|---|---|
| text vs noop | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

## Rendimiento — FFmpeg puro vs Ruta 1 vs Ruta 2 ASM/no-ASM (fixture principal)

Mediana de las repeticiones; CPU% con `CLK_TCK` real; memoria y CPU del árbol de procesos muestreados por `/proc`. El baseline `blink` usa la misma geometría global que la edición de `mid`; el baseline `text` es aproximado (drawbox, sin la fuente bitmap de Rust). Las filas `Ruta 2 --disable-asm` proceden del informe de referencia indicado en Entorno.

| caso | wall (s) | fps | speed vs 24 | CPU% | RSS árbol (MB) | PSS árbol (MB) | RSS Rust (MB) | RSS ffmpeg (MB) | RSS x264-enc (MB) | rc-lookahead | salida (bytes) | decode OK | ganancia wall ASM/no-ASM |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|
| FFmpeg puro blink equivalente (MP4+AAC) | 22.297 | 10.76 | 0.45x | 105.8 | 83.4 | 80.5 | 0.0 | 83.4 | 0.0 | 40 | 6993713 | sí | - |
| FFmpeg puro text aproximado (MP4+AAC) | 22.215 | 10.80 | 0.45x | 106.2 | 83.0 | 80.2 | 0.0 | 83.0 | 0.0 | 40 | 6989860 | sí | - |
| Ruta 1 noop -> h264 | 0.315 | 761.06 | 31.71x | 91.7 | 14.0 | 13.7 | 14.0 | 0.0 | 0.0 | 40 | 6901163 | sí | - |
| Ruta 2 noop -> h264 | 0.321 | 747.98 | 31.17x | 90.4 | 14.2 | 13.8 | 14.2 | 0.0 | 0.0 | 40 | 6929217 | sí | 0.99x |
| Ruta 1 noop -> mp4+audio | 0.730 | 328.69 | 13.70x | 88.7 | 56.7 | 53.5 | 14.0 | 42.7 | 0.0 | 40 | 7110456 | sí | - |
| Ruta 2 noop -> mp4+audio | 0.729 | 329.35 | 13.72x | 90.5 | 56.6 | 53.4 | 14.1 | 42.5 | 0.0 | 40 | 7138493 | sí | 0.99x |
| Ruta 1 text idc=2 -> h264 | 3.018 | 79.53 | 3.31x | 95.7 | 93.9 | 71.2 | 14.3 | 87.4 | 0.0 | 40 | 6914946 | sí | - |
| Ruta 2 text idc=2 -> h264 | 2.235 | 107.38 | 4.47x | 94.9 | 58.6 | 54.9 | 14.3 | 45.9 | 6.2 | 40 | 6942448 | sí | 2.80x |
| Ruta 1 text idc=1 -> h264 | 2.980 | 80.55 | 3.36x | 94.3 | 94.0 | 70.7 | 14.2 | 87.5 | 0.0 | 40 | 6917693 | sí | - |
| Ruta 2 text idc=1 -> h264 | 2.158 | 111.19 | 4.63x | 94.1 | 58.7 | 55.0 | 14.4 | 45.9 | 6.2 | 40 | 6941880 | sí | 2.85x |
| Ruta 1 blink borde idc=2 -> h264 | 3.217 | 74.60 | 3.11x | 92.9 | 94.0 | 71.2 | 14.3 | 87.4 | 0.0 | 40 | 6903976 | sí | - |
| Ruta 2 blink borde idc=2 -> h264 | 2.418 | 99.27 | 4.14x | 95.6 | 58.6 | 54.9 | 14.4 | 45.8 | 6.2 | 40 | 6931405 | sí | 2.89x |
| Ruta 2 --disable-asm noop -> h264 | 0.317 | 755.96 | 31.50x | 88.2 | 14.1 | 13.8 | 14.1 | 0.0 | 0.0 | 40 | 6930219 | sí | - |
| Ruta 2 --disable-asm noop -> mp4+audio | 0.722 | 332.53 | 13.86x | 91.4 | 56.8 | 55.1 | 14.1 | 42.6 | 0.0 | 40 | 7139495 | sí | - |
| Ruta 2 --disable-asm text idc=2 -> h264 | 6.249 | 38.40 | 1.60x | 95.3 | 58.7 | 56.2 | 14.4 | 46.1 | 5.9 | 40 | 6944221 | sí | - |
| Ruta 2 --disable-asm text idc=1 -> h264 | 6.141 | 39.08 | 1.63x | 94.7 | 58.4 | 56.0 | 14.4 | 45.9 | 5.9 | 40 | 6944514 | sí | - |
| Ruta 2 --disable-asm blink borde idc=2 -> h264 | 6.982 | 34.38 | 1.43x | 95.7 | 58.5 | 56.2 | 14.3 | 46.0 | 5.9 | 40 | 6932755 | sí | - |

## Calidad y tamaño en `norm_720p_10s.mp4` — Ruta 2 vs Ruta 1 y vs raw normalizado

PSNR medio de los 240 frames. La comparación frente al raw normalizado decodifica el fixture y recorta la misma franja; sirve para comprobar que `mv_y=0` en bordes no degradó fondos estáticos.

| franja | bytes R1 | bytes R2 | delta bytes | PSNR R2 vs R1 | PSNR R1 vs raw | PSNR R2 vs raw |
|---|---:|---:|---:|---:|---:|---:|
| top | 5795 | 5775 | -0.35% | inf | 110.040192 | 110.040192 |
| mid | 6588 | 6781 | +2.93% | 81.295374 | 83.096912 | 82.180154 |
| bot | 396913 | 397440 | +0.13% | 65.097460 | 63.591276 | 63.449736 |

## Overhead de disco

| fixture / variante | top+mid+bot+audio (bytes) | fixture original (bytes) | ratio |
|---|---:|---:|---:|
| stress_motion_720p_10s.mp4 Ruta 1 idc=2 | 7105576 | 7028235 | 1.011x (+1.1%) |
| stress_motion_720p_10s.mp4 Ruta 2 idc=2 | 7133617 | 7028235 | 1.015x (+1.5%) |
| stress_motion_720p_10s.mp4 Ruta 2 idc=1 | 7133894 | 7028235 | 1.015x (+1.5%) |
| norm_720p_10s.mp4 Ruta 2 idc=2 | 496115 | 501594 | 0.989x (-1.1%) |
| stress_motion_1080p_10s.mp4 Ruta 2 idc=2 | 14476460 | 14339662 | 1.010x (+1.0%) |

## Remux MP4 / FLV / TS (Ruta 2, `-c:v copy -c:a copy`)

| formato | ffprobe (solo `streams` superiores) | decode OK | stderr | bytes |
|---|---|---|---|---:|
| mp4 | codec_name=h264 codec_type=video width=1280 height=720 r_frame_rate=24/1 nb_frames=240 \| codec_name=aac codec_type=audio r_frame_rate=0/0 nb_frames=432 channels=2 sample_rate=44100 | sí | (vacío) | 7138493 |
| flv | codec_name=h264 codec_type=video width=1280 height=720 r_frame_rate=24/1 \| codec_name=aac codec_type=audio r_frame_rate=0/0 channels=2 sample_rate=44100 | sí | (vacío) | 7142351 |
| ts | codec_name=h264 codec_type=video width=1280 height=720 r_frame_rate=24/1 \| codec_name=aac codec_type=audio r_frame_rate=0/0 channels=2 sample_rate=44100 | sí | (vacío) | 7359072 |

El falso duplicado de pistas TS de Ruta 1 era del parser de `ffprobe` (mezclaba `program|stream` y `stream`); aquí se lee solo la sección superior `streams` y se verifica una pista de vídeo y una de audio.


## Notas de implementación

- El helper legal permite `mv_y=0` y saltos enteros en los bordes; solo exige margen de interpolación `[-2,+3]` cuando hay componente fraccional vertical.
- Los límites `mv_min/mv_max` son envolvente externa; el helper se aplica a búsqueda entera, hpel/qpel, `qpel_rd`, `chroma_me`, predictores y `P_SKIP`.
- La guarda final valida solo particiones activas de list 0 y aborta con diagnóstico si alguna ruta deja pasar un MV ilegal.
- `prepare` y la recodificación de `mid` usan x264 CLI directo por stdin; FFmpeg solo decodifica/cropea/extrae audio. `splice` en modo `noop` no recodifica.

## Veredicto para transmisión real

**Sí, queda listo para probar un stream real de 10 s no listado en YouTube** con el pipeline Ruta 2 (`--encoder x264-patched`), siempre que el stream se normalice a las condiciones del manifiesto (24 fps, GOP 48, sin B-frames, 1 ref, perfiles y parámetros uniformes, audio AAC). El bitstream sigue siendo H.264 estándar y no requiere decodificador modificado. Antes de producción conviene revisar visualmente el clip real en la costura y confirmar que el binario x264 parcheado se distribuye junto con el parche y la licencia GPL.
