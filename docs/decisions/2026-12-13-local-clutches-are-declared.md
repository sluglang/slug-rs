# Local clutches are declared

## Status

Accepted (2026-12-13). Amends [`clutch/` folders need no
index](2026-12-13-clutch-folders-need-no-index.md) and [hash-pinned
dependencies](2026-12-10-hash-pinned-dependencies.md): a dependency may now
have no `url` or `sha256`.

## Context

A directory in a `clutch/` folder was importable because it was there, so what
a project depended on was not all in its `project.toml`, `slug pack` could
refuse a program that ran, and `--fork` could not replace such a clutch. A
rule that directories silently stand in for pins was tried and dropped: it
gave one folder two meanings.

## Decision

A project imports only what it declares. A declaration with no keys is the
directory `clutch/<name>.clutch`, the project's or else the installation's. It
joins the closure like a pin, under the same import rules, and `--fork`
replaces it. A name declared by the project decides that name for the whole
closure. `slug pack` refuses a declaration without a hash, and an archive may
not carry one.

A script outside any project imports through the catalogue. A source checkout
has no catalogue, so there its `clutch/` directories serve as one.

A clutch that is run or tested still sees the installation's directories.

The standard clutches declare their own dependencies by name, which publishing
turns into pins.

## Consequences

- A checkout project declares `slug-core` to use `slug.std`; `slug init` and
  `slug add` write the entry.
- A project's unpublished clutch cannot be packed with it.
- A fork may declare by name, and finds the clutches beside it.
- A `clutch/` folder next to a script is no longer read.

## Migration

For each module a project imports from a `clutch/` directory, `slug add` the
clutch, or write `[dependencies.<name>]`.
