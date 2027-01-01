# 01 — Overview: h264-stripe

- **Proyecto:** `h264-stripe`
- **Licencia:** GPL-3.0-or-later (texto en `LICENSE`)
- **Lenguaje:** Rust, orientado a binario estático `x86_64-unknown-linux-musl`
- **Presupuesto objetivo:** 1 vCPU, 128 MB RAM, Linux
- **Fase actual:** implementación Rust operativa (Ruta 1 y Ruta 2 con `x264 --strict-vertical-bounds`; ver `05` y `06`).

## 1. Propósito y alcance

`h264-stripe` es una herramienta de código abierto para **preparar, editar y empalmar (splice) vídeo H.264 por franjas horizontales** sin recodificar las franjas que no cambian. El caso de uso principal es generar un flujo de vídeo en tiempo real hacia YouTube/RTMP (H.264 + AAC) donde una franja central (`mid`) se recalcula localmente para pintar texto o patrones, mientras las franjas superior (`top`) e inferior (`bot`) permanecen intactas byte a byte en disco.

El objetivo de la Fase 1 fue fijar el diseño, los fixtures y los criterios de aceptación antes de escribir Rust. La **Ruta 1** (sin parchear `x264`) y la **Ruta 2** (parche mínimo en `x264` con `--strict-vertical-bounds`, ver `06-route2-implementation.md`) están implementadas.

### Dentro de alcance

- Librería Rust + CLI `h264-stripe`.
- Lectura/escritura de bitstream H.264 Annex B en Rust puro (sin dependencias C pesadas para el bitstream): RBSP↔EBSP, Exp-Golomb, SPS/PPS y reescritura de `slice_header`.
- Preparación offline de un asset en tres franjas codificadas (`top`, `mid`, `bot`) con manifiesto y offsets por GOP.
- Motor de edición sobre la franja `mid` (YUV420p en memoria) limitado a una `region` lógica.
- Ensamblado/splice por GOP de 2 s (48 frames a 24 fps), salida H.264 Annex B por stdout/archivo y remux opcional con `ffmpeg -c copy` a FLV/MP4/TS para RTMP.
- Benchmarks reproducibles frente a FFmpeg puro.

### Fuera de alcance

- No es un reproductor, descargador ni transcodificador general.
- No incluye lógica de YouTube chat, catálogo de canciones, modos horarios ni interfaz web.
- No se parchea `x264` en la Ruta 1.
- No se soportan perfiles/formatos distintos de H.264 High `yuv420p` progresivo con CABAC y sin B-frames en el flujo principal.
- No se implementa todavía la integración con `heart-radio`; solo se deja preparada la separación librería/CLI.

## 2. Desacoplamiento total respecto a `heart-radio`

`h264-stripe` nace como proyecto independiente. **No importa ni depende de** `heart-radio` en tiempo de compilación, ejecución ni pruebas:

- Sin dependencias de `bot.js`, chat de YouTube, `states.json`, catálogo musical ni rutas de `music/`.
- Sin formatos o convenciones específicas de Wuthering Waves.
- Sin acoplamiento a red, cuentas o credenciales de YouTube.
- La única relación futura es de **consumidor opcional**: `heart-radio` podrá invocar la CLI o usar la librería `h264-stripe` como caja negra para sustituir su renderizado actual. Esa integración se diseñará más adelante y no contamina la API de `h264-stripe`.

## 3. Filosofía de dos capas: `stripe` y `region`

### 3.1 `stripe` (franja física)

Una `stripe` es una **banda horizontal de ancho completo** cuya altura está alineada a filas de macrobloque (múltiplo de 16 px en la resolución codificada). Cada `stripe` se codifica como una pieza independiente con una slice por frame y se ensambla en un único frame H.264 combinando sus slices.

- La geometría se define en filas de macrobloque: `mb_y` y `mb_h`.
- `first_mb_in_slice` de cada pieza se reescribe a `mb_w * mb_y` al empalmar.
- Las franjas `top` y `bot` nunca se editan ni se recodifican durante el splice; solo se copian sus NALs.
- La franja `mid` es la única editable y se recodifica cuando hay cambios en su `region`.

### 3.2 `region` (sub-rectángulo lógico editable)

Una `region` es un sub-rectángulo lógico dentro de `mid`, expresado en coordenadas relativas a la esquina superior izquierda de `mid`: `(x, y, w, h)` en píxeles lógicos. Es la unidad sobre la que el motor de overlay pinta texto o patrones.

- `region` no necesita estar alineada a 16 px; el motor debe respetar los límites de `mid` y el submuestreo 4:2:0 para croma.
- Editar `region` implica recodificar la franja `mid` completa (para mantener referencias y GOP coherentes), pero **nunca** las franjas `top`/`bot`.
- El contrato del motor garantiza que solo se modifican píxeles dentro de `region` (más el redondeo croma necesario en los bordes).

## 4. Objetivo de streaming

El flujo de salida debe ser compatible con YouTube/RTMP:

