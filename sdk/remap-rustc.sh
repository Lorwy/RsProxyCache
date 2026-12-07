#!/bin/sh
set -eu

# Add path remaps to Cargo's compiler command without overriding its Rust flags.
set -- "$@" \
    "--remap-path-prefix=$RSPROXYCACHE_SOURCE_DIR=/rsproxycache" \
    "--remap-path-prefix=$RSPROXYCACHE_CARGO_DIR=/cargo"
if [ -n "$RSPROXYCACHE_PREVIOUS_WRAPPER" ]; then
    set -- "$RSPROXYCACHE_PREVIOUS_WRAPPER" "$@"
fi
exec "$@"
