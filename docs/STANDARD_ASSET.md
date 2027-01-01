# Estándar del asset H.264 v2 (`schema_version: 2`)

Este documento describe el formato de entrada recomendado, lo que `h264-stripe prepare` normaliza automáticamente, el comando de conversión al asset v2 estándar, la estructura en disco, el manifiesto, el reparto de bitrate y la edición por slots con fuentes y marquee. Todo lo indicado aquí corresponde al CLI y al código actuales (`src/main.rs`, `src/prepare.rs`, `src/manifest.rs`, `src/splice.rs`, `src/overlay.rs`).

## 1. Entrada ideal y normalización automática

Formato de entrada ideal:

- Resolución **1280x720** (el caso de referencia del estándar; `prepare` no reescala: conserva el ancho/alto de entrada, que debe ser par y > 0).
- **24 fps**.
- **`yuv420p`**.
- Audio **AAC-LC, 44.1 kHz, estéreo** (objetivo 160 kb/s; si ya cumple, se copia sin recodificar).
- H.264 High, `yuv420p`, sin B-frames, `ref=1`, GOP fijo de 48 frames (2 s) al preparar.

`prepare` inspecciona el vídeo y el audio con `ffprobe` y normaliza solo lo necesario:

1. **Vídeo:** comprueba `pix_fmt == yuv420p` y que la tasa sea exactamente la objetivo (`--fps`, por defecto 24; se compara el racional `r_frame_rate` o, si no es racional, `avg_frame_rate`; `24000/1001` no cuenta como 24). Si el vídeo no cumple, ejecuta **una sola pasada FFmpeg** que aplica `-vf fps=24,format=yuv420p` y guarda un intermedio sin pérdida (`ffv1`, `yuv420p`, Matroska) usado para codificar las franjas. Esa misma pasada puede normalizar o copiar el audio (ver abajo).
2. **Audio presente que ya coincide** (AAC, perfil `LC`, `sample_rate` 44100 y `channels` 2, o los valores pasados por `--audio-sample-rate`/`--audio-channels`): se **copia sin recodificar** a `audio.aac` en ADTS (`-c:a copy -f adts`). No se comprueba ni se fuerza el bitrate de audio en ese caso; el manifiesto registra el bitrate redondeado medido por `ffprobe` (o el solicitado si no hay medida).
3. **Audio presente que no coincide:** se recodifica a AAC-LC con `-c:a aac -profile:a aac_low -b:a 160k -ar 44100 -ac 2` (o los flags equivalentes de audio). Si el vídeo también necesitaba normalización, se hace en la misma pasada FFmpeg; si el vídeo ya era válido, se hace una pasada solo de audio.
4. **Sin pista de audio:** no se inventa una pista durante la normalización; tras codificar las franjas se genera `audio.aac` de silencio AAC-LC (`anullsrc`, estéreo 44100 Hz, 160 kb/s) con duración `frame_count / fps`.

Nota: si el vídeo y el audio ya coinciden, no se ejecuta ninguna pasada de normalización; se usa el fichero de entrada directamente para codificar y se extrae el audio por copia.

## 2. Un solo comando para crear el asset v2 estándar

La ruta `./target/release/h264-stripe` de los ejemplos es la del artefacto CI descargado (en CI se publica ahí). Para pruebas locales permitidas, compila con `cargo build --locked` y usa `./target/debug/h264-stripe`; no compiles `release`/`musl` en local, esas builds se reservan a GitHub Actions.

```sh
./target/release/h264-stripe prepare \
  --input entrada.mp4 \
  --asset-dir /tmp/opencode/mi-asset-720p \
  --editable 128:64 \
  --total-bitrate-kbps 1800
```

