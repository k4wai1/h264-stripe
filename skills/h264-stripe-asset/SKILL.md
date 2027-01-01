---
name: h264-stripe-asset
description: Convierte un vídeo de entrada en un asset H.264 v2 estándar de h264-stripe (manifest schema_version 2, franjas buffer/editable, audio AAC-LC, sps_pps.h264), lo valida y lo deja listo para splice. Úsala cuando haya que preparar, inspeccionar o verificar un asset v2 y comprobar que no se versionan vídeos, fuentes, binarios, assets ni secretos.
---

# Skill: preparar y entregar un asset H.264 v2 estándar

Procedimiento operativo para tomar un vídeo cualquiera, convertirlo con `h264-stripe prepare` en un asset v2 estándar, validarlo y entregarlo listo para `splice`. No emitas a YouTube/RTMP y no subas a Git vídeos, fuentes, binarios, assets ni secretos (`YT_KEY`).

## 0. Variables y requisitos

Usa un directorio de trabajo **fuera de Git** o ignorado (nunca dentro de rutas versionadas). Ejemplo:

```sh
set -euo pipefail
INPUT="${INPUT:?define INPUT=/ruta/al/video.mp4}"
BIN="${H264_STRIPE_BIN:-./target/debug/h264-stripe}"
WORK="${WORK:-/tmp/opencode/h264-stripe-asset}"
ASSET_DIR="${ASSET_DIR:-$WORK/asset-720p}"
mkdir -p "$WORK"
```

Usa un artefacto CI descargado (en CI se publica en `target/release/h264-stripe`; si usas esa ruta, exporta `H264_STRIPE_BIN=./target/release/h264-stripe`) o, para pruebas locales permitidas, compila con `cargo build --locked` y usa `./target/debug/h264-stripe`. No compiles `release`/`musl` en local: esas builds se ejecutan solo en GitHub Actions.

Comprueba herramientas y binario:

```sh
command -v ffprobe >/dev/null
command -v ffmpeg >/dev/null
if [ ! -x "$BIN" ]; then
  echo "falta $BIN: descarga el artefacto CI o, para pruebas locales permitidas, ejecuta cargo build --locked y usa ./target/debug/h264-stripe" >&2
  exit 1
fi
test -f "$INPUT"
```

## 1. Inspeccionar el vídeo de entrada con ffprobe

```sh
ffprobe -v error -select_streams v:0 \
  -show_entries stream=width,height,r_frame_rate,avg_frame_rate,pix_fmt,nb_frames \
  -of default=noprint_wrappers=1 "$INPUT"

ffprobe -v error -select_streams a:0 \
  -show_entries stream=codec_name,profile,sample_rate,channels,bit_rate \
  -of default=noprint_wrappers=1 "$INPUT" || echo "sin audio"
```

Formato ideal: **1280x720, 24 fps, `yuv420p`, AAC-LC 44.1 kHz estéreo**. `prepare` normaliza automáticamente `fps`/`pix_fmt` y audio (en una pasada si normaliza vídeo; solo audio si el vídeo ya cumple), copia AAC sin recodificar si ya coincide y genera silencio AAC-LC si no hay audio. **No reescala resolución**: si la entrada no es 1280x720 y el consumidor exige el estándar 720p, conviértela antes a 1280x720 (por ejemplo con `ffmpeg -vf scale=1280:720 ...`) o documenta explícitamente la resolución resultante; `prepare` rechaza dimensiones impares.

## 2. Convertir a asset v2 estándar

Un solo comando, con `--total-bitrate-kbps 1800` y `--editable 128:64` de ejemplo:

```sh
"$BIN" prepare \
  --input "$INPUT" \
  --asset-dir "$ASSET_DIR" \
  --editable 128:64 \
  --total-bitrate-kbps 1800 \
  --overwrite
```

Notas:

- `--editable` usa píxeles codificados, múltiplos de 16, ordenados y sin solape; los huecos se rellenan con franjas `buffer`. Cada rango editable recibe un `slot` consecutivo 0, 1, ... en el manifiesto.
- `--editable-weight` (defecto 1.0) es opcional; `--deblock boundary|off` (defecto `boundary` → `idc=2`); `--encoder ffmpeg|x264-patched` (defecto `ffmpeg`).
- Si `$ASSET_DIR` ya existe, `--overwrite` lo recrea. El comando debe terminar con código 0 y mostrar `prepare OK:` en stderr.

## 3. Validar manifest, audio, bitrates, weights y estructura

Valida el asset con el inspector y con un chequeo estructural explícito:

