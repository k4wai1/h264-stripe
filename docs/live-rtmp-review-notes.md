# Notas de revisión — emisión RTMP/FLV en vivo

Contexto: emisión de 2 minutos con `scripts/live_test_yt.sh` hacia YouTube RTMP,
usando H.264 crudo por `stdin` (`-c:v copy`) y audio AAC continuo en un muxer FLV.
En el dry-run local contra archivo (`-v error`) el stderr quedó vacío; estos dos
mensajes aparecieron al emitir a RTMP y quedan pendientes de revisar/decidir.

## 1. `Larger timestamp than 24-bit: 0xffffffec`

- `0xffffffec` en complemento a 2 de 32 bits equivale a **-20 ms**.
- Es un timestamp negativo inicial pequeño, habitual cuando el mux FLV arranca
  con AAC.
- No impide la emisión, pero conviene sanearlo para no arrastrar rarezas en
  emisiones largas (horas).
- Opciones a revisar:
  - añadir `-avoid_negative_ts make_zero` al `ffmpeg` de emisión;
  - o alinear el DTS inicial en un muxer propio.
- Verificar tras el cambio:
  - que el primer PTS/DTS de vídeo y audio quede en `0.000`;
  - que los keyframes sigan en `0, 2, 4, ..., 118 s`;
  - que no aparezca el aviso en stderr al emitir a RTMP.

## 2. `Failed to update header with corr...`

- Es un mensaje **totalmente normal e inofensivo** al escribir FLV hacia un
  flujo RTMP no seekable: al cerrar, FFmpeg no puede retroceder en el flujo para
  rellenar duración/tamaño en la cabecera.
- No requiere acción para la emisión en vivo, pero dejarlo documentado para no
  confundirlo con un fallo real.
- Si se quiere evitar el aviso, revisar si `-flvflags no_duration_filesize`
  aplica al caso RTMP y comprobar que YouTube acepta el flujo resultante.
