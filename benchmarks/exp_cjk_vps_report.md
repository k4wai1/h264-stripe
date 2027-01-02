# Reporte — CJK/LRU y prueba larga en VPS efímero (4 slots, Chisa)

Fecha: 2027-01-01 (UTC)

Evidencia ignorada por Git en
`benchmarks/work/integration/n_stripes/smoke_cjk_lru512*/` y
`benchmarks/work/integration/n_stripes/chisa_long/`, incluida
`chisa_long/vps/light4_summary.json`. No se versionaron vídeos, fuentes, PNG
ni binarios. No se emitió a RTMP/YouTube y no se usaron secretos.

## 1. Base, fix `b73c40d` y artefacto

- Rama de trabajo: `exp/integration-live`, HEAD `2ab45db`; `main` permanece
  intacto.
- Fix `b73c40d` («Fix fontdue visible glyph rasterization»): `Font::metrics`
  mide sin rasterizar; solo se rasterizan los glifos visibles con margen de
  outline de 1 px y se componen de inmediato; caché LRU global de 512
  entradas.
- CI de `b73c40d`: run `53215580950` verde. CI de la documentación `2ab45db`:
  run `53218674806` verde.
- Tests: 107 de librería + 2 de pipeline.
- Binario musl de `b73c40d`: `816d922f1bea515f81024a6f74488ea0ef89552422e925daf0f0e58f6305b273`,
  ELF 64-bit LSB pie, `static-pie` enlazado y stripped.

## 2. Smoke CJK local

- Con la fuente completa Noto de 16,424,156 B, el proceso alcanzó ~351 MB de
  RSS incluso con frases cortas. El coste es de carga/parseo de la fuente, no
  de la LRU.
- Se generó fuera de Git un subset real de 674 codepoints, 216 KiB, SHA-256
  `bdc6dea5c1c3645d1c54521260d007c7c2ba009583f41da447ef1b77c2f06bd1`.
- Estrés con >512 kanji repartidos en 4 slots:
  - Antes del fix: chunks 5 y 6 en 2388.3 y 2301.8 ms.
  - Después del fix: mediana/p95/máx **1064.9/1118.9/1138.4 ms**, ninguno
    ≥ 2000 ms; RSS del proceso Rust 11.3–11.9 MB; wall **18.7537 s** frente a
    28.3793 s del caso anterior.
- El FLV es idéntico antes y después:
  `71df7bf8f0016f7f8e086c4b1002cff36e2aff7d8b45df305aecb9079a5aca4b`.
  Decodificación de 10 s con `ffmpeg`: `stderr` vacío (0 bytes).

## 3. Track real Chisa: conversión y `prepare`

- Fuente original: 207.428 s.
- Conversión local única a 720p30/`yuv420p` + AAC-LC 44.1 kHz estéreo,
  conservando la música: wall **698 s**, salida de 207.407 s, SHA-256
  `c2005ae581a46a80ef3d80d92c0c43cdcc2c941ded62014e73f89a047ef9a2c3`.
- `prepare` v2 con x264 `veryfast`, GOP 60, 9 franjas (4 editables), 1800 kbps:
  6221 frames = 207.3667 s, wall **926.632 s**; asset de **52,951,295 B**
  repartido en **12 archivos**.
- Validador Python de la skill: rc 0. Audio: 8933 paquetes, último PTS
  **207.400635 s**. La estimación de `format.duration` sobre ADTS crudo no es
  fiable; no hay truncamiento.

## 4. Entorno VPS y configuración de la prueba

- VPS efímero Alpine, 1 CPU, 93 MiB de RAM y zram de 128 MiB.
- Ejecución fijada con `taskset -c 0`; binario `b73c40d`, decoder y x264
  existentes, sin recompilar.
- Subset CJK de 674 codepoints, 4 slots con marquee de 3000 ms y 2 px, chunk
  de 60 frames y audio AAC. Salida FLV local, sin RTMP, YouTube ni `YT_KEY`.
