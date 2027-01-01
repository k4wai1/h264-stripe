# 03 — Matriz de pruebas y benchmarks

Objetivo: decidir con evidencia si la **Ruta 1** es suficiente o si hay que activar la **Ruta 2** (`04-route2-fallback-plan.md`). Los tests de sintaxis y de aislamiento de costura son **bloqueantes**; los benchmarks deciden rendimiento y presupuesto, pero no sustituyen la corrección.

## 1. Inventario de fixtures (medido)

Generados con `scripts/gen_fixtures.sh`; checksums en `fixtures/SHA256SUMS`. `fixtures/` está ignorado por Git.

### 1.1 Originales consolidados en `fixtures/raw/`

| Propiedad | `raw/test_720p_10s.mp4` | `raw/test_1080p_10s.mp4` |
|---|---:|---:|
| Tamaño | 219109 bytes | 315698 bytes |
| SHA-256 | `948643ff0c1814dca6f88d984afd3966992af158e37fb36265ae6dab8a187220` | `d78f44bf4fc4174ab66049769f0ae15ed80c54574ae4ca58072203c12ddafc29` |
| Vídeo | H.264 High, level 3.2 | H.264 High, level 4.2 |
| Resolución visible | 1280x720 | 1920x1080 |
| Geometría SPS | 80x45 MB; 1280x720; sin crop | 120x68 MB; 1920x1088; `frame_crop_bottom_offset=4` (8 px) |
| Pixel format / POC | `yuv420p`; POC type 0 | `yuv420p`; POC type 0 |
| FPS / frames | 60 fps / 600 | 60 fps / 600 |
| B-frames / refs | `has_b_frames=2` / refs=1 | `has_b_frames=2` / refs=1 |
| Bitrate vídeo | 82517 bps | 159837 bps |
| Audio | AAC LC, 48000 Hz, estéreo, 78741 bps | AAC LC, 48000 Hz, estéreo, 78826 bps |
| Duración contenedor | 10.012 s | 10.000 s |
| Keyframes (I) | 0; 4.166667; 6.600000 s | 0; 4.166667; 8.333333 s |

**Conclusión:** ninguno cumple el estándar base completo: ambos tienen 60 fps, B-frames, GOP irregular y audio 48 kHz; solo cumplen `yuv420p` y H.264.

### 1.2 Normalizados y clips de estrés

| Propiedad | `norm_720p_10s.mp4` | `norm_1080p_10s.mp4` | `stress_motion_720p_10s.mp4` | `stress_motion_1080p_10s.mp4` |
|---|---:|---:|---:|---:|
| Tamaño aprox. | 490 KB | 822 KB | 6.8 MB | 14 MB |
| Perfil / nivel | High / 3.2 | High / 4.0 | High / 3.2 | High / 4.0 |
| Geometría SPS | 80x45; 1280x720; sin crop | 120x68; 1920x1088; crop bottom 4 (8 px) | 80x45; 1280x720; sin crop | 120x68; 1920x1088; crop bottom 4 (8 px) |
| Pixel format / POC | `yuv420p`; POC type 2 | `yuv420p`; POC type 2 | `yuv420p`; POC type 2 | `yuv420p`; POC type 2 |
| FPS / frames | 24 fps / 240 | 24 fps / 240 | 24 fps / 240 | 24 fps / 240 |
| B-frames / refs | 0 / 1 | 0 / 1 | 0 / 1 | 0 / 1 |
| Bitrate vídeo | 329496 bps | 601321 bps | 5456400 bps | 11305541 bps |
| Audio | AAC LC, 44100 Hz, estéreo, 65798 bps medidos | AAC LC, 44100 Hz, estéreo, 65890 bps medidos | AAC LC, 44100 Hz, estéreo, 160027 bps | AAC LC, 44100 Hz, estéreo, 160027 bps |
| Keyframes | 0, 2, 4, 6, 8 s | 0, 2, 4, 6, 8 s | 0, 2, 4, 6, 8 s | 0, 2, 4, 6, 8 s |
| Decodificación `ffmpeg -v error -f null -` | OK sin errores | OK sin errores | OK sin errores | OK sin errores |

