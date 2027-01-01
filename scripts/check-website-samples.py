#!/usr/bin/env python3
"""Run the code the website and README show, against the given `slug`, and
check that the site orders the language documents as their README does.

On the homepage, `<pre data-sample="name.slug">` is a program, which must run,
printing `data-prints` when that is set. A program with a
`<pre data-error-of="name.slug">` must instead fail, and each line shown there
must appear, in order, in what `slug` reports. A `<pre data-test="name.slug">`
is a module of a project, which `slug test` runs; it too may be shown failing.
Every `slug` fence on the Get
started page and in the README's first program must run.
"""

import html
import os
import pathlib
import re
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parent.parent


def text(markup):
    return html.unescape(re.sub(r"<[^>]+>", "", markup))


def blocks(markup, attribute):
    pattern = rf'<pre[^>]*\b{attribute}="([^"]+)"([^>]*)><code>(.*?)</code></pre>'
    return [(name, rest, text(body)) for name, rest, body in re.findall(pattern, markup, re.S)]


def fences(path, heading=None):
    source = path.read_text()
    if heading:
        source = source.split(f"## {heading}\n", 1)[1].split("\n## ", 1)[0]
    return re.findall(r"^```slug\n(.*?)^```$", source, re.S | re.M)


def run(slug, name, source):
    with tempfile.TemporaryDirectory() as directory:
        pathlib.Path(directory, name).write_text(source)
        return subprocess.run(
            [slug, name], cwd=directory, capture_output=True, text=True, timeout=60,
            env={**os.environ, "SLUG_HOME": str(ROOT)},
        )


def test(slug, name, source):
    """`slug test` on a project holding `source` as its module `name`."""
    with tempfile.TemporaryDirectory() as directory:
        pathlib.Path(directory, "project.toml").write_text('name = "sample"\nversion = "0.1.0"\n[dependencies.slug-core]\n')
        pathlib.Path(directory, "src").mkdir()
        pathlib.Path(directory, "src", name).write_text(source)
        return subprocess.run(
            [slug, "test"], cwd=directory, capture_output=True, text=True, timeout=60,
            env={**os.environ, "SLUG_HOME": str(ROOT)},
        )


def in_order(expected, actual):
    remaining = iter(line.rstrip() for line in actual.splitlines())
    return all(line.rstrip() in remaining for line in expected.splitlines() if line.strip())


def reading_order():
    """The sidebar lists the language documents as their README's table does."""
    section = ROOT / "website/content/docs/language/section.toml"
    readme = (ROOT / "docs/language/README.md").read_text()
    listed = re.findall(r"^\| `([^`]+\.md)` \|", readme, re.M)
    return re.findall(r'"([^"]+\.md)"', section.read_text()) == listed


def main():
    slug = str(pathlib.Path(sys.argv[1]).resolve())
    home = (ROOT / "website/templates/home.mustache").read_text()
    errors = {name: body for name, _, body in blocks(home, "data-error-of")}
    samples = blocks(home, "data-sample")
    tested = blocks(home, "data-test")
    pages = [
        (ROOT / "website/content/get-started/index.md", None),
        (ROOT / "README.md", "A first Slug program"),
    ]
    failures = []
    count = 0
    if not reading_order():
        failures.append("website/content/docs/language/section.toml: `first` differs from the table in docs/language/README.md")
    for name, rest, source in samples:
        count += 1
        result = run(slug, name, source)
        report = result.stdout + result.stderr
        prints = re.search(r'data-prints="([^"]*)"', rest)
        if name in errors:
            ok = result.returncode != 0 and in_order(errors[name], report)
        else:
            ok = result.returncode == 0 and (not prints or result.stdout.strip() == prints[1])
        if not ok:
            failures.append(f"website/templates/home.mustache: {name}\n{report}")
    for name, _, source in tested:
        count += 1
        result = test(slug, name, source)
        report = result.stdout + result.stderr
        if name in errors:
            ok = result.returncode != 0 and in_order(errors[name], report)
        else:
            ok = result.returncode == 0
        if not ok:
            failures.append(f"website/templates/home.mustache: {name}\n{report}")
    for path, heading in pages:
        found = fences(path, heading)
        if not found:
            failures.append(f"{path.relative_to(ROOT)}: no `slug` code block found")
        for source in found:
            count += 1
            result = run(slug, "sample.slug", source)
            if result.returncode != 0:
                failures.append(f"{path.relative_to(ROOT)}\n{result.stdout}{result.stderr}")
    if len(samples) < 2 or set(errors) - {name for name, _, _ in samples + tested}:
        failures.append("website/templates/home.mustache: sample markers are missing")
    if failures:
        print("\n".join(failures), file=sys.stderr)
        return 1
    print(f"{count} website code samples ran as shown")
    return 0


if __name__ == "__main__":
    sys.exit(main())
