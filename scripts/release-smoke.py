#!/usr/bin/env python3
"""Check an unpacked release archive works as an installation.

    python3 -I scripts/release-smoke.py HOME --clutches DIR [--version V]
        [--skip MODULE...]

Runs `HOME/bin/slug` from a scratch directory outside any checkout, with
`$SLUG_HOME` unset, so it must find its library and catalogue beside itself.
The release's addresses do not work until it is published, so the archives in
`--clutches` are installed into a scratch store and nothing is fetched: each
is found by the hash the catalogue pins. An archive the installation ships in
its `clutch/` is not installed. Each check is a small program
importing one catalogue module; those with native libraries call into them, so
each published library is loaded. `--skip` leaves out modules the platform
does not ship a native build of. The commands the example projects document run
on a copy of them.
"""

import argparse
import os
import shutil
import subprocess
import sys
import tempfile

# module -> (program, expected stdout)
CHECKS = {
    "slug.std": (
        'val {map} = import("slug.std")\nprintln(map([1, 2, 3], fn(x) { x * 2 }))\n',
        "[2, 4, 6]",
    ),
    "slug.time": (
        'val time = import("slug.time")\nprintln(time.nowMs() > 0)\n',
        "true",
    ),
    "slug.fmt.json": (
        'val json = import("slug.fmt.json")\nprintln(json.parse("[1, 2]"))\n',
        "[1, 2]",
    ),
    "slug.text.mustache": (
        'val mustache = import("slug.text.mustache")\nprintln(mustache.render("{{a}}!", {a: "hi"}))\n',
        "hi!",
    ),
    "slug.text.markdown": (
        'val markdown = import("slug.text.markdown")\nprint(markdown.toHtml("# Hi"))\n',
        "<h1>Hi</h1>",
    ),
    "slug.net.http": ('val http = import("slug.net.http")\nprintln("loaded")\n', "loaded"),
    "slug.crypto.hash": (
        'val hash = import("slug.crypto.hash")\nprintln(hash.hex(hash.sha256Of("abc")))\n',
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    ),
    "slug.random.secure": (
        'val secure = import("slug.random.secure")\nprintln(len(secure.bytes(16)))\n',
        "16",
    ),
    "slug.io.fs": (
        'val fs = import("slug.io.fs")\nval root = fs.temporaryDirectory("slug-smoke-")\nprintln("made")\n',
        "made",
    ),
    "slug.net.tcp": (
        'val tcp = import("slug.net.tcp")\nprintln(tcp.localPort(tcp.listen("127.0.0.1", 0)) > 0)\n',
        "true",
    ),
    "slug.db.sqlite": (
        'val sqlite = import("slug.db.sqlite")\nval db = sqlite.open(":memory:")\nprintln("opened")\n',
        "opened",
    ),
    "slug.arcade": ('val arcade = import("slug.arcade")\nprintln("loaded")\n', "loaded"),
}

# The commands of `agent-docs/slug-lang/examples/README.md`: the directory each
# runs from, its arguments, its exit status, and what its output holds.
EXAMPLES = (
    (".", ["hello/src/main.slug"], 0, "Hello, Slug!"),
    (".", ["modules/src/main.slug"], 0, "Hello, Slug!"),
    (".", ["modules/tests/all.slug"], 0, "Tests run: 3, Passed: 3, Failures: 0, Errors: 0"),
    ("files", ["src/main.slug"], 0, "2"),
    ("files", ["src/main.slug", "--example.lines.path=assets/lines.txt"], 0, "2"),
    ("files", ["src/main.slug", "--example.lines.path=assets/missing.txt"], 1, ""),
)


def run(command, cwd, environment):
    return subprocess.run(command, cwd=cwd, env=environment, capture_output=True, text=True, timeout=120)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("home", help="the unpacked archive's top directory")
    parser.add_argument("--clutches", required=True, help="the release's clutch archives")
    parser.add_argument("--version", help="the version `slug --version` must report")
    parser.add_argument("--skip", nargs="*", default=[], help="modules not shipped natively here")
    options = parser.parse_args()

    unknown = set(options.skip) - CHECKS.keys()
    if unknown:
        sys.exit(f"no checks named {', '.join(sorted(unknown))}")
    home = os.path.abspath(options.home)
    suffix = ".exe" if os.name == "nt" else ""
    slug = os.path.join(home, "bin", "slug" + suffix)
    environment = {name: value for name, value in os.environ.items() if not name.startswith("SLUG")}

    clutches = os.path.abspath(options.clutches)
    archives = sorted(name for name in os.listdir(clutches) if name.endswith(".clutch"))
    if not archives:
        sys.exit(f"no clutch archives in {clutches}")

    failures = []
    with tempfile.TemporaryDirectory(prefix="slug-release-smoke-") as scratch:
        version = run([slug, "--version"], scratch, environment)
        print(f"--version: {version.stdout.strip()}")
        reported = version.stdout.split()[1:2] == [options.version] if options.version else True
        if version.returncode != 0 or not reported:
            failures.append(f"--version gave {version.stdout!r} (exit {version.returncode})")
        environment["SLUG_ROOT"] = os.path.join(scratch, "store")
        environment["SLUG_OFFLINE"] = "1"
        # What the installation ships is left to it, to show it is found there.
        shipped = os.listdir(os.path.join(home, "clutch"))
        if not shipped:
            failures.append("the installation ships no clutch archive")
        for archive in archives:
            if archive in shipped:
                continue
            installed = run([slug, "repo", "install", os.path.join(clutches, archive)], scratch, environment)
            if installed.returncode != 0:
                sys.exit(f"cannot install {archive}:\n{installed.stderr}")
        for module, (program, expected) in CHECKS.items():
            if module in options.skip:
                print(f"skip {module}")
                continue
            path = os.path.join(scratch, f"{module.replace('.', '-')}.slug")
            with open(path, "w", newline="\n") as file:
                file.write(program)
            result = run([slug, path], scratch, environment)
            if result.returncode == 0 and result.stdout.strip() == expected:
                print(f"ok   {module}")
            else:
                print(f"FAIL {module} (exit {result.returncode})")
                failures.append(
                    f"{module}: exit {result.returncode}\n  stdout: {result.stdout.strip()}\n"
                    f"  stderr: {result.stderr.strip()}"
                )
        examples = os.path.join(scratch, "examples")
        shutil.copytree(os.path.join(home, "agent-docs", "slug-lang", "examples"), examples)
        for directory, arguments, status, expected in EXAMPLES:
            command = " ".join(arguments)
            result = run([slug, *arguments], os.path.join(examples, directory), environment)
            if result.returncode == status and expected in result.stdout:
                print(f"ok   example {command}")
            else:
                print(f"FAIL example {command} (exit {result.returncode})")
                failures.append(
                    f"example {command}: exit {result.returncode}\n"
                    f"  stdout: {result.stdout.strip()}\n  stderr: {result.stderr.strip()}"
                )
    if failures:
        sys.exit("release smoke test failed:\n" + "\n".join(failures))


if __name__ == "__main__":
    main()