Notas:

- Todos usan el estándar base de codificación: `libx264`, `yuv420p`, 24 fps, `-g 48`, `bf=0`, `ref=1`, `weightp=0`, `weightb=0`, `scenecut=0`, `keyint=min-keyint=48`, `open-gop=0`, `mbtree=0`, `slices=1`, CABAC, `-crf 18`.
- El audio se codifica con `-c:a aac -b:a 160k -ar 44100 -ac 2`. En los normalizados el codificador AAC nativo (ABR) entrega ~66 kb/s reales sobre ese material; en los clips de estrés (tono puro) entrega ~160 kb/s. Si en fases posteriores se exige un bitrate audio estricto de 160 kb/s, habrá que cambiar de codificador (p. ej. `libfdk_aac` si está disponible) o medir y ajustar; el estándar de comando ya fija el objetivo 160k/44100 Hz.
- Con `bframes=0`, `x264` emite POC type 2 (sin `pic_order_cnt_lsb`). Los originales tenían POC type 0. El rewriter debe soportar POC type 0 si aparece y aceptar POC type 2 como caso normal de los assets preparados.

### 1.3 Construcción del clip de estrés

`stress_motion_*` parte de `testsrc2` (movimiento real de fondo) a 24 fps/10 s y superpone dos bandas de alto contraste blanco/negro con movimiento oscilante:

- Banda 1 (360x48): `x = (W-w)/2 + 260*sin(2*PI*t/2.5)`, `y = 128 + 72*sin(2*PI*t/2)`. Cubre una franja vertical de ~56..200 px y cruza **y=128 y y=192** con movimiento vertical y horizontal.
- Banda 2 (280x40): `x = (W-w)/2 + 340*sin(2*PI*t/2.2 + 1)`, `y = 192 + 48*sin(2*PI*t/1.5 + 0.5)`. Cruza **y=192** en diagonal.
- Audio: seno 440 Hz, AAC 160k, 44100 Hz, estéreo.
- Se generan versiones 720p y 1080p; la 720p es obligatoria para el test de costura; la 1080p valida crop/padding.

El motivo del clip sintético es que los normalizados de ~0.5–0.8 MB pueden ser casi estáticos y ocultar el drift de la Ruta 1; el estrés garantiza movimiento a través de ambas costuras en cada GOP.

## 2. Matriz de pruebas

### T0 — Sanidad de fixtures y reproducción

- Ejecutar `./scripts/gen_fixtures.sh` y comprobar que genera los cuatro MP4 y `fixtures/SHA256SUMS`.
- Verificar con `ffprobe` las propiedades de la tabla §1.2 y que `ffmpeg -v error -i <clip> -f null -` no produce salida.
- **Éxito:** todo coincide; **fallo:** cualquier propiedad fuera del estándar o error de decodificación.

### T1 — Sintaxis de bitstream (bloqueante)

Para cada asset preparado y cada salida de splice (base y con edición, `idc=2` y `idc=1`):

```
ffmpeg -v error -f null -i splice.h264
ffmpeg -v warning -f null -i splice.h264 2>&1 | tee warnings.log
```

- **Éxito:** código 0, `warnings.log` vacío o sin mensajes de slice/POC/MB/SPS/PPS (`error while decoding`, `Invalid slice`, `reference picture`, `mb_type`, etc.).
- **Fallo:** cualquier error o warning de decodificación. Activa Ruta 2 si persiste tras corregir el rewriter.

### T2 — Aislamiento de costura (bloqueante, núcleo de la decisión)

Procedimiento sobre `fixtures/stress_motion_720p_10s.mp4` (y opcionalmente 1080p), con costuras `y=128` y `y=192`:

1. `prepare` el clip de estrés en `asset/` (`top`, `mid`, `bot`) con `idc=2`.
2. **Base A:** splice sin editar `mid` → decodificar a YUV420p baseline.
3. **Editado B:** splice donde se pinta una `region` dentro de `mid` (texto y/o patrón de alto contraste, por ejemplo un bloque blanco/negro cambiando entre frames o estático) y se recodifica `mid` con los mismos parámetros; `top.h264` y `bot.h264` en disco **no se tocan**. Decodificar a YUV420p.
4. Comparar A vs B frame a frame en los planos Y/U/V (reportar luma como principal y croma como complementario).

