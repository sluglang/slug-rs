#!/bin/sh
# Checks an image as someone trying Slug would use it: it runs, fetches native
# clutches, and serves a published port until stopped.
#
#   sh docker/smoke.sh IMAGE VERSION
set -eu

image=$1
version=$2
checkout=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
scratch=$(mktemp -d)
name="slug-smoke-$$"
cleanup() {
  docker rm -f "$name" >/dev/null 2>&1 || true
  rm -rf "$scratch"
}
trap cleanup EXIT
chmod 755 "$scratch"

docker run --rm "$image" --version | grep -F "slug-vm $version "

# A script outside any project fetches what it imports, native parts included.
cat >"$scratch/probe.slug" <<'SLUG'
val db = import("slug.db.sqlite")
val tcp = import("slug.net.tcp")
val random = import("slug.random.secure")
val main = fn() { println("natives loaded") }
SLUG
chmod 644 "$scratch/probe.slug"
docker run --rm -v "$scratch:/probe:ro" "$image" run /probe/probe.slug | grep -x "natives loaded"

# Crawl, packed from this checkout and served on a published port.
mkdir "$scratch/out"
chmod 777 "$scratch/out"
docker run --rm -v "$checkout/clutch:/clutch:ro" -v "$scratch/out:/out" "$image" \
  pack /clutch/slug-games-crawl.clutch /out
docker run -d --name "$name" -p 127.0.0.1:8080:8080 -v "$scratch/out:/app:ro" "$image" \
  run "/app/$(cd "$scratch/out" && ls slug-games-crawl-*.clutch)" --host=0.0.0.0 --size=4 --history=2

served=
for _ in $(seq 60); do
  if curl --fail --silent --max-time 5 http://127.0.0.1:8080/ >/dev/null; then
    served=yes
    break
  fi
  sleep 1
done
docker logs "$name"
test -n "$served" || { echo "nothing served on port 8080" >&2; exit 1; }

# Stopping it lets the program save.
docker stop --time 30 "$name" >/dev/null
docker logs "$name" 2>&1 | grep -x "Saved."
echo "image $image passed"