- `--editable y:h[,y:h...]` define una o más franjas editables en píxeles **codificados**: `y` y `h` deben ser múltiplos de 16, estar ordenados, no solaparse y caber en `coded_h`. En 720p `128:64` produce tres franjas: `buffer` 0..128, `editable` 128..192 y `buffer` 192..720. El valor por defecto si no se pasa es `128:64`; `--stripe-y`/`--stripe-h` son alias legacy de un único rango.
- `--total-bitrate-kbps 1800` fija el bitrate total de vídeo; el reparto entre franjas es exacto (ver §4). Si se omite, el valor por defecto es 2000 kbps (`--bitrate` es alias legacy; `--total-bitrate-kbps` tiene prioridad).
- Opcionales útiles: `--editable-weight F` (defecto 1.0), `--fps 24`, `--gop 48`, `--audio-bitrate 160k`, `--audio-sample-rate 44100`, `--audio-channels 2`, `--level auto|32|40`, `--preset medium`, `--deblock boundary|off` (defecto `boundary` → `idc=2`; `off` → `idc=1`), `--encoder ffmpeg|x264-patched`, `--x264-bin <ruta>`, `--overwrite`.
- Si `<asset_dir>` ya existe hay que añadir `--overwrite`; sin él, `prepare` falla.
- El comando imprime en stderr un resumen (`prepare OK: ...`) y por cada franja su id, rol, `y`, `h`, `visible_h`, `mb_y`, `first_mb` y `bitrate_kbps`.

Para un asset 1080p se puede usar el mismo comando con una entrada 1920x1080; la altura lógica 1080 se codifica como 1088 (`mb_h=68`) y el SPS lleva `crop_bottom=4` unidades (8 px).

## 3. Estructura completa de `<asset_dir>/`

```text
<asset_dir>/
├── manifest.json          # schema_version 2: geometría, franjas, audio, GOPs, checksums
├── audio.aac              # AAC-LC ADTS, 44.1 kHz, estéreo (copiado, normalizado o silencio)
├── sps_pps.h264           # SPS/PPS unificado de referencia en Annex B
└── stripes/
    ├── 00_buf_0_128.h264      # franja buffer
    ├── 01_edit_128_64.h264    # franja editable, slot 0
    └── 02_buf_192_528.h264    # franja buffer
```

Los nombres de fichero siguen `stripes/{idx:02}_{tag}_{y}_{h}.h264`, con `tag` = `buf` o `edit`, `idx` secuencial en orden vertical y `y`/`h` en píxeles codificados. Cada `.h264` es Annex B con una slice por frame, GOP cerrado de 48 frames e IDR al inicio de cada GOP.

### 3.1 `manifest.json` (schema_version 2)

Campos principales escritos por `prepare`:

- Identidad y geometría: `schema_version: 2`, `version: 2`, `source`, `width`/`height` (alias de `logical_w`/`logical_h`), `logical_w`, `logical_h`, `coded_w`, `coded_h`, `mb_w`, `mb_h`, `crop_left`, `crop_right`, `crop_top`, `crop_bottom`.
- Parámetros de vídeo: `fps`, `gop`, `stripe_y`, `stripe_h` (primer rango editable, compatibilidad), `deblock_idc`, `preset`, `crf` (`null`), `bitrate_kbps` (total), `level`, `profile` (`high`), `encoder` (`ffmpeg` o `x264-patched`), `strict_vertical_bounds`, `encoder_binary_sha256`, `encoder_patch_sha256`, `x264_commit`, `frame_count`.
- Reparto y audio: `total_video_kbps`, `editable_weight`, `audio` (`file`, `codec: "aac-lc"`, `sample_rate`, `channels`, `bitrate_kbps`).
- `stripes`: array en orden vertical, cada elemento con `id` (igual al nombre base del fichero), `role` (`buffer` o `editable`), `y`, `h` (altura codificada, múltiplo de 16), `file` (`stripes/...h264`), `bitrate_kbps`, `visible_h` (`min(y+h, logical_h) - y`), `mb_y`, `mb_h`, `first_mb` (`mb_y * mb_w`) y, solo en editables, `slot` (entero secuencial 0, 1, ... en orden de franjas editables).
- `gops`: array de `{index, start_frame, frame_count, stripes: [{name, frames: [{offset, length, key}]}]}`; `offset`/`length` son el rango de bytes del frame dentro del `.h264` de esa franja y `key` indica IDR.
- `checksums`: mapa `ruta_relativa -> "sha256:..."` para todas las franjas, `sps_pps.h264` y `audio.aac`.

