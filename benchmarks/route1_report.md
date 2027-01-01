# Informe Ruta 1 — `h264-stripe` (diagnóstico y benchmark)

Fecha: 2027-01-01 (hora local del entorno de ejecución)

## Veredicto: **RUTA 2 ACTIVADA (fail-fast)**

Tras corregir y validar las cabeceras (SPS/PPS unificados, `level_idc`/perfil/CABAC/bf/ref/weightp/mbtree/scenecut/open-gop/slices/chroma_qp/8x8dct uniformes, SPS/PPS solo antes de cada IDR, `cabac_init_idc` preservado, `slice_qp_delta` ajustado, `disable_deblocking_filter_idc=2` y variante `idc=1`), T1 decodifica sin errores, pero el aislamiento de costura falla con drift real fuera del margen:

- `noop` vs `top.h264` en solitario: `top_strict_Y` max_abs=214 (frame 95, coord (848, 120), PSNR 18.00 dB)
- `noop` vs `bot.h264` en solitario: `bot_strict_Y` max_abs=222 (frame 101, coord (592, 198), PSNR 36.49 dB)
- blink borde superior vs `noop`: `top_strict_Y` max_abs=241 (frame 90, coord (4, 121), PSNR 16.75 dB)
- blink borde superior vs `noop`: `bot_strict_Y` max_abs=217 (frame 103, coord (768, 197), PSNR 42.43 dB)
- blink borde inferior vs `noop`: `bot_strict_Y` max_abs=237 (frame 31, coord (162, 196), PSNR 18.45 dB)
- blink borde inferior vs `noop`: `top_strict_Y` max_abs=194 (frame 88, coord (443, 10), PSNR 37.61 dB)

Esto cumple el criterio fail-fast de activar Ruta 2: hay vectores de movimiento/interpolación que cruzan la costura en la referencia del frame combinado y el error se propaga por los P-frames dentro del GOP. `--no-deblock` (`idc=1`) tampoco lo evita, por lo que la causa no es el deblocking sino la predicción temporal entre franjas.

- Confirmación `norm_720p_10s.mp4` (idc=2): peor `max_abs` en zona estricta Y=4, estricta croma=1, guarda Y=109; también supera el criterio fail-fast.
- Confirmación `stress_motion_1080p_10s.mp4` (idc=2): peor `max_abs` en zona estricta Y=233, estricta croma=230, guarda Y=218; también supera el criterio fail-fast.
## Entorno

- ffmpeg version 6.1.6 Copyright (c) 2000-2026 the FFmpeg developers
- rustc 1.101.0 (4fe83d837 2026-12-22)
- nproc=2 (sin pinning forzado; las métricas son del árbol de procesos observado)
- kernel: Linux version 6.18.71_1 (voidlinux@voidlinux) (gcc (GCC) 14.2.1 20250405, GNU ld (GNU Binutils) 2.44) #1 SMP PREEMPT_DYNAMIC Wed Dec 23 22:01:28 UTC 2026
- font overlay FFmpeg baseline: no disponible (solo drawbox)

## Fixture principal y preparación

- Fixture: `fixtures/stress_motion_720p_10s.mp4` (1280x720, 240 frames)
- Franja editable: y=128 h=64 (top 0..128, mid 128..192, bot 192..720)

| etapa | wall (s) | CPU% | RSS árbol (MB) | PSS árbol (MB) | RSS h264-stripe (MB) |
|---|---:|---:|---:|---:|---:|
| prepare stress_motion_720p_10s (idc=2) | 31.463 | 108.0 | 75.7 | 72.4 | 19.8 |
| prepare stress_motion_720p_10s (idc=1/no-deblock) | 30.930 | 109.1 | 75.8 | 72.3 | 19.7 |
| prepare norm_720p_10s (idc=2) | 12.746 | 100.3 | 74.9 | 71.5 | 2.0 |
| prepare stress_motion_1080p_10s (idc=2) | 61.268 | 110.9 | 110.1 | 106.7 | 40.6 |

## T1 — Sintaxis / decodificación

| stream | `ffmpeg -v error` OK | stderr | frames leídos |
|---|---|---|---:|
| stress_motion_720p_10s:noop | sí | (vacío) | 240 |
| stress_motion_720p_10s:blink_top | sí | (vacío) | 240 |
| stress_motion_720p_10s:blink_bottom | sí | (vacío) | 240 |
| stress_motion_720p_10s:idc1:noop | sí | (vacío) | 240 |
| stress_motion_720p_10s:idc1:blink_top | sí | (vacío) | 240 |
| stress_motion_720p_10s:idc1:blink_bottom | sí | (vacío) | 240 |

## T2/T3 — Aislamiento de costura y comparación idc=2 vs idc=1 (fixture principal)


### Modo idc=2 (deblock en bordes de slice)


#### A) `noop` ensamblado vs `top.h264` / `bot.h264` decodificados en solitario

