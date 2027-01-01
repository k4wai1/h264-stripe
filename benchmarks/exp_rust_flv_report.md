# Exp. muxer FLV local en Rust (compuerta 1A)

Fecha: 2027-01-01
Rama: `exp/rust-flv-muxer`
Base exacta: `081e8f2b2233e05e664489f90efadc0ee0751b44` (`v0.1.0-live-ok`)
Worktree: `/home/luis/mis-repos/h264-stripe-exp/rust-flv-muxer`

## Alcance

Compuerta 1A: muxer FLV v1 local en Rust puro para `h264-stripe splice`, seleccionable
solo con `--mux-engine rust`. El motor por defecto sigue siendo `ffmpeg`, por lo que
la salida `.mp4`/`.flv`/`.ts` existente y `--out -` Annex B no cambian. No incluye
cliente RTMP ni la fase 1B.

## Arquitectura

- `src/flv.rs` (nuevo, exportado en `src/lib.rs`):
  - Cabecera FLV v1 de 13 bytes (firma `FLV`, versión 1, flags audio+vídeo `0x05`
    cuando hay audio, DataOffset 9 y `PreviousTagSize0=0`). Si no se aporta audio,
    el flag es `0x01` (vídeo solo) para no declarar una pista inexistente.
  - Tags FLV con `DataSize` BE24, timestamp inferior 24 bits BE24 +
    `TimestampExtended` de 8 bits (32 bits totales), StreamID 0 y
    `PreviousTagSize = 11 + DataSize` tras cada tag.
  - Vídeo H.264: `AVCDecoderConfigurationRecord` desde SPS/PPS unificados con
    `lengthSizeMinusOne=3` y extensión High (chroma/bit depths), tag de sequence
    header `AVCPacketType=0` una sola vez y access units Annex B convertidas a AVCC
    (longitudes BE de 4 bytes) con `AVCPacketType=1`, `CompositionTime=0` (bf=0).
    Se eliminan SPS/PPS/AUD del payload; las slices de un mismo frame (top/mid/bot)
    se agrupan por firma de slice header. Cualquier SPS/PPS embebido incompatible
    con el unificado produce error antes de escribir el tag (no se genera FLV inválido).
  - Audio AAC: parser ADTS en streaming (`AdtsReader`, cabecera 7 bytes o 9 con CRC),
    `AudioSpecificConfig` real de 2 bytes (object type, sampling frequency index,
    channel configuration) para `SoundFormat=10/AACPacketType=0`, y payload raw AAC
    sin ADTS para `AACPacketType=1`. Rechaza cambios de configuración entre frames,
    `number_of_raw_data_blocks != 0`, PCE (`channel_configuration=0`) e índices de
    frecuencia no soportados.
  - DTS sin coma flotante:
    - Vídeo: `floor(frame_idx * 1000 / fps)`.
    - Audio: acumulador entero exacto `floor(frame_idx * 1024 * 1000 / sample_rate)`.
    - Intercalado por DTS monótono desde exactamente 0 ms; los tags de sequence
      header van a 0 ms y el primer frame de vídeo/audio queda en 0 ms. No hay
      timestamps negativos.
  - Límite FLV: el timestamp real es de 32 bits sin signo (`0xFFFFFFFF ms` ≈ 49.71
    días). El planificador interno usa `u64`; la codificación FLV aplica módulo
    `2^32` de forma explícita (`flv_timestamp_u32`) y los tests cubren `> 2^24 ms`
    (ExtendedTimestamp) y el wrap a `2^32`. Para emisiones normales (< 49 días) no
    hay wrap.
  - El audio se consume secuencialmente desde el archivo indicado y se limita a
    frames cuyo DTS inicial es menor que la duración total de vídeo; no se repite
    automáticamente el audio en `--loop` (para loops usar un AAC de la duración total,
    p. ej. `audio_120s_exact.aac` para 120 s).
