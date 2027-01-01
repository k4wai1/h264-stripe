# Experimento `exp/mid-rc-tuning` — sintonía RC/preset SOLO para `mid`

## Estado

- Rama: `exp/mid-rc-tuning`
- Base exacta: `081e8f2b2233e05e664489f90efadc0ee0751b44` (`v0.1.0-live-ok`)
- Implementación Rust/CLI y scripts de medición: incluidos en esta rama.
- Workflow CI común: `.github/workflows/exp-build.yml` (idéntico byte a byte en las tres ramas `exp/**`).
- **Validación local serializada: PENDIENTE** (la ejecuta el orquestador; este informe no inventa resultados ni recomienda ganador).

## 1. Diseño

### 1.1 Alcance y CLI

Se añaden dos opciones a `h264-stripe splice`, aplicables **solo** a la recodificación de la franja `mid`:

- `--mid-preset <medium|faster|veryfast|superfast>` — por defecto, el `preset` del manifiesto del asset.
- `--mid-rc-lookahead <N>` — entero `>= 0`; por defecto `40` (`encoder::RC_LOOKAHEAD` actual).

`top` y `bot` no se recodifican en `splice` (modos `noop`, `text`, `blink`, streaming y no streaming): se reutilizan sus slices del asset y solo se reescriben cabeceras. Los flags no alteran `prepare` ni los parámetros de `top`/`bot`.

### 1.2 Parámetros estructurales y orden

En `X264EncodeConfig::args`, después de `--preset <mid-preset>` se mantienen, en este orden, los parámetros estructurales derivados del asset/manifiesto:

`--profile high`, `--level <manifest.level>`, `--bframes 0`, `--ref 1`, `--no-weightb`, `--weightp 0`, `--no-mbtree`, `--scenecut 0`, `--keyint <gop>`, `--min-keyint <gop>`, `--no-open-gop`, `--slices 1`, `--chroma-qp-offset 0`, `--8x8dct`, `--cabac`, `--rc-lookahead <N>`, deblock del manifiesto, `--strict-vertical-bounds`; después van los parámetros de tasa (`--crf`/`--bitrate`) y `-o <out> -`.

El deblock no se fuerza de forma independiente del manifiesto:

- `deblock_idc = 1` (`--no-deblock` / `--deblock off` en `prepare`): se emite `--no-deblock` y no `--deblock`.
- `deblock_idc = 2` (por defecto): se emite `--deblock 0:0`.

En la ruta `ffmpeg`/`libx264` de `mid`, `-x264-params` incluye además `rc-lookahead=<N>`, `deblock=0,0` para `idc=2` o `no-deblock=1` para `idc=1`, preservando la semántica del manifiesto.

### 1.3 Compatibilidad SPS/PPS y `slice_qp_delta`

La compatibilidad SPS/PPS es **semántica**: se valida con `validate_sps_compatible` y `validate_pps_compatible` (perfil, nivel, flags de cabecera, geometría, CABAC, deblocking, `chroma_qp_index_offset`, etc.) y con el ensamblado/decodificación reales; no se exige igualdad byte a byte del SPS/PPS entre chunks o respecto al asset. El ensamblador ya rechaza cambios de SPS/PPS entre chunks de `mid` y valida cada chunk contra el SPS/PPS unificado.

No se ha cambiado `slice_qp_delta`: `rewrite_slice` conserva la regla existente (`slice_qp_delta + pic_init_qp_pieza - pic_init_qp_unificado`) y no hay evidencia experimental que justifique tocarla. Cualquier cambio futuro deberá documentarse con una prueba que demuestre necesidad.

### 1.4 Tests unitarios añadidos

En la librería (ejecutados por `cargo test --locked --lib` del CI):

- Parsing de `--mid-preset` (cuatro valores válidos, rechazo de otros) y `--mid-rc-lookahead` (`0`, `5`, `40`, rechazo de negativos/no enteros).
- Defaults de `mid`: preset del manifiesto y `rc-lookahead=40`; overrides efectivos solo para `mid`.
- Orden de argumentos de `X264EncodeConfig`: todos los estructurales después de `--preset` y antes de tasa/salida, incluyendo `--strict-vertical-bounds`.
- Preservación de deblock del manifiesto en `X264EncodeConfig` (`idc=2` → `--deblock 0:0` sin `--no-deblock`; `idc=1` → `--no-deblock` sin `--deblock`) y en `-x264-params` de la ruta FFmpeg.

## 2. Matriz prevista (ejecución local y serializada por el orquestador)

### 2.1 Cribado corto (720p, 10 s = 240 frames)

Asset por defecto **de solo lectura**: `benchmarks/work/yt_lite/asset` (symlink al asset base; manifiesto con `bitrate_kbps=980`, `deblock_idc=2`, `preset=medium`, `encoder=x264-patched`). No se crea ni escribe ningún asset 720p nuevo salvo petición explícita (`--fixture` o `--asset-dir`). Si se pasa `--asset-dir` explícito debe existir con manifiesto y no se modifica; si se pasa `--fixture` explícito se prepara un asset derivado bajo `benchmarks/work/exp_mid/assets/` con `--bitrate 980` usando `--prepare-bin` (por defecto el binario experimental).

