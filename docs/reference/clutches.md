# Clutches

## Status

Clutches are how Slug's standard library and other modules are packaged and
resolved. This is the version-0 contract for local, exploded clutches: a
directory per clutch, indexed by a repository manifest. Version 0 is not
source-language syntax or a released package format, and it may still change
without a compatibility promise. A released clutch format requires a new
decision record, versioned schema, and regression coverage.

The source resolver, `clutch/` folder discovery,
module-scoped Rust plugin initializer, and manifest-selected typed native
loader are implemented. `Vm::shutdown` and final loader drop clean plugin
state. Archive loading, package installation, and cross-platform binary
distribution remain unimplemented. The `slug.io.fs`, `slug.db.sqlite`,
`slug-random-secure`, `slug-crypto`, and `slug-core` clutches bind plain C
functions through typed native bindings; `slug-crypto` and `slug-archive-zip`
link Rust static libraries of their cryptography and codecs. The
SQLite clutch's Slug code over raw SQLite calls provides variadic SQL bindings,
row maps, prepared statements, and transactions. The `slug-core` clutch
provides standard collections, standard input, and stateless math. Its
standard-input reader runs on a C thread and sends lines into a Slug channel
through a producer, under the `events` profile. This checkout
is a development repository: `make stage-native-clutches` builds every native
library for the current supported platform at its manifest-selected location
before local programs import it, generating and compiling the shim of each
typed clutch. Those staged libraries are ignored
local outputs rather than package artifacts. The staging script supports macOS,
Linux, and Windows hosts through POSIX-compatible Windows shells with a C
compiler and each adapter's development dependencies installed.

## Purpose and terms

A **module** is the Slug unit named by `import("name")`. A **clutch** is a
directory that distributes one or more modules and their optional supporting
native plugin. A **plugin** is a Slug-aware native implementation used only
behind a module's declared `foreign` interface.

Programs import modules; they do not import clutches or plugins. Version-0
Clutches supply source modules only, and exactly one provider owns a resolved
module. Initial whole-program `.cslug` artifacts are outside this boundary.

## Local clutch identity

An exploded clutch is a directory ending in `.clutch` with a root
`clutch.toml`. Its version-0 manifest has this minimum shape:

```toml
[modules]
"slug.io.fs" = { source = "modules/fs.slug" }
"example.rust" = { source = "modules/rust.slug", plugin = "example.rust.plugin" }
```

Each key in `[modules]` is the exact module identity the clutch provides. The
source path is relative to the clutch root, must remain within it, and must
name a `.slug` file in version 0. A module without a plugin omits `plugin`.
The optional `plugin` value is an opaque host configuration key, not a
source-visible path or arbitrary native-library search instruction: it names
a Rust plugin the host registered, which only tests and Rust embedders use. The
repository's clutches use a `[native]` library instead.

A clutch may state its identity in top-level keys:

```toml
name = "slug-games-crawl"
version = "0.1.0"
requires-slug = "0.6"
```

`name` is dot-separated parts of letters, digits, `_`, and `-`, none
starting with `-`, and must equal the directory name
without `.clutch`; without it, the directory name is the clutch's name.
`version` is `MAJOR.MINOR.PATCH`, decimal numbers without leading zeros and
without pre-release or build suffixes. `requires-slug` is the lowest Slug
version the clutch runs on, `MAJOR.MINOR` or `MAJOR.MINOR.PATCH`; on an older
Slug, indexing or loading the clutch is an error naming both versions, ahead
of anything else in the manifest that the older Slug would reject. All
three are optional. A standard clutch's version is that of
the Slug release it last changed in.

