# Experimento `exp/mid-rc-tuning` — sintonía RC/preset SOLO para `mid`

## Estado

- Rama: `exp/mid-rc-tuning`
- Base exacta: `081e8f2b2233e05e664489f90efadc0ee0751b44` (`v0.1.0-live-ok`)
- Implementación Rust/CLI y scripts de medición: incluidos en esta rama.
- Workflow CI común: `.github/workflows/exp-build.yml` (idéntico byte a byte en las tres ramas `exp/**`).
- Corrección PPS/chroma QP y agrupación por hashes aplicada en esta rama; fallos previos del smoke y su causa/corrección quedan documentados en §1 y §2.
- **Validación local serializada: COMPLETADA** (cribado completo, fase 120 s, confirmación 1080p y emisión FLV local 120 s; ver §3). Perfil recomendado: **VERYFAST:10**.
- **Emisión FLV local 120 s: COMPLETADA** (§3.5). **YouTube/RTMP real: no evaluado**; no se declara validada la emisión a YouTube/RTMP.

## 1. Resultados reales del smoke local (run `screen-smoke-1`, commit `a775ca7`, antes de esta corrección)

Asset base de solo lectura `benchmarks/work/yt_lite/asset` (`bitrate_kbps=980`, `deblock_idc=2`, `preset=medium`, `x264-patched`), binario CI `f1d986079cf7b9d7ce0b1a76b63026b4781bace6637980acd9ea2f3c9eb95a2a`, 1 repetición, 720p 10 s (240 frames), modo aprobado `--mode text --region 0,16,480,32 --text 'EN VIVO · #{chunk} · {time}' --text-bg transparent --dynamic-text --deblock-idc2`:

- `medium` la=40/20/10/5/0: **OK**, 8/8 zonas Y/C en cero exacto, decodificación `ffmpeg -v error` limpia.
- `faster` la=10/0 y `veryfast` la=10/0: **ERROR rc=3** — `PPS: chroma_qp_index_offset difiere`.
- `superfast` la=0: **INCOMPATIBLE** — mismo error `PPS: chroma_qp_index_offset difiere`.

Hashes SHA-256 de las salidas reales del smoke (idénticos en las cinco variantes `medium`):

| variante | `perf_live.h264` SHA-256 | `quality_notx.h264` SHA-256 |
|---|---|---|
| medium:40 / 20 / 10 / 5 / 0 | `68c58d7e4129711a3d390a6dad4a183b29d37e0b361a30071fb88b85114688d1` | `d1158c4a9081ee92d4efbdb1ce8b1838cc56fb6954b91332148e25c0ddcc2b51` |

Las cinco variantes `medium` dieron también los mismos `chunk_kbps` (min/max/σ = `1476.0/2210.8/339.71`), PSNR `72.752128` y SSIM `0.999984`; solo cambió `encode_ms` por ruido de medición. `validate_text.h264` también coincide con `perf_live.h264` en las cinco (`68c58d7e...`).

## 2. Causa raíz del fallo PPS y corrección

### 2.1 PPS reales y PPS unificado

El PPS unificado del asset base (`sps_pps.h264`, sha256 `e0fb314287909c0f42bea62746d01c4dd7d546c181042e3341bb4344ff3e6056`) y el PPS real generado por x264 con los args de `X264EncodeConfig` (sonda de 1 frame 1280x64, sin benchmark) tienen:

| fuente | `chroma_qp_index_offset` | `second_chroma_qp_index_offset` |
|---|---:|---:|
| asset `sps_pps.h264` (base medium) | -2 | -2 |
| x264 `medium` la=40 (args previos) | -2 | -2 |
| x264 `faster` la=10 (args previos) | 0 | 0 |
| x264 `veryfast` la=10 (args previos) | 0 | 0 |
| x264 `superfast` la=0 (args previos) | 0 | 0 |

Resto de campos SPS/PPS relevantes idénticos al asset en las cuatro variantes: SPS profile 100, constraints 0, level 32, chroma_format 1, POC type 2, max_num_ref_frames 1, direct_8x8_inference 1; PPS CABAC 1, ref0/ref1 0, weighted_pred 0, weighted_bipred 0, pic_init_qp_minus26 0, deblocking_filter_control 1, constrained_intra 0, redundant_pic_cnt 0, transform_8x8 1. Por eso el validador fallaba primero en `chroma_qp_index_offset` (y habría fallado igualmente en `second_chroma_qp_index_offset`).