| zona | max_abs | mean (peor frame) | PSNR | px distintos (peor frame) | peor frame | coord (x,y) | dist costura | frames con diff | max_abs por GOP |
|---|---:|---:|---:|---:|---:|---|---:|---:|---|
| top_guard_Y | 209 | 2.8443 | 23.45 | 578 | 80 | (493,126) | 1 | 149/240 | 49/209/59/192/4 |
| top_strict_Y | 214 | 14.4778 | 18.00 | 94833 | 95 | (848,120) | 7 | 121/240 | 49/214/59/205/4 |
| top_guard_C | 237 | 3.9531 | 22.54 | 431 | 80 | (245,63) | 1 | 158/240 | 108/237/128/227/16 |
| top_strict_C | 226 | 1.1732 | 29.17 | 10995 | 172 | (379,55) | 17 | 157/240 | 108/223/128/226/12 |
| bot_guard_Y | 222 | 7.5109 | 17.46 | 1061 | 100 | (576,192) | 0 | 222/240 | 146/82/222/155/195 |
| bot_strict_Y | 222 | 0.1898 | 36.49 | 4747 | 101 | (592,198) | 6 | 231/240 | 164/82/222/171/194 |
| bot_guard_C | 226 | 4.8848 | 26.39 | 1279 | 107 | (79,96) | 0 | 216/240 | 143/148/226/205/224 |
| bot_strict_C | 216 | 1.0081 | 32.81 | 26960 | 110 | (6,98) | 4 | 219/240 | 144/154/216/211/209 |

Muestras `max_abs` (frames 1-based):

| zona | f1 | f12 | f24 | f47 | f48 |
|---|---:|---:|---:|---:|---:|
| top_guard_Y | 0 | 0 | 0 | 23 | 23 |
| top_strict_Y | 0 | 0 | 0 | 23 | 23 |
| top_guard_C | 0 | 0 | 1 | 67 | 57 |
| top_strict_C | 0 | 0 | 1 | 67 | 67 |
| bot_guard_Y | 0 | 107 | 70 | 66 | 66 |
| bot_strict_Y | 0 | 163 | 135 | 124 | 122 |
| bot_guard_C | 0 | 113 | 108 | 143 | 143 |
| bot_strict_C | 0 | 114 | 108 | 144 | 144 |

#### B1) `blink` borde superior de `mid` (y=0..15) vs `noop`

| zona | max_abs | mean (peor frame) | PSNR | px distintos (peor frame) | peor frame | coord (x,y) | dist costura | frames con diff | max_abs por GOP |
|---|---:|---:|---:|---:|---:|---|---:|---:|---|
| top_guard_Y | 231 | 32.9203 | 11.28 | 1292 | 90 | (0,125) | 2 | 146/240 | 49/231/6/219/219 |
| top_strict_Y | 241 | 12.7887 | 16.75 | 39189 | 90 | (4,121) | 6 | 117/240 | 49/241/2/219/235 |
| top_guard_C | 216 | 1.6930 | 26.45 | 349 | 80 | (245,63) | 1 | 142/240 | 112/216/10/203/118 |
| top_strict_C | 210 | 0.6532 | 31.67 | 10782 | 81 | (219,61) | 5 | 144/240 | 112/210/11/203/118 |
| bot_guard_Y | 168 | 10.8287 | 18.84 | 1013 | 111 | (225,192) | 0 | 183/240 | 79/57/168/65/59 |
| bot_strict_Y | 217 | 0.0239 | 42.43 | 712 | 103 | (768,197) | 5 | 195/240 | 97/59/217/61/59 |
| bot_guard_C | 221 | 2.4090 | 27.81 | 338 | 107 | (79,96) | 0 | 181/240 | 144/37/221/170/117 |
| bot_strict_C | 185 | 0.0512 | 48.25 | 5660 | 190 | (434,100) | 8 | 196/240 | 144/149/146/185/117 |

Muestras `max_abs` (frames 1-based):

| zona | f1 | f12 | f24 | f47 | f48 |
|---|---:|---:|---:|---:|---:|
| top_guard_Y | 0 | 0 | 0 | 24 | 24 |
| top_strict_Y | 0 | 0 | 0 | 24 | 24 |
| top_guard_C | 0 | 0 | 0 | 67 | 57 |
| top_strict_C | 0 | 0 | 0 | 67 | 67 |
| bot_guard_Y | 0 | 69 | 73 | 68 | 68 |
| bot_strict_Y | 0 | 83 | 82 | 75 | 75 |
| bot_guard_C | 0 | 116 | 112 | 144 | 144 |
| bot_strict_C | 0 | 117 | 112 | 144 | 144 |

#### B2) `blink` borde inferior de `mid` (y=stripe_h-16..stripe_h-1) vs `noop`