`slug pack` also writes `packed-with`, the version of Slug that packed the
archive, into the archive's manifest. It is information, where `requires-slug`
is the limit: it never stops a clutch from loading, and it answers whether a
catalogue's archives were made for the Slug in hand. `slug deps tree`, `slug
repo list` and `slug repo find` show it as `(packed with Slug 0.10.0)`. A
manifest of a directory that sets `packed-with` is refused by `slug pack`, which
owns the key. Packing is reproducible for one Slug: the same files give the same
bytes, and a different Slug writes a different `packed-with`, so a different
hash.

A clutch may name modules it can run as programs:

```toml
default-program = "play"

[programs]
play = "slug.games.crawl.play"
```

A program name starts with an ASCII letter and holds only letters, digits,
`-`, and `_`. Each value must be a module that `[modules]` lists, which stays
an ordinary importable module; running it calls its `main` under the
[entrypoint rule](../decisions/2026-08-30-main-argument-entrypoints.md).
`default-program` must name a listed program. A clutch with one program needs
no `default-program`; one with several and none has no default.

Optionally, a clutch may provide one native implementation library for any
subset of its modules. Its `[native]` table uses
[typed native bindings](native-abi.md#typed-native-bindings), which bind the
clutch's `foreign` declarations to plain C functions:

```toml
[native]
profile = "core"
headers = ["native/source/slug_io_fs.h"]
sources = ["native/source/fs.c"]

[native.libraries]
"macos-aarch64" = "native/macos-aarch64/libslug_io_fs.dylib"

[native.resources."slug.io.fs".File]
type = "slug_fs_file"
release = { symbol = "slug_fs_close", signature = "(handle<File> file) -> void" }

[native.functions."slug.io.fs"]
readLineRaw = { symbol = "slug_fs_read_line", signature = "(handle<File> file, out cstr line) -> i32" }
```

The headers and sources are build inputs for the generated shim and are never
compiled by Slug at runtime. `native.libraries` selects one checked library
for the current supported OS/architecture; all paths must remain inside the
clutch. The library is loaded once for the clutch and may serve any of its
module identities. A module remains pure Slug unless it declares `foreign`
functions. The loader checks the library's shim table and every `foreign`
declaration in each of the clutch's modules against its binding before the
module is installed. It does not search system paths or fall back to a host
plugin. A C source that sends into a Slug channel includes the generated
`slug_producer.h` from beside its shim.

`link` names system libraries the shim links with `-l`. `native.link_args`
adds linker arguments for one platform: an argument starting with `-` is
passed as written, and any other is a path inside the clutch, such as a
vendored static library. [slug-arcade](https://github.com/sluglang/slug-arcade)
uses it for its vendored raylib:

```toml
[native.link_args]
"macos-aarch64" = ["native/macos-aarch64/libraylib.a", "-Wl,-framework,Cocoa"]
```

### Staging a clutch

```text
slug stage path/to/app.clutch...
slug stage path/to/project
```

builds the native library of each named clutch directory or
[project](#native-code-in-a-project) for this platform, at the path
`[native.libraries]` gives it:

1. `native/stage-prerequisites.sh`, when there is one, runs with `sh` from the
   clutch or project root, the platform as its argument. It is for what has to be built
   first and is not a Rust crate, such as a vendored C library.
2. The crate `[native.rust]` names is built, which needs `cargo`.
3. The shim and the clutch's C sources are compiled and linked with `$CC`, or
   else `cc`, or `clang` on Windows.

Staging runs what the directory holds, so it happens only to one you name:
nothing that fetches, loads, or packs a clutch stages it. An archive holds the
libraries its clutch directory had when [packed](#packing-a-clutch), one for
each platform its manifest lists, so build the others on those platforms and
gather them before packing.

### Native code in a project

A project takes `[native]` in `project.toml`, with the keys a clutch's has,
and keeps what it names at its root, by convention under `native/`. It has one
such table, so one library:

```text
project/
  project.toml      [native], [native.libraries], [native.functions."demo.native"]
  native/           sources, headers, and a folder per platform for the library
  src/demo/native.slug
