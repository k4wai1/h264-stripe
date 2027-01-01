# Exp. muxer FLV local y cliente RTMP en Rust (compuertas 1A/1B)

Fecha: 2027-01-01
Rama: `exp/rust-flv-muxer`
Base exacta: `081e8f2b2233e05e664489f90efadc0ee0751b44` (`v0.1.0-live-ok`)
Worktree: `/home/luis/mis-repos/h264-stripe-exp/rust-flv-muxer`

## Alcance

- Compuerta 1A (superada): muxer FLV v1 local en Rust puro para `h264-stripe splice`,
  seleccionable solo con `--mux-engine rust`. El motor por defecto sigue siendo
  `ffmpeg`, por lo que la salida `.mp4`/`.flv`/`.ts` existente y `--out -` Annex B
  no cambian.
- Compuerta 1B (implementación y CI remota): cliente RTMP mínimo en Rust puro para
  `--out rtmp://host[:port]/app/stream_key --mux-engine rust --audio ...`, sin TLS,
  sin dependencias externas, sin `unsafe`, sin usar `YT_KEY`/YouTube ni red externa
  en las pruebas del subagente.

## Arquitectura 1A — muxer FLV local

- `src/flv.rs` (exportado en `src/lib.rs`):
  - Cabecera FLV v1 de 13 bytes (firma `FLV`, versión 1, flags audio+vídeo `0x05`
    cuando hay audio, DataOffset 9 y `PreviousTagSize0=0`). Si no se aporta audio,
    el flag es `0x01` (vídeo solo) para no declarar una pista inexistente.
  - Tags FLV con `DataSize` BE24, timestamp inferior 24 bits BE24 +
    `TimestampExtended` de 8 bits (32 bits totales), StreamID 0 y
    `PreviousTagSize = 11 + DataSize` tras cada tag.
  - Vídeo H.264: `AVCDecoderConfigurationRecord` desde SPS/PPS unificados con
    `lengthSizeMinusOne=3` y extensión High (chroma/bit depths), tag de sequence
    header `AVCPacketType=0` una sola vez y access units Annex B convertidas a AVCC
    (longitudes BE de 4 bytes) con `AVCPacketType=1`, `CompositionTime=0` (bf=0).
    Se eliminan SPS/PPS/AUD del payload; las slices de un mismo frame (top/mid/bot)
    se agrupan por firma de slice header. Cualquier SPS/PPS embebido incompatible
    con el unificado produce error antes de escribir el tag (no se genera FLV inválido).
  - Audio AAC: parser ADTS en streaming (`AdtsReader`, cabecera 7 bytes o 9 con CRC),
    `AudioSpecificConfig` real de 2 bytes (object type, sampling frequency index,
    channel configuration) para `SoundFormat=10/AACPacketType=0`, y payload raw AAC
    sin ADTS para `AACPacketType=1`. Rechaza cambios de configuración entre frames,
    `number_of_raw_data_blocks != 0`, PCE (`channel_configuration=0`) e índices de
    frecuencia no soportados.
  - DTS sin coma flotante:
    - Vídeo: `floor(frame_idx * 1000 / fps)`.
    - Audio: acumulador entero exacto `floor(frame_idx * 1024 * 1000 / sample_rate)`.
    - Intercalado por DTS monótono desde exactamente 0 ms; los tags de sequence
      header van a 0 ms y el primer frame de vídeo/audio queda en 0 ms. No hay
      timestamps negativos.
  - Límite FLV: el timestamp real es de 32 bits sin signo (`0xFFFFFFFF ms` ≈ 49.71
    días). El planificador interno usa `u64`; la codificación FLV aplica módulo
    `2^32` de forma explícita (`flv_timestamp_u32`) y los tests cubren `> 2^24 ms`
    (ExtendedTimestamp) y el wrap a `2^32`. Para emisiones normales (< 49 días) no
    hay wrap.
  - El audio se consume secuencialmente desde el archivo indicado y se limita a
    frames cuyo DTS inicial es menor que la duración total de vídeo; no se repite
    automáticamente el audio en `--loop` (para loops usar un AAC de la duración total,
    p. ej. `audio_120s_exact.aac` para 120 s).
  - Refactor 1B: `FlvTagSink` abstrae el destino de tags (archivo FLV local o
    mensajes RTMP). `FlvMuxer::with_sink` conserva la lógica de secuencias,
    intercalado y timestamps; `FlvMuxer::new` mantiene la ruta FLV local existente.