Causa concreta en el código de x264 (`common/base.c`, `encoder/encoder.c`, `encoder/set.c`): el default es `b_psy=1`, `f_psy_rd=1.0`, `f_psy_trellis=0`; en `x264_validate_parameters`:

- `mb.i_psy_rd = subpel_refine >= 6 ? FIX8(f_psy_rd) : 0`
- si `i_psy_rd != 0`, `analyse.i_chroma_qp_offset -= (f_psy_rd < 0.25 ? 1 : 2)`

`medium` usa `subpel_refine=7`, por lo que resta 2 al `--chroma-qp-offset 0` y escribe `-2`. `faster` (4), `veryfast` (2) y `superfast` (1) tienen `subpel_refine < 6`, no aplican ese ajuste y escriben `0`. Además `x264_pps_write` escribe el mismo `i_chroma_qp_index_offset` en el campo principal y en el segundo offset de chroma; por eso ambos pasan de `-2` a `0`.

### 2.2 Corrección de args sin debilitar validadores

- `X264EncodeConfig` lleva ahora `chroma_qp_offset` (valor CLI) y `mid_chroma_qp_offset_cli` calcula el CLI necesario para que el PPS final de x264 coincida con el PPS unificado: `cli = unified.chroma_qp_index_offset - x264_preset_chroma_qp_adjust(preset)`, con `medium => -2`, `faster/veryfast/superfast => 0`.
- Para el asset base (`-2`): `medium` sigue emitiendo `--chroma-qp-offset 0` (comportamiento baseline intacto) y `faster/veryfast/superfast` emiten `--chroma-qp-offset -2`, con lo que su PPS final es `-2/-2` como el asset. La misma compensación se aplica a `chroma-qp-offset=` en la ruta FFmpeg/libx264.
- Si el PPS unificado tiene `chroma_qp_index_offset != second_chroma_qp_index_offset` o valores fuera del rango que x264 puede escribir (`[-12,12]` final, `[-32,32]` CLI), `mid_chroma_qp_offset_cli` devuelve error explícito: no se fuerza una salida inválida.
- `validate_sps_compatible`, `validate_pps_compatible` y `rewrite_slice` no se han relajado ni ocultado; `slice_qp_delta` sigue sin cambios.
- Sonda real con los args compensados: `faster` la=10/0, `veryfast` la=10/0 y `superfast` la=0 producen PPS `chroma_qp_index_offset=-2`, `second_chroma_qp_index_offset=-2` (idéntico al asset base), por lo que los cuatro presets son compatibles semánticamente con este asset. El smoke/splice real completo posterior al fix se registra en §3.

### 2.3 Por qué `rc-lookahead` no cambia el bitstream con `--no-mbtree`

Con `--no-mbtree` (`rc.b_mb_tree=0`), `bframes=0`, `scenecut=0`, `threads=1` y ABR `--bitrate 980` sin VBV (`maxrate`/`bufsize` no definidos):

- `encoder.c` solo aumenta `frames.i_delay` con `rc.i_lookahead` si `b_mb_tree || i_vbv_buffer_size`; con ambos a 0 no hay delay de lookahead.
- `lookahead.c` desactiva `b_analyse_keyframe` salvo `b_mb_tree` o VBV; `slicetype.c` usa el lookahead para MB-tree y VBV; `ratecontrol.c` usa `rc_lookahead` en VBV y en lectura de stats con MB-tree/VBV.
- En consecuencia x264 no usa `rc-lookahead` para decidir el bitstream en esta configuración; el smoke lo confirma empíricamente con SHA-256 idénticos en `medium` la=40/20/10/5/0 (y x264 ni siquiera imprime `rc_lookahead` en el log de parámetros cuando no hay MB-tree/VBV).

Por tanto no se debe gastar la fase de 120 s en variantes `medium` con distinto lookahead; el orquestador debe elegir finalistas de grupos de bitstream distintos (ver §5.4 y §6).

## 3. Validación local serializada completa (post-fix)

