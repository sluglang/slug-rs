#!/usr/bin/env python3
"""Assemble a release archive of the Slug CLI for the current platform.

    python3 -I scripts/package-release.py --version V --slug PATH --repl PATH
        --catalogue PATH --clutches DIR [--out DIR]

The archive is an installation: `bin/` holds `slug` and `slug-repl`, and the
directory above it is the Slug home they find without `$SLUG_HOME`:

    slug-<version>-<platform>/
      bin/slug, bin/slug-repl
      lib/
      agent-docs/
      docs/language/, docs/reference/, docs/generated/
      catalogue.toml
      clutch/slug-core-<clutch version>.clutch
      LICENSE.md, README.md

`catalogue.toml` pins the release's published archives, which `slug add` and
scripts fetch. One of them, `slug-core`, ships in `clutch/`, taken from
`--clutches`, where `slug` finds it by its hash without the network. `agent-docs/` is the documentation package
to copy into a Slug application for its agents; each of its example projects
is given the catalogue's pins for what it imports. `docs/` is Slug's own
documentation; a link from it to a page that is not shipped points at GitHub.
The archive is a `.zip` on Windows and a `.tar.gz` elsewhere;
its SHA-256 is written beside it, and its path is printed.
"""

import argparse
import hashlib
import os
import platform
import posixpath
import re
import shutil
import sys
import tarfile
import zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SKIP_NAMES = {".DS_Store"}
SHIPPED_DOCS = ("language", "reference", "generated")
REPOSITORY = "https://github.com/sluglang/slug-rs/blob/master/"


def current_platform():
    machine = platform.machine().lower()
    arch = {"arm64": "aarch64", "aarch64": "aarch64", "x86_64": "x86_64", "amd64": "x86_64"}.get(machine)
    system = {"Darwin": "macos", "Linux": "linux", "Windows": "windows"}.get(platform.system())
    name = f"{system}-{arch}"
    if name not in {"macos-aarch64", "macos-x86_64", "linux-aarch64", "linux-x86_64", "windows-x86_64"}:
        sys.exit(f"releases are unsupported on {platform.system()}-{platform.machine()}")
    return name


def ignore_junk(_directory, names):
    return [name for name in names if name in SKIP_NAMES]


def catalogue_entries(path):
    """Each catalogue entry's `[dependencies]` table, without its `modules`,
    and those modules. It reads what `publish-clutches.py` writes, on Pythons
    without `tomllib`."""
    with open(path, encoding="utf-8") as file:
        blocks = re.split(r"(?m)^(?=\[dependencies\.)", file.read())[1:]
    entries = []
    for block in blocks:
        lines = block.strip().splitlines()
        modules = [line for line in lines if line.startswith("modules = ")]
        table = [line for line in lines if not line.startswith("modules = ")]
        entries.append(("\n".join(table) + "\n", set(re.findall(r'"([^"]+)"', modules[0]))))
    return entries


def shipped_archive(clutches, catalogue):
    """The archive in `clutches` that the catalogue pins for `slug-core`."""
    for table, _ in catalogue_entries(catalogue):
        if table.startswith("[dependencies.slug-core]"):
            wanted = re.search(r'sha256 = "([0-9a-f]{64})"', table).group(1)
            for name in sorted(os.listdir(clutches)):
                path = os.path.join(clutches, name)
                if name.endswith(".clutch") and sha256(path) == wanted:
                    return path
    sys.exit(f"{clutches} holds no archive that {catalogue} pins for slug-core")


def ship_documentation(home):
    """Copies Slug's own documentation to `home`, pointing each relative link
    that leaves the shipped folders at the repository."""
    source = os.path.join(ROOT, "docs")
    shipped = tuple(f"docs/{folder}/" for folder in SHIPPED_DOCS)
    for folder in SHIPPED_DOCS:
        shutil.copytree(os.path.join(source, folder), os.path.join(home, "docs", folder), ignore=ignore_junk)
        for directory, _, files in os.walk(os.path.join(home, "docs", folder)):
            for name in files:
                if not name.endswith(".md"):
                    continue
                path = os.path.join(directory, name)
                base = posixpath.dirname(os.path.relpath(path, home).replace(os.sep, "/"))

                def link(match, base=base):
                    target, hash_, fragment = match.group(1).partition("#")
                    full = posixpath.normpath(posixpath.join(base, target))
                    if full.startswith(shipped) or f"{full}/" in shipped:
                        return match.group(0)
                    return f"]({REPOSITORY}{full}{hash_}{fragment})"

                with open(path, encoding="utf-8", newline="") as file:
                    text = file.read()
                with open(path, "w", encoding="utf-8", newline="") as file:
                    file.write(re.sub(r"\]\((\.\./[^)\s]+)\)", link, text))


