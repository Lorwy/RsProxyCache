#!/bin/sh
set -eu
output=$1
cd -P "$(dirname "$0")/../../.."
OHOS_NATIVE_HOME=$2
export PATH="$PATH:${CARGO_HOME:-$HOME/.cargo}/bin"
export CARGO_TARGET_DIR="$PWD/target/ohos-distribution"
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
for abi in arm64-v8a x86_64; do
    case "$abi" in
        arm64-v8a) target=aarch64-unknown-linux-ohos ;;
        x86_64) target=x86_64-unknown-linux-ohos ;;
    esac
    cargo_key=$(printf '%s' "$target" | tr '[:lower:]-' '[:upper:]_')
    cc="$OHOS_NATIVE_HOME/llvm/bin/${target}-clang"
    env "CARGO_TARGET_${cargo_key}_LINKER=$cc" "CC_$target=$cc" \
        "AR_$target=$OHOS_NATIVE_HOME/llvm/bin/llvm-ar" cargo build --locked --release --lib --target "$target"
    mkdir -p "$work/libs/$abi"
    "$cc" -shared -Wl,--exclude-libs,ALL -Wl,--no-undefined \
        sdk/harmony/rs-proxy-cache/src/main/cpp/napi_bridge.c "$CARGO_TARGET_DIR/$target/release/librs_proxy_cache.a" \
        -lace_napi.z -lhilog_ndk.z -lm -o "$work/libs/$abi/librsproxycache_napi.so"
    "$OHOS_NATIVE_HOME/llvm/bin/llvm-strip" --strip-unneeded "$work/libs/$abi/librsproxycache_napi.so"
done
mkdir -p "$output"
cp -R "$work/libs/." "$output/"