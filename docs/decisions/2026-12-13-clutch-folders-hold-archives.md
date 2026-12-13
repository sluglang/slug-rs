# `clutch/` folders hold archives

## Status

Accepted (2026-12-13). Amends [the project's pins and the
catalogue](2026-12-12-project-pins-and-catalogue.md): replaces its rule that
`slug-core` is not pre-installed.

## Context

A release ships no clutches, so the first project, and every script, needs the
network before it can import `slug.std`. A project cannot be built offline
unless the machine's store already holds what it pins.

## Decision

An archive that is not in the store is looked for, by its hash, in the
`clutch/` folder of the project, then of the installation, and only then
fetched from its `url`. A match is copied into the store. The file's name does
not matter, and a file that does not match is ignored.

A project may commit its `clutch/` folder to build offline. A release ships
the `slug-core` archive it publishes in its own `clutch/`, so the pin, its
hash, and the catalogue entry are the same whether it was found there or
downloaded.

Every dependency is still declared by `url` and `sha256`. Nothing is
importable because an archive sits in a folder.

## Consequences

- `slug init`, and a script that imports only `slug-core`'s modules, work
  offline on a fresh release installation.
- A project that pins a `slug-core` other than the release's downloads it, as
  before.
- Source directories under `clutch/`, and `clutch/manifest.toml`, work as
  before. Changing them is a later decision.

## Migration

None.