- `src/splice.rs`:
  - `MuxEngine { Ffmpeg, Rust }` y opciones `--mux-engine ffmpeg|rust`,
    `--audio <archivo.aac>`.
  - Con `--mux-engine rust` y salida local se exige `.flv` (o `--mux-format flv`),
    no `--out -`, y se usa la ruta de streaming; se mantienen `--loop`,
    `--dynamic-text`, `--text-bg transparent`, `--text-outline`, `--telemetry`,
    edición `mid` y chunking. La salida FLV se escribe directamente al archivo.
  - Con `--mux-engine ffmpeg` (default) se preserva la ruta y el comportamiento previos;
    `--audio` también se acepta en la ruta de mux FFmpeg no-streaming.
- Telemetría:
  - Se conserva la línea `[telemetry]` existente (compatible con
    `scripts/validate_live_flv.py`) y se añade `[telemetry-mux]` para Rust con
    `engine=rust`, `mux_mem=in_process`, `rss_self_mb`, `pss_self_mb` (de
    `/proc/<pid>/smaps_rollup`, `na` si no está disponible), `rss_tree_sum_mb`
    (suma de RSS observado de h264-stripe + x264 + decoder, sin deduplicar páginas
    compartidas), `flv_bytes` del chunk y `flv_total_bytes`.
  - No se declara `rss_out_mb=0`: el muxer Rust corre en el mismo proceso que
    `h264-stripe`, por lo que su memoria queda incluida en `rss_rust_mb`/`rss_self_mb`;
    no existe un proceso de salida separado. Limitación documentada: `rss_tree_sum_mb`
    es una suma de RSS (cota superior) y `pss_self_mb` solo mide el proceso Rust, no
    el árbol completo.
- `scripts/validate_rust_flv.py` (versionable): validador offline sin FFmpeg
  de cabecera, flags, PreviousTagSize, timestamps 24+8, avcC, AVCC sin SPS/PPS/AUD,
  ASC y DTS exactos de audio; opcionalmente valida DTS de vídeo con `--fps`.

## Arquitectura 1B — cliente RTMP mínimo Rust puro

