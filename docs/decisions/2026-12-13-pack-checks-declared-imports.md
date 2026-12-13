# Packing checks declared imports

## Status

Accepted (2026-12-13). Amends [clutch archives and
programs](2026-12-08-clutch-archives-and-programs.md): replaces its rule that
an archive relies on the installed clutches.

## Context

A release no longer ships clutches. `slug pack` checked an archive with the
installed clutches visible, so in a source checkout it accepted imports that
nothing provides where the archive is used.

## Decision

`slug pack` compiles the archive's modules with the archive, its declared
`[dependencies]`, and the library, and nothing installed.

Running a clutch directory or archive is unchanged: a checkout's installed
clutches are still visible to it.

## Consequences

- An archive that packs can be run on a release.
- A clutch that declares nothing and runs in a checkout has to declare its
  dependencies before it can be packed. Crawl now pins the released clutches
  it imports.
- Only static imports are checked. An import of a computed name is found, or
  not, when it runs.

## Migration

Add each missing clutch to `[dependencies]`: `slug add` in a project, or by
hand in a `clutch.toml`.
