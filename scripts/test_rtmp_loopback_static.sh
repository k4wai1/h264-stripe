#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SCRIPT="$ROOT/scripts/rtmp_loopback_test.sh"

fail() { echo "FAIL: $*" >&2; exit 1; }

# 1) Plantilla por defecto con llaves literal (no cortada por Bash).
out="$(RTMP_URL=rtmp://127.0.0.1:1935/live/test "$SCRIPT" --print-config)"
printf '%s\n' "$out" | grep -Fq 'TEXT=EN VIVO · #{chunk} · {time}' \
    || fail "plantilla por defecto cortada o incorrecta: $out"
printf '%s\n' "$out" | grep -Fq 'WINDOW_ACK_SIZE=262144' \
    || fail "WINDOW_ACK_SIZE por defecto incorrecto: $out"
printf '%s\n' "$out" | grep -Fq 'ACK_TIMEOUT=10' \
    || fail "ACK_TIMEOUT por defecto incorrecto: $out"

# 1b) Ayuda del probe y del script documenta Window Ack/ACK.
script_help="$("$SCRIPT" --help)"
printf '%s\n' "$script_help" | grep -Fq 'WINDOW_ACK_SIZE' \
    || fail "help del script sin WINDOW_ACK_SIZE"
printf '%s\n' "$script_help" | grep -Fq 'ACK_TIMEOUT' \
    || fail "help del script sin ACK_TIMEOUT"
probe_help="$(python3 "$ROOT/scripts/rtmp_ping_probe.py" --help)"
printf '%s\n' "$probe_help" | grep -Fq -- '--window-ack-size' \
    || fail "help del probe sin --window-ack-size"
printf '%s\n' "$probe_help" | grep -Fq -- '--ack-timeout' \
    || fail "help del probe sin --ack-timeout"
printf '%s\n' "$probe_help" | grep -Fq 'ACK_RECEIVED_OK' \
    || fail "help del probe sin ACK_RECEIVED_OK"

# 2) Plantilla personalizada con placeholders.
out2="$(LIVE_TEXT='Hola #{chunk} {time}' RTMP_URL=rtmp://localhost:1935/live/test "$SCRIPT" --print-config)"
printf '%s\n' "$out2" | grep -Fq 'TEXT=Hola #{chunk} {time}' \
    || fail "plantilla personalizada incorrecta: $out2"

# 3) Loopback aceptado en IPv6 entre corchetes.
out3="$(RTMP_URL='rtmp://[::1]:1935/live/test' "$SCRIPT" --print-config)"
printf '%s\n' "$out3" | grep -Fq 'RTMP_URL=rtmp://[::1]:1935/live/test' \
    || fail "no aceptó loopback IPv6: $out3"

# 4) Hosts externos y esquemas no permitidos deben rechazarse.
for bad in \
    "rtmp://example.com/live/test" \
    "rtmp://127.0.0.1.evil.example/live/test" \
    "rtmp://localhost.evil.example/live/test" \
    "rtmp://192.168.1.10:1935/live/test" \
    "rtmps://127.0.0.1:1935/live/test" \
    "http://127.0.0.1/live/test"
do
    if RTMP_URL="$bad" "$SCRIPT" --print-config >/dev/null 2>&1; then
        fail "no rechazó URL no loopback/no RTMP: $bad"
    fi
done

echo "static rtmp loopback config/template OK"