- `src/rtmp.rs` (exportado en `src/lib.rs`):
  - **URL**: `parse_rtmp_url` estricto para `rtmp://host[:port]/app/stream_key`.
    Puerto por defecto 1935; `host` IPv4/nombre/IPv6 entre corchetes; sin userinfo,
    query ni fragment. Si la ruta tiene varios segmentos, el último es `stream_key`
    y los anteriores forman `app` (rutas de aplicación documentadas, p. ej.
    `rtmp://host:1935/app/ruta/stream` -> `app=app/ruta`, `stream_key=stream`).
    `rtmps://` devuelve error claro: este cliente no implementa TLS (cero dependencias).
  - **FLV -> RTMP**: RTMP no transporta cabecera FLV ni `PreviousTagSize`. Cada tag
    FLV audio/vídeo se envía como mensaje RTMP tipo 8 (audio) o 9 (vídeo) cuyo
    payload es exactamente el tag FLV (`VideoTagHeader`+AVCC o `AudioTagHeader`+AAC),
    con el timestamp del tag y el `message stream ID` devuelto por `createStream`.
    Los sequence headers AVC/AAC se envían como mensajes RTMP en timestamp 0 una sola
    vez (los produce el muxer al inicio). No se envían bytes de archivo FLV por TCP.
  - **Handshake simple**: C0+C1 (1+1536 = 1537 bytes), lectura S0+S1+S2 (1+1536+1536),
    validación de S0 versión 3; S1 admite bytes 4..8 (epoch/time) arbitrarios y S2
    se consume sin exigir eco exacto de C1 (sin validación criptográfica/digest);
    C2 = eco exacto de S1.
  - **Chunks RTMP**: chunk size de salida 4096 (Set Chunk Size al inicio; 128 por
    defecto antes de cambiarlo), cabeceras fmt 0/1/2/3 de entrada, continuación de
    mensajes grandes con fmt 3, `message stream ID` little-endian en cabecera de
    chunk, timestamps de 24 bits con `Extended Timestamp` de 32 bits cuando
    `timestamp >= 0xFFFFFF` (también repetido en chunks de continuación), y
    reensamblado de mensajes entrantes con Set Chunk Size/Abort.
  - **AMF0 propio** sin librerías: Number, Boolean, String, LongString, Object,
    ECMA Array, Strict Array, Null, Undefined; encode/decode con límites estrictos.
    Secuencia de publicación: `connect` (app, type, flashVer, tcUrl, fpad,
    capabilities, audioCodecs, videoCodecs, videoFunction, objectEncoding),
    `releaseStream`, `FCPublish`, `createStream`, `publish(stream_key, "live")`.
    Se leen y manejan `_result`/`onStatus`, con errores claros si connect es
    rechazado, si hay `_error`, si createStream no devuelve stream id o si publish
    es rechazado/no inicia (`NetStream.Publish.BadName`, etc.).
  - **Control**: Set Chunk Size (tipo 1), Abort (2), Acknowledgement (3),
    Window Acknowledgement Size (5, con Acknowledgement al superar el umbral),
    Set Peer Bandwidth (6, responde Window Acknowledgement Size) y User Control (4).
    Ping Request (evento 6) se responde con Ping Response (evento 7) con el mismo
    timestamp de 4 bytes. Errores claros ante conexión fallida y EOF.
  - **Lector de control durante media**: al iniciar la publicación con `TcpStream`,
    `RtmpClient` clona el socket con `TcpStream::try_clone` y lanza un hilo
    `rtmp-control` que lee mensajes RTMP con su propio `RtmpChunkReader` (sin
    lecturas bloqueantes parciales ni timeouts que corrompan chunks) y los envía
    por un canal `std::sync::mpsc` al hilo escritor. El escritor drena el canal
    entre tags y en `flush`/`close`: responde Ping Request, procesa Window
    Acknowledgement Size (enviando Acknowledgement cuando corresponde), Set Chunk
    Size/Abort, Set Peer Bandwidth, `onStatus`/`_error` y propaga EOF/errores del
    lector. Al cerrar se marca stop, se hace `shutdown(Both)` para desbloquear el
    lector y se hace `join` limpio del hilo. Los tests usan tanto `MockTransport`
    (fase de comandos) como un transporte compartido con hilo real para verificar
    ping/ack y propagación de EOF durante publicación.
  - **Pacing**: solo para salida RTMP; `Pacer` usa un `Instant` monótono inicial y
    deadlines absolutos calculados con DTS entero de vídeo
    (`floor(first_frame*1000/fps)`), sin acumular floats ni dormir por frame. Con
    24 fps y chunks de 48 frames (2 s) los deadlines son 0, 2000, 4000, ... ms y se
    espera también hasta la duración total antes de cerrar. Se puede desactivar con
    `--no-pacing` o con la API (`Pacer::new(false, ...)`/`PacingPlan.enabled=false`)
    para tests unitarios. La salida FLV local no se pacea y no cambia.
  - **Telemetría 1B**: `[telemetry-mux]` añade `output=flv|rtmp`, `pacing=on|off`,
    `pace_deadline_ms`, `pace_slept_ms`, `pace_lag_ms`, `control_msgs`,
    `ping_responses` y `acks_sent` (contadores del lector de control durante media);
    `[telemetry-pace] final` reporta el cierre de pacing. Se mantiene la memoria
    honesta de 1A (sin `rss_out_mb=0`; muxer/cliente RTMP en proceso se incluye en
    `rss_self_mb` y `rss_rust_mb`).
- `src/splice.rs`: `--out rtmp://...` con `--mux-engine rust` crea `RtmpClient`
  (TCP + handshake + connect/publish) y lo usa como `FlvTagSink` del mismo
  `FlvMuxer`, conservando `--loop`, `--dynamic-text`, `--text-bg transparent`,
  `--telemetry`, edición `mid` y chunking. El default `--mux-engine ffmpeg` y la
  salida FLV local/Annex B no cambian.
- `scripts/rtmp_loopback_test.sh` (versionable, no ejecutado por el subagente):
  arranca `ffmpeg -listen 1 -i rtmp://127.0.0.1:1935/live/test -c copy -f flv ...`
  o el probe RTMP loopback según `SERVER_KIND=auto|probe|ffmpeg` (default `auto`:
  preflight `ffmpeg -hide_banner -h protocol=rtmp 2>&1 | grep -E -- '^[[:space:]]*-?listen([[:space:]]|$)'`;
  si el FFmpeg local no ofrece `-listen`, p. ej. build con `--enable-librtmp`, usa
  `probe` automáticamente y avisa; `SERVER_KIND=ffmpeg` falla con error claro si
  no hay soporte `-listen`), ejecuta el cliente Rust contra ese loopback y valida
  el FLV recibido con `scripts/validate_rust_flv.py` y decode `ffmpeg -f null`.
  Rechaza cualquier `RTMP_URL` cuyo host no sea loopback (`127.0.0.1`, `localhost`
  o `::1`), usa plantilla de texto en dos pasos para no cortar `#{chunk}`/`{time}`,
  acepta `X264_BIN` y pasa `--encoder x264-patched --x264-bin <bin> --deblock-idc2`,
  envuelve el cliente con timeout y cierra/espera al listener de forma acotada.
  Con `PING_DURING_MEDIA=1` fuerza `probe` y usa `scripts/rtmp_ping_probe.py`
  (servidor RTMP loopback mínimo) para inyectar Ping Request durante media y exigir
  Ping Response antes de validar el FLV; `scripts/test_rtmp_loopback_static.sh`
  prueba la plantilla y el rechazo de hosts externos sin red.
