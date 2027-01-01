# Resumen de experimentos paralelos e integración live

Fecha: 2027-01-01 (UTC)

Base común: `v0.1.0-live-ok` = `081e8f2b2233e05e664489f90efadc0ee0751b44`.

Rama de integración: `exp/integration-live`. Este informe consolida las ramas
`exp/mid-rc-tuning`, `exp/slim-decoder` y `exp/rust-flv-muxer`, construidas de
forma aislada en worktrees y compiladas en GitHub Actions.

## Estado de integración

- `#3 exp/mid-rc-tuning`: integrada en `2aaeec4`; CI verde.
- `#2 exp/slim-decoder`: integrada en `acfa55e`; CI verde.
- `#1 exp/rust-flv-muxer`: integrada en `6e4cc4f`; CI verde.
- Reporte live final de `mid` incorporado en `fc6eccd`.
- `main` no se ha modificado; no se ha hecho push a `main`, no se han creado
  tags nuevos ni PRs, y no se ha usado `YT_KEY` ni emitido a YouTube.

## Artefactos CI medidos

| Artefacto | Commit de build | Run CI | SHA-256 | Tamaño | Enlace |
|---|---|---|---:|---:|---|
| `h264-stripe` integrado | `6e4cc4f` | `exp-build` `53163314016` | `811a7cb8c663af585c4dff38b8581d2c9d434cd58efb8e1e042fdd50d171835b` | 1,180,456 B | static-pie, stripped |
| `h264-stripe-dec` integrado | `6e4cc4f` | `build-slim-decoder` `53163313978` | `7d63fbc26b43924509f03a68241796a64bbac4444b7900ddb3d2dabdfdbdb3f4` | 1,631,680 B | estático musl, stripped |

`x264-stripe-enc` no se recompiló. Todos los benchmarks usan el mismo binario:

`5b7dad2e05877ebca20bc54989a0639a5a544923076a2d29ecf62c81c126df64`

## Resultados individuales

### `#3 exp/mid-rc-tuning`

- Cribado 720p, 10 s, 3 repeticiones, 10 configuraciones: todas OK, decode
  limpio y 8/8 zonas Y/C con cero exacto.
- `rc-lookahead` no cambia el bitstream con `--no-mbtree`, sin VBV, `bframes=0`,
  `scenecut=0` y 1 hilo. Los hashes agrupan `medium` en G1, `faster` en G2,
  `veryfast` en G3 y `superfast` en G4.
- Se corrigió la compatibilidad PPS de presets rápidos: x264 aplica un ajuste
  automático de chroma QP según psy-RDO/preset; la compensación mantiene
  `chroma_qp_index_offset=-2` del asset base sin debilitar el validador.
- Fase 120 s (720p, loop=12), vídeo Annex B, `veryfast:10`:

| Perfil | `encode_ms` med/p95/máx | Vídeo medio | PSNR mid | SSIM | 8 zonas |
|---|---:|---:|---:|---:|---|
| `medium:40` | 508.4 / 652.1 / 827.2 | 1795.83 kbps | 72.752128 | 0.999984 | 8/8 |
| `veryfast:10` | 386.0 / 581.4 / 716.5 | 1825.97 kbps | 70.719595 | 0.999973 | 8/8 |
| `superfast:0` | 291.7 / 415.9 / 887.2 | 1913.46 kbps | 70.190728 | 0.999966 | 8/8 |

- Confirmación 1080p: ambos finalistas OK y 8/8 zonas.
- Live FLV local de 120 s con `veryfast:10` y AAC: 1.996 Mbps, 60 keyframes
  exactos, `encode_ms` mediana 326.2 ms, speed 0.995x, decode limpio.
- Recomendación: **`veryfast:10`**. `superfast:0` tiene menor mediana, pero su
  vídeo medio (~1913 kbps) más AAC (~161 kbps) supera el presupuesto de
  ~2.0 Mbps y presenta peor PSNR y mayores picos por chunk.

### `#2 exp/slim-decoder`

- Wrapper C mínimo sobre libavcodec/libavutil H.264, protocolo persistente
  `HSD1`, build FFmpeg n6.1.6 estático musl con NASM en GitHub Actions.
