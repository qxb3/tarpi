#!/bin/sh
# tarpi installer: prebuilt binary from the latest GitHub release, a build
# from source, or the AUR package — your choice.
#
#   curl -fsSL https://raw.githubusercontent.com/qxb3/tarpi/main/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/qxb3/tarpi/main/install.sh | sh -s -- --method source
#
# Options:
#   --method binary|source|aur   install method (default: binary when a
#                                prebuilt asset exists for this system,
#                                otherwise source)
#   --variant default|tract|onnx|tract-onnx
#                                LocalOnnx runtime variant to install
#                                (default: default, no LocalOnnx runtime)
#   --version vX.Y.Z             release to install (default: latest)
#   --prefix DIR                 directory to install the binary into
#                                (default: ~/.local/bin, or $PREFIX/bin
#                                on Android/Termux)
#
# Environment equivalents: TARPI_VERSION, TARPI_METHOD, TARPI_VARIANT,
# TARPI_PREFIX.
# (The generic PREFIX env var is NOT used as the install dir: Termux sets
# it to its own usr/ root, which put the binary in usr/ instead of usr/bin/.)
set -eu

REPO="qxb3/tarpi"
BIN_DIR="${TARPI_PREFIX:-}"
METHOD="${TARPI_METHOD:-auto}"
VARIANT="${TARPI_VARIANT:-default}"
VERSION="${TARPI_VERSION:-}"
WORK=""

usage() {
    cat <<'EOF'
tarpi installer

usage: install.sh [--method binary|source|aur] [--variant default|tract|onnx|tract-onnx] [--version vX.Y.Z] [--prefix DIR]

  --method binary   download the prebuilt release binary for this system
                    (default when one exists)
  --method source   download the release tarball and build it with cargo
  --method aur      install tarpi-bin from the AUR with yay or paru
  --variant NAME    LocalOnnx runtime variant (default: default)
                    default     no LocalOnnx runtime
                    tract       LocalOnnx with Tract
                    onnx        LocalOnnx with ONNX Runtime
                    tract-onnx  LocalOnnx with Tract and ONNX Runtime
  --version vX.Y.Z  install that release instead of the latest
  --prefix DIR      directory to install the binary into
                    (default ~/.local/bin; on Android/Termux, $PREFIX/bin)
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        --method|--variant|--version|--prefix)
            if [ $# -lt 2 ]; then
                echo "install.sh: option $1 requires a value" >&2
                usage >&2
                exit 2
            fi
            case "$1" in
                --method) METHOD=$2 ;;
                --variant) VARIANT=$2 ;;
                --version) VERSION=$2 ;;
                --prefix) BIN_DIR=$2 ;;
            esac
            shift 2
            ;;
        --method=*) METHOD=${1#--method=}; shift ;;
        --variant=*) VARIANT=${1#--variant=}; shift ;;
        --version=*) VERSION=${1#--version=}; shift ;;
        --prefix=*) BIN_DIR=${1#--prefix=}; shift ;;
        -h|--help) usage; exit 0 ;;
        *) echo "install.sh: unknown option: $1" >&2; usage >&2; exit 2 ;;
    esac
done

case "$METHOD" in
    auto|binary|source|aur) ;;
    *) echo "install.sh: unknown method: $METHOD (binary, source or aur)" >&2; exit 2 ;;
esac

case "$VARIANT" in
    default|none) VARIANT=default ;;
    tract) ;;
    onnx) ;;
    tract-onnx|tract_onnx|both) VARIANT=tract-onnx ;;
    *) echo "install.sh: unknown variant: $VARIANT (default, tract, onnx or tract-onnx)" >&2; exit 2 ;;
esac

case "$VARIANT" in
    default)
        VARIANT_SLUG=""
        VARIANT_FEATURES=""
        ;;
    tract)
        VARIANT_SLUG="-tract"
        VARIANT_FEATURES="tract"
        ;;
    onnx)
        VARIANT_SLUG="-onnx"
        VARIANT_FEATURES="onnx"
        ;;
    tract-onnx)
        VARIANT_SLUG="-tract-onnx"
        VARIANT_FEATURES="tract,onnx"
        ;;