- Limitaciones documentadas 1B:
  - Sin TLS: `rtmps://` no se soporta.
  - Sin reconexión automática: si la conexión/publish falla o hay EOF, se devuelve
    error; no se promete ni implementa reintento/reconexión.
  - Sin autenticación/userinfo/query/fragment en la URL.
  - El hilo lector de control existe para transporte `TcpStream`; los transportes
    de test sin `clone_reader` mantienen el camino síncrono. Todas las escrituras
    RTMP se serializan en el hilo principal (el lector solo lee y encola eventos).
  - El audio no se repite automáticamente en `--loop` (misma política que 1A).
  - No se declara compatibilidad con YouTube ni se ha probado contra YouTube; la
    validación prevista es loopback local con FFmpeg.

## CLI añadida

```
h264-stripe splice \
  --asset-dir <dir> \
  --out <archivo.flv | rtmp://host[:port]/app/stream_key> \
  --mux-engine rust \
  [--audio <archivo.aac> | --mux-audio] \
  [--no-pacing] \
  ...
```

- `--mux-engine ffmpeg` es el valor por defecto (no se cambia la base).
- `--audio <archivo.aac>` aporta el ADTS AAC (tiene prioridad sobre `--mux-audio`).
- `--mux-audio` sin `--audio` usa `<asset-dir>/audio.aac`.
- Sin audio, `--mux-engine rust` produce FLV solo vídeo con flags `0x01` (en RTMP,
  sin mensajes de audio).
- `--no-pacing` desactiva el pacing de salida RTMP; no afecta a FLV local.

## CI (workflow común `exp-build`)

Archivo: `.github/workflows/exp-build.yml` (contenido inicial exacto del workflow común).
Comandos locales equivalentes de CI (no ejecutados por el subagente):

```
docker run --rm \
  -e CARGO_BUILD_JOBS=2 \
  -e RUSTFLAGS="-C target-feature=+crt-static" \
  -v "$PWD":/src -w /src \
  rust:alpine sh -eu -c '
    apk add --no-cache build-base musl-dev linux-headers file binutils
    rustup target add x86_64-unknown-linux-musl
    rustc --version
    cargo --version
    cargo test --locked --lib --target x86_64-unknown-linux-musl
    cargo build --locked --release --target x86_64-unknown-linux-musl
    mkdir -p dist
    cp target/x86_64-unknown-linux-musl/release/h264-stripe dist/h264-stripe
    strip --strip-all dist/h264-stripe
    file dist/h264-stripe | tee /tmp/h264-stripe-file.txt
    grep -Eq "statically linked|static-pie linked" /tmp/h264-stripe-file.txt
    if grep -Ei "glibc|ld-linux|libc.so.6" /tmp/h264-stripe-file.txt; then exit 1; fi
    ldd dist/h264-stripe || true
    (cd dist && sha256sum h264-stripe > SHA256SUMS)
  '
```

Descarga y verificación del artifact:

```
gh run list --branch exp/rust-flv-muxer --workflow exp-build
gh run watch <run-id> --exit-status
gh run download <run-id> --dir benchmarks/work/exp_flv/ci-bin --name h264-stripe-musl
(cd benchmarks/work/exp_flv/ci-bin && sha256sum -c SHA256SUMS)
file benchmarks/work/exp_flv/ci-bin/h264-stripe
ldd benchmarks/work/exp_flv/ci-bin/h264-stripe || true
```

## Hashes y artifact

- Base exacta: `081e8f2b2233e05e664489f90efadc0ee0751b44`
- x264 parcheado (sin recompilar; `bin/x264-stripe-enc`):
  `5b7dad2e05877ebca20bc54989a0639a5a544923076a2d29ecf62c81c126df64`
  (coincide con el SHA esperado).
- Artifact CI 1A (d6067cc / run 53155408660): SHA256
  `4f8c382ed8ed459562dd83c4b690461230e9439acd03207a3855a15f393774a7`.
