#!/bin/sh
# Builds the broadcast extension's Rust (app/broadcast) the way the Runner's
# is built (rust_builder/cargokit/build_pod.sh): a static library for this
# target's platform and architectures, debug or release with the
# configuration, in $TARGET_TEMP_DIR/rust/libtawam_broadcast.a.
set -e

CARGOKIT="$SRCROOT/../rust_builder/cargokit"

# Xcode's tools in PATH break building the Dart build tool.
NEW_PATH=$(echo "$PATH" | tr ":" "\n" | grep -v "Contents/Developer/" | tr "\n" ":")
export PATH=${NEW_PATH%?}

export CARGOKIT_DARWIN_PLATFORM_NAME=$PLATFORM_NAME
export CARGOKIT_DARWIN_ARCHS=$ARCHS
export CARGOKIT_CONFIGURATION=$CONFIGURATION
export CARGOKIT_MANIFEST_DIR=$SRCROOT/../broadcast
export CARGOKIT_TARGET_TEMP_DIR=$TARGET_TEMP_DIR
export CARGOKIT_OUTPUT_DIR=$TARGET_TEMP_DIR/rust
export CARGOKIT_TOOL_TEMP_DIR=$TARGET_TEMP_DIR/build_tool
export CARGOKIT_ROOT_PROJECT_DIR=$SRCROOT

if [ -f "$SRCROOT/Flutter/flutter_export_environment.sh" ]; then
  . "$SRCROOT/Flutter/flutter_export_environment.sh"
fi

sh "$CARGOKIT/run_build_tool.sh" build-pod