| zona | max_abs | mean (peor frame) | PSNR | px distintos (peor frame) | peor frame | coord (x,y) | dist costura | frames con diff | max_abs por GOP |
|---|---:|---:|---:|---:|---:|---|---:|---:|---|
| top_guard_Y | 170 | 0.7834 | 30.68 | 454 | 81 | (441,124) | 3 | 147/240 | 49/170/2/127/14 |
| top_strict_Y | 194 | 0.4986 | 37.61 | 26340 | 88 | (443,10) | 117 | 129/240 | 49/194/2/100/14 |
| top_guard_C | 218 | 2.5023 | 24.74 | 648 | 86 | (81,63) | 1 | 128/240 | 112/218/10/201/19 |
| top_strict_C | 217 | 1.5809 | 29.86 | 21218 | 88 | (88,46) | 35 | 129/240 | 112/217/12/201/17 |
| bot_guard_Y | 237 | 53.0412 | 8.31 | 3098 | 31 | (162,192) | 0 | 205/240 | 237/219/235/65/189 |
| bot_strict_Y | 237 | 12.6642 | 18.45 | 218563 | 31 | (162,196) | 4 | 229/240 | 237/228/236/61/190 |
| bot_guard_C | 167 | 1.1727 | 31.16 | 635 | 190 | (416,97) | 2 | 182/240 | 143/118/141/167/128 |
| bot_strict_C | 191 | 0.0570 | 48.64 | 9213 | 190 | (434,100) | 8 | 196/240 | 143/94/146/191/128 |

Muestras `max_abs` (frames 1-based):

| zona | f1 | f12 | f24 | f47 | f48 |
|---|---:|---:|---:|---:|---:|
| top_guard_Y | 0 | 0 | 0 | 24 | 24 |
| top_strict_Y | 0 | 0 | 0 | 24 | 24 |
| top_guard_C | 0 | 0 | 0 | 69 | 58 |
| top_strict_C | 0 | 0 | 0 | 69 | 69 |
| bot_guard_Y | 0 | 160 | 212 | 212 | 212 |
| bot_strict_Y | 0 | 198 | 212 | 212 | 212 |
| bot_guard_C | 0 | 116 | 118 | 143 | 143 |
| bot_strict_C | 0 | 116 | 119 | 143 | 143 |

### Modo idc=1 (no-deblock)


#### A) `noop` ensamblado vs `top.h264` / `bot.h264` decodificados en solitario

| zona | max_abs | mean (peor frame) | PSNR | px distintos (peor frame) | peor frame | coord (x,y) | dist costura | frames con diff | max_abs por GOP |
|---|---:|---:|---:|---:|---:|---|---:|---:|---|
| top_guard_Y | 208 | 2.8930 | 23.35 | 862 | 80 | (493,126) | 1 | 172/240 | 24/208/59/182/6 |
| top_strict_Y | 208 | 2.2224 | 26.90 | 36086 | 178 | (713,28) | 99 | 122/240 | 24/195/59/208/6 |
| top_guard_C | 236 | 4.5535 | 22.25 | 745 | 80 | (245,63) | 1 | 187/240 | 14/236/128/227/29 |
| top_strict_C | 232 | 1.4209 | 28.43 | 11164 | 172 | (367,58) | 11 | 161/240 | 13/229/128/232/25 |
| bot_guard_Y | 223 | 6.7961 | 17.49 | 876 | 100 | (576,192) | 0 | 207/240 | 194/88/223/194/194 |
| bot_strict_Y | 223 | 0.1496 | 35.11 | 2077 | 101 | (592,198) | 6 | 230/240 | 214/87/223/194/194 |
| bot_guard_C | 227 | 13.5848 | 18.00 | 1057 | 187 | (499,97) | 2 | 206/240 | 145/176/226/227/226 |
| bot_strict_C | 227 | 0.3491 | 37.22 | 12257 | 188 | (497,104) | 16 | 204/240 | 120/177/226/227/226 |

Muestras `max_abs` (frames 1-based):

| zona | f1 | f12 | f24 | f47 | f48 |
|---|---:|---:|---:|---:|---:|
| top_guard_Y | 0 | 0 | 0 | 24 | 24 |
| top_strict_Y | 0 | 0 | 0 | 24 | 24 |
| top_guard_C | 0 | 2 | 1 | 1 | 1 |
| top_strict_C | 0 | 2 | 1 | 1 | 1 |
| bot_guard_Y | 0 | 49 | 51 | 51 | 51 |
| bot_strict_Y | 0 | 140 | 157 | 126 | 126 |
| bot_guard_C | 0 | 89 | 16 | 120 | 121 |
| bot_strict_C | 0 | 106 | 106 | 120 | 120 |

#### B1) `blink` borde superior de `mid` (y=0..15) vs `noop`

| zona | max_abs | mean (peor frame) | PSNR | px distintos (peor frame) | peor frame | coord (x,y) | dist costura | frames con diff | max_abs por GOP |
|---|---:|---:|---:|---:|---:|---|---:|---:|---|
| top_guard_Y | 219 | 13.9445 | 13.36 | 1073 | 171 | (240,124) | 3 | 153/240 | 3/180/6/219/219 |
| top_strict_Y | 226 | 4.7295 | 21.43 | 12423 | 88 | (79,122) | 5 | 102/240 | 2/226/2/219/219 |
| top_guard_C | 217 | 1.9355 | 26.32 | 587 | 80 | (240,63) | 1 | 155/240 | 3/217/15/166/119 |
| top_strict_C | 195 | 0.3493 | 38.29 | 6265 | 174 | (324,58) | 11 | 162/240 | 3/191/60/195/119 |
| bot_guard_Y | 194 | 15.2703 | 13.70 | 768 | 175 | (720,192) | 0 | 172/240 | 85/110/172/194/46 |
| bot_strict_Y | 194 | 0.0868 | 36.96 | 1077 | 175 | (640,196) | 4 | 188/240 | 66/102/108/194/190 |
| bot_guard_C | 221 | 2.2137 | 28.35 | 312 | 107 | (79,96) | 0 | 178/240 | 88/120/221/119/94 |
| bot_strict_C | 221 | 0.0283 | 48.38 | 640 | 108 | (82,104) | 16 | 191/240 | 88/48/221/111/176 |