- Artifact CI 1B (verde): run `53161479014` (`exp-build`, branch
  `exp/rust-flv-muxer`), commit `1d6255701223baea9c96f007a37a8748436e92aa`
  (solo scripts/reporte; binario idéntico al run `53158740149` / commit
  `0c15c05c53b99eed16ff84f6dcd878b3cf85ec4b`).
  - `dist/h264-stripe` SHA256:
    `e2fbebfe007ede252f3bfb9128c8e56b4dff1ae7478caead8ae3071dc5555b0e`
    (verificado con `sha256sum -c SHA256SUMS`: `h264-stripe: OK`).
  - Tamaño: `1155880` bytes.
  - `file`: `ELF 64-bit LSB pie executable, x86-64, version 1 (SYSV), static-pie linked, BuildID[sha1]=abd7867e93eb23e529dcecbf6565fcbe2cfaf2db, stripped`
  - `ldd`: `ldd (0x7f062115e000)` (sin librerías dinámicas).
  - Descargado en `benchmarks/work/exp_flv/ci-bin/h264-stripe` (no ejecutado).
- Hashes SHA256 de fuentes 1B (estado del commit de código `0c15c05`; scripts
  actualizados en `1d62557`):
  - `src/rtmp.rs`: `3f15eab42850c1076902cd63f0740d7c1a96ebdcb933e0834ea3fd93e956948c`
  - `src/flv.rs`: `a37125259a741f860142f0f5aa3f318037297ab4d36e5fc384b2c78d9b8e6677`
  - `src/splice.rs`: `d22dbdf15d5de619b79be2a6c2b95bb262fa3bc5c2d2c124e04d7ddf97ed1cac`
  - `src/main.rs`: `97715c65227f669ea655df75800cec6f9ef5c9d54ef33389bdf3c6c70ecab41d`
  - `src/lib.rs`: `645fb585ad13aae3fa6dbf28f9e36dfaab191a26548cbc9c790cba779c1b7c7e`
  - `scripts/rtmp_loopback_test.sh`: `8cd18f399ae0a1a397b6d6562ea04e18a82a4157cbc1a26fd5c098f3923e3e99`
  - `scripts/rtmp_ping_probe.py`: `cd1e5df3076bdeffb9eef473795300db5afde0ba819203add3bd8df98bf9df6a`
  - `scripts/test_rtmp_loopback_static.sh`: `f503d0f8bb43a1efac5a0b6e61ee62f4ce44a0f9e033e0f377605ad241f33803`
- Hashes SHA256 de fuentes 1A (referencia histórica):
  - `src/flv.rs`: `bb2299e5a5e5cc034f847f2ddfb260ba14921fa27ee39ac276540ced47a7c817`
  - `src/splice.rs`: `e8359881a453574358953cc94dd8d7aca77fd4c563460ba22bb7dc11edd1c846`
  - `src/main.rs`: `87f8552d7555194a563a5a0e6fd1c36eceb5f8812c831da230776a9cceaf8386`
  - `src/lib.rs`: `6b124cf19607f3fd784bd8980762bc12792990903b21f70a0e87ebc68f63bf71`
  - `src/encoder.rs`: `914a0133bf41aebaef6512b707b1ff216acbc007190f2277db132ef132fd7173`
  - `scripts/validate_rust_flv.py`: `eb2c8517a7f562b5e8b807ede50a108823e04c09d583514498e086b100a13bcd`
  - `.github/workflows/exp-build.yml`: `44b2425ed35a5b71e1f2789ece2478c825232c0464d7d9a6707995a8b1d3d29d`

## Validación local serializada (1A): SUPERADA

Resultados reales registrados por el orquestador:

- Artifact CI: commit `d6067cc`, run `53155408660`, SHA256
  `4f8c382ed8ed459562dd83c4b690461230e9439acd03207a3855a15f393774a7`.
- Prueba 10 s:
  - 240 frames, keyframes 0/2/4/6/8 s.
  - `validate_rust_flv` OK; `ffmpeg` stderr vacío.
  - 8 zonas con `max_abs=0` / `frames_con_diff=0` / `PSNR=inf`.
  - Raw vídeo idéntico a base.
  - Annex B `--out -` idéntico byte a byte a base.
  - Default FFmpeg FLV idéntico byte a byte a base.
  - FLV 10 s SHA256: `ef4260e66ebe00140e3a09ae4677dc73cc231c40ab21fd619e1e68d2d9c4661e`.
- Prueba 120 s:
  - Run local directo: wall `27.277 s` (NO es prueba de pacing).
  - 2880 frames, 60 keyframes exactos 0..118 s.
  - Duración `ffprobe`: `119.977 s` (último timestamp).
  - `29,489,521` bytes, `1.966 Mbps`, 5168 frames AAC.
  - DTS vídeo `0..119958 ms` / audio `0..119977 ms`; decode limpio.
  - `encode_ms`: mediana `458.5`, max `550.2`.
  - RSS Rust: spread `0.06 MB`, drift `+0.04`; x264: spread `1.62`, drift `-0.06`;
    decoder: spread `0.50`, drift `+0.22`.
  - FLV SHA256: `205422e1de23d09d133fd1e35fd52b26653f1b6fc5159da3437949c59d065ec0`.
