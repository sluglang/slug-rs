# `clutch/` folders need no index

## Status

Accepted (2026-12-13). Its rule that every directory is importable is
replaced by [local clutches are declared](2026-12-13-local-clutches-are-declared.md). Follows [`clutch/` folders hold
archives](2026-12-13-clutch-folders-hold-archives.md). Amends [hash-pinned
dependencies](2026-12-10-hash-pinned-dependencies.md): replaces the
`clutch/manifest.toml` index.

## Context

`clutch/manifest.toml` listed each module of each clutch directory, repeating
what every `clutch.toml` says.

## Decision

Every `<name>.clutch` directory with a `clutch.toml` in the installation's
`clutch/`, and in the project's, is importable. There is no index. Archives in
these folders stay a cache found by hash.

What takes precedence does not change: a pinned dependency is used in place of
a clutch directory of its name, two directories that provide one module are a
startup error, and `--fork` is how a pinned clutch is run from source.

## Consequences

- A broken clutch directory in a `clutch/` folder is a startup error.
- A project with a `clutch/` folder can be packed. The archive takes nothing
  from the folder, so importing a directory there fails the pack's check.

## Migration

Delete `clutch/manifest.toml`. A clutch directory it listed must be named
`<name>.clutch` after its clutch. One it left out is now indexed: rename or
move it if it should not be.
