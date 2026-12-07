# Function signatures decide result checks

## Status

Accepted on 2026-12-06. Implemented in the same change. Builds on
[annotations are guarantees](2026-11-22-annotations-are-guarantees.md) and
[strict typing only](2026-11-28-strict-typing-only.md).

## Context

A function value is checked only to be a function where it reaches a typed
place it was not proven to fit: an `as` conversion, an entry check, a
narrowing, a `cfg` read. So `f:fn<T, A>` may hold a function that returns
something other than `T`, and every call through a function value checks
its result against `T` (the annotation-checks page's "Proven values"
table). A check of a deep type walks the whole result.

Measured on 2026-12-06 (`docs/planning/vm-optimization.md`, "What strict
typing opens up"): a build with no runtime checks at all ran the benchmarks
0.97x tuned and 0.98x hold-out, but `tiny-interpreter` 0.64x. About 600,000
calls of its scope's `find`, a record field of type
`fn<[Value]|nil, str>`, deep-check a result that can hold a closure and its
whole syntax tree.

Two ways remove that check:

- **Check at the boundary:** a function carries its signature, the checks
  above compare it with the function type wanted, and a call through a
  function value then checks nothing. That changes what a program sees: a
  mismatched `as` fails where it is written, not where the function is
  called, and a match on a function type selects by signature. It also
  needs a second subtyping relation in the VM (unions, record width,
  recursive types, generic signatures) that must agree with the checker's.
- **Decide the call's check by the callee's signature,** keeping every
  check where it is.

## Decision

The call keeps its result check, and skips it when the callee's own
signature proves it.

- **A function literal with a result annotation carries it.** Its chunk
  records the annotated result, lowered as a check of it is, in a canonical
  form: a string constant of the lowered check's structure. Every value the
  function returns is of that type, proven by the checker or checked when
  it returns, so the signature is a guarantee, not a hint. A function whose
  result is inferred, a native, a builtin, and an overload set carry none.
- **A call through a function value whose only check is its result's,** a
  deep one, compiles to `CallPositionalResult`, naming the canonical form of
  the type it checks. When the callee is a closure whose chunk carries the
  same form, the call returns past the check; otherwise the check runs as
  before.
- **Only equal forms skip.** No subtyping is computed at run time: a
  callee declared `:[Value]` called where `[Value]|nil` is expected is
  checked, as now. A check that needs operands, as a schema the check
  reads from a value, is not compared.
- **Nothing a program sees changes.** A call that skips its check would
  have passed it. `echo as fn<num, str>`, for an `echo` declared `:str`,
  still fails at the call.

## Consequences

- `tiny-interpreter`'s `find` calls no longer walk their results. Other
  benchmarks change little: their remaining checks are shallow.
- Each annotated function literal with a deeply checked result gains one
  constant, and `.cslug` chunks gain an optional result signature, so the
  artifact format version is 2.
- The comparison is equality of the lowered checks, so the lowering of a
  check must stay deterministic: two equal types must lower to the same
  structure in caller and callee. A difference only costs the skip.
- The native tier asks the same question before the call and branches past
  the check when the callee's signature proves it. It has to: the
  interpreter-only skip measured 1.00x on `tiny-interpreter`, whose hot
  callers run as native code.
- The signatures are what checking at the boundary would need. That remains
  open as its own decision, worth taking when the native tier needs result
  types it can rely on without a check.

## Migration

`.cslug` artifacts of format version 1 are rejected; compile them again from
source. Source programs are unaffected.