- Logs en `benchmarks/work/exp_flv/local-1a-10s` y
  `benchmarks/work/exp_flv/local-1a-120s` (ignorados por git).

## Validación loopback local serializada

### Probe loopback 10 s + ping durante media: COMPLETADO

Resultados reales obtenidos por el orquestador con el artifact
`e2fbebfe007ede252f3bfb9128c8e56b4dff1ae7478caead8ae3071dc5555b0e`:

- `scripts/test_rtmp_loopback_static.sh`: OK; `--print-config` con `TEXT` correcto
  `EN VIVO · #{chunk} · {time}`.
- `PING_DURING_MEDIA=1 LOOPS=1 MODE=text`: OK.
  - Probe log: `PING_RESPONSE_OK timestamp=0x12345678`, `media=673`,
    `ping_sent/ping_ok` true.
  - Telemetría final: `control_msgs=1`, `ping_responses=1`, `acks=0`; pacing final
    `target10000`, `slept1983`, `lag0`.
  - FLV validator: 240 frames / 431 AAC / DTS exactos / decode limpio.
  - FLV SHA256: `ef4260e66ebe00140e3a09ae4677dc73cc231c40ab21fd619e1e68d2d9c4661e`,
    IDÉNTICO byte a byte al FLV local 1A de 10 s.
  - Logs en `benchmarks/work/exp_flv/loopback-ping-10s` (ignorados por git).

### Prueba larga 120 s con probe: COMPLETADO

Resultados reales obtenidos por el orquestador con el artifact
`e2fbebfe007ede252f3bfb9128c8e56b4dff1ae7478caead8ae3071dc5555b0e` (el mismo
binario final; los cambios posteriores solo afectan a scripts/reporte):

- La emisión RTMP terminó correctamente.
- Probe: `media=8050`, `video=2881`, `audio=5169` (incluye sequence headers),
  `ping_sent=True` / `ping_ok=True`, `PING_RESPONSE_OK timestamp=0x12345678`.
- `validate_rust_flv.py`: `flags05`, `tags8050`, `video2880`,
  `DTS 0..119958`, `audio5168`, `DTS 0..119977`, `avcC 100/32`, `ASC 1210`,
  `44100 stereo`, `last119977`.
- `validate_live_flv.py`:
  - decode con stderr vacío; `duration=119.977 s`.
  - `size=29,489,521` bytes; `bitrate=1,966,344 bps`.
  - 60 keyframes exactos 0..118 s (intervalo 2.000 s); 2880 paquetes de vídeo.
  - 60 chunks: `encode_ms` mediana `468.6`, max `719.2`; vídeo medio
    `1795.8 kbps`.
  - RSS Rust: spread `0.10 MB`, drift `+0.10`; x264: spread `1.68`,
    drift `-0.56`; decoder: spread `0.66`, drift `-0.12`.
  - Wall calculado desde birth/modify del FLV: `120.001635 s`; speed `1.000x`,
    fps `24.00`; `VALIDACIÓN OK`.
- Telemetría final: `target120000`, `slept1982`, `lag0`; `control_msgs=1`,
  `ping_responses=1`, `acks=0`.
- FLV SHA256:
  `205422e1de23d09d133fd1e35fd52b26653f1b6fc5159da3437949c59d065ec0`,
  IDÉNTICO al FLV local 1A de 120 s.
- Logs en `benchmarks/work/exp_flv/loopback-ping-120s` (`validation.log`,
  `validator.log`, `wall.txt`, `SHA256SUMS`; ignorados por git).
- Nota de proceso (no es un fallo RTMP): el primer comando outer terminó con
  `rc=2` porque el subagente estaba editando el script mientras Bash lo leía
  (error de edición concurrente); la emisión RTMP y el FLV ya habían terminado
  correctamente. La validación posterior independiente pasó. El script final
  `f25c83b` ya pasó `bash -n` y el test estático.

### Modo listener FFmpeg: NO DISPONIBLE EN ESTE HOST (NO VALIDADO)

Evidencia real:

- El intento con listener FFmpeg falló ANTES de conectar con
  `RTMP_Connect0, failed to connect socket. 111 (Connection refused)`.
