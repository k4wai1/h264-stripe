#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
X264_URL="https://code.videolan.org/videolan/x264.git"
X264_COMMIT="0480cb05fa188d37ae87e8f4fd8f1aea3711f7ee"
SRC="$ROOT/.vendor/x264"
BUILD_ROOT="$ROOT/.vendor/build"
PATCH="$ROOT/patches/x264-strict-vertical-bounds.patch"
BIN_DIR="$ROOT/bin"
NO_ASM=0
SKIP_MUSL=0
SKIP_NATIVE=0

while [ $# -gt 0 ]; do
    case "$1" in
        --disable-asm) NO_ASM=1 ;;
        --skip-musl) SKIP_MUSL=1 ;;
        --skip-native) SKIP_NATIVE=1 ;;
        -h|--help)
            echo "uso: $0 [--disable-asm] [--skip-musl] [--skip-native]"
            echo "compila x264 $X264_COMMIT con patches/x264-strict-vertical-bounds.patch"
            exit 0
            ;;
        *) echo "opción desconocida: $1" >&2; exit 2 ;;
    esac
    shift
done

[ -f "$PATCH" ] || { echo "falta $PATCH" >&2; exit 1; }
if [ "$NO_ASM" = 0 ]; then
    command -v nasm >/dev/null 2>&1 || { echo "nasm no está instalado; instálelo o use --disable-asm explícitamente" >&2; exit 1; }
    echo "nasm: $(nasm -v)"
fi
mkdir -p "$ROOT/.vendor" "$BUILD_ROOT" "$BIN_DIR"

if [ ! -d "$SRC/.git" ]; then
    git clone --filter=blob:none --no-checkout "$X264_URL" "$SRC"
fi
git -C "$SRC" fetch --quiet origin "$X264_COMMIT" || true
git -C "$SRC" checkout --quiet --detach "$X264_COMMIT"
git -C "$SRC" reset --quiet --hard "$X264_COMMIT"
git -C "$SRC" clean -fdxq
ACTUAL="$(git -C "$SRC" rev-parse HEAD)"
[ "$ACTUAL" = "$X264_COMMIT" ] || { echo "commit incorrecto: $ACTUAL" >&2; exit 1; }
echo "x264 commit: $ACTUAL"
echo "patch sha256: $(sha256sum "$PATCH" | awk '{print $1}')"
git -C "$SRC" apply --check "$PATCH"
git -C "$SRC" apply "$PATCH"

CONFIG_FLAGS=(
    --disable-lavf --disable-ffms --disable-swscale
    --disable-gpac --disable-lsmash --disable-opencl
    --bit-depth=8 --chroma-format=420
)
if [ "$NO_ASM" = 1 ]; then
    CONFIG_FLAGS+=(--disable-asm)
    echo "aviso: build explícito con --disable-asm (sin ensamblador)"
fi

prepare_copy() {
    local dst="$1"
    rm -rf "$dst"
    cp -a "$SRC" "$dst"
    rm -rf "$dst/.git"
}

build_one() {
    local tag="$1" out="$2" musl="$3"
    local bdir="$BUILD_ROOT/x264-$tag"
    prepare_copy "$bdir"
    local clog="$BUILD_ROOT/configure-$tag.log"
    echo "== configurando $tag =="
    if [ "$musl" = 1 ]; then
        (
            cd "$bdir"
            CC=x86_64-linux-musl-gcc ./configure --host=x86_64-linux-musl \
                --cross-prefix=x86_64-linux-musl- "${CONFIG_FLAGS[@]}"
        ) 2>&1 | tee "$clog"
    else
        (cd "$bdir" && ./configure "${CONFIG_FLAGS[@]}") 2>&1 | tee "$clog"
    fi
    if [ "$NO_ASM" = 0 ]; then
        grep -q '^asm: *yes' "$clog" || { echo "configure no habilitó ensamblador (asm != yes)" >&2; exit 1; }
    else
        grep -q '^asm: *no' "$clog" || { echo "configure inesperadamente habilitó ensamblador en modo --disable-asm" >&2; exit 1; }
    fi
    echo "== compilando $tag =="
    make -C "$bdir" -j"$(nproc)" >/dev/null
    install -m 0755 "$bdir/x264" "$out"
    echo "binario: $out"
    file "$out"
    if command -v ldd >/dev/null 2>&1; then
        ldd "$out" 2>&1 || true
    fi
    sha256sum "$out" | tee "$out.sha256"
}

NATIVE_IS_MUSL=0
if [ "$SKIP_NATIVE" = 0 ]; then
    build_one native "$BIN_DIR/x264-stripe-enc" 0
    if file "$BIN_DIR/x264-stripe-enc" | grep -q 'musl'; then
        NATIVE_IS_MUSL=1
        echo "nativo ya es musl; se omite el build musl separado"
    fi
fi
if [ "$SKIP_MUSL" = 0 ] && [ "$NATIVE_IS_MUSL" = 0 ]; then
    if ! command -v x86_64-linux-musl-gcc >/dev/null 2>&1; then
        echo "musl: x86_64-linux-musl-gcc no disponible; build musl omitido" >&2
    else
        if ! build_one musl "$BIN_DIR/x264-stripe-enc-musl" 1; then
            echo "musl: build best-effort falló; se conserva el binario nativo" >&2
        fi
    fi
fi

echo "patch sha256: $(sha256sum "$PATCH" | awk '{print $1}')"
