# Spike: shared type descriptors (`spike/maps`)

Started 2026-12-24 from `master` at `0ae5bc1c`. A research spike, not a
commitment to merge. Negative results are recorded.

## The question

Can immutability make type conformance a persistent property of a value,
rather than something the runtime repeatedly discovers?

## Hypothesis to refute

Earlier work priced the speed levers near this: deleting every emitted check
gave 0.97x, and constant-key reads are 0.5-4% of a run (`perf/vm-2x`,
`spike/simplify`). So a descriptor architecture has to justify itself by
mechanisms deleted, memory, or a workload where checking costs.

## Experiments

Counts come from an instrumented build, native tier off. "Walk" is one visit
of a constraint node. "Repeat" is a deep check of a list or map storage that
had already passed the same constraint (by structure), unchanged since.

### 1. How often does the runtime rediscover conformance?

Benchmarks: 29 workloads. Only `polymorphic-record` does any deep check
(400,000, none a repeat). `tiny-interpreter`, once half its run in checks,
now does none. The corpus does not exercise checking at all.

Real programs, their test suites:

| Program | Walks | Deep checks | Repeats | Share of busy time |
|---|---|---|---|---|
| engineering-adventure | 126.6 M | 21.4 M | 1.4% | 2.0% |
| crawl | 30.5 M | 7.5 M | 2.9% | 1.0% |
| ssg | 15.9 M | 2.4 M | 0.1% | 0.6% |
| slug-core suite | 0.45 M | 0.08 M | 15% | not sampled |
| slug-text-markdown suite | 0.36 M | 0.04 M | 2.7% | not sampled |

Time shares are from `sample` on a release build of `master` with symbols.

What the walks are:

- `match` type patterns asking what a value is: bare `str`, `num`, `nil`
  tests that mostly fail, and in SSG 6.4 M struct tests failing 89% of the
  time. These are discrimination, not conformance.
- Fresh two-element tuples such as `[str|nil]`, millions of them.
- Deep walks of data just built: JSON trees (37% of engineering-adventure's
  walks) and row lists.

A single remembered type per storage is not being thrashed: a deep check
found a different type remembered in 3% of cases at most.

**Finding:** conformance is almost never rediscovered. The checker already
proves most of it, and what is checked at run time is mostly new.

### 2. Control: fix the walker that exists

`list` and `map` checks did not stop at the first failure, and a record check
allocated a string for every field it looked up. Fixing both, with no new
mechanism: a loop matching a 1,000-record list 2,000 times went 170 ms to
78 ms (0.46x). `polymorphic-record` 0.97x. Kept.