- `src/splice.rs`:
  - Nuevo `MuxEngine { Ffmpeg, Rust }` y opciones `--mux-engine ffmpeg|rust`,
    `--audio <archivo.aac>`.
  - Con `--mux-engine rust` se exige salida `.flv` (o `--mux-format flv`), no `--out -`,
    y se usa siempre la ruta de streaming existente; se mantienen `--loop`,
    `--dynamic-text`, `--text-bg transparent`, `--text-outline`, `--telemetry`,
    edición `mid` y chunking. La salida FLV se escribe directamente al archivo.
  - Con `--mux-engine ffmpeg` (default) se preserva la ruta y el comportamiento previos;
    `--audio` también se acepta en la ruta de mux FFmpeg no-streaming.
- Telemetría:
  - Se conserva la línea `[telemetry]` existente (compatible con
    `scripts/validate_live_flv.py`) y se añade `[telemetry-mux]` para Rust con
    `engine=rust`, `mux_mem=in_process`, `rss_self_mb`, `pss_self_mb` (de
    `/proc/<pid>/smaps_rollup`, `na` si no está disponible), `rss_tree_sum_mb`
    (suma de RSS observado de h264-stripe + x264 + decoder, sin deduplicar páginas
    compartidas), `flv_bytes` del chunk y `flv_total_bytes`.
  - No se declara `rss_out_mb=0`: el muxer Rust corre en el mismo proceso que
    `h264-stripe`, por lo que su memoria queda incluida en `rss_rust_mb`/`rss_self_mb`;
    no existe un proceso de salida separado. Limitación documentada: `rss_tree_sum_mb`
    es una suma de RSS (cota superior) y `pss_self_mb` solo mide el proceso Rust, no
    el árbol completo.
- `scripts/validate_rust_flv.py` (nuevo, versionable): validador offline sin FFmpeg
  de cabecera, flags, PreviousTagSize, timestamps 24+8, avcC, AVCC sin SPS/PPS/AUD,
  ASC y DTS exactos de audio; opcionalmente valida DTS de vídeo con `--fps`.

## CLI añadida

```
h264-stripe splice \
  --asset-dir <dir> \
  --out <archivo.flv> \
  --mux-engine rust \
  [--audio <archivo.aac> | --mux-audio] \
  ...
```

- `--mux-engine ffmpeg` es el valor por defecto (no se cambia la base).
- `--audio <archivo.aac>` aporta el ADTS AAC (tiene prioridad sobre `--mux-audio`).
- `--mux-audio` sin `--audio` usa `<asset-dir>/audio.aac`.
- Sin audio, `--mux-engine rust` produce FLV solo vídeo con flags `0x01`.

## CI (workflow común `exp-build`)

Archivo: `.github/workflows/exp-build.yml` (contenido inicial exacto del workflow común).
Comandos locales equivalentes de CI (no ejecutados por el subagente):

```
docker run --rm \
  -e CARGO_BUILD_JOBS=2 \
  -e RUSTFLAGS="-C target-feature=+crt-static" \
  -v "$PWD":/src -w /src \
  rust:alpine sh -eu -c '
    apk add --no-cache build-base musl-dev linux-headers file binutils
    rustup target add x86_64-unknown-linux-musl
    rustc --version
    cargo --version
    cargo test --locked --lib --target x86_64-unknown-linux-musl
    cargo build --locked --release --target x86_64-unknown-linux-musl
    mkdir -p dist
    cp target/x86_64-unknown-linux-musl/release/h264-stripe dist/h264-stripe
    strip --strip-all dist/h264-stripe
    file dist/h264-stripe | tee /tmp/h264-stripe-file.txt
    grep -Eq "statically linked|static-pie linked" /tmp/h264-stripe-file.txt
    if grep -Ei "glibc|ld-linux|libc.so.6" /tmp/h264-stripe-file.txt; then exit 1; fi
    ldd dist/h264-stripe || true
    (cd dist && sha256sum h264-stripe > SHA256SUMS)
  '
```

Descarga y verificación del artifact:

```
gh run list --branch exp/rust-flv-muxer --workflow exp-build
gh run watch <run-id> --exit-status
gh run download <run-id> --dir benchmarks/work/exp_flv/ci-bin --name h264-stripe-musl
(cd benchmarks/work/exp_flv/ci-bin && sha256sum -c SHA256SUMS)
file benchmarks/work/exp_flv/ci-bin/h264-stripe
ldd benchmarks/work/exp_flv/ci-bin/h264-stripe || true
```