```

`[native.functions]` names modules under `src/`. Such a module calls the
library wherever the project's programs import it from, `tests/` included. As
with a clutch, it must be imported by its own name, not by a shorter name
relative to the importing file, and the entry module cannot declare `foreign`
functions. `slug stage path/to/project` builds the library, and
[packing the project](#packing-a-project) puts it in the archive with its
headers and sources, so a dependent sees an ordinary native clutch.

A function that does nothing but wait, as for the next frame, may say so:

```toml
waitRaw = { symbol = "demo_wait", signature = "() -> void", waits = true }
```

[A profile](profiling.md) then counts the time in it as `(idle)`, not as work.
Slug 0.13.1 and earlier reject the setting, so a project that uses it needs a
later release.

From Slug 0.13.2, a function setting Slug does not know is ignored, with a
warning naming it when the library is staged or loaded, so a clutch can use a
later setting and still run. A clutch that depends on what the setting does
should say so with `requires-slug`. An unknown key anywhere else is still an
error.

A clutch under `clutch/` is still the place for native code that needs its own
name, version, or dependencies, and for a second library.

### Rust code in a clutch

A clutch writes its native code in Rust as a static library with a C
interface, which its shim links. `slug-archive-zip` (`native/codec-rs`) and
`slug-crypto` (`native/crypto-rs`) are the examples to copy.

The crate is its own workspace, so that its dependencies and its committed
`Cargo.lock` belong to the clutch alone:

```toml
[workspace]

[lib]
crate-type = ["staticlib", "rlib"]

