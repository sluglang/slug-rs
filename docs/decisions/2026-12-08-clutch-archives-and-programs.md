# Clutch archives and programs

## Status

Accepted (2026-12-08). Implementation: [clutch archives](../planning/completed/clutch-archives.md).
Amended by
[A clutch archive may be named without its version](2026-12-14-unversioned-archive-names.md):
a file may also be named `<name>.clutch`.

## Context

A clutch is an exploded directory: `clutch.toml`, `modules/`, `tests/`,
`assets/`, and optionally `native/`. Repository manifests index those
directories, in a home layer and a project layer
([layered clutch repositories](2026-11-15-layered-clutch-repositories.md)).
The [repository manifest](2026-09-07-clutch-repository-manifest.md) and the
[native library layout](2026-09-07-exploded-clutch-native-library-layout-superseded.md)
decisions both left an archive format for later.

A clutch has no identity of its own. Its name is its directory name, which
also forms its test modules' names, and it has no version.

Nothing in a clutch says how to run it. Crawl ships `play.slug` beside its
modules, and a user runs it by path from a checkout. Sharing Crawl means
sharing a directory tree and telling people which file to run. A `.cslug`
artifact is a single file, but it has no source, does not carry its clutch's
assets as files, and its format changes with the VM.

## Decision

### Clutch identity

`clutch.toml` gains three top-level keys:

```toml
name = "slug.games.crawl"
version = "0.1.0"
requires-slug = "0.6"
```

- `name` has the syntax of a module name. In a directory clutch it is
  optional. When it is absent, the name is the directory name without
  `.clutch`. When it is present, it must equal that name. A clutch's test
  modules are named from `name`, as they were from the directory.
- `version` is `MAJOR.MINOR.PATCH`: decimal numbers without leading zeros
  and without pre-release or build suffixes. It is optional in a directory
  clutch.
- `requires-slug` is the lowest Slug version the clutch runs on, written as
  `MAJOR.MINOR` or `MAJOR.MINOR.PATCH`. A running Slug older than that
  reports a load error naming the clutch and both versions. It is optional.

Below 1.0, a minor version bump may break compatibility, as semantic
versioning allows. `requires-slug` is a minimum only. A clutch that breaks
on a later Slug fails as it would without the key.

The standard clutches in this repository carry the workspace version.

### Archives

A **clutch archive** is a zip file with the extension `.clutch` and the
members of an exploded clutch at its root: `clutch.toml`, not
`<dir>/clutch.toml`. Anywhere a clutch directory is accepted, an archive is
accepted too. A repository manifest entry names a `.clutch` path, which may
be a directory or a file. Modules, test files, assets, and `slug.toml` are
read from the archive with the same rules as from a directory.

An archive's file name is `<name>-<version>.clutch`, built from its
manifest, such as `slug.games.crawl-0.1.0.clutch`. The loader rejects an
archive whose file name does not match its manifest's `name` and `version`,
both of which an archive must have. Module names contain no `-`, so the
first `-` ends the name.

The form `<name>-<version>-<platform>.clutch` is reserved for a native
clutch built for one platform, whose `<platform>` is a
`[native.libraries]` key such as `macos-aarch64`. Until native archives are
decided, an archive with a `[native]` table or a platform suffix is a load
error saying that native clutch archives are not supported yet.

An archive may begin with one line starting `#!`, which zip readers skip.

The loader reads an archive once, when it indexes it, and checks it before
using any member:

- Member names are relative and `/`-separated. A name that is absolute,
  contains `\`, `..`, an empty segment, or a drive prefix is rejected.
- Two members whose names are equal ignoring case are rejected.
- Members are regular files or directories. A symbolic link, an encrypted
  member, or a compression method other than stored or deflate is rejected.
- A member may be at most 16 MiB uncompressed, the asset limit. An archive
  may have at most 10,000 members and 256 MiB uncompressed in all. The
  stated uncompressed sizes are enforced while decompressing.

A module inside an archive is shown in diagnostics and stack traces as
`<archive path>!/<member>`, such as `crawl/slug.games.crawl-0.1.0.clutch!/modules/game.slug`.
Importer-relative and project-root source lookup do not apply to a module
inside an archive. Such a module imports by identity, through the library
root and clutch providers.

### Programs

A clutch names the modules it can run:

```toml
default-program = "play"

