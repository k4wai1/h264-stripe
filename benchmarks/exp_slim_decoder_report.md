# Experimento slim decoder — H.264 recortado estático musl + integración Rust

Fecha: 2027-01-01 (UTC)

Rama: `exp/slim-decoder` · base `v0.1.0-live-ok` (`081e8f2b2233e05e664489f90efadc0ee0751b44`)
Commits de esta fase:
- `c50d378` — adaptador Rust, wrapper C, workflows y scripts de validación.
- `44fa8411e7bfe506a557b45e60a1763ad3116f13` — corrección de préstamo en el contador de frames por chunk (CI verde).
- `9e1e22035eee82259259c9d75533901aaba075af` — informe inicial y artifacts finales verificados de `exp-build`/`build-slim-decoder`.
- `bdd30dc467f3b6747c31b818887b7a57bd5e94f9` — assets base 720p de solo lectura, modo `text` aprobado y fase larga 120 s.
- `e696373` — primera corrección de framing por chunks y filtrado de paquetes parser sin VCL; tests de framing.
- `6dc6f88eed450d707662c2dc6ebf5fd484aacc13` — reset del parser H.264 tras el EOF de `flush_parser` en cada `END_OF_CHUNK`, cobertura de trailing final y script de reproducción fixed/legacy independiente.
- `5b3cb4631d58f6c72e53b94935bce7e8ab8afa15` — reporte y metadatos CI finales; commit validado localmente por el orquestador (`local-5b3cb46`).

No se tocaron `route1_report.md`, `route2_report.md`, `route2_asm_report.md`, `main`, `hola`, tags, PRs, `YT_KEY` ni YouTube. No se recompiló x264.

## Arquitectura

- `src/decoder.rs`: módulo Rust sin `unsafe` (`#![forbid(unsafe_code)]` se mantiene en `lib.rs`) con:
  - resolución de binario `CLI > H264_STRIPE_DEC > bin/h264-stripe-dec (si existe) > ffmpeg`;
  - detección de backend: basename `ffmpeg` conserva el camino legacy; cualquier otro binario usa el protocolo persistente `HSD1`;
  - `VideoFormat` (solo `yuv420p`), validación de geometría par, tamaño de frame y helpers de serialización/parseo del protocolo;
  - `PersistentDecoder`: proceso hijo persistente, handshake `HSD1`, configuración, envío de chunks con streaming de frames en buffer reutilizable, flush de fin de pista, cierre `Q` y limpieza `Drop` con kill/wait.
- `tools/h264-stripe-dec.c`: wrapper C auxiliar mínimo sobre `libavcodec`/`libavutil` (decoder H.264 + parser H.264, `thread_count=1`). Empaqueta `AVFrame` `yuv420p` como Y/U/V planares sin padding y escribe cada frame directo a stdout sin buffer de frame completo. Se compila aparte; el binario Rust no enlaza C ni FFmpeg.
- `src/splice.rs` + `src/main.rs`: opción `--decoder-bin <ruta>` en `splice`, integración en `edited_mid` y `streaming_splice`, reutilización de un mismo proceso en chunks/loops de igual geometría/formato y fallback `ffmpeg` intacto por defecto. `prepare`, mux, audio y `bench*` siguen usando FFmpeg CLI como antes.
- Se eligió wrapper C mínimo libavcodec en lugar de FFmpeg CLI recortado porque el CLI no permite un protocolo persistente bidireccional con flush de parser/decoder entre chunks sin reiniciar el proceso, y no expone un framing de frames streaming controlable. El wrapper construye un único binario estático musl con la misma interfaz persistente usada por Rust.

### Interfaz del decodificador (`HSD1`)

Binario: `h264-stripe-dec`, sin argumentos, habla por stdin/stdout (stderr heredado). Enteros little-endian.

