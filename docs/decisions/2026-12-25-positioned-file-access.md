# Files are read and written at offsets, without seek

## Status

Accepted (2026-12-25).

## Context

`slug.io.fs` read and wrote a file only in order. A format with an index, such
as a zip archive, needs to read from anywhere in a file too large to hold in
memory, and to go back and fill in a header once it knows what followed it.

## Decision

`readAt(file, offset, maxBytes)` and `writeAt(file, offset, content)` name
their offset in the call, and `size(file)` gives an open file's size. There is
no `seek`. A file has one position, which `read`, `readLine`, and `write` use
and these calls do not move.

`writeAt` refuses a file opened for appending, because Linux writes at its end
whatever offset is given.

## Consequences

- Tasks sharing a file cannot move each other's place, and `readLine`'s
  buffered bytes never have to be discarded.
- A file is still opened either to read or to write. Changing a file in place
  by reading and writing one handle would need a new way to open it.
- On Windows a transfer at an offset moves a handle's position, so the I/O
  thread saves and restores it.

## Migration

None.
