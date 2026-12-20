#!/bin/sh
# Run by scripts/stage-native-clutches.sh from the clutch root: the shim links
# the Argon2 static library, so build it first. `cargo` is needed, and on
# Windows the GNU target, since the clutches link with MinGW.
set -eu
platform=$1
case "$platform" in
  windows-*) target=x86_64-pc-windows-gnu ;;
  *) target= ;;
esac
manifest=native/argon2-rs/Cargo.toml
if [ -n "$target" ]; then
  cargo build --quiet --release --locked --manifest-path "$manifest" --target "$target"
  built=native/argon2-rs/target/$target/release/libslug_argon2_rs.a
else
  cargo build --quiet --release --locked --manifest-path "$manifest"
  built=native/argon2-rs/target/release/libslug_argon2_rs.a
fi
mkdir -p "native/$platform"
cp "$built" "native/$platform/libslug_argon2_rs.a"
