# Native libraries stay loaded

## Status

Proposed (2026-12-24), on the simplification spike. If accepted, supersedes one
step of [deterministic native clutch
shutdown](2026-09-07-deterministic-native-clutch-shutdown.md): releasing the
final dynamic library lease.

## Context

That record closes a clutch's library once its resources and state are gone.
Since [code shared by forks is never
counted](2026-11-08-immortal-code-objects.md), a build with threads rarely
reaches that step for a library a module uses, while the loader still carries
the lease, the exception for producer libraries, and the argument about when
closing is safe.

## Decision

A native library is opened and never closed, including one that is rejected
when it loads. The rest of shutdown is unchanged: resources are released, the
cleanup hooks run, and a function called afterwards fails with
`native.plugin_inactive`.

## Consequences

- Code and addresses taken from a library stay valid for the process's life.
- A process that loaded a library may not see a rebuilt one; restart it.
- A host that loads many different libraries in one process keeps them all.
