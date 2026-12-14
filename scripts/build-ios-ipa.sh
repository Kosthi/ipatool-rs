#!/usr/bin/env bash
# End-to-end iOS ad-hoc signed IPA build script (macOS + Xcode + Rust + XcodeGen):
# 1. Builds Unicorn 2.1.4 + QEMU TCI static archive (`libunicorn.a`) for iOS arm64
# 2. Builds `libipatool_ffi.a` (`aarch64-apple-ios`, `--release`)
# 3. Generates fresh Swift UniFFI bindings (`ios/Generated/ipatool_ffi.swift` & `.h`)
# 4. Generates `ios/IpatoolIOS.xcodeproj` with XcodeGen and builds `IpatoolIOS.app`, versioned
#    as the workspace version in `Cargo.toml` (`MARKETING_VERSION`)
# 5. Applies ad-hoc signature (`codesign --sign -`) and packages `ipatool-ios.ipa`

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd -P)"
cd "$REPO_ROOT"

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "error: scripts/build-ios-ipa.sh must be executed on macOS with Xcode installed." >&2
    exit 1
fi

for cmd in cargo rustup cmake xcodegen xcodebuild codesign ditto; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
        echo "error: required tool '$cmd' is missing from PATH" >&2
        exit 1
    fi
done

# The app ships as the workspace version, so the IPA never drifts from the Rust crates.
APP_VERSION="$(awk -F'"' '/^\[/ { section = $0 } section == "[workspace.package]" && /^version *=/ { print $2; exit }' Cargo.toml)"
if [[ -z "$APP_VERSION" ]]; then
    echo "error: could not read [workspace.package] version from Cargo.toml" >&2
    exit 1
fi

export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-15.0}"
UNICORN_OUT_DIR="${UNICORN_TCI_LIB_DIR:-$REPO_ROOT/.cache/unicorn-tci-ios}"
if [[ "$UNICORN_OUT_DIR" != /* ]]; then
    UNICORN_OUT_DIR="$REPO_ROOT/$UNICORN_OUT_DIR"
fi

if [[ ! -s "$UNICORN_OUT_DIR/libunicorn.a" ]]; then
    echo "==> [1/5] Building Unicorn-TCI static archive for iOS arm64"
    OUT_DIR="$UNICORN_OUT_DIR" IOS_DEPLOYMENT_TARGET="$IPHONEOS_DEPLOYMENT_TARGET" \
        "$REPO_ROOT/scripts/build-unicorn-tci-ios.sh"
else
    echo "==> [1/5] Reusing cached Unicorn-TCI archive at $UNICORN_OUT_DIR/libunicorn.a"
fi

if [[ ! -s "$UNICORN_OUT_DIR/libunicorn.a" ]]; then
    echo "error: expected Unicorn-TCI static archive not found at $UNICORN_OUT_DIR/libunicorn.a" >&2
    exit 1
fi

export UNICORN_TCI_LIB_DIR="$UNICORN_OUT_DIR"

echo "==> [2/5] Building ipatool-ffi staticlib (aarch64-apple-ios, release)"
rustup target add aarch64-apple-ios >/dev/null 2>&1 || true
cargo build -p ipatool-ffi --release --locked --target aarch64-apple-ios

FFI_STATIC_LIB="$REPO_ROOT/target/aarch64-apple-ios/release/libipatool_ffi.a"
if [[ ! -f "$FFI_STATIC_LIB" ]]; then
    echo "error: expected static library not found at $FFI_STATIC_LIB" >&2
    exit 1
fi

echo "==> [3/5] Generating Swift bindings via uniffi-bindgen"
mkdir -p "$REPO_ROOT/ios/Generated"
cargo run -p ipatool-ffi --features bindgen-cli --locked --bin uniffi-bindgen -- \
    generate \
    --library "$FFI_STATIC_LIB" \
    --language swift \
    --out-dir "$REPO_ROOT/ios/Generated"
# Remove modulemap so Xcode uses SWIFT_OBJC_BRIDGING_HEADER cleanly across Xcode 15/16
rm -f "$REPO_ROOT/ios/Generated/"*.modulemap

echo "==> [4/5] Generating Xcode project via XcodeGen & building unsigned Release app (v$APP_VERSION)"
xcodegen generate --spec "$REPO_ROOT/ios/project.yml" --project "$REPO_ROOT/ios"

DERIVED_DATA="$REPO_ROOT/build/ios-derived"
rm -rf "$DERIVED_DATA"

xcodebuild \
    -project "$REPO_ROOT/ios/IpatoolIOS.xcodeproj" \
    -scheme IpatoolIOS \
    -configuration Release \
    -sdk iphoneos \
    -arch arm64 \
    -derivedDataPath "$DERIVED_DATA" \
    MARKETING_VERSION="$APP_VERSION" \
    UNICORN_TCI_LIB_DIR="$UNICORN_OUT_DIR" \
    CODE_SIGN_IDENTITY="" \
    CODE_SIGNING_REQUIRED=NO \
    CODE_SIGNING_ALLOWED=NO \
    ONLY_ACTIVE_ARCH=NO \
    build

APP_PATH="$DERIVED_DATA/Build/Products/Release-iphoneos/IpatoolIOS.app"
if [[ ! -d "$APP_PATH" ]]; then
    echo "error: built IpatoolIOS.app not found at $APP_PATH" >&2
    exit 1
fi

for lang in en zh-Hans; do
    if [[ ! -f "$APP_PATH/$lang.lproj/Localizable.strings" ]]; then
        echo "error: missing bundled localization $lang.lproj/Localizable.strings in $APP_PATH" >&2
        exit 1
    fi
done

BUILT_VERSION="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$APP_PATH/Info.plist")"
if [[ "$BUILT_VERSION" != "$APP_VERSION" ]]; then
    echo "error: built app version '$BUILT_VERSION' does not match Cargo.toml version '$APP_VERSION'" >&2
    exit 1
fi

echo "==> [5/5] Applying ad-hoc signature & packaging ipatool-ios.ipa"
codesign --force --deep --sign - "$APP_PATH"
codesign --verify --deep --strict "$APP_PATH"

STAGE_DIR="$REPO_ROOT/build/ipa-stage"
OUT_IPA="${OUT_IPA:-$REPO_ROOT/build/ipatool-ios.ipa}"
rm -rf "$STAGE_DIR" "$OUT_IPA"
mkdir -p "$STAGE_DIR/Payload" "$(dirname "$OUT_IPA")"
cp -R "$APP_PATH" "$STAGE_DIR/Payload/IpatoolIOS.app"

(
    cd "$STAGE_DIR"
    ditto -c -k --sequesterRsrc --keepParent Payload "$OUT_IPA"
)

file "$APP_PATH/IpatoolIOS"
otool -L "$APP_PATH/IpatoolIOS"
if otool -L "$APP_PATH/IpatoolIOS" | grep -E "libipatool_ffi|libunicorn"; then
    echo "error: IpatoolIOS unexpectedly linked a dynamic Rust/Unicorn library instead of static archives!" >&2
    exit 1
fi
ls -lh "$OUT_IPA"
echo "==> Successfully packaged ad-hoc signed iOS archive: $OUT_IPA"
