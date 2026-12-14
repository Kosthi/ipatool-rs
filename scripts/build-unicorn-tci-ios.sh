#!/usr/bin/env bash
# Reproducible iOS ARM64 static build script for Unicorn 2.1.4 with QEMU 5.0.1 TCI.
# Produces a zero-JIT (W^X / App Sandbox compliant) libunicorn.a for ipatool-core's
# `unicorn-tci` feature.
#
# `--host` builds the same TCI archive for the macOS host instead (default output
# `.cache/unicorn-tci-host`), so `cargo test --features unicorn-tci` can exercise it:
#   UNICORN_TCI_LIB_DIR=.cache/unicorn-tci-host \
#     cargo test -p ipatool-core --no-default-features --features unicorn-tci

set -euo pipefail

PREPARE_ONLY=0
HOST_BUILD=0
for arg in "$@"; do
    case "$arg" in
        --prepare-only)
            PREPARE_ONLY=1
            ;;
        --host)
            HOST_BUILD=1
            ;;
        *)
            echo "error: unknown argument '$arg' (supported: --prepare-only, --host)" >&2
            exit 1
            ;;
    esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd -P)"
PATCH_FILE="$REPO_ROOT/patches/unicorn-2.1.4-tci.patch"

UNICORN_VERSION="2.1.4"
UNICORN_COMMIT="8028ec436f2d9376525352dd38ed9ed6b9f6be10"
UNICORN_REPO_URL="${UNICORN_REPO_URL:-https://github.com/unicorn-engine/unicorn.git}"

UNICORN_ARCH="${UNICORN_ARCH:-x86}"
if [[ "$HOST_BUILD" -eq 1 ]]; then
    SYSTEM_NAME="Darwin"
    SDK="macosx"
    ARCH="$(uname -m)"
    # Matches rustc's default for aarch64-apple-darwin, so the test binary links cleanly.
    DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}"
    # Prevent caller/CI iOS env vars (e.g. IPHONEOS_DEPLOYMENT_TARGET) from making clang
    # target iOS against MacOSX.sdk during `qemu/configure`.
    unset IPHONEOS_DEPLOYMENT_TARGET TVOS_DEPLOYMENT_TARGET XROS_DEPLOYMENT_TARGET SDKROOT
    export MACOSX_DEPLOYMENT_TARGET="$DEPLOYMENT_TARGET"
    # Not `UNICORN_TCI_LIB_DIR`: that names the iOS archive, which this must not overwrite.
    DEFAULT_OUT_DIR="$REPO_ROOT/.cache/unicorn-tci-host"
else
    SYSTEM_NAME="iOS"
    SDK="${IOS_SDK:-iphoneos}"
    ARCH="${IOS_ARCH:-arm64}"
    DEPLOYMENT_TARGET="${IOS_DEPLOYMENT_TARGET:-15.0}"
    unset MACOSX_DEPLOYMENT_TARGET SDKROOT
    export IPHONEOS_DEPLOYMENT_TARGET="$DEPLOYMENT_TARGET"
    DEFAULT_OUT_DIR="${UNICORN_TCI_LIB_DIR:-$REPO_ROOT/.cache/unicorn-tci-ios}"
fi

