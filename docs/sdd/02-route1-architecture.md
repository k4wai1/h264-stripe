# 02 — Arquitectura Ruta 1 (sin parchear `x264`)

La Ruta 1 prepara un asset como tres piezas H.264 independientes (`top`, `mid`, `bot`), reescribe en Rust puro las cabeceras de slice para ensamblarlas en un único frame por GOP, y solo recodifica `mid` cuando se edita su `region`. No requiere modificar `x264`.

## 1. Geometría H.264 y costuras

### 1.1 Regla de macrobloques

- `mb_w = ceil(W / 16)`
- `mb_h = ceil(H / 16)`
- Resolución codificada: `(mb_w * 16) × (mb_h * 16)`.
- Un frame progresivo `yuv420p` tiene `frame_mbs_only_flag = 1`; cada MB es 16x16 luma + 8x8 Cb + 8x8 Cr.
- Las franjas se alinean verticalmente a filas de MB: `stripe.mb_y`, `stripe.mb_h`; `stripe.y_px = mb_y * 16`, `stripe.h_coded = mb_h * 16`.
- El ancho de franja es siempre el ancho completo del frame (`mb_w` MBs).

### 1.2 Casos concretos

| Resolución visible | `mb_w × mb_h` | Codificado | Crop SPS (`frame_crop_*_offset`) |
|---|---:|---:|---|
| 1280x720 | 80 × 45 | 1280 × 720 | sin crop |
| 1920x1080 | 120 × 68 | 1920 × 1088 | `bottom = 4` unidades = 8 px (unidad de crop 2 px en 4:2:0 progresivo) |

En 1080p, las filas codificadas 1080..1087 son padding (no visibles). Si `bot` toca el fondo, **se padea la fuente a múltiplo de 16 antes de codificar** (padding inferior de 8 filas) y se conserva `frame_crop_bottom_offset = 4` en el SPS unificado. El crop no altera la posición de los MBs ni los `first_mb_in_slice`.

### 1.3 Ejemplo de costuras `y=128` y `y=192`

| Franja | `y` visible | Altura visible | `mb_y` | `mb_h` | 720p (`mb_w=80`) | 1080p (`mb_w=120`) |
|---|---:|---:|---:|---:|---:|---:|
| `top` | 0 | 128 | 0 | 8 | `first_mb=0` | `first_mb=0` |
| `mid` | 128 | 64 | 8 | 4 | `first_mb=640` | `first_mb=960` |
| `bot` | 192 | 528 / 888 | 12 | 33 / 56 | `first_mb=960` | `first_mb=1440` |

Notas:

- En 1080p `bot` cubre 888 px visibles (192..1079) más 8 px de padding (1080..1087); `mb_h=56`.
- `first_mb_in_slice` de cada slice = `mb_y * mb_w`.
- Las costuras son los bordes superior/inferior de `mid`: `y=128` (entre `top` y `mid`) y `y=192` (entre `mid` y `bot`).

## 2. Formato en disco tras `h264-stripe prepare`

```
<asset_dir>/
├── manifest.json       # metadatos, geometría, GOP offsets/índices, VBV, checksums
├── top.h264            # opcional: ausente si stripe_y == 0
├── mid.h264            # obligatorio (franja editable)
├── bot.h264            # opcional: ausente si la franja editable llega al fondo
├── sps_pps.h264        # SPS/PPS unificado de referencia (Annex B)
└── audio.aac           # AAC LC ADTS, objetivo 160k, 44100 Hz, estéreo
```

Cada `.h264` de franja es un flujo Annex B con **una slice por frame** (`slices=1`), GOPs cerrados de 48 frames y un IDR al inicio de cada GOP. Las slices de una franja cubren solo sus filas de MB; al ensamblar, el decodificador reconstruye el frame completo con un SPS/PPS que describe la resolución codificada completa.

### 2.1 `manifest.json`

Campos mínimos:

