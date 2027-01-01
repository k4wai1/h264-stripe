# 04 — Plan de respaldo: Ruta 2 (parche mínimo en `x264`)

La Ruta 2 solo se activa si la Ruta 1 no supera los tests de aislamiento de costura o produce flujos inválidos. Su objetivo es eliminar en el encoder la causa raíz del drift: los vectores de movimiento verticales (y la interpolación subpíxel de 6 taps) de las franjas `top`/`bot` que, al decodificar el frame completo, referencian píxeles que pertenecen a otra franja.

## 1. Criterios concretos de activación

Evaluados sobre `fixtures/stress_motion_720p_10s.mp4` (obligatorio) y `stress_motion_1080p_10s.mp4` (si existe), con costuras `y=128` y `y=192`, editando una `region` dentro de `mid` y sin tocar `top.h264`/`bot.h264` en disco:

### Fallo duro (activar Ruta 2 inmediatamente)

1. **Error de bitstream/decodificación:** cualquier error o warning de slice/POC/MB/SPS/PPS en `ffmpeg -v error -f null -` o en decodificadores de prueba (por ejemplo VLC/mpv/navegador), tras descartar un bug del rewriter.
2. **Diferencia en zona estricta:** cualquier píxel en `top` (filas `0..123`) o `bot` (filas `196..H-1`) con `|A - B| > 0` respecto al splice base sin editar `mid`, en cualquier frame, plano o GOP.
3. **Drift en la zona de guarda:** en las 4 filas adyacentes a cada costura activa (`top` `124..127`, `bot` `192..195`), si se cumple alguno de:
   - `max_abs_diff > 2` (niveles 8-bit) en cualquier frame;
   - PSNR de la banda de guarda (luma) `< 45 dB` en cualquier frame;
   - el error aparece en un frame P y persiste o crece en frames posteriores del mismo GOP (drift no amortiguado), o aparece ya en el frame inmediatamente posterior al IDR y no decae a 0 al final del GOP.
4. **Artefacto visible:** bloqueo, línea o desplazamiento visible en revisión 1:1 en la costura de `top`/`bot` en el clip de estrés.
5. **Corrupción en decodificadores:** imagen corrupta, frames perdidos o errores de referencia en otro decodificador aunque `ffmpeg` no avise.

### Aceptación con nota (no activa Ruta 2)

- Diferencia **solo dentro del guard de 4 px**, `max_abs_diff <= 2` niveles, sin crecimiento por el GOP, sin artefacto visible y desapareciendo al inicio del siguiente IDR. Se documenta como efecto residual de interpolación/deblocking y se monitoriza.

### Qué no activa Ruta 2 por sí solo

- Que los benchmarks no alcancen los objetivos de rendimiento, memoria o disco pero T1/T2/T3 sean correctos. En ese caso se optimiza la Ruta 1 (preset, buffers, streaming, pipeline de `mid`).
- Diferencias de calidad global (PSNR) sin diferencias en `top`/`bot`.

## 2. Causa raíz esperada en la Ruta 1

Cada pieza se codifica como imagen independiente de altura `h_stripe`. El encoder de `top` solo conoce filas `0..127`; para un MB cerca del borde inferior, un vector de movimiento vertical puede apuntar hacia abajo más allá de la última fila, usando la extensión de borde (replicación de la fila 127) o una posición subpíxel cuya ventana de interpolación de 6 taps necesita muestras fuera de la pieza. Al decodificar el frame combinado, el decodificador dispone de filas reales de `mid` en `y >= 128` y aplica la interpolación con ellas; si `mid` cambia, la predicción del MB de `top` cambia y el error se propaga por los P-frames del GOP. El mismo mecanismo aparece en el borde superior de `bot` respecto a `mid`.

La interpolación de luminancia H.264 usa un filtro de 6 taps (±3 muestras); para que ninguna muestra de la ventana quede fuera de la franja se necesita un margen de seguridad de **4 px** (`3 px` de taps + redondeo/medio píxel).

## 3. Bosquejo del parche en `x264`