def pin_examples(examples, catalogue):
    """Pins, in each example project, the catalogue's clutches it imports."""
    entries = catalogue_entries(catalogue)
    for name in sorted(os.listdir(examples)):
        project = os.path.join(examples, name)
        manifest = os.path.join(project, "project.toml")
        if not os.path.isfile(manifest):
            continue
        imported = set()
        for directory, _, files in os.walk(project):
            for file in files:
                if file.endswith(".slug"):
                    with open(os.path.join(directory, file), encoding="utf-8") as source:
                        imported.update(re.findall(r'import\("([^"]+)"\)', source.read()))
        pins = [table for table, modules in entries if modules & imported]
        # The source declares these by name, for a checkout.
        with open(manifest, encoding="utf-8") as file:
            text = re.sub(r"\n*^\[dependencies\.[^\]]+\]\n?", "\n", file.read(), flags=re.MULTILINE)
        with open(manifest, "w", encoding="utf-8", newline="\n") as file:
            file.write(text.rstrip("\n") + "\n" + "".join("\n" + table for table in pins))


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as file:
        for block in iter(lambda: file.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--version", required=True, help="release version, without the leading v")
    parser.add_argument("--slug", required=True, help="the release `slug` executable")
    parser.add_argument("--repl", required=True, help="the release `slug-repl` executable")
    parser.add_argument("--catalogue", required=True, help="the release's `catalogue.toml`")
    parser.add_argument("--clutches", required=True, help="the release's clutch archives")
    parser.add_argument("--out", default=os.path.join(ROOT, "target/release-archive"))
    options = parser.parse_args()

    target = current_platform()
    windows = target.startswith("windows")
    name = f"slug-{options.version}-{target}"
    out = os.path.abspath(options.out)
    home = os.path.join(out, name)
    shutil.rmtree(home, ignore_errors=True)

    bin_dir = os.path.join(home, "bin")
    os.makedirs(bin_dir)
    suffix = ".exe" if windows else ""
    for executable, installed in ((options.slug, "slug"), (options.repl, "slug-repl")):
        shutil.copy2(executable, os.path.join(bin_dir, installed + suffix))

    shutil.copytree(os.path.join(ROOT, "lib"), os.path.join(home, "lib"), ignore=ignore_junk)
    docs = os.path.join(home, "agent-docs")
    shutil.copytree(os.path.join(ROOT, "agent-docs"), docs, ignore=ignore_junk)
    pin_examples(os.path.join(docs, "slug-lang", "examples"), options.catalogue)
    ship_documentation(home)
    shutil.copy2(options.catalogue, os.path.join(home, "catalogue.toml"))
    os.makedirs(os.path.join(home, "clutch"))
    shutil.copy2(shipped_archive(options.clutches, options.catalogue), os.path.join(home, "clutch"))
    for document in ("LICENSE.md", "README.md"):
        shutil.copy2(os.path.join(ROOT, document), home)

    if windows:
        archive = f"{home}.zip"
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as zipped:
            for directory, _, files in sorted(os.walk(home)):
                for file in sorted(files):
                    path = os.path.join(directory, file)
                    zipped.write(path, os.path.relpath(path, out))
    else:
        archive = f"{home}.tar.gz"
        with tarfile.open(archive, "w:gz") as tarred:
            tarred.add(home, arcname=name)
    with open(f"{archive}.sha256", "w", newline="\n") as file:
        file.write(f"{sha256(archive)}  {os.path.basename(archive)}\n")
    print(archive)


if __name__ == "__main__":
    main()
