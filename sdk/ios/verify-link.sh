#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
xcframework=${1:-"$PWD/sdk/ios/RsProxyCacheCore.xcframework"}

check_link() {
    triple=$1
    sdk=$2
    slice=$3
    out="$work/$triple"
    sdk_path=$(xcrun --sdk "$sdk" --show-sdk-path)
    core="$xcframework/$slice"
    mkdir -p "$out"
    xcrun --sdk "$sdk" swiftc -target "$triple" -sdk "$sdk_path" \
        -module-cache-path "$out/module-cache" -F "$core" \
        -swift-version 5 -parse-as-library -module-name RsProxyCache -enable-library-evolution \
        -emit-module -emit-module-path "$out/RsProxyCache.swiftmodule" \
        -emit-objc-header-path "$out/RsProxyCache-Swift.h" \
        -emit-library -framework RsProxyCacheCore \
        -Xlinker -install_name -Xlinker @rpath/RsProxyCache.framework/RsProxyCache \
        sdk/ios/Sources/RsProxyCacheClient.swift -o "$out/libRsProxyCache.dylib"
    xcrun --sdk "$sdk" swiftc -target "$triple" -sdk "$sdk_path" \
        -module-cache-path "$out/module-cache" -I "$out" -L "$out" -lRsProxyCache \
        -parse-as-library \
        sdk/ios/link-check.swift -o "$out/link-check"
    printf 'Swift import and link OK (%s)\n' "$triple"
    xcrun --sdk "$sdk" clang -target "$triple" -isysroot "$sdk_path" -fmodules -fobjc-arc \
        -I "$out" -c sdk/ios/link-check.m -o "$out/objc-check.o"
    xcrun --sdk "$sdk" clang -target "$triple" -isysroot "$sdk_path" \
        -L "$out" -lRsProxyCache -framework Foundation \
        "$out/objc-check.o" -o "$out/objc-check"
    printf 'Objective-C import and link OK (%s)\n' "$triple"
}
check_link arm64-apple-ios15.0 iphoneos ios-arm64
check_link arm64-apple-ios15.0-simulator iphonesimulator ios-arm64_x86_64-simulator
check_link x86_64-apple-ios15.0-simulator iphonesimulator ios-arm64_x86_64-simulator