Ejemplo abreviado para 1280x720 con `--editable 128:64 --total-bitrate-kbps 1800` (`gops[].stripes` y `frames` se muestran recortados):

```json
{
  "schema_version": 2,
  "version": 2,
  "source": "entrada.mp4",
  "width": 1280, "height": 720,
  "logical_w": 1280, "logical_h": 720,
  "coded_w": 1280, "coded_h": 720,
  "mb_w": 80, "mb_h": 45,
  "crop_left": 0, "crop_right": 0, "crop_top": 0, "crop_bottom": 0,
  "fps": 24, "gop": 48,
  "stripe_y": 128, "stripe_h": 64,
  "deblock_idc": 2,
  "total_video_kbps": 1800,
  "editable_weight": 1.0,
  "audio": {"file": "audio.aac", "codec": "aac-lc", "sample_rate": 44100, "channels": 2, "bitrate_kbps": 160},
  "preset": "medium", "crf": null, "bitrate_kbps": 1800,
  "level": "3.2", "profile": "high",
  "encoder": "ffmpeg", "strict_vertical_bounds": false,
  "frame_count": 240,
  "stripes": [
    {"id": "00_buf_0_128", "role": "buffer", "y": 0, "h": 128, "file": "stripes/00_buf_0_128.h264", "bitrate_kbps": 320, "visible_h": 128, "mb_y": 0, "mb_h": 8, "first_mb": 0},
    {"id": "01_edit_128_64", "role": "editable", "y": 128, "h": 64, "file": "stripes/01_edit_128_64.h264", "bitrate_kbps": 160, "visible_h": 64, "mb_y": 8, "mb_h": 4, "first_mb": 640, "slot": 0},
    {"id": "02_buf_192_528", "role": "buffer", "y": 192, "h": 528, "file": "stripes/02_buf_192_528.h264", "bitrate_kbps": 1320, "visible_h": 528, "mb_y": 12, "mb_h": 33, "first_mb": 960}
  ],
  "gops": [
    {"index": 0, "start_frame": 0, "frame_count": 48, "stripes": [
      {"name": "00_buf_0_128", "frames": [{"offset": 4, "length": 123, "key": true}]}
    ]}
  ],
  "checksums": {
    "stripes/00_buf_0_128.h264": "sha256:...",
    "stripes/01_edit_128_64.h264": "sha256:...",
    "stripes/02_buf_192_528.h264": "sha256:...",
    "sps_pps.h264": "sha256:...",
    "audio.aac": "sha256:..."
  }
}
```

Roles:

- **`buffer`**: nunca se edita ni se recodifica durante el splice; se copian sus NALs tal cual desde disco. No tiene `slot`.
- **`editable`**: se decodifica, se pinta el overlay de su `slot` (o edición legacy) y se recodifica solo esa franja; se empalma con las demás. `slot` es el índice que usan `--slot` y `--slot-box`. Con varios rangos `--editable`, cada editable recibe slots consecutivos 0, 1, ... y los huecos entre rangos son franjas `buffer`.

Compatibilidad de lectura **v1**: si `manifest.json` no tiene `schema_version`, el loader lo trata como `schema_version: 1` (aunque conserve `version: 2` histórico). En v1 se leen `logical_w`/`logical_h`, `stripes` como array con `name` (`top`/`mid`/`bot`), `file`, `y`, `visible_h`, `mb_y`, `mb_h`, `first_mb`; `mid` se mapea a `editable` y el resto a `buffer`; si falta `role`, se deduce por nombre; si falta `h`, se deriva de `mb_h * 16`; el bitrate global del manifiesto se aplica a la franja editable si le falta `bitrate_kbps`; el slot de la editable v1 es su ordinal (0). `audio` es opcional en v1, `encoder` ausente se interpreta como `ffmpeg` y `strict_vertical_bounds` como `false`; `gops`/`checksums` pueden estar vacíos. Los manifiestos v2 sí exigen `audio`, `role`, `id` y validan la partición contigua exacta `0..coded_h`. `prepare` siempre escribe v2; `splice` acepta ambos.