Objetivo: que el encoder de una pieza stripe no elija ningún vector de movimiento cuyo soporte de predicción/interpolación salga de su franja, manteniendo el bitstream resultante 100 % H.264 estándar (el decodificador no cambia).

### 3.1 Extensión de parámetros

Añadir a `x264_param_t` (y a `x264_param_parse`/CLI) un modo opcional, por ejemplo:

- `--stripe-mv-guard <px>` o `--stripe-safe-mv` con margen vertical de 4 px;
- alternativamente `--mv-vertical-bound top|bottom|both` si se quiere distinguir borde.

Sin este flag, `x264` mantiene su comportamiento actual (la Ruta 1 sigue siendo el modo por defecto del proyecto).

### 3.2 Limitación de vectores de movimiento

En las rutas de estimación/predicción de movimiento (`analyse.c`, `mvpred.c`, y validación de candidatos tipo P_SKIP/directos si aplica):

- Para cada MB de la pieza, calcular el rango vertical válido de `mv.y` (en unidades cuarto de píxel) tal que la posición de referencia más el soporte del filtro de 6 taps quede dentro de `[0, h_stripe - 1]`, con **margen de 4 px** en los bordes superior e inferior de la pieza (en la práctica: limitar la coordenada vertical de referencia a `[4 px, h_stripe - 4 px]` en los bordes que dan a una costura, o al rango equivalente según el MB).
- Aplicar el clamp a todos los candidatos de ME, a los predictores de MV (mediana/vecinos) y a los MVs finalmente codificados; si un predictor cae fuera, recortarlo antes de codificar y recalcular la predicción.
- Verificar que la decisión de modo (intra vs inter) se toma con los MVs ya restringidos; en MBs de borde puede favorecerse intra o referencias sin cruce de frontera.
- Mantener `idc=2` (deblocking off en bordes de slice) y las demás restricciones de la Ruta 1.

### 3.3 Alternativas descartadas

- **Añadir un guard de píxeles solapados entre franjas:** cambiaría los píxeles visibles o requeriría duplicar/recortar datos; complica el manifiesto y no elimina el problema de referencias.
- **Codificar todo en intra:** elimina el drift pero dispara el bitrate y rompe el objetivo de streaming.
- **Forzar `idc=1` (`--no-deblock`):** no impide que los MVs crucen la costura; solo elimina el filtrado en bordes.
- **Recortar la altura efectiva de `top` con padding negro:** el encoder seguiría usando extensión de borde en el padding, no hay garantía de que el decodificador vea lo mismo.

## 4. Proceso de implementación y aceptación de Ruta 2

1. Reproducir el fallo con T2 y guardar el frame/píxel exacto y el GOP donde aparece el drift.
2. Implementar el flag y el clamp de MVs en una copia local de `x264` (o fork mínimo) manteniendo compatibilidad con el resto de la API.
3. Compilar `x264`/`ffmpeg` con el parche y regenerar los assets de prueba con `--stripe-safe-mv` (o flag equivalente).
4. Repetir T1, T2 y T3: **criterio de aceptación:** `max_abs_diff == 0` en `top`/`bot` estricto y, idealmente, también en el guard de 4 px; sin errores de decodificación; sin artefactos visuales en la costura.
5. Medir regresión de benchmarks (fps, RSS/PSS, tamaño) frente a la Ruta 1 y documentar el coste del parche.
6. Mantener la Ruta 1 como modo por defecto si algún día pasa los tests sin parche; la Ruta 2 queda como modo explícito `--encoder-variant x264-stripe` o similar.

## 5. Compatibilidad y licencias

- `x264` es software libre GPL; un fork/parche debe publicarse bajo licencia compatible y documentar los cambios (el proyecto es GPL-3.0-or-later).
- El bitstream producido por la Ruta 2 sigue siendo H.264 estándar; no requiere cambios en el decodificador ni en el rewriter Rust (salvo validar los MVs restringidos).
- El parche debe mantener el soporte de `bf=0`, `ref=1`, `slices=1`, `open-gop=0`, `scenecut=0`, `mbtree=0`, `weightp=0` y GOP fijo 48 usados por el proyecto.
