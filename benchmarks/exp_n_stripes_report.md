# Experimento N franjas — Paso 4: asset v2 de 9 franjas y smoke de 4 slots

Fecha: 2027-01-01 (UTC)

Rama: `exp/integration-live`, HEAD `af79004` (ya publicado; CI verde).
Artefactos de trabajo bajo `benchmarks/work/integration/n_stripes/` (ignorados por Git).

## 1. Alcance y comandos reales

- Clip de entrada: `benchmarks/work/integration/real_clip/source_720p_30s.mp4`
  (1280x720, 24 fps, `yuv420p`, 30 s, 720 frames, sin pista de audio).
- Asset principal: `prepare` v2 con 9 franjas (4 editables y 5 buffers):
  `--editable 128:32,208:32,288:32,368:32 --total-bitrate-kbps 1800 --deblock idc2`.
- Binario: artefacto CI de `af79004` (`/tmp/opencode/h264-stripe-af79004/h264-stripe`),
  ejecutado con `taskset -c 0`.
- Asset principal `x264-patched` usando los binarios existentes (no recompilados):
  `/home/luis/mis-repos/h264-stripe/bin/x264-stripe-enc`, SHA-256
  `5b7dad2e05877ebca20bc54989a0639a5a544923076a2d29ecf62c81c126df64`.
- `prepare --deblock idc2` es el flag equivalente a `splice --deblock-idc2`:
  ambos fijan `disable_deblocking_filter_idc=2` (deblocking activo dentro de la
  franja y desactivado solo en bordes de slice).

Comando principal (`monitor.json` de `prepare_9_stripes_x264/`):

```sh
taskset -c 0 /tmp/opencode/h264-stripe-af79004/h264-stripe prepare \
  --input benchmarks/work/integration/real_clip/source_720p_30s.mp4 \
  --asset-dir benchmarks/work/integration/n_stripes/prepare_9_stripes_x264/asset \
  --editable 128:32,208:32,288:32,368:32 \
  --total-bitrate-kbps 1800 \
  --deblock idc2 \
  --encoder x264-patched \
  --x264-bin /home/luis/mis-repos/h264-stripe/bin/x264-stripe-enc
```

## 2. CI, artefacto y pruebas

- CI de `af79004`: run `53206368903` verde en Alpine musl. Los tests musl y la
  build `release` se ejecutan solo en CI.
- Artefacto descargado: `/tmp/opencode/h264-stripe-af79004/h264-stripe`,
  1,368,872 bytes, SHA-256
  `e19fd2a83c231d01025712aeaec0332076487ee802b5b6bc301f026ee25989ba`.
  `file`: ELF 64-bit LSB pie, static-pie linked, stripped. `ldd` no muestra
  glibc ni cargador dinámico.
- Pruebas locales: 103 tests de librería y 2 de pipeline OK. El validador Python
  de `skills/h264-stripe-asset/SKILL.md` se ejecutó contra el asset real con
  código de salida 0.

## 3. `prepare` principal con `x264-patched`

- Normalización: no aplica. El vídeo de entrada ya es `yuv420p` a 24 fps; no hay
  audio de entrada y `prepare` genera silencio AAC-LC 44.1 kHz estéreo, cuya
  decodificación con FFmpeg termina limpia (`audio_decode.stderr.log` vacío).
- Wall: **250.0718 s**; ratio **8.3357x** respecto a los 30 s del clip.
- Proyección lineal a 3:30: **1750.502 s** (~29 min 10.5 s).
- Asset: **7,181,335 bytes**, 12 archivos.
- RSS/PSS pico del monitor (20 ms): **76,440 / 69,202 kB**.

| Franja | Rol | `y` | `h` | Teórico (kbps) | Real (kbps) |
|---|---|---:|---:|---:|---:|
| `00_buf_0_128` | buffer | 0 | 128 | 320 | 319.003 |
| `01_edit_128_32` | editable | 128 | 32 | 80 | 79.118 |
| `02_buf_160_48` | buffer | 160 | 48 | 120 | 120.886 |
| `03_edit_208_32` | editable | 208 | 32 | 80 | 79.938 |
| `04_buf_240_48` | buffer | 240 | 48 | 120 | 120.585 |
| `05_edit_288_32` | editable | 288 | 32 | 80 | 81.298 |
| `06_buf_320_48` | buffer | 320 | 48 | 120 | 123.497 |
| `07_edit_368_32` | editable | 368 | 32 | 80 | 81.174 |
| `08_buf_400_320` | buffer | 400 | 320 | 800 | 817.225 |
| **Total** | | | | **1800** | **1822.724** |