## 4. Regla de reparto de bitrate

El bitrate total de vídeo (`total_video_kbps`) se reparte entre **filas de macrobloque** de 16 px, no entre franjas por igual. Cada franja tiene `rows = h / 16` filas. En 720p hay `720 / 16 = 45` filas; en 1080p la altura lógica 1080 se codifica como 1088, así que hay `1088 / 16 = 68` filas.

Con `--editable-weight` (peso relativo de las filas editables frente a las buffer; defecto 1.0, debe ser finito y > 0), el reparto real es aritmética entera determinista:

```text
S = 1_000_000
W = round(editable_weight * S)          # unidades enteras validadas (1 <= W <= 1e12)
T = rows_buf * S + rows_edit * W        # peso total renormalizado de todas las filas
per_buf  = floor(total_kbps * S / T)    # kbps por fila buffer
per_edit = floor(total_kbps * W / T)    # kbps por fila editable
bitrate_i = per_row(role_i) * (h_i / 16)
leftover  = total_kbps - sum(bitrate_i)
```

El `leftover` de redondeo se suma siempre a la **franja superior**, es decir, la primera del barrido vertical (la de menor `y`, normalmente `y=0`), de modo que `sum(bitrate_kbps) == total_video_kbps` **exactamente**. No se promete un reparto decimal perfecto por franja: cada fila usa un entero `floor` y el resto se concentra en la primera franja. Se rechaza el reparto si `total_kbps == 0`, si alguna fila queda a 0 kbps (total insuficiente o peso extremo) o si alguna franja queda a 0 kbps.

Ejemplos reales (720p, `--editable 128:64`, planes `8/4/33` filas, `weight=1.0`):

- `total=1800`: `per_row=40` → `[320, 160, 1320]` (suma 1800).
- `total=1000`: `per_row=22`, `leftover=10` → `[186, 88, 726]` (suma 1000).
- `total=1800, --editable-weight 2.0`: `T = 41*S + 4*(2*S) = 49*S`; `per_buf=36`, `per_edit=73`; `[320, 292, 1188]` (8*36 + leftover 32 = 320; suma 1800). El peso renormaliza el total entre filas buffer y editables; subir el peso baja el kbps por fila buffer y sube el de fila editable.

En 1080p (`coded_h=1088`, 68 filas, planes `8/4/56` con `128:64`) el mismo algoritmo reparte sobre 68 filas y garantiza suma exacta; por ejemplo `total=2000, weight=1.0` da `per_row=29`, `leftover=28` → `[260, 116, 1624]`.

## 5. Edición, slots, fuentes, marquee y tamaño

### 5.1 Peso aproximado

A 2 Mbps de vídeo: `2_000_000 bits/s = 250_000 B/s = 15 MB/min` (unos 14,3 MiB/min). Es solo vídeo; el audio AAC a 160 kb/s añade aproximadamente `1,2 MB/min` (total ~16,2 MB/min). A 1800 kbps el vídeo son ~13,5 MB/min. El tamaño real depende del contenido y del codificador; el presupuesto de vídeo es la suma exacta de `bitrate_kbps` del manifiesto.

### 5.2 Slots, cajas y marquee

El ejemplo de splice usa dos slots (`0` y `1`), por lo que el asset debe tener al menos dos franjas editables. El comando de §2 con `--editable 128:64` solo crea el slot 0; para preparar un asset con dos slots basta sustituir ese rango por `--editable 128:32,208:32` (slot 0 y slot 1). Si partes del asset de §2, usa solo `--slot 0` y `--slot-box 0`.