esac
AUR_PACKAGE="tarpi-bin$VARIANT_SLUG"

cleanup() {
    [ -n "$WORK" ] && rm -rf "$WORK"
}
trap cleanup 0 HUP INT TERM

mkwork() {
    WORK=$(mktemp -d)
}

# download URL DEST / fetch URL (to stdout)
if command -v curl >/dev/null 2>&1; then
    download() { curl -fsSL -o "$2" "$1"; }
elif command -v wget >/dev/null 2>&1; then
    download() { wget -q -O "$2" "$1"; }
else
    echo "install.sh: need curl or wget to download tarpi" >&2
    exit 1
fi

latest_version() {
    # The /releases/latest redirect lands on /releases/tag/<version>.
    url=$(curl -fsSLI -o /dev/null -w '%{url_effective}' \
        "https://github.com/$REPO/releases/latest" 2>/dev/null || true)
    [ -n "$url" ] && printf '%s\n' "${url##*/}"
}

resolve_version() {
    if [ -z "$VERSION" ]; then
        VERSION=$(latest_version || true)
    fi
    if [ -z "$VERSION" ]; then
        echo "install.sh: could not find the latest tarpi release" >&2
        echo "             (network needed; or pass --version vX.Y.Z)" >&2
        exit 1
    fi
    case "$VERSION" in
        v*) ;;
        *) VERSION="v$VERSION" ;;
    esac
}

# True (0) on Android/Termux: by TERMUX_VERSION, uname -o, or getprop.
is_android() {
    [ -n "${TERMUX_VERSION:-}" ] && return 0
    [ "$(uname -o 2>/dev/null || true)" = "Android" ] && return 0
    command -v getprop >/dev/null 2>&1 && return 0
    return 1
}

# Where the binary goes when --prefix/TARPI_PREFIX did not say: Termux's
# $PREFIX/bin (its PREFIX env var is the usr/ root, on PATH as usr/bin),
# else ~/.local/bin.
resolve_bin_dir() {
    if [ -n "$BIN_DIR" ]; then
        return 0
    fi
    if is_android; then
        BIN_DIR="${PREFIX:-$HOME}/bin"
    else
        BIN_DIR="$HOME/.local/bin"
    fi
}

# The prebuilt asset name for this system, empty if none exists.
detect_asset() {
    arch=$(uname -m)
    case "$arch" in
        x86_64|amd64) a=x86_64 ;;
        aarch64|arm64) a=aarch64 ;;
        # armv8l is a 32-bit userspace on 64-bit ARM hardware (what some
        # Android phones report): the armv7 build is the one that runs there.
        armv7*|armhf|armv8l) a=armv7 ;;
        *) a="" ;;
    esac
    [ -z "$a" ] && return 0

    android=0
    is_android && android=1

    if [ "$android" -eq 1 ]; then
        case "$a" in
            x86_64) echo "tarpi-x86_64-linux-android" ;;
            aarch64) echo "tarpi-aarch64-linux-android" ;;
            armv7) echo "tarpi-armv7-linux-androideabi" ;;
        esac
    else
        case "$a" in
            x86_64) echo "tarpi-x86_64-unknown-linux-gnu" ;;
            aarch64) echo "tarpi-aarch64-unknown-linux-gnu" ;;
            armv7) echo "tarpi-armv7-unknown-linux-gnueabihf" ;;
        esac
    fi
}

install_runtime_libs() {
    # Copy ONNX Runtime's Dawn dynamic library next to tarpi when the build
    # produced one (Linux x86_64 / macOS arm64 / Windows MSVC ORT builds).
    dir=$(dirname "$1")
    for lib in "$dir"/*webgpu_dawn*; do
        [ -e "$lib" ] || continue
        base=${lib##*/}
        cp -L "$lib" "$BIN_DIR/$base" 2>/dev/null || true
    done
}

install_binary_dest() {
    # $1 = path of the downloaded binary
    resolve_bin_dir
    dest="$BIN_DIR/tarpi"
    mkdir -p "$BIN_DIR"
    cp "$1" "$dest"
    chmod +x "$dest"
    install_runtime_libs "$1"
    echo "installed: $dest"
}