```json
{
  "version": 1,
  "asset": "example",
  "source": "fixtures/norm_720p_10s.mp4",
  "resolution": {
    "logical_w": 1280, "logical_h": 720,
    "coded_w": 1280, "coded_h": 720,
    "crop": {"left": 0, "right": 0, "top": 0, "bottom": 0},
    "crop_sps": {"left": 0, "right": 0, "top": 0, "bottom": 0}
  },
  "mb": {"mb_w": 80, "mb_h": 45},
  "video": {
    "fps": "24/1", "gop": 48, "gop_seconds": 2,
    "codec": "h264", "profile": "high", "level_idc": 32, "pix_fmt": "yuv420p",
    "chroma_format_idc": 1, "poc_type": 2,
    "bframes": 0, "refs": 1, "weightp": 0, "weightb": 0, "mbtree": 0,
    "scenecut": 0, "keyint": 48, "min_keyint": 48, "open_gop": 0,
    "cabac": 1, "slices_per_stripe": 1, "deblock_mode": "idc2"
  },
  "stripes": {
    "top": {"file": "top.h264", "y": 0, "h": 128, "mb_y": 0, "mb_h": 8, "first_mb": 0},
    "mid": {"file": "mid.h264", "y": 128, "h": 64, "mb_y": 8, "mb_h": 4, "first_mb": 640},
    "bot": {"file": "bot.h264", "y": 192, "h": 528, "mb_y": 12, "mb_h": 33, "first_mb": 960}
  },
  "unified_sps_pps": {"file": "sps_pps.h264", "sps_id": 0, "pps_id": 0, "pic_init_qp_minus26": 0},
  "audio": {"file": "audio.aac", "codec": "aac", "profile": "lc", "bitrate_target": "160k", "sample_rate": 44100, "channels": 2, "format": "adts"},
  "gops": [
    {
      "index": 0, "start_frame": 0, "frame_count": 48, "keyframe": true,
      "stripes": {
        "top": {"offset": 0, "length": 12345, "frame_offsets": [0, 100, 200], "frame_lengths": [100, 100, 9999]},
        "mid": {"offset": 0, "length": 23456, "frame_offsets": [0, 100], "frame_lengths": [100, 9999]},
        "bot": {"offset": 0, "length": 34567, "frame_offsets": [0, 100], "frame_lengths": [100, 9999]}
      }
    }
  ],
  "vbv": {"maxrate_bps": 6000000, "bufsize_bits": 6000000, "per_stripe_budget": {}, "combined_budget_bps": 6000000},
  "checksums": {"top.h264": "sha256:...", "mid.h264": "sha256:...", "bot.h264": "sha256:...", "audio.aac": "sha256:..."}
}
```

`frame_offsets`/`frame_lengths` son relativos al archivo de la franja y describen cada frame dentro del GOP (longitud del intervalo Annex B, incluyendo start code). El índice por GOP permite acceder directamente al rango de bytes de un frame sin recorrer todo el archivo. `gops` debe cubrir todos los frames; los offsets son la fuente de verdad para el splice.

### 2.2 `sps_pps.h264`

SPS y PPS unificados de referencia, en Annex B:

- SPS con resolución codificada completa, crop correcto, `profile_idc`/`level_idc`/`chroma_format_idc`/`poc_type`/VUI/HRD coherentes con las piezas.
- PPS con `entropy_coding_mode_flag=1` (CABAC), `pic_init_qp_minus26` de referencia, `deblocking_filter_control_present_flag=1`, `transform_8x8_mode_flag` y demás flags compatibles con las piezas.
- Un único `sps_id`/`pps_id` (normalmente 0). Las slices reescritas referencian este PPS.

El preparador debe **validar** que las SPS/PPS de las tres piezas son compatibles salvo geometría (dimensiones/crop) y offsets de PPS; si no, aborta con error explícito.

### 2.3 `audio.aac`

AAC LC en ADTS, estéreo, 44100 Hz, codificador con objetivo 160 kb/s. La duración debe alinearse con los frames de vídeo (la cola de un GOP puede requerir silencio/recorte para el último GOP; se documenta la duración real).

## 3. Parámetros uniformes de codificación

Las tres piezas deben compartir los mismos parámetros (salvo altura y `level_idc` si el nivel lo exige; se documenta el nivel por asset):