- Investigación: FFmpeg n6.1.6 local está configurado `--enable-librtmp`;
  `ffmpeg -h protocol=rtmp` lista librtmp AVOptions y NO ofrece `-listen`.
- Por tanto este host no puede usar el listener RTMP FFmpeg sugerido; no es fallo
  del cliente RTMP. No se declara ese modo validado.
- Detección reproducible:
  ```bash
  ffmpeg -hide_banner -h protocol=rtmp 2>&1 | grep -E -- '^[[:space:]]*-?listen([[:space:]]|$)'
  ```
- El script hace preflight con esa detección: con `SERVER_KIND=auto` (default) usa
  `probe` automáticamente si no aparece `-listen`; con `SERVER_KIND=ffmpeg` emite
  error claro y no intenta el listener; en hosts con `-listen` conserva el modo
  FFmpeg.

### Prueba local de Acknowledgement RTMP (Window Ack Size pequeño): COMPLETADA

Implementación preparada (sin resultados locales de esta prueba; el orquestador
la ejecutará):

- `scripts/rtmp_ping_probe.py` añade `--window-ack-size <bytes>` (default
  `262144`, `0` desactiva) y `--ack-timeout <s>` (default `10`). Tras publish
  envía `Window Acknowledgement Size` (tipo 5, message stream id 0), rellena con
  `User Control Stream Begin` (tipo 4 evento 0) hasta superar el umbral y exige
  `ACK_RECEIVED_OK seq=<u32>` al recibir `Acknowledgement` (tipo 3), con timeout
  acotado.
- `src/rtmp.rs` comprueba el umbral de Acknowledgement con cada mensaje recibido
  durante media (no solo con Window Ack Size) y emite tipo 3 desde el hilo
  escritor; test unitario de ventana pequeña/umbral/seq/cierre limpio añadido.
- `scripts/rtmp_loopback_test.sh` expone `WINDOW_ACK_SIZE` y `ACK_TIMEOUT` y
  exige `ACK_RECEIVED_OK` cuando `WINDOW_ACK_SIZE != 0`.
- Estado: COMPLETADA por el orquestador con el artifact final
  `54906c59ea549ffd37641af2c32970c9083591e92769c5eca038dc30afebecc1`
  (commit `1e58baa`, CI `53171857525`/`53171857486`).

Comando sugerido para 10 s:

```bash
SERVER_KIND=probe WINDOW_ACK_SIZE=262144 ACK_TIMEOUT=10 \
  PING_DURING_MEDIA=1 PING_AFTER_MEDIA=10 \
  H264_STRIPE_BIN=<bin> X264_BIN=<X264_BIN> ASSET_DIR=<ASSET> AUDIO_AAC=<AUDIO_AAC> \
  LOOPS=1 MODE=text scripts/rtmp_loopback_test.sh
```

Resultados Acknowledgement 10 s: COMPLETADOS.

- Probe: `PING_RESPONSE_OK timestamp=0x12345678`,
  `ACK_RECEIVED_OK seq=262150`, `window_ack_size=262144`, `ack_ok=True`,
  `ack_fill_bytes=262278`, media=673 (vídeo 241/audio432 incluyendo sequence
  headers).
- Cliente: `acks_sent=1`, `ping_responses=1`, `control_msgs=14573`;
  pacing final `target_ms=10000`, `slept_ms=1984`, `lag_ms=0`.
- FLV recibido válido y decode limpio: 240 frames de vídeo, 431 AAC, DTS
  exactos, SHA-256 `ef4260e6…`, idéntico al FLV local canónico de 10 s.
- El Acknowledgement se emitió desde el hilo escritor al cruzar el umbral
  acumulado sin bloquearlo. Logs en
  `benchmarks/work/integration/ack-loopback-10s/`.

### Compatibilidad de handshake RTMP (S1/S2) y prueba YouTube

- Corrección de interoperabilidad: el handshake simple ahora acepta S1 con
  bytes 4..8 (epoch/time) arbitrarios; exige S0 versión 3 y leer S1/S2 completos
  (1536 bytes cada uno). S2 se consume sin exigir eco exacto de C1 (sin
  validación criptográfica/digest); C2 sigue siendo eco exacto de S1.
- Motivo: la primera prueba contra YouTube no listado falló antes de
  connect/publish con `RTMP handshake: campo zero de S1 inválido` porque el
  servidor usa un epoch/time distinto de cero en S1.
- Prueba YouTube / Prueba B: PENDIENTE de repetición por el orquestador con el
  binario nuevo; no se declara YouTube validado.

### Herencia de estado por CSID en lector de control (segundo fallo Prueba B)