Muestras `max_abs` (frames 1-based):

| zona | f1 | f12 | f24 | f47 | f48 |
|---|---:|---:|---:|---:|---:|
| top_guard_Y | 0 | 0 | 0 | 0 | 0 |
| top_strict_Y | 0 | 0 | 0 | 0 | 0 |
| top_guard_C | 0 | 0 | 0 | 1 | 1 |
| top_strict_C | 0 | 0 | 0 | 1 | 1 |
| bot_guard_Y | 0 | 49 | 51 | 51 | 51 |
| bot_strict_Y | 0 | 49 | 57 | 62 | 62 |
| bot_guard_C | 0 | 88 | 16 | 84 | 84 |
| bot_strict_C | 0 | 88 | 20 | 84 | 84 |

#### B2) `blink` borde inferior de `mid` (y=stripe_h-16..stripe_h-1) vs `noop`

| zona | max_abs | mean (peor frame) | PSNR | px distintos (peor frame) | peor frame | coord (x,y) | dist costura | frames con diff | max_abs por GOP |
|---|---:|---:|---:|---:|---:|---|---:|---:|---|
| top_guard_Y | 180 | 0.9852 | 26.89 | 314 | 80 | (491,126) | 1 | 157/240 | 3/180/2/151/6 |
| top_strict_Y | 167 | 0.0733 | 44.36 | 4275 | 81 | (440,120) | 7 | 92/240 | 0/167/2/146/6 |
| top_guard_C | 219 | 1.7988 | 26.39 | 536 | 80 | (244,63) | 1 | 171/240 | 3/219/7/179/11 |
| top_strict_C | 194 | 0.2402 | 40.75 | 5856 | 174 | (324,58) | 11 | 153/240 | 3/193/28/194/11 |
| bot_guard_Y | 235 | 45.1742 | 8.76 | 1376 | 31 | (170,192) | 0 | 172/240 | 235/110/235/194/180 |
| bot_strict_Y | 235 | 9.7325 | 19.01 | 119842 | 31 | (170,196) | 4 | 191/240 | 235/110/235/194/200 |
| bot_guard_C | 195 | 11.0441 | 18.99 | 946 | 189 | (444,96) | 0 | 174/240 | 120/77/125/195/128 |
| bot_strict_C | 128 | 0.2499 | 34.28 | 2483 | 203 | (106,98) | 4 | 184/240 | 120/54/125/112/128 |

Muestras `max_abs` (frames 1-based):

| zona | f1 | f12 | f24 | f47 | f48 |
|---|---:|---:|---:|---:|---:|
| top_guard_Y | 0 | 0 | 0 | 0 | 0 |
| top_strict_Y | 0 | 0 | 0 | 0 | 0 |
| top_guard_C | 0 | 1 | 0 | 1 | 1 |
| top_strict_C | 0 | 1 | 0 | 1 | 1 |
| bot_guard_Y | 0 | 203 | 184 | 184 | 184 |
| bot_strict_Y | 0 | 203 | 212 | 221 | 221 |
| bot_guard_C | 0 | 113 | 111 | 113 | 113 |
| bot_strict_C | 0 | 115 | 113 | 113 | 113 |

## T4 — Contenedores (remux `-c:v copy -c:a copy`)

| formato | ffprobe | decode OK | stderr | bytes |
|---|---|---|---|---:|
| mp4 | codec_name=h264 codec_type=video width=1280 height=720 r_frame_rate=24/1 nb_frames=240 \| codec_name=aac codec_type=audio sample_rate=44100 channels=2 r_frame_rate=0/0 nb_frames=432 | sí | (vacío) | 7110456 |
| flv | codec_name=h264 codec_type=video width=1280 height=720 r_frame_rate=24/1 nb_frames=N/A \| codec_name=aac codec_type=audio sample_rate=44100 channels=2 r_frame_rate=0/0 nb_frames=N/A | sí | (vacío) | 7114298 |
| ts | codec_name=h264 codec_type=video width=1280 height=720 r_frame_rate=24/1 nb_frames=N/A \| codec_name=aac codec_type=audio sample_rate=44100 channels=2 r_frame_rate=0/0 nb_frames=N/A \| codec_name=h264 codec_type=video width=1280 height=720 r_frame_rate=24/1 nb_frames=N/A \| codec_name=aac codec_type=audio sample_rate=44100 channels=2 r_frame_rate=0/0 nb_frames=N/A | sí | (vacío) | 7330684 |

## Benchmarks de rendimiento (entorno Linux sin pinning forzado; ver nproc arriba)

