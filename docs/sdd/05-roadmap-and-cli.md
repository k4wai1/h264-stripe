# 05 — Roadmap, CLI y estructura Rust

## 1. Interfaz CLI

Binario y crate: `h264-stripe` (mismo nombre que la documentación; la carpeta del repo debe llamarse `h264-stripe`).

### 1.1 `h264-stripe prepare`

Prepara un asset en disco:

```
h264-stripe prepare \
  --input fixtures/norm_720p_10s.mp4 \
  --asset-dir assets/ejemplo-720p \
  --stripe-y 128 --stripe-h 64 \
  [--fps 24] [--gop 48] \
  [--audio-bitrate 160k] [--audio-sample-rate 44100] [--audio-channels 2] \
  [--level auto|32|40] [--crf 18 | --bitrate ... --maxrate ... --bufsize ...] \
  [--preset medium|faster|veryfast|superfast] \
  [--encoder ffmpeg|x264-patched] [--x264-bin <ruta>] \
  [--deblock boundary|off] \
  [--repeat-sps-pps-every-idr true|false] \
  [--overwrite]
```

- `--stripe-y` / `--stripe-h` definen la franja editable `mid` en píxeles visibles; deben ser múltiplos de 16 (o se rechaza con error claro). `top` = `0..stripe-y`; `bot` = `stripe-y+stripe-h..H`.
- Si `stripe-y == 0`, no se genera `top.h264`; si `mid` llega al fondo (`stripe-y+stripe-h >= H`), no se genera `bot.h264`. En 1080p el padding/crop se gestiona automáticamente.
- `--deblock boundary` (por defecto) codifica con deblocking activo y reescribe cabeceras a `idc=2`; `--deblock off` usa `--no-deblock` en encoder y `idc=1` en cabeceras (modo comparación T3).
- Valida compatibilidad SPS/PPS y escribe `manifest.json`, `*.h264`, `sps_pps.h264`, `audio.aac` y checksums.
- Salida: resumen en consola y `manifest.json`; código 0 si todo es válido.

### 1.2 `h264-stripe splice`

```
h264-stripe splice \
  --asset-dir assets/ejemplo-720p \
  --out out/stream.flv \
  [--mode noop|text|blink] \
  [--region x,y,w,h] [--text '...'] [--text-bg opaque|transparent] [--text-outline] \
  [--encoder ffmpeg|x264-patched] [--x264-bin <ruta>] [--decoder-bin <ruta>] \
  [--mux-engine ffmpeg|rust] [--mux-format flv|mp4|ts] \
  [--mux-audio] [--audio <archivo.aac>] \
  [--mid-preset medium|faster|veryfast|superfast] [--mid-rc-lookahead N] \
  [--chunk-frames N] [--loop N] [--dynamic-text] [--rand-seed <u64>] \
  [--loop-audio] [--telemetry] [--no-pacing] \
  [--no-deblock|--deblock-idc2] [--repeat-sps-pps-every-idr] \
  [--keep-intermediate]
```

- Sin `--mode` (o `--mode noop`): ensambla `top`/`mid`/`bot` tal cual (útil para T2 base A y para streaming estático).
- `--mode text|blink`: decodifica/edita `mid` en `--region` (relativa a `mid`), recodifica solo `mid` y empalma con `top`/`bot` del disco. `--mid-preset` admite `medium|faster|veryfast|superfast`; `--mid-rc-lookahead` fija el lookahead del RC.
- Plantillas de texto: `{chunk}` (1-based global), `{loop}` (1-based), `{time}` (`MM:SS`) y `{rand10}`. `{rand10}` genera exactamente 10 caracteres `A-Z0-9` con un PRNG splitmix64 propio sin dependencias; `--rand-seed <u64>` hace la secuencia reproducible y sin semilla se siembra con reloj+PID. Cada chunk global (incluidos los `--loop`) consume una cadena nueva; `{rand10}` fuerza la expansión por chunk y el modo streaming aunque no se pase `--dynamic-text`. `--chunk-frames` (por defecto 48, múltiplo del GOP) define el chunk global.
- `--mux-engine rust` escribe FLV/RTMP en proceso; con `--audio <archivo.aac>` o `--mux-audio` agrega audio AAC ADTS. `--loop-audio` es opt-in y solo válido con `--mux-engine rust` y audio: al EOF ADTS hace seek al inicio del mismo archivo, valida que la `AudioSpecificConfig` coincida, no reemite `AACPacketType=0` y continúa con `next_audio_frame_idx` y DTS globales monótonos, respetando el límite de duración total del vídeo; por defecto está desactivado. Ejemplo de granularidad a 44.1 kHz: 431 tramas × 1024 / 44100 ≈ 10.0078 s, no una duración obligatoria de todos los assets.
- `--out -`: escribe Annex B por stdout (sin logs en stdout; logs a stderr). La salida FLV local con muxer Rust no aplica pacing; RTMP con muxer Rust sí lo aplica salvo `--no-pacing`. `--telemetry` emite métricas por chunk a stderr.

