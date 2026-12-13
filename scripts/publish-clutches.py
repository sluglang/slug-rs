#!/usr/bin/env python3
"""Pack the standard clutches for release, and write `catalogue.toml`.

    python3 -I scripts/publish-clutches.py --slug PATH --url-prefix URL
        [--out DIR] [--platforms P,P...] [--only NAME,NAME...]

Each clutch is packed as `<name>-<version>.clutch` with the native libraries
staged in `clutch/<name>.clutch/native/<platform>/` (see
`stage-native-clutches.sh`), and with `[dependencies]` pinning, by the hash
just packed, the standard clutches it imports. `catalogue.toml` lists each
archive's address under `--url-prefix`, its hash, and its modules.

`--only` packs just the named clutches, which must include those they import,
for trying one of them locally.

`--out` must be absent or empty; only the default,
`target/release-clutches`, is cleared first.

With `--platforms`, every one of those a clutch lists must be staged, and the
others are left out. Without it, whatever is staged is packed, which is for
trying this locally. Packing runs offline, so an import of a clutch not
declared here fails it.
"""

import argparse
import hashlib
import os
import shutil
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DEFAULT_OUT = os.path.join(ROOT, "target", "release-clutches")

# The clutches published, each after those it imports. `slug-embedded` is for
# firmware builds, and its `slug.time` would collide with `slug-core`'s;
# `slug-games-crawl` is an application.
CLUTCHES = {
    "slug-core": [],
    "slug-arcade": [],
    "slug-db-sqlite": [],
    "slug-io-fs": [],
    "slug-net-tcp": [],
    "slug-crypto": ["slug-core"],
    "slug-random-secure": ["slug-core"],
    "slug-net-http": ["slug-core", "slug-net-tcp"],
    "slug-text-markdown": ["slug-core"],
    "slug-text-mustache": ["slug-core"],
}

# Libraries a manifest lists that no release builds yet.
NOT_BUILT = {("slug-db-sqlite", "windows-x86_64")}


def table(manifest, header):
    """The `"key" = value` lines of the table `header`: each key and value.

    Enough for the tables of the standard manifests read here, and it runs on
    Pythons without `tomllib`.
    """
    entries, section = {}, ""
    for line in manifest.splitlines():
        stripped = line.strip()
        if stripped.startswith("["):
            section = stripped
        elif section == header and "=" in stripped and not stripped.startswith("#"):
            key, value = stripped.split("=", 1)
            entries[key.strip().strip('"')] = value.strip()
    return entries


def without_platforms(manifest, dropped):
    """`manifest` without the `[native.libraries]` lines of `dropped`."""
    lines, section = [], ""
    for line in manifest.splitlines(keepends=True):
        stripped = line.strip()
        if stripped.startswith("["):
            section = stripped
        key = stripped.split("=", 1)[0].strip().strip('"')
        if section == "[native.libraries]" and "=" in stripped and key in dropped:
            continue
        lines.append(line)
    return "".join(lines)


def choose_platforms(name, clutch, libraries, platforms):
    """The platforms of `libraries` to leave out of the archive."""
    dropped, missing = set(), []
    for platform, path in libraries.items():
        staged = os.path.isfile(os.path.join(clutch, path))
        if platforms is None:
            if not staged:
                dropped.add(platform)
        elif platform not in platforms or (name, platform) in NOT_BUILT:
            dropped.add(platform)
        elif not staged:
            missing.append(path)
    if missing:
        sys.exit(f"{name}: not staged: {', '.join(missing)}")
    if libraries and len(dropped) == len(libraries):
        sys.exit(f"{name}: no library is staged")
    return dropped


def run(slug, env, *arguments):
    result = subprocess.run([slug, *arguments], env=env, capture_output=True, text=True)
    if result.returncode != 0:
        sys.exit(f"slug {' '.join(arguments)} failed:\n{result.stdout}{result.stderr}")
    return result.stdout.strip()


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as file:
        for block in iter(lambda: file.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def toml_string(value):
    return '"' + value.replace("\\", "\\\\").replace('"', '\\"') + '"'


def clear(out):
    """An `--out` that this run may write: absent, empty, or the default."""
    if out == DEFAULT_OUT:
        shutil.rmtree(out, ignore_errors=True)
    elif os.path.exists(out) and (not os.path.isdir(out) or os.listdir(out)):
        sys.exit(f"--out {out} is not an empty directory")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--slug", required=True, help="the `slug` executable that packs")
    parser.add_argument("--url-prefix", required=True, help="where the archives will be downloaded from")
    parser.add_argument("--out", default=DEFAULT_OUT)
    parser.add_argument("--platforms", help="comma-separated platforms every listed library must cover")
    parser.add_argument("--only", help="comma-separated clutches to pack, with those they import")
    options = parser.parse_args()

    slug = os.path.abspath(options.slug)
    prefix = options.url_prefix.rstrip("/") + "/"
    platforms = set(options.platforms.split(",")) if options.platforms else None
    out = os.path.abspath(options.out)
    work = os.path.join(out, "work")
    clear(out)
    shutil.copytree(os.path.join(ROOT, "lib"), os.path.join(work, "home", "lib"))
    env = dict(
        os.environ,
        SLUG_HOME=os.path.join(work, "home"),
        SLUG_ROOT=os.path.join(work, "root"),
        SLUG_OFFLINE="1",
    )

    only = set(options.only.split(",")) if options.only else set(CLUTCHES)
    if only - CLUTCHES.keys():
        sys.exit(f"not published: {', '.join(sorted(only - CLUTCHES.keys()))}")
    published = {}
    for name, dependencies in CLUTCHES.items():
        if name not in only:
            continue
        clutch = os.path.join(work, f"{name}.clutch")
        shutil.copytree(os.path.join(ROOT, "clutch", f"{name}.clutch"), clutch)
        path = os.path.join(clutch, "clutch.toml")
        with open(path, encoding="utf-8") as file:
            manifest = file.read()
        modules = sorted(table(manifest, "[modules]"))
        libraries = {
            platform: value.strip('"')
            for platform, value in table(manifest, "[native.libraries]").items()
        }
        manifest = without_platforms(manifest, choose_platforms(name, clutch, libraries, platforms))
        for dependency in dependencies:
            url, digest, _ = published[dependency]
            manifest += (
                f"\n[dependencies.{dependency}]\n"
                f"url = {toml_string(url)}\nsha256 = {toml_string(digest)}\n"
            )
        with open(path, "w", encoding="utf-8", newline="\n") as file:
            file.write(manifest)

        archive = run(slug, env, "pack", clutch, out)
        run(slug, env, "repo", "install", archive)
        published[name] = (prefix + os.path.basename(archive), sha256(archive), modules)
        print(archive)

    providers = {}
    for name, (_, _, modules) in published.items():
        for module in modules:
            if module in providers:
                sys.exit(f"`{module}` is provided by both {providers[module]} and {name}")
            providers[module] = name

    catalogue = os.path.join(out, "catalogue.toml")
    with open(catalogue, "w", encoding="utf-8", newline="\n") as file:
        file.write("# The clutches recommended for this Slug release.\n")
        for name, (url, digest, modules) in sorted(published.items()):
            file.write(
                f"\n[dependencies.{name}]\n"
                f"url = {toml_string(url)}\nsha256 = {toml_string(digest)}\n"
                f"modules = [{', '.join(toml_string(module) for module in modules)}]\n"
            )
    shutil.rmtree(work)
    print(catalogue)


if __name__ == "__main__":
    main()