Mediana de 3 repeticiones; CPU% y memoria del árbol de procesos (h264-stripe + ffmpeg hijo) muestreados por `/proc`. El análisis de costura se ejecuta aparte y no se descuenta del tiempo de splice.

| caso | wall mediana (s) | fps | speed vs 24 fps | CPU% | RSS árbol pico mediano (MB) | PSS árbol pico mediano (MB) | RSS h264-stripe (MB) | salida (bytes) | decode OK |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| FFmpeg puro (recode completo + overlay + AAC copy) | 25.057 | 9.58 | 0.40x | 98.6 | 83.2 | 80.2 | 83.2 | 7027170 | sí |
| splice noop -> .h264 | 0.380 | 631.77 | 26.32x | 79.0 | 14.0 | 13.7 | 14.0 | 6901163 | sí |
| splice noop -> .mp4 + audio | 0.809 | 296.57 | 12.36x | 81.6 | 57.1 | 53.8 | 14.0 | 7110456 | sí |
| splice text idc=2 -> .h264 | 3.280 | 73.16 | 3.05x | 89.0 | 93.7 | 70.6 | 14.2 | 6914946 | sí |
| splice text idc=1/no-deblock -> .h264 | 3.312 | 72.47 | 3.02x | 87.4 | 93.9 | 70.6 | 14.3 | 6917693 | sí |
| splice blink borde idc=2 -> .h264 | 3.497 | 68.62 | 2.86x | 88.2 | 94.0 | 70.3 | 14.2 | 6903976 | sí |

### Overhead de disco

| fixture | suma asset (`top+mid+bot+audio`) | archivo normalizado original | overhead |
|---|---:|---:|---:|
| stress_motion_720p_10s (nuestro asset, idc=2) | 7105576 | 7028235 | 1.01x (+1.1%) |
| stress_motion_720p_10s (nuestro asset, idc=1) | 7109531 | 7028235 | 1.01x (+1.2%) |
| stress_motion_720p_10s (baseline FFmpeg MP4 del principal) | 7027170 | 7028235 | 1.00x (-0.0%) |
| norm_720p_10s (nuestro asset, idc=2, confirmación) | 495415 | 501594 | 0.99x (-1.2%) |
| stress_motion_1080p_10s (nuestro asset, idc=2, confirmación) | 14447597 | 14339662 | 1.01x (+0.8%) |

Baseline FFmpeg puro del fixture principal (recodificación completa con overlay de prueba): 7027170 bytes.


## Confirmación en norm_720p / stress_motion_1080p


### `fixtures/norm_720p_10s.mp4` (1280x720, 240 frames) — idc=2

- Decode T1: norm_720p_10s:noop=OK (240f); norm_720p_10s:blink_top=OK (240f); norm_720p_10s:blink_bottom=OK (240f)

#### A) `noop` vs `top/bot` en solitario

| zona | max_abs | mean (peor frame) | PSNR | px distintos (peor frame) | peor frame | coord (x,y) | dist costura | frames con diff | max_abs por GOP |
|---|---:|---:|---:|---:|---:|---|---:|---:|---|
| top_guard_Y | 0 | 0.0000 | inf | 0 | 0 | - | - | 0/240 | 0/0/0/0/0 |
| top_strict_Y | 0 | 0.0000 | inf | 0 | 0 | - | - | 0/240 | 0/0/0/0/0 |
| top_guard_C | 0 | 0.0000 | inf | 0 | 0 | - | - | 0/240 | 0/0/0/0/0 |
| top_strict_C | 0 | 0.0000 | inf | 0 | 0 | - | - | 0/240 | 0/0/0/0/0 |
| bot_guard_Y | 22 | 0.0281 | 54.37 | 50 | 183 | (648,193) | 1 | 67/240 | 0/0/0/22/10 |
| bot_strict_Y | 3 | 0.0001 | 87.00 | 55 | 237 | (655,199) | 7 | 46/240 | 0/0/0/2/3 |
| bot_guard_C | 5 | 0.0176 | 60.91 | 20 | 183 | (324,96) | 0 | 58/240 | 0/0/0/5/3 |
| bot_strict_C | 1 | 0.0000 | 103.39 | 1 | 235 | (329,98) | 4 | 6/240 | 0/0/0/0/1 |

Muestras `max_abs` (frames 1-based):

| zona | f1 | f12 | f24 | f47 | f48 |
|---|---:|---:|---:|---:|---:|
| top_guard_Y | 0 | 0 | 0 | 0 | 0 |
| top_strict_Y | 0 | 0 | 0 | 0 | 0 |
| top_guard_C | 0 | 0 | 0 | 0 | 0 |
| top_strict_C | 0 | 0 | 0 | 0 | 0 |
| bot_guard_Y | 0 | 0 | 0 | 0 | 0 |
| bot_strict_Y | 0 | 0 | 0 | 0 | 0 |
| bot_guard_C | 0 | 0 | 0 | 0 | 0 |
| bot_strict_C | 0 | 0 | 0 | 0 | 0 |

#### B1) `blink` borde superior vs `noop`

