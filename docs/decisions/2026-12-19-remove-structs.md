# Remove structs

## Status

Proposed on 2026-12-19, revised the same day after an inventory of what uses
structs. Stages 1 and 2 are implemented (see [Staging](#staging)); the rest are
not. It follows
[closed record types](2026-12-19-closed-record-types.md), which are
implemented and which this record assumes: a closed record type `{| ... |}` is
a map with exactly its listed keys. It is a breaking change and belongs to a
release that already has them.

It removes the `struct` form from the language. It does not remove the
implementation that enum payload cases are built on, which stays as it is; see
[Enum payload cases](#enum-payload-cases).

## Context

A struct is a value with a fixed field list, declared once as a schema:
`val User = struct { name: str, active = true }`, built as `User {name: "x"}`,
read with `.`, updated with `+`, typed `struct<User>`. It is nominal: two
schemas with the same fields are different types, and values of different
schemas are never equal. It is not a map.

That last point is the cost. A struct is not `Json`, is not a `map<str, V>`,
and `as json.Json` on one compiles and throws. The standard `Error` is a
struct, so the guide's "the error is a map" is false exactly where errors are
handled (Engineering Adventure item 26): a driver throws `Error {...}`, a struct,
where a program's `throw {type: ...}` is a map, and `e as map<str, any>` fails
on the first. A struct cannot be merged with a map or walked as a map; a record
type accepts one only because the checker treats it as a record of its schema's
fields.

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

Closed record types cover the field-list guarantee that remains, as a map. This
record asks whether the second, parallel mechanism should go.

## Inventory

What uses `struct` today, counted by reading the sources (the `struct` form
itself; enum payload cases are counted apart).

**The standard `Error` is a struct.** `lib/slug/builtin.slug` declares
`Error = struct {type:str = "Error", msg:str, code = nil, data = nil, cause = nil}`
and the VM defines it (`StructSchema::error`). It is constructed about 120
times in this repository (34 in `slug-core`, 16 in `os-process`, 12 each in
`markdown` and `io-fs`, 9 in `db-sqlite`, 8 in the Crawl clutch, 7 in
`net-fetch`, 6 each in `net-tcp` and `net-http`, and others) and 89 times in
the programs outside it (Crawl 15, Orble 34, SSG 40). 187 of about 213 sites
already write `type:` on the construction line, so the `"Error"` default is
rarely relied on; the `nil` defaults for `code`, `data` and `cause` are. Errors
the VM and native code raise are already plain maps, `{type, msg, data}`.

**Other declarations** (24 tracked `.slug` files):

- Shipped clutches: the Crawl clutch's data tables (5) and game (2: a command
  record and a lookup), the Markdown clutch (3: `Position`, `Span`, `Document`),
  `net-tcp` (`ListenerSchema`, `ConnectionSchema`), `io-fs` (`WatcherSchema`),
  and two tests. The tcp and fs schemas pair a native handle with a channel.
- The library: `Outcome` in `lib/slug/test/runner.slug`.
- Conformance fixtures: five, one of which asserts that a struct is not a closed
  record.
- Benchmarks: 17 declarations in five programs, `stack-machine` (7),
  `expression-evaluator` (3), `queens-knapsack`, the Crawl data and the Invaders
  game. `stack-machine` and `expression-evaluator` write a sum type as
  `struct<Num>|struct<Var>|struct<Bin>…` and match on the nominal type.
- Eval reference programs and projects: 19.
- Outside the repository: Crawl 7 and Orble 1.
- Generic schemas, `struct<T> {...}`: none in shipped code.

**Documents:** 71 mention structs: 36 decisions, 10 language, 21 planning, 3
reference, 1 generated.

**In Rust:** `Value::Struct` and the schema type in `slug-vm` (`vm/operations`,
`value`, equality, the bytecode verifier, packing, the native ABI's value kind),
about 44 files in the front end, and the value-JSON `$struct` form in `json.rs`,
its tests, and the REPL protocol's tests.

### Enum payload cases

A payload case is a struct schema. `nominal-types.md` says so: `Result.Ok {
value: 3 }` constructs a struct of the case's schema, and its field defaults,
required fields, `+` updates, equality and record-type conformance are a
struct's. There are about 23 payload cases in five modules (`std`'s `Result`,
the Markdown nodes, `os-process`, `net-fetch` and one in the Crawl store).
The VM, the checker's `Type::Struct`, the equality rules and the `$struct` form
all serve them.

## Decision

**Remove `struct` from the language, and keep the implementation enum payload
cases use.** A fixed set of named fields is a closed record type, a map the
checker holds to exactly its keys. It is `Json`-safe, mergeable and patternable
like any map, and needs no schema value.

Removed from the language:

- the `struct { ... }` declaration, and generic schemas `struct<T, U> { ... }`;
- the annotation `struct<S>` and the pattern constraint `_: struct`;
- the `schema` type;
- construction `Name {fields}` for a declared struct.

What replaces each:

| Struct today | After |
|---|---|
| `val User = struct { name: str, active = true }` | `type User = {\| name: str, active: bool \|}` |
| `User {name: "x"}` (defaults fill in) | a literal `{name: "x", active: true}`; a function builds one with defaults |
| `struct<User>` | `User` |
| `p + {active: false}`, checked against the schema | the same `+`, checked against the closed type |
| `p as struct<User>` | `p as User`, which also refuses extra keys |
| `u: struct<User> => ...` in a match | `u: User => ...`, matching a map by the closed type's check |
| `struct<T, U> { ... }` | a generic alias, `type Pair<T, U> = {\| a: T, b: U \|}` |
| `_: struct` | gone; `_: Result.Ok` names a payload case |
| `Error {type: "x", msg: "y"}` | `Error(type = "x", msg = "y")`, below |

Kept, as it is: an enum's payload cases, with their construction `Result.Ok
{value: 3}`, defaults, `+`, equality, patterns `{value}: Result.Ok`, and the
`Result.Ok` type annotation. So are the VM's struct value and schema, the
checker's struct type, and the value-JSON `$struct` form, which payload values
print as. The `struct` keyword stays reserved for a release, so an old
declaration gets a diagnostic with a fix rather than a parse error.

### `Error`

`Error` becomes a type and a function, which share a name since types and
values are separate namespaces:

```slug
type Error = {| type: str, msg: str, code: any|nil, data: any|nil, cause: any|nil |}

val Error = fn(msg:str, type:str = "Error", code:any|nil = nil, data:any|nil = nil,
               cause:any|nil = nil):Error

throw Error("no such file: " + path, type = "fs.not_found", data = {path: path})
```

- The function takes its fields as parameters, with defaults in the signature,
  and returns a closed record with all five keys, so the shape is uniform.
  `msg` is first because it is the one required field; `Error("boom")` is the
  common case, with `type` defaulting to `"Error"`. Slug's named arguments
  (`=`, in any order) carry the rest.
- A misspelled name, as `mgs = ...` or `tpye = ...`, is refused at compile time,
  as a struct construction refused an unknown field. The diagnostic today says
  "no matching overload", which does not name the argument; improving it is
  worth doing and is not part of this record.
- `type` and `msg` are both `str`, so a positional `Error("fs.not_found", "no
  such file")` would silently swap them. The documentation says to name every
  argument but `msg`, and the migration writes them all named.
- A plain map `{type, msg, data}`, which is what the VM and native code raise, is
  an `Error` by the type, since `code` and `cause` take `nil`. So `defer
  onerror(e)` sees a map either way, and `e as map<str, any>` works: item 26 is
  closed by construction. A bare literal `throw {type: "x", msg: "y"}` also
  conforms, and stays allowed; it is the way to build an error from a map held
  elsewhere, which the function does not take.
- It is predeclared, as `Error` is now, not moved into `slug.std`. About 250
  sites use it; an import in each module that throws would be a larger change
  for no gain. The VM defines it, as it defines `cfg` and `int`, and
  `lib/slug/builtin.slug` declares it; the test that checks the two agree
  follows.
- Not yet proven: `builtin.slug` declares no type today, so a built-in type
  and function of one name is new, and stage 1 is a spike for it. A parameter
  named `type` and named arguments with defaults compile today.
- Existing `Error {...}` sites become `Error(...)` with every field a named
  argument, a mechanical rewrite that a compile-time fix edit makes, as earlier
  syntax changes did: `Error {type: "a", msg: "b", data: d}` becomes
  `Error(type = "a", msg = "b", data = d)`.

### Things that change meaning, and are the cost

- **Nominal identity goes, outside enums.** `Error` and `Warning` with the same
  fields are one type, and equal when their values are. Code that needs the
  distinction adds a tag field (`kind: "error"`), as errors already carry
  `type`. An enum or a `resource` is the nominal form where one is wanted.
- **Defaults and required fields move to the call.** A schema's default
  expression is evaluated once and shared; a literal has no such default. A
  function that returns the record states its defaults, which is clearer and
  not shared.
- **Construction is a literal, so an unknown field is not a construction
  error.** The closed annotation catches it at the annotation, not at a
  `Schema {...}` call, naming the extra key. `Error` keeps its check through
  its function.
- **Opaque handles lose the opacity.** `Listener` is a struct partly so that
  `.handle` is not a casual field. As a closed record it is a map with a
  `handle` key anyone can read or spread. The tcp and fs clutches export the
  type without documenting its fields, or use a `resource` where the shape is
  not needed. That choice is theirs and does not block this record.
- **Sum types in benchmarks** written as `struct<Num>|struct<Var>` need a tag
  field and a literal-typed discriminator, `{kind: "num"}`. This changes those
  programs' workloads.
- **Equality compares by key, in no order**, which is already map equality.

What does not change: `resource`, `enum` and its payload cases, records, maps,
`+` on maps, and width subtyping.

## Consequences

- One mechanism for "named fields" outside enums, not two. A value is a map, an
  open record, or a closed record; a payload case is the one remaining
  nominal, schema-backed value.
- Errors are maps, so item 26 is closed: a driver's error and a program's
  `throw {...}` have one shape.
- `Json` accepts closed records with `Json` fields; no builtin bridges a
  struct to a map, because outside enums there is none.
- **Less Rust is deleted than first drafted.** The VM keeps its struct value and
  schema, equality, updates, the bytecodes and native ABI case, and the
  checker keeps its struct type, for payload cases. What goes is the parser's
  and checker's struct forms (`struct`, `struct<S>`, `schema`, generic
  schemas and construction of a declared schema outside an enum) and their
  documents. The gain is a smaller language, not a smaller runtime. The
  value-JSON form is unchanged.
- The rules `structs.md` states for defaults, required fields, `+` and equality
  move to the enum documents, since payload cases are where they remain.
- Existing programs that use structs stop compiling. A fix can be mechanical
  for the common shapes (a schema with annotated fields becomes a closed alias,
  `Error {...}` becomes `Error(...)` with named arguments) and not for programs that rely on
  identity, defaults, or generic schemas.

## Alternatives

- **Remove structs from the runtime too, and make payload cases closed
  records** with a tag field. It would delete the VM's struct value and leave one
  mechanism. It is not taken here: a closed-record check walks every key and a
  union of N members tries each in turn, where a struct's schema is one
  comparison, so hot sum-type code such as the interpreter benchmarks may slow;
  `Result.Ok {value: 3}` becomes `{tag: "Ok", value: 3}` or a helper; and the
  exhaustiveness checking enums have has not been shown to hold for a union of
  records with a literal tag. It is a separate decision, below.
- **Keep structs, add a bridge** (`fields(p)`), so a struct converts to a closed
  map at the boundary. It keeps identity and layout and costs a call and a copy
  at each boundary, shallow for nested structs, and leaves two mechanisms.
- **Give structs a JSON form.** `Json` would grow a member, breaking every
  exhaustive match on it, and a round trip is lossy because a parsed object
  returns as a map. It makes the second mechanism richer rather than removing
  it, and leaves item 26.
- **Make structs conform to closed records.** A struct is a distinct value
  kind with identity; conforming would make it both a map and not a map.
- **Do nothing.** Closed records cover the `Json` case regardless; structs stay
  as a niche, and the item 26 gap is closed by changing `Error` alone. This is
  the smallest change and leaves the duplication.
- **Move `Error` into `slug.std`** as its function. It works, but adds an import
  to every module that throws, here and in the programs outside.

## Staging

Each stage keeps `make check` green and is its own commit.

1. **`Error`.** Spike a built-in type and function of one name; define the type
   and the function in the VM and `builtin.slug`; the contract test follows;
   `Error {...}` is a compile error with a fix edit to `Error(type = ..., msg = ...)`; migrate
   the library, tests, fixtures and docs. Errors the VM raises already conform.
2. **Port the rest.** Handles, data tables and the test runner's `Outcome`
   become closed records or resources. The benchmark programs and eval
   projects are ported as a measurement, not in place: run the source
   benchmarks and the Crawl reference before and after, since a struct read
   becomes a map read there, and a hold-out is rotated if one drives a change.
3. **Deprecate.** `struct` is a compile warning with a fix that rewrites the
   common schema shapes to a closed alias; construction `S {...}` rewrites to a
   literal. *Done as one step with 4:* Slug has no warning channel, so
   deprecating is an error with a fix edit, as `copy` and `Error {...}` were.
4. **Remove the surface.** `struct`, `struct<S>`, `_: struct`, `schema` and
   generic schemas leave the grammar, the checker and the documents, which say
   what replaced them; the enum documents take over the field rules. The VM and
   the checker keep what payload cases use. `cargo +esp check` if `slug-vm`
   changes.
5. **Migrate** the out-of-repo programs (Crawl, Orble, SSG) and re-release.

### Stage 2 results

Ported in the shipped clutches and the library: the tcp `Listener` and
`Connection`, the fs `Watcher`, the test runner's `Outcome`, the Markdown
`Position`, `Span` and `Document`, the Crawl clutch's tables and `ItemCommand`,
and two clutch tests. What that showed:

- **Handles lose two things.** A closed record with resource fields cannot be
  matched by its type (`conn: Connection`), so `close` matches the handle's own
  resource type, `{handle: h:ListenerHandle}`. And a map cannot be a map key,
  so a `Connection` no longer can be: callers key by a value of their own.
- **Defaults move to a function.** `Outcome` is built by `makeOutcome(kind, msg
  = "", ...)`; Markdown's `span` is left out of a literal because it takes `nil`.
- **A sum type is a tagged union, matched on its tag.** Programs that wrote
  `struct<Num>|struct<Var>|...` write `{| kind: "num", value: num |}|...` and
  switch with `match node.kind { "num" => node.value ... }`, which narrows by the
  tag. A type pattern on a recursive closed type (`n: Num`) is refused as not
  runtime-checkable, so a per-match deep check cannot happen. A tree literal
  needs an annotation, `val tree:Node = {...}`, to keep its closed type.
- **Measured** on scratch copies of the source benchmarks with one release
  binary, interleaved, nine rounds, output equal in every case. Struct to closed
  record, data only: `queens-knapsack` 0.98x, `invaders-game` 1.00x,
  `crawl-game` 0.99x, `crawl-ticks` 1.00x, `crawl-pages` 1.00x. Sum types:
  `stack-machine` 1.05x and `expression-evaluator` 0.83x with the tag switch;
  matching record patterns on the tag instead cost 1.06x and 1.20x, so the
  switch is the form to write. `stack-machine`'s time is in its instruction
  loop, not its tree.
- **A checker bug the port found:** a `match` on a recursive union whose members
  share fields of the union's own type overflowed the stack, whatever the
  records (also open ones, and in older releases). `type_intersection` now
  assumes a recursive pair it is already part way through intersects.

### Stages 3 and 4 results

`struct { ... }`, `struct<S>` and a bare `struct` are `removed_syntax` errors.
The declaration's fix rewrites `val P = struct {...}` to `type P = {| ... |}`
and each same-file `P {...}` to a map literal with the literal defaults filled
in; it gives no fix for a generic schema or a default computed at run time.
`struct<S>` is fixed to `S`. The `schema` type, the `struct` value category and
the checker's schema-declaration pass are gone. Enum payload cases keep the
struct value, its checks and its JSON form. The conversion of the in-repo
tests found:

- **A payload field's default is now checked** against its annotation, which
  only the removed `struct` form did; one that names a value declared later has
  no type yet and is left to the run.
- **A payload default cannot name a module `var`:** payload cases are declared
  before module values, so `sequence = { count = count + 1 }` is `untyped_value`.
- **A payload case had no run-time identity of its own,** so an annotation
  check named it by a path the importer could reach, and an alias of a private
  enum's case (`export type Pet = PetKind.Pet`) degraded to "any struct". A
  payload schema now records its case name beside the enum's declaration
  position, and `DeclaredStruct` matches both, as it did a struct's position.
  `.cslug` format version 4 carries the case. Cases of one enum share a
  position, so the name tells them apart.
- **A cross-module mismatch names the module** when both sides spell alike:
  `expected b.SchemaKind.Schema, got a.SchemaKind.Schema`.

## Not decided

- **Enum payload cases.** Whether they should become tagged closed records,
  which would let the runtime's struct value go. Left as they are for now, for
  the cost of closed-record checks on hot sum types and the syntax change; it
  needs its own record, a measurement on `stack-machine`, and a check that
  match coverage holds for literal-tagged records.
- **Whether identity is worth keeping** as an opt-in tag on a closed record, or a
  declared nominal form. This record says convention; a program that needs more
  has `enum` and `resource`.
- **The handle clutches' shape**: closed record, resource, or a separate
  opaque form, as above.
- **Whether a bare literal should be accepted as an `Error`** without the
  function. It conforms today and is allowed; whether the guide says so is open.
- **The first parameter.** `msg` is first because it is required. Putting `type`
  first would make the common call read `Error("fs.not_found", ...)` but lose
  its default, and invite the swap above.
