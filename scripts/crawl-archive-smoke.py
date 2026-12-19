#!/usr/bin/env python3
"""Check that Crawl packs as a clutch archive and runs from it.

    python3 -I scripts/crawl-archive-smoke.py SLUG [--home DIR]

Packs `clutch/slug-games-crawl.clutch` with `SLUG pack` into a scratch
directory, runs the archive's default program from another scratch
directory with a fresh database and a free port, fetches its first page,
and stops it. The clutches Crawl pins are this checkout's own, packed first
and pinned by path and hash in a scratch copy of the manifests, not the
releases the committed pins name, which are written for an earlier language.
`--home` is the `$SLUG_HOME` to run with, by default this checkout, whose
installed Crawl the archive runs in place of.
"""

import argparse
import hashlib
import importlib.util
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CLUTCH = os.path.join(ROOT, "clutch", "slug-games-crawl.clutch")


def publisher():
    """`publish-clutches.py`, whose packing rules a release follows."""
    path = os.path.join(ROOT, "scripts", "publish-clutches.py")
    spec = importlib.util.spec_from_file_location("publish_clutches", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def dependencies(manifest):
    return re.findall(r"^\[dependencies\.([^\]]+)\]$", manifest, re.MULTILINE)


def pack_local(slug, environment, name, scratch, packed, done):
    """Pack this checkout's clutch `name` after the ones it names, each pinned
    to the archive just packed, and return that archive's path."""
    if name in done:
        return done[name]
    source = os.path.join(ROOT, "clutch", f"{name}.clutch")
    copy = os.path.join(scratch, "sources", f"{name}.clutch")
    shutil.copytree(source, copy)
    path = os.path.join(copy, "clutch.toml")
    with open(path, encoding="utf-8") as file:
        manifest = file.read()
    for dependency in dependencies(manifest):
        archive = pack_local(slug, environment, dependency, scratch, packed, done)
        with open(archive, "rb") as file:
            digest = hashlib.sha256(file.read()).hexdigest()
        header = f"[dependencies.{dependency}]"
        # The header and any pin it already has: both are replaced.
        manifest = re.sub(
            rf"^{re.escape(header)}\n(?:(?:url|sha256) = .*\n)*",
            f'{header}\nurl = "{archive}"\nsha256 = "{digest}"\n',
            manifest,
            flags=re.MULTILINE,
        )
    # Only the native libraries staged for this machine are packed.
    release = publisher()
    libraries = {
        platform: value.strip('"')
        for platform, value in release.table(manifest, "[native.libraries]").items()
    }
    manifest = release.without_platforms(
        manifest, release.choose_platforms(name, copy, libraries, None)
    )
    with open(path, "w", encoding="utf-8", newline="\n") as file:
        file.write(manifest)
    done[name] = pack(slug, environment, copy, packed)
    return done[name]


def pack(slug, environment, clutch, packed):
    result = subprocess.run(
        [slug, "pack", clutch, packed],
        env=environment,
        capture_output=True,
        text=True,
        timeout=300,
    )
    if result.returncode != 0:
        sys.exit(f"slug pack failed:\n{result.stderr}")
    return result.stdout.strip()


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
        archive = pack_local(slug, environment, "slug-games-crawl", scratch, packed, {})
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