```sh
"$BIN" inspect --asset-dir "$ASSET_DIR"
"$BIN" inspect --asset-dir "$ASSET_DIR" --json >/dev/null
```

Comprobación de audio AAC-LC 44.1 kHz estéreo:

```sh
ffprobe -v error -select_streams a:0 \
  -show_entries stream=codec_name,profile,sample_rate,channels \
  -of default=noprint_wrappers=1 "$ASSET_DIR/audio.aac"
```

Debe mostrar `codec_name=aac`, `profile=LC`, `sample_rate=44100`, `channels=2` (o los valores solicitados en `prepare`).

Validación estructural, recálculo exacto del reparto de bitrates, weights, checksums y ausencia de temporales (Python 3 estándar):

```sh
python3 - "$ASSET_DIR" <<'PY'
import hashlib, json, os, sys
from decimal import Decimal, ROUND_HALF_UP
from pathlib import Path

root = Path(sys.argv[1])
m = json.loads((root / "manifest.json").read_text())

def fail(msg):
    raise SystemExit(f"ERROR: {msg}")

if m.get("schema_version") != 2:
    fail(f"schema_version != 2: {m.get('schema_version')}")
if not isinstance(m.get("total_video_kbps"), int) or isinstance(m.get("total_video_kbps"), bool) or m["total_video_kbps"] <= 0:
    fail("total_video_kbps inválido")
weight_raw = m.get("editable_weight")
if isinstance(weight_raw, bool) or not isinstance(weight_raw, (int, float)):
    fail("editable_weight inválido")
weight_dec = Decimal(str(weight_raw))
if not weight_dec.is_finite() or weight_dec <= 0:
    fail("editable_weight inválido")
scaled_weight = weight_dec * Decimal(1_000_000)
if scaled_weight < 1 or scaled_weight > Decimal("1e12"):
    fail(f"editable_weight fuera de rango útil: {weight_raw}")
W = int(scaled_weight.quantize(Decimal(1), rounding=ROUND_HALF_UP))

for name in ("manifest.json", "audio.aac", "sps_pps.h264"):
    if not (root / name).is_file():
        fail(f"falta {name}")

stripes = m.get("stripes") or []
if not stripes:
    fail("sin franjas")
expected_y = 0
slots = []
seen_slots = set()
rows_buf = 0
rows_edit = 0
for st in stripes:
    role = st.get("role")
    if role not in ("buffer", "editable"):
        fail(f"role inválido en {st.get('id')}: {role}")
    y, h = st.get("y"), st.get("h")
    if not isinstance(y, int) or not isinstance(h, int) or y % 16 or h <= 0 or h % 16:
        fail(f"geometría inválida en {st.get('id')}: y={y} h={h}")
    if y != expected_y:
        fail(f"franja {st.get('id')} no contigua: y={y}, esperado {expected_y}")
    expected_y = y + h
    rows = h // 16
    if role == "editable":
        rows_edit += rows
    else:
        rows_buf += rows
    if st.get("mb_y") != y // 16 or st.get("mb_h") != h // 16:
        fail(f"mb_y/mb_h inconsistentes en {st.get('id')}")
    if st.get("first_mb") != (y // 16) * m["mb_w"]:
        fail(f"first_mb inconsistente en {st.get('id')}")
    vis = min(y + h, m["logical_h"]) - y
    if st.get("visible_h") != vis:
        fail(f"visible_h inconsistente en {st.get('id')}: {st.get('visible_h')} != {vis}")
    if role == "editable":
        if "slot" not in st or not isinstance(st["slot"], int):
            fail(f"editable {st.get('id')} sin slot")
        if st["slot"] in seen_slots:
            fail(f"slot duplicado {st['slot']}")
        seen_slots.add(st["slot"])
        slots.append(st["slot"])
    elif "slot" in st and st["slot"] is not None:
        fail(f"buffer {st.get('id')} no debe tener slot")
    if not isinstance(st.get("bitrate_kbps"), int) or st["bitrate_kbps"] <= 0:
        fail(f"bitrate_kbps inválido en {st.get('id')}")
    f = root / st.get("file", "")
    if not f.is_file():
        fail(f"falta fichero de franja {st.get('file')}")

if expected_y != m["coded_h"]:
    fail(f"franjas cubren 0..{expected_y}, esperado 0..{m['coded_h']}")
if m["coded_h"] % 16 != 0:
    fail(f"coded_h={m['coded_h']} no es múltiplo de 16")
if not slots:
    fail("no hay franjas editables")
if rows_buf + rows_edit != m["coded_h"] // 16:
    fail(f"filas de franjas {rows_buf + rows_edit} != coded_h/16 {m['coded_h'] // 16}")

# Recálculo exacto del reparto real: S=1_000_000, W=round(weight*S),
# T=rows_buf*S+rows_edit*W, per_buf/per_edit con floor, leftover a la primera franja.
S = 1_000_000
T = rows_buf * S + rows_edit * W
if T <= 0:
    fail("peso total de filas es 0")
total = m["total_video_kbps"]
per_buf = 0 if rows_buf == 0 else (total * S) // T
if rows_buf > 0 and per_buf == 0:
    fail("reparto inválido: 0 kbps para filas buffer")
per_edit = 0 if rows_edit == 0 else (total * W) // T
if rows_edit > 0 and per_edit == 0:
    fail("reparto inválido: 0 kbps para filas editables")
computed = []
acc = 0
for st in stripes:
    per = per_edit if st["role"] == "editable" else per_buf
    v = per * (st["h"] // 16)
    if v > 0xFFFFFFFF:
        fail(f"bitrate de franja desborda u32 en {st.get('id')}")
    computed.append(v)
    acc += v
if acc > total:
    fail(f"reparto excede total_video_kbps ({acc} > {total})")
leftover = total - acc
if leftover > 0:
    computed[0] += leftover
    if computed[0] > 0xFFFFFFFF:
        fail("bitrate de la primera franja desborda u32")
if sum(computed) != total:
    fail(f"suma recalculada {sum(computed)} != total_video_kbps {total}")
if any(v <= 0 for v in computed):
    fail("el reparto recalculado deja alguna franja con 0 kbps")
for st, expected in zip(stripes, computed):
    if st["bitrate_kbps"] != expected:
        fail(f"bitrate_kbps de {st.get('id')} no coincide con el reparto: "
             f"{st['bitrate_kbps']} != {expected} (W={W}, rows_buf={rows_buf}, "
             f"rows_edit={rows_edit}, T={T}, per_buf={per_buf}, per_edit={per_edit}, leftover={leftover})")
if sum(st["bitrate_kbps"] for st in stripes) != m["total_video_kbps"]:
    fail(f"suma bitrates {sum(st['bitrate_kbps'] for st in stripes)} != total_video_kbps {m['total_video_kbps']}")
if len(m.get("gops") or []) == 0:
    fail("gops vacío")
if sum(g.get("frame_count", 0) for g in m["gops"]) != m.get("frame_count"):
    fail("gops.frame_count no suma frame_count")
for g in m["gops"]:
    if len(g.get("stripes") or []) != len(stripes):
        fail(f"gop {g.get('index')} no tiene todas las franjas")
    for gs in g["stripes"]:
        if len(gs.get("frames") or []) != g["frame_count"]:
            fail(f"gop {g.get('index')} franja {gs.get('name')} frames != frame_count")

audio = m.get("audio") or {}
if audio.get("file") != "audio.aac" or audio.get("codec") != "aac-lc":
    fail(f"audio inválido en manifest: {audio}")
if audio.get("sample_rate") != 44100 or audio.get("channels") != 2:
    fail(f"audio fuera de estándar: {audio}")
if not isinstance(audio.get("bitrate_kbps"), int) or audio["bitrate_kbps"] <= 0:
    fail("audio.bitrate_kbps inválido")

checksums = m.get("checksums") or {}
if not checksums:
    fail("checksums vacío")
for rel, expected in checksums.items():
    p = root / rel
    if not p.is_file():
        fail(f"checksum de fichero inexistente: {rel}")
    actual = "sha256:" + hashlib.sha256(p.read_bytes()).hexdigest()
    if actual != expected:
        fail(f"checksum no coincide para {rel}")

# Estructura esperada y ausencia de temporales
expected_files = {"manifest.json", "audio.aac", "sps_pps.h264"}
expected_files |= {st["file"] for st in stripes}
actual_files = {str(p.relative_to(root)) for p in root.rglob("*") if p.is_file()}
extra = sorted(actual_files - expected_files)
missing = sorted(expected_files - actual_files)
if missing:
    fail(f"faltan ficheros: {missing}")
if extra:
    fail(f"ficheros inesperados/temporales: {extra}")
if (root / ".prepare-tmp").exists():
    fail("queda .prepare-tmp")

print(f"OK asset v2: {m['logical_w']}x{m['logical_h']}, {len(stripes)} franjas, "
      f"{len(slots)} slot(s), suma bitrate {sum(st['bitrate_kbps'] for st in stripes)} kbps, "
      f"weight={m['editable_weight']}")
PY
```

