# Experimento slim decoder — H.264 recortado estático musl + integración Rust

Fecha: 2027-01-01 (UTC)

Rama: `exp/slim-decoder` · base `v0.1.0-live-ok` (`081e8f2b2233e05e664489f90efadc0ee0751b44`)
Commits de esta fase:
- `c50d378` — adaptador Rust, wrapper C, workflows y scripts de validación.
- `44fa8411e7bfe506a557b45e60a1763ad3116f13` — corrección de préstamo en el contador de frames por chunk (CI verde final).

No se tocaron `route1_report.md`, `route2_report.md`, `route2_asm_report.md`, `main`, `hola`, tags, PRs, `YT_KEY` ni YouTube. No se recompiló x264.

## Arquitectura

- `src/decoder.rs`: módulo Rust sin `unsafe` (`#![forbid(unsafe_code)]` se mantiene en `lib.rs`) con:
  - resolución de binario `CLI > H264_STRIPE_DEC > bin/h264-stripe-dec (si existe) > ffmpeg`;
  - detección de backend: basename `ffmpeg` conserva el camino legacy; cualquier otro binario usa el protocolo persistente `HSD1`;
  - `VideoFormat` (solo `yuv420p`), validación de geometría par, tamaño de frame y helpers de serialización/parseo del protocolo;
  - `PersistentDecoder`: proceso hijo persistente, handshake `HSD1`, configuración, envío de chunks con streaming de frames en buffer reutilizable, flush entre pistas/loops, cierre `Q` y limpieza `Drop` con kill/wait.
- `tools/h264-stripe-dec.c`: wrapper C auxiliar mínimo sobre `libavcodec`/`libavutil` (decoder H.264 + parser H.264, `thread_count=1`). Empaqueta `AVFrame` `yuv420p` como Y/U/V planares sin padding y escribe cada frame directo a stdout sin buffer de frame completo. Se compila aparte; el binario Rust no enlaza C ni FFmpeg.
- `src/splice.rs` + `src/main.rs`: opción `--decoder-bin <ruta>` en `splice`, integración en `edited_mid` y `streaming_splice`, reutilización de un mismo proceso en chunks/loops de igual geometría/formato y fallback `ffmpeg` intacto por defecto. `prepare`, mux, audio y `bench*` siguen usando FFmpeg CLI como antes.
- Se eligió wrapper C mínimo libavcodec en lugar de FFmpeg CLI recortado porque el CLI no permite un protocolo persistente bidireccional con flush de parser/decoder entre chunks sin reiniciar el proceso, y no expone un framing de frames streaming controlable. El wrapper construye un único binario estático musl con la misma interfaz persistente usada por Rust.

### Interfaz del decodificador (`HSD1`)

Binario: `h264-stripe-dec`, sin argumentos, habla por stdin/stdout (stderr heredado). Enteros little-endian.

- Al arrancar escribe `HSD1` (4 bytes) por stdout.
- Comandos del adaptador:
  - `C` + `u32 width` + `u32 height` + `u8 pix_fmt (0=yuv420p)` + `u8 reserved(0)`: configura/reinicia codec y parser. Respuesta `A`.
  - `D` + `u8 flags` + `u32 len` + `len` bytes Annex B: alimenta un chunk. `flags & 1` (`END_OF_CHUNK`) hace flush del parser al final del chunk para emitir el último access unit completo sin reiniciar referencias del codec. Respuesta: `F`* + `A`.
  - `F`: flush de parser y decoder, emite frames pendientes y reinicia estado de codec/parser conservando la configuración. Se usa entre loops/pistas. Respuesta: `F`* + `A`.
  - `Q`: cierre limpio, exit 0 sin emitir más frames.
- Respuestas:
  - `A`: ack (1 byte).
  - `F` + `u32 width` + `u32 height` + `u8 pix_fmt` + `u8 reserved(0)` + `u32 len` + `len` bytes: frame `yuv420p` empaquetado Y/U/V.
  - `E` + `u32 len` + `len` bytes UTF-8: error fatal; el proceso sale con código 3.
- Flush entre pistas: el adaptador llama `FLUSH` al final de cada loop/pista; si cambia resolución o formato, `configure()` mata/reap el proceso anterior y arranca uno nuevo (no se promete persistencia entre pistas incompatibles). El wrapper además rechaza como error fatal cualquier frame cuya geometría/pix_fmt no coincida con `C`.
- Streaming: cada `F` se lee en un `Vec` reutilizable y se entrega por callback; `splice` copia al buffer de chunk existente y procesa/encodea por chunk, sin acumular frames raw de toda la pista.
- Errores/EOF/cierre: tag desconocido, EOF prematuro, error del hijo, `E` o callback fallido devuelven `Err` y el adaptador mata/reap el proceso; `close()` envía `Q`, cierra stdin y espera exit 0; `Drop` garantiza kill/wait si queda vivo. EOF en stdin del wrapper termina limpiamente sin emitir pendientes (el adaptador debe hacer `FLUSH` antes de `Q`/EOF).
- Limitación: el wrapper solo decodifica Annex B H.264 8-bit 4:2:0 a `yuv420p`; no demuxea contenedores ni audio. Los caminos de contenedor/audio/remux siguen en FFmpeg.