| Parámetro | Valor obligatorio |
|---|---|
| Perfil / pixel format | High, `yuv420p` (`chroma_format_idc=1`) |
| B-frames | `bframes=0` (sin B) |
| Referencias | `ref=1` |
| Weighted prediction | `weightp=0`, `weightb=0` |
| Scene cut | `scenecut=0` |
| GOP | `keyint=48`, `min-keyint=48`, `open-gop=0` (GOP cerrado) |
| Nivel | mismo `level_idc` en todas las piezas del asset |
| Entropía | `cabac=1` |
| MB-tree | `mbtree=0` |
| Slices | `slices=1` por pieza/frame |
| Deblocking | Encodificado con deblocking activo; al reescribir cabecera se usa `disable_deblocking_filter_idc=2` (off solo en bordes de slice), preservando `slice_alpha_c0_offset_div2` y `slice_beta_offset_div2`. Flag `--no-deblock` codifica y reescribe con `idc=1` (off total) para comparar. |
| POC | El `poc_type` debe coincidir entre piezas (con `bf=0`, `x264` produce típicamente POC tipo 2; ver §5). |
| Transform 8x8 / PPS | Flags compatibles entre piezas y PPS unificado |

Comando de referencia usado para fixtures (x264 vía FFmpeg):

```
-x264-params "keyint=48:min-keyint=48:scenecut=0:open-gop=0:bframes=0:ref=1:weightp=0:weightb=0:mbtree=0:slices=1:cabac=1"
```

### 3.1 Deblocking `idc=2` vs `--no-deblock` (`idc=1`)

- **Modo por defecto (`idc=2`):** el encoder codifica la pieza como imagen independiente con deblocking activo dentro de sus MBs. Como el borde externo de la pieza es borde de imagen para el encoder, no se filtra; al decodificar el frame combinado, `idc=2` desactiva el filtro en el borde de slice, de modo que `top`/`mid`/`bot` no se contaminan en la costura. Los offsets `alpha/beta` se conservan en la cabecera reescrita (`idc != 1`).
- **Modo `--no-deblock` (`idc=1`):** el encoder debe desactivar también el deblocking interno (`--no-deblock` / `no-deblock` en x264) y la cabecera reescrita usa `idc=1`; si el encoder filtró y el decoder no (o viceversa), las referencias divergen. Se usa solo como comparación controlada.

## 4. Geometría de slices y ensamblado del frame

Para cada frame `n` del GOP `g`:

1. Leer de `manifest.json` el rango de bytes del frame en cada pieza (`top`, `mid`, `bot`).
2. Parsear cada NAL de slice (Annex B, tipo 1 o 5; `nal_ref_idc` incluido).
3. Extraer y reescribir su `slice_header` para apuntar a la geometría global y al PPS unificado (ver §5).
4. Concatenar las slices en orden de barrido `top → mid → bot` dentro del mismo access unit.
5. Anteponer `sps_pps.h264` al inicio del stream y, por robustez, antes de cada IDR (configurable).

No se incluyen SPS/PPS/SEI/AUD propios de cada pieza (se descartan o se normalizan); el AUD/SEI global, si existe, se emite una sola vez por access unit desde una fuente única.

## 5. Reescritura de `slice_header` en Rust puro

### 5.1 Pipeline RBSP ↔ EBSP y Exp-Golomb

- **Separación Annex B:** detectar start codes `00 00 01` / `00 00 00 01`; el payload del NAL llega como EBSP.
- **EBSP → RBSP:** eliminar bytes `0x03` de emulación (`00 00 03` → `00 00`) solo cuando el byte siguiente es `0x00..0x03`; conservar el NAL header (1 byte) y los datos.
- **Lectura de bits:** `BitReader` MSB-first; `ue(v)` y `se(v)` según Exp-Golomb; campos `u(n)`/`f(n)`.
- **Escritura de bits:** `BitWriter` MSB-first; emitir `ue`/`se`; registrar la posición de fin de cabecera para empalmar el payload.
- **RBSP → EBSP:** insertar `0x03` tras dos bytes `0x00` consecutivos si el siguiente byte RBSP es `<= 0x03`, gestionando correctamente los ceros finales (incluido `cabac_zero_word` si aplica).

