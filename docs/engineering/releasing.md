# Releasing

Releases publish the Slug CLI as one archive per platform, and the standard
clutches as clutch archives with a catalogue pinning them, all built by
`.github/workflows/release.yml`.

## What a release contains

| Platform | Runner | Archive |
| --- | --- | --- |
| `macos-aarch64` | `macos-latest` (macOS 12 and later) | `slug-<version>-macos-aarch64.tar.gz` |
| `linux-x86_64` | `ubuntu-22.04` (glibc 2.35 and later) | `slug-<version>-linux-x86_64.tar.gz` |
| `windows-x86_64` | `windows-latest` | `slug-<version>-windows-x86_64.zip` |

Each archive is an installation laid out as a Slug home:

```
slug-<version>-<platform>/
  bin/slug, bin/slug-repl
  lib/
  agent-docs/
  catalogue.toml
  clutch/slug-core-<version>.clutch
  LICENSE.md, README.md
```

`slug` uses the directory above its `bin/` as its home when `$SLUG_HOME` is
unset, so an unpacked archive runs as it is, also through a symlink to
`bin/slug`. `catalogue.toml` pins the published clutches; `slug-core` alone
ships in `clutch/`, so a project that pins it needs no network.
`agent-docs/` is the repository's agent documentation package, for copying
into a Slug application ([agent-docs/README.md](../../agent-docs/README.md)),
with each example project pinned to what it imports.
`scripts/package-release.py` assembles the archive.

`slug` is the profile-guided build (`scripts/pgo-build.py`), and `slug
--version` names its commit and CI build: `slug-vm 0.2.0 (a1b2c3d, build 57)`.
Beside those, the release holds one `<name>-<version>.clutch` for each clutch
in `CLUTCHES` of `scripts/publish-clutches.py`, carrying the native library of
every platform built for it, and the `catalogue.toml` that pins them by
address and hash. A clutch that imports another pins the archive of the same
release. `slug-embedded` and `slug-games-crawl` are not published
([the decision](../decisions/2026-12-12-project-pins-and-catalogue.md)).

The workflow builds each platform's libraries first (`libraries`), packs the
clutches from them on one runner (`clutches`), and then builds each platform
archive with that catalogue (`build`).

`SHA256SUMS` lists the hash of every archive and of the catalogue.

Known gaps: the Windows archive has no native `slug-db-sqlite` or
`slug-arcade`, and the binaries are not yet signed, so macOS quarantines a
downloaded archive (`xattr -dr com.apple.quarantine slug-<version>-<platform>`
clears it).

## Cutting a release

1. On a branch, set `[workspace.package] version` in `Cargo.toml` and
   `version` in each `clutch/*.clutch/clutch.toml` and in
   `firmware/slug-embedded.clutch/clutch.toml` (a test checks they
   agree; a pre-release suffix is left off the clutches), rename
   `## Unreleased` in `changelog.md` to `## <version> (<date>)`, and add a
   fresh `## Unreleased` above it. Merge it to `master` with CI green.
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

Each archive is checked unpacked, run from outside the checkout with
`$SLUG_HOME` unset: `scripts/release-smoke.py` installs the packed clutches
into a scratch store, all but the one the installation ships, then, offline, imports each catalogue module, calls into
each native library, and runs the commands the example projects document.

Running the workflow by hand (Actions → Release → Run workflow), or on a pull
request that changes the release tooling, is a dry run: it builds and checks
the archives, keeps them as workflow artifacts named `<version>-dev.<run>`,
and drafts nothing.