### Precedencia y compatibilidad

- `--decoder-bin <ruta>` (CLI) > `H264_STRIPE_DEC` > `bin/h264-stripe-dec` si existe > `ffmpeg`.
- `--decoder-bin ffmpeg` (o `H264_STRIPE_DEC=ffmpeg`) fuerza el backend legacy.
- El adaptador nunca escribe en `bin/` ni en el symlink local; el artifact CI se descarga a `benchmarks/work/exp_slim/ci-bin/` (ignorado por Git).

## Build CI (solo GitHub Actions)

Workflows:
- `.github/workflows/exp-build.yml`: contenido común obligatorio byte-idéntico; test lib + build release musl estático de `h264-stripe`.
- `.github/workflows/build-slim-decoder.yml`: triggers push a `exp/slim-decoder` y `exp/integration-live` + `workflow_dispatch`; descarga `https://ffmpeg.org/releases/ffmpeg-6.1.6.tar.xz` en el runner ubuntu, compila FFmpeg n6.1.6 dentro de `alpine:3.20` con `docker run` (no actions dentro del contenedor Alpine), `nasm` habilitado (`--enable-x86asm`), flags mínimos:
  `--enable-static --disable-shared --disable-programs --disable-doc --disable-debug --disable-network --disable-autodetect --disable-everything --enable-avcodec --enable-avutil --disable-avdevice --disable-avfilter --disable-avformat --disable-swscale --disable-swresample --enable-decoder=h264 --enable-parser=h264 --enable-x86asm --extra-cflags="-Os -ffunction-sections -fdata-sections" --extra-ldflags="-Wl,--gc-sections"`.
  Enlaza `h264-stripe-dec` con `cc -static` contra las libs estáticas musl, aplica `strip --strip-all`, verifica `file` estático, ausencia de `glibc|ld-linux|libc.so.6`, `ldd`, ausencia de `PT_INTERP` (`readelf -l`), genera `dist/SHA256SUMS` y sube artifact `h264-stripe-dec-musl` (`dist/h264-stripe-dec`, `dist/SHA256SUMS`). No compila x264.
- Verificación CI registrada: `x86 assembler: nasm` (NASM 2.16.03), objetos `X86ASM` de `libavcodec/x86` generados y comprobados con `find`.

### Resultados CI (commit `44fa8411e7bfe506a557b45e60a1763ad3116f13`)

| workflow | run ID | estado | artifact |
|---|---:|---|---|
| `exp-build` | `53155196524` | success | `h264-stripe-musl` |
| `build-slim-decoder` | `53155196521` | success | `h264-stripe-dec-musl` |

Nota: el primer run de `exp-build` (`53155006818`) falló por un error de préstamo Rust en el contador de frames del chunk; se corrigió en `44fa841` y el run `53155196524` quedó verde. El primer run de `build-slim-decoder` (`53155006987`) también quedó verde.

Fuente FFmpeg:
- versión: `n6.1.6` (tarball oficial `ffmpeg-6.1.6.tar.xz`)
- SHA256 del tarball registrado en CI: `d4fcb164028dd3beee5d92c0ac72e46aac6973c75ea12dc14de07bf8f407370a`
- build musl Alpine, NASM 2.16.03, libavcodec/libavutil estáticos, solo decoder+parser H.264, x86asm activado.

Artifacts descargados y verificados en `benchmarks/work/exp_slim/ci-bin/` (ignorado, no versionado):

| artifact | archivo local | bytes | SHA256 | file/ldd |
|---|---|---:|---|---|
| `h264-stripe-dec-musl` | `benchmarks/work/exp_slim/ci-bin/h264-stripe-dec` | 1,631,680 | `98b32e501ed08b2a7c0ac8e49f289dbe91bef8324f5a1eeeecfd064d787dba9f` | ELF 64-bit LSB executable, x86-64, statically linked, stripped; `ldd`: Not a valid dynamic program; sin glibc/PT_INTERP |
| `h264-stripe-musl` | `benchmarks/work/exp_slim/ci-bin/h264-stripe/h264-stripe` | 1,041,192 | `d11a0abe2673a566599da8b3184f08c8f0216859257fbc1025f0c40834a045b6` | ELF 64-bit LSB pie executable, static-pie linked, stripped; sin glibc/PT_INTERP |

`sha256sum -c SHA256SUMS` OK para ambos artifacts. El artifact zip de `h264-stripe-dec-musl` reportado por Actions midió 592,063 bytes; el binario extraído mide 1,631,680 bytes.

Comandos CI usados:
```bash
gh run list --branch exp/slim-decoder
gh run watch 53155196524 --exit-status
gh run watch 53155196521 --exit-status
gh run view 53155196521 --log
gh run download 53155196521 --dir benchmarks/work/exp_slim/ci-bin --name h264-stripe-dec-musl
gh run download 53155196524 --dir benchmarks/work/exp_slim/ci-bin/h264-stripe --name h264-stripe-musl
```

