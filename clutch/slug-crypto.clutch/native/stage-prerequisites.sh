#!/bin/sh
# Run by scripts/stage-native-clutches.sh from the clutch root: the shim links
# the Argon2 static library, so build it first. `cargo` is needed, and on
# Windows the GNU target, since the clutches link with MinGW.
set -eu
platform=$1
manifest=native/argon2-rs/Cargo.toml
cargo build --quiet --release --locked --manifest-path "$manifest"
# The library is built for the host, which is the target the shim links with:
# MSVC on Windows, where the clutches' C compiler is clang.
case "$platform" in
  windows-*) built=native/argon2-rs/target/release/slug_argon2_rs.lib; staged=slug_argon2_rs.lib ;;
  *) built=native/argon2-rs/target/release/libslug_argon2_rs.a; staged=libslug_argon2_rs.a ;;
esac
mkdir -p "native/$platform"
cp "$built" "native/$platform/$staged"