Ejecutada por el orquestador, en serie, con el binario CI de esta rama (`ab23c14f08dee09a1317a22dbfb3209a5914235967f6eca3c73a4ca1242ce167`; commit CI `7ec187c`, run `53157821030`) y el asset base de solo lectura `benchmarks/work/yt_lite/asset` (`bitrate_kbps=980`, `deblock_idc=2`). x264 esperado: `5b7dad2e05877ebca20bc54989a0639a5a544923076a2d29ecf62c81c126df64`. Los fallos previos del smoke y su causa/corrección quedan documentados en §1 y §2.

### 3.1 Cribado completo (720p, 240 frames, 3 repeticiones)

Artefacto: `benchmarks/work/exp_mid/screen-full-3/summary.md`. **Las 10 configuraciones: OK, decodificación `ffmpeg -v error` limpia y 8/8 zonas Y/C en cero exacto sobre 240 frames.**

| preset | la | grupo | encode_ms mediana | PSNR mid | SSIM mid | decode | 8 zonas 240f |
|---|---:|---|---:|---:|---:|---|---|
| medium | 40 | G1 | 502.0 | 72.752128 | 0.999984 | sí | 8/8 OK |
| medium | 20 | G1 | 588.2 | 72.752128 | 0.999984 | sí | 8/8 OK |
| medium | 10 | G1 | 602.3 | 72.752128 | 0.999984 | sí | 8/8 OK |
| medium | 5 | G1 | 534.6 | 72.752128 | 0.999984 | sí | 8/8 OK |
| medium | 0 | G1 | 568.1 | 72.752128 | 0.999984 | sí | 8/8 OK |
| faster | 10 | G2 | 436.8 | 72.143198 | 0.999980 | sí | 8/8 OK |
| faster | 0 | G2 | 442.4 | 72.143198 | 0.999980 | sí | 8/8 OK |
| veryfast | 10 | G3 | 363.7 | 70.719595 | 0.999973 | sí | 8/8 OK |
| veryfast | 0 | G3 | 365.7 | 70.719595 | 0.999973 | sí | 8/8 OK |
| superfast | 0 | G4 | 295.2 | 70.190728 | 0.999966 | sí | 8/8 OK |

Grupos bitstream-idénticos del cribado (SHA-256 en `screen-full-3/summary.md`):

| grupo | miembros | perf_live.h264 SHA-256 | quality_notx.h264 SHA-256 |
|---|---|---|---|
| G1 | medium:40/20/10/5/0 | `68c58d7e4129711a3d390a6dad4a183b29d37e0b361a30071fb88b85114688d1` | `d1158c4a9081ee92d4efbdb1ce8b1838cc56fb6954b91332148e25c0ddcc2b51` |
| G2 | faster:10/0 | `2e72de675120348a1af57370d6ae3ca6edee9d026e9d7931ea25d6b8a7e1eeba` | `9d38945e4b484f6bd612179c470acd887d263aeea745eb8b12dd33168cd41f1a` |
| G3 | veryfast:10/0 | `d5d7ee6e60927f597511dda3267508630f3b04907f6865dc526b87c7c1cc5e75` | `bd0683622f6ef4ae18bf61abb04d203b63e919d5848c4c26840172bd8a5f04e9` |
| G4 | superfast:0 | `b9eeb2c376c3eabe8df04662a452f07d49a2aa66c3ce9e7f667c57e2aa1031c3` | `de2284c5d9d241ffca5ed635feeee189f6ab0c48320fc4d449d088f8cd7755c0` |

### 3.2 Fase de 120 s (720p, `--loop 12`, 2880 frames)

Artefacto: `benchmarks/work/exp_mid/final-1/summary.md`. **Las tres configuraciones: decode OK y 8/8 zonas Y/C en cero exacto.**

| preset | la | wall_s | encode_ms med/p95/max | vídeo mean kbps | chunk_kbps max | PSNR mid | SSIM mid | RSS x264/árbol MB | PSS árbol MB | decode | 8 zonas |
|---|---:|---:|---|---:|---:|---:|---:|---|---:|---|---|
| medium | 40 | 30.443 | 508.4 / 652.1 / 827.2 | 1795.83 | 2235.1 | 72.752128 | 0.999984 | 6.2 / 61.0 | 57.2 | sí | 8/8 OK |
| veryfast | 10 | 23.945 | 386.0 / 581.4 / 716.5 | 1825.973 | 2266.7 | 70.719595 | 0.999973 | 6.2 / 61.1 | 57.2 | sí | 8/8 OK |
| superfast | 0 | 18.448 | 291.7 / 415.9 / 887.2 | 1913.455 | 2381.4 | 70.190728 | 0.999966 | 6.2 / 61.0 | 57.2 | sí | 8/8 OK |

