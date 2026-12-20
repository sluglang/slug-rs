# Record Types

A record type describes a value by the fields it has, whatever else it holds.
It is structural: it has no declaration and no identity of its own. The
rationale is in [Structural record types](../decisions/2026-11-22-structural-record-types.md).

```slug
type Named = {name: str}
type Player = {
  name: str
  hp: num
  guild: str|nil
}
type Box<T> = {value: T}

val greet = fn(who:Named):str { "hi " + who.name }
greet({name: "Ada", hp: 3})       // a map with a `name` string
greet(Animal.Pet { name: "Rex" }) // an enum payload struct with `name`
```

## Syntax

`{field: Type, ...}` is a type annotation form, written wherever an
annotation may be. A field is named by an identifier, a reserved word other
than `true` and `false`, or a string literal without interpolation: `{"first name": str}`. Fields are
separated by commas or newlines, and a trailing comma is allowed. A record
type has at least one field, and names each field once; `{}` and
`{a: num, a: str}` are source errors. Field order does not matter:
diagnostics show the fields sorted by name.

## Conformance

- **A map** conforms when, for each field, its value at that string key
  conforms to the field's type. A key the map lacks reads `nil` there, so a
  field whose type includes `nil` accepts a map without that key, and one
  whose type excludes `nil` requires it. There are no optional fields:
  `guild: str|nil` is how a field may be absent.
- **A payload struct** (a value of an enum case with fields) conforms when, for
  each field, its case has a field of that name whose value conforms. It has
  every field of its case, so a field it lacks never reads `nil`; one without
  the field does not conform.
- **Width.** Other keys, of any kind, and other fields do not matter:
  `{name: "Ada", hp: 3}` conforms to `{name: str}`. There are no exact record
  types.
- **Depth.** Field types are covariant, as values are immutable:
  `{pos: {x: num, y: num}}` conforms to `{pos: {x: num}}`.

Statically, a type conforms to a record type as follows.

| Type | Conforms to `{f: T, ...}` when |
| --- | --- |
| A record type | each field `f` it has conforms to `T`; a field it lacks may hold anything, so `T` must accept any value |
| A map literal's type | each key `f` it has holds a `T`; a key it lacks reads `nil`, so `T` must include `nil` |
| `map<K, V>` | `V\|nil` conforms to each `T`, since the map may lack any key |
| A payload case | the case has each field `f`, with a type that conforms to `T` |
| `map` | always: the checker does not know the contents |

A record type conforms to `any`, and to another record type as above; it
does not conform to `map<K, V>` or a payload case, since its value may be
either.

## Map literals

A map literal whose keys are all distinct string constants, as in
`{name: "Ada", hp: 3}`, has a record type that lists each key with the type
of its value, and that is also its map type, `map<str, str|num>`. So a
literal may be passed where a record type or a map type is expected. A
literal with any other key, and the empty literal `{}`, has a map type as
before. `{}` conforms to a record type only when every field the type lists
may be `nil`, which a field `{}` lacks reads: `{}` is a `{x: num|nil}`, not a
`{x: num}`. The checker keeps the record type through bindings, `+` of two such
literals, which gives the right one's type at a shared key, and a record's
field update, which gives each replaced field its new type. A `var` declared from a map literal
takes its map type, since later values need not have the same keys.

## Closed record types

A record type lists only the fields it constrains, so a value of the type may
hold others, and a typed record is not a `map<str, V>` or `json.Json`. Written
with `{|` and `|}`, as an exact map pattern is, a record type lists every key:

```slug
type Dep = {| name: str, version: str |}
type Row = {| id: num, title: str, note: str|nil |}
```

The rationale is in [Closed record types](../decisions/2026-12-19-closed-record-types.md).

- A map literal conforms to a closed type when it has no key the type does not
  list; a listed key it lacks reads `nil`, so the field must take `nil`. A
  literal with an extra key is refused where the type is declared.
- A closed type conforms to an open record type of the same fields, and to
  another closed type when it lists no key the other does not, a key it omits
  needing a field that takes `nil`. An open record type does not conform to a
  closed one, since its value may hold other keys.
- A closed type conforms to `map<str, V>` when each of its fields does. So a
  record of `json.Json` fields is `json.Json`, with no cast and no check, which
  an open record type is not.
- A struct does not conform; it is not a map.
- A merge into a closed type is closed. Since every key is known, `+` may set
  a key the type lists or add one it does not, and the result lists the new
  key; a closed type merged with another, or with a map literal, has the right's
  fields over the left's. An open record still sets only the fields it lists.