| zona | max_abs | mean (peor frame) | PSNR | px distintos (peor frame) | peor frame | coord (x,y) | dist costura | frames con diff | max_abs por GOP |
|---|---:|---:|---:|---:|---:|---|---:|---:|---|
| top_guard_Y | 0 | 0.0000 | inf | 0 | 0 | - | - | 0/240 | 0/0/0/0/0 |
| top_strict_Y | 0 | 0.0000 | inf | 0 | 0 | - | - | 0/240 | 0/0/0/0/0 |
| top_guard_C | 0 | 0.0000 | inf | 0 | 0 | - | - | 0/240 | 0/0/0/0/0 |
| top_strict_C | 0 | 0.0000 | inf | 0 | 0 | - | - | 0/240 | 0/0/0/0/0 |
| bot_guard_Y | 109 | 0.2100 | 36.97 | 85 | 201 | (613,192) | 0 | 67/240 | 0/0/0/16/109 |
| bot_strict_Y | 4 | 0.0001 | 85.29 | 76 | 236 | (655,197) | 5 | 47/240 | 0/0/0/2/4 |
| bot_guard_C | 7 | 0.0316 | 57.37 | 32 | 201 | (310,96) | 0 | 58/240 | 0/0/0/2/7 |
| bot_strict_C | 1 | 0.0000 | 103.39 | 1 | 178 | (315,98) | 4 | 15/240 | 0/0/0/1/0 |

Muestras `max_abs` (frames 1-based):

| zona | f1 | f12 | f24 | f47 | f48 |
|---|---:|---:|---:|---:|---:|
| top_guard_Y | 0 | 0 | 0 | 0 | 0 |
| top_strict_Y | 0 | 0 | 0 | 0 | 0 |
| top_guard_C | 0 | 0 | 0 | 0 | 0 |
| top_strict_C | 0 | 0 | 0 | 0 | 0 |
| bot_guard_Y | 0 | 0 | 0 | 0 | 0 |
| bot_strict_Y | 0 | 0 | 0 | 0 | 0 |
| bot_guard_C | 0 | 0 | 0 | 0 | 0 |
| bot_strict_C | 0 | 0 | 0 | 0 | 0 |

#### B2) `blink` borde inferior vs `noop`

| zona | max_abs | mean (peor frame) | PSNR | px distintos (peor frame) | peor frame | coord (x,y) | dist costura | frames con diff | max_abs por GOP |
|---|---:|---:|---:|---:|---:|---|---:|---:|---|
| top_guard_Y | 0 | 0.0000 | inf | 0 | 0 | - | - | 0/240 | 0/0/0/0/0 |
| top_strict_Y | 0 | 0.0000 | inf | 0 | 0 | - | - | 0/240 | 0/0/0/0/0 |
| top_guard_C | 0 | 0.0000 | inf | 0 | 0 | - | - | 0/240 | 0/0/0/0/0 |
| top_strict_C | 0 | 0.0000 | inf | 0 | 0 | - | - | 0/240 | 0/0/0/0/0 |
| bot_guard_Y | 6 | 0.0143 | 63.79 | 54 | 234 | (653,192) | 0 | 46/240 | 0/0/0/1/6 |
| bot_strict_Y | 3 | 0.0001 | 87.05 | 54 | 238 | (655,196) | 4 | 31/240 | 0/0/0/0/3 |
| bot_guard_C | 2 | 0.0039 | 71.42 | 9 | 233 | (327,96) | 0 | 12/240 | 0/0/0/0/2 |
| bot_strict_C | 1 | 0.0000 | 100.38 | 2 | 235 | (325,98) | 4 | 6/240 | 0/0/0/0/1 |

Muestras `max_abs` (frames 1-based):

| zona | f1 | f12 | f24 | f47 | f48 |
|---|---:|---:|---:|---:|---:|
| top_guard_Y | 0 | 0 | 0 | 0 | 0 |
| top_strict_Y | 0 | 0 | 0 | 0 | 0 |
| top_guard_C | 0 | 0 | 0 | 0 | 0 |
| top_strict_C | 0 | 0 | 0 | 0 | 0 |
| bot_guard_Y | 0 | 0 | 0 | 0 | 0 |
| bot_strict_Y | 0 | 0 | 0 | 0 | 0 |
| bot_guard_C | 0 | 0 | 0 | 0 | 0 |
| bot_strict_C | 0 | 0 | 0 | 0 | 0 |

### `fixtures/stress_motion_1080p_10s.mp4` (1920x1080, 240 frames) — idc=2

- Decode T1: stress_motion_1080p_10s:noop=OK (240f); stress_motion_1080p_10s:blink_top=OK (240f); stress_motion_1080p_10s:blink_bottom=OK (240f)

#### A) `noop` vs `top/bot` en solitario

