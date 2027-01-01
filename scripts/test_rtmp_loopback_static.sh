#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SCRIPT="$ROOT/scripts/rtmp_loopback_test.sh"

fail() { echo "FAIL: $*" >&2; exit 1; }

# 1) Plantilla por defecto con llaves literal (no cortada por Bash).
out="$(RTMP_URL=rtmp://127.0.0.1:1935/live/test "$SCRIPT" --print-config)"
printf '%s\n' "$out" | grep -Fq 'TEXT=EN VIVO · #{chunk} · {time}' \
    || fail "plantilla por defecto cortada o incorrecta: $out"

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