## Tests unitarios ligeros

`src/decoder.rs` incluye tests sin fixtures ni binario externo (se ejecutan en `cargo test --locked --lib` de `exp-build`):
- precedencia CLI > env > default > ffmpeg y detección de backend legacy `ffmpeg`;
- validación de `VideoFormat::yuv420p`, tamaño de frame y rechazo de geometrías impares/inválidas;
- round-trip y bytes exactos de `C`/`D`/`F`/`Q` y cabeceras `F` (frame);
- rechazo de flags/pix_fmt/reserved/geometría inválidos;
- política pura de reinicio por cambio de geometría/formato.

## Scripts y comandos para validación local (orquestador)

Scripts versionados:
- `scripts/slim_decoder_protocol_test.py`: cliente `HSD1` que compara frame a frame contra `ffmpeg -f rawvideo -pix_fmt yuv420p`, reutiliza PID en 720p→720p, reinicia en cambio de geometría (720p↔1080p) y verifica `FLUSH` sin frames extra.
- `scripts/slim_decoder_metrics.py`: `compare` (bit-exacto frame a frame de dos flujos) e `iso` (8 zonas top/bot guard/estricta Y/C, PSNR, `frames_con_diff`, `max_abs_por_gop` y deriva; exige cero exacto).
- `scripts/monitor_proc_tree.py`: muestrea RSS/PSS del árbol `/proc` (pico, mediana, p95, ratio pico/mediana, wall).
- `scripts/parse_splice_telemetry.py`: parsea `[telemetry]` (`encode_ms` min/mediana/p95/máx/primero/último/deriva/rango/salto máximo, RSS por rol) y resumen del monitor.
- `scripts/run_slim_decoder_validation.sh`: orquestación serializada de prepare (si faltan assets), extracción Annex B, bit-exactitud full/mid en los tres fixtures, transiciones/reinicio, splice baseline vs slim, aislamiento 8 zonas, RSS/PSS y `encode_ms`/deriva.

Comando principal (cuando el orquestador haya construido `target/release/h264-stripe`):
```bash
H264_STRIPE_BIN="$PWD/target/release/h264-stripe" \
SLIM_DEC="$PWD/benchmarks/work/exp_slim/ci-bin/h264-stripe-dec" \
X264_BIN="$PWD/bin/x264-stripe-enc" \
FFMPEG=ffmpeg \
TASKSET="taskset -c 0" \
./scripts/run_slim_decoder_validation.sh
```

Comandos individuales equivalentes:
```bash
# Bit-exactitud protocolo + transición 720p->720p + reinicio geometría
python3 scripts/slim_decoder_protocol_test.py \
  --decoder-bin benchmarks/work/exp_slim/ci-bin/h264-stripe-dec \
  --ffmpeg ffmpeg \
  --case "stress_motion_720p:1280:720:benchmarks/work/exp_slim/local/streams/stress_motion_720p_10s.h264" \
  --case "norm_720p:1280:720:benchmarks/work/exp_slim/local/streams/norm_720p_10s.h264" \
  --case "stress_motion_1080p:1920:1080:benchmarks/work/exp_slim/local/streams/stress_motion_1080p_10s.h264"

# Comparación bit-exacta baseline ffmpeg vs slim
python3 scripts/slim_decoder_metrics.py compare --ffmpeg ffmpeg --width 1280 --height 720 \
  --a out/blink_ffmpeg.h264 --b out/blink_slim.h264

# Aislamiento cero 8 zonas + deriva
python3 scripts/slim_decoder_metrics.py iso --ffmpeg ffmpeg --width 1280 --height 720 \
  --stripe-y 128 --stripe-h 64 --expect-frames 240 \
  --noop out/noop_slim.h264 --edited out/blink_slim.h264
```

El script de validación usa `--decoder-bin ffmpeg` explícito para el baseline y `--decoder-bin <artifact>` para slim, de modo que no depende de que exista o no `bin/h264-stripe-dec`. No ejecuta descargas, compilaciones ni benchmarks desde este subagente.

## Validación local serializada: PENDIENTE

No se ejecutaron `cargo build/test`, release, musl, benchmarks ni validaciones locales pesadas en este subagente (solo CI remota y verificación de artifacts). El orquestador debe ejecutar de forma serializada `scripts/run_slim_decoder_validation.sh` y completar aquí:
- bit-exactitud frame a frame vs FFmpeg n6.1.6 en `stress_motion_720p`, `norm_720p`, `stress_motion_1080p` (full y `mid`);
- transiciones 720p→720p (mismo PID) y reinicio por geometría (PID nuevo);
- aislamiento cero en 8 zonas para `blink` y `text`;
- RSS/PSS pico y estable, `encode_ms` y deriva por chunk;
- cualquier incidencia/ajuste de flags o del protocolo.