Hashes de salida de la fase 120 s: medium:40 `perf_live=4060b318225464a4574daeccb07e7cd865a128d89cfb98dbb2d48fece9d9d633`, `quality_notx=d1158c4a9081ee92d4efbdb1ce8b1838cc56fb6954b91332148e25c0ddcc2b51`; veryfast:10 `perf_live=15f808406a38eb60d93e0b631e4bacc61f09e160be9be5c5e2a7186e28a4f62b`, `quality_notx=bd0683622f6ef4ae18bf61abb04d203b63e919d5848c4c26840172bd8a5f04e9`; superfast:0 `perf_live=7726c9f41ab2c3429b0d55d5f7b9e240c55d3c42de47ac3474a9ce0c70ff6f07`, `quality_notx=de2284c5d9d241ffca5ed635feeee189f6ab0c48320fc4d449d088f8cd7755c0`.

### 3.3 Confirmación 1080p (1920x1080, 240 frames)

Artefacto: `benchmarks/work/exp_mid/final-1/summary.md`. **Ambos finalistas: decode OK y 8/8 zonas Y/C en cero exacto.**

| preset | la | encode_ms med/max | chunk_kbps max | PSNR mid | SSIM mid | decode | 8 zonas |
|---|---:|---|---:|---:|---:|---|---|
| veryfast | 10 | 375.6 / 868.0 | 2468.7 | 71.297144 | 0.999977 | sí | 8/8 OK |
| superfast | 0 | 368.5 / 526.5 | 2591.6 | 70.607347 | 0.999971 | sí | 8/8 OK |

### 3.4 Recomendación del orquestador

**VERYFAST:10 como perfil ganador equilibrado.** `superfast:0` tiene menor mediana de `encode_ms`, pero peor PSNR (`70.190728` vs `70.719595` en 720p; `70.607347` vs `71.297144` en 1080p), mayores picos de chunk (`2381.4` vs `2266.7` kbps en 120 s; `2591.6` vs `2468.7` kbps en 1080p) y `video mean=1913.455 kbps`; sumando AAC ~161 kbps supera ~2.07 Mbps y viola el objetivo ~1.85–2.0 Mbps. `veryfast:10` tiene `video mean=1825.973 kbps`; con AAC ~161 kbps queda ~1.987 Mbps, dentro del objetivo.

La emisión FLV local 120 s de `veryfast:10` se valida en §3.5; **YouTube/RTMP real no ha sido evaluado** y no se declara validado.

### 3.5 Validación live FLV local 120 s (veryfast:10, `--loop 12`)

Artefacto: `benchmarks/work/exp_mid/live-veryfast-120s/` (`validation.log`, `ffmpeg.log`, `telemetry.log`, `SHA256SUMS`, `dryrun_120s.flv`). Pipeline: `splice` con `veryfast:10` / `la=10` + `FFmpeg -re -f h264 -r 24` + AAC continuo, `-c:v copy -c:a copy`, 120 s. Binario medido `ab23c14f08dee09a1317a22dbfb3209a5914235967f6eca3c73a4ca1242ce167`; x264 esperado `5b7dad2e05877ebca20bc54989a0639a5a544923076a2d29ecf62c81c126df64`.

- `validation.log`: decode stderr vacío; duración `120.001 s`; tamaño `29,944,192` bytes; bitrate `1,996,262 bps` (`1.996 Mbps`); `60` keyframes exactos `0..118 s` cada `2.000 s`; `2880` paquetes de vídeo; `60` chunks con `encode_ms` mediana `326.2`, máx `569.9`; vídeo medio `1826.0 kbps`.
- Memoria: RSS Rust spread `0.04` / drift `+0.02` MB; RSS x264 spread `1.00` / drift `+0.00` MB; RSS decoder spread `0.44` / drift `+0.22` MB.
- Ritmo: wall `120.647556 s`, speed `0.995x`, fps `23.87`. Resultado: `VALIDACIÓN DRY-RUN OK`. `ffmpeg.log`: `0` bytes.
- FLV SHA-256: `910749b4356b583b5b84acecbb4c02d24cdcb3654c3db9cc1d3f23b05f51df42`.

