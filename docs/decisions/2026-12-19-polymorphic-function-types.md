# Polymorphic function types

## Status

Accepted on 2026-12-19, and implemented, stages 0 to 6, in one change; the
notes under "As implemented" record where the work refined this. The design follows a throwaway
spike, not merged: it showed the approach works, and listed what a real
version needs, which is what the staging below is. It builds on
[bounded generics](2026-12-01-bounded-generics.md) and
[trusted types, proven or checked](2026-12-07-trusted-types-proven-or-checked.md).

It also respells every function type, as the first stage: the spike showed
that a type with type parameters cannot be told from one without by the
spelling `fn<result, params>`.

## Context

A generic function's type parameters belong to the function, not to a type.
`fn<T>(xs:list<T>):T` is generic as a declaration, and a call infers `T` afresh
each time. As soon as it is stored in a record, passed as an argument, or
returned, it is a monotype, `fn(list<T0>):T0`, and a use of it that needs `T`
to differ gets `any|nil`:

```slug
type Generator = {pick: fn(list<any|nil>):any|nil}   // the type of slug.random today
val xs:list<Entry> = rng.shuffle(entries)            // list<any|nil>: a cast, at every use
```

The Engineering Adventure feedback (item 16) hit this with `slug.random`:
`rng.shuffle(catalogue)` gave a bare `list`, and the next `map(fn(c) {
c.name })` failed with "parameter `c` has no type". Declaring `shuffle =
fn<T>(...)` inside the record does not help, because the record's field type
cannot say "for any `T`".

A record of generic functions is a natural shape for a module-like value, so
this is a gap in the language, not in `slug.random`. A generic alias such as
`type Generator<T> = {...}` ties one generator to one element type, and
top-level functions, `random.shuffle(rng, items)`, work today but give a
different shape to every module-like value.

The spelling of a function type is in the way. Today it is `fn<result,
params...>`: the angle brackets hold types, and the first is the result,
which is the reverse of how a function literal reads and leaves no room for a
type parameter. Writing a generic type as `fn<T>(list<T>):T` beside it would
give the same prefix two meanings, told apart by whether a `(` follows: a
function returning `num` is `fn<num>`, but `fn<num>(list<num>):num` would be a
type parameter named `num` that hides the builtin.

## Decision

### One spelling for function types

A function type is written as a function literal is, without names or a body:
`fn(params):result`. Its type parameters, if it has any, are in angle brackets
in front: `fn<T>(list<T>):T`. A bare `fn`, any function, is unchanged.

| Meaning | Before | After |
| --- | --- | --- |
| No parameters, gives `num` | `fn<num>` | `fn():num` |
| One parameter | `fn<num, num>` | `fn(num):num` |
| Two parameters | `fn<bool, T, T>` | `fn(T, T):bool` |
| Generic in its own parameter | not expressible | `fn<T>(list<T>):T` |
| Generic, bounded | not expressible | `fn<T:{x: num}>(T):T` |

- **The angle brackets always bind type parameters.** They are never types.
- **A parameter is a type only.** Names, defaults, and a variadic rest in a
  function type change which functions are assignable to which, so they are
  a decision of their own; this one adds none.
- **The result is required.** `fn(num)` alone is an error that says to add
  `:type`; a function that gives nothing back is `fn(num):nil`. The result
  takes the rest of a union, so `fn(num):num|nil` is a function giving
  `num|nil`, and a function or nil is `(fn(num):num)|nil`: parentheses group
  any type.
- **A type parameter may not be named like a builtin type** (`num`, `str`,
  `list`, and the rest) **or repeated**: `fn<num>(list<num>):num` and
  `fn<T, T>(T):T` are errors.
- **A bounded type parameter** is written `T:Bound` and follows the rules of
  [bounded generics](2026-12-01-bounded-generics.md).
- **Diagnostics print function types in the new spelling.** What a type means,
  how it is checked, and what the VM does are unchanged for every form that
  exists today; this is the parser, the printer, and the documentation, onto
  the same internal type.

### The old form is removed, with no period of both