- Se corrigieron dos fallos reales antes de aceptar: framing de chunks en
  fronteras VCL (SPS/PPS colgantes) y reset del parser tras EOF por chunk,
  conservando el contexto del decoder.
- Bit-exactitud frame a frame contra FFmpeg n6.1.6 en `stress_motion_720p`,
  `norm_720p` y `stress_motion_1080p` (full y mid), reutilización de PID entre
  formatos compatibles y reinicio al cambiar geometría.
- Splice baseline FFmpeg vs slim `BIT_EXACT_FILE` en noop/blink/text de los tres
  fixtures; 8/8 zonas cero en todos.
- 120 s, loop=12, texto transparente/dinámico, 2880 frames y 60 keyframes:
  salida baseline vs slim `BIT_EXACT_FILE`.

| Decoder 120 s | Wall | `encode_ms` med/p95/máx | RSS árbol pico | PSS árbol pico |
|---|---:|---:|---:|---:|
| FFmpeg baseline | 29.222 s | 505.10 / 595.30 / 625.40 ms | 62,540 kB | 59,204 kB |
| slim HSD1 | 26.245 s | 412.25 / 531.30 / 568.30 ms | 19,052 kB | 18,429 kB |

- Reducción de RSS pico del árbol en esa prueba: 43,488 kB (~42.5 MiB, 69.5%).
- Recomendación: **aceptar**; limitado a Annex B H.264 8-bit 4:2:0 y reinicio
  controlado al cambiar geometría/formato.

### `#1 exp/rust-flv-muxer`

- Compuerta 1A: muxer FLV v1 Rust puro con avcC/AVCC, ADTS/ASC, DTS enteros
  exactos, timestamps extendidos y límite/wrap de 32 bits documentado.
- Compuerta 1B: cliente RTMP Rust puro con handshake, AMF0, chunking, comandos
  publish, lector de control concurrente, Ping Request/Response y pacing.
- 10 s y 120 s: FLV recibido por probe loopback idéntico byte a byte al FLV
  local del muxer Rust (SHA-256 10 s `ef4260e6…`; 120 s `205422e1…`).
- 120 s loopback: 2880 frames, 60 keyframes exactos, 1.966 Mbps, ping respondido
  durante media, `encode_ms` mediana 468.6 ms, wall 120.002 s, speed 1.000x.
- El listener RTMP de FFmpeg no está disponible en este host porque FFmpeg usa
  `--enable-librtmp` y no expone `-listen`; el probe loopback propio sí validó
  publicación, control y FLV completo. No se declara compatibilidad YouTube ni
  RTMPS/reconexión automática.

## Integración combinada

Prueba de 10 s (`benchmarks/work/integration/combined-10s`):

- Binario integrado + decoder slim + `veryfast:10` + muxer FLV Rust + AAC.
- FLV estructuralmente válido, decode limpio, 8/8 zonas `max_abs=0`,
  `frames_con_diff=0`, PSNR=inf.
- Vídeo crudo decodificado idéntico a la salida `veryfast:10` individual de
  `mid` (SHA-256 raw `d3ac577e…`).

Prueba combinada de 120 s por RTMP loopback
(`benchmarks/work/integration/combined-rtmp-120s`):

- Binario integrado `811a7cb8…`, decoder `7d63fbc2…`, `veryfast:10`, muxer y
  cliente RTMP Rust, AAC continuo, texto transparente/dinámico, loop=12.
- Probe: media=8050 (vídeo 2881, audio 5169 incluyendo sequence headers),
  `PING_RESPONSE_OK timestamp=0x12345678`.
- Decode FFmpeg: stderr vacío; 2880 frames de vídeo, 5168 frames AAC; 60
  keyframes exactos 0..118 s cada 2.000 s; 29,941,686 bytes; 1.996 Mbps;
  duración de formato 119.977 s (último timestamp FLV).
- `encode_ms`: mediana 281.0 ms, máximo 633.0 ms; vídeo medio 1826.0 kbps.
- Pacing: objetivo final 120000 ms, `lag_ms=0`; wall del monitor 120.152 s.
- Monitor de árbol (20 ms): RSS pico 19,236 kB (18.78 MiB), mediana 7,588 kB;
  PSS pico 18,628 kB (18.19 MiB), mediana 7,584 kB. El probe servidor no forma
  parte del árbol medido.
