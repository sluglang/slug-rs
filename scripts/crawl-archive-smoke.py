#!/usr/bin/env python3
"""Check that Crawl packs as a clutch archive and runs from it.

    python3 -I scripts/crawl-archive-smoke.py SLUG [--home DIR]

Packs `clutch/slug-games-crawl.clutch` with `SLUG pack` into a scratch
directory, runs the archive's default program from another scratch
directory with a fresh database and a free port, fetches its first page,
and stops it. The clutches Crawl pins are fetched from their release into a
scratch store, so this needs the network. `--home` is the `$SLUG_HOME` to run with, by default this
checkout, whose installed Crawl the archive runs in place of.
"""

import argparse
import os
import subprocess
import sys
import tempfile
import time
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CLUTCH = os.path.join(ROOT, "clutch", "slug-games-crawl.clutch")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("slug", help="the slug executable")
    parser.add_argument("--home", default=ROOT, help="the $SLUG_HOME to run with")
    options = parser.parse_args()
    slug = os.path.abspath(options.slug)
    environment = dict(os.environ, SLUG_HOME=os.path.abspath(options.home))

    with tempfile.TemporaryDirectory() as scratch:
        packed = os.path.join(scratch, "packed")
        work = os.path.join(scratch, "work")
        os.makedirs(packed)
        os.makedirs(work)
        environment["SLUG_ROOT"] = os.path.join(scratch, "store")
        result = subprocess.run(
            [slug, "pack", CLUTCH, packed],
            env=environment,
            capture_output=True,
            text=True,
            timeout=300,
        )
        if result.returncode != 0:
            sys.exit(f"slug pack failed:\n{result.stderr}")
        archive = result.stdout.strip()
        print(f"packed {os.path.basename(archive)}, {os.path.getsize(archive)} bytes")

        server = subprocess.Popen(
            [slug, archive, "--port=0", "--size=4", "--history=2"],
            cwd=work,
            env=environment,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
        )
        try:
            address = wait_for_address(server)
            with urllib.request.urlopen(address, timeout=30) as response:
                page = response.read().decode("utf-8")
                if response.status != 200 or "<title>Crawl</title>" not in page:
                    sys.exit(f"unexpected first page from {address}: {response.status}")
            print(f"served {address} from the archive")
        finally:
            server.terminate()
            try:
                server.wait(timeout=30)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait()
        if not os.path.exists(os.path.join(work, "crawl.db")):
            sys.exit("the server kept no crawl.db in its working directory")


def wait_for_address(server, timeout=120):
    """The address the server prints, `Crawl: http://host:port/ (...)`."""
    deadline = time.monotonic() + timeout
    output = []
    while time.monotonic() < deadline:
        line = server.stdout.readline()
        if not line:
            if server.poll() is not None:
                sys.exit("the archive's server exited:\n" + "".join(output))
            continue
        output.append(line)
        for word in line.split():
            if word.startswith("http://"):
                return word
    sys.exit("the archive's server printed no address:\n" + "".join(output))


if __name__ == "__main__":
    main()
