# Typed native code: stage 3 of the typed pipeline

## Status

Explored, not adopted. Proposed on 2026-12-23. Parts of it were then built
(call caching and in-place pattern tests); the rest was not. It depends on
[shaped maps](2026-12-23-shaped-maps.md), also not adopted.

The code is on the preserved branch `spike/vm-2x`, not on `master`. Figures
below were measured against `master` of 2026-12-23 and 24, before the
simplification and type-descriptor spikes merged, and have not been re-timed.

Revisit if a real program, measured end to end with its import time counted,
spends most of its time in code the native tier controls, and a count of the
targeted operations per run projects 1.3x or better. A kernel gain alone is
not enough: a 1.41x kernel moved Crawl by 1% to 5%.

## Context

Where the branch stands, PGO against master, 7 interleaved rounds:

| Workload | Shaped maps and in-place reads | Plus inline matching |
|---|---|---|
| `look` kernel (non-PGO) | 1.41x | not measured |
| crawl-game | 0.92x | 0.93x |
| crawl-history | 1.00x | 0.97x |
| expression-evaluator | 0.82x | 0.75x |
| geomean, hold-out | 0.94x | 0.93x |

Every lever so far was worth a few percent on real programs. The profile of
crawl-history (829 samples on the VM thread, current build) says why:

| Cost | Share |
|---|---|
| Value clone, drop, release | about 31% |
| Calls (`native_call`, entry, `call_binding`) | about 13% |
| Matches still going through the runtime (list and typed patterns) | about 13% |
| Allocation | 5% |
| Binary operations through the runtime | 5% |
| Index reads still going through the runtime | 6% |
| The generated code itself | 9% |

The generated code is 9% of the run. Making what Cranelift emits better
cannot move this workload; the time is in what sits between compiled
operations. The refcount cost has no dominant site (the largest callers of
`Value::clone` are `native_call` 16, `native_capture` 10, `matches_pattern`
10, `chain_from` 10 samples), so it is not one change.

## Three measurements this record rests on

**1. Types already reach lowering.** The compiler holds the checker's
`expression_types: HashMap<SourceSpan, Type>` and already uses it to choose
`LessNum` over `Less`; `proven_calls` already lets a call enter past the
callee's entry checks. Field reads do not use it. So threading types in is
not a new channel; it is more uses of an existing one. In crawl-history's
code (static count of index expressions with a constant key): 1,755 read a
`Record`-typed value, 645 a `Map`, 60 a union, 76 a list, 30 a tuple. About
three in five field reads are on a record type the checker knows.

The checker requires every parameter to have a type or an inferable one, so
the share of untyped code is not the issue. The issue is what a type does
not promise: a value of a record type may be a record with more keys (width
subtyping), and so another shape; a union is several shapes. A guard stays
at every typed read. This count is static, not weighted by samples; I did
not measure the weighted share.

**2. Types do not fix calls on their own.** Of 9.6 million calls in
crawl-history, 9.0 million enter through a callee held as a value, not a
module-level name, and 0.6 million through the existing direct site. By
what the callee is:

| Callee | Calls | Share of value callees |
|---|---|---|
| Slug closure | 4.60 M | 51% |
| `Value::Native` (host function) | 2.29 M | 26% |
| `Value::DeclaredNative` | 1.64 M | 18% |
| Module binding (cell) | 0.41 M | 5% |
| Builtin | 0.05 M | 1% |

Static call sites: 1,048 module functions, 473 members (`game.f`), 831 named
values. A type gives a callee's signature, not its identity, so it does not
make a call direct. Two things are needed that types do not give: an
identity cache at the call site for closures (a module `val` and an import
member are stable after load), and a cheaper path to natives, which are
almost half the calls and go through the generic `native_invoke` with an
argument slice. Which natives are hot is not measured yet.

**3. The Gate 0 model.** The `look` kernel in Rust: 12.7 us flat and
inlined, 21.2 us with calls and `Rc` clones, 0.7 us to convert an untyped
record to flat per call; Slug native today 2,900 us. Entering typed code
from untyped code is not what costs. The model has no records passed
through untyped containers, which Crawl does constantly (lists of
settlements, maps of actors); converting at each such boundary would not
amortize.

## Decision

**Keep shaped maps as the one record representation. Do not add flat
structs.** A flat struct needs a conversion at every boundary where a record
passes through something untyped, and gains only what a shaped read already
gets: a slot offset. The field read is already inline (stage 2). What flat
structs would add is removing the record's allocation and refcount, which is
escape analysis (stage 4) and does not need a second representation.

Stage 3 is therefore not a new layout. It is the removal of work around
typed operations, in sub-stages each with its own gate, ordered by what the
profile pays and by risk:

- **3a. Calls.** An identity cache at each value-callee call site, so a
  repeat call to the same closure skips the callee clone, the entry lookup
  and `native_call`; a leaner entry for natives that passes arguments
  without building a slice, and inline code for the few natives that
  dominate, chosen by a histogram taken first. Gate: crawl-history 1.10x
  or better against the current branch, PGO.
- **3b. Borrowed reads.** A typed read whose result is a number, a boolean
  or `nil` (known from the field's type, behind the shape guard) is a plain
  copy with no refcount test; a read that is only inspected, as a match
  subject or a comparison operand, borrows instead of cloning, with the
  borrow ending in the same block. Gate: crawl-history another 1.08x.
- **3c. Inline list and typed patterns.** `[b,b,b]`, `x:Record`, `x:list`
  tested in generated code, as the simple patterns now are. Gate: the
  matches in crawl-history leave the runtime; 1.05x or better.
- **3d. Unboxed typed locals and arguments** between typed functions, for
  numbers and booleans, passed in registers. Gate: typed-n-body and
  typed-spectral-norm 1.3x or better; no regression elsewhere.

Stage 4, escape analysis, is unchanged.

## What this does and does not promise

If the sub-gates are met they multiply to about 1.10 x 1.08 x 1.05 x 1.1,
about 1.4x on crawl-history from the current branch, and with what is
already in place about 1.5x over master. That is short of 2x. I do not
have a measured route to 2x on Crawl. What stage 3 can show is whether the
remaining gap is in the 31% refcounting, which 3b only part-removes, and
whether stage 4 closes it. Gate B of the earlier plan (crawl-game 1.5x, PGO)
stays the test.

Each sub-stage that misses its gate is dropped. After 3a and 3b, stop and
reassess before 3c and 3d.

## Open decisions

1. Whether to accept shaped maps over flat structs as the decision above
   says. It follows from the boundary cost of Crawl's data, and is the
   decision that could most change the work.
2. Whether to take the sub-stage order above, or start with 3b, which
   is the largest cost but spread over many sites.
3. Whether a measured result short of 2x after 3a and 3b is a reason to
   stop, or to continue into stage 4 anyway.