- Al arrancar escribe `HSD1` (4 bytes) por stdout.
- Comandos del adaptador:
  - `C` + `u32 width` + `u32 height` + `u8 pix_fmt (0=yuv420p)` + `u8 reserved(0)`: configura/reinicia codec y parser. Respuesta `A`.
  - `D` + `u8 flags` + `u32 len` + `len` bytes Annex B: alimenta un chunk. `flags & 1` (`END_OF_CHUNK`) hace flush del parser al final del chunk para emitir el último access unit completo y cierra/reinicia solo el parser (no el `AVCodecContext`) porque `av_parser_parse2(NULL,0)` deja el parser en EOF. Respuesta: `F`* + `A`.
  - `F`: flush de parser y decoder, emite frames pendientes y reinicia estado de codec/parser conservando la configuración. Se usa al final de la pista (no entre chunks ni loops). Respuesta: `F`* + `A`.
  - `Q`: cierre limpio, exit 0 sin emitir más frames.
- Respuestas:
  - `A`: ack (1 byte).
  - `F` + `u32 width` + `u32 height` + `u8 pix_fmt` + `u8 reserved(0)` + `u32 len` + `len` bytes: frame `yuv420p` empaquetado Y/U/V.
  - `E` + `u32 len` + `len` bytes UTF-8: error fatal; el proceso sale con código 3.
- Flush entre pistas: el adaptador llama `FLUSH` una sola vez al final de la pista completa (no entre chunks ni entre loops; `rewind_loop` reutiliza el estado del códec y cada loop empieza en IDR con SPS/PPS); si cambia resolución o formato, `configure()` mata/reap el proceso anterior y arranca uno nuevo (no se promete persistencia entre pistas incompatibles). El wrapper además rechaza como error fatal cualquier frame cuya geometría/pix_fmt no coincida con `C`.
- Streaming: cada `F` se lee en un `Vec` reutilizable y se entrega por callback; `splice` copia al buffer de chunk existente y procesa/encodea por chunk, sin acumular frames raw de toda la pista.
- Errores/EOF/cierre: tag desconocido, EOF prematuro, error del hijo, `E` o callback fallido devuelven `Err` y el adaptador mata/reap el proceso; `close()` envía `Q`, cierra stdin y espera exit 0; `Drop` garantiza kill/wait si queda vivo. EOF en stdin del wrapper termina limpiamente sin emitir pendientes (el adaptador debe hacer `FLUSH` antes de `Q`/EOF).
- Limitación: el wrapper solo decodifica Annex B H.264 8-bit 4:2:0 a `yuv420p`; no demuxea contenedores ni audio. Los caminos de contenedor/audio/remux siguen en FFmpeg.

### Precedencia y compatibilidad

- `--decoder-bin <ruta>` (CLI) > `H264_STRIPE_DEC` > `bin/h264-stripe-dec` si existe > `ffmpeg`.
- `--decoder-bin ffmpeg` (o `H264_STRIPE_DEC=ffmpeg`) fuerza el backend legacy.
- El adaptador nunca escribe en `bin/` ni en el symlink local; el artifact CI se descarga a `benchmarks/work/exp_slim/ci-bin/` (ignorado por Git).

## Bug real de framing por chunks (detectado en validación local sobre `bdd30dc`)

Evidencia local (run `local-bdd30dc`, `reports/stress_motion_720p_blink_slim/stderr.log`): el protocolo con pista completa (`mid.h264` entero en un DATA) daba `ALL_BIT_EXACT`, pero al dividir `mid.h264` en chunks de 48 frames el primer `blink` slim fallaba antes del primer encode con:
`[h264] missing picture in access unit with size 35` / `[h264] no frame!` / `avcodec_send_packet: Invalid data found when processing input`.

Causa raíz confirmada sobre `benchmarks/work/yt_lite/asset/mid.h264`:
- Entre la VCL del frame 47 y la VCL del frame 48 hay exactamente 35 bytes: SPS (26 bytes, tipo 7) + PPS (9 bytes, tipo 8) del IDR 48.
- El framing antiguo de `PersistentMidChunks::read_chunk` cortaba el chunk 0 en `frames[48].offset` (inicio de la VCL 48), dejando esos SPS/PPS colgando al final del chunk 0; los chunks siguientes repetían `data[..header_len]` + span de 48 frames, dejando igualmente el SPS/PPS del siguiente IDR al final.
- Al hacer `DATA_FLAG_END_OF_CHUNK`, `flush_parser()` entregaba al wrapper ese access unit de 35 bytes sin ninguna NAL VCL; `feed_packet()` lo pasaba a `avcodec_send_packet`, que lo rechaza con `AVERROR_INVALIDDATA` ("missing picture in access unit").
- Además `read_chunk` hacía `dec.flush()` por chunk si faltaban frames, lo que reiniciaba el códec y contradecía la persistencia.