Modo de salida aprobado (idéntico a la base) en rendimiento y validación de aislamiento:

`--mode text --region 0,16,480,32 --text 'EN VIVO · #{chunk} · {time}' --text-bg transparent --dynamic-text --deblock-idc2`

Repeticiones por caso: `3` (configurable con `--reps`). Orden serial:

| preset | rc-lookahead |
|---|---|
| medium | 40 (baseline) |
| medium | 20 |
| medium | 10 |
| medium | 5 |
| medium | 0 |
| faster | 10 |
| faster | 0 |
| veryfast | 10 |
| veryfast | 0 |
| superfast | 0 (solo si es compatible; si falla SPS/PPS/ensamblado/decodificación se marca `INCOMPATIBLE` y se omite) |

### 2.2 Fase larga (720p, 120 s = 2880 frames, `--loop 12`)

Solo baseline (`medium:40`) y los **dos finalistas** elegidos a partir del cribado, en serie. Repeticiones configurables (por defecto `1`; hay 60 chunks de 48 frames por pasada para las estadísticas de `encode_ms`/`chunk_kbps`).

### 2.3 Confirmación rápida 1080p (1920x1080, 10 s = 240 frames)

Solo los dos finalistas, en serie. Asset 1080p por defecto preparado desde `fixtures/stress_motion_1080p_10s.mp4` (`stripe_y=128`, `stripe_h=64`, `deblock_idc=2`, `--bitrate 980`, mismas opciones estructurales) bajo `benchmarks/work/exp_mid/assets/`; puede generarse con `--prepare-bin <binario-base>` si el orquestador quiere prepararlo con el binario base. También admite `--asset-dir-1080` / `--fixture-1080` explícitos.

### 2.4 Métricas exigidas y cómo se miden

- **encode_ms**: mediana, p95 y máximo de los `encode_ms` por chunk emitidos por `--telemetry` (todos los chunks de todas las repeticiones).
- **RSS y PSS**: muestreo simultáneo cada 5 ms del árbol de procesos (`h264-stripe` + `ffmpeg` + `x264`) y de los procesos `x264` por separado, leyendo `/proc/<pid>/status` (`VmRSS`) y `/proc/<pid>/smaps_rollup` (`Pss`); se guardan picos y snapshot del pico de árbol/x264 en el JSON.
- **CPU**: `(utime + stime) / wall * 100` del árbol de procesos con `CLK_TCK` real; se reporta mediana y máximo.
- **chunk_kbps**: mínimo, máximo y desviación estándar poblacional de los `chunk_kbps` por chunk.
- **PSNR/SSIM de `mid` sin texto frente a `mid` original**: pasada explícita sin texto con los mismos flags x264 estructurales y de deblock (`--mode text --text '' --text-bg transparent --deblock-idc2`, sin `--dynamic-text`, para no usar texto vacío con plantilla dinámica); crop de la franja `mid` en esa salida frente a `asset/mid.h264`, primeros 240 frames, filtros `psnr` y `ssim` de FFmpeg. Se documenta la diferencia: no pinta texto y omite `--dynamic-text`; el resto de flags estructurales (preset/lookahead/bitrate/deblock) coinciden con la salida aprobada.
- **Saltos de luminancia en y=127/128 e y=191/192 frente a `noop`**: sobre la salida de aislamiento real (transparent+dynamic), para cada frame se calcula el salto vertical `Y[y+1]-Y[y]` en ambas filas, salida y `noop`, y se reporta `max_abs` y media de `|salto_salida - salto_noop|` (más diferencia máxima de píxel en esas filas).
- **Crops comparativos**: PNG por frame representativo (0, 47, 120) para `noop`, `mid sin texto` (`quality_notx`), `mid con texto` (aislamiento real) y `mid` original: costura superior, costura inferior y franja `mid` completa.
- **`ffmpeg -v error` limpio**: decodificación completa de `noop`, salida sin texto, salida de validación con texto y salida de rendimiento; se exige código 0 y stderr vacío.
- **Cero exacto en 8 zonas Y/C sobre 240 frames**: comparación `noop` vs salida de aislamiento real (transparent+dynamic) en `top_guard_Y`, `top_strict_Y`, `top_guard_C`, `top_strict_C`, `bot_guard_Y`, `bot_strict_Y`, `bot_guard_C`, `bot_strict_C`; definición equivalente a `validate_iso.py` y se exige `mse=0` en todos los frames y planos (equivalente a `max_abs=0` exacto).
- **Procedencia de `noop` y binarios**: por defecto cada ejecución genera su `noop` con el mismo binario experimental y lo registra con metadatos (SHA-256 del binario y del manifiesto del asset); si se reutiliza un `noop` existente se verifica que corresponda al mismo binario y asset. El orquestador puede pasar `--noop` explícito (y `--noop-1080` en la fase 1080p) para comparar contra un `noop` de la base; en ese caso se registra como explícito y se guarda su SHA-256. `metrics.json` registra SHA-256 del binario `h264-stripe`, del `noop`, del manifiesto del asset y de x264.

## 3. Scripts y comandos

