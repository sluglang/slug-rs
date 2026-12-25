#!/bin/sh
# Checks an image as someone trying Slug would use it: it runs, fetches native
# clutches, and serves a published port until stopped.
#
#   sh docker/smoke.sh IMAGE VERSION
set -eu

image=$1
version=$2
scratch=$(mktemp -d)
name="slug-smoke-$$"
cleanup() {
  docker rm -f "$name" >/dev/null 2>&1 || true
  rm -rf "$scratch"
}
trap cleanup EXIT
chmod 755 "$scratch"

docker run --rm "$image" --version | grep -F "slug-vm $version "

# A server written here, so that the check depends on nothing but the release
# and its catalogue. A script outside any project fetches what it imports,
# native parts included.
cat >"$scratch/probe.slug" <<'SLUG'
val sqlite = import("slug.db.sqlite")
val random = import("slug.random.secure")
val tcp = import("slug.net.tcp")
val http = import("slug.net.http")
val signal = import("slug.os.signal")

val main = fn() {
    val db = sqlite.open("probe.db")
    sqlite.exec(db, "CREATE TABLE started (token TEXT)")
    sqlite.exec(db, "INSERT INTO started VALUES ('yes')")
    random.bytes(16)
    val listener = tcp.listen("0.0.0.0", 8080)
    val stop = signal.notify(["int", "term"])
    spawn { select { recv stop }; tcp.close(listener) }
    nursery {
        http.serve(listener, fn(request) {
            val rows = sqlite.query(db, "SELECT token FROM started") as list<{token: str}>
            match rows {
                [row] => "served ${row.token}"
                _ => "no row"
            }
        })
    }
    sqlite.close(db)
    println("Saved.")
}
SLUG
chmod 644 "$scratch/probe.slug"

# Served as the documentation shows, on a published port, and writing in the
# working directory the image gives a program.
docker run -d --name "$name" -p 127.0.0.1:8080:8080 -v "$scratch:/probe:ro" "$image" \
  run /probe/probe.slug

served=
for _ in $(seq 60); do
  if [ "$(curl --silent --max-time 5 http://127.0.0.1:8080/)" = "served yes" ]; then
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
