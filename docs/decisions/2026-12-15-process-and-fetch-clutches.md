# Running programs, and fetching over HTTP, are two clutches

## Status

Accepted (2026-12-15). Carries out the
[plan](../planning/completed/process-and-fetch.md).

## Context

A Slug program could not run another program or fetch an `https:` address.
The first program that needs both is SSG, which should take a theme from a
published address.

## Decision

- `slug-os-process`, with `slug.os.process`, is native. `run(argv, options)`
  runs a program to its end and returns `Result<Output, RunError>`. A nonzero
  exit status is a result; `RunError` is for a run that did not finish. There
  is no shell: each element of `argv` is one argument.
- A native thread serves each run and replies through a channel, so only the
  waiting task parks. The program leads a process group of its own, so a
  timeout kills what it started, and the clutch kills running programs when
  the Slug program ends.
- `run` defers a kill. A cancelled task or `fork` runs it, and a task that is
  ending cannot wait, so the kill only asks and the native thread reaps the
  program ([cancelled tasks run defers](2026-12-14-cancelled-tasks-run-defers.md)).
  The kill is declared `thread_safe`, so a fork may call it.
- `slug-net-fetch`, with `slug.net.fetch`, has no native code. It runs `curl`
  through `run`, with `--disable`, an allowed-protocol list for the address
  and its redirects (only `https` and `http` are ever allowed), limits, and
  the status taken from `--write-out '%{stderr}%{http_code}'`. It is a
  separate clutch so that a server does not download a client.
- Fetch does not check what it fetched.
- The runtime keeps its own `curl` wrapper for clutches and depends on neither.

Two details differ from the plan. `timeoutMs: 0` means no limit, since the
language cannot tell an omitted option from `nil`, and fetch gives `run` a
limit one second after its own.

On Windows each program runs in a job object with kill-on-close, and its
streams are pipes served by threads. Only the three pipe handles are
inherited, through a handle list, because other runs start programs at the
same time. `.bat` and `.cmd` files are refused.

## Consequences

- The clutches are published with the next release: `CLUTCHES` in
  `scripts/publish-clutches.py` lists `slug-os-process` after `slug-core`, and
  `slug-net-fetch` after both.
- A project that pins `slug-net-fetch` must pin `slug-os-process`; the pin
  does not let it import `slug.os.process` itself.
- Streaming, long-running programs, a handle to kill one, and pipelines are
  not in the first version. They can be added beside `run`.

## Migration

None.
