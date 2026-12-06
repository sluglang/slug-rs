# Strict typing only

## Status

Accepted on 2026-11-28. Supersedes the path in the [typed-Slug
plan](../planning/typed-slug.md#strict-typing-as-the-end-goal) of opt-in
strict modules followed by an evaluated choice of default, and the part of
[no dynamic source type](2026-11-22-no-dynamic-source-type.md) that makes
unannotated code the dynamic part of a program. Gradual typing stays until
the repository is migrated, then is removed.

Implemented on 2026-12-05: the repository is migrated and Slug is only
strictly typed. The checker keeps `unknown` as a private marker of what it
could not type, which is always a compile error (`untyped_parameter`,
`untyped_value`), reported where the type is lost so that one error is
reported rather than a cascade; the gradual branches, inferred overload
alternatives, and boundary checks of unproven values are gone. Runtime
checks remain where this decision puts them, and at a function's entry,
since any function may be converted with `as` or called by host code. See
step 4 of the [typed-Slug plan](../planning/typed-slug.md).

## Context

Slug is gradually typed. What the checker cannot type is a private
`unknown`, unchecked until it reaches an annotation, where a runtime check
guards it. The plan was to add strict modules a program opts into, then
measure strict and gradual typing on the agent evaluation projects before
choosing a default.

Typing the standard library and Crawl (stage 8) showed three things:

- **Strict typing is within reach.** Crawl, 7,600 lines, typed with record
  types for its state and signatures on its functions; inference typed
  nearly every function literal. What it lacked were checker gaps, fixed as
  they were found, and one missing feature: narrowing a record by a field it
  is matched on.
- **Most of the checker's and runtime's recent machinery serves only the
  gradual case.** Boundary checks, proven calls, trusted literals, folds from
  empty starts, and predeclared caches each exist to keep unknown values from
  being checked deeply and often. Typed Crawl was 10% slower than untyped
  until they were built.
- **Two modes are a cost of their own.** Which mode a module is in, what an
  unknown means there, and which checks run are rules every reader and agent
  must learn, and the tests must cover both.

## Decision

Slug is strictly typed. There is one mode, not strict and gradual modules.

- **Every value has a static type,** from inference or an annotation. A
  program whose checker cannot type a value is rejected, with the place,
  what it could not type, and the annotation that would type it.
- **Unknown data is `any|nil`,** or a type that describes it, as
  `json.Json` does a parsed document. A program narrows it, with a match or
  a nil test, before using it as more; an operation on `any` is an error
  until then. There is still no `dynamic` type.
- **Runtime checks run only where a value's type cannot be known
  statically:** narrowing, a `foreign` function's results, a dynamic
  `import`, and data a host or task hands over untyped. Annotations are
  guarantees by construction, not by check.
- **Unannotated code stays allowed wherever inference types it.** A
  parameter needs an annotation only when its uses do not determine its
  type, as now for exported functions.
- **A bare collection annotation holds values of any type.** `list` is
  `list<any|nil>`, `map` is `map<any, any|nil>`, `task` and `chan` carry
  `any|nil`, and `fn` is a function of unknown parameters whose result is
  `any|nil`. What is read from one is narrowed before use, as any other
  `any|nil`. Calling a bare `fn` checks nothing of its arguments, so code
  names a function's type where it knows it. Most of the repository's bare
  annotations are better given their element types; the bare forms stay
  for data whose shape is open.
- **An interactive session is typed as a module that grows,** each entry
  checked against what came before, so every value in it has a static type.
  A name the host adds while the session runs is `any|nil`, unless the host
  gives its type with it, as the `slug.builtin` contract gives the
  builtins'; the session protocol carries those types.
- **Code narrows a nilable value it knows is present with `must`,**
  `fn<T>(value:T|nil):T`, which throws when it is `nil`; tests use it most,
  for fields such as `lv.characters` that the test set up. A value of
  unknown type a test inspects, as a decoded snapshot, is narrowed to a
  type it names by an assertion that does so, `assertType(value, T)`, which
  fails the test when the value is not one. Both are added before the
  migration; the tests' reads through `any` move to them.
- **The agent evaluation references are typed** with everything else: they
  are what agents aim at, and the projects' tasks say that a solution must
  type. **The untyped benchmark twins** measure what annotations cost; they
  stay until the switch, to show it costs nothing, and then go.

## Path

1. **Survey.** A strict report lists, for every module in the repository,
   each place the checker cannot type and why: an unannotated parameter
   inference leaves open, a bare `list`, `map`, `fn`, or `struct`
   annotation, a call whose result is unknown, an operation on `any`. It
   orders what to fix, in the language and in the code.
2. **Close the gaps the survey shows.** Known already: narrowing a union of
   records by a field's value, decided in [literal types and tagged
   unions](2026-11-28-literal-types-and-tagged-unions.md); Crawl's menu actions, lists of different shapes; typed
   boundaries for HTTP requests, Mustache contexts, and SQLite rows; and
   `must` and `assertType`, for narrowing that is pleasant to write.
3. **Migrate** the standard library, every clutch, the eval projects, the
   tests, and the agent guides until the report is empty.
4. **Switch.** The checker rejects what the report lists, and the gradual
   machinery goes: `unknown`, boundary checks of unannotated values, and
   what only they need.

The agent evaluation projects still run before the switch, to check that
the diagnostics let agents finish them, not to decide whether to switch.

## Consequences

- Faster programs, as runtime checks are confined to narrowing, and the
  native tier can specialize all code.
- A smaller specification once gradual typing is gone, and one set of rules
  for agents.
- Every program in and outside the repository must type. Orble and other
  programs outside it get the strict report before the switch, so they can
  migrate ahead of it.
- Code that relied on unknown values, such as tests that read state
  loosely through `any`, must narrow.

## Migration

None until the switch: every program that compiles still does, and the
strict report only lists what will need changing. At the switch, each place
it lists is a source error, and the repository's programs have been
migrated before it.

## Questions resolved

On 2026-11-28, before the migration, the record's open questions were
settled as the decision above now says: what a bare collection annotation
means, how an interactive session is typed, and how tests narrow, with the
place of the evaluation references and untyped benchmarks, which the survey
raised.

## Alternatives

- **Gradual typing with opt-in strict modules,** the previous plan. Keeps
  every program running unchanged, but keeps two semantics, the checks
  that only gradual typing needs, and the question in every module of
  which mode it is in.
- **Decide after the agent evaluations.** Measures agent friction first,
  but the decision is about the language's direction, and the evaluations
  can show what the diagnostics need without deciding it.
- **No bare collection annotations.** Every collection would name its
  element type, which is the clearest, but open data such as a JSON
  document or a log line would spell `list<any|nil>` everywhere, and the
  bare form already reads as that.
- **A bare collection as inference's to fill,** as now. It is gradual typing
  under another name: what fills it is what the checker could not type.
- **Only `assertType` for tests.** One way to narrow, but most loose reads
  in the tests are of a nilable field the test set up, which `must` says in
  less.