| zona | max_abs | mean (peor frame) | PSNR | px distintos (peor frame) | peor frame | coord (x,y) | dist costura | frames con diff | max_abs por GOP |
|---|---:|---:|---:|---:|---:|---|---:|---:|---|
| top_guard_Y | 170 | 2.7965 | 24.64 | 848 | 179 | (704,124) | 3 | 169/240 | 3/141/25/170/1 |
| top_strict_Y | 172 | 1.0363 | 34.23 | 48595 | 189 | (672,112) | 15 | 96/240 | 2/164/25/172/0 |
| top_guard_C | 222 | 1.6823 | 24.37 | 161 | 169 | (745,62) | 3 | 140/240 | 4/152/9/222/4 |
| top_strict_C | 230 | 1.2380 | 31.74 | 30909 | 90 | (111,50) | 27 | 117/240 | 4/230/9/229/4 |
| bot_guard_Y | 218 | 11.4833 | 15.15 | 862 | 105 | (700,193) | 1 | 176/240 | 42/7/218/194/194 |
| bot_strict_Y | 199 | 0.0459 | 44.27 | 18356 | 105 | (632,359) | 167 | 197/240 | 122/195/199/194/194 |
| bot_guard_C | 189 | 2.5029 | 26.90 | 327 | 184 | (726,96) | 0 | 211/240 | 112/8/157/189/113 |
| bot_strict_C | 224 | 0.0936 | 38.45 | 3115 | 103 | (326,159) | 126 | 216/240 | 131/190/224/212/154 |

Muestras `max_abs` (frames 1-based):

| zona | f1 | f12 | f24 | f47 | f48 |
|---|---:|---:|---:|---:|---:|
| top_guard_Y | 0 | 3 | 1 | 2 | 2 |
| top_strict_Y | 0 | 0 | 0 | 2 | 2 |
| top_guard_C | 0 | 3 | 0 | 2 | 2 |
| top_strict_C | 0 | 1 | 0 | 1 | 1 |
| bot_guard_Y | 0 | 17 | 7 | 7 | 7 |
| bot_strict_Y | 0 | 82 | 71 | 28 | 28 |
| bot_guard_C | 0 | 14 | 4 | 4 | 4 |
| bot_strict_C | 0 | 113 | 113 | 56 | 56 |

#### B1) `blink` borde superior vs `noop`

| zona | max_abs | mean (peor frame) | PSNR | px distintos (peor frame) | peor frame | coord (x,y) | dist costura | frames con diff | max_abs por GOP |
|---|---:|---:|---:|---:|---:|---|---:|---:|---|
| top_guard_Y | 184 | 12.5206 | 17.51 | 2337 | 95 | (272,124) | 3 | 165/240 | 2/184/25/164/1 |
| top_strict_Y | 233 | 1.7907 | 24.75 | 36758 | 90 | (186,118) | 9 | 92/240 | 2/233/25/213/0 |
| top_guard_C | 128 | 0.7427 | 33.94 | 489 | 179 | (748,62) | 3 | 144/240 | 2/119/9/128/1 |
| top_strict_C | 199 | 0.8314 | 36.21 | 11936 | 84 | (343,55) | 17 | 104/240 | 1/199/9/194/1 |
| bot_guard_Y | 194 | 3.8853 | 19.53 | 590 | 191 | (1209,192) | 0 | 69/240 | 1/21/53/194/2 |
| bot_strict_Y | 194 | 0.0286 | 40.98 | 1942 | 191 | (1209,196) | 4 | 162/240 | 122/69/53/194/15 |
| bot_guard_C | 52 | 0.7625 | 32.74 | 112 | 89 | (716,96) | 0 | 145/240 | 3/52/14/7/2 |
| bot_strict_C | 212 | 0.0051 | 54.57 | 938 | 188 | (566,104) | 16 | 163/240 | 102/121/90/212/53 |

Muestras `max_abs` (frames 1-based):

| zona | f1 | f12 | f24 | f47 | f48 |
|---|---:|---:|---:|---:|---:|
| top_guard_Y | 0 | 2 | 1 | 1 | 1 |
| top_strict_Y | 0 | 0 | 0 | 2 | 2 |
| top_guard_C | 0 | 1 | 0 | 2 | 2 |
| top_strict_C | 0 | 0 | 0 | 1 | 1 |
| bot_guard_Y | 0 | 0 | 0 | 0 | 0 |
| bot_strict_Y | 0 | 79 | 64 | 66 | 67 |
| bot_guard_C | 0 | 3 | 3 | 3 | 3 |
| bot_strict_C | 0 | 100 | 100 | 92 | 92 |

#### B2) `blink` borde inferior vs `noop`

| zona | max_abs | mean (peor frame) | PSNR | px distintos (peor frame) | peor frame | coord (x,y) | dist costura | frames con diff | max_abs por GOP |
|---|---:|---:|---:|---:|---:|---|---:|---:|---|
| top_guard_Y | 148 | 0.2706 | 36.31 | 322 | 189 | (711,125) | 2 | 164/240 | 6/38/25/148/1 |
| top_strict_Y | 212 | 0.2124 | 45.44 | 27184 | 84 | (687,110) | 17 | 92/240 | 6/212/25/150/0 |
| top_guard_C | 128 | 0.6966 | 33.94 | 367 | 179 | (748,62) | 3 | 144/240 | 3/83/9/128/1 |
| top_strict_C | 217 | 1.0353 | 35.82 | 20056 | 92 | (104,28) | 71 | 98/240 | 3/217/9/194/1 |
| bot_guard_Y | 194 | 3.8853 | 19.53 | 590 | 191 | (1209,192) | 0 | 152/240 | 65/4/65/194/65 |
| bot_strict_Y | 207 | 0.1249 | 37.35 | 3935 | 11 | (245,301) | 109 | 162/240 | 207/59/167/194/199 |
| bot_guard_C | 112 | 12.5089 | 17.46 | 660 | 11 | (0,96) | 0 | 149/240 | 112/6/112/7/112 |
| bot_strict_C | 212 | 0.0051 | 54.60 | 961 | 188 | (566,104) | 16 | 163/240 | 120/128/115/212/117 |

