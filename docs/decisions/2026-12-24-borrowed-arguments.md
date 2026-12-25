# Borrowed arguments: measured, and not recommended as a convention

## Status

Explored, not adopted. Proposed on 2026-12-24; nothing was implemented. The
measurement put the whole cost at 4% to 6% of a Crawl run, and a closure
convention recovered about half, for an ownership analysis touching every call
and exit. It recommends against building it *then*, not for good.

The code is on the preserved branch `spike/vm-2x`, not on `master`. Figures
below were measured against `master` of 2026-12-23 and 24, before the
simplification and type-descriptor spikes merged, and have not been re-timed.

Revisit if counting and uncounting arguments the caller still holds reaches
10% or more of a real program's run, or if an ownership analysis comes to
exist for another reason.

## What is paid today

A call gives each argument to the callee. A caller that reads the value
again afterwards clones it into the argument area; a caller that does not
(its last use, which `Lowering::moves` already finds) moves it with no
count. The callee owns its arguments and drops them at its exit. So a
shared value costs one increment at the call and one decrement at the
callee's exit, and a value that dies at the call costs nothing extra.

## Measurements (crawl-history, 6.5 million calls through `native_call`)

Counted (heap-backed) arguments, by what the callee was:

| Callee | Argument | Count |
|---|---|---|
| closure held as a value | string | 3.36 M |
| closure | list, shared with the caller | 0.45 M |
| closure | list, unique (moved) | 0.22 M |
| native or declared native | other counted value | 1.34 M |
| native | string | 0.75 M |
| module-level name | string | 0.50 M |
| module binding | list, unique | 0.39 M |
| (maps, in all) | | under 0.04 M |

Scalars are another 2.2 million and cost nothing. In all, about 7.6 million
counted arguments, each an increment and a decrement when the caller still
holds the value: at roughly 5 to 8 ns for the pair, 40 to 60 ms of a 1,020
ms run, **4 to 6%**. Also measured: 6.6 million function exits drop 1 to 7
counted values each (`native_release`), so most of what exits drop are
values the function owns for real (its arguments, a list it built), not
slots that merely hold `nil`.

- A borrowed convention for **natives** only covers about 2.1 of the 7.6
  million arguments (natives take `&[Value]` and keep nothing), so about
  1.5% of the run. It needs a second argument-ownership mask beside
  `moved`, and the closure path would clone the borrowed ones just before
  entering. That is a small protocol change, worth about 1.5%.
- A borrowed convention for **closures** covers about 4 million arguments,
  most of them strings, but it needs the callee to know a parameter is not
  its own: it must not drop it at exit, must clone it if it stores it or
  returns it or passes it on owned, and must still be correct when the
  call is entered from the interpreter or by `recur`. That is a per-
  parameter ownership analysis in every function plus a second entry
  protocol, for about 3% at best.

## Decision

Do not build a borrowed-argument convention for closures. The cost it
removes is 4 to 6% of a Crawl run in total, and a closure convention
recovers about half of it at the price of an ownership analysis that
touches every call and every exit. The typed stage is not blocked by this:
what typing would add (a parameter proven to be a number needs no count at
all) is already free today, because scalars are not counted.

Build, in order, what the profiles show is larger for less work:

1. **Lean paths for the reads that still go to the runtime.** In
   crawl-ticks, 2.1 million constant-key reads a run (958 thousand through
   a captured cell, 674 thousand into a list by constant index, 448
   thousand through a capture) still take the generic chain helper. They
   are about 15% of that workload and about 6% of crawl-history. A helper
   that reads one hop from each source straight into the result slot,
   without the intermediate `Option<Value>`, should halve that.
2. **The native-only borrowed mask**, about 1.5%, only if 1 is done and the
   run is still short of its gate.
3. **Stage 4 (escape analysis) needs its own measurement first.** It was
   chosen to remove allocation and counting for records built and dropped
   in one function. Allocation (`mi_malloc` and `mi_free`) is about 5% of
   crawl-history, and I have not counted which allocations are records
   built and dropped inside a single function as against lists and strings
   that escape. That count decides whether stage 4 is worth its cost, and
   it comes before any design.

## What this leaves against the gates

After the work on the branch, PGO against master: crawl-history 1.20x and
crawl-game 1.19x, geomean 0.95x tuned and 0.90x hold-out. The sub-gates,
and what is realistically left, by measurement: lean reads about 5%, the
native mask 1.5%, a direct closure call about 2%. That is about 1.3x on
crawl-game, short of Gate B (1.5x). The remaining gap is spread over code
that is not one lever: generated code itself (13% of crawl-history), the
interpreter running the functions native code cannot compile, and
refcounting that is real work. If the user wants Gate B, the next step
after the items above is not another micro-lever but a measurement of
which functions still run in the interpreter in crawl-ticks and crawl-game
(`execute_instruction` is about 4% of crawl-ticks), since compiling them is
the only large untried item.

## Addendum: what was measured after this record

- **Interpreter share is about 1%.** All 75 hot functions in crawl-ticks
  compile; early exits are about 6,500 a run. It is not a target.
- **Stage 4 as written (records built and dropped in one function) has
  nothing to remove in Crawl.** Native code builds 4 records in a
  crawl-history run, none in crawl-game, 40 in crawl-ticks. Records are made
  by the interpreter, or by `+` on an existing one. What allocates is
  **closures**: about 1.0 million per crawl-history run (a helper `go`
  defined inside a function, called once per activation) and about 200
  thousand in crawl-game. A closure that captures a local costs about 79 ns
  to make, call and drop (2 million in a loop: 177 ms against 19 ms with
  the closure written out), which is 6 to 8% of crawl-history. Making
  that cheaper needs a smaller `Closure` (one allocation for the closure
  and its captures instead of two, one shared environment for the
  program, globals and slots instead of three counted clones); a
  reasonable estimate of what it recovers is 2 to 3%.
- **One-hop reads.** Reading one constant key from a global, a capture or a
  list without the chain layers took 2.7% off crawl-ticks and crawl-game.

## Open decisions

1. Whether to accept not building the closure convention.
2. Whether to take the three items above in that order.
3. Whether to measure the interpreter share and escape-analysis candidates
   before anything else, so the next choice rests on a count.