[programs]
play = "slug.games.crawl.play"
seed = "slug.games.crawl.tools.seed"
```

- A program name starts with a letter and holds letters, digits, `-`,
  and `_`.
- Each value is a module identity that this clutch's `[modules]` lists. The
  module is an ordinary module that other modules can import.
- Running a program evaluates its module as the entry program and calls its
  `main` under the existing [entrypoint rule](2026-08-30-main-argument-entrypoints.md).
  A module without an eligible `main` is the same error as for a `.slug`
  entry.
- `default-program` names a program in the table. A clutch with exactly one
  program needs no `default-program`. A clutch with several programs and no
  `default-program` has no default.

### Running a clutch

```text
slug path/to/crawl.clutch[:program] [arguments...]
```

The path may be an archive or a clutch directory. Without `:program`, the
default program runs. A clutch with no default reports a usage error that
lists its programs. A clutch with no programs reports a usage error saying
so.

- **Layers.** The run indexes the home repository, then the clutch as a
  layer of its own. An installed clutch with the same `name` is set aside
  for the run, whole: all its modules and test modules, so the two are
  never mixed. Otherwise the one-provider-per-identity rule applies, so a
  clutch cannot take over a module of an installed clutch of another name.
  No project clutch layer is read.
- **Configuration.** The configuration sources are, from lowest to highest
  precedence: library TOML, the clutch's root `slug.toml`, the `slug.toml`
  of the project found by the marker search from the working directory,
  the environment, and program arguments. The working-directory project
  supplies configuration only, and none of its clutches or source modules.
- **Dependencies** are whatever the home repository provides. An archive
  declares no dependencies beyond `requires-slug`.

### Packing

```text
slug pack path/to/dir.clutch [output-directory]
```

`slug pack` writes `<output-directory>/<name>-<version>.clutch`, using the
working directory when no output directory is given. Packing:

- requires `name` and `version`, and rejects a clutch with `[native]`;
- writes `clutch.toml`, each `[modules]` source, each `[tests]` file, the
  `slug.toml` at the root if there is one, and the whole `assets/` folder.
  No other files are written;
- writes members in sorted order with fixed timestamps and permissions, so
  the same input gives the same bytes;
- for a clutch with programs, writes a `#!/usr/bin/env slug` first line and,
  on Unix, makes the file executable;
- checks the archive it wrote by loading it under the rules above and
  compiling each of its modules, with their static imports, from it; on
  failure, it deletes the archive.

### Packing a project

A directory whose name does not end in `.clutch` is packed as a
[project](../language/configuration.md#project-root). Its identity and
programs come from its `project.toml`
([project manifest](2026-12-08-project-manifest.md), which replaced the
root `clutch.toml` first chosen here): a clutch's `name`, `version`,
`requires-slug`, `[programs]`, and `default-program`, but no `[modules]`,
`[tests]`, or `[native]`. Packing writes a clutch whose `[modules]` lists every `.slug`
file under `src/`, named by its path there, as an import names it
(`src/ssg/cli.slug` is `ssg.cli`), and whose sources keep their `src/`
paths. The project's `slug.toml` and `assets/` folder go in as a clutch's
do. Its `tests/` stay out: project tests are programs that may import by
relative name, which no archive allows.

When the project's `project.toml` lists no programs and `src/main.slug`
exists, its one program is `main`, named after the clutch:
`[programs] <name> = "main"`.

A project with a `clutch/manifest.toml` is refused: its own clutches would
need to ship beside it, which waits for bundles.

### The module `main`

`main` is private to its clutch. A clutch may list a module named `main`,
and a program may run it, but no repository manifest may index it: indexing
`main` is an error, and only a clutch being run provides one. Only the
clutch's own modules, and the entry program, can import it. Since no other
clutch can provide a `main`, a clutch's own always wins, and every app can
use `src/main.slug` as its entry without colliding with another.

## Consequences

- A runnable clutch is one file. `./slug.games.crawl-0.1.0.clutch --port=8080`
  runs Crawl on any machine with a recent enough Slug, and an installed
  repository can index archives beside directories.
- Running a clutch is the whole-clutch override the
  [layered repositories](2026-11-15-layered-clutch-repositories.md)
  decision left open, and only for a run: a newer archive of an installed
  clutch, such as Crawl, which every installation ships, runs in its place.
  Added during implementation, when the strict rule turned out to stop a
  packed Crawl running anywhere. Project layers keep the strict rule.
- The archive's file name tells a user what it is and which version it is.
  A renamed archive fails to load instead of naming the wrong thing.
- Relative imports inside an archive do not work. A clutch that depends on
  them fails `slug pack`'s check, not at a user's site.
- Running a clutch from its development directory, such as
  `slug clutch/slug.games.crawl.clutch`, uses the same path as the archive.
- `.cslug` artifacts, firmware images, and the VM are unchanged.
- A project in the standard layout packs as it is, once its `project.toml`
  names it and gives its version. Its `src/main.slug`
  becomes the program, and `main` becomes the de facto entry module of
  apps.
- Left for later decisions: native archives and where their libraries are
  extracted; self-contained bundles of several clutches; dependency
  declarations and version ranges; pre-release versions; signatures; an
  install command; a precompiled cache inside an archive.

## Migration

None required. Directory clutches without the new keys behave as before.
Crawl moves `play.slug` to `modules/play.slug` as `slug.games.crawl.play`,
gains `name`, `version`, and `[programs]`, and is run as
`slug clutch/slug.games.crawl.clutch`. The standard clutches gain `name`
and `version`.