La emisión **FLV local** queda **COMPLETADA**. **YouTube/RTMP real no ha sido evaluado** y no se declara validado.

## 4. Diseño

### 4.1 Alcance y CLI

Se añaden dos opciones a `h264-stripe splice`, aplicables **solo** a la recodificación de la franja `mid`:

- `--mid-preset <medium|faster|veryfast|superfast>` — por defecto, el `preset` del manifiesto del asset.
- `--mid-rc-lookahead <N>` — entero `>= 0`; por defecto `40` (`encoder::RC_LOOKAHEAD` actual).

`top` y `bot` no se recodifican en `splice` (modos `noop`, `text`, `blink`, streaming y no streaming): se reutilizan sus slices del asset y solo se reescriben cabeceras. Los flags no alteran `prepare` ni los parámetros de `top`/`bot`.

### 4.2 Parámetros estructurales y orden

En `X264EncodeConfig::args`, después de `--preset <mid-preset>` se mantienen, en este orden, los parámetros estructurales derivados del asset/manifiesto:

`--profile high`, `--level <manifest.level>`, `--bframes 0`, `--ref 1`, `--no-weightb`, `--weightp 0`, `--no-mbtree`, `--scenecut 0`, `--keyint <gop>`, `--min-keyint <gop>`, `--no-open-gop`, `--slices 1`, `--chroma-qp-offset <CLI compensado>`, `--8x8dct`, `--cabac`, `--rc-lookahead <N>`, deblock del manifiesto, `--strict-vertical-bounds`; después van los parámetros de tasa (`--crf`/`--bitrate`) y `-o <out> -`.

El `--chroma-qp-offset` CLI no es siempre 0: se calcula como `unified.chroma_qp_index_offset - x264_preset_chroma_qp_adjust(preset)` para que el PPS final de x264 coincida con el PPS unificado (con el asset base `-2`: medium → CLI `0`, faster/veryfast/superfast → CLI `-2`). Ver §2.

El deblock no se fuerza de forma independiente del manifiesto:

- `deblock_idc = 1` (`--no-deblock` / `--deblock off` en `prepare`): se emite `--no-deblock` y no `--deblock`.
- `deblock_idc = 2` (por defecto): se emite `--deblock 0:0`.

En la ruta `ffmpeg`/`libx264` de `mid`, `-x264-params` incluye además `chroma-qp-offset=<CLI compensado>`, `rc-lookahead=<N>`, `deblock=0,0` para `idc=2` o `no-deblock=1` para `idc=1`, preservando la semántica del manifiesto.

### 4.3 Compatibilidad SPS/PPS y `slice_qp_delta`

La compatibilidad SPS/PPS es **semántica**: se valida con `validate_sps_compatible` y `validate_pps_compatible` (perfil, nivel, flags de cabecera, geometría, CABAC, deblocking, `chroma_qp_index_offset`, etc.) y con el ensamblado/decodificación reales; no se exige igualdad byte a byte del SPS/PPS entre chunks o respecto al asset. El ensamblador ya rechaza cambios de SPS/PPS entre chunks de `mid` y valida cada chunk contra el SPS/PPS unificado.

No se ha cambiado `slice_qp_delta`: `rewrite_slice` conserva la regla existente (`slice_qp_delta + pic_init_qp_pieza - pic_init_qp_unificado`) y no hay evidencia experimental que justifique tocarla. Cualquier cambio futuro deberá documentarse con una prueba que demuestre necesidad.

### 4.4 Tests unitarios añadidos

En la librería (ejecutados por `cargo test --locked --lib` del CI):

