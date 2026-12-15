# A clutch archive may be named without its version

## Status

Accepted (2026-12-14). Amends
[clutch archives](2026-12-08-clutch-archives-and-programs.md).

## Context

An archive's file name had to be `<name>-<version>.clutch`, so the address of
a release's archive changed with every release, and instructions that give
one went stale. GitHub serves a release's assets at
`releases/latest/download/<file>`, which needs a file name that does not
change.

`slug run <address>` already ran such a file: a fetched archive is stored by
its hash and named by its manifest. The same file, downloaded by hand, was
refused.

## Decision

A local archive's file may be named `<name>.clutch` as well as
`<name>-<version>.clutch`. A name that gives a version must still give the
manifest's. A platform suffix still needs a version.

## Consequences

- A release can attach `<name>.clutch` and be run from one address. Without
  `#sha256=` that fetches, and runs what is newest, every time.
- The rule that a file name never says something false about its clutch
  stays. A name without a version no longer says which version it holds.
- `slug pack` still writes `<name>-<version>.clutch`; a release renames it.
- Slug 0.9.0 and earlier refuse a local `<name>.clutch`, though they run one
  from an address.
