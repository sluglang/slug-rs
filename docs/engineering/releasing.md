# Releasing

Releases publish the Slug CLI as one archive per platform, and the standard
clutches as clutch archives with a catalogue pinning them, all built by
`.github/workflows/release.yml`. Publishing a release then pushes its container
image to `ghcr.io/sluglang/slug`, through `.github/workflows/image.yml`.

## What a release contains

| Platform | Runner | Archive |
| --- | --- | --- |
| `macos-aarch64` | `macos-latest` (macOS 12 and later) | `slug-<version>-macos-aarch64.tar.gz` |
| `linux-aarch64` | `ubuntu-22.04-arm` (glibc 2.35 and later) | `slug-<version>-linux-aarch64.tar.gz` |
| `linux-x86_64` | `ubuntu-22.04` (glibc 2.35 and later) | `slug-<version>-linux-x86_64.tar.gz` |
| `windows-x86_64` | `windows-latest` | `slug-<version>-windows-x86_64.zip` |

Each archive is an installation laid out as a Slug home:

```
slug-<version>-<platform>/
  bin/slug, bin/slug-repl
  lib/
  agent-docs/
  docs/language/, docs/reference/, docs/generated/
  catalogue.toml
  clutch/slug-core-<clutch version>.clutch
  LICENSE.md, README.md
```

`slug` uses the directory above its `bin/` as its home when `$SLUG_HOME` is
unset, so an unpacked archive runs as it is, also through a symlink to
`bin/slug`. `catalogue.toml` pins the published clutches; `slug-core` alone
ships in `clutch/`, so a project that pins it needs no network.
`docs/` is Slug's own documentation, with links to pages that are not shipped
rewritten to GitHub. `agent-docs/` is the repository's agent documentation package, for copying
into a Slug application ([agent-docs/README.md](../../agent-docs/README.md)),
with each example project pinned to what it imports.
`scripts/package-release.py` assembles the archive.

`slug` is the profile-guided build (`scripts/pgo-build.py`), and `slug
--version` names its commit and CI build: `slug-vm 0.2.0 (a1b2c3d, build 57)`.
Beside those, the release holds one `<name>-<clutch version>.clutch` for each clutch
in `CLUTCHES` of `scripts/publish-clutches.py`, carrying the native library of
every platform built for it, and the `catalogue.toml` that pins them by
address and hash. A clutch that imports another pins the archive that
catalogue lists. An unchanged clutch keeps an earlier release's archive
([clutch versions](#clutch-versions)). `slug-embedded` and `slug-games-crawl`, a frozen copy of
[Crawl](https://github.com/sluglang/crawl) for benchmarks, are not published
([the decision](../decisions/2026-12-12-project-pins-and-catalogue.md)).

The workflow builds each platform's libraries first (`libraries`), packs the
clutches from them on one runner (`clutches`), and then builds each platform
archive with that catalogue (`build`).

`SHA256SUMS` lists the hash of every archive and of the catalogue.

Known gaps: the Windows archive has no native `slug-arcade`, and the binaries are not yet signed, so macOS quarantines a
downloaded archive (`xattr -dr com.apple.quarantine slug-<version>-<platform>`
clears it).

## Cutting a release

1. Remove what the previous breaking release deprecated
   ([below](#removing-deprecated-code)). On a branch, set `[workspace.package] version` in `Cargo.toml`, rename
   `## Unreleased` in `changelog.md` to `## <version> (<date>)`, and add a
   fresh `## Unreleased` above it. Raise the clutches that changed
   ([below](#clutch-versions)). Merge it to `master` with CI green.
2. Tag the merge commit and push the tag:

   ```sh
   git tag v<version> && git push origin v<version>
   ```

3. The workflow checks the tag against the workspace version and the
   changelog (`scripts/release-notes.py`), builds and checks each archive,
   and drafts a release with the changelog section as its notes. A tag with
   a pre-release suffix, such as `v0.2.0-rc.1`, drafts a pre-release.
4. Review the draft on GitHub and publish it. The catalogue's addresses work
   only once the release is published. Then check one from a new project:
   `slug init` and `slug add slug-core` with the released `slug`, and an empty
   `SLUG_ROOT`.
5. Check that the container image went out. Publishing starts the `Image`
   workflow, which pushes `ghcr.io/sluglang/slug:<version>`, and `:latest` for
   the latest release, only if both architectures pass `docker/smoke.sh`:

   ```sh
   gh run list --workflow image.yml --limit 1
   ```

   If it failed, fix the cause on `master`, then build from the published
   release:

   ```sh
   gh workflow run image.yml -f version=<version>
   ```

## The documentation generator

`slug docs` runs the SSG release that the installation's `catalogue.toml` lists
as `ssg`. The pin is in `EXTERNAL` in `scripts/publish-clutches.py`, the hash
from that release's `SHA256SUMS`; packing downloads the archive to list its
modules. To move the pin, try the new one first with
`SLUG_SSG=path/to/ssg.clutch`, then run `slug docs` and `slug docs mcp` in a
project.

## Removing deprecated code

A breaking release removes what earlier releases deprecated. When a release
removes syntax or an API, it keeps a diagnostic that names the replacement, and
a fix where one can be written, for one breaking release. The next breaking
release deletes that code: the removed-syntax errors, their fixes and their
tests, and the changelog entries stay as the record.

Before cutting a breaking release, search for what is due:

- Removed-syntax diagnostics from the previous breaking release, such as the
  `struct` and `copy` errors in `crates/slug-frontend/src/source/syntax/`.
  Those removed in 0.11.0 go in 0.12.0.
- Anything marked deprecated in the code, the documentation or the changelog.

List what was removed under **Breaking:** in the new release's changelog, and
note it in the release pull request.

## Clutch versions

A clutch's `version` is the release it last changed in (a pre-release suffix
is left off), so a release raises only those that changed. After setting the
workspace version, list them with:

```sh
python3 -I scripts/publish-clutches.py --check
```

Set each listed `clutch.toml` to the new version and run it again. A clutch is
listed when anything committed in its directory differs from the previous
release, or when a clutch it imports is raised, since its archive pins that
one by hash. A tag build runs the same check and stops if it fails.

A clutch that is not raised is not packed again: the new catalogue gives the
previous release's archive, at the same address and hash, and the release
holds a copy. The check reads only the clutch's directory, so raise a clutch
by hand when something outside it changes what its archive should hold: a
platform added to `scripts/publish-clutches.py`, or a change to how native
libraries are built or loaded that an old library does not survive. The
smoke test calls into each native library, reused ones too.

## What is checked

Each archive is checked unpacked, run from outside the checkout with
`$SLUG_HOME` unset: `scripts/release-smoke.py` installs the packed clutches
into a scratch store, all but the one the installation ships, then, offline, imports each catalogue module, calls into
each native library, and runs the commands the example projects document.

Running the workflow by hand (Actions → Release → Run workflow), or on a pull
request that changes the release tooling, is a dry run: it builds and checks
the archives, keeps them as workflow artifacts named `<version>-dev.<run>`,
and drafts nothing.