Scripts versionables (no ejecutados por el subagente):

- `scripts/exp_mid_rc_tuning.py` — motor de medición serial (`measure`, `screen`, `final`).
- `scripts/exp_mid_rc_screen.sh` — cribado corto.
- `scripts/exp_mid_rc_final.sh` — fase 120 s + confirmación 1080p.

Variables/opciones habituales: `H264_STRIPE_BIN` (por defecto `target/release/h264-stripe`), `X264_BIN` (por defecto `bin/x264-stripe-enc`), `WORK_DIR` (por defecto `benchmarks/work/exp_mid`). Los scripts verifican el SHA-256 esperado de x264 antes de ejecutar. La ejecución es **estrictamente serial** (sin paralelizar casos ni repeticiones).

Comandos previstos (el orquestador ejecuta en local, en serie, sin paralelizar; usar explícitamente el binario del artefacto CI, x264 y el asset base de solo lectura):

```bash
# Cribado corto: 10 casos x 3 repeticiones, 720p 10 s, en serie
scripts/exp_mid_rc_screen.sh \
  --bin benchmarks/work/exp_mid/ci-bin/h264-stripe \
  --x264-bin bin/x264-stripe-enc \
  --asset-dir benchmarks/work/yt_lite/asset \
  --reps 3

# Fase larga 120 s (baseline + 2 finalistas) y confirmación 1080p, en serie.
# Sustituir los finalistas por los elegidos tras el cribado.
# Para comparar contra un noop de la base: añadir --noop <noop_base.h264>
# (y --noop-1080 <noop_base_1080.h264> para la confirmación 1080p).
# Para preparar el asset 1080p con el binario base: añadir
# --prepare-bin <ruta-binario-base> (si no se indica, usa el binario experimental).
scripts/exp_mid_rc_final.sh \
  --bin benchmarks/work/exp_mid/ci-bin/h264-stripe \
  --x264-bin bin/x264-stripe-enc \
  --asset-dir benchmarks/work/yt_lite/asset \
  --baseline medium:40 \
  --finalist medium:10 \
  --finalist faster:10 \
  --reps 1 --confirm-reps 1
```

Cada caso escribe `metrics.json` (con SHA-256 de binario, noop, manifiesto y x264), `crops/*.png` y los resúmenes quedan en `summary.md`/`summary.json` bajo el directorio de salida (`benchmarks/work/exp_mid/...`, ignorado por git).

## 4. CI y artefacto

Workflow común `.github/workflows/exp-build.yml`: test `--lib` y build `--release` estático musl en Alpine, `strip`, comprobación `file`/`ldd`, `SHA256SUMS` y artefacto `h264-stripe-musl`.

Comandos previstos tras push de la rama:

```bash
gh run list --branch exp/mid-rc-tuning --workflow exp-build
gh run watch <run-id> --exit-status
gh run view <run-id> --log-failed

# Si verde: descarga y verificación del artefacto
mkdir -p benchmarks/work/exp_mid/ci-bin
gh run download <run-id> --dir benchmarks/work/exp_mid/ci-bin --name h264-stripe-musl
sha256sum benchmarks/work/exp_mid/ci-bin/h264-stripe
cat benchmarks/work/exp_mid/ci-bin/SHA256SUMS
file benchmarks/work/exp_mid/ci-bin/h264-stripe
ldd benchmarks/work/exp_mid/ci-bin/h264-stripe || true
```

- Run `53154804867` (commit CI `93346bf587f75cae098487796b0905e199d3a60a`, conclusión `success`, workflow `exp-build`).
- Artefacto `h264-stripe-musl` (`h264-stripe`): SHA-256 `f1d986079cf7b9d7ce0b1a76b63026b4781bace6637980acd9ea2f3c9eb95a2a`, tamaño `1024808` bytes, `ELF 64-bit LSB pie executable, x86-64, static-pie linked, stripped`. El run correctivo posterior de esta rama se verifica y registra al descargar su artefacto en `benchmarks/work/exp_mid/ci-bin/`.

## 5. Hashes de referencia

| Elemento | SHA-256 / commit |
|---|---|
| Base `v0.1.0-live-ok` | `081e8f2b2233e05e664489f90efadc0ee0751b44` |
| Commit x264 | `0480cb05fa188d37ae87e8f4fd8f1aea3711f7ee` |
| Binario x264 esperado (`bin/x264-stripe-enc`) | `5b7dad2e05877ebca20bc54989a0639a5a544923076a2d29ecf62c81c126df64` |
| Parche `patches/x264-strict-vertical-bounds.patch` | `584fef60abcf44895ddc946cc88affde04387cfed12bd72f2c177ad6e9739920` |
| Artefacto CI `h264-stripe-musl` (run `53154804867`, commit `93346bf`) | `f1d986079cf7b9d7ce0b1a76b63026b4781bace6637980acd9ea2f3c9eb95a2a` (1024808 bytes) |

## Validación local serializada: PENDIENTE

El orquestador completará aquí los resultados reales del cribado, la fase de 120 s y la confirmación 1080p, sin ejecutar mediciones en paralelo y sin asumir un ganador hasta tenerlas.