Correcciones en `e696373`:
- `src/splice.rs`: `mid_chunk_byte_range` parte el stream en fronteras de VCL: el chunk 0 empieza en 0; cada chunk siguiente empieza al terminar la última VCL del anterior (incluyendo el prefijo SPS/PPS/AUD/SEI del siguiente IDR) y termina al terminar su última VCL. La concatenación de chunks `fixed` reproduce exactamente `mid.h264`; no quedan prefijos no-VCL colgando al final.
- `src/splice.rs`: eliminado el `dec.flush()` por chunk; `read_chunk` exige exactamente `count` frames y falla si faltan/sobran (stream bf=0). Los loops no hacen FLUSH: `rewind_loop()` solo reinicia el índice de frames manteniendo el estado del códec; `finish_track()` hace un único FLUSH al final de la pista (verifica 0 frames extra) y `close()` cierra con `Q`.
- `tools/h264-stripe-dec.c` + `tools/h264_stripe_dec_framing.h`: `packet_has_vcl()` detecta NALs VCL (tipos 1..5); `feed_packet()` filtra paquetes del parser sin VCL (solo SPS/PPS/AUD/SEI, típicos de un flush en frontera de chunk) antes de `avcodec_send_packet`; los paquetes con VCL siguen enviándose y cualquier error de avcodec se propaga sin ignorarse. `decode_bytes()` añade guarda de no-progreso del parser.
- Tests: 3 tests unitarios Rust de `mid_chunk_byte_range` (partición en VCL, 240 frames/48, rechazo de rangos inválidos) ejecutados en `exp-build`; test C `tools/test_h264_stripe_dec_framing.c` ejecutado en `build-slim-decoder`; `scripts/slim_decoder_protocol_test.py` acepta `--chunked-case ...:fixed|legacy` y `scripts/repro_slim_decoder_chunk_bug.sh` reproduce ambos framings por chunks contra FFmpeg con el mismo PID. La validación completa ejecuta los casos chunked `legacy` y `fixed`.

### Segundo fallo real: parser H.264 en EOF tras flush por chunk (repro `eb4131d`)

Evidencia del orquestador: con el artifact de `eb4131d`, la reproducción exacta
`python3 scripts/slim_decoder_protocol_test.py --decoder-bin benchmarks/work/exp_slim/ci-bin/h264-stripe-dec --ffmpeg ffmpeg --chunked-case stress_motion_720p_mid_chunked_fixed:/home/luis/mis-repos/h264-stripe/benchmarks/work/yt_lite/asset:48:fixed`
falló con `FAIL: decoder error: av_parser_parse2 no consumió entrada (98181 bytes restantes)` y cierre `rc=3` (log `benchmarks/work/exp_slim/repro-fixed-eb4131d/fixed.log`). `98181` es el tamaño exacto del chunk 1 (`frames[48..96)`), no un corte inválido de `FrameIdx`: el framing `fixed` concatena exactamente `mid.h264` (332,700 bytes) y el chunk 1 empieza con SPS/PPS+IDR 48.

Causa raíz: la API de FFmpeg documenta que `av_parser_parse2(NULL, 0)` señaliza EOF al parser y que, tras EOF, solo se permiten llamadas con `buf_size=0`; para parsear datos nuevos hay que cerrar el parser y crear uno nuevo. `flush_parser()` se llamaba en cada `END_OF_CHUNK` y dejaba el `AVCodecParserContext` en EOF; al llegar el chunk 1, el parser devolvía `used=0/out_size=0`, y la guarda de `decode_bytes` detenía correctamente el bucle en vez de girar indefinidamente. No era un límite de `FrameIdx` ni un descarte de cabeceras: el filtro `packet_has_vcl` solo descarta paquetes sin ninguna NAL VCL; un paquete SPS/PPS+primer slice contiene VCL y se conserva (verificado en `tools/test_h264_stripe_dec_framing.c`).

