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

Benchmarks: 28 workloads, 10 with any deep check.

| Workload | Walks | Deep checks | Repeats |
|---|---|---|---|
| crawl-history | 2.7 M | 748,000 | 0 |
| crawl-crowd | 2.1 M | 431,000 | 6 |
| polymorphic-record | 0.8 M | 400,000 | 0 |
| crawl-pages | 0.7 M | 162,000 | 0 |
| http-server | 0.9 M | 237,000 | 3% |
| regex-scan | 140,000 | 10,200 | 63% |
| crawl-game | 22,700 | 8,500 | 99% |
| crawl-ticks | 12,200 | 2,700 | 0 |
| tiny-interpreter | 267,000 | 226 | 0 |

`binary-trees` does tag checks only. So two workloads mostly re-check, both
small: remembering cut `crawl-game` from 22,700 walks to 1,500 and
`regex-scan` from 140,000 to 75,000, and their times did not improve
(experiment 3). An earlier version of this experiment reported almost no
checks: it ran before the native libraries were staged, and did not test exit
status.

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

A single remembered type per storage is not being thrashed much: in the apps,
a deep check found a different type remembered in at most 4.6% of cases.

**Finding:** conformance is rarely rediscovered, and where it is, the volume
is small. The checker already proves most of it, and what is checked at run
time is mostly new.

Other code that walks immutable values, in the same three profiles: the fork
capture walk is at most 0.3% of busy time; the non-finite number walk (run for
`cfg` values and at load) and the check of values a native producer sends have
no measurable samples.

### 2. Control: fix the walker that exists

`list` and `map` checks did not stop at the first failure, and a record check
allocated a string for every field it looked up. Fixing both, with no new
mechanism: a loop matching a 1,000-record list 2,000 times went 170 ms to
78 ms (0.46x), from the allocations: no check in it fails.
`polymorphic-record` 0.97x. Kept. Closed records, which looked every key up the
same way, were fixed afterwards and not timed.

### 3. Remembering that a value passed

Prototype (`5d06a78e`, reverted): one word in list and map storage holds the
type a deep check last passed, is tested before walking, and is cleared when
the storage changes in place. The type's identity is its address, which is
not sound once a program is dropped; a real one needs interned ids. It also
accepts a hit on a list view, so a shorter view of a list that passed a tuple
check would pass too.

It works where checks repeat, compared with the fixed walker:

| Loop | `master` | walker fix | remembered |
|---|---|---|---|
| match the same 1,000 records 2,000 times | 169 ms | 78 ms | 6 ms |
| append, then match, 2,000 times | 360 ms | 168 ms | 32 ms |

It does not pay on real code (against the walker fix, release builds without
profile guidance):

| Measure | Change |
|---|---|
| Benchmarks, 7 rounds, tuned / hold-out | 1.01x / 1.01x |
| App test suites, CPU time, 5 runs | +1% to +2% |
| SSG peak memory | +20 MB (2%) |

**Verdict: dropped.**

### 4. Enum payloads in map storage

Prototype (`2341d47e`, reverted): a payload value is its schema, for nominal
identity, and ordinary map storage. It stays a separate `Value` variant, so no
map operation can accept one by accident. `make test` passes.

- Removed: the struct arm of map-pattern matching, the struct drop code and
  the struct formatting state. Net 51 lines (93 added, 144 removed).
- Kept: separate arms for equality, hashing, record checks, JSON, fork checks.
- 200,000 payload values: 53 MB to 82 MB peak (1.55x), 1.03x time, because
  each value now holds its own keys.

Winning the memory back needs shared key lists. `perf/vm-2x` built them
(`aba08f1e`, `31db0779`): several hundred net lines, 0.99x/0.96x there.

**Verdict: dropped.** A common representation is possible, but a schema with a
slot array is already the cheaper descriptor for payloads. Payloads on shaped
maps were not tried, so that combination is priced by its parts, not measured.

Unifying the `Value` variants themselves was not prototyped. Every operation
that takes a map would have to ask whether it is nominal, and the guards
would be easy to miss.

### Not built, and why

| Idea from the brief | Why not |
|---|---|
| Stamp descriptors at construction from static types | It can save at most the first walk, and all checking is 0.6-2% of busy time |
| Persistent guarantees for lists, tuples, generics | The same ceiling. Experiment 3 covered lists and tuples; type arguments are erased |
| Result types of collection operations by transition lookup | Only helps a value checked, updated and checked again, which the repeat counts show is rare |
| Interned ids for the canonical signature strings | The strings are the lowered `MatchType` written out and compared. Ids are the most concrete thing the compiler and VM could share, but would need a table to replace a string compare |
| Descriptors for field access | Priced before: constant-key reads are 0.5-4% of a run; shapes 0.99x/0.96x |
| One type representation for checker and VM | Read only, not tried. The VM's `MatchType` is a small projection of the checker's `Type`; sharing would put identities, polymorphism and bounds into the embedded VM |

## Answer

Immutability does make conformance a property a value can carry, and where a
value is checked again it turns a walk into one comparison. Today's programs
rarely check one again: the static checker proves most types, and what is left
at run time is mostly questions (`match`) and new data. The property would
also not be free of bookkeeping: storage is updated in place when uniquely
owned, so the record must be cleared there, and a value holding a live module
binding cannot keep it (the prototype did not handle that).

**Recommendation:** merge the walker fix (experiment 2) and nothing else.

**What would change the answer:** refinement types. A predicate costs far more
than a structural walk, and a pure predicate over an immutable value stays
true, so remembering it would be worth much more. That would want interned
type ids in the value, as in experiment 3, plus invalidation and the
live-binding rule. Nothing needs to be built for it now.

## Final measurements

`master` at `0ae5bc1c` against the walker fix, profile-guided, macOS arm64.

| Measure | Result |
|---|---|
| Benchmarks, 7 rounds, tuned / hold-out | 1.00x / 0.99x |
| Peak memory | level, within a few percent either way |
| Executable | 6,233,696 bytes both |
| Start-up, 200 runs | 3.30 ms / 3.31 ms |

Passed: `lint`, `test`, `slim`, `cooperative`, `test-native-tier`,
`test-native-all-programs`, `test-clutches` and the five ESP32-S3 checks.
Linux and Windows are left to CI.

## Limits of the evidence

- The app figures come from their test suites, not from long-running use.
- Counts were taken with the native tier off. Instrumented builds were
  temporary and are not in the branch.
- Experiments 3 and 4 were timed without profile guidance.