### 5.2 Campos a reescribir

Orden relevante del `slice_header` (H.264 7.3.3, progresivo, `frame_mbs_only_flag=1`, `separate_colour_plane_flag=0`, `redundant_pic_cnt_present_flag=0`):

1. `first_mb_in_slice` (`ue`): se fija a `mb_y * mb_w` de la franja.
2. `slice_type` (`ue`): se preserva; todas las slices del frame deben ser del mismo tipo (I/P).
3. `pic_parameter_set_id` (`ue`): se reescribe al `pps_id` unificado.
4. `frame_num` (`u(v)`, bits = `log2_max_frame_num_minus4 + 4`): mismo valor en todas las slices del frame; se asigna desde el índice de frame/GOP (IDR: 0; P: `frame_num` incremental dentro del GOP).
5. `idr_pic_id` (`ue`, si NAL tipo 5): mismo valor en todas las slices del IDR; se unifica por GOP (p. ej. `gop_index` truncado al rango válido).
6. `pic_order_cnt_lsb` (`u(v)`, **solo si `pic_order_cnt_type == 0`**): mismo valor en todas las slices del frame; se calcula/transporta desde la referencia de la pieza. Si `pic_order_cnt_type == 2` (esperado con `bframes=0`), el campo no existe y no se escribe.
7. `delta_pic_order_cnt_bottom` / `delta_pic_order_cnt[0..1]`: no presentes en progresivo sin campos; rechazar si aparecen configuraciones no soportadas.
8. `redundant_pic_cnt`: solo si está presente en PPS; inicialmente se rechaza (`=0`).
9. Flags de referencia (`num_ref_idx_active_override_flag`, `ref_pic_list_modification`, `pred_weight_table`, `dec_ref_pic_marking`): se preservan tal cual; deben ser coherentes entre slices y con el PPS unificado. Con `weightp=0`, `weightb=0`, `ref=1`, `bf=0` la tabla de pesos no existe.
10. `slice_qp_delta` (`se`): si `pic_init_qp_minus26` de la pieza difiere del PPS unificado, se ajusta para preservar `SliceQPY`:
    `SliceQPY = 26 + pic_init_qp_minus26 + slice_qp_delta`
    → `slice_qp_delta_nuevo = slice_qp_delta_viejo + pic_init_qp_viejo - pic_init_qp_nuevo`.
11. `disable_deblocking_filter_idc` (`ue`, si `deblocking_filter_control_present_flag=1`): por defecto `0 → 2`; opcionalmente `1` con `--no-deblock`. Si el valor resultante es `!= 1`, preservar `slice_alpha_c0_offset_div2` (`se`) y `slice_beta_offset_div2` (`se`). Si es `1`, esos dos campos no están presentes en la cabecera.
12. `cabac_alignment_one_bit`: con `entropy_coding_mode_flag=1`, tras la cabecera se escriben bits `1` hasta alcanzar el siguiente límite de byte (el número exacto depende de la longitud de la cabecera reescrita). Esto mantiene el payload CABAC alineado a byte: **el payload no se desplaza ni se altera**.

### 5.3 Unión cabecera reescrita ↔ payload CABAC intacto y emulación `0x03`

El punto crítico es la frontera entre la cabecera reescrita (longitud variable tras el Exp-Golomb) y el payload CABAC original:

1. Parsear la slice original en RBSP y localizar el bit exacto donde empieza `slice_data` (después de `cabac_alignment_one_bit` y del relleno de alineación).
2. Copiar el payload CABAC como **bits RBSP originales intactos** (misma secuencia de bits, mismo número de bits); no copiar su EBSP con `0x03` ya insertados.
3. Construir un único RBSP nuevo = cabecera reescrita + bits de alineación `cabac_alignment_one_bit` + payload CABAC intacto.
4. Convertir **ese RBSP completo a EBSP en una sola pasada**, desde el inicio del NAL hasta el final. Es imprescindible hacer la conversión sobre el RBSP concatenado y no por separado:
   - Si la cabecera reescrita termina en `00 00` y el primer byte RBSP del payload es `<= 0x03`, debe insertarse un `0x03` exactamente en la unión.
   - Si se copiara el EBSP del payload con sus `0x03` previos, se duplicarían o faltarían bytes de emulación.
   - Si se re-escapea solo la cabecera, se perdería el estado de ceros en la frontera.
