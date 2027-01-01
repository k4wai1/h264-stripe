# Resumen de experimentos paralelos e integración live

Fecha: 2027-01-01 (UTC)

Base común: `v0.1.0-live-ok` = `081e8f2b2233e05e664489f90efadc0ee0751b44`.

Rama de integración: `exp/integration-live`. Este informe consolida las ramas
`exp/mid-rc-tuning`, `exp/slim-decoder` y `exp/rust-flv-muxer`, construidas de
forma aislada en worktrees y compiladas en GitHub Actions.

## Estado de integración

- `#3 exp/mid-rc-tuning`: integrada en `2aaeec4`; CI verde.
- `#2 exp/slim-decoder`: integrada en `acfa55e`; CI verde.
- `#1 exp/rust-flv-muxer`: integrada en `6e4cc4f`; CI verde.
- Reporte live final de `mid` incorporado en `fc6eccd`.
- `main` no se ha modificado; no se ha hecho push a `main`, no se han creado
  tags nuevos ni PRs, y no se ha usado `YT_KEY` ni emitido a YouTube.

## Artefactos CI medidos

| Artefacto | Commit de build | Run CI | SHA-256 | Tamaño | Enlace |
|---|---|---|---:|---:|---|
| `h264-stripe` integrado | `6e4cc4f` | `exp-build` `53163314016` | `811a7cb8c663af585c4dff38b8581d2c9d434cd58efb8e1e042fdd50d171835b` | 1,180,456 B | static-pie, stripped |
| `h264-stripe` integrado + Ack RTMP | `1e58baa` | `exp-build` `53171857525` | `54906c59ea549ffd37641af2c32970c9083591e92769c5eca038dc30afebecc1` | 1,180,456 B | static-pie, stripped |
| `h264-stripe-dec` integrado | `6e4cc4f` | `build-slim-decoder` `53163313978` | `7d63fbc26b43924509f03a68241796a64bbac4444b7900ddb3d2dabdfdbdb3f4` | 1,631,680 B | estático musl, stripped |

La prueba combinada RTMP de 120 s se midió con el binario `811a7cb8…`. El
commit posterior `1e58baa` solo añade la comprobación de Acknowledgement por
mensaje y el probe de ventana pequeña; la prueba local de 10 s de Ack se midió
con el binario final `54906c59…`.

`x264-stripe-enc` no se recompiló. Todos los benchmarks usan el mismo binario:

`5b7dad2e05877ebca20bc54989a0639a5a544923076a2d29ecf62c81c126df64`

## Resultados individuales

### `#3 exp/mid-rc-tuning`

- Cribado 720p, 10 s, 3 repeticiones, 10 configuraciones: todas OK, decode
  limpio y 8/8 zonas Y/C con cero exacto.
- `rc-lookahead` no cambia el bitstream con `--no-mbtree`, sin VBV, `bframes=0`,
  `scenecut=0` y 1 hilo. Los hashes agrupan `medium` en G1, `faster` en G2,
  `veryfast` en G3 y `superfast` en G4.
- Se corrigió la compatibilidad PPS de presets rápidos: x264 aplica un ajuste
  automático de chroma QP según psy-RDO/preset; la compensación mantiene
  `chroma_qp_index_offset=-2` del asset base sin debilitar el validador.
- Fase 120 s (720p, loop=12), vídeo Annex B, `veryfast:10`:

| Perfil | `encode_ms` med/p95/máx | Vídeo medio | PSNR mid | SSIM | 8 zonas |
|---|---:|---:|---:|---:|---|
| `medium:40` | 508.4 / 652.1 / 827.2 | 1795.83 kbps | 72.752128 | 0.999984 | 8/8 |
| `veryfast:10` | 386.0 / 581.4 / 716.5 | 1825.97 kbps | 70.719595 | 0.999973 | 8/8 |
| `superfast:0` | 291.7 / 415.9 / 887.2 | 1913.46 kbps | 70.190728 | 0.999966 | 8/8 |

- Confirmación 1080p: ambos finalistas OK y 8/8 zonas.
- Live FLV local de 120 s con `veryfast:10` y AAC: 1.996 Mbps, 60 keyframes
  exactos, `encode_ms` mediana 326.2 ms, speed 0.995x, decode limpio.
- Recomendación: **`veryfast:10`**. `superfast:0` tiene menor mediana, pero su
  vídeo medio (~1913 kbps) más AAC (~161 kbps) supera el presupuesto de
  ~2.0 Mbps y presenta peor PSNR y mayores picos por chunk.

