# Remove structs

## Status

Proposed on 2026-12-19; not implemented. It follows
[closed record types](2026-12-19-closed-record-types.md), which this record
assumes: a closed record type `{| ... |}` is a map with exactly its listed
keys. It is a breaking change and belongs to a release that already has them.

## Context

A struct is a value with a fixed field list, declared once as a schema:
`val User = struct { name: str, active = true }`, built as `User {name: "x"}`,
read with `.`, updated with `+`, typed `struct<User>`. It is nominal: two
schemas with the same fields are different types, and values of different
schemas are never equal. It is not a map.

That last point is the cost. A struct is not `Json`, is not a `map<str, V>`,
and `as json.Json` on one compiles and throws. The sqlite driver throws one as
its error, so the guide's "the error is a map" is false exactly where errors are
handled (Engineering Adventure item 26). A struct cannot be merged with a map or
walked as a map; a record type accepts one only because the checker treats it
as a record of its schema's fields.

What structs were meant to buy is a fixed layout, fast field access and
identity. Of these, only identity is used:

- **Layout buys nothing measured.** A per-site runtime hint for struct field
  reads gave 0.960x on a loop of nothing but struct reads and 1.00x on the Crawl
  reference. Struct lookup is already cheap, and a compile-time position was
  never started because no program's profile showed struct access as a cost.
- **Agents do not write them.** In the Engineering Adventure app, 74 files,
  none uses `struct`; 37 declare a record alias and 24 use `map<...>` types. In
  Crawl, 2 of 12 files; in SSG, 0 of 32. Across the eval results, 83 of 122
  files that mention a struct are copies of one library `Error` schema, and 3
  declare a record alias. (A group of `codex-strict-pilot` runs uses structs
  heavily; whether its task asked for them is not established.)
- **The library uses them for three things:** opaque handles that pair a
  native handle with a channel (`Listener`, `Connection`, `Watcher` in the tcp
  and fs clutches), fixed data tables (the Crawl and Markdown clutches), and the
  sqlite driver's error.

Closed record types cover the field-list guarantee that remains, as a map. This
record asks whether the second, parallel mechanism should go.

## Decision

**Remove `struct`.** A fixed set of named fields is a closed record type, a map
the checker holds to exactly its keys. It is `Json`-safe, mergeable and
patternable like any map, and needs no schema value.

What replaces each part of a struct:

| Struct today | After |
|---|---|
| `val User = struct { name: str, active = true }` | `type User = {\| name: str, active: bool \|}` |
| `User {name: "x"}` (defaults fill in) | a literal `{name: "x", active: true}`; a function builds one with defaults |
| `struct<User>` | `User` |
| `p + {active: false}`, checked against the schema | the same `+`, checked against the closed type |
| `p as struct<User>` | `p as User`, which also refuses extra keys |
| `u: struct<User> => ...` in a match | `u: User => ...`, matching a map by the closed type's check |
| `struct<T, U> { ... }` | a generic alias, `type Pair<T, U> = {\| a: T, b: U \|}` |
| `_: struct` | gone; use `map<str, any>` |
| `{"$struct": {...}}` in value-JSON | an ordinary map, `{"$map": ...}` |

Things that change meaning, and are the cost:

- **Nominal identity goes.** `Error` and `Warning` with the same fields are one
  type, and equal when their values are. Code that needs the distinction adds a
  tag field (`kind: "error"`), as the language's thrown errors already carry
  `type`. An enum or a `resource` is the nominal form where one is wanted.
- **Defaults and required fields move to the call.** A schema's default
  expression is evaluated once and shared; a literal has no such default. A
  function that returns the record states its defaults, which is clearer and
  not shared.
- **Construction is a literal, so an unknown field is not a construction
  error.** The closed annotation catches it at the annotation, not at a
  `Schema {...}` call. The message names the extra key.
- **Opaque handles lose the opacity.** `Listener` is a struct partly so that
  `.handle` is not a casual field. As a closed record it is a map with a
  `handle` key anyone can read or spread. The two handle clutches (tcp, fs) keep
  it opaque by exporting `Listener` as an alias whose fields are not part of the
  documented surface, or by switching to a `resource` where the shape is not
  needed. That choice is theirs and does not block this record.