Correcciones en `6dc6f88`:
- `tools/h264-stripe-dec.c`: `flush_parser()` hace flush con `NULL,0` y a continuación `reset_parser()` (cierra y crea un `AVCodecParserContext` nuevo) conservando el `AVCodecContext`/referencias del decoder; el siguiente chunk puede alimentarse sin EOF. Se mantiene la guarda `used==0 && out_size==0` (con diagnóstico de parser en EOF sin reset) y el filtro de paquetes sin VCL antes de `avcodec_send_packet`.
- `src/splice.rs`: `mid_chunk_byte_range` incluye en el último chunk cualquier byte trailing tras la última VCL (cobertura total de bytes); tests actualizados para SPS/PPS iniciales, prefijo del IDR siguiente, trailing final y concatenación 240 frames/48.
- `scripts/slim_decoder_protocol_test.py`: el chunk `fixed` final incluye `len(data)` para cubrir trailing.
- `scripts/repro_slim_decoder_chunk_bug.sh`: ejecuta `fixed` primero y siempre de forma independiente (resultado vinculante); ejecuta `legacy` después y reporta su resultado por separado; el exit code depende solo de `fixed`.

Estado histórico: `fixed` se repitió localmente por el orquestador en `local-5b3cb46` con el artifact de `5b3cb46`/`6dc6f88` (`h264-stripe-dec` SHA256 `7d63fbc26b43924509f03a68241796a64bbac4444b7900ddb3d2dabdfdbdb3f4`): 240 frames, 5 chunks de 48, mismo PID, bit-exacto y `ALL_BIT_EXACT`. Ver `Validación local serializada: COMPLETADA`.

## Build CI (solo GitHub Actions)

Workflows:
- `.github/workflows/exp-build.yml`: contenido común obligatorio byte-idéntico; test lib + build release musl estático de `h264-stripe`.
- `.github/workflows/build-slim-decoder.yml`: triggers push a `exp/slim-decoder` y `exp/integration-live` + `workflow_dispatch`; descarga `https://ffmpeg.org/releases/ffmpeg-6.1.6.tar.xz` en el runner ubuntu, compila FFmpeg n6.1.6 dentro de `alpine:3.20` con `docker run` (no actions dentro del contenedor Alpine), `nasm` habilitado (`--enable-x86asm`), flags mínimos:
  `--enable-static --disable-shared --disable-programs --disable-doc --disable-debug --disable-network --disable-autodetect --disable-everything --enable-avcodec --enable-avutil --disable-avdevice --disable-avfilter --disable-avformat --disable-swscale --disable-swresample --enable-decoder=h264 --enable-parser=h264 --enable-x86asm --extra-cflags="-Os -ffunction-sections -fdata-sections" --extra-ldflags="-Wl,--gc-sections"`.
  Enlaza `h264-stripe-dec` con `cc -static` contra las libs estáticas musl, aplica `strip --strip-all`, verifica `file` estático, ausencia de `glibc|ld-linux|libc.so.6`, `ldd`, ausencia de `PT_INTERP` (`readelf -l`), genera `dist/SHA256SUMS` y sube artifact `h264-stripe-dec-musl` (`dist/h264-stripe-dec`, `dist/SHA256SUMS`). No compila x264.
- Verificación CI registrada: `x86 assembler: nasm` (NASM 2.16.03), objetos `X86ASM` de `libavcodec/x86` generados y comprobados con `find`.

### Resultados CI (commits `bdd30dc`, `e696373`, `6dc6f88` y `5b3cb46`)

| commit | workflow | run ID | estado | artifact |
|---|---|---:|---|---|
| `bdd30dc467f3b6747c31b818887b7a57bd5e94f9` | `exp-build` | `53156463502` | success | `h264-stripe-musl` |
| `bdd30dc467f3b6747c31b818887b7a57bd5e94f9` | `build-slim-decoder` | `53156463434` | success | `h264-stripe-dec-musl` |
| `e696373` | `exp-build` | `53157724540` | success | `h264-stripe-musl` |
| `e696373` | `build-slim-decoder` | `53157724583` | success | `h264-stripe-dec-musl` |
| `6dc6f88eed450d707662c2dc6ebf5fd484aacc13` | `exp-build` | `53159310249` | success | `h264-stripe-musl` |
| `6dc6f88eed450d707662c2dc6ebf5fd484aacc13` | `build-slim-decoder` | `53159310252` | success | `h264-stripe-dec-musl` |
| `5b3cb4631d58f6c72e53b94935bce7e8ab8afa15` | `exp-build` | `53159622250` | success | `h264-stripe-musl` |
| `5b3cb4631d58f6c72e53b94935bce7e8ab8afa15` | `build-slim-decoder` | `53159622310` | success | `h264-stripe-dec-musl` |