- A closed type keeps the field types it was written with, as a tag
  `kind: "ok"|"err"`; a map literal's type is widened where it is inferred.

At run time a closed type is checked where an open one is, and a map with a key
the type does not list fails the check, naming the key: `as Dep` of a map with
an extra `extra` key fails with ``the part `.extra` is num, but must be
absent``. The same holds in a match constraint, where a map with an extra key,
or a struct, does not match. A bound on a type parameter stays an open record.

## Use

Reading a field of a record type, as `p.name` or `p["name"]`, gives its type.
A field that a map literal's type lacks reads `nil`, as its map type says;
one that a record type does not list may hold anything. A nil test narrows a
field of an immutable binding as it does a map's: `if (p.guild != nil) {
p.guild }` reads a `str`. A map pattern binds a listed field with its type.

A union of record types narrows by a field whose types are string
literals, a tag, as nil tests narrow: for an immutable binding `i` of
`{kind: "potion", type: num}|{kind: "gold", amount: num}`, `i.kind ==
"potion"` makes `i` the first member in its branch and the second
otherwise, and so does each case of `match i.kind { "potion" => ... }`,
with `_` the members no earlier case matched. A match over a tag that
covers every member needs no `_`, and a case no member's tag accepts is
unreachable. A map pattern with a literal value, `{kind: "potion", type:
t}`, binds as the members it may match, and a list pattern does the same
for a union of tuples, as `["buy", n]` for `["buy", num]|["sell", str]`. A
field every member of a union lists reads as any of their types for it; a
field only some list has no type, since a record value may hold fields its
type does not list, so it is read after narrowing. Narrowing nests, as
`match e.kind { "deed" => match e.deed { ... } }`, and the last case of a
match narrows to whatever member is left.

A match over a union of tagged records or tuples is exhaustive when its
cases cover every member, by tag or by pattern: a pattern of a tag and
bindings, as `{kind: "gold", amount}` or `["sell", s]`, covers the members
it may match, so `match act { ["buy", n] => ... ["sell", s] => ... }` needs
no `_`, and a `_` after cases that cover every member is unreachable. A
pattern with another constraint, as `{kind: "potion", type: 0}`, covers
nothing alone.

Generic aliases make generic record types, as `type Box<T> = {value: T}`, and
a generic function's type arguments are inferred from a record's field types:
`unbox({value: "s"})` for `fn<T>(box:Box<T>):T` gives `str`. A recursive alias
may refer to itself in a field, as `type Tree = {value: num, children:
list<Tree>}`, since a field is inside a type constructor.

A mismatch names the first field that does not conform:

```text
expected {name: str}, got {name: num}: field `name` is num, but must be str
expected {name: str}, got map<str, str>: field `name` may be missing, which reads `nil`, but must be str
```

## Merging

`r + {k: v, ...}`, for `r` of a record type and a map literal of constant
keys, sets fields, whether `r` is a map or a payload struct: each key
must be a field the type lists, and the result has the record type with each
set field of its new value's type. So `empire + {wars: wars}` keeps an
`Empire` an `Empire`. A merge into a union of record types merges into each
member, so every member must list each key: `event + {leader: l}` for a
union of events that all have a `leader`. A key the type does not list is
reported:

```text
`+` sets fields of {n: num}, which has no field `other`; a record merge sets only the fields its type lists
```

A merge whose keys are known only when it runs, with computed keys,
`r + {[k]: v}`, or a map built at run time, `r + changes`, needs string keys.
When it runs, a map value gains any key it lacks, and a payload struct fails on
a key its case lacks. `r - k` is not allowed on a record type, since a
payload struct cannot lose a field. See the
[decision](../decisions/2026-11-24-record-merge.md) and its
[revision](../decisions/2026-11-28-plus-replaces-copy.md).

## Match constraints

A record type is a runtime-checkable match constraint when its field types
are. The check reads each listed field: a map's value at the string key, or
`nil` when the key is absent, and a payload struct's field of that name, failing when
its case has none. It walks nested field types as `list<T>` and
`map<K, V>` constraints walk elements, once per match.

```slug
val describe = fn(value) match {
  r: {name: str} => r.name
  r: {weight: num} => "weighs ${r.weight}"
  _ => "?"
}
```

A case binding takes the record type. On a subject of closed type, a record
constraint covers each member whose every value conforms, as
[closed-match coverage](match-and-destructuring.md) requires, and a case
whose record type no member could conform to is unreachable.

## Not yet

- A record type is not checked where an unannotated value reaches an
  annotation; that is [stage 6 of the typed-Slug plan](../planning/typed-slug.md).
- A record type gives a value no fixed layout.