**Bands y zonas de medida:**

- `top` visible: filas `0..127`.
- `bot` visible: filas `192..H-1` (en 720p `192..719`; en 1080p `192..1079`; excluir padding codificado 1080..1087).
- Zona de guarda de 4 px junto a cada costura activa:
  - `top` guard: filas `124..127` (distancia `d = 127 - y`, 0..3).
  - `bot` guard: filas `192..195` (distancia `d = y - 192`, 0..3).
- Zona estricta: `top` filas `0..123` y `bot` filas `196..H-1` (`d >= 4`).

**Métricas por frame y por zona (top/bot, guard/estricta):**

- `max_abs_diff = max |A_pixel - B_pixel|` (8 bits).
- `PSNR` por plano: `10 * log10(255^2 / MSE)`; si `MSE == 0`, reportar `inf`.
- Coordenadas exactas `(x, y)` del píxel con error máximo y su distancia `d` en px a la costura activa más cercana.
- Evolución frame a frame dentro de cada GOP de 48 frames: array de `max_abs_diff` y PSNR por frame índice `0..47` para cada GOP; detectar si el error aparece en un frame y crece/persiste en los siguientes (drift).
- Resumen por clip: peor frame, peor GOP, peor píxel, PSNR mínimo fuera del guard.

**Criterio de éxito Ruta 1 (idc=2):**

- Zona estricta (`d >= 4`) en `top` y `bot`: `max_abs_diff == 0` en todos los frames y planos (PSNR = `inf`). Idealmente también en el guard; si hay diferencia dentro del guard, debe cumplir el criterio de tolerancia de `04-route2-fallback-plan.md` (≤2 niveles, sin propagación creciente) y documentarse.
- Sin errores de decodificación (T1).

**Fallo:** cualquier diferencia en zona estricta, o diferencia en guard que persista/crezca por el GOP o supere los umbrales de `04`, o artefacto visible en revisión 1:1 en la costura. Activa Ruta 2.

### T3 — Comparación `idc=2` (deblocking off solo en bordes de slice) vs `idc=1` (`--no-deblock`)

- Repetir T2 con dos preparaciones: (a) encoder con deblocking activo + cabecera `idc=0→2`; (b) `--no-deblock` en encoder y `idc=1` en cabecera.
- Reportar para ambos: `max_abs_diff`, PSNR en guard/estricta, drift por frame, y calidad visual/PSNR global frente a la fuente (para ver el coste de desactivar deblocking dentro de `mid`).
- **Decisión:** usar `idc=2` por defecto si cumple T2; usar `idc=1` solo si `idc=2` falla o si el benchmark/calidad lo justifica, documentando el motivo. Si `idc=1` tampoco aísla la costura, la causa son los vectores de movimiento → Ruta 2.

### T4 — Validación de contenedores y remux

- Remux con `ffmpeg -c:v copy -c:a copy` a FLV, MP4 y TS; verificar con `ffprobe`: streams H.264 + AAC, 24 fps, 240 frames, keyframes cada 48 frames (o 2 s), duración y timestamps coherentes.
- Smoke test de decodificación de los tres contenedores con `ffmpeg -v error -f null -`.
- RTMP: no requiere servidor real en tests automáticos; validar que el flujo FLV/Annex B y los timestamps son correctos. Prueba manual opcional contra endpoint de pruebas si existe.
- **Éxito:** sin errores, sin warnings de slice/POC, `nb_frames=240`, keyframes en 0,2,4,6,8 s.

### T5 — Tests unitarios del bitstream (Rust, fases siguientes)