Runs anteriores: `9e1e220` → `53155570670`/`53155570663`; `44fa841` → `53155196524`/`53155196521`. Los artifacts de `bdd30dc` mantenían `h264-stripe-dec` `98b32e50…` y `h264-stripe` `d11a0abe…`; `e696373` produjo `fc6f5cff…`/`8626b008…`; `6dc6f88` y `5b3cb46` producen los finales (mismos hashes):

| artifact | archivo local | bytes | SHA256 | file/ldd |
|---|---|---:|---|---|
| `h264-stripe-dec-musl` | `benchmarks/work/exp_slim/ci-bin/h264-stripe-dec` | 1,631,680 | `7d63fbc26b43924509f03a68241796a64bbac4444b7900ddb3d2dabdfdbdb3f4` | ELF 64-bit LSB executable, x86-64, statically linked, stripped; `ldd`: Not a valid dynamic program; sin glibc/PT_INTERP |
| `h264-stripe-musl` | `benchmarks/work/exp_slim/ci-bin/h264-stripe/h264-stripe` | 1,041,192 | `a63ac4848fc9c3e91e731ca4f39b535b8d5703280f9e120b477f35e89c55b325` | ELF 64-bit LSB pie executable, static-pie linked, stripped; sin glibc/PT_INTERP |

Descargados de los runs finales `53159310249`/`53159310252` (`6dc6f88`) y re-verificados en los runs `53159622250`/`53159622310` (`5b3cb46`, head de la validación local): mismos SHA256, `sha256sum -c`, `file` y `ldd` OK. Zip `h264-stripe-dec-musl`: 592,297 bytes; `h264-stripe-musl`: 517,929 bytes. En CI de `6dc6f88`/`5b3cb46`: `exp-build` 40 tests lib OK (incluidos los 3 `mid_chunk_*` actualizados con trailing final); `build-slim-decoder` `test_h264_stripe_dec_framing: OK` y objetos `X86ASM` con NASM 2.16.03.

Fuente FFmpeg:
- versión: `n6.1.6` (tarball oficial `ffmpeg-6.1.6.tar.xz`)
- SHA256 del tarball registrado en CI: `d4fcb164028dd3beee5d92c0ac72e46aac6973c75ea12dc14de07bf8f407370a`
- build musl Alpine, NASM 2.16.03, libavcodec/libavutil estáticos, solo decoder+parser H.264, x86asm activado.

Comandos CI usados:
```bash
gh run list --branch exp/slim-decoder
gh run watch 53159310249 --exit-status
gh run watch 53159310252 --exit-status
gh run watch 53159622250 --exit-status
gh run watch 53159622310 --exit-status
gh run view 53159622310 --log
gh run download 53159622310 --dir benchmarks/work/exp_slim/ci-bin --name h264-stripe-dec-musl
gh run download 53159622250 --dir benchmarks/work/exp_slim/ci-bin/h264-stripe --name h264-stripe-musl
```

## Tests unitarios ligeros

`src/decoder.rs` incluye tests sin fixtures ni binario externo (se ejecutan en `cargo test --locked --lib` de `exp-build`):
- precedencia CLI > env > default > ffmpeg y detección de backend legacy `ffmpeg`;
- validación de `VideoFormat::yuv420p`, tamaño de frame y rechazo de geometrías impares/inválidas;
- round-trip y bytes exactos de `C`/`D`/`F`/`Q` y cabeceras `F` (frame);
- rechazo de flags/pix_fmt/reserved/geometría inválidos;
- política pura de reinicio por cambio de geometría/formato.
- `src/splice.rs`: `mid_chunk_byte_range` (partición por VCL, SPS/PPS iniciales en chunk 0, prefijos no-VCL del IDR siguiente en el chunk siguiente, trailing final en el último chunk, 240 frames/48, rangos inválidos).
- `tools/test_h264_stripe_dec_framing.c` (CI `build-slim-decoder`): `packet_has_vcl` acepta SPS/PPS+IDR (cabeceras conservadas con el primer VCL), slice 3 bytes y prefijo+slice; rechaza SPS/PPS-only, AUD/SEI-only, vacío y basura.

