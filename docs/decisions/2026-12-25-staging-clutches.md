# `slug stage` builds a clutch's native library

## Status

Accepted (2026-12-25).

## Context

A native clutch could be built only by a script in this repository, running
`cargo` on a checkout, so one could not live in its own repository. Native
code is moving to Rust, so that its dependencies are in lockfiles that are
checked for security advisories.

## Decision

`slug stage directory.clutch...` builds the library for the host platform. The
checkout's staging script does the same through the same function, without
building `slug`.

- It runs the clutch's `native/stage-prerequisites.sh` and builds its crate,
  so it acts only on a directory the user names. Fetching, loading, and
  packing never build.
- `[native.rust]` names a crate, built with `cargo build --release --locked`
  and linked with the system libraries Rust needs. One crate to a clutch.
- The script remains for what is not a Rust crate.
- An archive keeps the table: it is the manifest as written.
- The crates to check for advisories are those the manifests name.

## Consequences

A Slug from before this refuses a manifest or archive with `[native.rust]`, as
it does any `[native]` key it does not know. Staging needs a C compiler even
for a clutch in Rust, whose shim is C. Each platform's library is built on
that platform.

## Migration

`slug-crypto` and `slug-archive-zip` name their crates and lose their scripts
and `link_args`.