[profile.release]
opt-level = 3
lto = true
codegen-units = 1
panic = "abort"
```

The library ships in the clutch's archive, so keep it as small as is
practical:

- Keep `lto` and `codegen-units = 1`.
- Use `panic = "abort"`, unless the code catches panics, as Argon2's worker
  does with `catch_unwind`; then use `"unwind"`. A panic must not reach the C
  caller either way.
- Keep `opt-level = 3` unless measurement says otherwise: on the zip codec `s`
  and `z` saved nothing and made it up to 70% slower.
- Take only the dependency features used (`default-features = false`).
- Do not add link flags to drop unused code or symbols: the shim build passes
  them for every clutch. Cargo's `strip` does nothing for a static library.
- Measure the staged dynamic library, not the `.a`, which is far larger and is
  not shipped. An unexpectedly large one is usually a table or an export:
  `size -m` and `nm -gU` show which on macOS.

The manifest names the crate, and `[native.libraries]` the library to make:

```toml
[native.rust]
crate = "native/codec-rs"
```

[Staging](#staging-a-clutch) builds the crate with its own lockfile, links the
static library, and adds the system libraries Rust's standard library needs,
so `native.link_args` names none of this. A clutch has one such crate. Commit
`Cargo.lock`, which `cargo deny` reads for security advisories.

A new crate in this repository is also added to:

- `.github/dependabot.yml`. `make deny` and CI find it from the manifest, and
  fail if Dependabot does not.
- The Windows clutch lists in `.github/workflows/release.yml`.
- A `make` target that CI runs, for its `cargo test` if it has tests.

[Native clutch libraries are linked to be small](../decisions/2026-12-25-small-native-libraries.md)
says why.

Optionally, a clutch declares its test files, which a test runner finds
through the manifest rather than by listing directories:

```toml
[tests]
files = ["tests/string.slug", "tests/math.slug"]
```

Each path is relative to the clutch root, must stay within it, and must name a
`.slug` file. A test file's module identity is the clutch's name, with `-` as `_`, followed by
the file's path without `.slug`, with `/` written as `.`: `tests/string.slug`
in `slug-core.clutch` is
`slug_core.tests.string`. It must be a valid module name and must not match a
module the repository provides. Test modules see their clutch's unexported
declarations through `describe`, so an indexed clutch's test modules resolve
only when the user running slug grants `describe.unexported` with
`--allow-unexported`; otherwise importing one reports that. A missing test
file is reported when its module is imported, so it never stops other
programs from loading the repository.

Version 0 does not define signatures, remote fetching, lock files, a package
registry, dependency solving, or a `.cslug` entry.

### Documentation

What the users of a clutch need to read is in its `docs/` folder, with
`README.md` as the entry page, whose first paragraph says what the clutch is
for. Packing includes the folder, leaving out files whose names start with
`.`. There is no manifest entry. A [project](#packing-a-project), whose
`docs/` also holds its own notes, keeps these pages in `docs/clutch/`; its
archive has them in `docs/`, as any clutch's does.

A link between two pages of the folder is relative, and a link to anything
outside it is a full URL, so the folder still reads correctly when copied
elsewhere.

### Assets

A clutch ships other files, such as scripts, images, or fonts, in an
`assets` folder at its root. There is no manifest entry: every file in the
folder is an asset, named by its path there written with `/`, such as
`htmx.js` or `images/logo.png`. A module whose source file is inside the
clutch embeds one with `asset("htmx.js")`, which the compiler reads through
the host's module resolver (`ModuleResolver::asset`) and stores as a bytes
constant; see [Assets](../language/language-specification.md#assets). Only
the files a program names are read, so a packaging tool learns which assets a
program uses by compiling it.

The desktop resolver reads an asset from the `assets` folder of the indexed
clutch, installed or project, whose directory holds the module's source.
Otherwise it reads from the `assets` folder of the
[project](../language/configuration.md#project-root) whose root holds the
module's source, under the same rules. A project laid out this way becomes a
clutch by copying: `src/`, `assets/`, and `tests/` keep their paths, and
`clutch.toml` lists each module and test file. Each name segment must match
a directory entry exactly, case included; the file must be a regular file of at
most 16 MiB that stays inside the folder once links resolve. A static or nil
host provides no assets. `slug.net.http`'s `mediaType(name)` gives an asset's
media type from its extension when it is served.

### Archives

A clutch archive is a zip file holding a clutch's files at its root:
`clutch.toml` and the folders beside it, not a folder that holds them.
Wherever a clutch directory is accepted, an archive is too, and its modules,
test files, and assets follow the same rules. Its manifest must have `name`
and `version`, and its file name must be `<name>-<version>.clutch`, such as
`slug-games-crawl-0.1.0.clutch`, or `<name>.clutch`, such as
`slug-games-crawl.clutch`. Any other name is an error that gives the expected
ones, so a file name never claims a version its clutch is not. The name `<name>-<version>-<platform>.clutch` is reserved for
native archives built for one platform. An archive with a `[native]` table,
or such a name, is an error: native clutch archives are not supported yet.

The loader reads an archive once, when it indexes it, and checks it before
using any of it:

- Member names are relative and `/`-separated, with no empty, `.`, or `..`
  segment, and contain no `\`, `:`, or control characters.
- No two member names, or directories they imply, are equal ignoring case,
  and no name is both a file and a directory.
- Members are regular files or directories, stored or deflated, and not
  encrypted. Links, other compression methods, zip64, and archives that span
  disks are errors.
- A member holds at most 16 MiB, and an archive at most 10,000 members and
  256 MiB in all. A member's name is at most 512 bytes and 64 parts, and
  all names and the directories they imply at most 16 MiB. A member that decompresses to another size than it states,
  or fails its checksum, is an error when it is read.
- Before the first member there may be nothing, or one line that starts with
  `#!`.

A module in an archive is named `<archive>!/<member>`, such as
`/opt/slug/clutch/demo-1.0.0.clutch!/modules/demo.slug`, in diagnostics and
stack traces. It imports by identity only: the importer's directory and the
project root are not searched for it, only the library root and clutches.

## Running a clutch

```text
slug path/to/app.clutch[:program] [arguments...]
```