## Scripts y comandos para validación local (orquestador)

Scripts versionados:
- `scripts/slim_decoder_protocol_test.py`: cliente `HSD1` que compara frame a frame contra `ffmpeg -f rawvideo -pix_fmt yuv420p`, reutiliza PID en 720p→720p, reinicia en cambio de geometría (720p↔1080p), verifica `FLUSH` sin frames extra y soporta `--chunked-case NAME:ASSET_DIR:CHUNK_FRAMES[:fixed|legacy]` dividiendo `mid.h264` según `manifest.json` con `DATA_FLAG_END_OF_CHUNK` en cada chunk y mismo PID. `legacy` reproduce el framing antiguo (SPS/PPS colgantes); `fixed` reproduce el nuevo `read_chunk`.
- `scripts/repro_slim_decoder_chunk_bug.sh`: reproducción local versionable del bug de framing por chunks sobre el asset base 720p de solo lectura; ejecuta `fixed` primero y siempre de forma independiente (resultado vinculante) y `legacy` después reportándolo por separado, sin builds ni benchmarks.
- `scripts/slim_decoder_metrics.py`: `compare` (bit-exacto frame a frame de dos flujos), `iso` (8 zonas top/bot guard/estricta Y/C, PSNR, `frames_con_diff`, `max_abs_por_gop` y deriva; exige cero exacto) y `stream-check` (decode limpio con `ffmpeg -v error -f null -`, conteo de frames/keyframes con `ffprobe` y verificación de intervalo exacto de keyframes, p.ej. 2880 frames / 60 keyframes / 48 frames = 2 s).
- `scripts/monitor_proc_tree.py`: muestrea RSS/PSS del árbol `/proc` (pico, mediana, p95, ratio pico/mediana, wall).
- `scripts/parse_splice_telemetry.py`: parsea `[telemetry]` (`encode_ms` min/mediana/p95/máx/primero/último/deriva/rango/salto máximo, RSS por rol), `--chunks-per-loop`/`--expect-chunks` para deriva entre loops y resumen del monitor.
- `scripts/run_slim_decoder_validation.sh`: orquestación serializada de dos fases (por defecto AMBAS):
  - fase corta: extracción Annex B, bit-exactitud full/mid en los tres fixtures, transiciones/reinicio, splice baseline `--decoder-bin ffmpeg` vs slim con el mismo asset/noop, `blink` adicional y `text` aprobado (`--text-bg transparent --dynamic-text --deblock-idc2 --region 0,16,480,32 --text 'EN VIVO · #{chunk} · {time}'`), aislamiento 8 zonas, RSS/PSS y `encode_ms`/deriva;
  - fase larga: 120 s (`--loop 12`) sobre el asset base 720p de solo lectura, baseline vs slim con el mismo texto transparente/dinámico, comparación bit-exacta de archivo o píxeles frame a frame, `stream-check` de 2880 frames / 60 keyframes / intervalos 2 s / decode limpio, RSS/PSS pico/estable y `encode_ms` mediana/p95/máx con deriva entre loops.
  - assets: `stress_motion_720p` usa por defecto `ROOT/benchmarks/work/yt_lite/asset` (solo lectura, 980 kbps, deblock idc2) sin recrearlo; `norm_720p` y `stress_motion_1080p` usan `ASSET_DIR_NORM`/`ASSET_DIR_1080` (o `$WORK_DIR/assets/...`) y `PREPARE_BIN` si hay que prepararlos con `--bitrate 980 --deblock boundary`; se registran SHA256 del manifiesto y de las franjas, y nunca se escribe a través de symlinks.
  - variables de acotado para depuración: `RUN_SHORT=0/1`, `RUN_LONG=0/1`, `SHORT_FIXTURES=...`, `SHORT_MODES=...`, `LONG_LOOPS=12`; los valores por defecto ejecutan fase corta y larga completas.

