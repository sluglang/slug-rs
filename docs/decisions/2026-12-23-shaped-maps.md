# Shaped maps: shared key tables for record-like maps

## Status

Proposed on 2026-12-23, for review. Nothing is implemented. It is the first
step of the typed pipeline in `perf/vm-2x`, and is gated: if stage 3 fails
its gate, stages 1 and 2 are dropped with it. It changes no language
semantics and no source syntax.

## Context

Records are maps at runtime. Each record carries its own key `Value`s
(24 bytes each), and a read finds a field by comparing keys, trying the
entry at a per-site hint first. Everything built on top of that keeps the
cost of being generic: native code reads a field through four layers of
helper calls, clones the result, and drops the record it read it from.

What a sampled profile of the `look` kernel of Crawl (2.9 ms per call in
native code) shows:

- the lookup itself (`Map::get_hinted`) is about 5% of the time;
- the call chain around index reads is about 19%, refcounting about 22%,
  pattern matching about 10%, calls about 10-15%.

Cheap steps took the first two (a direct constant-key helper, and fusing
`a.b.c` into one read that clones only the result): 1.17x on the kernel,
and 0.97-1.00x on every real program. No single lever is worth more than a
few percent. Removing all four layers is what is worth having, and that
needs the compiler and native tier to know where a field is. They cannot
know that from a map.

A model of the same kernel in Rust gives the floor. With flat records, no
calls and no refcounts it takes 12.7 microseconds; with calls through
closures and `Rc` clones, 21.2 microseconds; against 2900 for Slug native
code. Entering typed code from untyped code by converting every record,
with nothing cached, adds 0.7 microseconds (the model is in
`gate0/src/main.rs` of the experiment). The floor is far enough away to
leave room for a Cranelift code generator that is much worse than Rust's
and still passes a 3x gate.

Two earlier results bear on this. A runtime hint for struct field
positions measured 0.96x, and a plain shape tag with an indexed load would
at best replace the 5% above. A new representation therefore pays only if
the stages after it use it. This record asks for the representation
because those stages need it, not because it is fast alone.

## Decision

Keep `Value::Map` as the one map value, and give its storage two forms.

- **Hashed**, as now: a vector of key and value pairs, with an index past
  the threshold. Used for a map built with computed keys, or grown past a
  size.
- **Shaped**: a pointer to an interned `Shape`, and a vector of values. The
  shape lists the keys, once, in slot order. Used for a map literal whose
  keys are all constant strings, and for the result of `+` and `-` on a
  shaped map by constant keys, which move it to the matching shape (a
  transition table on the shape, as hidden classes do).

A shaped map and a hashed map with the same entries are the same map to the
language: equal, the same under `keys`, `values`, `entries`, JSON, `+`, `-`,
patterns, and `as`. The comment on `Map` already says order is a storage
detail and is never observable, so a shape needs no insertion order.
Shapes are interned in a table owned by the program, so two maps built the
same way share a shape and a shape comparison is a pointer comparison. A
shape with more keys than a set limit (64) is not made; the map is hashed.

This keeps the representation the language sees, and the `Value` at 24
bytes. It removes per-record key storage and the index, and the layout for
the typed stages is a shape and slot numbers.

Enum payload cases keep the struct value they have now. Folding them into
shaped maps is a later, separate decision (see Open decisions).

## Staging

Each stage is gated and lands on `perf/vm-2x` as its own commit.

1. **Shaped storage, interpreter only.** `MapStorage` becomes an enum of the
   two forms. Every operation on a map handles both. Read hints become a
   shape and slot cache. Gate: every existing test and the native
   differential pass; no regression on the benchmark set, tuned or
   hold-out (within 1.01x). It is expected to be neutral to slightly
   positive, and memory per record falls. If it regresses, the stages after
   it do not start.
2. **Typed field access.** The checker records, for a field read of a
   known record type, the shape the type's literals build, and the compiler
   emits a read that names the slot and the shape, with the existing slow
   path as its guard failure (a width-subtyped value has another shape, so
   the guard fails and the read goes the generic way). Gate: the `look`
   kernel at 1.25x or better, non-PGO.
3. **Typed native code.** The native tier reads and writes shaped fields
   inline (a shape compare, an offset load), keeps typed locals unboxed
   where the checker proves their kinds, passes them directly between typed
   functions, inlines small callees, and drops the refcount traffic of what
   it only reads. Gate A: the `look` kernel from untyped code at 3x or
   better, non-PGO. Gate B: crawl-game at 1.5x or better, PGO, with
   hold-outs untouched.
4. **Escape analysis** for records built and dropped inside a function.

## Consequences

- Positive: less memory per record, typed access is a pointer compare and a
  load, and the native tier gets a layout it can reason about. Nothing
  changes for programs.
- Negative: every place that matches on `MapStorage`, or iterates entries as
  pairs, changes: the collection operations, equality and hashing, the JSON
  and `.cslug` readers and writers, the formatter, the `+` and `-` fast
  paths, pattern matching, and the in-place update paths
  (`UpdateGlobal`, `CopyGlobal`). `slug-vm` is `no_std` on the ESP32-S3,
  so the shape table has to work there, and its memory has to be checked
  against the 512 KB budget.
- A shape table is shared state: with `concurrency` it must be safe to
  intern from more than one thread, which costs what other shared tables
  cost (measured earlier at 2-3% for `Arc`). The table can be per program
  and append-only so that reads need no lock.
- Risk: stage 1 is a large change that pays nothing by itself. It is the
  bet.

## Open decisions

1. Whether to fold enum payload structs into shaped maps now, since both
   would then use shapes, or later. The record on struct removal left them
   as they are on purpose.
2. Whether the shape limit (64 keys) and the transition table should be
   fixed in this record or tuned in stage 1.
3. Whether a shape is allowed to be created at run time (a literal with
   constant keys seen first at run time) or only from the program's
   literals at load time. Load time is simpler and makes the table
   immutable; run time covers values built by host code and by `+` with
   computed constant keys.
