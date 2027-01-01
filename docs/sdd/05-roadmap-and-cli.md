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
  --out out/stream.h264 \
  [--edit edit.json] \
  [--region x=0,y=0,w=320,h=48 --text '...' | --overlay-file overlay.json] \
  [--delay 2s] \
  [--repeat-sps-pps-every-idr] \
  [--mux-out out/stream.flv --mux-format flv|mp4|ts] \
  [--rtmp rtmp://host/app/key] \
  [--keep-intermediate <dir>]
```

- Sin `--edit`: ensambla `top`/`mid`/`bot` tal cual (útil para T2 base A y para streaming estático).
- Con `--edit`: decodifica/edita `mid` en la `region` indicada, recodifica solo `mid` con los parámetros del manifiesto, reescribe cabeceras y empalma con `top`/`bot` del disco.
- `--delay 2s`: permite bufferizar el GOP de 48 frames de `mid` (procesamiento en bloques de 2 s). Modo por frame si se omite o `--delay 0`.
- `--out -`: escribe Annex B por stdout (sin logs en stdout; logs a stderr).
- `--mux-out` / `--rtmp`: remux sin recodificar con `ffmpeg -c:v copy -c:a copy` al formato indicado; `--rtmp` es un modo de streaming directo.
- Esquema de `edit.json` (borrador):

```json
{
  "regions": [
    {
      "x": 0, "y": 0, "w": 320, "h": 48,
      "type": "text",
      "text": "Ahora suena: ...",
      "font": "sans", "font_size": 28,
      "color": "#FFFFFFFF", "background": "#000000CC",
      "frames": "all"
    }
  ]
}
```

`x,y` son relativos a `mid`. Se soportarán al menos `text` y `pattern` (bloque/patrón de alto contraste para tests) y límites `frames`/`gop` opcionales.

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
├── main.rs                 # entrada CLI (clap o parser mínimo)
├── lib.rs                  # API de librería, reexportaciones
├── error.rs                # errores tipados y códigos de salida
├── manifest.rs             # serde: Manifest, Stripe, GopEntry, Vbv, validación y checksums
├── prepare.rs              # invocación ffmpeg/libx264, codificación de franjas, offsets GOP, SPS/PPS unificado
├── splice.rs               # lectura de manifiesto, ensamblado por GOP/frame, salida Annex B
├── overlay.rs              # motor de edición sobre mid YUV420p: region, texto, patrones, buffer 2 s
├── bench.rs                # benchmarks, métricas /proc (VmHWM, Pss), comparación con FFmpeg
├── audio.rs                # extracción/codificación AAC ADTS y alineación (fase posterior)
└── bitstream/
    ├── mod.rs
    ├── annex_b.rs          # separación/escritura de NALs Annex B
    ├── nal.rs              # tipos de NAL (slice, IDR, SPS, PPS, SEI, AUD)
    ├── ebsp.rs             # RBSP <-> EBSP con emulation prevention 0x03
    ├── bit.rs              # BitReader/BitWriter MSB-first, alineación
    ├── exp_golomb.rs       # ue/se y u(n)/f(n)
    ├── sps.rs              # parseo/escritura SPS: geometría, crop, POC, perfiles, VUI/HRD
    ├── pps.rs              # parseo/escritura PPS: CABAC, deblocking, init_qp
    └── slice_header.rs     # parseo/reescritura de slice_header y unión con payload CABAC
```

### 2.1 Dependencias

- Bitstream H.264: **Rust puro**, sin dependencias C pesadas (sin `ffmpeg-sys`, sin `x264-sys` para el rewriter).
- Serialización: `serde` + `serde_json` (o equivalente ligero) para `manifest.json` y `edit.json`.
- CLI: `clap` o parser mínimo; hashes: `sha2` si se validan checksums en runtime.
- Procesos externos: `ffmpeg`/`ffprobe` invocados mediante `std::process::Command` para codificar/decodificar `mid`, audio y remux. No se enlaza `libx264` ni `libav*` en el binario Rust.
- Objetivo de compilación: `x86_64-unknown-linux-musl` estático; sin dependencias que arrastren `glibc` o librerías C pesadas.

### 2.2 API de librería (borrador)

```rust
pub fn prepare(opts: &PrepareOptions) -> Result<Manifest, Error>;
pub fn inspect_asset(dir: &Path) -> Result<AssetInfo, Error>;
pub fn splice(opts: &SpliceOptions) -> Result<(), Error>;
pub fn render_overlay_mid(frame: &mut Yuv420pFrame, regions: &[Region], t: f64) -> Result<(), Error>;
```

Sin tipos de `heart-radio` ni de YouTube en la API.

## 3. Roadmap por hitos

| Hito | Contenido | Criterio de salida |
|---|---|---|
| **M0 (Fase 1, actual)** | Fixtures consolidados, `scripts/gen_fixtures.sh`, `LICENSE`, `.gitignore`, docs SDD 01–05 | `ffprobe` y decodificación OK; docs revisadas; sin código Rust |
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