- `zramctl` se instaló con `util-linux-misc` y FFmpeg se instaló antes de tomar
  la línea base.

## 5. Primera pasada larga válida (4 slots, arnés Python + monitor)

- rc 0, wall **139.4279 s**, **104 chunks**, encode máximo **675.9 ms**, RSS
  Rust **14.0–15.9 MB**; monitor RSS/PSS pico **31352/27740 kB**; mínimo
  `available` **13 MiB**.
- Contadores de paginación: `pswpin +128` y `pswpout +128` páginas (512 KiB
  cada uno con página de 4096 B). **Esta paginación no se oculta.**
- La causa de esa paginación no está probada; como **hipótesis** (no hecho
  probado) se apunta a la sobrecarga de los dos procesos Python del arnés y del
  monitor sobre un entorno de 93 MiB.
- FLV resultante: SHA-256
  `2ddd8e4d90752c99f6134d1cc9872db0d3ca1c604af90388735bf5fc59f35c23`.

## 6. Pasada shell intermedia descartada

Una pasada intermedia con arnés shell se **descartó**: `slots.txt` no tenía
newline final y el `while read` simple omitió el slot 4 (`n_edit=3`). Sus
métricas no se usan para ninguna conclusión. La pasada final corrige la lectura
con `while read ... || [ -n "$text" ]` y añade un assert de `slots=4`.

## 7. Pasada final ligera válida (shell corregida)

- rc 0, wall **136 s**, `slots=4`, **104 chunks**.
- Encode mediana/p95/máx **545.95/603.0/655.7 ms**; ninguno ≥ 2000 ms.
- RSS Rust first/last/min/max **13.9/14.2/13.9/16.2 MB**; mediana de la primera
  decena de chunks **14.60 MB** frente a **14.75 MB** de la última decena de
  chunks; decoder máximo 11 MB.
- Memoria del entorno: mínimo `available` **26 MiB**; swap usado máximo
  **1 MiB**; zram DATA/TOTAL máximos **1.2/1.9 MiB**.
- Paginación con página de 4096 B: `pswpin +8` = **32 KiB**, una sola vez
  ~35 s después del inicio; `pswpout +0`; zram sin crecimiento (DATA 1.2 MiB
  antes y después; COMPR 261.8K → 255.5K).
- **Conclusión obligatoria:** no hay evidencia de fuga de RSS ni de nueva
  escritura a swap/zram; la memoria disponible se recupera (~50 MiB al final y
  57 MiB posteriormente). **Pero no se puede afirmar cero I/O de paginación en
  sentido estricto** por esos 32 KiB de swap-in. No se repitieron tests por
  cosmética.

## 8. Validación de la salida final

- FLV final idéntico a la primera pasada válida: SHA-256
  `2ddd8e4d90752c99f6134d1cc9872db0d3ca1c604af90388735bf5fc59f35c23`,
  **49,675,313 B**, duración **207.354 s**, **6221 frames** de vídeo y
  **8931 frames** AAC (2 menos que la fuente por el cierre contra la duración
  del vídeo).
- Decodificación completa con `ffmpeg`: `stderr` vacío (0 bytes).
- PNG locales ignorados `light4_frame5s.png` y `light4_frame200s.png`
  revisados: se ven 4 slots y marquee con contenido distinto; las letras de la
  canción forman parte del vídeo.
- No quedaron procesos `h264`, `x264` ni monitor activos.

## 9. Conclusión ejecutiva

- **CJK/LRU y stutter: PASS** tras el fix `b73c40d`.
- **Fuga de RSS: sin evidencia** (RSS acotado y memoria disponible recuperada).
- **Paginación estricta: NO confirmada completamente**: hubo 32 KiB de swap-in
  y 0 swap-out, sin crecimiento de zram. No se puede declarar I/O de paginación
  estrictamente cero.
- **Emisión: no realizada** (sin RTMP/YouTube).
