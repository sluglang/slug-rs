# Bounded generics

## Status

Accepted on 2026-12-01, and implemented; the design was agreed on
2026-11-30, during the
[strict typing](2026-11-28-strict-typing-only.md) migration, and recorded in
the plan. Record types keep width subtyping (the plan's record-types
decision); this is how a function keeps a record's own type through it.

## Context

Width subtyping lets a function take any record with the fields it needs:
`shift(p:{x: num})` takes a `Settlement`, a `Thing`, or a point. What it
gives back loses the caller's type: `shift(p:{x: num}):{x: num}` given a
`Settlement` gives a `{x: num}`, and the caller must convert it back or
write a `shift` per type. The migration met this as "take a record, return
it changed" helpers: Crawl's empire builds its events member by member to
keep their types, and the markdown specification runner indexes two kinds
of example by number with a key function where one generic function would
do.

A type parameter keeps the caller's type, but the body of `fn<T>(p:T):T`
can do nothing with `p`.

## Decision

A function's type parameter may have a bound, a record type the parameter
must conform to: `fn<T:{x: num}>(p:T):T { p + {x: p.x + 1} }`.

- **Bounds are record types**, written out or named by an alias. Another
  kind of bound is a compile error. A bound may not mention the function's
  type parameters.
- **A type argument meets its bound** when it lists every field the bound
  lists, each of exactly the bound's type, and any other fields. Bound
  fields are invariant, as Java's are: a `T:{x: num}` has an `x` of exactly
  `num`, so `p + {x: p.x + 1}` keeps it a `T`. With depth subtyping, a `{x:
  0}` would be a `T`, and the merge would give it an `x` of `1`. So a
  `Settlement`, whose `cx` is a `num`, qualifies for `{cx: num}`, and a
  `{x: 0}` does not. A struct meets a bound by its schema's fields.
- **A type argument inferred from an argument is widened** as one inferred
  from a literal already is: `shift({x: 1, y: 2})` instantiates `T` as `{x:
  num, y: num}`, not `{x: 1, y: 2}`. A literal's types are its own only where
  a literal type is wanted.
- **In the body**, a value of a bounded `T` reads each field the bound
  lists, as that field's type. A merge that sets fields the bound lists, to
  values of their types, is still a `T`. A field the bound does not list
  can be neither read nor set: a compile error. A `T` serves where its bound,
  or any type its bound conforms to, is expected.
- **At run time**, a type parameter is still erased, except that a bounded
  parameter is checked against its bound where its caller is not proven, as
  any annotated parameter is.
- **Only functions take bounds** for now: generic type aliases, structs,
  and enums do not.

## Consequences

- A function that changes a record and gives it back keeps its caller's
  type, so the remaining migration's helpers need neither conversions nor
  one copy per type.
- The specification gains one form, `T:Bound` in a type parameter list,
  and its rules.

## Alternatives

- **Row polymorphism**, `fn(p:{x: num, ...R}):{x: num, ...R}`, can also
  say "the same record with a field added". It is heavier to specify and
  to explain, and nothing in the repository needs a field added. Not
  planned.
- **Depth-covariant bound fields** would admit `{x: 0}` for `{x: num}` and
  make every merge of a bound field unsound.
- **No bounds**, with a function per record type or conversions after
  each call. That is what the migration did, and why it asked for these.

## Path

1. Parse `T:Bound` in a function's type parameters, and resolve the bound.
2. Check a call's type arguments against their bounds, inferring them
   widened.
3. Type a bounded parameter's field reads and merges in the body, and let
   a `T` serve as its bound.
4. Check a bounded parameter against its bound at run time where its
   caller is not proven.
5. Specification, agent guides, changelog, and the plan.