5. Validar que la longitud RBSP reconstruida coincide bit a bit con: cabecera nueva + alineación + payload original; y que el payload extraído tras el reparseo es idéntico al original.

### 5.4 Validaciones de compatibilidad

Antes de empalmar, el rewriter debe comprobar y rechazar explícitamente:

- `profile_idc`/`level_idc` distintos entre piezas del mismo asset.
- `chroma_format_idc != 1`, `frame_mbs_only_flag != 1`, `separate_colour_plane_flag != 0`.
- `entropy_coding_mode_flag != 1` (CABAC), `weighted_pred_flag/weighted_bipred_idc` activos, `num_ref_idx` incompatible, B-frames.
- `pic_order_cnt_type` distinto entre piezas, o tipo no soportado.
- `pic_init_qp_minus26` ausente o no ajustable.
- `deblocking_filter_control_present_flag != 1` cuando se requiera `idc=2`.
- PPS/SPS con `pps_id`/`sps_id` no unificables o flags de alto perfil (8x8 transform, scaling matrices) inconsistentes.

## 6. Contrato del motor de edición sobre `mid`

### 6.1 Entrada/salida

- El motor recibe **solo la franja `mid`** decodificada a YUV420p en memoria, frame a frame (o en bloques de 2 s = 48 frames con buffer de atraso permitido).
- Layout de un frame `mid`: plano Y de `W × h_mid`; planos U y V de `(W/2) × (h_mid/2)` (asumiendo `W`, `h_mid` pares; si no, se aplica el redondeo de 4:2:0 documentado).
- `region` se expresa en píxeles lógicos relativos a `mid`: `(x, y, w, h)`, con `0 <= x < x+w <= W` y `0 <= y < y+h <= h_mid`. Para croma, la región efectiva se redondea a coordenadas pares (hacia fuera) para no dejar bordes sin actualizar.
- El motor pinta texto/patrón **solo dentro de `region`**; los píxeles de `mid` fuera de `region` no se modifican intencionadamente. El proceso de recodificación de `mid` puede cambiar la calidad de toda la franja, pero nunca la geometría ni las franjas `top`/`bot`.
- `top` y `bot` **no se decodifican ni recodifican** en el splice; se copian del disco.

### 6.2 Procesamiento por frame o en bloques de 2 s

- **Por frame:** menor latencia; requiere recodificar `mid` frame a frame con estado de referencia GOP (o usar un encoder de streaming que mantenga el GOP).
- **Por bloques de 2 s (48 frames):** modo recomendado para preparar/splicar: se decodifica `mid` del GOP, se aplica overlay en cada frame, se recodifica `mid` completo con los mismos parámetros uniformes y GOP alineado, y se empalma con `top`/`bot` ya preparados. Buffer de atraso permitido: hasta 2 s.
- **Memoria:** un frame `mid` 1080p (1920×64 visible, 4:2:0) ocupa ~184 KB; 48 frames ~8.8 MB. Un GOP completo 1080p YUV420p ocuparía ~142 MiB y **no debe bufferizarse**; por eso el buffer se limita a `mid` o a streaming por frame.

### 6.3 Recodificación de `mid`

El encoder de `mid` (vía `ffmpeg`/`libx264` o wrapper externo) debe usar exactamente los mismos parámetros uniformes de §3, mismo `fps`, `gop`, perfil, nivel, `bf=0`, `ref=1`, deblocking coherente y, si es posible, la misma política de QP/bitrate que en `prepare`, para que el PPS unificado y la reescritura de cabeceras sigan siendo válidos. El bitstream resultante de `mid` se pasa por el rewriter Rust (§5) antes de ensamblar.

### 6.4 Texto dinámico y `{rand10}`

