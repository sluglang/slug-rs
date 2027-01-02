#!/usr/bin/env python3
"""Pack the standard clutches for release, and write `catalogue.toml`.

    python3 -I scripts/publish-clutches.py --slug PATH --url-prefix URL
        [--out DIR] [--platforms P,P...] [--reuse]
    python3 -I scripts/publish-clutches.py --check

Each clutch is packed as `<name>-<version>.clutch` with the native libraries
staged in `clutch/<name>.clutch/native/<platform>/` (see
`stage-native-clutches.sh`), and with `[dependencies]` pinning, by the hash
just packed, the standard clutches it imports. `catalogue.toml` lists each
archive's address under `--url-prefix`, its hash, and its modules.

A clutch's `version` is raised, by hand, only when it changes: when anything
committed in its directory differs from the previous release, or a clutch it
imports is raised. `--check` lists what needs raising. With `--reuse`, a
clutch that is unchanged is not packed again: its archive is downloaded from
where the previous release's catalogue says, and listed with the same address
and hash.

`--out` must be absent or empty; only the default,
`target/release-clutches`, is cleared first.

With `--platforms`, every one of those a clutch lists must be staged, and the
others are left out. Without it, whatever is staged is packed, which is for
trying this locally. Packing runs offline, so an import of a clutch not
declared here fails it.

The catalogue also lists the clutches in `EXTERNAL`, released elsewhere. Each
is downloaded to read its modules, so this needs the network.
"""

import argparse
import hashlib
import os
import re
import shutil
import subprocess
import sys
import zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DEFAULT_OUT = os.path.join(ROOT, "target", "release-clutches")

# Clutches released elsewhere that the catalogue lists: address and hash. `slug
# docs` runs `ssg`; `slug-arcade` is a library in a repository of its own. The
# hash is in that release's `SHA256SUMS`.
EXTERNAL = {
    "slug-arcade": (
        "https://github.com/sluglang/slug-arcade/releases/download/v0.15.0/slug-arcade-0.15.0.clutch",
        "bfdf147b724122c7bc9c7178ae567e175e094e4571eb1c4d4a5d90218188109f",
    ),
    "ssg": (
        "https://github.com/sluglang/ssg/releases/download/v0.5.3/ssg-0.5.3.clutch",
        "f271fe74b0ab0ba6d3966bbee471f8360697710c3ed28e710fc2860e3e14057e",
    ),
}

# The clutches published, each after those it imports. `slug-embedded` is for
# firmware builds, and its `slug.time` would collide with `slug-core`'s;
# `slug-games-crawl` is a frozen application, kept for benchmarks and checks.
CLUTCHES = {
    "slug-core": [],
    "slug-db-sqlite": [],
    "slug-io-fs": [],
    "slug-archive-zip": ["slug-core", "slug-io-fs"],
    "slug-net-tcp": [],
    "slug-os-process": ["slug-core"],
    "slug-net-fetch": ["slug-core", "slug-os-process"],
    "slug-random-secure": ["slug-core"],
    "slug-crypto": ["slug-core", "slug-random-secure"],
    "slug-net-http": ["slug-core", "slug-net-tcp"],
    "slug-net-mcp": ["slug-core"],
    "slug-net-mcp-http": ["slug-core", "slug-net-tcp", "slug-net-http", "slug-net-mcp"],
    "slug-text-markdown": ["slug-core"],
    "slug-text-mustache": ["slug-core"],
}

# Libraries a manifest lists that no release builds yet.
NOT_BUILT = set()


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


def git(*arguments):
    result = subprocess.run(["git", "-C", ROOT, *arguments], capture_output=True, text=True)
    if result.returncode != 0:
        sys.exit(f"git {' '.join(arguments)} failed:\n{result.stderr}")
    return result.stdout


def previous_release():
    """The tag of the last release before the commit checked out."""
    return git("describe", "--tags", "--abbrev=0", "--match", "v*", "--exclude", "*-*", "HEAD^").strip()


def version_of(manifest, name):
    value = table(manifest, "").get("version", "").strip('"')
    if not re.fullmatch(r"\d+\.\d+\.\d+", value):
        sys.exit(f"{name}: `version` must be MAJOR.MINOR.PATCH, not {value!r}")
    return tuple(int(part) for part in value.split("."))