### `#2 exp/slim-decoder`

- Wrapper C mínimo sobre libavcodec/libavutil H.264, protocolo persistente
  `HSD1`, build FFmpeg n6.1.6 estático musl con NASM en GitHub Actions.
- Se corrigieron dos fallos reales antes de aceptar: framing de chunks en
  fronteras VCL (SPS/PPS colgantes) y reset del parser tras EOF por chunk,
  conservando el contexto del decoder.
- Bit-exactitud frame a frame contra FFmpeg n6.1.6 en `stress_motion_720p`,
  `norm_720p` y `stress_motion_1080p` (full y mid), reutilización de PID entre
  formatos compatibles y reinicio al cambiar geometría.
- Splice baseline FFmpeg vs slim `BIT_EXACT_FILE` en noop/blink/text de los tres
  fixtures; 8/8 zonas cero en todos.
- 120 s, loop=12, texto transparente/dinámico, 2880 frames y 60 keyframes:
  salida baseline vs slim `BIT_EXACT_FILE`.

| Decoder 120 s | Wall | `encode_ms` med/p95/máx | RSS árbol pico | PSS árbol pico |
|---|---:|---:|---:|---:|
| FFmpeg baseline | 29.222 s | 505.10 / 595.30 / 625.40 ms | 62,540 kB | 59,204 kB |
| slim HSD1 | 26.245 s | 412.25 / 531.30 / 568.30 ms | 19,052 kB | 18,429 kB |

- Reducción de RSS pico del árbol en esa prueba: 43,488 kB (~42.5 MiB, 69.5%).
- Recomendación: **aceptar**; limitado a Annex B H.264 8-bit 4:2:0 y reinicio
  controlado al cambiar geometría/formato.

### `#1 exp/rust-flv-muxer`

- Compuerta 1A: muxer FLV v1 Rust puro con avcC/AVCC, ADTS/ASC, DTS enteros
  exactos, timestamps extendidos y límite/wrap de 32 bits documentado.
- Compuerta 1B: cliente RTMP Rust puro con handshake, AMF0, chunking, comandos
  publish, lector de control concurrente, Ping Request/Response y pacing.
- 10 s y 120 s: FLV recibido por probe loopback idéntico byte a byte al FLV
  local del muxer Rust (SHA-256 10 s `ef4260e6…`; 120 s `205422e1…`).
- 120 s loopback: 2880 frames, 60 keyframes exactos, 1.966 Mbps, ping respondido
  durante media, `encode_ms` mediana 468.6 ms, wall 120.002 s, speed 1.000x.
- El listener RTMP de FFmpeg no está disponible en este host porque FFmpeg usa
  `--enable-librtmp` y no expone `-listen`; el probe loopback propio sí validó
  publicación, control y FLV completo. No se declara compatibilidad YouTube ni
  RTMPS/reconexión automática.

## Integración combinada

Prueba de 10 s (`benchmarks/work/integration/combined-10s`):

- Binario integrado + decoder slim + `veryfast:10` + muxer FLV Rust + AAC.
- FLV estructuralmente válido, decode limpio, 8/8 zonas `max_abs=0`,
  `frames_con_diff=0`, PSNR=inf.
- Vídeo crudo decodificado idéntico a la salida `veryfast:10` individual de
  `mid` (SHA-256 raw `d3ac577e…`).

Prueba combinada de 120 s por RTMP loopback
(`benchmarks/work/integration/combined-rtmp-120s`):

- Binario integrado `811a7cb8…`, decoder `7d63fbc2…`, `veryfast:10`, muxer y
  cliente RTMP Rust, AAC continuo, texto transparente/dinámico, loop=12.
- Probe: media=8050 (vídeo 2881, audio 5169 incluyendo sequence headers),
  `PING_RESPONSE_OK timestamp=0x12345678`.
- Decode FFmpeg: stderr vacío; 2880 frames de vídeo, 5168 frames AAC; 60
  keyframes exactos 0..118 s cada 2.000 s; 29,941,686 bytes; 1.996 Mbps;
  duración de formato 119.977 s (último timestamp FLV).
