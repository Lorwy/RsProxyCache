#!/bin/sh
set -eu
cd -P "$(dirname "$0")/../.."
# Keep remapped artifacts separate from ordinary Cargo builds.
export CARGO_TARGET_DIR="$PWD/target/ios-distribution"
export IPHONEOS_DEPLOYMENT_TARGET=15.0
export RSPROXYCACHE_SOURCE_DIR="$PWD"
export RSPROXYCACHE_CARGO_DIR="${CARGO_HOME:-$HOME/.cargo}"
case "$RSPROXYCACHE_CARGO_DIR" in
    /*) ;;
    *) export RSPROXYCACHE_CARGO_DIR="$PWD/$RSPROXYCACHE_CARGO_DIR" ;;
esac
export RSPROXYCACHE_PREVIOUS_WRAPPER="${RUSTC_WRAPPER-${CARGO_BUILD_RUSTC_WRAPPER-}}"
export RUSTC_WRAPPER="$PWD/sdk/remap-rustc.sh"

output=${1:-"$PWD/sdk/ios/RsProxyCacheCore.xcframework"}
parent=$(dirname "$output")
lock="$output.lock"
mkdir -p "$parent"
if ! mkdir "$lock"; then
    printf 'XCFramework output is already locked: %s\n' "$output" >&2
    exit 1
fi
work=
previous=
cleanup() {
    if [ -n "$work" ]; then
        if [ -e "$previous" ] && [ ! -e "$output" ]; then
            mv "$previous" "$output" || return
        fi
        rm -rf "$work"
    fi
    rmdir "$lock"
}
trap cleanup EXIT
work=$(mktemp -d "$parent/.xcframework-build.XXXXXX")
previous="$work/previous.xcframework"
for target in aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios; do
    cargo build --locked --release --lib --target "$target"
    # Native dependencies can carry build paths in DWARF, outside rustc's path remapping.
    xcrun strip -S -o "$work/$target.a" "$CARGO_TARGET_DIR/$target/release/librs_proxy_cache.a"
done
for platform in iphoneos iphonesimulator; do
    framework="$work/$platform/RsProxyCacheCore.framework"
    mkdir -p "$framework/Headers" "$framework/Modules"
    cp sdk/ios/RsProxyCache.h "$framework/Headers/"
    cat > "$framework/Modules/module.modulemap" <<'MAP'
framework module RsProxyCacheCore {
    umbrella header "RsProxyCache.h"
    export *
    link framework "Security"
    link framework "CoreFoundation"
}
MAP
    if [ "$platform" = iphoneos ]; then
        cp "$work/aarch64-apple-ios.a" "$framework/RsProxyCacheCore"
    else
        xcrun lipo -create "$work/aarch64-apple-ios-sim.a" "$work/x86_64-apple-ios.a" \
            -output "$framework/RsProxyCacheCore"
    fi
    cat > "$framework/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>cn.gavinliu.rsproxycache.core</string>
<key>CFBundleExecutable</key><string>RsProxyCacheCore</string>
<key>CFBundlePackageType</key><string>FMWK</string>
<key>CFBundleVersion</key><string>1</string>
</dict></plist>
PLIST
done
xcodebuild -create-xcframework \
    -framework "$work/iphoneos/RsProxyCacheCore.framework" \
    -framework "$work/iphonesimulator/RsProxyCacheCore.framework" \
    -output "$work/RsProxyCacheCore.xcframework"
if [ -e "$output" ]; then
    mv "$output" "$previous"
fi
mv "$work/RsProxyCacheCore.xcframework" "$output"
printf 'Built %s\n' "$output"
