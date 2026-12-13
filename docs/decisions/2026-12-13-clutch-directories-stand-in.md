# Clutch directories in `clutch/` stand in by name

## Status

Accepted (2026-12-13). Follows [`clutch/` folders hold
archives](2026-12-13-clutch-folders-hold-archives.md). Amends [hash-pinned
dependencies](2026-12-10-hash-pinned-dependencies.md): replaces the
`clutch/manifest.toml` index, and the rule that a pinned dependency is used in
place of an installed clutch of its name.

## Context

`clutch/manifest.toml` listed each module of each clutch directory, repeating
what every `clutch.toml` says. A checkout has no published hashes to pin, so
its directories are the only way to import the standard clutches from source.

## Decision

Every `<name>.clutch` directory with a `clutch.toml` in the project's
`clutch/`, then the installation's, is importable. There is no index.

A directory stands in for a pinned clutch of the same name, unverified, and
the run says so. The project's comes before the installation's, and `--fork`
before both. Archives in these folders stay a cache found by hash.

A directory that stands in imports what the pinned archive declares, not what
its own manifest now says, and whoever declares the archive imports from it.

A project need not declare a directory it imports, but the run warns, because
`slug pack` refuses it. `pack` ignores directories altogether, so an archive
is checked against its pins alone, and names the ones it passed over.

## Consequences

- In a checkout, a pinned standard clutch runs from source; its native
  libraries must be staged. The pinned archive is still read first, to learn
  the clutch's name, so it must be stored, vendored, or fetchable.
- Projects without pins keep working in a checkout, with a warning.
- A broken clutch directory in a `clutch/` folder is a startup error.
- A project with a `clutch/` folder can now be packed.

## Migration

Delete `clutch/manifest.toml`. A clutch directory it listed must be named
`<name>.clutch` after its clutch. One it left out is now indexed: rename or
move it if it should not be.