Comando principal (cuando el orquestador haya construido `target/release/h264-stripe`; ejecuta fase corta y larga por defecto):
```bash
H264_STRIPE_BIN="$PWD/target/release/h264-stripe" \
PREPARE_BIN="$PWD/target/release/h264-stripe" \
SLIM_DEC="$PWD/benchmarks/work/exp_slim/ci-bin/h264-stripe-dec" \
X264_BIN="$PWD/bin/x264-stripe-enc" \
FFMPEG=ffmpeg FFPROBE=ffprobe \
TASKSET="taskset -c 0" \
./scripts/run_slim_decoder_validation.sh
```

Ejemplos de acotado para depuración (no son el comando principal):
```bash
RUN_SHORT=1 RUN_LONG=0 SHORT_FIXTURES=stress_motion_720p SHORT_MODES=text \
  ./scripts/run_slim_decoder_validation.sh
RUN_SHORT=0 RUN_LONG=1 LONG_LOOPS=2 ./scripts/run_slim_decoder_validation.sh
```

Comandos individuales equivalentes:
```bash
# Reproducción del bug de framing por chunks (legacy + fixed, mismo PID)
SLIM_DEC="$PWD/benchmarks/work/exp_slim/ci-bin/h264-stripe-dec" \
FFMPEG=ffmpeg \
./scripts/repro_slim_decoder_chunk_bug.sh

# Bit-exactitud protocolo + transición 720p->720p + reinicio geometría + chunked
python3 scripts/slim_decoder_protocol_test.py \
  --decoder-bin benchmarks/work/exp_slim/ci-bin/h264-stripe-dec \
  --ffmpeg ffmpeg \
  --case "stress_motion_720p:1280:720:benchmarks/work/exp_slim/local/streams/stress_motion_720p.h264" \
  --chunked-case "stress_motion_720p_mid_fixed:benchmarks/work/yt_lite/asset:48:fixed" \
  --chunked-case "stress_motion_720p_mid_legacy:benchmarks/work/yt_lite/asset:48:legacy"

# Comparación bit-exacta baseline ffmpeg vs slim
python3 scripts/slim_decoder_metrics.py compare --ffmpeg ffmpeg --width 1280 --height 720 \
  --a out/blink_ffmpeg.h264 --b out/blink_slim.h264

# Aislamiento cero 8 zonas + deriva
python3 scripts/slim_decoder_metrics.py iso --ffmpeg ffmpeg --width 1280 --height 720 \
  --stripe-y 128 --stripe-h 64 --expect-frames 240 \
  --noop out/noop_slim.h264 --edited out/blink_slim.h264
```

El script de validación usa `--decoder-bin ffmpeg` explícito para el baseline y `--decoder-bin <artifact>` para slim, de modo que no depende de que exista o no `bin/h264-stripe-dec`. No ejecuta descargas, compilaciones ni benchmarks desde este subagente.

## Validación local serializada: COMPLETADA

Evidencia real registrada por el orquestador en `benchmarks/work/exp_slim/local-5b3cb46/run.log` y `benchmarks/work/exp_slim/local-5b3cb46/reports/` (ignorados por Git), sobre el commit `5b3cb4631d58f6c72e53b94935bce7e8ab8afa15` y los artifacts finales de CI `exp-build` `53159622250` / `build-slim-decoder` `53159622310`:
- `h264-stripe` (Rust) SHA256 `a63ac4848fc9c3e91e731ca4f39b535b8d5703280f9e120b477f35e89c55b325`.
- `h264-stripe-dec` (wrapper C musl estático) SHA256 `7d63fbc26b43924509f03a68241796a64bbac4444b7900ddb3d2dabdfdbdb3f4`.
- Entorno: FFmpeg/ffprobe 6.1.6, x264 parcheado SHA256 `5b7dad2e05877ebca20bc54989a0639a5a544923076a2d29ecf62c81c126df64`, nproc=2.

Los dos fallos previos y sus fixes (`bdd30dc` → `e696373`; `eb4131d` → `6dc6f88`) se mantienen documentados arriba; la validación final sobre `5b3cb46` pasó todas las pruebas.