## Hashes y artifact

- Base exacta: `081e8f2b2233e05e664489f90efadc0ee0751b44`
- x264 parcheado (sin recompilar; `bin/x264-stripe-enc`):
  `5b7dad2e05877ebca20bc54989a0639a5a544923076a2d29ecf62c81c126df64`
  (coincide con el SHA esperado).
- CI run ID (verde): `53155206735` (`exp-build`, branch `exp/rust-flv-muxer`)
- CI commit: `c733eaac0e8919d47852d3a134bfa409abae6293`
- Artifact `dist/h264-stripe` SHA256:
  `4f8c382ed8ed459562dd83c4b690461230e9439acd03207a3855a15f393774a7`
  (verificado con `sha256sum -c SHA256SUMS`: `h264-stripe: OK`)
- Artifact `dist/h264-stripe` tamaño: `1049384` bytes
- `file` del artifact: `ELF 64-bit LSB pie executable, x86-64, version 1 (SYSV), static-pie linked, BuildID[sha1]=761bf70bb03ceb851e93ee1a11dd5707d88c88ae, stripped`
- `ldd` del artifact: `ldd (0x7f7c1459d000)` (sin librerías dinámicas; `ldd` devuelve esa salida propia para binario estático)
- Artifact descargado en `benchmarks/work/exp_flv/ci-bin/h264-stripe` (no ejecutado).
- Hashes SHA256 de fuentes de esta fase:
  - `src/flv.rs`: `bb2299e5a5e5cc034f847f2ddfb260ba14921fa27ee39ac276540ced47a7c817`
  - `src/splice.rs`: `e8359881a453574358953cc94dd8d7aca77fd4c563460ba22bb7dc11edd1c846`
  - `src/main.rs`: `87f8552d7555194a563a5a0e6fd1c36eceb5f8812c831da230776a9cceaf8386`
  - `src/lib.rs`: `6b124cf19607f3fd784bd8980762bc12792990903b21f70a0e87ebc68f63bf71`
  - `src/encoder.rs`: `914a0133bf41aebaef6512b707b1ff216acbc007190f2277db132ef132fd7173`
  - `scripts/validate_rust_flv.py`: `eb2c8517a7f562b5e8b807ede50a108823e04c09d583514498e086b100a13bcd`
  - `.github/workflows/exp-build.yml`: `44b2425ed35a5b71e1f2789ece2478c825232c0464d7d9a6707995a8b1d3d29d`

## Validación local serializada: PENDIENTE

Pendiente de ejecución por el orquestador (el subagente no ejecutó compilación,
tests, FFmpeg, dry-runs, benchmarks ni emisiones locales).

Comandos sugeridos para completar esta sección de forma serializada:

```
# 1) Tests/compilación ya cubiertos por CI remoto; verificar artifact descargado.
# 2) Preparar/usar asset de 10 s (240 frames, 24 fps, GOP 48) y audio de 120 s si aplica.
# 3) Salida FLV Rust con audio:
target/debug/h264-stripe splice \
  --asset-dir <ASSET> \
  --out benchmarks/work/exp_flv/test.flv \
  --mux-engine rust \
  --audio <AUDIO_AAC> \
  --mode noop
python3 scripts/validate_rust_flv.py benchmarks/work/exp_flv/test.flv --fps 24
ffmpeg -v error -i benchmarks/work/exp_flv/test.flv -f null -
ffprobe -v error -show_streams -show_format benchmarks/work/exp_flv/test.flv
# 4) Repetir con --mode text --text-bg transparent --dynamic-text --loop N --telemetry
#    y audio de duración total; validar stderr de ffmpeg vacío, DTS monótonos,
#    keyframes 0,2,4,... y telemetría [telemetry]/[telemetry-mux].
# 5) Verificar que el default --mux-engine ffmpeg sigue generando salida equivalente
#    a la base y que --out - Annex B sigue funcionando.
# 6) Anotar aquí comandos, resultados, duraciones, RSS/PSS y hashes medidos.
```

Resultados locales: PENDIENTE