No deben quedar temporales en `$ASSET_DIR` (`.prepare-tmp`, ficheros `.tmp` ni ficheros ajenos a la estructura esperada).

## 4. Decodificación con FFmpeg sin errores

Decodifica el audio y un splice `noop` del asset (prueba de que el asset está listo para splice) con `ffmpeg -v error`:

```sh
ffmpeg -v error -i "$ASSET_DIR/audio.aac" -f null -

CHECK_H264="$WORK/check-noop.h264"
"$BIN" splice --asset-dir "$ASSET_DIR" --out "$CHECK_H264"
ffmpeg -v error -f h264 -i "$CHECK_H264" -f null -
rm -f "$CHECK_H264"
```

Ambos comandos deben terminar con código 0 y sin salida de error. Si el `splice` noop falla o `ffmpeg` imprime errores/warnings de decodificación, no entregues el asset.

## 5. Comprobar higiene de Git: sin temporales, secretos ni archivos prohibidos

Trabaja solo dentro de los ficheros permitidos por la tarea; el asset y las pruebas deben quedar fuera del árbol versionado o en rutas ignoradas. Comprueba:

```sh
git status --short

# Archivos prohibidos versionados o sin trackear (vídeo, audio, fuentes, binarios, assets)
git ls-files | grep -Ei '\.(mp4|mkv|mov|flv|ts|aac|h264|264|ttf|otf|woff2?|so|o|a|bin|exe)$|(^|/)(assets?|fixtures?)/' && exit 1 || true
git status --porcelain | awk '{print $NF}' | grep -Ei '\.(mp4|mkv|mov|flv|ts|aac|h264|264|ttf|otf|woff2?|so|o|a|bin|exe)$|(^|/)(assets?|fixtures?)/' && exit 1 || true

# Secretos en ficheros versionados y no ignorados: solo se imprimen rutas, nunca contenido;
# ignora placeholders del tipo <clave> y termina con error si hay coincidencias.
secret_pat='BEGIN (RSA|OPENSSH|EC|DSA) PRIVATE KEY|AKIA[0-9A-Z]{16}|YT_KEY[[:space:]]*=[[:space:]]*[^<]'
secret_paths="$(git grep -l -I -E "$secret_pat" -- . || true)"
untracked_paths="$(git ls-files --others --exclude-standard -z | xargs -0 -r grep -l -I -E "$secret_pat" 2>/dev/null || true)"
if [ -n "$secret_paths$untracked_paths" ]; then
  printf '%s\n' "$secret_paths" "$untracked_paths" | sed '/^$/d' >&2
  echo "ERROR: posibles secretos detectados en los archivos listados (no se muestra su contenido)" >&2
  exit 1
fi
```

