# Native clutch libraries are linked to be small

## Status

Accepted (2026-12-25).

## Context

A clutch's dynamic library is shipped in its archive. One linking a Rust
static library exported the whole standard library, which kept all of it: the
loader looks up one symbol, `slug_shim_get_table`.

## Decision

The shim build links every clutch library to drop what nothing reaches and
local symbol names: on macOS exporting only that symbol, on Linux hiding what
static libraries bring. Windows exports only what is marked, and its linker
drops the rest by default.

The C is compiled with `-O2`. It had no `-O` flag, so nothing in it was
optimised; size barely moves, and `slug-crypto`'s verification and hashing are
4 to 25 times faster.

Per library, size is traded for speed only where measured to cost little:

- A Rust static library is built with `lto` and one codegen unit, and
  `panic = "abort"` unless it catches panics. `opt-level` stays 3: `s` and `z`
  saved nothing on the zip codec and made it up to 70% slower.
- libsecp256k1, through the `secp256k1` crate, is built with `lowmemory`
  (verification window 4). On macOS the crate's other choice, window 15, made
  `slug-crypto` 1,624,312 bytes rather than 484,984, for verifications of 22
  rather than 26 microseconds.

## Consequences

On macOS, in bytes: `slug-archive-zip` 1,467,864 to 334,872, `slug-crypto`
2,717,960 to 584,408, `slug-arcade` 1,279,224 to 429,912. A native backtrace
names fewer functions.

## Migration

None.