runs a program of a clutch directory or archive: the one named, or the
default one (see [programs](#local-clutch-identity)). A clutch with no
programs, an unknown program, or several programs and no default is a usage
error that lists the programs. The program's module is the entry program: it
runs under the [entrypoint rule](../decisions/2026-08-30-main-argument-entrypoints.md),
receives the arguments, and scopes undotted options.

The clutch is layered over the installed repository, in place of an
installed clutch of the same `name`, which is set aside whole for the run.
A module that an installed clutch of another name provides is still a
startup error, as for a project. No project clutches are read, and
imports find only the library root and clutches, not the working directory.
Configuration comes from the library's `slug.toml`, the clutch's own, the
working directory's project (or, outside one, the working directory), the
environment, and the arguments; see
[configuration](../language/configuration.md#sources-and-precedence).

A project runs its programs the same way from source, with
`slug path/to/project[:program]`, under its own layout and project clutches
(see [project root](../language/configuration.md#project-root)).

A program's module should not declare `foreign` functions: run as the entry
program, its native library is not activated, and calling one reports that
the foreign function is not registered. Such code belongs in a module the
program imports.

### Running a clutch from an address

```text
slug run https://host/app.clutch[:program][#sha256=<hash>] [arguments...]
```

fetches the archive with `curl`, as a [dependency](#dependencies) is fetched,
keeps it in the store, and runs it. Only `slug run` does this: `slug` with an
address is a usage error. The address ends in `.clutch`, before any
`:program`, so one with a query string is not accepted.

Each run says on standard error which address and hash it is running. Give
that hash to run exactly those bytes:

- With `#sha256=`, a stored archive of that hash runs without fetching, and a
  fetched one that differs is discarded.
- Without it, the address is fetched every time, a redirect to plain `http:`
  fails, and `SLUG_OFFLINE` fails the run.
- A plain `http:` address needs the hash.

The name and version of a fetched archive come from its manifest, so an
address may name it without a version. A release that attaches
`<name>.clutch` has an address that stays the same from one release to the
next, such as GitHub's
`https://github.com/<owner>/<repo>/releases/latest/download/<name>.clutch`.
Without `#sha256=` it runs the newest release each time; to keep to one
release, use its own address and its hash.

The clutch's dependencies are pinned by hash either way. It runs as a local
archive does, so the working directory's configuration applies to it.
[The decision](../decisions/2026-12-13-run-runs-every-target.md) has the
reasons.

## Packing a clutch

```text
slug pack path/to/app.clutch [output-directory]
```

writes the clutch directory as an archive, `<name>-<version>.clutch`, in the
output directory or the working directory, and prints its path. An output
directory that does not exist is created. The archive
holds `clutch.toml`, each `[modules]` source and `[tests]` file, the root
`slug.toml` if there is one, every file in `assets/`, and the
[documentation](#documentation) in `docs/`; nothing else.
Members are deflated, in name order, with fixed timestamps and permissions,
so the same files always pack to the same bytes. A clutch with programs gets
a `#!/usr/bin/env slug` first line and, on Unix, is made executable, so
`./app-1.0.0.clutch` runs its default program where `slug` is on the path.

Packing refuses a clutch without `name` or `version`, or one embedding a
library that is not built. It then loads the archive it wrote, as running it would, and compiles
each module with its static imports from it, so a module that imports a
file beside it by a relative name fails here rather than where the archive
is used. The installed clutches are left out of that check: an archive imports
only what it holds, what its `[dependencies]` provide, and the library, so it
means the same wherever it is used. On any failure no archive is left.

### Packing a project

`slug pack path/to/project` packs a
[project](../language/configuration.md#project-root), a directory with a
`project.toml`, whose name does not end in `.clutch`. Its `project.toml`
must give the `name` and `version` the archive is named by:

```toml
name = "ssg"
version = "0.1.0"
```

The archive's `clutch.toml` is the project's `project.toml` with
`[modules]` added: every `.slug` file under `src/` is a module, named as an
import names it (`src/ssg/cli.slug` is `ssg.cli`), and other files there
are left out. A project's tests are programs that may import by relative
name, so `tests/` is not packed. A [native project](#native-code-in-a-project)'s
headers, sources, and libraries are, and every library it lists must be built.
`clutch/` is not packed: an archive holds the
project alone, and takes its dependencies from their pins. The project's
`slug.toml` and `assets/` go in as a clutch's do, and its `docs/clutch/` goes
in as the archive's `docs/`; the rest of its `docs/` stays out. When
`project.toml` lists no programs and `src/main.slug` exists, its one program is `main`, named
after the project, so `./ssg-0.1.0.clutch build` runs what `slug . build`
does in the project.

## Dependencies

A project or clutch pins the clutches it uses in `[dependencies]`, by the
hash of the archive. See the [decision](../decisions/2026-12-10-hash-pinned-dependencies.md)
for the rules.

```toml
[dependencies.markdown]
url = "/path/to/markdown-2.0.0.clutch"
sha256 = "…64 lowercase hex digits…"
```

The `sha256` is the dependency's identity; the `url` says where to get it:
an `http:` or `https:` address, fetched by running `curl` (so the platform's
certificates and proxy settings apply; `SLUG_CURL` names another), or a
`file:` URL or path. A path may hold spaces, and it must name a regular file;
a `file:` URL takes an absolute one. A relative path starts at the directory
of the manifest that pins it: the project root, a clutch directory being run,
or a `--fork`. `slug pack` refuses one, since an archive is used from
anywhere. A
download that fails its hash is discarded, one over 256 MiB is refused, and
one that stalls, under 1 KiB a second for 30 seconds, is given up. A run
fetches what the store lacks, checks the hash, and follows each archive's own
`[dependencies]`. The store is `repo/sha256/` under `SLUG_ROOT`, by default
`~/.slug`. With `SLUG_OFFLINE` set, a run fetches nothing and fails on an
archive the store lacks. A project imports modules of its direct
dependencies only, and a dependency those of the dependencies it declares.
A clutch the project pins is used wherever the closure pins one of that name,
whatever hash is pinned there (`deps tree` lists those); two archives
otherwise providing one module are an error. A dependency also takes the
place of an installed clutch of its name.

```text
slug add name|archive [label] pin a clutch in project.toml
slug add name|archive...      pin several, under their own names
slug remove label             drop a dependency
slug deps tree                the closure, with each clutch's modules
slug deps fetch               fill the store for offline runs
slug repo install archive     store an archive without pinning it
slug repo list                the stored archives
slug repo find name           those whose name contains `name`
slug repo purge --all|hash... remove archives and their cached libraries
```

### Local clutches

An entry with no keys declares the clutch directory `clutch/<name>.clutch` by
its name ([decision](../decisions/2026-12-13-local-clutches-are-declared.md)):

```toml
[dependencies.orble-webauthn]
```

The project's folder is searched first, then the installation's, which is how a
project in a source checkout declares the standard clutches. The directory is
used in place, takes part in the closure with its own `[dependencies]` and the
same import rules as a pin, and `--fork` replaces it. A declaration of a name
decides that name for every clutch in the closure. It has no hash, so `slug
pack` refuses whatever declares one, and no archive may.

### Starting a project

`slug init [directory]` makes a project: `project.toml` pinning `slug-core`
from the catalogue, or in a checkout declaring it by name, `slug.toml`, a program and its test, a `README.md`,
`.gitignore`, and the installation's `AGENTS.md` and `slug-lang/`. It keeps
files already there, and adds no sources to a project that has `src/`.
`slug init --sync` replaces `slug-lang/` and nothing else.

## The catalogue

A release ships `catalogue.toml`, which pins the clutches recommended for it
and lists the modules of each. One it lists is released elsewhere: `ssg`, the
site generator [`slug docs`](cli.md#documentation) runs.

```sh
slug add slug-net-http     # pin it in project.toml
```

A script outside any project needs no pins: importing a module that is not
installed fetches the catalogue's clutch for it into the store, and says so.
The fetch happens as the script loads: an import of a computed name fetches
nothing, and fails naming the clutch when the store does not hold it.
`SLUG_OFFLINE` forbids the fetch. A project is never given what it did not
declare; the error names the `slug add` to run.

## Working on a dependency

`--fork name=path`, before the command or program, replaces the dependency
whose clutch is named `name`, wherever it appears in the closure, with the
clutch directory or project at `path`, packed afresh for that run:

```text
slug --fork markdown=../markdown .
slug --fork markdown=../markdown deps tree
```

The original is still fetched and checked, since the match is by the name
inside it. A fork is not hash-verified, so a run prints one line saying it
uses one. The importing rules are unchanged: a fork of a transitive
dependency is used by the clutch that depends on it, and the project still
cannot import it. A name that matches nothing in the closure, a path that
holds a different clutch, a lone program, and `slug pack` are errors. A
native clutch can be forked once its library for this platform is built; the
libraries of other platforms need not be.

`--fork` runs no compiler and no script. `--fork-native name=path` forks in the
same way, but first does what [`slug stage`](cli.md) does, running the
directory's build script and compiler, when its library for this platform is
missing or older than something it is built from: its manifest, the headers
and sources it lists, or a file under `native/` or its Rust crate. A file that
was only deleted is not noticed, nor a change of compiler; `slug stage` builds
regardless. A build script must write only into `native/<platform>/`, the
folder of the library: what it writes elsewhere under `native/` looks like a
changed source, and builds again every time. With `--watch`, a change to any of those files builds and restarts
the program, and a build that fails leaves the old program running:

```text
slug --watch --fork-native arcade=../arcade .
```

### Native dependencies

`[native.libraries]` gives each platform (`macos-aarch64`, `macos-x86_64`,
`linux-aarch64`, `linux-x86_64`, `windows-x86_64`) either a path, for a library the archive
embeds, or the clutch that holds it:

```toml
[native.libraries.linux-x86_64]
url = "https://example.org/sqlite-native-1.3.0-linux-x86_64.clutch"
sha256 = "…"
```

A linked clutch may hold nothing but `name`, `version`, and
`[native.libraries]`; it must embed the library for the platform it is linked
under. Only this platform's is fetched (`deps fetch --all-platforms` fetches
all), and the library is written once to `cache/sha256/` under `SLUG_ROOT`.
`slug pack` puts the manifest's headers, sources, and embedded libraries in
the archive; a clutch of one platform's library alone is named
`<name>-<version>-<platform>.clutch`. To publish linked libraries, pack and
upload the library clutches first, then write their addresses and hashes into
the parent. Native code runs with your full authority once loaded, and on
macOS arm64 the publisher must sign it, ad hoc at least.

`add` stores the archive, writes the entry to `project.toml` with the
comments around it kept, and checks that the closure resolves first. The
label defaults to the clutch's name.

### The module `main`

`main` is private to its clutch. A clutch may list a module named `main`,
and its programs may run it, but no repository manifest, and no
`ClutchRepository::new`, may index it: each clutch's `main` is its own, and is
the entry when that clutch runs.
The entry program and the clutch's own modules can import it; a module of
another clutch cannot. So a clutch's `main` never meets another, and every
app can keep its entry in `src/main.slug`. A library with a program is a
dependency like any other: its `main` is neither the project's nor another
library's.

## `clutch/` folders and resolution

A project's `clutch/` folder, at its
[project root](../language/configuration.md#project-root), and the
installation's, `$SLUG_HOME/clutch/`, hold published clutches as archives, a
cache: one that is not in the store is taken from here by its hash, whatever
its file name, before anything is fetched
([decision](../decisions/2026-12-13-clutch-folders-hold-archives.md)). A
release ships `slug-core` this way. A directory named `<name>.clutch` there is
a clutch's source.

Nothing in these folders is a project's to import without a
[declaration](#local-clutches)
([decision](../decisions/2026-12-13-local-clutches-are-declared.md)). A script
outside any project has nowhere to declare anything: it imports through the
[catalogue](#the-catalogue), or, in a source checkout, which has none, from
every clutch directory in `$SLUG_HOME/clutch/`. Two that provide one module
are a startup error naming both. A clutch that is run also sees those
directories, beside its own `[dependencies]`.

Rust hosts may instead build a repository themselves and combine them with
`ClutchRepository::layer`.

The loader resolves imports in this order:

1. the existing importer-relative, project-root, and library-root source
   providers, preserving current behavior;
2. a clutch-repository provider for the requested identity.

A clutch directory's manifest names the modules it provides; an invalid
manifest, or an absent source file, is a checked module-load error. The loader caches by module
identity and the selected provider, so a cyclic import still observes the
existing shared module-instance rules.

Version 0 loads only source modules. The adopted version-2
[compiled-module contract](compiled-modules.md) defines the future artifact
role; implementation remains separate work. Whole-program `.cslug` artifacts
do not participate in Clutch resolution or grant a fallback capability.

## Native plugins and lifecycle

A clutch plugin may provide only module-qualified registrations consumed by
the clutch's source `foreign` declarations. It cannot create ambient globals,
bind arbitrary C symbols, or alter Slug semantics. Foreign signature and
nominal-resource validation remain the native-ABI boundary.

For a clutch with a host plugin or native library, loading is transactional:

1. validate the selected clutch manifest and paths;
2. initialize the plugin once, or load the selected native library and
   validate its shim table, under a clutch-owned registration scope;
3. load requested source modules and validate each module's `foreign`
   declarations against that scope; and
4. publish the module and registrations only after all preceding steps pass.

On failure, the loader removes every registration from that scope and invokes
the plugin's cleanup hook. No partially initialized plugin may satisfy a later
import.

After a successful load, a plugin remains active for the VM lifetime. Resource
handles retain the owning module and resource-type identities already required
by the native ABI. VM shutdown is deterministic and ordered: it stops new VM
work, closes and destroys tracked resources into safe tombstones, destroys
native module state, removes registrations, runs each one-shot plugin cleanup,
and releases the final dynamic-library lease (`dlclose` or `FreeLibrary`).

Live unloading remains out of scope. The host must quiesce VMs sharing a loader
before shutdown. Native functions and resources retained by Rust values share
the plugin lifetime state; after shutdown they fail with
`native.plugin_inactive` and never call an unloaded pointer. Cleanup failures
are recorded by the desktop host; one failure does not prevent other plugins
from being finalized.

## Required diagnostics and proof

Implementations must report checked module or native diagnostics, never host
panics, for: an unknown module, invalid manifest, an absent or unsupported
plugin or platform library, failed initialization, foreign mismatch, and
duplicate provider.
The first implementation must prove:

- a source-only clutch imports as an ordinary module;
- a native-backed clutch may serve a pure-Slug module and a module with
  declared foreign functions from the same clutch-owned plugin;
- cached and cyclic imports preserve existing module isolation and live
  bindings;
- failed initialization and foreign validation leave no registrations behind;
- shutdown deterministically finalizes plugin state and releases its library
  lease after its resources are destroyed.

## Relationship to other contracts

This document began as a narrowing of the exploratory material in
[`../planning/completed/experimental-slug-clutches.md`](../planning/completed/experimental-slug-clutches.md).
It preserves the source module rules in
[`../language/language-specification.md`](../language/language-specification.md),
the native boundary in [`native-abi.md`](native-abi.md), and the future
compiled-artifact boundary in [`compiled-artifacts.md`](compiled-artifacts.md).
