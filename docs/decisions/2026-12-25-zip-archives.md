# Zip archives are a clutch that works on files, in Slug

## Status

Accepted (2026-12-25).

## Context

A Slug program could not read or write a zip archive, including archives too
large to hold in memory. The clutch archive reader in the desktop loader is
not reachable from Slug, and its rules, such as 16 MiB a member, are clutch
policy.

## Decision

`slug.archive.zip`, in its own clutch, `slug-archive-zip`, so that `slug-core`
gains no compressor. The container is read and written in Slug, over
`slug.io.fs`'s positioned reads and writes. Native code is deflate, inflate,
and CRC-32 only: `miniz_oxide` and `crc32fast` in a static library, chosen
over vendored C because they parse input a program did not make.

- Data passes in chunks of 64 KiB, so a codec call is short and runs on the
  scheduler's thread, with no worker or queue: compressing a chunk of source
  text or machine code took 1 to 1.6 ms on an Apple laptop, reading it and
  writing the result included.
- The directory is held in memory, with a limit on its size. Data is not.
- An entry's checksum is checked at its end, so earlier chunks are handed out
  unverified.
- A writer writes beside its path and renames on `finish`, which makes
  replacing the archive being read safe.
- A header is written before its data and written over after, so no data
  descriptors are written.
- There is no extraction to a directory, and names read are not checked;
  names written are.

## Consequences

- Staging the clutch needs `cargo`, as `slug-crypto` does.
- Listing very many entries costs Slug time for each.
- Extraction, when added, must handle unsafe names and links.

## Migration

None.
