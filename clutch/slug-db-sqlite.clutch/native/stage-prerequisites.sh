#!/bin/sh
# Run by scripts/stage-native-clutches.sh from the clutch root. Windows has no
# system SQLite, so the clutch builds SQLite's public-domain amalgamation into
# native/<platform>/sqlite3.o and keeps its header beside it for the shim.
# Elsewhere the system's SQLite is linked, and there is nothing to do.
set -eu

platform=$1
case "$platform" in
  windows-*) ;;
  *) exit 0 ;;
esac

version=3550000
year=2026
sha256=1d9c4569215c99f8e8e1c4a8aa405a89105de45bb1ce010a6bfba9dfa74049e8
url="https://sqlite.org/$year/sqlite-autoconf-$version.tar.gz"

output="native/$platform"
if [ -f "$output/sqlite3.o" ] && [ -f "$output/sqlite3.h" ] && [ "$(cat "$output/VERSION" 2>/dev/null)" = "$version" ]; then
  exit 0
fi
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

curl -fsSL --retry 3 -o "$work/sqlite.tar.gz" "$url"
if command -v sha256sum >/dev/null 2>&1; then
  actual=$(sha256sum "$work/sqlite.tar.gz" | cut -d' ' -f1)
else
  actual=$(shasum -a 256 "$work/sqlite.tar.gz" | cut -d' ' -f1)
fi
if [ "$actual" != "$sha256" ]; then
  echo "stage-prerequisites.sh: $url has SHA-256 $actual, not $sha256" >&2
  exit 1
fi
tar -xzf "$work/sqlite.tar.gz" -C "$work"
source="$work/sqlite-autoconf-$version"

mkdir -p "$output"
# THREADSAFE=1 is what system builds use; extensions are loaded by no one here.
"${CC:-clang}" -O2 -w -c -DSQLITE_THREADSAFE=1 -DSQLITE_ENABLE_FTS5 -DSQLITE_OMIT_LOAD_EXTENSION \
  "$source/sqlite3.c" -o "$output/sqlite3.o"
cp "$source/sqlite3.h" "$output/sqlite3.h"
printf '%s' "$version" > "$output/VERSION"
