# Literal types and tagged unions

## Status

Accepted on 2026-11-28. Part of the path of [strict typing
only](2026-11-28-strict-typing-only.md). The literal types themselves, with
their run-time checks, narrowing by a tag, and exhaustiveness by pattern
are implemented, and Crawl's items, menu actions, and empire events are
typed with them.

## Context

Structured data in Slug is mostly maps, and much of it is tagged: one field
says which of several shapes the rest has. Crawl's items are `{kind:
"potion", type: 0}`, `{kind: "gold", amount: 37}`, or `{kind: "food"}`; its
empire's events are `{kind: "death", ...}` or `{kind: "siege", ...}`; its
menu actions are lists, `["buy", i]` or `["sell", letter]`. HTTP methods,
JSON documents with a `type` field, and message protocols follow the same
pattern.

A record type cannot say this. Crawl's `Item` is one record, `{kind: str,
type: num|nil, bonus: num|nil, amount: num|nil}`, so after `item.kind ==
"potion"` the checker still has `type` as `num|nil`, and the program narrows
it with a helper that throws, `level.typeOf`. Under strict typing every such
helper is an unchecked assertion, and data of this kind is among the most
common Slug handles.

Enums with payload cases already narrow by case, but their values are
structs: data that arrives as JSON, from SQLite, or over HTTP would have to
be converted at every boundary, and data a program does not own could not
be described at all.

## Decision

Slug adds string literal types, and narrows a union of record or tuple types
by a field or element of one.

- **A string literal is a type** in an annotation: `"potion"` is the type of
  the one string `potion`. It is assignable to `str`; `str` is not
  assignable to it. Literal types combine in unions, as `"GET"|"POST"`.
- **A literal expression is a `str`,** unless it is checked against an
  expected type that includes a literal type it matches. Then it is that
  literal type, as a list literal is the tuple a tuple annotation expects.
  The expectations are those that refine a list literal to a tuple today: a
  declaration's annotation, a parameter, a declared result, `return`, and
  the fields, elements, and values of literals and of `+` and `copy` under
  those. So `{kind: "potion", type: 0}` passed where an `Item` is expected is
  a `Potion`, and `val k = "potion"` is a `str`. A type argument inferred
  from a literal is `str`: `[{kind: "potion"}]` given to `list<T>` makes `T`
  `{kind: str}`.
- **A union of record types narrows by a field's value.** For an immutable
  binding `x`, or a stable path to one as `world.item`, of a union whose
  members are record types:
  - `match x.f { "a" => ... }` narrows `x`, in a case, to the members whose
    field `f` accepts one of the case's values, and in `_` to the rest;
  - `x.f == "a"` and `x.f != "a"` narrow it in their branches, and in `&&`
    and `||` as nil tests do;
  - a map pattern with a literal field, `{kind: "potion", type}`, narrows the
    case's binding to the members that accept it.

  A member a map may lack the field in reads `nil` there, and is kept only
  where its field's type accepts `nil`.
- **A union of tuple types narrows by an element,** in the same ways, at a
  constant index: `match act[0] { "buy" => ... }` for `act:["buy",
  num]|["sell", str]`, and a list pattern, `["buy", i] => ...`, which binds
  `i` as a `num`.
- **A match over a tag is exhaustive** when its cases cover every member,
  with no `_`, as a match over an enum's cases is. A case no member accepts
  is unreachable, which is an error, as for enums.
- **At run time, a literal type checks equality,** and a union of records
  is checked member by member, tag first. A narrowing branch checks
  nothing: its value was tested by the branch.
- **`+` and `copy` on a narrowed value keep its member.** Setting the tag to
  another member's value is an error; a value of another member is made as
  that member, as a literal checked against the union.

Literal types are strings only. Number and boolean literal types, and
literal types as map keys, wait for a program that needs them.

**Amended 2026-11-29: whole-number literal types.** The strict typing
migration found the program: `slug.io.fs`'s native I/O thread replies with
lists tagged by a status number, `[0, line]`, `[1]`, `[2, errno, code,
message]`, and with string literal types only, those replies could not be
told apart. So a whole number is a literal type too:

- **`0`, `1`, `-1`, as types.** A literal type of a whole number written in
  an annotation, as `[0, str]|[1]`, is the type of that one number. It is
  assignable to `num`; `num` is not assignable to it.
- **They behave as string literal types do.** An integer literal expression
  is a `num`, unless an expected type includes a literal type it equals;
  then it is that type. They narrow a union of records or tuples by a field
  or element, in `match`, `==`, and patterns; they count toward a match's
  coverage; and at run time a literal type checks equality, so `1.0` is a
  `1`.
- **Whole numbers only.** A fractional literal type has no program yet, and
  equality of fractions is where `0.1 + 0.2` surprises.

Boolean literal types, and literal types as map keys, still wait.

Enums stay for sums a program defines and owns, as `Result` and
`StoreError`, whose values need not be maps. Literal types are for data
whose shape is given, structural and often from outside.

## Consequences

- Crawl's `Item` becomes a union of its five kinds, and `level.typeOf` goes;
  its empire's events, which stayed maps, get a type for each kind; its menu
  actions become a union of tuples.
- Data from JSON, SQLite, and HTTP can be described as it arrives, and is
  narrowed with a match rather than converted.
- The specification gains one type form, one narrowing rule, which extends
  nil narrowing to tags, and tagged unions in match coverage.
- The diagnostics need care where a literal stays a `str`: a mismatch
  against a literal type names the literal expected, and, where a value was
  inferred as `str`, says where an annotation would make it the literal.

## Migration

None: no program uses a string literal as a type, which does not parse
today, and narrowing only refines types that contain literal types.

## Alternatives

- **Enums for tagged data.** No language change, and matches already
  narrow, but values are structs: every boundary with JSON, SQLite, or HTTP
  converts, every item site in Crawl changes, and data a program does not
  own cannot be described.
- **Keep one record type per tagged shape,** with helpers that narrow by
  throwing. Not strict typing: each helper is an unchecked assertion.
- **Every literal a literal type,** as TypeScript infers `const`s. Narrower
  types everywhere, but `var s = "a"` and accumulated strings would need
  widening rules, generic inference would carry literals into results, and
  ordinary string code would meet errors it does not today.
- **Narrowing by record patterns only,** with no literal types. A pattern
  can test a tag, but nothing could declare the union it tests, so neither
  annotations nor exhaustiveness would follow.

## Path

1. The type form, assignability, and expected-type refinement of literals,
   with diagnostics.
2. Narrowing unions of records and tuples by a field or element, in
   `match`, `==`, and patterns; exhaustiveness and unreachable cases.
3. Runtime checks of literal types and unions of records.
4. Crawl's items, events, and menu actions typed with them, as the test of
   the design, then the rest of the repository as the migration reaches it.