- Parsing de `--mid-preset` (cuatro valores válidos, rechazo de otros) y `--mid-rc-lookahead` (`0`, `5`, `40`, rechazo de negativos/no enteros).
- Defaults de `mid`: preset del manifiesto y `rc-lookahead=40`; overrides efectivos solo para `mid`.
- Orden de argumentos de `X264EncodeConfig`: todos los estructurales después de `--preset` y antes de tasa/salida, incluyendo `--strict-vertical-bounds`.
- Preservación de deblock del manifiesto en `X264EncodeConfig` (`idc=2` → `--deblock 0:0` sin `--no-deblock`; `idc=1` → `--no-deblock` sin `--deblock`) y en `-x264-params` de la ruta FFmpeg.
- Compensación de `chroma_qp_offset` por preset: `mid_x264_config` con PPS unificado `-2/-2` emite CLI `0` para medium y `-2` para faster/veryfast/superfast, y el offset efectivo (`CLI + ajuste x264`) coincide con `-2` en los cuatro presets; test que habría detectado el smoke fallido.
- Rechazo explícito si el PPS unificado tiene offsets de chroma distintos entre sí o fuera de rango x264, y test del validador `validate_pps_compatible` rechazando `chroma_qp_index_offset`/`second_chroma_qp_index_offset` distintos (sin debilitarlo).

## 5. Matriz prevista (ejecución local y serializada por el orquestador)

### 5.1 Cribado corto (720p, 10 s = 240 frames)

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

### 5.2 Fase larga (720p, 120 s = 2880 frames, `--loop 12`)

Solo baseline (`medium:40`) y los **dos finalistas** elegidos a partir del cribado, en serie. Repeticiones configurables (por defecto `1`; hay 60 chunks de 48 frames por pasada para las estadísticas de `encode_ms`/`chunk_kbps`).

### 5.3 Confirmación rápida 1080p (1920x1080, 10 s = 240 frames)

Solo los dos finalistas, en serie. Asset 1080p por defecto preparado desde `fixtures/stress_motion_1080p_10s.mp4` (`stripe_y=128`, `stripe_h=64`, `deblock_idc=2`, `--bitrate 980`, mismas opciones estructurales) bajo `benchmarks/work/exp_mid/assets/`; puede generarse con `--prepare-bin <binario-base>` si el orquestador quiere prepararlo con el binario base. También admite `--asset-dir-1080` / `--fixture-1080` explícitos.

### 5.4 Métricas exigidas y cómo se miden

- **encode_ms**: mediana, p95 y máximo de los `encode_ms` por chunk emitidos por `--telemetry` (todos los chunks de todas las repeticiones).
- **RSS y PSS**: muestreo simultáneo cada 5 ms del árbol de procesos (`h264-stripe` + `ffmpeg` + `x264`) y de los procesos `x264` por separado, leyendo `/proc/<pid>/status` (`VmRSS`) y `/proc/<pid>/smaps_rollup` (`Pss`); se guardan picos y snapshot del pico de árbol/x264 en el JSON.
- **CPU**: `(utime + stime) / wall * 100` del árbol de procesos con `CLK_TCK` real; se reporta mediana y máximo.
- **chunk_kbps**: mínimo, máximo y desviación estándar poblacional de los `chunk_kbps` por chunk.
- **PSNR/SSIM de `mid` sin texto frente a `mid` original**: pasada explícita sin texto con los mismos flags x264 estructurales y de deblock (`--mode text --text '' --text-bg transparent --deblock-idc2`, sin `--dynamic-text`, para no usar texto vacío con plantilla dinámica); crop de la franja `mid` en esa salida frente a `asset/mid.h264`, primeros 240 frames, filtros `psnr` y `ssim` de FFmpeg. Se documenta la diferencia: no pinta texto y omite `--dynamic-text`; el resto de flags estructurales (preset/lookahead/bitrate/deblock) coinciden con la salida aprobada.
- **Saltos de luminancia en y=127/128 e y=191/192 frente a `noop`**: sobre la salida de aislamiento real (transparent+dynamic), para cada frame se calcula el salto vertical `Y[y+1]-Y[y]` en ambas filas, salida y `noop`, y se reporta `max_abs` y media de `|salto_salida - salto_noop|` (más diferencia máxima de píxel en esas filas).
- **Crops comparativos**: PNG por frame representativo (0, 47, 120) para `noop`, `mid sin texto` (`quality_notx`), `mid con texto` (aislamiento real) y `mid` original: costura superior, costura inferior y franja `mid` completa.
- **`ffmpeg -v error` limpio**: decodificación completa de `noop`, salida sin texto, salida de validación con texto y salida de rendimiento; se exige código 0 y stderr vacío.
- **Cero exacto en 8 zonas Y/C sobre 240 frames**: comparación `noop` vs salida de aislamiento real (transparent+dynamic) en `top_guard_Y`, `top_strict_Y`, `top_guard_C`, `top_strict_C`, `bot_guard_Y`, `bot_strict_Y`, `bot_guard_C`, `bot_strict_C`; definición equivalente a `validate_iso.py` y se exige `mse=0` en todos los frames y planos (equivalente a `max_abs=0` exacto).
- **Procedencia de `noop` y binarios**: por defecto cada ejecución genera su `noop` con el mismo binario experimental y lo registra con metadatos (SHA-256 del binario y del manifiesto del asset); si se reutiliza un `noop` existente se verifica que corresponda al mismo binario y asset. El orquestador puede pasar `--noop` explícito (y `--noop-1080` en la fase 1080p) para comparar contra un `noop` de la base; en ese caso se registra como explícito y se guarda su SHA-256. `metrics.json` registra SHA-256 del binario `h264-stripe`, del `noop`, del manifiesto del asset, de x264 y de las salidas `perf_live.h264`, `quality_notx.h264` y `validate_text.h264`.
- **Hashes y agrupación por bitstream idéntico**: los resúmenes (`summary.md`/`summary.json`) incluyen SHA-256 de `perf_live.h264` y `quality_notx.h264` por variante y agrupan las variantes OK cuyos dos hashes coinciden en un `equivalence_group` (`G1`, `G2`, ...). Dos variantes del mismo grupo son bitstream-idénticas: no deben elegirse como dos finalistas distintos ni repetirse en la fase de 120 s. El comando `final` rechaza baseline/finalistas con especificación exactamente duplicada.

