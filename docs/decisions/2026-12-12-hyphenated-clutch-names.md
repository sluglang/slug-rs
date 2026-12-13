# Hyphenated clutch names

## Status

Accepted (2026-12-12). Amends [clutch archives and
programs](2026-12-08-clutch-archives-and-programs.md): replaces its rules that
`name` has the syntax of a module name and that the first `-` of an archive's
file name ends the name.

## Context

A clutch's name is a TOML key in `[dependencies]` and in the catalogue. TOML
reads a `.` in a bare key as a nested table, so a dotted name has to be
quoted, and `-` was not allowed in a name. No release has published a clutch,
so the standard names can still change.

## Decision

A clutch or project name is dot-separated parts of ASCII letters, digits,
`_`, and `-`, none starting with `-`. **Module names do not change**: they
hold no `-`, and no import changes.

The standard clutches are renamed with hyphens, such as `slug-core` and
`slug-net-http`, which provide `slug.std` and `slug.net.http` as before. A
clutch is what a project pins; a module is what a program imports.

An archive's file name is matched against its manifest's `name` and
`version`. Where only the file name is at hand, the name ends at the last `-`
before the version, a platform suffix aside; a version holds no `-`.

## Consequences

- Standard dependencies are written as bare keys, `[dependencies.slug-core]`.
- A test module is named `<clutch>.<path>` with `-` written as `_`, such as
  `slug_core.tests.string`, so no module name holds a `-`.

## Migration

Rename a pinned standard clutch where it is named: `slug add` and `--fork`
take the new name. `project.toml` labels are local and may stay.