`fn<result, params>` stops parsing in the release that carries this, which is
a breaking change. It is an error that names the replacement, so that a
failure is a one-line fix:

```
`fn<num, num>` is written `fn(num):num` now
```

Archives published before the release, which spell types the old way, no
longer compile; they are re-pinned after it, and the check that builds the
Crawl archive packs this checkout's clutches instead of the published ones.
A `fn<T>` with no parenthesis after it is the same error, and says `fn():T`
for a function returning `T`, or `fn<T>(...)` if a type parameter was meant.
These errors are there to move programs over and can be removed once they
have.

This repository moves in one change, by a script that rewrites each type
use, in programs, tests, and the documentation. Decision records keep what
they said when they were written. The release notes list it first, under
**Breaking:**.

### Polymorphic function types

A function type that has type parameters of its own may be written wherever a
type is.

```slug
type Generator = {pick: fn<T>(list<T>):T, shuffle: fn<T>(list<T>):list<T>}
val both = fn(f: fn<T>(list<T>):T, a:list<num>, b:list<str>):[num, str] { [f(a), f(b)] }
type Table = {pickers: list<fn<T>(list<T>):T>}
```

- **A call through such a type infers its own parameters afresh**, as a call
  of a declared generic function does, through the same inference: two calls
  of one `g.pick` may be at `num` and at `str`.
- **Such a type is never inferred, only written.** A polymorphic type comes
  from an annotation, as a record's field type, a parameter's, or a result's.
  A function literal's own type stays what its parameters and body give it.
- **A value stored where one is expected is accepted if it is at least as
  general.** The expected type's parameters are held opaque, and the value's
  are inferred from them, as a call infers them: a `fn<T>(xs:T):T` serves
  where `fn<U>(list<U>):list<U>` is expected, with `T` as `list<U>`. A
  function with no type parameters, or a less general one, is a type mismatch
  that says which parameter it lacks.
- **A polymorphic value serves where a monotype is expected, by
  instantiating it.** `lists /> map(rng.pick)` for a `list<list<num>>` takes
  `rng.pick` at `num`, with no cast. A polymorphic value is also a bare `fn`
  where one is expected, subject to the rule that a function whose parameter
  no check can establish is not.
- **A polymorphic type may have bounds**, as a declared function may:
  `fn<T:{weight: num}>(list<T>):T`, with the rules of bounded generics: a
  record type, which may not mention the function's own parameters, met
  exactly by the type argument.
- **A polymorphic type may contain another**, as a callback parameter that is
  itself generic: `{run: fn<R>(fn<T>(T):T, R):R}`. Each type parameter has its
  own identity, so an inner one cannot be taken for an outer one, or for an
  enclosing generic function's.
- **An unannotated function literal checked against one** takes its
  parameters from it, with the type parameters opaque: `{pick: fn(xs) {
  xs[0] }}` for a `pick:fn<T>(list<T>):T` has `xs:list<T>`.