| Parámetro | Valor objetivo |
|---|---|
| Vídeo | H.264 High, `yuv420p`, CABAC, progresivo |
| Resolución | 1280x720 y 1920x1080 (geometría H.264 con crop cuando aplique) |
| FPS | 24 fps constantes |
| GOP | Fijo de 48 frames = 2 s, GOP cerrado, IDR al inicio |
| B-frames | 0 |
| Referencias | 1 (`ref=1`) |
| Control de tasa | CBR o VBR con VBV acotado; presupuesto por franja y total documentado en `manifest.json` |
| Costuras | Sin artefactos visibles ni drift en `top`/`bot` al cambiar `mid` |
| Audio | AAC LC, objetivo 160 kb/s, 44100 Hz, estéreo |
| Empaquetado | H.264 Annex B (stdout/archivo) + AAC ADTS; remux opcional a FLV/MP4/TS; listo para RTMP |

## 5. Geometría H.264 de referencia

Regla general (perfil 4:2:0, frame progresivo):

- `mb_w = ceil(W / 16)`, `mb_h = ceil(H / 16)`.
- Resolución codificada: `coded_w = mb_w * 16`, `coded_h = mb_h * 16`.
- Si `W` o `H` no son múltiplo de 16, se codifica el múltiplo superior y se recorta en el SPS.

Casos del proyecto:

| Resolución visible | `mb_w × mb_h` | Resolución codificada | Crop SPS |
|---|---:|---:|---|
| 1280x720 | 80 × 45 | 1280x720 | ninguno |
| 1920x1080 | 120 × 68 | 1920x1088 | `frame_crop_bottom_offset = 4` unidades = 8 px (4:2:0, unidad 2 px) |

Para las costuras de ejemplo `y=128` y `y=192` (múltiplos de 16):

- `top`: `y=0`, `h=128` (8 filas de MB).
- `mid`: `y=128`, `h=64` (4 filas de MB); `first_mb_in_slice = 8 * mb_w`.
- `bot`: `y=192` hasta el fondo (33 filas de MB en 720p; 56 filas en 1080p, incluyendo las 8 filas de padding que el SPS recorta).

## 6. Fixtures consolidados

Estado tras la Fase 1 (detalle en `03-tests-and-benchmarks.md`):

- `fixtures/raw/`: copias de los dos originales `test_720p_10s.mp4` y `test_1080p_10s.mp4` (60 fps, AAC 48 kHz, B-frames, GOP irregular; solo cumplen `yuv420p`).
- `fixtures/norm_720p_10s.mp4`, `fixtures/norm_1080p_10s.mp4`: normalizados al estándar base (24 fps, GOP 48, sin B-frames, `yuv420p`, AAC 44100 Hz con objetivo 160 kb/s).
- `fixtures/stress_motion_720p_10s.mp4`, `fixtures/stress_motion_1080p_10s.mp4`: clip de estrés con movimiento real y barras de alto contraste cruzando `y=128` y `y=192`.
- `scripts/gen_fixtures.sh`: reproducción de todos los fixtures generados.
- `fixtures/` está en `.gitignore`; se versiona el script, no los medios.

## 7. Estructura del repositorio en Fase 1

El repositorio actual ya incluye `Cargo.toml`, `src/` y `scripts/`; la estructura de módulos vigente está en `05-roadmap-and-cli.md`. El árbol siguiente resume los artefactos de Fase 1:

```
.
├── LICENSE                  # GPL-3.0-or-later
├── .gitignore               # ignora fixtures/ y /target/
├── docs/sdd/
│   ├── 01-overview.md
│   ├── 02-route1-architecture.md
│   ├── 03-tests-and-benchmarks.md
│   ├── 04-route2-fallback-plan.md
│   └── 05-roadmap-and-cli.md
├── scripts/gen_fixtures.sh
├── fixtures/                # local, no versionado
│   ├── raw/
│   ├── norm_720p_10s.mp4
│   ├── norm_1080p_10s.mp4
│   ├── stress_motion_720p_10s.mp4
│   └── stress_motion_1080p_10s.mp4
├── test_720p_10s.mp4        # originales aún en la raíz
└── test_1080p_10s.mp4
```

La estructura de módulos Rust vigente está en `05-roadmap-and-cli.md`.

## 8. Decisiones y riesgos principales

1. **Ruta 1 primero:** codificar cada franja con `x264` sin parchear y reescribir cabeceras de slice en Rust puro. La incógnita es si los vectores de movimiento verticales de `top`/`bot` cruzan la costura y referencian píxeles de `mid`, causando drift al editar `mid`. Los tests de costura con el clip de estrés lo medirán.
2. **Costura con deblocking `idc=2`:** desactivar el filtro solo en bordes de slice para que el decodificador no mezcle píxeles entre franjas; se comparará contra `--no-deblock` (`idc=1`).
3. **Sin buffer de GOP completo:** 48 frames YUV420p 1080p ocupan ~142 MiB, por encima de 128 MB. Se trabaja por frame o con buffer acotado solo de la franja `mid` (~9 MB para 48 frames a 1080p).
4. **VBV por franja ≠ VBV total:** el manifiesto registrará presupuestos por franja y combinados; los benchmarks medirán el flujo final.
5. **Criterio estricto para Ruta 2:** cualquier error de sintaxis/decodificación o cualquier diferencia propagada en `top`/`bot` fuera del margen de 4 px de la costura activa los criterios de `04-route2-fallback-plan.md`.