- `encode_ms`: mediana 281.0 ms, máximo 633.0 ms; vídeo medio 1826.0 kbps.
- Pacing: objetivo final 120000 ms, `lag_ms=0`; wall del monitor 120.152 s.
- Monitor de árbol (20 ms): RSS pico 19,236 kB (18.78 MiB), mediana 7,588 kB;
  PSS pico 18,628 kB (18.19 MiB), mediana 7,584 kB. El probe servidor no forma
  parte del árbol medido.
- Salida FLV SHA-256: `12efec6e743dce544590f220e19278f0ecc664a21f10ae98c3da25c3f0ee4681`.
- Vídeo crudo decodificado de 120 s idéntico a la salida live `veryfast:10`
  individual de `mid`: SHA-256 `0d464e603c71b0b54be9641a0692f5eafbf23f47cc919161b9aeebb859176707`.

### Comparación base vs integración

La base se midió con su pipeline real: `h264-stripe` base, decoder FFmpeg,
x264 parcheado y FFmpeg de salida con `-re` hacia FLV local. La integración se
midió con el binario combinado, decoder slim, `veryfast:10` y muxer/cliente
RTMP Rust hacia el probe loopback; el probe servidor no se incluye en el árbol.
Ambas corridas usaron muestreo de árbol cada 20 ms, el mismo asset de 980 kbps
por franja, el mismo AAC continuo de 120 s y se ejecutaron en serie.

| Métrica (120 s) | Base `v0.1.0-live-ok` | Integración | Cambio |
|---|---:|---:|---:|
| RSS pico del árbol | 106,924 kB (104.42 MiB) | 19,236 kB (18.78 MiB) | -87,688 kB (-82.0%) |
| PSS pico del árbol | 72,357 kB (70.66 MiB) | 18,628 kB (18.19 MiB) | -53,729 kB (-74.3%) |
| RSS mediano del árbol | 93,512 kB | 7,588 kB | -85,924 kB |
| `encode_ms` mediana | 480.9 ms | 281.0 ms | -199.9 ms (-41.6%) |
| `encode_ms` máximo | 869.9 ms | 633.0 ms | -236.9 ms |
| Wall de emisión | 120.601 s (0.995x) | 120.470 s (0.996x) | pacing equivalente |
| Bitrate total FLV | 1.966 Mbps | 1.996 Mbps | +0.030 Mbps |
| Frames / keyframes | 2880 / 60 exactos | 2880 / 60 exactos | igual |
| Decode FFmpeg | limpio | limpio | igual |
| FLV SHA-256 | `bca05f18df31c09f975b6bfd4bebd688dcdfb07ce140a044c20fa5d95b34be7a` | `12efec6e743dce544590f220e19278f0ecc664a21f10ae98c3da25c3f0ee4681` | esperado por perfil/mux |

El monitor base registró `wall_s=141.829` porque su proceso incluyó además la
validación posterior del FLV; el wall de emisión comparable es el informado por
el propio pipeline, 120.601 s. El monitor combinado midió 120.152 s y el wrapper
externo 120.470 s. Los picos de memoria corresponden a la emisión; el probe
loopback queda fuera de la medición del producto.

La reducción de memoria es la esperada por la combinación de los tres cambios:
se elimina el FFmpeg de salida (~35–43 MB), el decoder pasa de un FFmpeg de
~45 MB a un wrapper persistente de ~3 MB y `mid` usa `veryfast` con el mismo
x264 de ~6–9 MB. La mediana de `encode_ms` baja de forma clara; los máximos
siguen por debajo del presupuesto de 2000 ms por chunk de 2 s.

## Chequeos locales adicionales

### Inspección visual de costuras `medium:40` vs `veryfast:10`

Revisados los crops PNG y `metrics.json` de `final-1/120s` en los frames 0, 47
y 120, con `medium` a la izquierda y `veryfast` a la derecha. Hojas generadas:

- `benchmarks/work/exp_mid/seam-review/seams_0_47_120.png`
- `benchmarks/work/exp_mid/seam-review/zoom_seams_0_47_120.png`

No se observa discontinuidad visible en y=127/128 ni en y=191/192 para ninguno
de los dos perfiles; el texto y las barras cruzan la costura sin halo ni salto
apreciable. `veryfast` se ve ligeramente más suave en bordes finos, coherente
con la métrica:

| Perfil | PSNR mid | SSIM | Top Δmax/media | Bot Δmax/media |
|---|---:|---:|---:|---:|
| `medium:40` | 72.752128 | 0.999984 | 4 / 0.00555 | 4 / 0.00412 |
| `veryfast:10` | 70.719595 | 0.999973 | 3 / 0.00890 | 5 / 0.00576 |

