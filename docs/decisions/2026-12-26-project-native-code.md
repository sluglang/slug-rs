# A project can hold native code

## Status

Accepted (2026-12-26). Replaces the rule in
[project layout](2026-11-15-project-layout.md) and
[project manifest](2026-12-08-project-manifest.md) that native code lives only
in a clutch under `clutch/`.

## Context

When the layout was decided a clutch with native code could not be archived.
It can now ([native clutch archives](2026-12-11-native-clutch-archives.md)),
and a project packs to a clutch. A library that is mostly native, such as
`slug.arcade` in a repository of its own, then had to be a project whose only
purpose was to hold one clutch.

## Decision

- `project.toml` takes `[native]` with the keys a clutch manifest's takes.
  `[modules]` and `[tests]` stay refused.
- Sources are at the project root, by convention under `native/`.
- A module under `src/` that `[native.functions]` names uses the library. It
  is matched by the name it was imported by, as a clutch's modules are.
- `slug stage` takes a project directory, and packing a project packs its
  headers, sources, and libraries.
- A project has at most one library. More go in clutches under `clutch/`,
  which work as before.

## Consequences

A native library is one project with one manifest. Its archive is an ordinary
native clutch, so an older `slug` can load it, while running the project from
its sources needs a `slug` that accepts `[native]` in `project.toml`.
