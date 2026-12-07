#!/bin/sh
set -eu
output=$1
cd -P "$(dirname "$0")/../../.."
ANDROID_NDK_HOME=$2
export PATH="$PATH:${CARGO_HOME:-$HOME/.cargo}/bin"
toolchain=$(find "$ANDROID_NDK_HOME/toolchains/llvm/prebuilt" -mindepth 1 -maxdepth 1 -type d | head -n 1)/bin
export CARGO_TARGET_DIR="$PWD/target/android-distribution"
export RSPROXYCACHE_SOURCE_DIR="$PWD"
export RSPROXYCACHE_CARGO_DIR="${CARGO_HOME:-$HOME/.cargo}"
case "$RSPROXYCACHE_CARGO_DIR" in
    /*) ;;
    *) export RSPROXYCACHE_CARGO_DIR="$PWD/$RSPROXYCACHE_CARGO_DIR" ;;
esac
export RSPROXYCACHE_PREVIOUS_WRAPPER="${RUSTC_WRAPPER-${CARGO_BUILD_RUSTC_WRAPPER-}}"
export RUSTC_WRAPPER="$PWD/sdk/remap-rustc.sh"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
for abi in arm64-v8a armeabi-v7a x86_64 x86; do
    case "$abi" in
        arm64-v8a) target=aarch64-linux-android; clang=$target ;;
        armeabi-v7a) target=armv7-linux-androideabi; clang=armv7a-linux-androideabi ;;
        x86_64) target=x86_64-linux-android; clang=$target ;;
        x86) target=i686-linux-android; clang=$target ;;
    esac
    cargo_key=$(printf '%s' "$target" | tr '[:lower:]-' '[:upper:]_')
    cc="$toolchain/${clang}24-clang"
    env "CARGO_TARGET_${cargo_key}_LINKER=$cc" "CC_$target=$cc" \
        "AR_$target=$toolchain/llvm-ar" cargo build --locked --release --lib --target "$target"
    mkdir -p "$work/jni/$abi"
    "$cc" -shared -Wl,--exclude-libs,ALL -Wl,-z,max-page-size=16384 -Wl,--no-undefined \
        sdk/android/rs-proxy-cache/bridge.c "$CARGO_TARGET_DIR/$target/release/librs_proxy_cache.a" \
        -ldl -llog -lm -o "$work/jni/$abi/librsproxycache_jni.so"
    "$toolchain/llvm-strip" --strip-unneeded "$work/jni/$abi/librsproxycache_jni.so"
done
mkdir -p "$output"
cp -R "$work/jni/." "$output/"