### Regresión de un solo núcleo y default FFmpeg

Dos corridas de 30 s (`--loop 3`, 720 frames, 15 keyframes) con `taskset -c 0`,
`--mux-engine ffmpeg --out -`, `veryfast:10`, texto transparente/dinámico:

| Decoder | `encode_ms` med/p95/máx | Decode H.264 | Salida |
|---|---:|---|---|
| slim HSD1 | 289.3 / 339.6 / **347.0 ms** | limpio, stderr vacío | 720 frames, 15 keyframes |
| FFmpeg default | 339.9 / 414.0 / **454.7 ms** | limpio, stderr vacío | 720 frames, 15 keyframes |

Ambas salidas H.264 son byte-idénticas (`b1cfdb0b…`). El default FFmpeg y
`--out -` no regresan, y el máximo queda 1545–1653 ms por debajo de 2000 ms
incluso en un solo núcleo. Evidencia en
`benchmarks/work/integration/single-core-30s/`.

### Acknowledgement RTMP con ventana pequeña

Prueba loopback de 10 s con artifact final `54906c59…`, `WINDOW_ACK_SIZE=262144`,
ping durante media y pacing activo:

- Probe: `PING_RESPONSE_OK timestamp=0x12345678` y
  `ACK_RECEIVED_OK seq=262150`; `window_ack_size=262144`, `ack_ok=True`,
  `ack_fill_bytes=262278`.
- Cliente: `acks_sent=1`, `ping_responses=1`, `control_msgs=14573`;
  `telemetry-pace` final `target_ms=10000`, `slept_ms=1984`, `lag_ms=0`.
- FLV válido y decode limpio: 240 frames de vídeo, 431 frames AAC, DTS exactos;
  SHA-256 `ef4260e6…`, idéntico al FLV local canónico de 10 s.
- El hilo escritor no se bloqueó; el Acknowledgement se emitió desde él tras
  cruzar el umbral acumulado. Evidencia en
  `benchmarks/work/integration/ack-loopback-10s/`.

### Clip real 720p (30 s)

Fuente real local: vídeo musical 1920×1080/60; se recortaron 30 s y se
convirtieron a 1280×720/24 (720 frames) como fuente de prueba. Después se
preparó el asset con la misma configuración de franjas (`stripe_y=128`,
`stripe_h=64`, GOP 48, deblock idc2, x264 parcheado). El clip y assets quedan
ignorados bajo `benchmarks/work/integration/real_clip/`.

Se probaron dos presupuestos por franja:

- **980 kbps/franja (nominal del asset sintético):** al ser contenido complejo
  en las tres franjas, el total real sube a ~3.00 Mbps, fuera del objetivo live.
- **600 kbps/franja (objetivo total real):** asset total 1.8176 Mbps; salida
  medida ~1.83 Mbps de vídeo. Comparación válida a bitrate objetivo, 3 reps:

| Perfil | `encode_ms` med/p95/máx | Wall | Vídeo total | PSNR mid | SSIM | 8 zonas |
|---|---:|---:|---:|---:|---:|---|
| `medium:40` | 1263.0 / 1485.9 / 1675.5 ms | 19.504 s | 1826.3 kbps | 48.981611 | 0.995122 | 8/8 |
| `veryfast:10` | 663.1 / 820.3 / 860.8 ms | 10.613 s | 1829.7 kbps | 47.834458 | 0.993784 | 8/8 |

- Tamaño del `mid.h264` original del asset: 2,258,922 B a 600 kbps/franja
  (3,686,743 B a 980 kbps/franja). La salida total de vídeo fue 6,848,727 B vs
  6,861,463 B: `veryfast` añadió 12,736 B imputables a `mid` (+0.19%), porque
  top/bot se reutilizan sin recodificar.
- `veryfast:10` reduce `encode_ms` mediana un 47.5% y máxima un 48.6% en
  contenido real; la caída de calidad es pequeña pero medible (~1.15 dB PSNR,
  -0.00134 SSIM) y en crops se aprecia algo más de suavidad en detalle fino,
  sin costuras visibles. `medium` aún queda bajo 2000 ms, pero con menos margen
  (máximo 1675.5 ms).