### 1.3 `h264-stripe inspect`

```
h264-stripe inspect --asset-dir assets/ejemplo-720p [--json]
h264-stripe inspect --input fixtures/norm_1080p_10s.mp4 [--json]
```

- Muestra/valida: resolución lógica y codificada, geometría de MB, crop SPS, perfil/nivel/POC/CABAC/B-frames, franjas y offsets por GOP, hashes, audio, consistencia SPS/PPS y validez de slices.
- `--json` imprime el manifiesto/estructura parseada para scripts.

### 1.4 `h264-stripe bench`

```
h264-stripe bench \
  --fixture fixtures/stress_motion_720p_10s.mp4 \
  --stripe-y 128 --stripe-h 64 \
  [--baseline ffmpeg] [--runs 3] \
  [--report bench-report.json] \
  [--pin-cpu 0]
```

- Ejecuta `prepare` sobre el fixture, mide tiempo/RSS/PSS, ejecuta splice con edición de prueba y compara contra FFmpeg puro con overlay/texto (benchmark justo, ver `03-tests-and-benchmarks.md`).
- Reporta por caso: fps/speed, CPU%, RSS/PSS pico, tiempo de prepare, tamaño de salida y overhead.

`h264-stripe bench-route2` ejecuta la comparación de la Ruta 2 (`--fixture`, `--confirm-fixture`, `--x264-bin`, `--runs`, `--report`, `--work-dir`; ver `06-route2-implementation.md`).

### 1.5 Códigos de salida

- `0`: éxito.
- `1`: error genérico de E/S o de proceso externo.
- `2`: uso/argumentos inválidos.
- `3`: bitstream o SPS/PPS incompatible o no soportado.
- `4`: fallo de validación (manifiesto, checksums, slice reescrita, test interno).

## 2. Estructura de módulos Rust

```
Cargo.toml
src/
├── main.rs                 # entrada CLI (parser mínimo)
├── lib.rs                  # API de librería, reexportaciones
├── manifest.rs             # Manifest, Stripe, GopEntry, Vbv, validación y checksums
├── prepare.rs              # invocación ffmpeg/libx264, codificación de franjas, offsets GOP, SPS/PPS unificado
├── splice.rs               # lectura de manifiesto, ensamblado por GOP/frame, salida Annex B/streaming
├── overlay.rs              # motor de edición sobre mid YUV420p, texto/patrones y {rand10}
├── encoder.rs              # invocación de x264/FFmpeg para preparar y recodificar mid
├── decoder.rs              # decodificación de mid (FFmpeg o decoder persistente)
├── flv.rs                  # muxer FLV/RTMP Rust, audio ADTS y --loop-audio
├── rtmp.rs                 # cliente RTMP y pacing
├── inspect.rs              # inspección de assets y entradas
├── sha256.rs               # SHA-256 propio para checksums
├── font8x16.rs             # glifos bitmap para overlay
├── bench.rs                # benchmarks, métricas /proc (VmHWM, Pss), comparación con FFmpeg
├── bench_route2.rs         # benchmark y validación de la Ruta 2
└── bitstream/
    ├── mod.rs
    ├── annex_b.rs          # separación/escritura de NALs Annex B
    ├── ebsp.rs             # RBSP <-> EBSP con emulation prevention 0x03
    ├── bit.rs              # BitReader/BitWriter MSB-first, alineación
    ├── sps.rs              # parseo/escritura SPS: geometría, crop, POC, perfiles, VUI/HRD
    ├── pps.rs              # parseo/escritura PPS: CABAC, deblocking, init_qp
    └── slice_header.rs     # parseo/reescritura de slice_header y unión con payload CABAC
```

### 2.1 Dependencias

