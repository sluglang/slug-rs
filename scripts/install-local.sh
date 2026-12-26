#!/bin/sh
# Builds this checkout and installs it into $SLUG_HOME, laid out as a release,
# for local testing:
#   SLUG_HOME=DIR sh scripts/install-local.sh
# The clutches are packed from this checkout into $SLUG_HOME/clutch/, and the
# catalogue pins them there. A project that pins one of these names a path on
# this machine. The catalogue's clutches released elsewhere, as SSG is, keep
# their published addresses, and packing downloads them.
# It replaces bin/, lib/, agent-docs/, docs/, catalogue.toml, LICENSE.md, README.md
# and the slug-* entries of clutch/; anything else in $SLUG_HOME is kept.
set -eu

checkout=$(cd "$(dirname "$0")/.." && pwd)

[ -n "${SLUG_HOME:-}" ] || { echo "set SLUG_HOME to the directory to install into" >&2; exit 1; }
mkdir -p "$SLUG_HOME"
home=$(cd "$SLUG_HOME" && pwd)
if [ -e "$home/Cargo.toml" ] || [ -e "$home/.git" ]; then
  echo "SLUG_HOME is $home, a source checkout; set it to an installation directory" >&2
  exit 1
fi
if [ -n "$(ls -A "$home")" ] && [ ! -f "$home/catalogue.toml" ] && [ ! -x "$home/bin/slug" ]; then
  echo "$home is not empty and is not a Slug installation" >&2
  exit 1
fi

cd "$checkout"
work="$checkout/target/install-local"
rm -rf "$work"

cargo build --release --locked -p slug -p slug-repl
sh scripts/stage-native-clutches.sh
python3 -I scripts/publish-clutches.py --slug target/release/slug \
  --url-prefix "file://$home/clutch" --out "$work/clutches"
version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
python3 -I scripts/package-release.py --version "$version" \
  --slug target/release/slug --repl target/release/slug-repl \
  --catalogue "$work/clutches/catalogue.toml" --clutches "$work/clutches" \
  --out "$work/dist"

# Removed, then copied: macOS kills an executable overwritten in place.
mkdir -p "$home/clutch"
for entry in bin lib agent-docs docs catalogue.toml LICENSE.md README.md; do
  rm -rf "${home:?}/$entry"
done
rm -rf "$home"/clutch/slug-* "$home/clutch/manifest.toml"
for built in "$work"/dist/slug-*/; do
  cp -R "$built". "$home"
done
cp "$work"/clutches/*.clutch "$home/clutch/"

echo "installed Slug $version from $(git -C "$checkout" rev-parse --short HEAD) into $home"
