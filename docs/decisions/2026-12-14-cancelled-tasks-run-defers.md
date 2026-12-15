# A cancelled task runs what it deferred

## Status

Accepted (2026-12-14). Amends
[a failed owner body cancels its tasks](2026-10-23-failed-owner-body-cancels-tasks.md).

## Context

Cancelling a suspended task discarded its execution, pending `defer` blocks
included. A transaction interrupted by a failing sibling was never rolled
back, so the next one on that database failed, and a connection was never
closed. A program that could not progress skipped `main`'s own blocks too.
The specification did not say what cancellation did with them.

A second fault was in the same code. A function called from a `defer`, which
threw and handled its own error, discarded the unwinding around it: an outer
error was swallowed, or a return ended in `invalid_bytecode`.

## Decision

- A cancelled task runs its deferred blocks, as if the operation it waits in
  raised an error of type `cancelled`. A nursery it waits for is cancelled,
  and its tasks' blocks run, first.
- They run at once, before the nursery reports its failure.
- A cancelled `fork` does the same on its own thread, and its nursery waits
  for it, as it does when the fork succeeds. The waiting thread serves the
  host calls the cleanup makes.
- No handler among the task's frames resumes it. A `defer onerror` runs, its
  result is dropped, and unwinding carries on.
- An operation that would wait fails instead, as does `spawn` or `fork`,
  which nothing would wait for, and the remaining blocks run.
- A block that fails is reported as a warning: the task's outcome is still the
  cancellation, and nothing may be awaiting it. Rethrowing the value a handler
  was given is not a failure.
- A program that can no longer progress runs deferred blocks the same way,
  with its blocked-task error.
- An error raised and handled inside a deferred block leaves the unwinding
  around it alone. One that leaves the block replaces the active error, and
  from then `defer onsuccess` blocks are skipped.

## Consequences

`defer` can be relied on to release what a task holds when a sibling fails.
A cleanup that must wait, to send a last message on a full channel for one,
cannot while its task is cancelled. A block that loops without waiting holds
up the failure that cancelled it, as it would hold up a return.

A nursery that cancels a fork waits for its thread. A fork running Slug stops
at its next call, return, or `recur`; one inside a long native call holds the
failure until that returns. The spawner's other tasks, and a host's `poll`,
wait with it, which is intended: by the time the failure is reported,
everything under the nursery has cleaned up, and nothing else has run in
between. Cleanup is normally brief. A block that is not, or never ends, holds
up the whole program.

## Possible rework

Should the pause matter, as for a server whose forks have slow cleanup, the
wait can be made to let other tasks run, as the wait for a successful fork
does. Cancellation would then resume the task with its error through the
scheduler, rather than unwinding it where it is cancelled, and settlement,
blocked-program handling, and fork completion would each wait for it. The
order in which blocks run, and the failure reported, would stay as they are.

A task that awaited a cancelled one now sees an error of type `cancelled`
where it saw `thrown`.