- RBSP↔EBSP round-trip con vectores que contengan `00 00 00`, `00 00 01`, `00 00 02`, `00 00 03`, cruces de frontera cabecera/payload y ceros finales.
- Exp-Golomb `ue`/`se` round-trip para valores límite (0, 1, 2, 255, 65535, negativos).
- Parseo/escritura de SPS/PPS: 720p (80x45, sin crop) y 1080p (120x68, crop bottom 4); rechazo de chroma distinto, progresivo distinto, CABAC off.
- Reescritura de `slice_header`: `first_mb_in_slice`, `frame_num`, `idr_pic_id`, POC type 0 (con `pic_order_cnt_lsb`) y POC type 2 (sin él), `slice_qp_delta` ajustado por `pic_init_qp_minus26`, `disable_deblocking_filter_idc` 0→2 preservando offsets, `--no-deblock` idc=1 sin offsets, y `cabac_alignment_one_bit`.
- Verificación de que el payload CABAC RBSP extraído es idéntico bit a bit antes/después.
- **Éxito:** `cargo test` verde y casos negativos devuelven error explícito.

### T6 — Texto dinámico `{rand10}` y `--rand-seed` (unitario)

- Verificar que `{rand10}` produce exactamente 10 caracteres del alfabeto `A-Z0-9`; la misma semilla produce la misma secuencia y semillas distintas difieren.
- Verificar que cada chunk global (incluidos los loops) consume una cadena nueva y que `{rand10}` expande aunque `--dynamic-text` esté desactivado; sin `{rand10}` ni `--dynamic-text` el texto no se altera ni se consume RNG.
- **Éxito:** `cargo test` verde (`overlay.rs`, `splice.rs`).

### T7 — `--loop-audio` del muxer Rust (unitario)

- Verificar que `--loop-audio` es opt-in, solo se acepta con `--mux-engine rust` y audio, y que sin él el comportamiento al EOF no cambia.
- Verificar múltiples rebobinados con una sola cabecera de secuencia AAC (sin reemitir `AACPacketType=0`), índice global `next_audio_frame_idx` y DTS monótonos, respeto del límite de duración total de vídeo y rechazo si cambia la `AudioSpecificConfig` al rebobinar.
- **Éxito:** `cargo test` verde (`flv.rs`, `splice.rs`).

### T8 — Prueba VPS local/yt (`scripts/run_vps_test.sh`)

- Script POSIX sh/BusyBox con modos `local` (FLV local) y `yt` (RTMP; clave solo por variable de entorno, nunca impresa ni guardada; los logs se redactan con `awk` vía `ENVIRON` + `gsub`).
- Variables: `LOOPS`, `RAND_SEED`, `PIN_CPU`, `SAMPLE_INTERVAL`, `CHUNK_FRAMES` (por defecto 48), `AUDIO_FILE` (por defecto `audio_10s.aac`), `MID_PRESET` (por defecto `veryfast`; valores `medium|faster|veryfast|superfast`); el script fija `--mid-rc-lookahead 10`.
- Verificar logs (`env.log`, `sampler.log`, `splice.log`, `splice.rc`, `run.log`) y sampler de RSS/PSS del árbol `h264-stripe`. En modo local FLV la telemetría informa `pacing=off`; en modo yt RTMP se usa pacing.
- **Éxito:** ejecución completa con código de salida real en `splice.rc`/`run.log` y sin secretos en los logs.

## 3. Benchmarks y comparación justa con FFmpeg puro

### 3.1 Entorno y metodología

- Fijar 1 vCPU: `taskset -c 0` o cgroup con 1 CPU; documentar CPU, kernel y versiones (`ffmpeg 6.1.6`, `rustc 1.101.0`).
- 3 repeticiones por caso con caché de página caliente; reportar mediana y rango.
- Mismo build de FFmpeg/libx264 para ambos lados; mismos parámetros x264 (preset `medium`, `threads=1`, resolución, 24 fps, `-g 48`, `bf=0`, `ref=1`, `weightp=0`, `weightb=0`, `scenecut=0`, `mbtree=0`, `slices=1`, CABAC, mismo CRF/bitrate objetivo).

### 3.2 Pipeline base (FFmpeg puro)

Render completo con overlay/texto + recodificación de todo el frame:

- 720p y 1080p; `drawtext`/`overlay` sobre todo el frame + `libx264` `-threads 1`, mismos parámetros, 24 fps, `-g 48`.
- Salida MP4/FLV/TS equivalente; medir tiempo total de pared, `fps`, `speed` reportado por FFmpeg.

