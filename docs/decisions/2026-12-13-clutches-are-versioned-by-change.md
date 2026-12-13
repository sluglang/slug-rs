# A clutch is versioned by change, not by release

## Status

Accepted (2026-12-13).

## Context

Every standard clutch carried Slug's version, and every release packed all of
them again. Native libraries are rebuilt each time and do not come out byte
for byte the same, so a clutch nobody had touched got a new version, a new
hash and a new address, and a project had a new pin to take for nothing.

## Decision

A clutch's `version` is the release it last changed in. It is raised by hand
in the release commit, and `publish-clutches.py --check` lists what needs it:
a clutch whose committed files differ from the previous release, or one that
imports a clutch being raised. A tag build fails when one was missed.

A clutch that is not raised is not packed. The release downloads the previous
catalogue's archive, checks its hash, and lists it at the same address. The new release holds a copy too, so that
it has every clutch its catalogue names.

Importers are raised too, so that the pins inside one catalogue's archives
agree with the catalogue, and two of them never disagree about a dependency.

## Consequences

- A pin of an unchanged clutch stays the current one across releases.
- An old native library must still load in a newer `slug`. The release smoke
  test calls into each, and a clutch that fails it is raised.
- What builds a library from outside its directory is not noticed by the
  check.
- A release needs the previous one to be published.