### Protocolo HSD1, reproducción y transiciones
- `fixed` independiente (240 frames, 5 chunks de 48, mismo PID, `ALL_BIT_EXACT`): SHA256 de frames `fae4fdb973958e9e648b133df7ef995d52bf11317959744b8c13750725e8c231`.
- `legacy` también decodifica sin error con el wrapper final gracias al filtrado de paquetes sin VCL (SHA256 de frames `fae4fdb9…`, mismo PID), pero `fixed` sigue siendo el framing de integración y el vinculante.
- Full y `mid` de `stress_motion_720p`, `norm_720p` y `stress_motion_1080p`: 240 frames bit-exactos vs FFmpeg en todos los casos; transición 720p→720p reutiliza PID y los cambios de geometría 720p↔1080p reinician PID correctamente; `ALL_BIT_EXACT`.
- Chunked `fixed` en `norm_720p` y `stress_motion_1080p`: 240 frames, 5 chunks de 48, mismo PID dentro de cada pista, bit-exactos.

### Splice corto y aislamiento
- Baseline `--decoder-bin ffmpeg` vs slim `--decoder-bin <artifact>`: `BIT_EXACT_FILE` en `noop`, `blink` y `text` para los tres fixtures (`stress_motion_720p`, `norm_720p`, `stress_motion_1080p`).
- Modo `text` real: `--text-bg transparent --dynamic-text --deblock-idc2 --region 0,16,480,32 --text 'EN VIVO · #{chunk} · {time}'`, misma plantilla en baseline y slim.
- Aislamiento en 8 zonas (`top/bot` × `guard/strict` × `Y/C`) para `blink` y `text` en los tres fixtures: `max_abs=0`, `frames_con_diff=0`, `nonzero=0`, `PSNR=inf`, `ALL_ZERO_8_ZONES`.

### Fase larga 120 s (`--loop 12`) sobre asset base 720p
- Baseline FFmpeg y slim: archivos de salida idénticos `BIT_EXACT_FILE` (SHA256 `4060b318225464a4574daeccb07e7cd865a128d89cfb98dbb2d48fece9d9d633` ambos).
- `stream-check`: 2880 frames, 60 keyframes, primer keyframe en frame 0, intervalo observado 48 frames = 2.0 s, decode limpio con `ffmpeg -v error -f null -` y `ffprobe` sin errores (`decode_ok=True`, `probe_ok=True`, `STREAM_OK`).

| métrica (fase larga, 60 chunks / 12 loops) | Baseline FFmpeg | Slim | Delta slim vs baseline |
|---|---:|---:|---:|
| wall (s) | 29.222 | 26.245 | -2.977 s |
| encode_ms min / mediana / p95 / max | 374.10 / 505.10 / 595.30 / 625.40 | 366.90 / 412.25 / 531.30 / 568.30 | mediana -92.85 ms |
| RSS pico monitor (kB) | 62,540 (~61.07 MiB / 64.04 MB) | 19,052 (~18.61 MiB / 19.51 MB) | -43,488 kB (~-42.47 MiB / -44.53 MB, -69.5%) |
| RSS mediana monitor (kB) | 62,136 (~60.68 MiB / 63.63 MB) | 18,940 (~18.50 MiB / 19.39 MB) | — |
| PSS pico monitor (kB) | 59,204 (~57.82 MiB / 60.62 MB) | 18,429 (~18.00 MiB / 18.87 MB) | — |
| PSS mediana monitor (kB) | 58,787 (~57.41 MiB / 60.20 MB) | 18,334 (~17.90 MiB / 18.77 MB) | — |
| media encode_ms por loop, primer → último (deriva) | 486.12 → 478.18 (-7.94 ms) | 442.48 → 432.10 (-10.38 ms) | — |
| rango / máx salto entre medias de loop (ms) | 20.74 / 18.42 | 20.02 / 20.02 | — |

Nota de unidades: el monitor reporta `kB` de `/proc` (KiB, 1024 bytes); se muestran ambos, MiB (1024²) y MB decimales (10⁶), para evitar la confusión habitual.

### Recomendación y límites
- **Recomendación: ACEPTAR slim para integración, sujeto a prueba combinada.**
- Limitaciones vigentes: `HSD1` solo decodifica Annex B H.264 8-bit 4:2:0 (`yuv420p`); no demuxea contenedores ni audio (esos caminos siguen en FFmpeg CLI). La persistencia es solo para chunks/loops de igual geometría/formato; un cambio de geometría/formato reinicia el proceso de forma controlada y no se promete persistencia entre pistas incompatibles.
- Emisión RTMP/YouTube no evaluada ni declarada en esta validación.
