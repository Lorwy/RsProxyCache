#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
DEVECO_HOME=${DEVECO_HOME:-/Applications/DevEco-Studio.app/Contents}
OHOS_NATIVE_HOME=${OHOS_NATIVE_HOME:-$DEVECO_HOME/sdk/default/openharmony/native}
sh sdk/harmony/rs-proxy-cache/build-native.sh "$PWD/sdk/harmony/rs-proxy-cache/libs" "$OHOS_NATIVE_HOME"
export PATH="$DEVECO_HOME/tools/node/bin:$DEVECO_HOME/tools/ohpm/bin:$PATH"
export DEVECO_SDK_HOME=${DEVECO_SDK_HOME:-$DEVECO_HOME/sdk}
(
    cd sdk/harmony
    "$DEVECO_HOME/tools/hvigor/bin/hvigorw" --mode module -p module=rs_proxy_cache@default \
        -p product=default -p buildMode=release assembleHar --no-daemon
)
mkdir -p target/sdk
cp sdk/harmony/rs-proxy-cache/build/default/outputs/default/rs_proxy_cache.har target/sdk/rs-proxy-cache.har