# Closed record types

## Status

Accepted on 2026-12-19, and implemented, stages 1 to 5, in one change; the
notes under "As implemented" record where the work refined this. It is the "opt-in exact record types"
that [record width and exact types](../planning/typed-slug.md) parked until a
second program needed them, and Engineering Adventure is that program. It
builds on [structural record types](2026-11-22-structural-record-types.md),
which keep width subtyping and are not changed, and on
[trusted types, proven or checked](2026-12-07-trusted-types-proven-or-checked.md).

## Context

A record type constrains only the fields it lists, so a value of type
`{name: str, version: str}` may hold other fields of any type. That is
deliberate: a `Settlement` serves where `{cx: num}` is wanted, and bounded
generics keep the caller's type through a function.

It has a cost where a program needs to know *all* of a value, not some. A
typed record cannot be `Json`, however plain its fields:

```slug
type Dep = {name: str, version: str}
val lit:json.Json = {name: "a", version: "1"}   // accepted: a literal has exactly these keys
val d:Dep = lit
val typed:json.Json = d                          // refused: `d` may carry a field that is not Json
val payload:map<str, json.Json> = {dep: d}       // refused; so is `list<Dep>` as `list<json.Json>`
```

The Engineering Adventure feedback (item 16) hit it building a JSON payload
from typed values: `as json.Json` at every element and `list<json.Json>`
annotations on every `map` result. The same wall stands in front of a typed
SQL row, `rows as list<Row>`, that is then sent as JSON. A `struct` does not
help: a `struct<S>` is not a map and is refused as `Json` too.

The checker already has the type that would fix it. A map literal's type is a
record with `map: true`: exactly its fields, and so also a `map<str, V>` of
their union. That is why the literal above passes. A type written in an
annotation cannot say so, so a declared type loses it.

## Decision

A record type may be written closed, with `{|` and `|}`, as an exact map
pattern is:

```slug
type Dep = {| name: str, version: str |}
type Row = {| id: num, title: str, note: str|nil |}
```

The spelling is decided: `{| ... |}`. The lexer already has the `{|` and `|}`
tokens for the exact map pattern, which rejects extra keys, so the type is its
counterpart and needs no lexer change, only a rule in type position. The
alternative, a prefix such as `exact {name: str}`, adds a keyword and a second
spelling of one idea. `|}` is one token, so a union written before it, as in
`{| a: A|B|}`, reads `B` then `|}`; fixtures cover that and the spaced form.

A closed record type is a map with exactly the keys it lists. Everything else
about a record type, its field syntax, `nil` for an absent field, and
covariant fields, is as in [Record Types](../language/record-types.md).

### Conformance

- **A map conforms** to `{| ... |}` when it has no key the type does not list,
  and each key it has holds a conforming value. A listed key it lacks reads
  `nil`, so it is allowed only where the field's type includes `nil`.