- **At run time nothing changes.** Type parameters are erased, and a value of
  a polymorphic type is a function. As with `fn(...)`, `sink<T>`, and the
  rest, it is a promise about later that no check of the value now can keep:
  `as` to a type that holds one is refused, as `as` to a type with a type
  parameter is, and a function with a parameter that holds one is not accepted
  where a bare `fn` is expected, as for any parameter no check can establish
  (the language specification's "Type annotations, unions, and generic
  parameters").

## Prerequisite

A generic function literal nested in another generic function cannot name the
outer function's type parameter:
`fn<A>(a:A) { fn<T>(t:T):A { a } }` is "unknown type `A`". This holds without
polymorphic types, and is needed to build one from a generic context, as
`fn<A>(a:A):H<A>` that returns a record of generic functions. It is fixed
as its own change, which can go in alongside the stages below.

## Staging

0. The respelling: the parser, the printer, the errors for the old form, the
   documentation, and the repository's own programs and tests; its own pull
   request, a breaking change. Stages 2 on are then written in the final
   syntax.
1. The nested-literal prerequisite.
2. The polymorphic type and calls through it, with a unique identity for each
   type parameter so that nesting is sound; storing only a function of the
   same shape; the wildcard sites of every function over `Type` audited, so
   that none treats it as checkable (the spike found `entry_cannot_establish`
   and `contains_part` did).
3. At least as general, and instantiation where a monotype is expected.
4. Bounds.
5. Function literals checked against a polymorphic type.
6. `slug.random`'s `Generator`, with the feedback's cases as tests.

Each stage is a pull request with its own tests; a stage that finds a rule
here wrong comes back to this record.

## Consequences

- One spelling for function types, read the way a literal is, and the angle
  brackets mean the same in every function type.
- A record of generic functions keeps their generics: `slug.random`'s `pick`
  and `shuffle`, and any module-like value, return the caller's type.
- A function that takes a generic function as an argument can use it at more
  than one type.
- Every program that writes a function type must change, and programs outside
  this repository, such as Crawl, Orble, and Engineering Adventure, are
  changed by their owners when they take the release. This repository has
  about 260 uses in its `.slug` files, 120 in Rust tests, and 470 in Markdown.
- The checker gains a `Type` variant, and every function that matches on
  `Type` must say what it does with it. The spike's variant broke six
  exhaustive matches, which the compiler lists, and two wildcard arms that
  quietly did the wrong thing, which it does not.
- `Generator`'s annotations in existing programs are unchanged in meaning; the
  type of `pick` and `shuffle` becomes more precise, so a program that cast
  their results still compiles.

## As implemented

What the stages settled that the text above left open, or changed.

- **Numbering.** A generic function literal's type parameters are numbered
  after those of the functions around it, which are fixed types inside it, and
  a parameter keeps one index in every scope. A polymorphic type's own
  parameters are numbered from a base that is one past the highest of any
  polymorphic type inside it, so a type means the same wherever it is written
  and two alpha-equivalent types are equal. Names are not part of a type's
  identity; bounds are.
- **At least as general** infers the value's parameters from the expected
  type's, held opaque, with every other type parameter pinned to itself: left
  free, a function of the enclosing `A` would be taken at `T` and stored.
  Where a monotype is expected, a polymorphic argument is taken at the types
  the other arguments and the expected result give, so one that comes before
  the argument fixing its types is still resolved.
- **Bounds** are part of a polymorphic type. A bound mentions no type
  parameter, and a function that asks more of a type parameter than the type
  does, a field it lacks or one of another type, is refused; fields are
  invariant, as in bounded generics.
- **A declared function with a bound is a polymorphic value.** This reverses
  "never inferred, only written" for that case: its type records its bounds,
  because otherwise it could be stored where a type promises none and fail at
  run time. A declared function with none keeps its plain type.
- **A polymorphic value is a function** everywhere one is: `any`, a union
  with `nil`, a list's element.

- **A literal checked against a polymorphic type** adopts its type parameters,
  bounds, parameter types and result, and is generic in them as if written
  `fn<T>(xs) {..}`; the at-least-as-general check then compares it, so no
  separate rule is needed.
- **`slug.random`'s `Generator`** has `pick:fn<T>(list<T>):T` and
  `shuffle:fn<T>(list<T>):list<T>`. A call with `[]` has no `T` to infer, so it
  takes one from an annotation.

Known limits: a declared generic function stored into a polymorphic field
from inside another generic function is refused, conservatively; a declared
generic with no bound still fails where a generic parameter takes it as an
argument (`map(lists, first)`), as it did before, though the same function
held in a polymorphic field works; and a function that is less general is a
plain mismatch, not yet one that names the parameter it lacks.

## Not decided

- Parameter names, defaults, and a variadic rest in a function type, which the
  parenthesised list has room for.
- Whether a packed clutch or an interface file stores function types as text,
  and so needs the same rewrite. Stage 0 checks before it changes anything.
- Polymorphic aliases and structs: `type Generator<T> = {...}` already exist
  and are unchanged; whether a type alias may stand for a polymorphic type
  itself is not settled.
- Exact record types, which are parked, and the typed-record to `Json` item
  from the same feedback, which they would settle.