- Hojas comparativas: `real_clip/visual600/real600_medium-left_veryfast-right_0_47_120.png`.
- En 980 kbps/franja el patrón se repite: `medium` med/máx 1438.6/1686.6 ms y
  `veryfast` 761.3/962.7 ms; PSNR 51.703552 vs 50.301884, SSIM 0.996943 vs
  0.995800, con vídeo total ~3.00 Mbps.

## Preparación para VPS efímero: `{rand10}`, `--loop-audio` y `real_10s_600`

### Código y artefactos

- Commits `1141057` (runner POSIX) y `3d37d3f` (`{rand10}`, `--rand-seed` y
  `--loop-audio`), exclusivamente en `exp/integration-live`.
- CI `exp-build` run `53182134548` verde; 85 tests unitarios superados. Cero
  dependencias nuevas y `#![forbid(unsafe_code)]` conservado.
- `h264-stripe` CI: 1,192,744 bytes, SHA-256
  `43c9deaa8a5ee0f660435220e4d54caceef7f6b0f10f347a85ed3f017006f6cf`,
  ELF static-PIE; `ldd` no muestra librerías dinámicas.
- Decoder `7d63fbc26b43924509f03a68241796a64bbac4444b7900ddb3d2dabdfdbdb3f4`
  y x264 `5b7dad2e05877ebca20bc54989a0639a5a544923076a2d29ecf62c81c126df64`,
  sin recompilar. El x264 enlaza dinámicamente con musl; el destino Alpine
  provee `/lib/ld-musl-x86_64.so.1`.
- `{rand10}` usa splitmix64 propio, alfabeto `A-Z0-9`, diez caracteres por chunk
  global de 2 s, también entre vueltas. Con seed 42, el primer valor observado
  fue `BTSA8GB6BC`; el crop final se revisó visualmente sin halos apreciables.
- `--loop-audio` es opt-in y solo para mux Rust: rebobina el mismo ADTS, valida
  ASC, emite un único sequence header y mantiene `frame_idx`/DTS enteros y
  monótonos. La granularidad documentada es
  `431*1024/44100 = 10.007800454 s` por vuelta.

### Selección de fuente y audio: hallazgos

- El clip opcional `test_720p_10s.mp4` se descartó como asset final: es 60 fps,
  mayoritariamente negro y su AAC tiene **6.35833 s de silencio inicial**. Queda
  preservado como alternativa ignorada en `real_10s_600_kuro_alternate/`.
- Se usó el segmento **10–20 s** de `real_clip/source_720p_30s.mp4`, normalizado
  a 1280×720, 24 fps, 240 frames/10.000 s. Los segmentos 0–10 y 20–30 se
  descartaron tras prepararlos: 1968.793 y 1554.390 kbps de vídeo,
  respectivamente, fuera del total objetivo al añadir AAC.
- Asset final: GOP 48, deblock idc2, 600 kbps/franja, **1851.554 kbps** de vídeo
  en `top+mid+bot+sps_pps`. SHA-256 del manifiesto:
  `b0796f7fc44b3ec8e5d53e856afab79c635c8a04984333dc28c2f7275e0ba9a0`.
- El AAC final es una señal continua de 439.956813732599 Hz, 4403 ciclos por
  vuelta, AAC-LC 44.1 kHz estéreo/~160 kbps. Se seleccionó una sección interna
  de una codificación más larga para evitar priming/padding en los bordes:
  431 tramas, 203,121 bytes, SHA-256
  `b532776550839f9f1a29340e8d60e506b3d3ad790f83d6d03560f362a4b66800`.

### Aislamiento local en CPU 0

Dos FLV locales serializados (`noop` y texto), `--loop 3 --loop-audio`,
`taskset -c 0`, seed 42 y perfil `veryfast:10`:

- 720 frames por salida; las **8 zonas Y/C** dieron `max_abs=0`,
  `frames_con_diff=0`, `nonzero=0`, `PSNR=inf` y `drift=no`.
- Texto: `encode_ms` mediana/p95/máximo **641.9/755.3/760.3 ms**.
- FFmpeg y `ffprobe -v warning`: stderr vacío. Evidencia en
  `real_10s_600/validation/`.

### Prueba RTMP loopback de 120 s en CPU 0

Cliente fijado con `taskset -c 0`; monitor del árbol cada 20 ms y probe fuera de
esa CPU. URL válida `/live/stream`, ventana Ack 262144 y Ping tras 3000 mensajes
de media. La ejecución `run1` no emitió por una URL incompleta del orquestador;
todos los datos siguientes pertenecen exclusivamente a `run2`.