- **A struct does not conform, and there is no bridge.** A struct is not a map
  and has a nominal identity; a closed record type is neither. No builtin
  converts one to the other: whether structs stay is a separate decision (see
  [Not decided](#not-decided)), and a conversion for a form that may go would
  be wasted. `{| a: p.a, b: p.b |}` builds the closed value by hand.
- **A closed type is assignable to an open one** when each of the open type's
  fields conforms: `{| name: str, hp: num |}` serves where `{name: str}` does.
  The reverse is refused, since an open value may hold other keys.
- **A closed type is assignable to another closed type** when it lists no key
  the other does not, and each key the other lists that it omits has a type
  that includes `nil`. Fields are covariant, as values are immutable.
- **A closed type is assignable to `map<str, V>`** when each of its fields'
  types is. This is what makes a record of `Json` fields `Json`, with no cast
  and no run-time check: the type guarantees the keys.
- **A map literal is closed** and keeps its closed type where it is given a
  closed one, so `val d:Dep = {name: "a", version: "1"}` has the type `Dep`
  and not an open record. Where an annotation is open, nothing changes.
- **A merge** of closed types is closed: `{| a: num |} + {b: str}` is
  `{| a: num, b: str |}`, and setting a listed field keeps the type. Merging
  with an open record type is refused, as an open type with another is.

### Run time

A closed record type is checked where an open one is, deeply and once per
value ([transient soundness](2026-11-22-transient-soundness-model.md)), with
one more test: no key outside the listed set. `as` to a closed type converts
only a map with exactly its keys; a map with an extra key fails the
conversion, naming the key. A closed type is a checkable type, so the rules for
what `as` and an entry check may be given apply to it as to an open one.
Nothing is added to a value: it is the same map, and its type is erased.

### Bounds and generics

A type parameter's bound stays an open record: `fn<T:{x: num}>(T):T` accepts
a closed type that lists `x` of exactly `num`, and keeps it. A closed type may
be a generic alias's body, `type Box<T> = {| value: T |}`.

### Matching

A `match` type constraint of a closed type narrows to it, and an exact map
pattern, `{|name: "Slug"|}`, is the value-level form of the same idea.

## Consequences

- A record of `Json` fields, or of `num`, `str`, `bool`, `nil` and lists and
  maps of them, is `Json` where its type is closed: the Engineering Adventure
  payloads need no cast. A closed row type, `rows as list<Row>`, is `Json`
  too, if no column is `bytes`.
- Width remains the default and is not removed. Closed is what a program says
  when it means "all of this", as bounded generics are what it says when it
  means "at least this".
- `as` to a closed row type refuses a row with a column the type does not
  list, so a `SELECT *` that gains a column fails where it is converted. That
  catches a schema change and costs a program that selects columns it does not
  use; an open row type remains for those.
- The checker's `Record` already has an exact form, a map literal's type
  (`map: true`), and a closed type is exact in the same way. It is a separate
  state of the record, though, not that one: a literal's type is widened where
  it is inferred (a field `"ok"` to `str`, a `var` of one to a map), and a
  declared type must keep the types it was written with, as a struct's fields
  do. Found when the second stage was started; the first draft said the two
  were one.
- A program that never writes `{|` is unchanged.

## Alternatives

- **A checked implicit conversion**, an open record flowing to `Json` with a
  deep check inserted. It makes a check, and a throw, that the source does not
  show; `as` is that check, written.
- **Structs as the closed form.** They are nominal and not maps, so they would
  not compose with maps, `Json`, or width-typed functions, and they do not
  convert to `Json` today.
- **Closed by default, open by a marker**, as Flow did. It is the cleaner end
  state and breaks every program that relies on width. This record does not
  decide it; closed types make it a smaller step later.
- **TypeScript's rule**, an alias accepted where an index signature is wanted,
  ignoring that it may hold more. It is simple and unsound: a field that is
  not `Json` goes through silently.
- **A trait or capability** for "can be encoded", as serde or `Codable` do.
  That asks for nominal, closed types, which is what this adds to the types
  Slug already has.

## Staging

1. Parse and print `{| ... |}` as a type; resolve it to the closed record
   form; `type` aliases and generic aliases carry it. No new rule yet:
   it conforms as an open type of the same fields, and is checked as such.
2. A closed state of the record type, kept apart from a literal's, and printed
   `{| ... |}`, as a literal's is now. Assignability: closed to open, closed
   to closed, closed to `map<str, V>` (and so to `Json`), and the literal
   keeping its closed type under a closed annotation.
3. Run time: the key-set test in entry checks and `as`, with the extra key
   named in the error; the lowering and the VM's record check.
4. Merge of closed types, and the diagnostics' wording: a closed mismatch
   names the key that is not listed, the field that is missing, or that an
   open record, a map or a struct may hold or be something else.
5. `slug.fmt.json` and the sqlite README: say what a closed row type is for.

Each stage is a pull request with its own tests; a stage that finds a rule
here wrong comes back to this record.

## Not decided

- What becomes of `struct`. This record leaves structs as they are: not a
  closed record, not `Json`, no conversion. Closed records make structs largely
  redundant, and [removing them](2026-12-19-remove-structs.md) is proposed
  separately; it needs neither this record's rules to change nor a bridge.
- Whether a closed type may list an optional field other than by `T|nil`. It
  may not here, as for open types.
- Reified type arguments for typed queries, `query<Row>(db, sql)`, which a
  closed row type would make checkable by the driver. A separate record.

## As implemented

- **A closed record is a state of its own,** not the map literal's `map: true`
  as first written. A literal's type is widened where it is inferred, and a
  declared type must keep the field types it was written with, so the record
  carries `closed` beside `map`. A literal and a closed type both print as
  `{| ... |}`, which made the diagnostic that told a literal from an open record
  type that printed alike unnecessary.
- **One rule for exact keys.** A type of exactly its keys, a literal's or a
  closed record's, conforms to a closed type when it lists no key the other
  does not, and an omitted key needs a field that takes `nil`. This replaced a
  literal's stricter rule, which wanted the same field list.
- **A bare `map`, an empty `{}` and a `map<str, V>` do not conform** to a closed
  type, even when every field takes `nil`: a map may hold keys the type does not
  list, and `as` is the check. The reason says so.
- **Run time** is a new match type, `ExactRecord`, compiled module tag 26, which
  needed no format bump. A map with another key fails `as`, an entry check and
  a match constraint, naming the key; a struct matches nothing closed.
- **A merge into a closed record is closed** and may add a key, since every key
  is known; merging with an open record type is refused, as it is between open
  types.
- **Where it shows.** `slug.fmt.json` and the sqlite README say what a closed
  row type is for, and a sqlite clutch test runs the row to `Json` and the
  extra-column failure.
- **Not done:** the empty-record error still says "use `map` or `struct`", which
  the [removal of structs](2026-12-19-remove-structs.md) would change.