Ejemplo de splice con dos slots editables, fuentes repetibles, recorte estricto, outline y marquee:

```sh
./target/release/h264-stripe splice \
  --asset-dir /tmp/opencode/mi-asset-720p \
  --out /tmp/opencode/salida.flv \
  --slot 0:'EN DIRECTO · 00:00' \
  --slot 1:'chat: mensaje de ejemplo' \
  --slot-box 0:40:1200 \
  --slot-box 1:100:800 \
  --font /ruta/fuentes/principal.ttf \
  --font /ruta/fuentes/cjk.otf \
  --text-bg transparent \
  --text-outline \
  --marquee-hold-ms 3000 \
  --marquee-speed-px 2 \
  --mux-audio --mux-engine rust
```

- `--slot <idx:texto>` es repetible; se divide por el **primer** `:` (el texto puede contener `:`). `idx` corresponde al campo `slot` de la franja editable en v2 (o al ordinal de editables en v1). Sin `--slot` se conserva el modo legacy `--text`/`--region`/`--mode`; `--slot` no es compatible con `--mode blink`, `--text` ni `--region`.
- `--slot-box <idx:x:w>` es repetible y define el recorte horizontal estricto `[x, x+w)` en píxeles relativos al ancho del vídeo (la altura es la `visible_h` de la franja editable). Por defecto `x=0, w=width`. Se valida `x+w <= width`, `w > 0`, que `idx` exista y que no haya duplicados; no se pinta luma/croma fuera de la caja.
- `--font <ruta.ttf|otf>` es repetible y carga fuentes con `fontdue` en orden. Para cada carácter se usa la primera fuente que tenga el glifo; si ninguna lo tiene se busca `?` en las fuentes; sin `--font` se usa exactamente el fallback bitmap ASCII 8x16 (`font8x16`, con `·` y `?` para desconocidos). Las fuentes son externas: no se incluyen TTF/OTF ni rutas de fuentes en el repositorio. Medición operativa: cargar con `fontdue` la Noto Sans Mono CJK JP completa de 16,424,156 bytes produjo ~351 MB de RSS en el proceso Rust incluso con cuatro frases cortas; es coste de carga/parseo de la fuente, no del LRU de glifos (acotado a 512). En VPS o entornos con RAM limitada se recomienda generar fuera de Git un subconjunto de la fuente con los codepoints necesarios y usar ese subconjunto; no se promete que `fontdue` consuma siempre esa cantidad para cualquier fuente.
- `--text-outline` activa un contorno oscuro de 1 px alrededor de los glifos (luma 16). `--text-bg opaque|transparent` elige caja de fondo opaca (por defecto) o solo glifos/contorno sin caja.
- `--marquee-hold-ms 3000` y `--marquee-speed-px 2` son los valores por defecto (pausa inicial y final en ms; velocidad en px/frame, debe ser > 0). La pausa se convierte a frames con techo: `hold_frames = ceil(hold_ms * fps / 1000)` (72 frames a 24 fps con 3000 ms). Si el texto cabe en la caja (`text_width <= box_width`), el offset es 0; si no cabe, hace hold inicial, desplazamiento derecha→izquierda de `text_width - box_width` px a la velocidad indicada, hold final y repite el ciclo.
- El marquee usa el **frame global de salida** (`global_frame = loop_idx * frame_count + asset_frame_start + fi`): no se reinicia al cambiar de chunk ni al repetir con `--loop`. Las plantillas de slot admiten `{chunk}`, `{loop}`, `{time}` y `{rand10}` igual que el modo legacy.

El mismo ejemplo sin `--font` usa el bitmap 8x16; el ejemplo con `--font` requiere que las rutas externas existan en la máquina que ejecuta el splice. Para vídeo sin recodificación ni edición, `--mode noop` (o omitir `--mode`/`--slot`) ensambla las franjas tal cual.