El bitrate real se calcula como `bytes * 8 / (720 / 24) / 1000` (duración de 30 s) y
es el resultado medido del archivo de cada franja, no una promesa de CBR exacto.

## 4. Cross-check con FFmpeg por defecto

Se ejecutaron dos `prepare` completos con el mismo clip, reparto y presupuesto.
El cross-check FFmpeg por defecto usó el mismo comando sin `--encoder`/`--x264-bin`
(FFmpeg/libx264 por defecto); el asset principal x264 necesitó su propio `prepare`
porque `splice` rechaza cambiar el encoder respecto al manifest.

| Encoder | Wall (s) | Ratio | Proyección 3:30 (s) | Asset (bytes) | Total real (kbps) | RSS/PSS pico (kB) |
|---|---:|---:|---:|---:|---:|---:|
| `x264-patched` (principal) | 250.0718 | 8.3357x | 1750.502 | 7,181,335 | 1822.724 | 76,440 / 69,202 |
| FFmpeg por defecto (cross-check) | 236.1426 | 7.8714x | 1652.998 | 7,210,619 | 1830.568 | 70,156 / 63,656 |

El cross-check usó el mismo clip, reparto de 9 franjas y presupuesto de
1800 kbps; su normalización tampoco aplica (entrada `yuv420p`/24 fps, sin audio).

## 5. Smoke `splice`: asset x264, 4 slots y mux Rust

- Asset principal x264; 4 slots editables con cajas `160:640`; fuente externa
  `/usr/share/fonts/TTF/DejaVuSans.ttf` (no versionada); outline activo;
  marquee `3000 ms` / `2 px`; `--chunk-frames 48`; `--mid-preset veryfast
  --mid-rc-lookahead 10`; `taskset -c 0`; muxer Rust; `--deblock-idc2`.
- El CLI no tiene límite de duración: se ejecutó una pasada completa de 30 s
  (15 chunks). El análisis detallado se limitó a los primeros 10 s (5 chunks,
  240 frames); no se codificaron solo 10 s.

| Tramo | Chunks | `encode_ms` med / p95 / max | ¿Todos < 2000 ms? |
|---|---:|---:|---|
| Primeros 10 s | 5 | 917.3 / 1031.9 / 1031.9 ms | Sí |
| 30 s completos | 15 | 923.7 / 1031.9 / 1050.2 ms | Sí |

- En todos los chunks: `n_edit=4` y `rss_dec_total` máximo 11.1 MB.
- Monitor (muestreo 20 ms): RSS/PSS pico **44,104 / 40,152 kB**.
- Telemetría del pipeline: RSS de árbol (`rss_tree_sum_mb`) máximo **65.1 MiB**.

La diferencia entre monitor y telemetría no es contradicción: el muestreo cada
20 ms puede perder picos breves de procesos `x264` cortos, mientras que la
telemetría suma el RSS instantáneo de `rust + x264 + dec`. El PSS del monitor no
debe interpretarse como PSS garantizado de `x264`. El pipeline ejecuta `x264` de
forma secuencial según su implementación/código; no se registró una medida de
concurrencia y no se afirma solapamiento entre encoders.

## 6. Aislamiento de buffers y revisión visual

- Tras alinear por **índice de frame** a 24 fps, los cinco buffers
  (`00_buf_0_128`, `02_buf_160_48`, `04_buf_240_48`, `06_buf_320_48`,
  `08_buf_400_320`) dieron `max_abs=0` y `changed_values=0` durante 240 frames.
- Nota metodológica: el H.264 crudo reporta timestamps 48/25; una primera
  comparación por timestamps quedó desalineada y se descartó (evidencia en
  `buffer_isolation_10s_timestamp_misaligned.json`). No fue un defecto del asset.
- Decodificación FFmpeg de los primeros 10 s (`slots` y `noop`): `stderr` de
  0 bytes en ambos casos.
- Se revisó el PNG local `benchmarks/work/integration/n_stripes/smoke_4slots/slot_box_5s.png`
  (ignorado): los 4 textos quedan dentro de sus cajas, con outline legible y
  marquee. Solo se referencia la ruta; no se copia el PNG al repositorio.

## 7. Limitaciones

- `prepare` no reescala: conserva la resolución de entrada.
- La proyección a 3:30 es una estimación lineal de los 30 s medidos, no un
  benchmark de una canción real completa.
- `bench`/`bench-route2` siguen asumiendo el layout clásico de 3 franjas
  (`top`/`mid`/`bot`) con `--stripe-y`/`--stripe-h`; no están generalizados a
  N franjas ni a múltiples slots.
- No se realizó ninguna emisión a YouTube ni se usaron credenciales/secretos.