def compare(since):
    """Each published clutch against the release `since`.

    Returns those unchanged, whose archives that release already holds, and,
    for each that changed without its `version` being raised, why.
    """
    existing = set(git("ls-tree", "--name-only", since, "clutch/").split())
    unchanged, unraised = set(), {}
    for name, dependencies in CLUTCHES.items():
        directory = f"clutch/{name}.clutch"
        if directory not in existing:
            continue
        with open(os.path.join(ROOT, directory, "clutch.toml"), encoding="utf-8") as file:
            version = version_of(file.read(), name)
        previous = version_of(git("show", f"{since}:{directory}/clutch.toml"), name)
        if version > previous:
            continue
        reasons = []
        if version < previous:
            reasons.append("its version is lower")
        if git("diff", "--name-only", since, "--", directory):
            reasons.append("its files changed")
        # `CLUTCHES` lists each after those it imports.
        repacked = [dependency for dependency in dependencies if dependency not in unchanged]
        if repacked:
            reasons.append(f"it imports {', '.join(repacked)}, which changed")
        if reasons:
            unraised[name] = f"still {'.'.join(map(str, version))}, but {' and '.join(reasons)}"
        else:
            unchanged.add(name)
    return unchanged, unraised


def download(url, path):
    result = subprocess.run(["curl", "-fsSL", "--retry", "3", "-o", path, url], capture_output=True, text=True)
    if result.returncode != 0:
        sys.exit(f"cannot download {url} (is that release published?):\n{result.stderr}")


def released_catalogue(url, work):
    """The entries of the catalogue at `url`: address, hash and modules."""
    path = os.path.join(work, "previous-catalogue.toml")
    download(url, path)
    with open(path, encoding="utf-8") as file:
        text = file.read()
    entries = {}
    for name in re.findall(r"^\[dependencies\.([^\]]+)\]$", text, re.MULTILINE):
        entry = table(text, f"[dependencies.{name}]")
        modules = re.findall(r'"([^"]+)"', entry["modules"])
        entries[name] = (entry["url"].strip('"'), entry["sha256"].strip('"'), modules)
    return entries


def external_entry(name, url, digest, work):
    """The catalogue entry of a clutch released elsewhere: its address, hash and
    the modules its archive provides."""
    archive = os.path.join(work, f"{name}.clutch")
    download(url, archive)
    if sha256(archive) != digest:
        sys.exit(f"{url} does not have the hash EXTERNAL gives")
    with zipfile.ZipFile(archive) as packed:
        manifest = packed.read("clutch.toml").decode("utf-8")
    if not re.search(rf'^name = "{re.escape(name)}"$', manifest, re.MULTILINE):
        sys.exit(f"{url} is not the clutch `{name}`")
    modules = re.findall(r'^\[modules\."?([^\]"]+)"?\]$', manifest, re.MULTILINE)
    # `main` is a clutch's own, not one an import can name.
    return url, digest, sorted(module for module in modules if module != "main")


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
    parser.add_argument("--slug", help="the `slug` executable that packs")
    parser.add_argument("--url-prefix", help="where the archives will be downloaded from")
    parser.add_argument("--reuse", action="store_true", help="republish the previous release's unchanged archives")
    parser.add_argument("--check", action="store_true", help="only list the clutches whose version must be raised")
    parser.add_argument("--out", default=DEFAULT_OUT)
    parser.add_argument("--platforms", help="comma-separated platforms every listed library must cover")
    options = parser.parse_args()

    if options.check:
        since = previous_release()
        unraised = compare(since)[1]
        for name, reason in unraised.items():
            print(f"{name}: {reason}")
        if unraised:
            sys.exit(f"raise the `version` of each, as it changed since {since}")
        print(f"every clutch changed since {since} has a new version")
        return
    if not options.slug or not options.url_prefix:
        parser.error("--slug and --url-prefix are required")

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

    reused = {}
    if options.reuse:
        since = previous_release()
        unchanged, unraised = compare(since)
        for name, reason in unraised.items():
            print(f"warning: {name} is {reason}; packing it", file=sys.stderr)
        # `prefix` ends in this release's tag.
        previous = released_catalogue(f"{prefix.rsplit('/', 2)[0]}/{since}/catalogue.toml", work)
        reused = {name: previous[name] for name in unchanged if name in previous}

    published = {}
    for name, dependencies in CLUTCHES.items():
        if name in reused:
            url, digest, modules = reused[name]
            archive = os.path.join(out, url.rsplit("/", 1)[1])
            download(url, archive)
            if sha256(archive) != digest:
                sys.exit(f"{url} does not have the hash its catalogue gives")
            run(slug, env, "repo", "install", archive)
            published[name] = reused[name]
            print(f"{archive} (unchanged)")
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
        # Each dependency it declares by name becomes the pin just published.
        declared = re.findall(r"^\[dependencies\.([^\]]+)\]$", manifest, re.MULTILINE)
        if sorted(declared) != sorted(dependencies):
            sys.exit(f"{name} declares {declared}, but is published after {dependencies}")
        for dependency in dependencies:
            url, digest, _ = published[dependency]
            header = f"[dependencies.{dependency}]\n"
            manifest = manifest.replace(
                header, f"{header}url = {toml_string(url)}\nsha256 = {toml_string(digest)}\n"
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

    for name, (url, digest) in EXTERNAL.items():
        # Read in `work`, so that the release does not publish it again.
        published[name] = external_entry(name, url, digest, work)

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