No debe aparecer ningún vídeo, fuente TTF/OTF, binario, asset, temporal ni valor secreto (`YT_KEY` u otro). Una mención documental o un placeholder como `YT_KEY=<clave>` no es un secreto, pero cualquier valor real sí debe eliminarse. No hagas commit ni push; el orquestador revisa. No ejecutes `scripts/live_test_yt.sh` ni envíes nada a YouTube/RTMP.

## 6. Entregar resultado listo para splice

Entrega al orquestador:

- Ruta del asset fuera de Git (`$ASSET_DIR`) y resumen de `manifest.json`: `schema_version: 2`, resolución lógica/codificada, `frame_count`, `fps`, `gop`, lista de franjas con `role`/`y`/`h`/`slot`/`bitrate_kbps` y suma exacta `total_video_kbps`, `editable_weight`, audio (`aac-lc`, 44100 Hz, 2 canales, `bitrate_kbps`).
- Resultado de `inspect`, validación estructural, `ffprobe` de audio, decodificación `ffmpeg -v error` y comprobación de Git.
- Ejemplo exacto de splice para el consumidor (sin ejecutarlo contra YouTube), por ejemplo:

```sh
"$BIN" splice \
  --asset-dir "$ASSET_DIR" \
  --out "$WORK/salida.flv" \
  --slot 0:'TEXTO DE EJEMPLO' \
  --slot-box 0:40:1200 \
  --marquee-hold-ms 3000 --marquee-speed-px 2 \
  --mux-audio --mux-engine rust
```

Recuerda que `--slot` usa el `idx` del campo `slot` de la franja editable (v2) o el ordinal editable (v1), que `--slot-box idx:x:w` recorta `[x, x+w)` y que el marquee avanza con el frame global (no se reinicia por chunk ni por `--loop`). Sin `--font` se usa el fallback bitmap ASCII 8x16; con `--font` las fuentes son externas y no deben añadirse al repositorio.