- Segundo fallo real en Prueba B contra YouTube no listado: handshake y publish
  pasaron, se envió chunk1 y a los ~4 s falló con
  `error: RTMP: cabecera fmt1 sin mensaje previo`.
- Causa: al iniciar publish, `start_control_reader()` creaba un
  `RtmpChunkReader::new()` nuevo y solo copiaba `chunk_size`, perdiendo el estado
  por CSID (timestamp, delta, longitud, tipo, stream_id, extended_timestamp,
  last_fmt) aprendido en connect/releaseStream/FCPublish/createStream/publish.
  YouTube envía su siguiente mensaje en csid3 con fmt1 heredando ese header.
- Corrección: el lector de control recibe un snapshot del estado de cabecera por
  CSID del reader principal (sin compartir buffers parciales; `chunk_size`
  conservado; `bytes_read` empieza en 0 para la ventana de Acknowledgement).
- Política fmt1/2/3 sin header previo real en el mismo CSID: se sigue rechazando
  como framing inválido; no se inventa `stream_id`/timestamp ni se oculta
  corrupción de framing. Tests añadidos para snapshot, fmt1 heredado y fmt1 sin
  estado previo.
- Prueba B: PENDIENTE de repetición por el orquestador con el binario nuevo; no
  se declara YouTube validado.

### Estado y recomendación de integración

- Probe loopback 10 s + ping: COMPLETADO.
- Probe loopback 120 s + ping: COMPLETADO.
- Prueba local de Acknowledgement RTMP (Window Ack Size pequeño): COMPLETADA.
- Listener FFmpeg: NO DISPONIBLE en este host (build `--enable-librtmp` sin
  `-listen`); no validado.
- YouTube: PENDIENTE de repetición de Prueba B; no validado. RTMPS y reconexión
  automática: NO evaluados.
- Recomendación de integración: el cliente/muxer Rust está listo para prueba
  real en el entorno destino (texto dinámico + audio + loop + RTMP
  loopback/ping/pacing/Ack); la integración en producción queda SUJETA A PRUEBA
  REAL. No se declara compatibilidad con YouTube.

### Comandos de validación loopback (sin YouTube ni `YT_KEY`)

```bash
# 0) Test estático (sin red): plantilla literal y rechazo de hosts no loopback.
scripts/test_rtmp_loopback_static.sh

# 1) Probe loopback + ping durante media (modo recomendado en este host):
PING_DURING_MEDIA=1 PING_AFTER_MEDIA=10 \
  H264_STRIPE_BIN=<bin> X264_BIN=<X264_BIN> ASSET_DIR=<ASSET> AUDIO_AAC=<AUDIO_AAC> \
  LOOPS=<N> MODE=text scripts/rtmp_loopback_test.sh

# 2) Probe loopback sin ping (o SERVER_KIND=auto en host sin -listen):
SERVER_KIND=probe H264_STRIPE_BIN=<bin> X264_BIN=<X264_BIN> ASSET_DIR=<ASSET> \
  AUDIO_AAC=<AUDIO_AAC> LOOPS=<N> MODE=text scripts/rtmp_loopback_test.sh

# 3) Listener FFmpeg (solo hosts con soporte -listen):
SERVER_KIND=ffmpeg ffmpeg -hide_banner -v error -y -listen 1 \
  -i rtmp://127.0.0.1:1935/live/test \
  -c copy -f flv benchmarks/work/exp_flv/loopback.flv

target/release/h264-stripe splice \
  --asset-dir <ASSET> --out rtmp://127.0.0.1:1935/live/test \
  --mux-engine rust --audio <AUDIO_AAC> \
  --mode text --region 0,16,480,32 \
  --text 'EN VIVO · #{chunk} · {time}' \
  --text-bg transparent --dynamic-text \
  --loop <N> --telemetry \
  --encoder x264-patched --x264-bin <X264_BIN> --deblock-idc2

# 4) Validación offline del FLV recibido:
python3 scripts/validate_rust_flv.py benchmarks/work/exp_flv/loopback.flv --fps 24
ffmpeg -v error -i benchmarks/work/exp_flv/loopback.flv -f null -

# 5) Prueba específica de Acknowledgement con ventana pequeña (10 s):
SERVER_KIND=probe WINDOW_ACK_SIZE=262144 ACK_TIMEOUT=10 \
  PING_DURING_MEDIA=1 PING_AFTER_MEDIA=10 \
  H264_STRIPE_BIN=<bin> X264_BIN=<X264_BIN> ASSET_DIR=<ASSET> AUDIO_AAC=<AUDIO_AAC> \
  LOOPS=1 MODE=text scripts/rtmp_loopback_test.sh
```
