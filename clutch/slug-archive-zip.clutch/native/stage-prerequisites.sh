#!/bin/sh
# Run by scripts/stage-native-clutches.sh from the clutch root: the shim links
# the codec static library, so build it first. `cargo` is needed, and on
# Windows the GNU target, since the clutches link with MinGW.
set -eu
platform=$1
manifest=native/codec-rs/Cargo.toml
cargo build --quiet --release --locked --manifest-path "$manifest"
# The library is built for the host, which is the target the shim links with:
# MSVC on Windows, where the clutches' C compiler is clang.
case "$platform" in
  windows-*) built=native/codec-rs/target/release/slug_zip_codec.lib; staged=slug_zip_codec.lib ;;
  *) built=native/codec-rs/target/release/libslug_zip_codec.a; staged=libslug_zip_codec.a ;;
esac
mkdir -p "native/$platform"
cp "$built" "native/$platform/$staged"