- `Cargo.toml` sin dependencias externas: bitstream H.264, parser CLI, JSON, SHA-256, FLV/RTMP, PRNG splitmix64 y demás lógica están en Rust puro.
- Procesos externos: `ffmpeg`/`ffprobe` y `x264` se invocan mediante `std::process::Command` para codificar/decodificar `mid`, audio y remux. No se enlaza `libx264` ni `libav*` en el binario Rust.
- Objetivo de compilación: `x86_64-unknown-linux-musl` estático; sin dependencias que arrastren `glibc` o librerías C pesadas.

### 2.2 API de librería

```rust
pub fn prepare(opts: &PrepareOptions) -> Result<Manifest>;
pub fn inspect_asset(dir: &Path, json: bool) -> Result<()>;
pub fn inspect_input(input: &Path, json: bool) -> Result<()>;
pub fn splice(opts: &SpliceOptions) -> Result<()>;
```

Sin tipos de `heart-radio` ni de YouTube en la API.

## 3. Roadmap por hitos

El código actual ya cubre los hitos M0–M6 y añade el muxer FLV/RTMP Rust y la prueba VPS (`scripts/run_vps_test.sh`); la tabla conserva el plan original.

| Hito | Contenido | Criterio de salida |
|---|---|---|
| **M0 (Fase 1, completado)** | Fixtures consolidados, `scripts/gen_fixtures.sh`, `LICENSE`, `.gitignore`, docs SDD 01–05 | `ffprobe` y decodificación OK; docs revisadas; sin código Rust |
| **M1** | Núcleo `src/bitstream/`: Annex B, RBSP↔EBSP, Exp-Golomb, SPS/PPS, `slice_header` parse/rewrite, unión CABAC, tests unitarios T5 | `cargo test` verde; round-trip con vectores de emulación y 720p/1080p |
| **M2** | `manifest.rs` + `prepare.rs`: invocación ffmpeg/libx264, tres franjas, SPS/PPS unificado, offsets por GOP, audio AAC, checksums | `h264-stripe prepare` genera asset válido y `inspect` lo valida |
| **M3** | `splice.rs`: salida Annex B base (sin edición), repetición SPS/PPS, remux opcional; validación T1 | Salida decodifica sin errores; 240 frames; keyframes 48; T1 OK |
| **M4** | `overlay.rs` + edición de `mid`: recodificación de `mid` con parámetros uniformes, regiones, texto/patrón, buffer 2 s; T2/T3 | Seam isolation cumple criterio (o se activa Ruta 2); `idc=2` vs `idc=1` documentado |
| **M5** | `bench.rs`: comparación justa con FFmpeg puro, RSS/PSS/CPU/fps/overhead; T4/T5 | Informe de benchmarks en 1 vCPU; decisión final Ruta 1 / Ruta 2 |
| **M6** | Empaquetado estático musl, hardening de errores, documentación de uso, validación en 1 vCPU/128 MB | Binario `x86_64-unknown-linux-musl` reproducible; presupuesto de memoria validado |
| **M7 (opcional)** | Integración como librería/CLI en `heart-radio` | Sin acoplar lógica de YouTube/canciones en `h264-stripe` |

## 4. Notas para compatibilidad futura con `heart-radio`

- `h264-stripe` no conoce YouTube, chat, catálogo musical, `states.json` ni Wuthering Waves. Cualquier integración futura se hace desde `heart-radio`:
  - **Opción A (subproceso):** `heart-radio` invoca `h264-stripe splice` con un `edit.json` dinámico y consume el `.h264`/`.flv` o RTMP.
  - **Opción B (librería):** `heart-radio` enlaza el crate y usa `prepare`/`splice`/`overlay` con sus propios tipos convertidos a `Region` y texto.
- El contrato estable para ambos es el manifiesto en disco + la CLI; no se requiere compartir código ni repositorio.
- El audio y el remux pueden delegarse a `ffmpeg` en ambos casos; la lógica de negocio (qué texto mostrar, cuándo cambiar de canción, qué asset usar) permanece en `heart-radio`.
- Licencia GPL-3.0-or-later permite la integración con proyectos GPL compatibles; si se distribuye un binario combinado con `x264`/`ffmpeg`, revisar cumplimiento de licencias de terceros (FFmpeg invocado como proceso externo no se enlaza).

## 5. Nota sobre el directorio del repositorio

El nombre oficial del crate, binario y documentación es `h264-stripe`. El directorio actual ya es `/home/luis/mis-repos/h264-stripe`; no queda renombrado pendiente.