### 3.3 Pipeline `h264-stripe`

- Medir por separado: tiempo de `prepare` (offline, incluye codificar 3 franjas + audio + manifiesto), tiempo de splice end-to-end (cargar manifiesto, decodificar `mid`, overlay, recodificar `mid`, reescribir cabeceras, ensamblar con `top`/`bot`, remux), y por etapa si es posible (tiempo de bitstream Rust puro vs tiempo de ffmpeg hijo).
- Medir con edición real en `region` (no solo copia) y con el clip de estrés y el normalizado.

### 3.4 Métricas

| Métrica | Cómo medir |
|---|---|
| Velocidad | frames procesados / tiempo de pared; `fps` y `speed` de FFmpeg; tiempo de pared de `h264-stripe` |
| CPU% | `(utime + stime) / wall * 100` de `/proc/<pid>/stat` para todo el árbol de procesos (h264-stripe + hijo ffmpeg) |
| Memoria pico RSS | `VmHWM` / `VmRSS` de `/proc/<pid>/status`, sumando el árbol de procesos, muestreando durante la ejecución; o `/usr/bin/time -v` para procesos simples |
| Memoria pico PSS | `/proc/<pid>/smaps_rollup` campo `Pss` (incluye páginas compartidas proporcionalmente); muestrear y reportar pico y RSS por separado |
| Tiempo de `prepare` | pared total del comando `h264-stripe prepare`, con RSS/PSS pico |
| Overhead de disco | suma de tamaños de `top.h264 + mid.h264 + bot.h264 + sps_pps.h264 + audio.aac` (y `mid` recodificado si aplica) vs tamaño del MP4/FLV/TS de FFmpeg puro; ratio y bytes por minuto |

### 3.5 Criterios de éxito de rendimiento (objetivos a validar)

- **Splice en tiempo real 720p en 1 vCPU:** mediana ≥ 24 fps (1.0× tiempo real); objetivo deseable ≥ 36 fps para margen de operación.
- **Splice 1080p:** mediana ≥ 24 fps si se edita solo `mid` (la franja `mid` es pequeña); documentar si no se alcanza y ajustar preset/CRF o alcance.
- **Memoria:** pico RSS del proceso `h264-stripe` ≤ 96 MB y pico combinado del árbol (incluido ffmpeg hijo) ≤ 128 MB en 720p y 1080p.
- **Prepare:** cabe en 128 MB; el tiempo no es crítico (offline) pero se reporta.
- **Overhead de disco:** ≤ 2× respecto al vídeo completo de FFmpeg puro para el mismo GOP/calidad; reportar el valor real y la causa (pérdida de predicción entre franjas, SPS/PPS duplicados, audio).
- **Calidad:** PSNR/SSIM global de la salida frente a FFmpeg puro y frente a la fuente dentro de ±tolerancias razonables, sin degradación visible.

Si falla el rendimiento pero la corrección de costura es correcta, la Ruta 1 sigue siendo válida: se optimiza el pipeline (preset, buffer, streaming, evitar decodificar de más) antes de considerar Ruta 2. La Ruta 2 solo se activa por fallos de corrección/aislamiento o corrupción de decodificadores.

## 4. Criterio de decisión Ruta 1 vs Ruta 2

| Resultado de tests | Decisión |
|---|---|
| T1 OK y T2 estricto OK (diff 0 fuera del guard; guard dentro de tolerancia sin drift) | **Ruta 1 aprobada**; continuar con optimización y benchmarks |
| T1 OK, T2 con diferencias solo en guard ≤2 niveles que no crecen por el GOP y sin artefacto visible | **Ruta 1 aprobada con nota**; documentar y vigilar en 1080p |
| Cualquier diferencia en top/bot estricto (`d >= 4`) o drift creciente por el GOP o artefacto visible | **Activar Ruta 2** |
| Cualquier error/warning de decodificación o corrupción en decodificadores tras corregir el rewriter | **Activar Ruta 2** |
| Falla solo rendimiento/memoria/disco con corrección OK | Mantener Ruta 1 y optimizar |