## 6. Scripts y comandos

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

Cada caso escribe `metrics.json` (con SHA-256 de binario, noop, manifiesto, x264 y salidas `perf_live`/`quality_notx`/`validate_text`), `crops/*.png` y los resúmenes quedan en `summary.md`/`summary.json` bajo el directorio de salida (`benchmarks/work/exp_mid/...`, ignorado por git). El resumen agrupa las variantes con `perf_live.h264` y `quality_notx.h264` bitstream-idénticos; elegir los dos finalistas de grupos distintos (por ejemplo, no dos `medium` con distinto `rc-lookahead` si comparten grupo).

## 7. CI y artefacto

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

- Run `53157821030` (commit CI `7ec187c3eee813d41068b25a674c96e1cb1cdb67`, conclusión `success`, workflow `exp-build`).
- Artefacto `h264-stripe-musl` (`h264-stripe`): SHA-256 `ab23c14f08dee09a1317a22dbfb3209a5914235967f6eca3c73a4ca1242ce167`, tamaño `1024808` bytes, `ELF 64-bit LSB pie executable, x86-64, static-pie linked, stripped`. Sustituye al artefacto pre-fix `f1d986...` del run `53154804867`.

## 8. Hashes de referencia

| Elemento | SHA-256 / commit |
|---|---|
| Base `v0.1.0-live-ok` | `081e8f2b2233e05e664489f90efadc0ee0751b44` |
| Commit x264 | `0480cb05fa188d37ae87e8f4fd8f1aea3711f7ee` |
| Binario x264 esperado (`bin/x264-stripe-enc`) | `5b7dad2e05877ebca20bc54989a0639a5a544923076a2d29ecf62c81c126df64` |
| Parche `patches/x264-strict-vertical-bounds.patch` | `584fef60abcf44895ddc946cc88affde04387cfed12bd72f2c177ad6e9739920` |
| Artefacto CI `h264-stripe-musl` (run `53157821030`, commit `7ec187c`) | `ab23c14f08dee09a1317a22dbfb3209a5914235967f6eca3c73a4ca1242ce167` (1024808 bytes) |

## Validación local serializada: COMPLETADA

Resultados reales del cribado (`benchmarks/work/exp_mid/screen-full-3/summary.md`), fase 120 s y confirmación 1080p (`benchmarks/work/exp_mid/final-1/summary.md`) registrados en §3. Perfil recomendado: **VERYFAST:10**. La emisión FLV local 120 s (`benchmarks/work/exp_mid/live-veryfast-120s/`) quedó **COMPLETADA** (`VALIDACIÓN DRY-RUN OK`, FLV SHA-256 `910749b4356b583b5b84acecbb4c02d24cdcb3654c3db9cc1d3f23b05f51df42`). **YouTube/RTMP real no evaluado**; no se declara validada la emisión a YouTube/RTMP.