- Las plantillas de texto admiten `{chunk}` (índice global 1-based), `{loop}` (1-based), `{time}` (`MM:SS`) y `{rand10}`.
- `{rand10}` produce exactamente 10 caracteres del alfabeto `A-Z0-9` mediante un PRNG splitmix64 propio, sin dependencias externas. `--rand-seed <u64>` fija una secuencia reproducible; sin semilla se siembra con reloj+PID.
- Cada chunk global consume una cadena nueva, también al repetir con `--loop`. La presencia de `{rand10}` fuerza la expansión por chunk y el camino de streaming aunque `--dynamic-text` esté desactivado.

## 7. Salida y empaquetado

1. **Flujo H.264 Annex B** por `stdout` o archivo `.h264`: SPS/PPS unificado + slices ensambladas en orden `top → mid → bot` para cada frame; audio AAC separado o multiplexado según el modo elegido.
2. **Remux final opcional sin recodificar:** `ffmpeg -c:v copy -c:a copy` a `.flv`, `.mp4` o `.ts`; para RTMP, `ffmpeg -c copy -f flv rtmp://...` (o salida directa si el cliente RTMP soporta Annex B). FFmpeg construye `avcC`/extradata y timestamps a partir de SPS/PPS y del flujo Annex B; no se recodifica vídeo ni audio.
3. **Timestamps:** 24 fps constantes (`1/24`); los GOPs de 48 frames = 2 s; el remux debe preservar la cadencia y la alineación audio/vídeo.
4. **VBV/bitrate:** cada pieza se codifica con presupuesto VBV acotado (CBR o VBR con `maxrate`/`bufsize`); el manifiesto registra el presupuesto por franja y el combinado, y los tests deben validar el flujo final (la suma de VBVs por franja no garantiza automáticamente el VBV del flujo combinado).
5. **Muxer Rust y `--loop-audio`:** `--mux-engine rust` escribe FLV/RTMP en proceso con audio ADTS opcional. `--loop-audio` es opt-in y solo válido con muxer Rust y audio: al EOF ADTS hace seek al inicio del mismo archivo, valida que la `AudioSpecificConfig` coincida, no reemite `AACPacketType=0`, mantiene `next_audio_frame_idx` y DTS globales monótonos y respeta el límite de duración total del vídeo; por defecto está desactivado y sin él el comportamiento no cambia. Ejemplo de granularidad a 44.1 kHz: 431 tramas × 1024 / 44100 ≈ 10.0078 s (no es una duración obligatoria de todos los assets). La salida FLV local con muxer Rust no aplica pacing; RTMP con muxer Rust aplica pacing por defecto (`--no-pacing` lo desactiva).

## 8. Presupuesto de recursos (objetivos a validar)

- Binario Rust estático `musl`, sin dependencias C para el bitstream (RBSP/EBSP/Exp-Golomb/cabecera en Rust puro).
- La codificación/decodificación de `mid`, el remux y el audio pueden delegarse a `ffmpeg`/`libx264` como proceso externo; el presupuesto de 128 MB incluye el proceso `h264-stripe` y, si aplica, el hijo `ffmpeg` medido en los benchmarks.
- Objetivos iniciales de la Ruta 1 (a confirmar en `03-tests-and-benchmarks.md`): memoria pico del splice ≤ 96 MB RSS en 1 vCPU, flujo 720p ≥ 24 fps (tiempo real) y overhead de disco de las tres piezas + audio frente a un MP4 completo ≤ 2×.

## 9. Limitación conocida de la Ruta 1

Cada pieza se codifica como imagen independiente de altura `h_stripe`. Al decodificar el frame combinado, un vector de movimiento vertical de una slice de `top` cerca de su borde inferior podría referenciar filas que en el frame completo pertenecen a `mid` (o requerir interpolación sub-píxel de 6 taps que cruza la costura), mientras el encoder de la pieza las obtuvo por extensión de borde de su propia imagen. Si `mid` cambia, esa predicción cambia y el error puede propagarse por los P-frames del GOP hacia `top`. El mismo riesgo existe en el borde superior de `bot`. Los tests de aislamiento de costura (`03-tests-and-benchmarks.md`) cuantifican este efecto; si aparece drift fuera del margen de 4 px, se activa la Ruta 2 (`04-route2-fallback-plan.md`).
