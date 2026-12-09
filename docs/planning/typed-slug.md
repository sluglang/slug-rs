# Toward a Statically Typed Slug

This document plans moving Slug from optional static checking to sound
gradual typing, with strict typing everywhere as the end goal to evaluate. It
is a dependency-ordered roadmap, not a source-language specification: each
stage must state its user-visible rules in the documents under
[`language/`](../language/README.md), and record durable choices in
[`decisions/`](../decisions/), before it is implemented.

It builds on [the type-system plan](type-system-plan.md), whose stages 1–4
are essentially done, and on [the native tier](native-tier.md), which is the
main runtime consumer of type facts.

## Purpose

Slug's types today describe programs but promise nothing: an annotation
neither coerces nor checks a value, and the checker reports only
contradictions it can prove. That keeps every dynamic program valid, but it
means no part of the system may rely on a type. The compiler cannot drop a
check, the native tier cannot keep a `num` unboxed, and a reader cannot trust
that `name:str` holds a string.

The goal is types that hold: where code is typed, its types are guaranteed at
run time, so the compiler, the native tier, and readers can depend on them.
Untyped code stays valid, and the boundary between the two is checked.
Whether to then require types everywhere is a separate decision, taken on
evidence once gradual typing works (see [Strict typing as the end
goal](#strict-typing-as-the-end-goal)).

## What exists

Assessed on 2026-11-22.

| Area | Exists | Gap |
| --- | --- | --- |
| Annotations | Bindings, parameters, results, foreign declarations, struct fields. | Non-coercive and unchecked at run time. |
| Unions and nil | `A\|B`, `str\|nil`, `any` (non-nil top), `any\|nil`. | No source-visible dynamic type; the checker's `unknown` is private. |
| Generics | `fn<T>` with call-site inference and explicit application. | No generic aliases, structs, or enums; no bounds. |
| Narrowing | Nil tests, `&&`/`\|\|`, match constraints, branch joins. | Broader predicates stay conservative. |
| Records | Nominal schemas, `struct<S>`, checked construction, copies, field reads. | No structural record types; maps (most programs' records) are `map<K, V>` only. |
| Enums | Fieldless, nominal, closed-match coverage. | No payloads; [the variants ADR](../decisions/2026-08-29-named-closed-variants-superseded.md) is proposed, deferred. |
| Aliases | Transparent, exported, non-recursive. | Not generic, not recursive. |
| Inference | Body-derived parameter facts, return unions, structural `fn` types, generic arguments at calls. | Local and partial; a binding keeps a value's dynamic part ([decision](../decisions/2026-10-18-a-binding-keeps-a-values-dynamic-type.md)). |
| Runtime type tests | Match constraints test value categories, nominal types, unions, and `list<T>`/`map<K, V>` recursively. | Function types, tuples, task/channel payloads, and generic parameters are not runtime-checkable. |

Two properties of the runtime make soundness cheaper than in most dynamic
languages. Lists, maps, bytes, structs, and enum values are immutable
([invariants](immutable-collection-value-redesign.md#invariants)), so a value
that once satisfied `list<num>` always does; a check's result can be kept with
the value. And every value is tagged, so a first-order check is one compare,
which the native tier already performs as a guard.

## The rule under review

[The type-system plan's invariants](type-system-plan.md#scope-and-invariants)
and [unified source type checking](../decisions/2026-09-05-unified-source-type-checking.md)
fix three rules:

1. Annotations neither coerce nor add runtime validation.
2. Only provable contradictions are reported; incomplete information widens
   conservatively rather than rejecting a program.
3. No runtime type tags, coercion, or reflection are introduced incidentally.

Rule 3 should stay in spirit: values are already tagged, and soundness needs
no new representation, only checks. Rule 1 is the one to replace, because it
is exactly what makes types unreliable. Rule 2 stays for unannotated code,
which a gradual checker must accept when it cannot type it, but not for
annotated code, as the second rule below says:

> **Proposed rule.** An annotation is a guarantee. Where a value whose type
> the checker could not prove flows into a place with a declared or inferred
> static type, a runtime check verifies it there, and a failed check is a
> checked runtime error naming that place. Within typed code, the compiler
> and runtime may rely on every type the checker proved. Annotations still
> never coerce.

> **Proposed rule.** An annotation is accurate and complete. The type the
> checker infers for what an annotation describes must conform to it: a
> function annotated `:num` whose body may return `num|str` is a source
> error, though today it is accepted because it may return a `num`. Only a
> part of the inferred type the checker could not determine, coming from
> unannotated code, is left to a runtime check.

Inferred types need no rule of their own: what inference proves holds, so it
needs no check, and what it cannot prove stays dynamic, as unannotated code
is.

This changes behavior for one kind of program: one whose annotations are
wrong but which never ran into the wrong value's use. Such a program fails
earlier, at the annotation. That is the intended effect, and the migration
stage measures how often it happens in the repository's own code.

## The soundness model

Gradual type systems differ in what a boundary check covers. The choice
decides the cost of soundness and how far the compiler may trust a type.

| Model | Boundary check | Trust inside typed code | Cost |
| --- | --- | --- | --- |
| Erasure (today) | None | None | None |
| Deep / guarded (Typed Racket) | Full value; functions and mutable data wrapped in contracts | Complete | Can be very high: wrappers, repeated deep checks, lost identity |
| Transient (Reticulated Python) | First-order shape at each boundary and at each use of an element or result | First-order: the tag of what is in hand | Small, spread across uses |
| Concrete (Thorn, StrongScript) | Values carry their static type; check is a tag compare | Complete for concretely typed values | Needs typed constructors; untyped values cannot enter concrete types |

**Proposal: transient checks, with deep checks for immutable collections.**

- A first-order check at each boundary: a value entering a `num`, `str`,
  `struct<S>`, enum, or resource type has its tag or identity checked.
- Immutable collections are checked deeply, once: `list<num>` scans its
  elements the first time a value crosses into it, and the result is kept
  with the value (a summary of its element kinds), so later crossings and
  every element read are free. A value built in typed code from typed
  elements is born checked.
- Functions are checked transiently: a typed function checks its arguments
  on entry when its caller is not proven typed, and a typed caller checks a
  result it could not prove. No wrappers, so function identity and equality
  are unchanged.
- Generic parameters are erased: `fn<T>(x:T):T` checks nothing about `T`,
  since nothing typed can depend on it beyond what its uses check.
- Channel and task payloads are checked when a value is received into a
  typed binding, not when sent.

This gives the native tier what it needs, the tag of the value in hand, at
the cost of a compare it often already makes. Whether deep collection checks
cost too much on real programs is measured in stage 6 before they are
relied on.

**No dynamic type in the source.** Unannotated code is the dynamic part of a
program: what the checker cannot type there stays unchecked until it meets a
static type, where it is checked. A `dynamic` annotation would only be a
bridge to strict typing, and unannotated code already is one. Strict typing
needs no escape hatch of that kind either: data whose type is not known, such
as a parsed JSON value, a host value, or a `describe` result, has the top type
`any|nil`, which code narrows with match constraints and nil tests before it
relies on more, as sound languages handle an unknown value. The cost is that
an annotation cannot leave part of a type deliberately unchecked
(`map<str, dynamic>`); it says `any|nil` and narrows, or the place stays
unannotated.

## Language features

These are the features the plan adds, in dependency order. Stages 1–5 are
checker-only and ship under today's rules, so they are useful before
soundness lands.

- **Generic type aliases.** `type Optional<T> = T|nil`, `type Pair<T, U> =
  [T, U]`. Transparent, as aliases are now; parameters are erased. An alias
  may be recursive when every reference to itself is inside a type
  constructor (`list<>`, `map<>`, a record field, a function or tuple type)
  and a generic one refers to itself with the same parameters: `type Json =
  nil|bool|num|str|list<Json>|map<str, Json>` is allowed, `type T = T|nil`
  and `Tree<T>` referring to `Tree<list<T>>` are not. These rules keep
  checking decidable; the checker compares recursive types coinductively, and
  diagnostics print the alias name. A nominal struct or enum may always refer
  to itself.
- **Structural record types.** `type Named = {name: str}` describes any value
  with at least a `name` field holding a string: a map with that string key,
  or a struct whose schema has that field. Open (width) subtyping, so
  `{name: str, age: num}` conforms to `Named`. Fields are named by string
  keys only. There are no optional fields: `age: num|nil` says a field may be
  absent, since a map without the key reads `nil` there, as it does now.
  This is the feature real Slug code needs most, since Crawl and most
  programs pass maps as records.
- **Generic nominal types.** `val Pair = struct<T, U> { first: T, second:
  U }`, and generic schemas behind `struct<S>`, as `struct<Pair<num,
  str>>`. Shares type-parameter machinery with enums.
- **Payload-bearing and generic enums.** `enum Result<T, E> { Ok { value: T }
  Error { error: E } }`, constructed as `Result.Ok { value: 3 }`. This
  revives [the variants ADR](../decisions/2026-08-29-named-closed-variants-superseded.md),
  whose record-shaped payloads it keeps, for consistency with struct
  construction, and extends with generics. A variant is a distinct nominal
  identity, coverage is exhaustive, and construction reuses schemas at run
  time. Payloads are named only. Positional payloads (`Some(T)`) would add
  a second construction form and new pattern syntax; their main use
  elsewhere, `Option`, is `T|nil` in Slug already, with nil narrowing doing
  what matching `None` does. They are revisited once a clutch is typed with
  `Result`, when a single positional payload could become sugar for one
  named field.
- **Inference.** Bidirectional, local inference: types flow down from
  annotations and expected types and up from expressions, with generic
  arguments solved per call. Global Hindley–Milner inference is not the
  target: unions, structural records, and nil narrowing make principal types
  awkward, and local inference gives errors at the expression that caused
  them. The measure is how many annotations a typed program needs, not
  whether none are.

Variance follows from immutability: `list<T>`, `map<K, V>`, records, and
enum payloads are covariant, and function parameters contravariant. No
variance annotations are planned.

## What the runtime gains

Measured so far, so expectations are realistic:

- **Numeric code gains most.** The native tier's prototype ran `fib(32)` in
  24 ms with boxed values and 8.2 ms with typed integers (interpreter 242
  ms). Proven `num` lets native code keep numbers in registers and drop tag
  checks.
- **Data-heavy code gains little from types alone.** In a hand-compiled Crawl
  function, 92% of native time was runtime work, chiefly map reads and copies.
  Struct reads were about 0% of Crawl's reads, because it uses maps. Records
  with a known shape could get a fixed layout, but only once typed code
  builds them as such: structural record types alone do not change a map.
- **The `typed-*` benchmark twins** ran the same instruction count as their
  untyped twins: annotations do nothing at run time today. They are the
  first measure of stage 7.

So the first payoff is correctness and diagnostics everywhere, and speed in
numeric code; layout work for records is a later, separate step.

## Strict typing as the end goal

Strict typing everywhere means every module must type-check before it runs:
inference or annotations type every value, and data of unknown type is
`any|nil`, narrowed before use. Unannotated code stays allowed wherever
inference types it. It is
worth serious evaluation, not adoption by default, because its benefits and
costs are both large.

**Benefits.** Every value's type is known statically, so boundary checks
disappear, leaving the narrowing that code writes itself; the native tier can specialize all code;
tooling (completion, `describe`, typed holes in [the agent-facing
direction](agent-facing-direction.md)) becomes complete; and a reviewer can
trust every signature.

**Costs.** Every existing program, clutch, and the standard library must be
typed. Agents write much of Slug's code, and type errors cost them attempts:
[a binding keeps a value's dynamic type](../decisions/2026-10-18-a-binding-keeps-a-values-dynamic-type.md)
was decided because an agent hit a spurious `expected list, got any|nil` and
had to annotate two functions to continue. Strictness multiplies that
friction unless inference and diagnostics are good enough to remove it.

**Preconditions.** Strict typing is worth adopting only when, measured on
the repository's programs and the agent evaluation projects:

- typed programs need few annotations beyond function signatures (target to
  set in stage 8, such as one per exported function);
- every type error carries the expected and actual types, and a fix where
  one is unambiguous;
- the standard library and shipped clutches are fully typed;
- agents complete the evaluation projects with no more fix attempts than
  they need today;
- the runtime gain is measured, not assumed.

**Path.** Gradual typing first, then opt-in strict modules (a module
declares it is strict, and everything in it must type), then strict as the
default once the preconditions hold. Each step is reversible until the
default changes.

## Stages

Each stage lands its normative documents, grammar changes, support matrix,
tests, and changelog in the same change, as the [docs rules](../AGENTS.md)
require.

### 0. Decisions

- [x] [Annotations are guarantees](../decisions/2026-11-22-annotations-are-guarantees.md):
  checked where unannotated values reach them, and accurate and complete,
  keeping rule 2 for unannotated code and rule 3.
- [x] [Transient soundness with checked immutable collections](../decisions/2026-11-22-transient-soundness-model.md):
  what is and is not checked.
- [x] [No dynamic source type](../decisions/2026-11-22-no-dynamic-source-type.md).
- [x] [Structural record types](../decisions/2026-11-22-structural-record-types.md).
- [x] [Merging into a record type](../decisions/2026-11-24-record-merge.md):
  `r + {k: v}` sets listed fields, as `copy` does; `struct + map` copies.
- [x] [Payload-bearing and generic enum variants](../decisions/2026-11-22-payload-enum-variants.md),
  superseding named closed variants.
- [x] [Recursive type aliases](../decisions/2026-11-22-recursive-type-aliases.md).
- [x] Point [the type-system plan](type-system-plan.md)'s invariants here, and
  mark the records these amend.

### 1. Generic type aliases

- [x] Specify parameters, expansion, arity errors, export, and import
  ([aliases](../language/nominal-types.md#aliases)).
- [x] Specify recursive aliases: contractive and regular, compared
  coinductively ([aliases](../language/nominal-types.md#aliases)).
- [x] Implement generic aliases in the checker; they stay transparent and
  erased.
- [x] Implement recursive aliases. A recursive type is not yet
  runtime-checkable, so it cannot be a match type constraint; stage 6's
  boundary checks need the same recursive check.

### 2. Structural record types

- [x] Specify `{field: Type}` types: which maps and structs conform, width
  subtyping, absent fields as `nil`, and how they meet `map<K, V>` and
  `struct<S>` ([record types](../language/record-types.md)).
- [x] Check field reads, construction, copies, and destructuring against
  them; narrow with match constraints. A map literal with constant string
  keys has a record type, which is also its map type.
- [x] Make record types runtime-checkable for match constraints, so stage 6
  can check them at boundaries.

### 3. Generic nominal types

- [x] Specify generic schemas and `struct<S<T>>`, construction with
  inferred type arguments, and field types under substitution
  ([generic schemas](../language/structs.md#generic-schemas)).
- [x] Implement; type arguments are erased at run time, so a match
  constraint names a generic schema only as `struct<S>`.

### 4. Payload-bearing and generic enums

- [x] Specify [payload and generic variants](../decisions/2026-11-22-payload-enum-variants.md)
  in the language documents ([payload cases](../language/nominal-types.md#payload-cases)),
  and decide constructor-shaped patterns: none for now; the whole-pattern
  constraint `{value}: Result.Ok` is the form.
- [x] Implement variants as distinct schema identities under the enum's
  namespace, as the ADR proposed; extend coverage to payload variants.
- [x] Type `Result`-style returns in one clutch as the test of the design,
  and revisit positional payloads then. Crawl's store (`slug.games.crawl.store`)
  now returns `Result<T, StoreError>` from `open` and `read`, with `enum
  StoreError { Missing, WrongLayout { found: num, expected: num } }`.
  Findings:
  - The trial found a checker bug: a payload case constraint on a subject
    of type `Result|nil` was reported as unable to match, since general
    union coverage did not know a case is part of its enum. Fixed; such a
    subject, as with fieldless enums in a union, needs a catch-all case,
    since no type says "`Result` without `Ok`".
  - Taking a value out is the most common use and the wordiest: every
    caller but one wrote the same two-armed `match`, `{value}:
    store.Result.Ok => value` and `{error}: store.Result.Error => throw
    ...`. A way to unwrap or propagate an error is the clearest gap.
  - `Result.Ok { value: db }` is long for a one-field payload, and `value`
    names nothing; a single positional payload as sugar for one named
    field would read better in construction. Patterns read well as they
    are. The named form suited `WrongLayout { found, expected }`.
  - Each module's `Result` is its own type, so two modules' results do not
    mix; a shared `Result` belongs in the standard library once the design
    settles.
  - `Result` replaced a `has` check before `read` in the web server, so the
    absence of a world is handled where the world is read. Crawl's other
    "nothing here" returns, such as `addToPack`'s `str|nil`, are better as
    `T|nil`, as the decision record expected.

  Decided: `Result` moved to `slug.std`, with `or`, `orElse`, and `orThrow`
  read through the pipeline (`store.read(db) /> or(nil)`); no positional
  payloads and no `?` operator. Making that work took three checker
  changes: [nilable type arguments](../decisions/2026-11-22-nilable-type-arguments.md),
  inference that is contravariant in function parameters, and destructured
  imports that bring a named type.

### 5. Inference

- [x] Specify bidirectional checking: expected types for literals, lambdas,
  and generic calls; where a type flows down. A function literal takes its
  parameters' types from the callee's signature or an annotation, a match
  body's patterns from the parameters, and an annotated call's result fills
  in undetermined type arguments.
- [x] Infer generic arguments from expected types as well as arguments.
- [x] Measure annotations needed on the repository's programs before and
  after (below).
- [x] Compare function types with a covariant result and contravariant
  parameters, rather than equal pairs (done 2026-12-01, when the eval's
  HTTP reference typed its handlers and its grader's route list of untyped
  handlers no longer conformed). The `module_loader` test it was deferred
  for still rejects its module, now because the later `val` shadows the
  `var` it assigns.
- [ ] Deferred: a function literal passed to a function declared later in
  its module gets no expected types, since the callee's signature is not yet
  known; `slug.std` declares `reduce` before `flatMap` for this reason.

Survey, 2026-11-22, before any inference work. Each expression the checker
saw was classed by its type: known, partial (a part is unknown, as `list`
or `map<str, unknown>`), or unknown (`unknown` or `any|nil`).

| Programs | Expressions | Known | Partial | Unknown | Unknown unannotated parameters |
| --- | ---: | ---: | ---: | ---: | ---: |
| Crawl | 30,600 | 56% | 24% | 20% | 253 of 303 |
| `slug.text.markdown` | 17,766 | 90% | 5% | 6% | 3 of 4 |
| `slug.net.http` | 5,972 | 76% | 10% | 14% | 20 of 20 |
| `slug.text.mustache` | 2,936 | 58% | 23% | 19% | 16 of 16 |
| `slug.core` | 9,230 | 60% | 12% | 29% | 339 of 361 |
| Benchmarks | 16,879 | 61% | 15% | 24% | 415 of 442 |

Where the unknowns come from, most first:

1. **Lambdas passed to untyped higher-order functions.** In Crawl, 241 of
   the 253 unknown parameters belong to a function literal passed as an
   argument, mostly to `map`, `filter`, `reduce`, and `each`. Those take
   `vs:list, f:fn` and return `list`, so neither the lambda's parameters
   nor the result's elements are known. Generic signatures, as
   `fn<T, U>(vs:list<T>, f:fn<U, T>):list<U>`, need bidirectional checking:
   a function literal checked against an expected `fn<R, P...>` takes its
   parameter types from it, and its result infers `U`. This is the main
   inference gain.
2. **Untyped builtins.** Only `chan`, `close`, and `Error` take their
   `slug.builtin` signatures; `len`, `keys`, and the rest return unknown,
   639 times for `len` alone. Typing `len` and `keys` cuts unknown
   expressions in Crawl from 20% to 18%, in http from 14% to 8%, in
   mustache from 19% to 13%. It breaks two programs (`slug.fmt.json`'s
   `trimHigh`, the tinylang benchmark): body-derived inference takes `len`'s
   `str|bytes|list|map` parameter as a constraint on an unannotated
   parameter, which a later slice then contradicts. A parameter type that
   is a union of families should not constrain body-derived inference.
3. **Bare container annotations.** Of Crawl's parameter annotations, 305 of
   1,283 are bare `map`, `list`, `fn`, or `struct`, and 232 of its 467
   result annotations are `map` or `list`; most unknown field reads, 1,833,
   are on a bare `map`. Inference cannot recover these: record types and
   generic schemas can, through the annotation pass of stage 8.
4. **Dynamic data.** `slug.fmt.json` results, SQLite rows, and `import` are
   unknown by nature; stage 6's boundary checks cover them.
5. **Unannotated top-level functions.** In the benchmarks and `slug.core`,
   most unknown parameters are top-level functions that use them only
   dynamically. Local inference does not look at callers, by design.

The order this suggests: type the builtins, with the body-derived fix;
check function literals against expected function types; give
`slug.std`'s higher-order functions generic signatures; then measure again.

Measured again after those three, 2026-11-22: unknown expressions fell in
Crawl from 20% to 17%, in http from 14% to 8%, in mustache from 19% to 13%,
and in markdown from 6% to 4%. Crawl's unknown unannotated parameters fell
from 253 to 153: 150 function literal parameters are now typed, 84 fully.
Most of the 141 still unknown are over values Crawl annotates as a bare
`map` or `list`, so `keys(world.players)` or `region.items` gives nothing
to flow; typing `keys` as `fn<K, V>(m:map<K, V>):list<K>` changed nothing
there. The rest of the gain is the annotation work of stage 8, with record
types and generic schemas, not inference. Typing `slug.std` found one place
in Crawl whose types the code relied on without saying, a `filter` that
removed `nil`s, now written with `compact`, and one wrong annotation.

### 6. Sound boundaries

- [x] Specify where checks occur: binding, argument, result, field, element
  read, receive; the error, with the annotation's location. Specified in
  [Annotation checks](../language/annotation-checks.md). Two decisions were
  amended on the way: struct and enum type arguments are checked, not
  erased, and a dynamic call to an overload set selects by type.
- [x] Record in the checker where checks are needed: a value reaching an
  annotated or inferred type that it is not proven to conform to, by
  `is_proven_assignable_to`, which treats an undetermined part as conforming
  only to a type every value does. Measured over the repository's `.slug`
  files (5,516 sites):

  | Place | Sites | Note |
  | --- | --- | --- |
  | Annotated parameter | 4,525 | 2,009 `num`, 898 `str`, 581 `map`, 475 `list`: nearly all one tag compare |
  | Inferred parameter | 560 | 205 `num`, 142 `str`, 116 `map` |
  | Result | 292 | Mostly values from untyped `foreign` raw functions and unannotated helpers; 152 in Crawl |
  | Assignment | 84 | Most to unannotated `var`s, against their first value's type |
  | Struct field | 38 | |
  | Call through a function value | 10 | |
  | Declaration | 7 | |

  75 sites check against a type with a type parameter, whose check is
  partly erased.
- [x] Close the gaps the survey found before anything relies on the checks:
  - A dynamic value reaching a type parameter in a generic function's
    result, as `fn<T>(x:T):T { helper(x) }`, cannot be checked inside it, so
    the caller must check the instantiated result.
  - A generic higher-order function launders a function value's type:
    `map(xs, g)` with `g:fn<num, str>`, checked only to be a function, gives
    a `list<num>` nothing enforced. A type argument inferred from such a
    value makes the call's result unproven.
  - A `foreign` function's result annotation is not yet recorded as a check.
  - A copy of a struct whose schema the checker does not know needs the
    runtime to check the replaced fields against the schema's annotations.

  Closed in the checker. A function notes whether a value it could not
  prove reaches a type parameter in its result, by
  `is_exactly_assignable_to`, where a type parameter accepts only itself,
  and its signature carries that to callers and importers; a generic call
  then checks its instantiated result, as it does when an argument is a
  function value of unenforced type. A call to a callee checked later has an
  unknown result, which its caller checks already; one whose callee is not
  yet known is settled when the module is checked. A `foreign` result is a
  check where it is declared, and a construction or copy of a struct of
  unknown schema records a check against the schema read when it runs,
  which the VM needs schemas to carry field types for. The survey then
  counts 5,956 sites: 215 `foreign` results, 211 fields of structs of
  unknown schema, mostly copies of values that are maps when they run, for
  which the check does nothing, and 24 call results, 14 more than before. On
  the way, a type
  parameter now conforms to `any|nil`, which it did not: `fn<T>(x:T) {
  show(x) }` was rejected for a `show` with an unannotated parameter.
- [x] Implement the checks in the compiler and the VM, inserting them only
  where the checker recorded one; with native-tier support, since a
  function with an op the tier does not compile runs interpreted. A check
  is the match test a match constraint makes, `_: T`, which leaves the
  value, and on failure one new op, `CheckFailed`, whose message constant
  names the type and place; the native tier ends its block there and the
  interpreter raises the error, so a checked function stays native. Every
  clutch suite passes with the checks. They caught three conformance
  fixtures assigning a map or function to a `var` that began as `0`, which
  the spec's `var` rule forbids, and made `slug.string`'s own element check
  in `sort` and `join` redundant, so it is gone.
- [ ] Finish the checks:
  - [x] A `foreign` function's result, which the VM checks by kind when
    the host returns; and fields of structs of unknown schema: a schema
    carries its annotated fields' kinds and checks every value given them.
    A copy the VM made in place, letting go of the variable first, now does
    so only when the given fields' checks pass, so a failed check keeps the
    variable's value.
  - [x] A recovering `defer onerror`'s result: its handler is compiled as a
    function of the `defer`'s span, so the result check was already made.
  - [x] Dynamic overload dispatch by type, as the amended decision
    requires: each parameter's signature carries its entry check's kinds,
    and the binder takes the first member they accept.
  - [x] Deep checks of struct and enum type arguments, `Box<num>`, of
    recursive types, and of tuples by position. The VM's match types gain a
    tuple, a recursive type with its recursion by depth, and a struct test
    with field checks, which a generic struct's check makes of the fields
    whose declared types use a type parameter, with its type arguments.
  - [x] A schema the check cannot name, as one private to another module:
    a schema now keeps where it was declared, by which the checker
    identifies it, and a check of `struct<S>` compares that, needing no
    reference to the schema.
  - [x] The diagnostic code `annotation_mismatch`, and the failing part of a
    deep check, as a path such as `[1].name`, found after the check fails.
  - [x] The annotation's location in the error, where it is not the
    error's own: a parameter's or result's check is reported at the
    function whose signature has it, and a call result's at the call, which
    is where it is wrong; a field a schema checks names where the schema
    was declared. No parser change was needed.
- [ ] Keep a checked-element summary with immutable collections, and mark
  values built in typed code as checked. Deferred on the measurement below:
  of `crawl-game`'s 2.58 million checks, about 10,000 are deep, so a summary
  would save little there; it waits for a workload whose deep checks cost.
- [x] Measure the cost on every benchmark (interleaved PGO A/B, hold-outs
  untouched) and on the clutch suites, before anything relies on the checks.
  Against the checker alone (8f2373ee), the first checks cost a tuned
  geomean of 1.26x, hold-outs 1.08x: `higher-order` 7.10x, `invaders-game`
  1.56x, `fib` 1.49x, Crawl 1.18x to 1.49x. Each check, nearly always of a
  value's kind, went through the general match: in the interpreter a pop,
  match, and push, and in the native tier a runtime call that copies values
  in and out of slots, which `fib` paid on each call for its inferred
  `n:num`. A first-order check is now its own op, `CheckKinds`, which tests
  the value on the stack against a set of kinds in place: inline by tag for
  `num`, `nil`, and `bool` in the native tier, and by a pointer-only call
  for the other kinds. After it, tuned 1.03x and hold-outs 1.01x: `fib`
  0.99x, `higher-order` and `closure-accumulate` 1.07x, `crawl-game` 1.11x,
  the other Crawl workloads and `http-server` 1.04x to 1.07x, `typed-*`
  twins 1.04x to 1.06x.

  Counting what `crawl-game` checks (an instrument, not kept) showed the
  rest is not deep checks: of 2.58 million checks run, about 10,000 are
  deep. It is first-order checks in number: 595,000 of `slug.string`'s
  `character:str`, 570,000 each of `find`'s `xs` and `f`, re-checked by
  every `recur`, 516,000 of the `bool` result of `find`'s `f(h)`, and some
  275,000 of the engine's inferred `num` parameters. The native tier then
  tested kinds other than `num`, `nil`, and `bool` by a call; it now tests
  every one inline, by the value's tag against a mask of the tags of the
  accepted kinds, from `check_kinds::BY_TAG`, which the tier verifies
  against real values before it compiles anything. Tuned 1.02x, hold-outs
  1.02x: `crawl-game` 1.08x, the other Crawl workloads 1.02x to 1.06x,
  `higher-order`, `closure-accumulate`, `defer-errors`, and `http-server`
  1.04x, `typed-*` twins 1.05x, the rest within 1.03x. What remains is the
  number of checks. Two would remove most of Crawl's: `recur` skipping entry
  checks its arguments are proven to pass, and a caller the checker proved
  entering past them, the second entry point; the deep checks, for which
  the checked-element summary is, cost little here.
- [x] Measure how many of the repository's programs and clutches fail a new
  check, and fix them or their annotations. The checks caught three
  conformance fixtures, which assigned a map or function to a `var` that
  began as `0`, and made `slug.string`'s own element check redundant; both
  were fixed when the checks landed. Now every clutch suite, conformance
  fixture, and benchmark passes; every eval reference passes all its cases
  (22 coding references, 64 cases; the colony, Crawl, HTTP, Invaders, jobs,
  JSON, mustache, and Tiny project references, 834 cases); and Orble,
  outside the repository, passes its 47 tests.

### 7. The runtime uses proven types

- [ ] Native tier: keep proven `num` values unboxed and drop guards the
  checker made redundant; start with arithmetic loops.
  - [x] Drop the guards the checks make redundant. The tier works out which
    kinds each IR value is known to hold (`kinds.rs`): a parameter its
    function's entry checks, a constant its own, arithmetic on two numbers
    a number, a comparison a boolean, a join what all its inputs hold. A
    `recur` whose arguments are known to pass the entry checks restarts
    past them, and any other check its value is known to pass emits
    nothing. Typed code paid its entry checks on every iteration: typed
    n-body at 50 million steps took 0.32 s to untyped's 0.29 s, and now
    0.28 s to 0.28 s. Against `c35f26ff` (7 padded PGO rounds): tuned 1.00x,
    hold-outs 1.01x, every workload inside its spread; the suite's typed
    twins run under 7 ms, mostly startup.
  - [x] Keep proven numbers unboxed, in numeric kernels. Checks prove
    `num`, an integer or a float, not which, so the representation is
    chosen when the function runs. A function whose entry checks prove
    every parameter a number, and whose body only computes, compares,
    branches, returns, and recurs, gets a version for each combination of
    integer and float parameters its `recur`s keep, up to 8, with every
    value in a register (`compile/numeric.rs`); the entry, past its checks,
    takes the version its arguments' tags name. What a version cannot
    compute as the general code would (an overflow, a division with a
    remainder, a result that is not finite, a mixed equality) and a thread
    that needs attention write the iteration's parameters back and run it
    again in the general code; an iteration only computes, so the same.
    Typed n-body at 50 million steps: 0.28 s to 0.04 s, against 0.025 s for
    the same loop written in Rust with Slug's checks. The untyped twin,
    whose parameters nothing checks, is unchanged, as is `fib`, whose cost
    is its calls. `tests/conformance/numeric` checks the semantics in every
    combination, and the gate runs it in both tiers. Against `aaf6f069`
    (7 padded PGO rounds): tuned 0.99x, hold-outs 0.98x, `typed-n-body`
    0.94x at the suite's 50,000 steps, nothing slower outside its spread.
  - [x] Calls in kernels. A version may call a function on numbers whose
    result it computes with, taken to be held as the first argument is; a
    call made for what it does, as `println`'s, keeps the function general.
    Every fallback now writes the values the instruction's snapshot names
    to their slots and leaves to the interpreter there, as the general code
    does, so a kernel need not be pure: a call writes them first and is the
    general code's call, a callee that declines or exits leaves as there,
    and a result held otherwise leaves after the call. `fib(35)`: 0.21 s to
    0.19 s, as untyped `fib`, whose `n` is inferred a number; n-body
    unchanged. A call's cost is the call itself.
  - [ ] Unboxed calls between compiled functions: the native tier's own
    plan's step 3. Each version compiled as a function of its own, taking
    and returning numbers in registers, with the context made once, so a
    call skips boxing, the site record, the callee's context, its entry
    checks and dispatch, and the result's slot. `fib(35)` takes 0.19 s to
    the Rust loop's 0.040 s.
  - [ ] Kernels beyond pure arithmetic: list reads, and functions called
    from a kernel.
- [ ] Measure on the `typed-*` twins and on typed versions of Crawl's hot
  functions.
- [ ] Evaluate fixed layouts for records typed code builds, separately.

### 8. Typed libraries and strict modules

- [ ] Type the standard library and shipped clutches; record the
  annotations each needed.

  Surveyed 2026-11-23, from source, over every clutch module and
  `lib/slug`: 756 top-level functions, 282 exported. 87% of parameters
  (1,148 of 1,318) and 77% of results (581 of 756) are annotated, and 237
  exported functions are annotated whole. The unannotated are mostly
  `slug.core/json`'s 55 functions (9 of 143 parameters), `slug.core/test`'s
  results, and the results of Crawl's `game` and `web`, `slug.net.http`, and
  `slug.db.sqlite`'s `transaction`. More of the work is precision: 803 of
  2,858 annotations (28%) are a bare `map` (400 parameters and results),
  `list` (349), or `fn` (28), which check only a value's kind. Records kept
  in maps (Crawl's state, HTTP requests and responses, Mustache contexts)
  want record types, and lists their element types.

  Element types first needed a fix. Entry checks ran again at every
  `recur`, so a `list<num>` accumulator was scanned whole on each
  iteration: building a list of 20,000 took 0.32 s interpreted and 0.82 s
  native, against 0.00 s for a bare `list`. As the annotation-checks spec
  says, a `recur` now checks its arguments where it is, only those the
  checker cannot prove pass their parameters' checks, and a full positional
  one re-enters past the entry checks (a chunk's `recur_entry`, in the VM
  and the native tier). The same build takes 0.00 s in every mode.

  `slug.fmt.json` (2026-11-23): all 55 functions annotated, and an exported
  recursive alias, `Json`, the result of `parse` and `parseStrict`;
  `stringify` takes `any|nil`. Inside the module, a map lookup and an
  optional result needed narrowing (`?? 0`, a `nil` branch). The precise
  result made callers narrow: 5 of the 7 files importing the module, and
  the colony eval's prelude and the mustache harness programs, each use a
  parsed value as a map or list, and now match it to one first. Orble,
  outside the repository, needs the same at `webauthn.slug:59` and its
  feed's `markdown.render(record.body)`; it is left to Orble's agent.
  Found on the way: a list literal ending an `if`'s or `match`'s branch was
  not the tuple an annotation expects (fixed), and narrowing does not
  continue after an early exit, `if (v == nil) { fail() }`, which an `else`
  works around (closed later: a statement of type `never`, as a call to a
  function that only throws, now ends its block as `throw` does, so the
  facts of the `if`'s other branch hold after it; what follows it is
  unreachable and, as after `throw`, not checked).

  The typed parser then ran a deep check of `Json` results at every level of
  a document, quadratic and deep enough to overflow a debug build's stack on
  the 1000-level test, because three things the checker should prove it did
  not, each fixed: a call to a function declared later had an unknown
  result, since only blocks predeclared functions and only as unknown (a
  module's and a block's functions are now predeclared with their annotated
  signatures, which their declarations replace; this closes stage 5's
  forward-reference item for annotated functions); `val [v, j] = pair`
  bound nothing typed (it binds as a match case does); and an empty list or
  map literal in a tuple, `[[], i]`, was a list of unknown elements (it takes
  the element type expected). The parser's results are now proven, and
  checked nowhere.

  The rest of `slug.core` typed next. `slug.test` exports a `Failure` record
  type, which `check` and `runTest` return, and `attempt` returns `{threw:
  bool, value: any|nil}`; the `slug test` runner, itself Slug, checks
  against them. `slug.random` exports a `Generator` record type of its
  functions; since a record type also describes structs, it is not a `map`,
  so Crawl's `rng`, which annotated a generator `map`, now says
  `random.Generator`. `slug.std`'s `get`, `put`, and `remove` are generic over
  `map<K, V>`, `signal.notify` takes `list<str>`, and `slug.string`'s sort
  works on `list<str>`. Three gaps in generics, each worked around:
  - [ ] `m - k` does not accept a key of a type parameter, `k:K`, so
    `remove` takes `k:any|nil`.
  - [ ] A nested function cannot name its enclosing function's type
    parameters (`unknown type T`), so `shuffle`'s helper takes `list`.
  - [ ] A generic function is not assignable to a function type it would
    instantiate to, so `shuffle` (a `Generator` field `fn<list, list>`) is
    not generic.

  `slug.fmt.toml` then, as `slug.fmt.json`: it exports a recursive `Toml`
  type, its readers return typed `[value, position]` pairs, and `parse`
  returns `map<str, Toml>`, since a document is a table. The `slug test`
  runner narrows the manifest's `modules` table and `tests.files` strings.
  Typing it found a checker bug, fixed: a generic call whose type parameter
  was solved to a recursive type, as `keys(table)` on a `map<str, Toml>`,
  overflowed the stack, since looking for functions in the type unfolded it
  without end.
  Then the small clutches and `slug.net.http`. `slug.io.fs` exports `Stat`,
  what `stat` returns; `slug.db.sqlite`'s `transaction` is generic over its
  work's result, and its row helpers type a column's value
  `num|str|bytes|nil`, while `query` still returns `list<map>`: rows typed
  that precisely would make every column read narrow, which Orble does in
  about forty places, so that is left a decision. `slug.net.http` exports
  `Request`, what the server gives a handler and what `body`, `read`,
  `form`, and `multipart` take, and `Options`, what `serve` takes; `form`
  returns `map<str, str>`, as do the router's params. The router keeps its
  request a `map`, since it adds the params with `+`, which a record type,
  since it also describes structs, does not take (open: whether `+` should
  take a record type known to be a map). The body source and reader stay
  maps of functions, private to the module.

  Found on the way, and fixed: a `nil` case did not count toward a match's
  coverage when the other cases were typed, so `match v { nil => 0; n:num =>
  n }` on a `num|nil` was "missing nil". A `nil` case on a value that cannot
  be `nil` is now reported unreachable, as any such case is.

  Then `slug.text.mustache`: its words and output are `list<str>`, its tokens
  and nodes `list<map>` (they are maps of several shapes, told apart by
  `type` and `kind`, and the checker does not narrow a union of record types
  by a field's value), `parse`'s nodes and a section's are `[list<map>,
  num]`, and `render` takes `str|map`, `any|nil`, and `map<str, str>`.
  Typed, it made `crawl-pages` 27% slower: a `list<str>` accumulator passed
  to a helper was walked by the helper's entry check on every call, though
  the caller had proven it, which only `recur` avoided. So calls now do what
  a full `recur` does: a call that names a function (a `val`, or one
  predeclared with every parameter annotated) and gives every parameter
  positionally checks where it is the arguments the checker cannot prove,
  and enters past the entry checks. The compiler marks such a call in the
  packed `CallPositional`'s `b` and `CallGlobal`'s `c`, which older
  artifacts leave 0; the VM starts the frame at `recur_entry`, counting the
  entry for the native tier itself, since the interpreter counts only frames
  at their first instruction (missing that left a third of the hot
  functions uncompiled); and native code takes a `past_checks` flag in its
  context, entering at the re-entry block, or for a numeric kernel where its
  versions are chosen (entering after only the leading kind checks ran a
  kernel-less function's deep checks still). A parameter's `inferred` flag,
  which a failed check's message reports, joined its signature, outside its
  identity and equality. Also found: `out :+ node.text`, with `node.text`
  unknown, made the accumulator unproven, so each `recur` walked it; the
  library appends `toText(node.text)`.

  A/B against the previous commit, PGO, 7 rounds: `crawl-pages` and
  `crawl-crowd` 0.88x, most workloads level, `crawl-game` 1.03x and the
  hold-outs `expression-evaluator` and `text-wrap` 1.02x. Measured again
  on 2026-11-28, after Crawl was typed, as one release binary against the
  same with no call proven, 7 rounds over every workload: `crawl-game`
  1.00x, `expression-evaluator` 1.00x, `text-wrap` 1.01x, no workload
  slower beyond its spread, and `crawl-ticks` 0.91x, `crawl-history`
  0.81x, `crawl-pages` 0.59x, `crawl-crowd` 0.41x; geomean 0.94x tuned,
  0.90x hold-out. The call-site checks no longer cost more than the entry
  checks they replace, which later work that kept typed state proven
  (trusted literals, checked `var`s keeping their type, predeclared
  caches) likely explains. Typed mustache is now within 3% of untyped with native code
  and 1% without, on `crawl-pages`.
  - [ ] Check an append's new element, not the whole list: `out :+ x` with
    `out` proven `list<T>` and `x` unknown could check `x` alone.

  Then `slug.text.markdown`: its row cells, split text, and lines are
  `list<str>`, a block's children `list<num>`, its autolink starts
  `list<num>`, its built nodes `list<map>`, its character sets `map<str,
  bool>`, and its digit and count scans small tuples. Its options stay a
  `map`: the module checks them itself and throws the `markdown.options`
  errors its tests expect, which a typed parameter would replace with a
  check failure. The one quadratic risk found was the pattern above again,
  `flushed :+ built` with `built` possibly an unknown node, fixed with
  `val built:map`. The suite and a 3000-paragraph document render in the
  same time, with the same output, as untyped.
  Then Crawl, by module. `region` exports `Counts` and `Visit`; `empire`
  exports `Empire`, `Faction`, `Traits`, `Leader`, `War`, and `Land`, with
  events left maps, a shape for each kind, and narrow record types for what
  some callers need, `Factions` to tell an event, `Held` to find a holder,
  and `Territories` for a land's record, which an `Empire` and the tests'
  stubs both are; `lore` takes `empire.Empire`; and `game` declares its
  `World`, with `empire: empire.Empire`, starting from an empty one, so
  `world.empire` is a proven `Empire` and the stubs the engine passed for a
  missing empire became `empire.create(0, 0, [])`. The record merge decision
  kept the empire's code as it was but for one computed-key merge.

  Typed, it first ran up to 10% slower, which took finding four things:
  - [x] A `var` assigned an unproven value, which is checked, kept the
    value's unproven type for the code after it, so a following `world =
    world copy {...}` was checked again, deeply, every tick. It takes the
    declared type after the check.
  - [x] A call through an imported module's member, `empire.habitatAt(...)`,
    did not enter past the checks, as a call of a name does. It now does;
    a `foreign` function's calls never do, since the host checks its own
    arguments and answers with its own codes.
  - [x] An alias could not name an imported module's type, `{c:
    region.Counts}`: imports are now bound before aliases resolve.
  - [x] The checker cloned record types whole, so a program whose state is
    a large record type, as `Empire`, compiled a third slower (109 to 145
    ms for `crawl-ticks`, which compiles each run, and was the whole of
    that benchmark's slowdown). Record fields are shared, `Rc`, now.
  - [x] A closure's parameters typed from a generic's signature, as
    `reduce(xs, empire, fn(e, x) { ... })`, were checked on every call, the
    empire deeply, on each element; the season's loops became `recur`s.
    Now a generic function is *parametric* when it calls its function-typed
    parameters only with exactly what they take, never lets them escape
    (any use but a call, a pipe into one, or a `recur` in its own position,
    or a case of a `match` body binding it), and proves its result; a
    function literal given to one, whose other arguments are proven and
    whose result is proven, checks none of its parameters: the function
    passes it only values from those. `slug.std`'s `map`, `filter`,
    `reduce`, `each`, and the like are parametric.
  - [x] `m[k]` was `V|nil` even where `k` came from `keys(m)`, which Crawl
    met six times. Now, for a map named by an immutable binding and
    constant fields, a closure parameter over `keys(m)` given to a generic,
    a `val` bound to `keys(m)`'s element, or `ks[i]` for `val ks =
    keys(m)`, is one of `m`'s keys, and `m[k]` reads `V`.

  With those, typed Crawl runs within 2% of untyped, the rest compile time.

  Then the rest of Crawl: `level` exports `Chunk` and what is in one,
  `Room`, `Thing` (an `Item` lying at a `Spot`), `Monster`, and the
  `Character`s, `Walls`, `Place`, and `Grave`s that settlements and the
  engine add, which `Chunk` lists as `|nil` fields, since a merge sets only
  listed fields and a type lacking a field does not accept a value that has
  it; `town` exports `Settlement`; and `game` exports `Player` and its
  `Entry`, `Menu`, and `Known`, and the shapes its exported functions take
  and give, `Game`, `Snapshot`, `Changes`, `Found`, `Action`, and `Options`.
  `web` types its log, queue, windows, and what it draws a map from; its
  Mustache view models and HTTP requests stay maps, and menu actions stay
  `list`, being `["buy", i]`, `["sell", letter]`, and the like, which want
  an enum. `game.load` takes `any`: a snapshot may predate settlements or
  empires, which it adds. The tests read state loosely, as `val lv:any|nil
  = game.here(id)`, where they reach into nilable fields. Typed, the five
  Crawl workloads run at 0.99x to 1.00x of untyped.

  What typing it found:
  - [x] A list literal took a tuple type only where one was expected of it
    whole: `[[1, 2]]` for a `list<[num, num]>`, `pairs :+ [x, y]`, a map
    literal's values for a `map<str, [str, str]>`, and a tuple field's new
    value in a `copy` were lists, and failed or were checked. They are the
    tuples now. An empty `[]` or `{}` is one of any list or map type
    expected of it, and `xs ?? []` for a `list<T>|nil` is a `list<T>`;
    before, the first was checked and the second widened to `list`.
  - [x] A module's `var` declared below a function that reads it read as
    unknown, so `game`'s caches, `companies` and `crowds`, were checked
    deeply on every read, each player of a crowd once per page: 2% of
    `crawl-crowd`. Annotated values and `var`s are predeclared with their
    types, as functions are.
  - [x] A type named through an import whose module did not compile said
    `unknown module binding`; it names the module now.
  - [x] An empty start gave a generic's type parameter no element type:
    `reduce(xs, [], fn(acc, x) { acc :+ x })` gave a bare `list`, which a
    typed result then checked deeply on each return, so Crawl named typed
    starts. Now, where a generic returns a type parameter for which an
    empty literal is the only argument, and nothing says what the call
    should give, the arguments are checked in two trials: with the start a
    collection of nothing, `list<never>`, which gives what the function
    literal makes of it, and then with that, which the literal must keep.
    The call is then checked as if its result were annotated with it, and
    the empty start counts as proven. A literal that does not keep it, or
    one whose result is unknown, leaves the start bare, as before. It costs
    `crawl-crowd`'s compile about 6%, 160 to 170 ms. Typing these folds
    found two nilable reads in Crawl, `crowd[k]` and `things[k]`; the
    second was over a `task var`, which the keys rule did not cover, so a
    `val` of a `var`'s value no longer keeps the `var`'s declared type and
    is a stable path.
  - [x] A named function passed as a value, as `reduce(people, none,
    insert)`, entered at its checks on every call, where a function literal
    was trusted; the checks were 3% of `crawl-crowd`. Now one given to a
    parametric function, as a literal would be trusted, with one signature
    taking just the values the callee passes it and one of them checked
    deeply, is compiled as a literal that calls it by name past its checks,
    `fn(a, b) { insert(a, b) }`. One whose parameters are checked only by
    kind is passed as it is, since a call through a literal costs more than
    such a check.

  With both, Crawl's hot folds start from `[]` and `{}` again and its web
  front end passes `insert` and `item` by name, and the five Crawl
  workloads run at 0.98x to 1.00x of untyped.
  - [ ] Matching a record's string field does not narrow its others: in
    `match item.kind { "potion" => data.potions[item.type] ... }`, `type`
    stays `num|nil`, since `Item` is one record type whose `type` is
    `num|nil` for every kind. `level.typeOf` takes it out or throws. Saying
    it needs a union of record types each with its own literal `kind`,
    which wants singleton string types, or an enum, whose payload cases a
    match narrows but which would change how Crawl stores items. Left for
    the strict-mode decision of stage 9 (decided 2026-11-27).
  - [x] A function literal was given its parameters' types from the call
    but not its result's, so a list literal it ended with stayed a list:
    `reduce(xs, start, fn(acc, x) { [acc[0] + x, acc[1] + 1] })` for a
    `[num, num]` start failed. A literal whose expected result the call's
    other arguments, or its own expected type, determine now has its last
    value refined to it, as an annotated result would be; Crawl's
    `map(keys(noted ?? {}), fn(k) { [k, rows] })` needs no annotation.
  - [x] `struct<data.Monster>`, a schema named through a module, was not
    accepted; `struct<S>` now finds `S` among an imported module's exports,
    and its check tells that schema from another of the same fields.
    `game.kindOf` says it returns one.
  - A record type is not a `map`, so every bare `map` annotation that met a
    `Chunk` or a `Player` had to say which, test helpers included, and a
    `match` case `x: map` on one became a nil test.
- [x] ~~Specify opt-in strict modules.~~ Decided instead: [strict typing
  only](../decisions/2026-11-28-strict-typing-only.md), one mode, with
  gradual typing removed once the repository is migrated.

### 9. Strict typing only

The [decision](../decisions/2026-11-28-strict-typing-only.md) replaces the
preconditions above as the condition for switching; its path is:

- [x] A strict report: every place in a module the checker cannot type, and
  why, surveyed over the repository. With `SLUG_STRICT_REPORT` naming a
  file, each module the checker accepts appends a JSON line there for each
  finding (`crates/slug-frontend/src/source/semantics/untyped.rs`):
  where an unknown type starts (`unknown`), an unannotated parameter
  inference leaves open (`parameter`, once per function), a bare `list`,
  `map`, `fn`, `struct`, `task`, or `chan` annotation (`bare`), and an
  operation on `any` (`any`). It reads only what the checker recorded.

  Survey, 2026-11-28, `slug report` over every `.slug` file in the
  repository (246 compile; the 15 that do not are fixtures that must fail
  and the four known exceptions), findings counted once per place, after
  function bodies were checked on demand (below):

  | Area | unknown | parameter | bare | any | Total |
  | --- | ---: | ---: | ---: | ---: | ---: |
  | `slug.core` | 14 | 1 | 17 | 2 | 34 |
  | Other clutches | 255 | 66 | 175 | 12 | 508 |
  | Clutch tests | 706 | 125 | 116 | 291 | 1,238 |
  | Eval references | 728 | 408 | 155 | 5 | 1,296 |
  | Benchmarks | 472 | 401 | 44 | 8 | 925 |
  | Elsewhere (`lib`, firmware, docs) | 24 | 13 | 15 | 2 | 54 |

  What it shows, most first:
  1. **Untyped state.** 618 reads of a module value of unknown type,
     mostly an unannotated `var` from an empty literal, as the Crawl eval
     reference's `var state = {}` (196 reads) and its benchmark twin's `g`
     (173); and many of the 1,087 unknown calls are of functions whose
     bodies work on such state, as `say`. Annotating a program's state is
     the largest single migration, as it was for Crawl.
  2. **The tests read state loosely,** through `any` (291) and helpers of
     bare types, as decided when Crawl was typed; they need narrowing, or a
     lighter way to narrow, such as an assertion that narrows.
  3. **The eval references and benchmarks are untyped by design:** agents
     wrote them gradual, and the benchmarks' untyped twins measure
     annotations' cost. Under strict typing both are typed or dropped.
  4. **Bare annotations,** 522, are in the clutches, the tests, and the
     references; each needs its element types or a decision on what a bare
     collection means.
  5. **`slug.core` is nearly clean:** 34 findings.

  The first count read a module value of unknown type as one read before
  its declaration, and so put the order of checking first. Checking
  function bodies on demand, below, fixed what order did cost: 91 findings
  (3,782 to 3,691), a call before its callee's declaration and a module
  value read in a function declared above it.

- [x] Check function bodies on demand: a module's values first, in source
  order, then its functions, each after the module functions it names and
  before anything that names it, with one in mutual recursion seen as
  predeclared. A function's call before its declaration has its result,
  and its body reads a value declared after it as its type. A parameter or
  local of a module function's name is not taken for it. Doing so found an
  annotated `var` widened like an unannotated one, its annotation's tuples
  made lists, so `var c:map<str, list<[str, num]>>` read lists; only an
  unannotated `var` from a literal is widened now.

  Found while building it, both fixed: a binding annotated with a record
  type kept the member bindings of the map literal it was declared from, so `val m = d.m` for `var d:D = {m: {}}` read the empty literal's
  bare `map`, not the field's declared type; and a record literal checked
  against a record type did not refine its fields, so `{m: {}}` for
  `{m: map<str, num>}` was checked.
- [x] Settle the decision's open questions: a bare collection holds
  `any|nil`, an interactive session is typed as a growing module with the
  host's names typed by its contract, `must` and `assertType` narrow, the
  evaluation references are typed, and the untyped benchmark twins go at
  the switch.
- [x] `must` (`slug.std`) and `assertType` (`slug.test`). `assertType<T>`
  is an ordinary generic, `fn<T>(value:any|nil):T { value }`: a generic
  may give back `any` as a type parameter, which leaves its result
  unproven, so each call checks it against the type it names. A record
  type may now be a type argument; the parser's look ahead for one did not
  take braces or colons.
- [ ] [Literal types and tagged unions](../decisions/2026-11-28-literal-types-and-tagged-unions.md),
  decided: string literal types, and unions of records and tuples narrowed
  by a field or element, for tagged data, Crawl's items, events, and menu
  actions among it, which also covers lists of differing shapes.
  - [x] The type form, `Type::Text`, assignable to `str`; a literal of it
    where one is expected, through the same refinement that makes a list
    literal a tuple, extended to arguments with a known parameter type, a
    tuple's elements, and the members of a union of tuples or records;
    widened to `str` in operations; checked at run time by a new match
    constraint, `MatchType::Text`, which artifacts encode as kind 22; and a
    diagnostic, where a `str` meets a literal type, of when a string is one.
  - [x] Narrowing by a field or element, in `==` and `!=` (`tag_narrowing`
    beside nil tests), the cases of a `match` over a tag, and map and list
    patterns (`pattern_members`); a string literal case covers its literal
    where the subject lists it, so a match over a tag or a literal union is
    exhaustive with a case for each; and a field every member of a union of
    records lists reads as the union of their types for it.
  - [x] Exhaustiveness of a match over a union by its patterns, as
    `{kind: "potion", type: t}` and `{kind: "gold", amount}` with no `_`: a
    union of tagged records or tuples is a closed type, and a pattern of a
    tag and bindings covers the members it may match.
  - [x] Crawl's items: `level.Item` is a union of six kinds, `level.typeOf`
    is gone, and the engine and towns read a kind's fields where they test
    it. The sites that assumed a kind, the worn armour, the wielded weapon,
    and the enchanted or quaffed item, test it now. Two gaps found and
    fixed: a function's result refined a tuple literal through `if`,
    `match`, and block tails but not a record or string literal; and an
    export a module lacked, `level.typeOf` once removed, read as `nil`
    rather than an error. A `||` of two tag tests narrows nothing, so
    `stacks` became a match.
  - [x] Crawl's menu actions: `Act`, a union of tuples. Typing them found
    that an expected type did not reach a call in a record field, as a
    menu's `entries: map(...)`: only a declaration's annotation gave a call
    its result. Now `expect_down` gives a declaration's, a declared
    result's, and a function literal's expected type to the calls,
    function literals, and literals that make the value; an argument's
    parameter type gives it only to literals, since `len`'s
    `str|bytes|list|map` seeded a fold with the whole union.
  - [x] Crawl's empire events: `empire.Event`, a union of seventeen record
    types by `kind`, the player's deeds by `deed` within it. Findings:
    - `note` added `step` and the leader to a partial event; a literal
      checked against the union must be whole, so callers give `step`, and
      `note` adds the leader by narrowing to factions' events and merging,
      which needed `+` on a union of records.
    - A field only some members list reads as unknown, soundly, since a
      record value may carry more: `clause` and lore read each kind's
      fields in its case, and lore collects sieges and deaths with
      `reduce` and a match to get lists of `Siege` and `Death`.
    - A match's last tag case kept its unnarrowed type when one member was
      left, as `"weakened"` after `"slew"`; `tag_split` now treats a lone
      record or tuple as a union of one.
    - An unknown field, as `at: front[0]` from a bare `list` result, stops
      a literal refining to a member; typing `border` fixed it.
    - An inner function cannot name its outer function's type parameter,
      as `draw`'s `pick` returning `T`; its result is inferred.
    - Checking slowed from 0.14s to 0.27s on Crawl: annotations re-resolved
      and generic calls re-substituted the event union, rebuilding and
      renormalizing it each time. Skipping unions with nothing to change,
      and the coverage test for members with distinct tags, brought it to
      0.16s. The A/B against the untyped events is 1.00x to 1.09x; what
      remains is mostly checking time, in union sort keys and
      `CallableSignature::identity`, which formats whole signatures.
    - A module whose native library is missing compiles with its types
      unknown, so the error surfaces far away, as a literal in `level.slug`
      that does not refine.
- [x] Close the other gaps it shows: typed HTTP, Mustache, and SQLite
  boundaries (2026-11-29).
  - SQLite rows are typed at the call, the user's choice: `query` is
    `fn<T>(...):list<T>`, its rows passed through a private `fn<T>(rows:any|nil):T`,
    so its result is unproven and the caller checks the rows against the
    row type it gives, once, as they arrive. Doing so found that a generic
    result made by an unproven generic call was treated as proven, so a
    wrong row passed silently: such a call now marks its enclosing
    function's result unproven. A call with no expected row type leaves
    `T` unknown, which the report lists and the switch rejects.
  - HTTP exports `Response`, `Answer`, `Handler`, and `Route`; `normalize`
    checks only what a type cannot, a status's range and header syntax.
    The router's note was stale: a merge sets a listed field, so its
    request is a `Request`. Typing the routes gives a route's function
    literal a `Request` parameter, so code that passes it on as `map`
    fails: Crawl's web was retyped, and Orble's `routes.slug` and
    `auth.slug` (five `request:map`) need the same.
  - Mustache's tokens and nodes are tagged unions, `Token` and a recursive
    `Node`, and `parse` returns `Template`. Its data was first a recursive
    `Data = nil|bool|num|str|list<Data>|map<str, Data>`, but a bare-`map`
    view model was then deep-checked on every render: `crawl-pages` and
    `crawl-crowd` ran 1.36x, with 23% of the time in `matches_type_in`. A
    record-typed view model would not be a `map<str, Data>` either, since
    a record type also describes structs. So `render` takes `any|nil`, the
    top type, and reads it only by matching, which is strict as it is.
    That found `:+` dropping a list's element type for an `any` value it
    accepts, and the report counting the stored value as an operation on
    `any`. Mustache's report is now empty.
  - The A/B against the boundaries untyped: 0.98x to 1.01x for the Crawl
    workloads and `http-server`.
  - Open, and older than this: `slug report modules/sqlite.slug`, with
    `sqlite.slug` as the entry, fails with "expected sqlite.Database, got
    sqlite.Database". It and `statement` import each other, and the entry's
    own resource does not match the one `statement` sees. Imported, as
    every program imports it, it compiles.
  - The Orble check here compiled each file alone, which does not resolve
    Orble's imports: 17 of 33 files failed in both trees, hiding that
    Orble's entry, `make report`, does not compile at HEAD either:
    `orble.webauthn` passes `slug.fmt.json`'s `Json` result to a `map`.
    Check Orble with `slug report src/main.slug` and `slug tests/all.slug`
    from its root.
- [ ] Migrate the standard library, clutches, eval projects, tests, and
  agent guides until the report is empty.
  - Surveyed 2026-11-29 over every tracked `.slug` file but the eval
    results, each reported as the entry with its absolute path: 3,931
    findings, 2,189 unknown, 962 inferred parameters, 464 bare annotations,
    316 operations on `any`. By area: eval projects 1,082, benchmarks 907
    (the untyped twins, which stay until the switch), Crawl's tests 792,
    eval tasks 197, Crawl 183, `slug.core`'s tests 135, `slug.text.markdown`
    134, library code in all 445.
  - First batch, the core library and small clutches (2026-11-29): library
    findings 445 to 378, all 3,931 to 3,775. What it needed of the
    language:
    - `select` was unknown in every form: 14 findings, in `slug.channel`,
      `slug.net.tcp`, and the timers. Its cases are now typed.
    - Foreign results with `out` parameters had to be `list`, so 24 native
      calls gave unknown elements; the manifest says their shape, so they
      are now tuples the loader checks. A NULL pointer is `nil`, so each
      site narrows: the empty text or bytes it means, `?? ""`, or a match
      on the handle. `sqlite.prepare` returned a `nil` statement for SQL of
      only comments, now an error.
    - An inner function could not name its enclosing function's type
      parameter; now it can, as a fixed type.
    - `m - k` did not take a key of type `K`.
    - Typed `select` found `tcp`'s timeout matches leaving `num|str`, and
      made a conformance fixture's `_` case unreachable.
  - Left open by the batch, and then filled (2026-11-29), except where
    noted:
    - [x] `slug.io.fs`'s I/O replies, told apart by numeric tags: whole
      numbers are now literal types (the literal types decision, amended),
      and each operation's reply is a union of tuples, as `[0, str]|[1]|
      Failure`, passed through a generic `wait` so its caller checks it.
      Listings and watch batches, of any length, read their tails as
      `list<str>`, checked. Doing so found that `match r[0]` on a union of
      tuples never narrowed, for string tags either: a constant index into
      a union of tuples now reads their elements there. And the loader
      split a parameter's `chan<list<any|nil>>` at its inner `|`.
    - [x] The test runners read `describe`, now declared with its result's
      record type beside `int` and `stacktrace`. `main(args:list<str>)` is
      now an entrypoint, which the runner wanted.
    - [x] A typed binding inside a list or map pattern, as `[true, c: str]`:
      `Pattern::Typed`, lowered to the VM's nested `Constrained`, the type
      recorded by the colon's span.
    - [ ] A record field cannot hold a generic function, so
      `slug.random.Generator`'s `pick` and `shuffle` stay
      `fn<any|nil, list<any|nil>>`.
    - `json.Options` as a record: until the switch, an untyped caller's
      unknown option is no longer reported, since a record accepts extra
      fields.
    - Compiling a program checks only the functions it reaches; a module's
      unreached ones are checked when it is the entry. Run the per-file
      scan, not just the suites, after a library change.
  - The larger libraries (2026-11-29): `slug.text.markdown` 134 to 0,
    Crawl's modules 168 to 0, `slug.net.http`'s internals 40 to 1 (a `recv`
    of a `chan<any|nil>`). Library code in all 378 to 12: the test runners'
    reflective calls, the SQLite module's import of its statement module
    when it runs, and that `recv`. The repository's findings are 3,931 to
    3,314. What they needed:
    - Record types are closed both ways between types: a record type is
      assignable to another only with the same fields, an optional one
      included, since a struct may lack it. So markdown's block tree, inline
      tree, and the renderer's nodes, which share code, share one node type,
      `Raw`, listing every field, rather than three that differ.
    - The parsers keep nodes in maps by id and set fields with `set(id,
      fields:map)`. A record type for the fields set would let `nil` into a
      field that may not be, so each site merges a literal, `put(id,
      block(id) + {count: 1})`, which is sound.
    - `return` was the type of what it returns where it was written, so `nil
      => return x` left a match's result `nil`: it is `never` now.
    - A call of a function-valued field, as `drawing().below(n)` through a
      `random.Generator`, was unknown: typing it found `random.Generator`'s
      untyped `pick` and `shuffle` reaching Crawl as `any|nil`, now narrowed
      by a cast its callers check. Checks are kept by the span an expression
      starts at, so `seer()(x, y)` checked its inner call against the outer
      one's result: a call of a call's result is not checked.
    - Destructuring a type alias from an import compiled and failed when it
      ran, since a type has no value: now a compile error, and markdown's
      modules name the types through the module, `markup.Raw`.
    - Options records: markdown's three, Crawl's `ServeOptions`. A record
      cannot reject unknown keys at run time, and `nil` is absent, so
      `{links: nil}` and `{maxBytes: nil}` are defaults now.
    - Markdown's suite, CommonMark and GFM spec examples included, runs at
      1.01x of HEAD.
  - Decided 2026-11-30: record types keep width subtyping and keep
    describing structs; shared-shape code uses one wide type, as markdown's
    `Raw` does. The reason a record type cannot pass where another lists an
    optional field it lacks is width subtyping, not structs: a value typed
    `{x}` may hold a `y` of any type, so a missing field reads as unknown,
    not `nil`. A survey with each rule switched off, compiled over every
    file, found both in idiomatic use. Without width subtyping, a
    `Settlement` passed as `{cx, cy}`, a `Thing` as `{x, y}`, a `Tag` as
    `{arguments}`, and a markdown node as `{sourceStart, sourceEnd}` fail;
    with records describing maps only, `data.slug`'s `ItemKind` structs
    passed as `list<{weight: num}>` and markdown's `Position` and `Span`,
    record aliases with struct constructors, fail. So making records
    maps-only would break deliberate uses and still not let markdown's three
    shapes share fields. The planned answer, if a second program needs it:
    opt-in exact record types, `{| x: num |}` as exact map patterns are
    written, which have exactly their fields, are assignable to a record
    type whose extra fields are optional, and are what literals are.
  - [x] A checked conversion, `value as Type` (decided and implemented
    2026-11-30, docs/decisions/2026-11-30-checked-as-conversion.md),
    replacing the private `fn<T>(v:any|nil):T { v }` helpers, which checked
    only through the caller's check of an unproven generic result and
    checked nothing when the type argument was not inferred. It lowers to a
    call of a builtin identity with the type as its type argument, which
    keeps that mechanism and states it. Implementing it found that an
    unproven result of a bare type parameter, as `value as T`, returned
    before marking its function's result unproven, since a bare `T` accepts
    every value; and that the compiler applied only `CallResult` checks at
    calls.
  - The test suites (2026-11-30): Crawl's 758 findings, `slug.core`'s 100,
    and `slug.text.markdown`'s 39 to one, a bare `list` `slug.core`'s
    string test keeps to test the runtime check it leaves. The tests had
    read state through `any`: snapshots, chunks, and players are now their
    types, with `must` where a lookup may be `nil`, and a test helper's
    bare `list` or `map` result its element's type. `as` is where a test
    builds or reads data outside the type system: an event from parts, a
    thrown error's fields (`assertThrows` gives `any|nil`, as anything can
    be thrown), the spec examples' JSON, a streamed event's data. Typing
    the reads exposed what the loose ones hid: a stream's `recv` with a
    timeout may give `nil`, and optional chunk fields, `walls`, `up`,
    `characters`, were read as present. What it found of the language:
    - A filter by tag did not narrow: `filter(annals, fn(a) { a.kind ==
      "war" })` was still a `list<Event>`, so the tests converted it, `as
      list<Fought>`. Now `slug.std`'s `filter` and `find` narrow by their
      predicate (decided 2026-11-30): the checker binds the predicate's
      parameter to the element type, takes what its body, holding, narrows
      it to, as an `if` would, and narrows the result to that. It knows the
      two by what they do, marked where `slug.std` is imported, since a
      function of their type, `fn<T>(list<T>, fn<bool, T>):list<T>`, may as
      well give what its predicate fails; a local `filter` narrows nothing.
  - The evaluation's references and task solutions (2026-12-01): 1,285
    findings to 108, every one of them in what agents are given, which is
    left as it is for now, since changing it changes the evaluation: the colony
    workspace (87), the HTTP project's grading server (5), and the review
    fixtures (15); and one in tiny, an unknown `match` result, since fixed:
    a bare kind case, `l:list`, bound a list of anything rather than the
    subject's `list<Value>`, and an intersection did not unfold a recursive
    type. Every
    reference passes its cases. The mustache reference is now the typed
    `slug.text.mustache` module, of which it was the origin; json took
    `slug.fmt.json`'s annotations function by function. What it found:
    - `cfg` had no type, so every task's input was unknown. It is now
      `fn<T>(key:str, fallback:T):T`, its result widened as a `var`'s and
      checked where it is called, so a configured value of the wrong type
      throws there, naming the configured value.
    - Function types compared by equality, so a handler `fn(r) { "ok" }`
      did not serve as a `fn<any|nil, Request>`. Done, as above.
    - A bare kind case, `l:list`, left every list in the cases after it,
      as a bare `list` did not meet `list<Value>`.
    - A record pattern's bindings were untyped when the subject's union had
      a member that is not a record, as `num|{kind: "a", xs: list<str>}`:
      the pattern was taken to maybe match the `num`.
    - An alias cycle through several aliases was refused unless its last
      reference was guarded, so `type Stmt = Block|...` with `type Block =
      {body: list<Stmt>}` failed; and a field read on a union with a
      recursive member failed.
    - Checking slows badly with mutually recursive types: tiny's syntax
      tree and values, `Value -> Closure -> Block -> Stmt -> Expr` and
      `Scope -> Value`, took 7.2s to check, as each comparison unfolds a
      recursive type by copying it whole. Caching top-level assignability
      of such pairs halved it to 3.5s; caching unfoldings, keyed by the
      type, made it slower, as hashing the type cost more than unfolding.
      Fixed 2026-12-01 by structural sharing: a recursive type's body is an
      `Rc`, unfolding rebuilds only the paths to its recursion variable and
      shares the rest, and each body's unfolding is cached by its address,
      which the shared bodies inside an unfolding keep for the types in it.
      Tiny now checks in 0.28s; both caches are cleared as each analysis
      starts.
    - The graded cases are programs written for gradual typing: they read
      `jobs.run(...)["job-3"].value`, `json.parse(text).a`, and the like
      without narrowing. A reference whose public result is precise fails
      to compile them, so those results stay `any|nil` or `map<str,
      any|nil>`, with a comment saying why. Migrated 2026-12-01 (jobs 107
      findings, colony 32, tiny 13, json 1, the HTTP grading server 5, to
      none): decided with the user, a grader treats the module under test
      as the agent's, whose types it does not assume. A callback it passes
      takes `any|nil` and reads it with `as`, which conforms to whatever
      parameter type the agent declares, as function parameters are
      contravariant; what the module gives is converted with `as` to the
      shape the task specifies. Every case passes against the typed
      references and against the untyped ones from before their migration;
      colony's workspace fails the same four `forks` cases as before. The
      task specifications, which agents see, are unchanged. Colony's
      reference's `start`, `tick`, and `run` now declare `nil` results.
  - What agents are given (2026-12-03, decided with the user): typed
    before the switch, at which it would stop compiling. Colony's workspace
    (87 findings to none), whose cases regenerate byte for byte from it and
    which still passes the same 66 of 70; the review fixtures (15 to one),
    whose answers are unchanged. The one left was 05's dynamic import:
    `import(library)` with a computed name has no static types. Decided
    with the user (docs/decisions/2026-12-04-computed-imports-under-strict-typing-superseded.md):
    a computed import is a `map<str, any|nil>`, its members converted with
    `as`; static imports only stays open, as nothing uses the feature.
    Superseded 2026-12-06: a computed import names the exports it uses,
    `import<{map: fn<...>}>(library)`, checked by their static types when it
    runs (docs/decisions/2026-12-06-interface-checked-computed-imports.md).
  - [x] Trusted types are proven or checked
    (docs/decisions/2026-12-07-trusted-types-proven-or-checked.md): `as`
    only to checkable types (no `fn<...>`, channel ends, `task<T>`, or type
    parameter); `foreign` results checked in full; `chan()` returns a
    `[sink<T>, source<T>]` pair; host sends checked at the producer; then the
    result, receive, and await checks and the parametricity analysis go. Bare
    `fn` stays callable, so the checked entry stays; a call through one, or
    with a spread, refuses a function with a parameter no entry check can
    establish.
  - [ ] Later, if a user-written function needs to narrow by a predicate:
    type guards, as TypeScript's `x is S`. A function type would say what
    its predicate narrows to, `filter = fn<T, S:T>(xs:list<T>, f:fn<is S,
    T>):list<S>`, and a guard would be inferred from a function literal, as
    the checker now does for `filter`. Sound typing cannot trust a written
    guard, as TypeScript does, so guards are only inferred, and a function
    declaring one must be proven to give only what passed it: calling a
    guard narrows its argument where it holds. It needs a subtype bound,
    `S:T`, beyond the bounded generics planned, and a choice of one-sided
    guards (true means `S`), which `filter` needs, or two-sided, which
    `partition` and `reject` need. `filter` and `find` would then declare
    their guards in place of being known, with nothing changed for their
    callers. The trigger is the one for exact record types: a second
    program that needs it.
    - A literal-key read of a declared map, `m["a"]`, was unknown: the map
      literal's member binding, which says nothing of its value, stood in
      for the read. Fixed.
    - The report counted the enum read through a module, `store.StoreError`
      in `store.StoreError.Missing`, as unknown, though its case is typed.
      Fixed.
    - The spec runner indexes two kinds of example by number, a use for
      bounded generics, `fn<T:{example: num}>`; it takes a key function
      instead.
  - [x] Bounded generics, implemented 2026-12-01
    (docs/decisions/2026-12-01-bounded-generics.md), as agreed below.
    Crawl's empire uses one for `withLeader`, and the markdown spec runner
    for `byExample`.
  - [x] Planned next feature, before exact types (agreed 2026-11-30):
    bounded generics, `fn<T:{x: num}>(p:T):T`. Width subtyping loses a
    record's own type through a function that returns it: `shift(p:{x:
    num}):{x: num}` given a `Settlement` gives a `{x: num}`. A bound keeps
    it: the body may read `p.x`, since every `T` has one, and the caller
    gets its own type back. Bound fields are invariant, as Java's fields
    are: `T:{x: num}` means `T` has an `x` of exactly `num` and any other
    fields. Depth subtyping would otherwise make `p + {x: p.x + 1}` unsound
    for a `T` of `{x: 0}`, now that whole numbers are literal types. So a
    `Settlement` qualifies and a `{x: 0}` does not; in the body, setting a
    bound field to a value of its type keeps a `T`, and fields the bound
    does not list can be neither read nor set. It would let the empire's
    `note` be `fn<E:{leader: str|nil}>(...)`, replacing the member-by-member
    union merges, and serves the "take a record, return it changed" helpers
    the remaining migration may find. Row polymorphism, `{x: num, ...R}`,
    is the heavier alternative, which can also say "the same record with a
    field added"; not planned. Needs a decision record and a spec section.
- [ ] Run the agent evaluation projects, to check the diagnostics let agents
  finish them. Strict typing is previewed with `SLUG_STRICT=1` (2026-12-04):
  the first strict report finding in a module is a compile error, under
  `untyped_parameter`, `untyped_value`, or `unnarrowed_any`, and a bare
  collection annotation holds values of any type, as decided, rather than
  being an error; a bare kind in a match stays a kind test. The harness's
  `strict` arm is `fixes` with it, for agents and grading alike. A first
  Codex pilot was invalid, as the user's shell setup made agents bypass the
  harness's `slug`; the harness now isolates agents' environment. The
  second (`codex-strict-pilot-2`) passed every case of jobs, json, and tiny,
  with about 1.5 to 2 times the turns of `fixes` runs and many more failed
  runs. Most strict errors were misplaced: a test file importing a module
  that no longer compiled was told what the module's function returns has
  no type, at the call, rather than the module's own error. Fixed: such an
  import is now reported where it is imported, with the module's error; a
  module member of unknown type, and an operator, are named as written; and
  a mismatch whose value is of any type says how to narrow it.
  A third pilot (`codex-strict-pilot-3`) roughly halved failed runs. It
  showed that what a `defer onerror` handler bound had no type, so
  `err.type` passed strict typing unchecked, and agents converted it with
  `as struct<Error>`, which throws for the runtime's errors, which are maps.
  Decided (2026-12-04): the binding is `any|nil`, honestly, and is narrowed
  by matching its shape; it takes no annotation, as a type there could only
  be a filter, and the handlers in the repository filter by value, not by
  type. What a list or map pattern binds of an `any|nil` is `any|nil` too,
  where it was unknown; the handlers that read the caught value directly
  (graders, references, conformance tests, `slug.test`, `slug.net.http`)
  now match it. A fourth pilot (`codex-strict-pilot-4`): every handler agents
  wrote matched the caught error by shape. Tiny's agent still met "this
  match has no type": a union kept an empty literal's bare `list` beside a
  `list<any|nil>`, as it sorts first. Under strict typing a `match` or `if`
  now joins such branches at the known kind, which uncovered literals
  widened where nothing expected their type in Crawl's menus and wares and
  in the mustache graders; they are annotated or converted. Two agents
  wrote `:never` for functions that always throw; held for now, then added
  (2026-12-05): `never` resolves to the checker's existing type of no value,
  so a `:never` function's body must not complete, a call to one already
  ended its block, and its runtime check rejects every value. In an
  `onerror` handler, a non-exhaustive match over the caught value now
  suggests `_ => throw err` rather than `_ => nil`.
  Proposed (2026-12-04): every match exhaustive, whatever its subject's
  type, with `_ => nil` for an intended fallthrough, list and tuple
  coverage, and the runtime `match` error for an unmatched match
  (docs/decisions/2026-12-04-exhaustive-matches.md). The user agreed it is
  the language's behaviour, not an option. Step 1, structural coverage
  (`semantics/coverage.rs`, pattern-matrix usefulness), is done: it flags
  no case in the repository as unreachable, adds no compile time, and
  leaves 33 open matches that may fall through, 27 of unknown subject type
  and 3 distinct typed ones (Crawl's `choose` and `paginate` results, lists
  that are pairs). Step 2, the compile error for every subject type, is
  done: those three are typed as pairs; subjects of unknown type are exempt
  until typed, which the switch ends; and seven test programs that relied
  on the fallthrough say what they mean. Step 3, the runtime `match` error,
  is done; no test, clutch suite, reference, or benchmark reached it.
  Steps 4 and 5, the migration (done with step 2) and the documentation,
  are done: the decision is implemented. Every
  reference and grader passes under it, and every library module compiles
  under it but `slug.db.sqlite` and its importers: `sqlite` and `statement`
  import each other, and a module in a cycle has no types where the other
  is checked. Typing an import cycle, by declaring each module's exported
  signatures before checking the bodies, is left for later; the switch
  needs it. Done (2026-12-05): an import that cycles back to a module being
  checked gets its interface (`interface_with_imports`: its type, schema,
  and foreign declarations checked, every other export as predeclared from
  its annotations, no body checked, only its top-level imports resolved),
  and a second cycle through a module whose interface is being made still
  gets none. It uncovered two things the cycle hid: a spread after fixed
  arguments into a variadic left a generic result unknown (fixed), and a
  module's `close` was predeclared as the builtin. Under strict typing every
  library module now compiles, Crawl's store too; Crawl's web module stops
  next at `slug.net.http`'s `Answer` body, a bare `chan`, which is
  `chan<any|nil>` and so rejects the `chan<str>` Crawl streams, as channels
  are invariant. Decided (2026-12-05): the body is `chan<str|bytes>`, as
  the module's docs describe it; a union of channel types would need a
  generic call checked once per member of a union argument. Crawl's
  streams are `chan<str|bytes>`, and its web module compiles under strict
  typing. The six clutch test files that did not compile under strict
  typing (core's string tests, fs, secure, tcp, http, mustache) are typed:
  every clutch suite passes under it, 662 tests. What else fails under strict typing
  (2026-12-05): 50 of 265 Slug files and 283 of 1089 Rust tests, nearly
  all untyped programs; the test runner's discovery type was the one API
  gap (fixed). The source benchmarks are typed, which found three checker
  gaps, fixed: struct schemas could not be recursive, struct field
  patterns did not count towards coverage, and an assigned list literal
  was not read as its variable's tuple type. Two more are noted:
  `slug.std`'s `flatMap` gives `list<any|nil>`, as it accepts a function
  giving one value, and indexing a union of list types loses its
  elements' common fields. The untyped `n-body` and `spectral-norm` are
  now identical to their `typed-` twins, which could go. The conformance corpus
  is typed too; its runner cleared `SLUG_STRICT` with the rest of the
  environment, so it now passes it on. It found a module used as a value
  untyped under strict typing, now `map<str, any|nil>`. The Rust tests' Slug
  programs are being typed: of 284 failing under strict typing, the tests
  of gradual typing itself are marked `gradual_only!()` (user decision,
  2026-12-05), ending under `SLUG_STRICT=1`, so the switch deletes exactly
  those; the rest are annotated, or reach a runtime check through `as`.
  Six more checker gaps found on the way are fixed (changelog). The CLI suite passes
  under strict typing (438 tests). Notes for the switch: four tests of
  in-place updates' value semantics (`modules.rs`) mix typed updates with
  failures only an untyped value reaches, and are gradual-only; their
  typed halves need tests of their own. When a generic call's type
  parameter cannot be inferred, as `channel.recv(chan(1))`, the strict
  report says the callee has no type, where the argument's type is what
  is missing. Every Rust test passes under strict typing (1100 or so),
  as under gradual typing; the tests to delete at the switch are those that
  begin `gradual_only!()`. Also for the switch: the native tier's
  `every_chunk_of_the_repository_sources_lifts_and_checks` compiles sources
  without a resolver, which under strict typing leaves 26 of 186 with types
  (its floor of 100 is relaxed under the preview), so it needs a resolver;
  and tests that build programs on host functions the test registers
  convert their results, `make_channel(1) as chan<num>`, where an embedder
  would declare them.
- [ ] Switch: what the report lists is a source error, and the gradual
  machinery goes.
  Started (2026-12-05): step 1, strict typing is the only typing. The
  checker's `strict_typing()` is always true, the strict report always
  enforces (after the compiler, so its errors come first), the
  `gradual_only!()` tests are deleted (45, and the gradual tails of 5
  more), and `SLUG_STRICT`, `SLUG_STRICT_REPORT`, the fixture runner's
  forwarding, and the eval harness's preview go. The native tier's lift of
  the repository's sources resolves imports and the builtin contract (174
  of 186 compile). Next: the gradual machinery (inferred parameter
  requirements and alternatives, boundary checks of unproven values,
  `unknown`), then the specification and agent guides. Step 2 (2026-12-05): `Unknown` stays as the checker's
  internal could-not-type marker, which the strict report turns into
  `untyped_parameter` and `untyped_value` (user decision); the gradual
  branches go, and the inferred overload alternatives (about 1200 lines),
  which only gave untyped parameters several families. Inference of a
  parameter's one type from its uses stays, with `nil` from a nil test.
  Part 3: an argument of type `any` is checked as any other (it reached a
  parameter by a runtime check, and a generic call's type parameter given
  one was left open, so its result could be bound to anything). Only
  `unknown`, which the strict report reports where it starts, still passes
  unchecked, so the checker reports one error rather than a cascade. A tally
  of every boundary check the repository's sources record found two more
  holes and some waste: an unannotated `var x = []` gave what was read from
  it no type, unreported (now `untyped_value`, 12 declarations annotated);
  `{}` passed for any record (now only one whose fields may be `nil`, which
  found `{} + {type: k}` was not typed as the record); empty literals, case
  constructions (an undetermined type argument is now `never`), and generic
  struct fields (checked against the unsubstituted parameter) were checked
  when they ran. What remains checked is entry checks, schema field checks
  for a schema known only when it runs, call results through function
  values, `foreign` results, conversions, and `cfg` reads, plus three
  arguments of a recursive union type in `tiny.slug` that the proof of
  recursive types does not prove. Operations on `any` are still rejected by
  the strict report, not the checker, which keeps its `narrow first`
  message. Step 3 (2026-12-05): the leftovers and the documentation. A
  `recur` argument was never checked statically, only when it ran; it is
  now checked as a call's, a literal against what its parameter wants, which
  also proves the three `tiny.slug` arguments. A generic mismatch names a
  type parameter nothing determined (`list<T>`, not `list<unknown>`), and a
  read of an unannotated schema field asks for the field's annotation. The
  specification drops the inferred alternatives and what "remains dynamic";
  the annotation checks page, the language pages, and the agent guides
  describe strict typing; the decision is marked implemented; the untyped
  benchmark twins go. Step 4's follow-ups (2026-12-05): the in-place update tests' typed
  halves are tests again, failing their updates in ways typed code can (a
  byte out of range, a field the struct lacks, an operand that throws); and
  a generic call that leaves a type parameter of its result open is
  reported at the call, naming the parameter, where the strict report
  blamed the binding or the callee. That found seven untyped channels,
  `chan(n)` with nothing to say what they carry. Pilot 5 (2026-12-06), one Codex
  run of Tiny on the strict arm after the switch: passed, score 1.00, 18
  turns, 194 s, 4 of 8 `slug` runs failed, each traced: two runs to clear
  `|` match alternatives one at a time (now one diagnostic fixes all), an
  `unnarrowed_any` on `"" + value`, which string concatenation never needed
  (now accepted), and the agent's own test failing on a keyword table
  written `{true: true}`, whose keys are booleans (the agent guide now says
  so).

## Risks

- **Boundary cost.** Deep collection checks on large values crossing often
  could cost more than they save. The checked-element summary and stage 6's
  measurements bound this before the native tier depends on it.
- **Breaking wrong annotations.** Programs with incorrect annotations that
  happened to work will fail at the annotation. Stage 6 measures and fixes
  the repository's own first.
- **Agent friction.** More type errors cost agents attempts. Diagnostics with
  expected and actual types, and fixes, are a precondition, not a follow-up.
- **Specification size.** Generics, records, and variants add rules agents
  must learn; the spec's size is itself a design constraint
  ([agent-facing direction](agent-facing-direction.md)).
- **Two semantics during the transition.** Gradual code checks at boundaries
  and strict code would not; the tests must cover both until one remains.

## Decisions so far

Taken on 2026-11-22 and recorded in stage 0's decision records:

- **No dynamic source type.** Unannotated code is the dynamic part during
  the gradual phase; under strict typing, unknown data is `any|nil`,
  narrowed before use.
- **An annotation is accurate and complete.** An annotated place whose
  inferred type is wider than the annotation is a source error; only parts
  coming from unannotated code are checked at run time.
- **Record types have no optional fields.** `field: T|nil` covers absence,
  as for any nilable value, and only string keys name fields.
- **Enum payloads are braced named fields,** `Ok { value: T }`, consistent
  with struct construction. Positional payloads are revisited after a clutch
  is typed with `Result`.
- **Recursive aliases** are allowed when contractive and regular; nominal
  structs and enums may always refer to themselves.

## Open questions

- What annotation density makes strict typing acceptable, and how is it
  measured fairly?
