+++
title = "Writing and publishing clutches"
description = "From a new project to a released clutch, with and without native code."
+++

# Writing and publishing clutches

A clutch is one archive of Slug modules, with optional native code and
documentation. Other projects pin it by its hash. You write one as an
ordinary project, so nothing has to be submitted or registered: you publish
the file where people can fetch it.

This guide builds a small clutch, `words`, that counts the words in a string.
The [clutch reference](../docs/reference/clutches.md) has the full rules.

> Native code at a project's root, as shown here, needs Slug 0.11.4 or later.

## Start a project

```sh
slug init words
cd words
```

The layout is fixed:

```text
words/
  project.toml      name, version, dependencies, and any native code
  src/              modules: src/words.slug is import("words")
  tests/            test programs
  docs/clutch/      documentation for people who use the clutch
  assets/           files the modules embed with asset("name")
  native/           native sources, and the built libraries
```

Set `name` and `version` in `project.toml`; the archive is named after them.
Module names come from paths under `src/` and are shared with everything else
a program imports, so put yours under your own name, such as
`src/acme/words.slug` for `import("acme.words")`. The `slug.` prefix is for
the standard library.

`slug init` also writes `src/greeting.slug`. Delete it.

## Write the module

A clutch without native code is only Slug under `src/`: write it, export what
users call, and skip to [testing](#test-it). This one calls C instead. Put a
`foreign` declaration behind an exported function, so that the function is what
you promise to users. `src/words.slug`:

```slug
foreign countRaw = fn(text:str):num

/**
 * The number of words in `text`, split on spaces, tabs and newlines.
 */
export val count = fn(text:str):num {
    countRaw(text)
}
```

`src/main.slug` is optional. It becomes the program `slug run` starts, which
suits a demo:

```slug
val words = import("words")

val main = fn() {
    println(words.count("a clutch of words"))
}
```

## Add native code

Add a `[native]` table to `project.toml`:

```toml
[native]
profile = "core"
headers = ["native/words.h"]
sources = ["native/words.c"]

[native.libraries]
"macos-aarch64" = "native/macos-aarch64/libwords.dylib"
"linux-aarch64" = "native/linux-aarch64/libwords.so"
"linux-x86_64" = "native/linux-x86_64/libwords.so"

[native.functions.words]
countRaw = { symbol = "words_count", signature = "(cstr text) -> i64" }
```

List only the platforms you are able to build. Slug releases run on
`macos-aarch64`, `linux-x86_64`, `linux-aarch64` and `windows-x86_64`.
`[native.functions.words]` ties
each `foreign` declaration in the module `words` to a plain C function.
`native/words.h`:

```c
#include <stdint.h>

int64_t words_count(const char *text);
```

`native/words.c`:

```c
#include "words.h"

int64_t words_count(const char *text) {
    int64_t count = 0;
    int inside = 0;
    for (; *text != '\0'; text++) {
        int space = *text == ' ' || *text == '\n' || *text == '\t';
        count += !space && !inside;
        inside = !space;
    }
    return count;
}
```

Slug generates the glue between the two, so your C needs no Slug API. The
common types are:

| In a signature | In C | In `foreign` |
| --- | --- | --- |
| `bool`, `i64`, `f64` | `bool`, `int64_t`, `double` | `bool`, `num` |
| `cstr` | `const char *` | `str` |
| `bytes` | `const uint8_t *`, `size_t` | `bytes` |
| `handle<R>` | a pointer to your type | a resource type |
| `out T` | a pointer to `T` | a `list` of the result, then each `out` |

A handle has a release function, so what you open is closed even when the
program fails. A native function that waits must not block: give it a channel
with a `producer` argument and `profile = "events"`. See
[typed native bindings](../docs/reference/native-abi.md#typed-native-bindings)
for both, and for system libraries with `link` and `link_args`.

Build the library, then run the program:

```sh
slug stage .    # needs a C compiler
slug .          # prints 4
```

`slug stage` runs what the directory holds, including a
`native/stage-prerequisites.sh` for anything that must be built first, so stage
only code you trust. Add the built libraries to `.gitignore`:

```text
/native/macos-*/
/native/linux-*/
```

### Writing it in Rust

Replace `sources` with a crate that builds a static library:

```toml
[native.rust]
crate = "native/rs"
```

`native/rs/Cargo.toml`:

```toml
[workspace]

[package]
name = "words-native"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["staticlib"]

[profile.release]
lto = true
codegen-units = 1
panic = "abort"
```

`native/rs/src/lib.rs`:

```rust
use std::ffi::{CStr, c_char};

/// # Safety
///
/// `text` is a NUL-terminated string that lives for the call, as Slug passes it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn words_count(text: *const c_char) -> i64 {
    let text = unsafe { CStr::from_ptr(text) }.to_bytes();
    text.split(|byte| matches!(byte, b' ' | b'\n' | b'\t'))
        .filter(|word| !word.is_empty())
        .count() as i64
}
```

The header stays. Run `cargo generate-lockfile` in `native/rs` and commit
`Cargo.lock`, and add `target/` to `.gitignore`. A panic must not reach the C
caller, hence `panic = "abort"`.

## Test it

A test is a tagged function in a module under `tests/` that imports the module
by name. Save this as `tests/words.slug`:

```slug
val words = import("words")
val test = import("slug.test")

@test
val countsWords = fn() {
    test.assertEqual(words.count(""), 0)
    test.assertEqual(words.count("  two   words "), 2)
}
```

```sh
slug test
```

[Testing a program](../docs/language/testing.md) describes the tags and what a
failure prints.

## Document it

Write `docs/clutch/README.md`. Its first paragraph says what the clutch is for.
Show how to import it, what each function does and fails with, and what it
needs from the system. Packing puts `docs/clutch/` in the archive, and `slug
docs` shows it to whoever depends on you, their coding agent included. Link to
anything outside the folder with a full URL.

## Pack it

```sh
mkdir -p dist
slug pack . dist    # dist/words-0.1.0.clutch
```

The archive holds a `clutch.toml` made from `project.toml`, the modules in `src/`,
`assets/`, `docs/clutch/`, and the native headers, C sources and libraries.
It leaves out `tests/` and a Rust crate's sources.

Packing needs a library for every platform in `[native.libraries]`. To try an
archive with only your own platform's library, remove the other lines in a copy
of the project.

Try it from another project before publishing:

```sh
slug init ../app
cd ../app
slug add ../words/dist/words-0.1.0.clutch
```

While you are still changing the clutch, `slug --fork words=../words .` runs
`app` against your working copy instead of the pinned archive. For a native
clutch, `--fork-native words=../words` also builds its library when its sources
have changed, and with `--watch` rebuilds and restarts as you edit. Have a
`stage-prerequisites.sh` write only into `native/<platform>/`, or it looks as if
the sources keep changing.

## Publish it

Upload the archive anywhere that serves it over HTTPS. A GitHub release works
well:

```sh
(cd dist && shasum -a 256 words-0.1.0.clutch > SHA256SUMS)
git tag v0.1.0 && git push origin v0.1.0
gh release create v0.1.0 --verify-tag dist/words-0.1.0.clutch dist/SHA256SUMS
```

Tell users the address. `slug add` records the hash of what it fetched:

```sh
slug add https://github.com/you/words/releases/download/v0.1.0/words-0.1.0.clutch
```

A clutch with a program can also be run directly:

```sh
slug run https://github.com/you/words/releases/download/v0.1.0/words-0.1.0.clutch#sha256=<hash>
```

Never replace the file of a release. Every dependent pins its hash, so a
changed file fails for all of them. Release a new version instead, and say in
your changelog what breaks. Native code runs with the user's full authority,
which `slug add` tells them.

## Publish large libraries separately

An archive that embeds every library makes each user download all of them. The
entry for a platform can instead name a clutch that holds that one library, as a
`mysql` clutch might link one for each platform it supports. A user's Slug
downloads only the one for their machine:

```toml
[native.libraries.macos-aarch64]
url = "https://github.com/you/words/releases/download/v0.1.0/words-native-0.1.0-macos-aarch64.clutch"
sha256 = "<hash of that file>"

[native.libraries.linux-x86_64]
url = "https://github.com/you/words/releases/download/v0.1.0/words-native-0.1.0-linux-x86_64.clutch"
sha256 = "<hash of that file>"
```

The entries go under `[native.libraries]` in the same manifest, and you can mix
them with embedded paths. Each linked clutch is a directory holding a manifest
and one library, and nothing else:

```text
words-native.clutch/
  clutch.toml
  native/macos-aarch64/libwords.dylib
```

```toml
name = "words-native"
version = "0.1.0"

[native.libraries]
"macos-aarch64" = "native/macos-aarch64/libwords.dylib"
```

To release:

1. Keep paths in `[native.libraries]` while you develop, since `slug stage`
   builds to them, and stage on each platform.
2. For each platform, copy its library into the directory above and run `slug
   pack words-native.clutch dist`. That writes
   `words-native-0.1.0-<platform>.clutch`.
3. Upload those archives.
4. Replace each path in `project.toml` with the archive's address and hash, then
   pack and upload the parent.

Users add only the parent. `slug deps fetch --all-platforms` fetches every
linked library, for a machine that prepares offline bundles for others.

## Build for every platform

A library is built on the platform it is for. This workflow stages and tests on
each, then packs them into one archive and drafts a release. Save it as
`.github/workflows/release.yml`.

The release's notes are the section of `changelog.md` headed `## <version>`.
Before tagging, set `version` in `project.toml`, rename `## Unreleased` to
`## <version> (<date>)`, and push a `v<version>` tag:

```yaml
name: release
on:
  push:
    tags: ["v*"]

env:
  SLUG_VERSION: "0.13.0"
  MACOSX_DEPLOYMENT_TARGET: "12.0"

jobs:
  build:
    strategy:
      matrix:
        include:
          - { os: ubuntu-22.04, platform: linux-x86_64 }
          - { os: ubuntu-22.04-arm, platform: linux-aarch64 }
          - { os: macos-latest, platform: macos-aarch64 }
    runs-on: ${{ matrix.os }}
    steps:
      - uses: actions/checkout@v5
      - name: Install Slug
        run: |
          name="slug-$SLUG_VERSION-${{ matrix.platform }}"
          url="https://github.com/sluglang/slug-rs/releases/download/v$SLUG_VERSION"
          cd "$RUNNER_TEMP"
          curl -fsSLO "$url/$name.tar.gz" -O "$url/SHA256SUMS"
          grep " $name.tar.gz\$" SHA256SUMS | shasum -a 256 -c
          tar -xzf "$name.tar.gz"
          echo "$RUNNER_TEMP/$name/bin" >> "$GITHUB_PATH"
      - run: slug stage .
      - run: slug test
      - run: tar -cf "native-${{ matrix.platform }}.tar" "native/${{ matrix.platform }}"
      - uses: actions/upload-artifact@v4
        with:
          name: native-${{ matrix.platform }}
          path: native-${{ matrix.platform }}.tar

  release:
    needs: build
    runs-on: ubuntu-22.04
    permissions:
      contents: write
    steps:
      - uses: actions/checkout@v5
      - name: Write the release notes
        run: |
          version=${GITHUB_REF_NAME#v}
          awk -v version="$version" '/^## /{p = ($2 == version); next} p' changelog.md > "$RUNNER_TEMP/notes.md"
          grep -q '[^[:space:]]' "$RUNNER_TEMP/notes.md" || { echo "changelog.md has no notes for $version" >&2; exit 1; }
      - name: Install Slug
        run: |
          name="slug-$SLUG_VERSION-linux-x86_64"
          url="https://github.com/sluglang/slug-rs/releases/download/v$SLUG_VERSION"
          cd "$RUNNER_TEMP"
          curl -fsSLO "$url/$name.tar.gz" -O "$url/SHA256SUMS"
          grep " $name.tar.gz\$" SHA256SUMS | shasum -a 256 -c
          tar -xzf "$name.tar.gz"
          echo "$RUNNER_TEMP/$name/bin" >> "$GITHUB_PATH"
      - uses: actions/download-artifact@v4
        with:
          path: artifacts
          merge-multiple: true
      - name: Pack
        run: |
          for archive in artifacts/native-*.tar; do tar -xf "$archive"; done
          rm -r artifacts
          mkdir -p dist
          slug pack . dist
          (cd dist && sha256sum *.clutch > SHA256SUMS)
      - name: Draft the release
        env:
          GH_TOKEN: ${{ github.token }}
        run: |
          version=${GITHUB_REF_NAME#v}
          ls dist/*-"$version".clutch   # the tag matches project.toml
          gh release create "$GITHUB_REF_NAME" dist/* --draft --verify-tag \
            --title "$version" --notes-file "$RUNNER_TEMP/notes.md"
```

The workflow embeds the libraries, and does not build for Windows.

A clutch without native code needs only the `release` job. Remove its `needs`
line, the step that downloads the libraries, and the two lines of `Pack` that
handle the archives.