Muestras `max_abs` (frames 1-based):

| zona | f1 | f12 | f24 | f47 | f48 |
|---|---:|---:|---:|---:|---:|
| top_guard_Y | 0 | 3 | 1 | 6 | 6 |
| top_strict_Y | 0 | 0 | 0 | 6 | 6 |
| top_guard_C | 0 | 1 | 0 | 3 | 3 |
| top_strict_C | 0 | 0 | 0 | 3 | 3 |
| bot_guard_Y | 0 | 65 | 65 | 65 | 65 |
| bot_strict_Y | 0 | 207 | 207 | 154 | 154 |
| bot_guard_C | 0 | 112 | 112 | 112 | 112 |
| bot_strict_C | 0 | 120 | 112 | 114 | 114 |

## Plan concreto de parche mínimo en `x264` (Ruta 2)

Objetivo: que la reconstrucción de una franja codificada como frame independiente sea idéntica al decodificarla dentro del frame completo. El decodificador H.264 no conoce límites de franja para el movimiento; por tanto el encoder debe impedir que la compensación de movimiento (incluidos los taps del filtro subpíxel de 6 fases) lea filas fuera de la franja en la imagen de referencia.

1. **API/CLI (`x264.h`, `common/common.c`, `x264.c`):** añadir `int b_strict_vertical_bounds` (nombre de opción `--strict-vertical-bounds`) a `x264_param_t` y parsearlo en `x264_param_parse`; por defecto 0 para no cambiar el comportamiento actual.

2. **Rango de MVs (`encoder/analyse.c`, `x264_mb_analyse_init`):** cuando la opción esté activa, limitar `h->mb.mv_min[1]`/`mv_max[1]` (y los arrays `mv_min_fpel`/`mv_max_fpel` si existen) por macrobloque para que la ventana de referencia de cualquier partición, con margen de interpolación vertical de 4 px luma, quede dentro de `[0, frame_height_coded)`. Para un bloque en `block_y` con altura `bh`: `mv_y ∈ [(margin - block_y)*4, (height - bh - margin - block_y)*4]` en cuartos de píxel.

3. **Búsqueda y predicción (`encoder/me.c`, `encoder/analyse.c`):** aplicar el mismo clamp a candidatos de `x264_me_search_ref`, a predictores de MV (mediana/vecinos), a `P_SKIP`/direct y a refinamiento subpíxel; si un MV queda fuera, clampearlo antes de evaluar coste y reconstrucción. Añadir una comprobación final en `x264_macroblock_encode`/`x264_macroblock_cache_mv` que rechace o recorte cualquier MV fuera de rango antes de escribir CABAC, de modo que el decoder nunca vea un vector que cruce la costura.

4. **Cabeceras y deblocking:** mantener el pipeline ya implementado en Rust (`SPS/PPS` unificados antes de cada IDR, `cabac_init_idc` preservado, `slice_qp_delta` ajustado, `idc=2` por defecto y `idc=1` opcional). No hace falta cambiar el decoder ni el bitstream estándar.

5. **Validación:** reconstruir x264/FFmpeg con el parche, activar `--strict-vertical-bounds` en `prepare` para las tres franjas, repetir el spike: (a) `noop` vs `top/bot` en solitario debe dar `max_abs=0` en `top_strict_Y`, `bot_strict_Y`, `top_strict_C`, `bot_strict_C` (y idealmente también en guard); (b) `blink` en ambos bordes de `mid` debe dejar `top`/`bot` idénticos a `noop` en todos los frames, incluidos 1/12/24/47/48; (c) repetir T3/T4 y benchmarks.

Nota: si se quiere evitar tocar `me.c` en un primer parche mínimo, basta con el clamp en `analyse.c` más un clamp final de `h->mb.cache.mv` antes de `x264_macroblock_encode`; el coste puede subir ligeramente cerca de las costuras, pero la corrección es la misma.


## Diagnóstico numérico (resumen legible)

- Causa raíz observada: los MVs de las filas de MB junto a la costura, y la interpolación subpíxel que se apoya en filas vecinas, usan en el frame combinado píxeles de la franja adyacente; en solitario x264/el decoder usan extensión de borde. La diferencia inicial se realimenta por la predicción P (ref=1) y crece a lo largo del GOP, alcanzando zonas estrictas alejadas de la costura.

- `idc=2` e `idc=1` muestran el mismo fenómeno: desactivar el deblocking no aísla la costura.

- La cabecera reescrita es válida: T1 sin errores, frames completos y clave cada 48 frames; por tanto el fallo no es de sintaxis ni de uniformidad SPS/PPS.

