#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if [ "$#" -lt 2 ]; then
    cat >&2 <<'EOF'
Uso:
  scripts/exp_mid_rc_final.sh --finalist <preset:la> --finalist <preset:la> [opciones]

Ejecuta en serie 120 s (720p, loop=12) de baseline (--baseline, por defecto
medium:40) + dos finalistas, y confirmación rápida 1080p de los finalistas.
Opciones adicionales: --reps N (120 s, por defecto 1),
--confirm-reps N (1080p, por defecto 1), --asset-dir, --asset-dir-1080,
--fixture, --fixture-1080, --noop, --noop-1080, --prepare-bin,
--out-dir, --bin, --x264-bin, --work-dir.
Por defecto el asset 720p es benchmarks/work/yt_lite/asset (solo lectura).
EOF
    exit 2
fi

exec python3 "$ROOT/scripts/exp_mid_rc_tuning.py" final "$@"