| Métrica | Resultado |
|---|---:|
| rc cliente / probe | 0 / 0 |
| Wall | 120.495 s |
| Chunks | 60 consecutivos |
| `encode_ms` med/p95/máx | **613.6 / 715.7 / 730.6 ms** |
| Holgura del máximo bajo 2000 ms | 1269.4 ms |
| CPU medida (árbol wrapper) | 39.2% de un núcleo |
| RSS pico/mediano/p95 | 20456 / 8396 / 19864 kB |
| PSS pico/mediano/p95 | 19863 / 8392 / 19250 kB |
| Muestras del monitor | 5299 en 120.184 s |
| Vídeo | 28,041,560 B; 1869.437 kbps |
| FLV capturado | 30,584,345 B; **2038.956 kbps** |
| `acks_sent` / `ping_responses` | **1 / 1** |
| `control_msgs` | 14573 |
| `pace_lag_ms` máximo/final | 629 / **0** |
| Pacing final | target 120000 ms; slept 1967 ms; lag 0 |

- FLV válido: 2880 frames de vídeo, **60 keyframes** exactamente cada 2000 ms,
  DTS de vídeo exactos y timestamps globales no decrecientes.
- Audio: **5168 tramas raw + un único sequence header**, DTS estrictamente
  crecientes y exactos; última DTS 119977 ms. Once rebobinados completos.
- Continuidad del audio capturado: RMS interno mín/med/máx
  8415.83/8482.97/8553.43; en los 11 bordes, salto 752 frente a delta local
  máximo 754, sin discontinuidad anómala. Sin silencios >=50 ms a -50 dB.
- `ffmpeg -v error` y `ffprobe -v warning`: ambos stderr vacíos.
- SHA-256 del FLV: `7e4f8a8dd099ede24a2bf9cb66da4f185de1febd93b60654de2387c31d00704c`.
  Evidencia en `real_10s_600/loopback_120s_run2/`.

### Bundle y smoke en directorio limpio

- `benchmarks/work/integration/vps-test-bundle.tar.gz`: **4,230,951 bytes**,
  SHA-256 `d9cc91967dd833fdd85602f1b7abea75d5546c7d7d98f1ca15e60eb5a50095cb`.
- Contiene exactamente 11 archivos: tres binarios, cinco archivos del asset,
  AAC, runner y `SHA256SUMS`; sin logs, temporales ni patrón de clave.
- Smoke desde tarball extraído en directorio limpio: `sha256sum -c` OK,
  `LOOPS=2 RAND_SEED=42 PIN_CPU=1 ./run_vps_test.sh local`, rc 0, 480 frames,
  FFmpeg/ffprobe limpios. El sampler registró `h264-stripe`,
  `h264-stripe-dec` y `x264-stripe-enc`.
- En salida FLV local el pipeline informa `pacing=off`; `LOOPS` define la
  duración del contenido. En modo `yt` RTMP el pacing está activo.
- Evidencia en `vps-test-smoke2/` y `vps-test-final-verify/`.

**No se emitió a YouTube en esta tanda.** La Prueba C con este asset queda
pendiente de una autorización explícita posterior.

## Recomendación

- Aceptar `exp/mid-rc-tuning` con perfil `veryfast:10` para `mid` en vivo.
- Aceptar `exp/slim-decoder` con el binario estático musl y el framing final.
- Aceptar `exp/rust-flv-muxer` para FLV local y RTMP sin TLS sobre loopback;
  la Prueba B previa de 120 s contra YouTube también fue satisfactoria.
  RTMPS/TLS y reconexión automática siguen fuera de alcance. La Prueba C con
  `real_10s_600` queda pendiente y no se ejecutó en esta tanda.
- Integrar las tres ramas en `exp/integration-live`; no fusionar a `main` sin
  revisión humana y sin rotar/verificar credenciales de emisión.

## Reproducibilidad y límites

- Binarios release/musl obtenidos únicamente de GitHub Actions. FFmpeg se usó
  para preparar assets y validar decodificación, no para compilar esos binarios.
- Benchmarks locales ejecutados en serie, con `TMPDIR` propio y artefactos CI
  verificados por SHA-256, `file` y `ldd`.
- `route1_report.md`, `route2_report.md` y `route2_asm_report.md` permanecen
  intactos. `hola` no se tocó ni versionó.