- **Equality compares by key, in no order**, which is already map equality.

What does not change: `resource` (opaque native handles), `enum`, records,
maps, `+` on maps, and width subtyping.

## Consequences

- One mechanism for "named fields" instead of two. A value is a map, an open
  record, or a closed record; none is a separate value kind.
- Errors are maps, so item 26 is closed by construction: a driver that throws
  `{type, msg, code, data, cause}` throws a closed record the guide already
  describes, and `as map` works.
- `Json` accepts closed records with `Json` fields; no builtin bridges a
  struct to a map, because there is none.
- The VM loses a value kind, `Value::Struct` (32 uses), the schema value and its
  identity (`Schema`, 214 uses), the struct annotation check, and the bytecodes
  and native ABI paths that build or read one. The type checker loses
  `Type::Struct` (77 uses), generic-schema inference and `struct<S>` conformance
  in records. This is a large deletion, about 44 files in the front end and 48
  in the VM and native layers, and it includes `slug-vm`, so the embedded
  `cargo +esp check` applies.
- The value-JSON form loses its `$struct` case. Tools that print or read it (the
  REPL, diagnostics, the conformance harness) see one fewer shape. That is a
  breaking change to a documented format.
- Existing programs that use structs stop compiling. A fix can be mechanical
  for the common shapes (a schema with annotated fields becomes a closed alias)
  and not for programs that rely on identity, defaults, `struct` as a map key by
  identity, or generic schemas.

## Alternatives

- **Keep structs, add a bridge** (`fields(p)`), so a struct converts to a closed
  map at the boundary. It keeps identity and layout and costs a call and a copy
  at each boundary, shallow for nested structs, and leaves two mechanisms. It
  was the working assumption of the closed-record record and is not needed if
  this one is accepted.
- **Give structs a JSON form.** `Json` would grow a member, breaking every
  exhaustive match on it, and a round trip is lossy because a parsed object
  returns as a map. It makes the second mechanism richer rather than removing
  it, and leaves item 26.
- **Make structs conform to closed records.** A struct is a distinct value
  kind with identity; conforming would make it both a map and not a map.
- **Keep structs for nominal identity only**, dropping fields from the model.
  Then a struct is an enum case with payload, which already exists.
- **Do nothing.** Closed records cover the `Json` case regardless; structs stay
  as a niche, and the item 26 gap is closed by changing the driver to throw a
  map. This is the smallest change and leaves the duplication.

## Staging

Each stage keeps `make check` green and is its own commit.

1. **Inventory and measure.** List every struct in the shipped clutches, the
   conformance fixtures and the benchmarks; port the Crawl and Markdown tables
   to closed aliases; run the source benchmarks and the Crawl reference before
   and after, since a struct read becomes a map read there.
2. **Move the library off structs.** Handles, data tables and errors become
   closed records or resources; the sqlite driver throws a closed error.
3. **Deprecate.** `struct` is a compile warning with a fix that rewrites the
   common schema shapes to a closed alias; construction `S {...}` rewrites to a
   literal.
4. **Remove from the checker and the language.** `struct`, `struct<S>`,
   `schema`, and generic schemas leave the grammar, the type model, and
   `record-types.md`; the documents say what replaced them.
5. **Remove from the runtime.** `Value::Struct`, schemas, their bytecodes, the
   native ABI struct case and the value-JSON `$struct` form; `cargo +esp check`.
6. **Migrate** the out-of-repo programs (Crawl, Orble, SSG) and re-release.

## Not decided

- **Whether identity is worth keeping** as an opt-in tag on a closed record,
  such as `type Error = {| tag: "error", ... |}` by convention only, or a
  declared nominal form. This record says convention; a program that needs more
  has `enum` and `resource`.
- **The handle clutches' shape**: closed record, resource, or a separate
  opaque form, as above.
- **Whether to remove in one release or deprecate first.** Stage 3 assumes a
  warning cycle; if the next release is breaking regardless, stage 3 can be
  skipped.
- **Order against closed records.** This record depends on them, and they
  depend on nothing here; closed records go first.