install_binary() {
    # $1 = asset name
    resolve_version
    mkwork
    url="https://github.com/$REPO/releases/download/$VERSION/$1"
    echo "downloading tarpi $VERSION ($1)..."
    if ! download "$url" "$WORK/tarpi"; then
        return 1
    fi
    install_binary_dest "$WORK/tarpi"
    case "$1" in
        tarpi-x86_64-unknown-linux-gnu-onnx|tarpi-x86_64-unknown-linux-gnu-tract-onnx)
            if download "https://github.com/$REPO/releases/download/$VERSION/libwebgpu_dawn.so" "$WORK/libwebgpu_dawn.so" 2>/dev/null; then
                cp "$WORK/libwebgpu_dawn.so" "$BIN_DIR/libwebgpu_dawn.so"
            fi
            ;;
    esac
}

install_source() {
    if ! command -v cargo >/dev/null 2>&1; then
        # On Termux, Rust is one pkg away; fetch it instead of giving up.
        if command -v pkg >/dev/null 2>&1 && [ -n "${TERMUX_VERSION:-}" ]; then
            echo "cargo not found; installing Rust with pkg (one-time)..."
            pkg install -y rust
        fi
    fi
    if ! command -v cargo >/dev/null 2>&1; then
        echo "install.sh: cargo not found. Install Rust from https://rustup.rs" >&2
        echo "             (on Termux: pkg install rust), then re-run with --method source," >&2
        echo "             or use --method binary." >&2
        exit 1
    fi
    resolve_version
    mkwork
    if [ -n "$VARIANT_FEATURES" ]; then
        echo "building tarpi $VERSION from source with features $VARIANT_FEATURES (this takes a few minutes)..."
    else
        echo "building tarpi $VERSION from source (this takes a few minutes)..."
    fi
    download "https://github.com/$REPO/archive/refs/tags/$VERSION.tar.gz" "$WORK/tarpi.tar.gz"
    tar -xzf "$WORK/tarpi.tar.gz" -C "$WORK"
    if [ -n "$VARIANT_FEATURES" ]; then
        (cd "$WORK/tarpi-${VERSION#v}" && cargo build --release --locked --features "$VARIANT_FEATURES")
    else
        (cd "$WORK/tarpi-${VERSION#v}" && cargo build --release --locked)
    fi
    install_binary_dest "$WORK/tarpi-${VERSION#v}/target/release/tarpi"
}

install_aur() {
    if command -v yay >/dev/null 2>&1; then
        yay -S --noconfirm "$AUR_PACKAGE"
    elif command -v paru >/dev/null 2>&1; then
        paru -S --noconfirm "$AUR_PACKAGE"
    else
        echo "install.sh: no AUR helper (yay/paru) found." >&2
        echo "             Install one, or use --method binary / --method source." >&2
        exit 1
    fi
}

report_installed() {
    resolve_bin_dir
    if [ -x "$BIN_DIR/tarpi" ]; then
        "$BIN_DIR/tarpi" --version || true
        case ":$PATH:" in
            *":$BIN_DIR:"*) ;;
            *) echo "note: $BIN_DIR is not on your PATH; add it or run $BIN_DIR/tarpi directly." ;;
        esac
    elif command -v tarpi >/dev/null 2>&1; then
        tarpi --version || true
    fi
}

case "$METHOD" in
    aur)
        install_aur
        ;;
    source)
        install_source
        ;;
    binary)
        asset=$(detect_asset)
        if [ -z "$asset" ]; then
            echo "install.sh: no prebuilt binary for this system (use --method source)" >&2
            exit 1
        fi
        install_binary "${asset}${VARIANT_SLUG}"
        ;;
    auto)
        asset=$(detect_asset)
        if [ -n "$asset" ] && install_binary "${asset}${VARIANT_SLUG}"; then
            :
        else
            echo "no usable prebuilt binary here; building from source instead..." >&2
            install_source
        fi
        ;;
esac

report_installed
