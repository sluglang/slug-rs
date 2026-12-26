# Project manifest

## Status

Accepted (2026-12-08). Supersedes the marker in
[project root marker](2026-11-15-project-root-marker.md); its search rules
stand. Builds on [clutch archives and programs](2026-12-08-clutch-archives-and-programs.md).

## Context

`slug.toml` does two jobs: its presence marks a project root, and its
contents are configuration. A `slug.toml` written only to configure a
program silently makes a project, changing where imports, assets, and
project clutches come from; a stray one in a home directory captures every
program below it. Clutches may now ship a `slug.toml` of defaults, so the
two jobs meet inside clutch directories too.

Packing a project into a clutch archive needs the project's name, version,
and programs. They are not configuration, so they do not belong in
`slug.toml`, whose every key is a `cfg` value. They were first put in a root
`clutch.toml` without `[modules]`, but that file name already means a
clutch, which a project is not until it is packed, and a project's
`clutch/` folder holds real clutches beside it.

Most toolchains mark a project with its manifest: `Cargo.toml`,
`package.json`, `go.mod`.

## Decision

### `project.toml` marks a project

A project root is the nearest of the entry's directory and its ancestors
that holds `project.toml`, under the search rules of the
[project root marker](2026-11-15-project-root-marker.md). `slug.toml` no
longer marks anything; it is configuration only. Outside a project it is
read from the program's directory, as before. There is no transition: a
directory with `slug.toml` and no `project.toml` is not a project.

### Its keys

`project.toml` may be empty. It takes a subset of a clutch manifest's keys:

```toml
name = "ssg"              # a module-name segment
version = "0.1.0"         # MAJOR.MINOR.PATCH
requires-slug = "0.6.0"
default-program = "ssg"

[programs]
ssg = "main"
```

- *`[native]` is now accepted: see
  [a project can hold native code](2026-12-26-project-native-code.md).*
  `[modules]`, `[tests]`, and `[native]` are refused: a project's modules
  are the `.slug` files under `src/`, its tests are programs in `tests/`,
  and its native code is in project clutches under `clutch/`. Other keys
  are refused as a clutch manifest refuses them.
- A program names a module, which in a project is a file under `src/`:
  `ssg.tools.seed` is `src/ssg/tools/seed.slug`.
- When `[programs]` is absent and `src/main.slug` exists, the project's one
  program is `main`, named after the project, or `main` when it has no
  name.
- `requires-slug` is checked whenever a program in the project runs from
  source, not only when it is packed or run as a project.

### Running a project

`slug path/to/project[:program] [arguments...]` runs a program of the
project whose root is that directory, which must hold `project.toml`. The
program is chosen as for a clutch: the one named, the `default-program`, or
the only one. It runs as `slug src/<path>.slug` would, under the project
layout, with its `slug.toml` and project clutches, except that its entry
module is the program's module identity, as in a packed archive, so its
undotted options are `[<module>]` keys in both.

A directory whose name ends in `.clutch` is still a clutch. Any other
directory is a project or an error.

### Packing a project

`slug pack path/to/project` reads `project.toml` in place of the root
`clutch.toml` of the [packing
rules](2026-12-08-clutch-archives-and-programs.md#packing-a-project), which
otherwise stand; `name` and `version` are required to pack. The archive's
`clutch.toml` is `project.toml` with `[modules]` added, and with the default
program when it gave none.

## Consequences

- One file per job: `project.toml` says what the project is, `slug.toml`
  how it is configured. A program with a `slug.toml` beside it, such as an
  eval case, stays a lone program.
- The same program runs the same way from source, `slug .`, and packed,
  `./ssg-0.1.0.clutch`, with the same entry module and options.
- A project with neither `project.toml` nor a configured root, but with a
  `slug.toml`, changes root on upgrade: its `src/` stops being the module
  root, and imports by name fail. The not-found diagnostic names
  `project.toml`.

## Migration

Every project adds a `project.toml`, empty or with its identity; its
`slug.toml` stays as configuration. In this repository that is the example
projects under `agent-docs/slug-lang/examples/`; outside it, Orble and ssg.
