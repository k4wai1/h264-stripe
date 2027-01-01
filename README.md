# h264-stripe

Herramienta Rust para preparar, editar y empalmar (splice) vídeo H.264 por franjas horizontales sin recodificar las franjas que no cambian. El asset estándar v2 usa franjas `buffer` y `editable` (N franjas configurables), manifiesto `schema_version: 2`, audio AAC-LC y edición por slots con fuentes TTF/OTF (`fontdue`) o fallback bitmap.

## Documentación principal

- [Estándar del asset v2](docs/STANDARD_ASSET.md): formato de entrada ideal, normalización automática, comando `prepare`, estructura de `<asset_dir>/`, manifiesto v2, reparto de bitrate, slots/fuentes/marquee y compatibilidad v1.
- [Skill operativa `h264-stripe-asset`](skills/h264-stripe-asset/SKILL.md): procedimiento paso a paso para inspeccionar un vídeo, convertirlo a asset v2, validarlo y entregarlo listo para splice.
- [SDD](docs/sdd/01-overview.md): arquitectura, CLI y roadmap.

## Inicio rápido

El binario de CI se publica en `target/release/h264-stripe`; si usas ese artefacto descargado, ejecuta los comandos desde la raíz del repositorio o ajusta la ruta. Para pruebas locales permitidas, compila con `cargo build --locked` y usa `./target/debug/h264-stripe`; las builds `release`/`musl` se reservan a GitHub Actions y no se compilan en local.

```sh
./target/release/h264-stripe prepare \
  --input entrada.mp4 \
  --asset-dir /tmp/opencode/mi-asset-720p \
  --editable 128:64 \
  --total-bitrate-kbps 1800
```

El asset resultante contiene `manifest.json` (`schema_version: 2`), `audio.aac`, `sps_pps.h264` y `stripes/*.h264`. Para editar un slot con texto:

```sh
./target/release/h264-stripe splice \
  --asset-dir /tmp/opencode/mi-asset-720p \
  --out /tmp/opencode/salida.flv \
  --slot 0:'EN DIRECTO' \
  --slot-box 0:40:1200 \
  --mux-audio --mux-engine rust
```

No se versionan vídeos, fuentes, binarios, assets ni secretos (`YT_KEY`). No se emite a YouTube desde este repositorio en estos pasos.