WORK_DIR="${WORK_DIR:-$REPO_ROOT/.cache/unicorn-tci-build}"
if [[ "$WORK_DIR" != /* ]]; then
    WORK_DIR="$REPO_ROOT/$WORK_DIR"
fi
SRC_DIR="$WORK_DIR/unicorn-$UNICORN_VERSION"
BUILD_DIR="$WORK_DIR/build-$SDK-$ARCH"

OUT_DIR="${OUT_DIR:-$DEFAULT_OUT_DIR}"
if [[ "$OUT_DIR" != /* ]]; then
    OUT_DIR="$REPO_ROOT/$OUT_DIR"
fi

if [[ ! -f "$PATCH_FILE" ]]; then
    echo "error: patch file not found at $PATCH_FILE" >&2
    exit 1
fi

if ! command -v git >/dev/null 2>&1; then
    echo "error: required command 'git' not found in PATH" >&2
    exit 1
fi

if [[ "$PREPARE_ONLY" -ne 1 ]]; then
    if [[ "$(uname -s)" != "Darwin" ]]; then
        echo "error: building libunicorn.a requires macOS with Xcode Command Line Tools / Xcode installed." >&2
        exit 1
    fi

    for cmd in cmake xcrun ranlib; do
        if ! command -v "$cmd" >/dev/null 2>&1; then
            echo "error: required command '$cmd' not found in PATH" >&2
            exit 1
        fi
    done

    # A full SDK path: Unicorn passes CMAKE_OSX_SYSROOT verbatim to QEMU as `-isysroot`.
    SDK_PATH="$(xcrun --sdk "$SDK" --show-sdk-path)"
    CC_BIN="$(xcrun --sdk "$SDK" --find clang)"
    AR_BIN="$(xcrun --sdk "$SDK" --find ar)"
    RANLIB_BIN="$(xcrun --sdk "$SDK" --find ranlib)"
    JOBS="${JOBS:-$(sysctl -n hw.ncpu 2>/dev/null || echo 4)}"
fi

echo "==> Preparing Unicorn $UNICORN_VERSION ($UNICORN_COMMIT) for $SDK ($ARCH, min $SYSTEM_NAME $DEPLOYMENT_TARGET)"
mkdir -p "$WORK_DIR"

# Prevent git commands inside $SRC_DIR from ever traversing upward into $REPO_ROOT/.git
# if $SRC_DIR/.git was interrupted or partially cleaned.
export GIT_CEILING_DIRECTORIES="$WORK_DIR"

if [[ ! -f "$SRC_DIR/.git/HEAD" ]] || [[ "$(git -C "$SRC_DIR" rev-parse --git-dir 2>/dev/null || true)" != ".git" ]]; then
    rm -rf "$SRC_DIR"
    git clone --depth 1 --branch "$UNICORN_VERSION" "$UNICORN_REPO_URL" "$SRC_DIR"
else
    git -C "$SRC_DIR" remote set-url origin "$UNICORN_REPO_URL"
    if [[ "$(git -C "$SRC_DIR" rev-parse --verify "refs/tags/$UNICORN_VERSION^{commit}" 2>/dev/null || true)" != "$UNICORN_COMMIT" ]]; then
        git -C "$SRC_DIR" fetch --depth 1 --force origin "refs/tags/$UNICORN_VERSION:refs/tags/$UNICORN_VERSION"
    fi
fi

git -C "$SRC_DIR" checkout --force --detach "refs/tags/$UNICORN_VERSION"
git -C "$SRC_DIR" reset --hard "refs/tags/$UNICORN_VERSION"
git -C "$SRC_DIR" clean -fdx

ACTUAL_COMMIT="$(git -C "$SRC_DIR" rev-parse HEAD)"
if [[ "$ACTUAL_COMMIT" != "$UNICORN_COMMIT" ]]; then
    echo "error: Unicorn tag '$UNICORN_VERSION' resolved to $ACTUAL_COMMIT, expected $UNICORN_COMMIT" >&2
    exit 1
fi

echo "==> Applying TCI patch: $PATCH_FILE"
git -C "$SRC_DIR" apply --check "$PATCH_FILE"
git -C "$SRC_DIR" apply "$PATCH_FILE"

if [[ "$PREPARE_ONLY" -eq 1 ]]; then
    echo "==> Unicorn $UNICORN_VERSION ($ACTUAL_COMMIT) source prepared and patched successfully at $SRC_DIR"
    exit 0
fi

rm -rf "$BUILD_DIR"
echo "==> Configuring CMake (UNICORN_TCI=ON, UNICORN_ARCH=$UNICORN_ARCH)"
cmake -S "$SRC_DIR" -B "$BUILD_DIR" \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_SYSTEM_NAME="$SYSTEM_NAME" \
    -DCMAKE_OSX_SYSROOT="$SDK_PATH" \
    -DCMAKE_OSX_ARCHITECTURES="$ARCH" \
    -DCMAKE_OSX_DEPLOYMENT_TARGET="$DEPLOYMENT_TARGET" \
    -DCMAKE_C_COMPILER="$CC_BIN" \
    -DCMAKE_AR="$AR_BIN" \
    -DCMAKE_RANLIB="$RANLIB_BIN" \
    -DBUILD_SHARED_LIBS=OFF \
    -DUNICORN_LEGACY_STATIC_ARCHIVE=ON \
    -DUNICORN_BUILD_TESTS=OFF \
    -DUNICORN_INSTALL=OFF \
    -DUNICORN_ARCH="$UNICORN_ARCH" \
    -DUNICORN_TCI=ON

echo "==> Building libunicorn.a ($JOBS parallel jobs)"
cmake --build "$BUILD_DIR" -j"$JOBS"

ARCHIVE_SRC="$BUILD_DIR/libunicorn.a"
if [[ ! -s "$ARCHIVE_SRC" ]]; then
    echo "error: expected static archive not found at $ARCHIVE_SRC" >&2
    exit 1
fi

mkdir -p "$OUT_DIR"
cp -f "$ARCHIVE_SRC" "$OUT_DIR/libunicorn.a"
"$RANLIB_BIN" "$OUT_DIR/libunicorn.a"
rm -rf "$OUT_DIR/include"
mkdir -p "$OUT_DIR/include"
cp -R "$SRC_DIR/include/unicorn" "$OUT_DIR/include/unicorn"

if command -v lipo >/dev/null 2>&1; then
    echo "==> Archive architecture info:"
    lipo -info "$OUT_DIR/libunicorn.a"
fi

ls -lh "$OUT_DIR/libunicorn.a"
echo "==> Built Unicorn-TCI static archive for $SYSTEM_NAME ($ARCH) successfully."
echo "    export UNICORN_TCI_LIB_DIR=\"$OUT_DIR\""