- Salida FLV SHA-256: `12efec6e743dce544590f220e19278f0ecc664a21f10ae98c3da25c3f0ee4681`.
- Vídeo crudo decodificado de 120 s idéntico a la salida live `veryfast:10`
  individual de `mid`: SHA-256 `0d464e603c71b0b54be9641a0692f5eafbf23f47cc919161b9aeebb859176707`.

### Comparación base vs integración

La base se midió con su pipeline real: `h264-stripe` base, decoder FFmpeg,
x264 parcheado y FFmpeg de salida con `-re` hacia FLV local. La integración se
midió con el binario combinado, decoder slim, `veryfast:10` y muxer/cliente
RTMP Rust hacia el probe loopback; el probe servidor no se incluye en el árbol.
Ambas corridas usaron muestreo de árbol cada 20 ms, el mismo asset de 980 kbps
por franja, el mismo AAC continuo de 120 s y se ejecutaron en serie.

| Métrica (120 s) | Base `v0.1.0-live-ok` | Integración | Cambio |
|---|---:|---:|---:|
| RSS pico del árbol | 106,924 kB (104.42 MiB) | 19,236 kB (18.78 MiB) | -87,688 kB (-82.0%) |
| PSS pico del árbol | 72,357 kB (70.66 MiB) | 18,628 kB (18.19 MiB) | -53,729 kB (-74.3%) |
| RSS mediano del árbol | 93,512 kB | 7,588 kB | -85,924 kB |
| `encode_ms` mediana | 480.9 ms | 281.0 ms | -199.9 ms (-41.6%) |
| `encode_ms` máximo | 869.9 ms | 633.0 ms | -236.9 ms |
| Wall de emisión | 120.601 s (0.995x) | 120.470 s (0.996x) | pacing equivalente |
| Bitrate total FLV | 1.966 Mbps | 1.996 Mbps | +0.030 Mbps |
| Frames / keyframes | 2880 / 60 exactos | 2880 / 60 exactos | igual |
| Decode FFmpeg | limpio | limpio | igual |
| FLV SHA-256 | `bca05f18df31c09f975b6bfd4bebd688dcdfb07ce140a044c20fa5d95b34be7a` | `12efec6e743dce544590f220e19278f0ecc664a21f10ae98c3da25c3f0ee4681` | esperado por perfil/mux |

El monitor base registró `wall_s=141.829` porque su proceso incluyó además la
validación posterior del FLV; el wall de emisión comparable es el informado por
el propio pipeline, 120.601 s. El monitor combinado midió 120.152 s y el wrapper
externo 120.470 s. Los picos de memoria corresponden a la emisión; el probe
loopback queda fuera de la medición del producto.

La reducción de memoria es la esperada por la combinación de los tres cambios:
se elimina el FFmpeg de salida (~35–43 MB), el decoder pasa de un FFmpeg de
~45 MB a un wrapper persistente de ~3 MB y `mid` usa `veryfast` con el mismo
x264 de ~6–9 MB. La mediana de `encode_ms` baja de forma clara; los máximos
siguen por debajo del presupuesto de 2000 ms por chunk de 2 s.

## Recomendación

- Aceptar `exp/mid-rc-tuning` con perfil `veryfast:10` para `mid` en vivo.
- Aceptar `exp/slim-decoder` con el binario estático musl y el framing final.
- Aceptar `exp/rust-flv-muxer` para FLV local y RTMP sin TLS sobre loopback;
  antes de uso real con YouTube quedan fuera de alcance la validación contra
  YouTube, RTMPS/TLS y reconexión automática.
- Integrar las tres ramas en `exp/integration-live`; no fusionar a `main` sin
  revisión humana y sin rotar/verificar credenciales de emisión.

## Reproducibilidad y límites

- Compilaciones y tests unitarios: GitHub Actions; no se hicieron builds
  release/musl ni FFmpeg locales.
- Benchmarks locales ejecutados en serie, con `TMPDIR` propio y artefactos CI
  verificados por SHA-256, `file` y `ldd`.
- `route1_report.md`, `route2_report.md` y `route2_asm_report.md` permanecen
  intactos. `hola` no se tocó ni versionó.
