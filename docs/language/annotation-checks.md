# Annotation Checks

An annotation is a guarantee: a value held in an annotated place has the
annotated type. Slug is strictly typed, so the checker gives every value a
static type and proves almost every annotation; a runtime check verifies one
only where a value comes from a source the checker cannot vouch for: an `as`
conversion, host code, or a `cfg` read. A type is trusted only when the checker
proved it or a check established it ([trusted types are proven or
checked](../decisions/2026-12-07-trusted-types-proven-or-checked.md)). The rationale
is in [Annotations are guarantees](../decisions/2026-11-22-annotations-are-guarantees.md),
[the transient soundness model](../decisions/2026-11-22-transient-soundness-model.md),
and [strict typing only](../decisions/2026-11-28-strict-typing-only.md).

Status: implemented for declarations, assignments, parameters, results,
`return`, and a recovering `defer onerror`, struct fields, calls, and
`foreign` results, with dynamic overload dispatch by type; [stage 6 of the
typed-Slug plan](../planning/typed-slug.md#6-sound-boundaries) has the
details.

```slug
val text:any|nil = "80"
val port = text as num                // checked here: "80" is a str

// runtime error: expected num, got str: the converted value
```

## The static rule

The type the checker infers for what an annotation describes must conform to
it, member by member. A body that may return `num|str` under `:num`, or an
initializer of type `str|nil` for a binding annotated `str`, is a source
error. So is a value the checker cannot type (`untyped_parameter`,
`untyped_value`), and an operation on a value of type `any` before it is
narrowed (`unnarrowed_any`): a value of `any`, as an element of a bare
`list`, reaches an annotation only once a match, a nil test, or an `as`
conversion has given it the type.

## Proven values

A value's type is **proven** when the checker determined it and the runtime
enforces it. The checker's type for a value is proven, with these
exceptions, where the runtime checks it at the value's source instead:

| Source | Why the type is not enforced already | Checked |
| --- | --- | --- |
| A call to a `foreign` function with a result annotation | Host code is not typed | The result, in full, when the host function returns |
| A value host code sends into a `sink<T>` a `foreign` function is given | Host code is not typed | The value, against `T`, before it enters the channel |

Every other value is proven, and nothing checks it again. A function, task,
or channel end of a type such as `fn<num, str>` was made with that type, as
no conversion or host result can give one: a call through it checks no
result, a receive checks no value, an `await` no result. A value at a type
parameter is one the generic function was given or made from them: a
function whose result at a type parameter the checker cannot prove is a
type mismatch, and a generic call checks no result.

A builtin's result is proven: the runtime provides the builtins and their
signatures together.

## Where checks occur

A check is inserted where a value whose type is not proven reaches an
annotated place, and only there. Where the checker proved the type, no check
is made.

| Place | Checked | When |
| --- | --- | --- |
| `val name:T = value`, and a destructuring declaration with an annotation | `value` against `T` | Before the binding is made |
| `name = value`, for a `var` of type `T` | `value` against `T` | Before the assignment |
| A parameter of type `T` | The argument, or the default, against `T` | On entry to the function, before its body runs |
| A rest parameter `...name:list<T>` | The list of rest arguments | On entry |
| A function's result annotation `:T` | The value it completes with, by reaching the end of its body or by `return` | When it returns |
| A struct field `name:T` | The field's value against `T`, with the struct's type arguments | At construction, and at a `+` that sets the field |
| A field of a struct whose schema the checker does not know, as `s { name: v }` for `s` of type `schema`, or `p + { name: v }` for `p` of type `struct` | The value's kind against the schema's annotation for the field, which the schema carries | At construction or the update, by the schema itself |
| An `as` conversion, `value as T` | `value` against `T` | Where it is written |
| A `cfg` read | The configured value against its fallback's type | Where it is read |
| `import<I>(names)`, its names computed | Each export `I` names, by its static type, against the field's: no value is checked | When the import runs, before its modules' code does |
| The sources in the table above | As described there | At the source |

**What the checker relied on is checked, annotated or not.** A `var`'s type
is its annotation, or else the type of its first value, which every
assignment must conform to. A parameter's type is its annotation, or else
the type the checker inferred inside the body: from how the body uses it, as
`v` is a `num` in `fn(v) { v / 10 }`, or from what a callee expects of an
inline function. The checker relies on those types as it does on
annotations, so they are checked in the same places.

A `recur` that passes every argument positionally re-enters its function
past the entry checks: its arguments are checked by the checker against the
parameters, and any it cannot prove are checked at the `recur`. So a
recursive helper's `list<num>` accumulator is not scanned again on each
iteration. A `recur` with named or spread arguments restarts at the entry,
checks included.

**Parameters are checked by the function, not its callers.** Any function
may be passed as a value and converted with `as`, or called by host code, so
a function cannot rely on its callers' types. Inside a function, its
parameters' types are proven.

A call that names its function directly, as `render(nodes, out)` names a
`val`, and gives every parameter positionally does as a full `recur` does:
the checker checks its arguments against the parameters, the call checks
where it is any argument the checker cannot prove, and it enters past the
function's entry checks. A proven `list<str>` accumulator passed from one
helper to another is then not scanned again on each call. It is an
optimization, not a change of meaning: an unproven argument fails as the
entry check would, naming the same parameter. A call through a function
value of a function type does the same, as the value is proven to be such a
function: it checks where it is any argument the checker cannot prove of
the type the function type gives it. A call of an overload set, of a
generic function, or with named, spread, or defaulted arguments enters at
the start, checks included.

**A call through a bare `fn`, or with a spread argument, enters at the
start.** Its values are not proven, and the function checks them on entry.
An entry check cannot establish a parameter of a type that holds a
`fn<...>`, `sink<T>`, `source<T>`, or `task<T>`, or of a generic struct or
enum whose fields do, so such a call first checks that the function has no
such parameter, and fails with `annotation_mismatch`, naming it, if it does.

**A fold from an empty start is of what it builds.** In
`reduce(xs, [], fn(acc, x) { acc :+ x })` the accumulator, and the result,
are the `list<T>` the literal builds, not a bare `list`, so a typed result
is not checked on each return. A literal that returns a different type than
it was given leaves the start bare.

**A call through an overload set passed as a value selects by type.** It
takes
the first member whose parameters bind the arguments and whose parameters'
kinds they have, so `apply(f, "s")` reaches `f(x:str)` though `f(x:num)`
was declared first. A call that no member accepts reaches the first member
that binds the arguments, whose entry check fails naming it.

**A `foreign` result is checked in full; a schema's fields by kind.** Host
code gives a `foreign` function's result, which is checked against the
annotation when it returns: a `list<str>` result is checked to be a list of
strings. A type whose check names a schema by value, which the declaration
cannot carry, is checked by its outermost kind. What host code sends into a
`sink<T>` a `foreign` function is given is checked against `T` when it enters
the channel. A schema carries the kinds of its annotated fields, and checks every
value given them, by a construction or a field update, wherever it happens.

## What a check covers

A check is the same test a match type constraint makes, extended where match
constraints cannot yet go.

- **First-order types:** `nil`, `bool`, `num`, `str`, `bytes`, `schema`, a
  resource type, an enum, a payload case, and `struct<S>` test the value's
  tag or nominal identity. `any` tests that the value is not `nil`. A union
  tests that the value satisfies a member. `never` rejects every value.
- **Immutable values:** `list<T>`, `map<K, V>`, a tuple type, a record type,
  and a struct or enum value with type arguments, as `Box<num>` or
  `Result<num, str>`, are checked deeply: each element, entry, or field
  against its type. Since the value cannot change, it is checked once for a
  type: the result is kept with the value, so a later check of the same value
  against the same type costs no scan. A collection built in typed code from
  values of proven types is checked by construction.
- **Functions, tasks, and channels:** the value's tag is checked, as
  `function`, `task`, `sink`, or `source`. What it returns, completes with,
  or carries no check can see, so `as` converts only to the bare kinds, and
  a value of a type such as `fn<num, str>` is always proven.
- **Type parameters** are not checked. In `fn<T>(x:T):T`, `T` checks
  nothing, and `as` cannot convert to one: what a generic function gives
  at a type parameter is proven.
- **Aliases** are checked as what they stand for; a recursive alias is
  checked by unfolding it as the value is walked, which ends, as a value is
  finite.
- **Tuples** are checked by position: `[num, str]` is a list of two, a
  number then a string.
- **A generic struct or enum** is checked for its schema or cases and, with
  its type arguments, for each field whose declared type uses a type
  parameter: `struct<Box<num>>` checks that `value` is a number, and
  `Result<num, str>` that an `Ok`'s `value` is.

## The error

A failed check is a checked runtime error, with the code
`annotation_mismatch`, raised where the value reaches the place. It unwinds
as any runtime fault does, so `defer onerror` sees it, with its `type` field
`"annotation_mismatch"`. It reads `expected T, got U: place`, where `U` is
the shallow type of the value, as `str`, `list`, or an enum's name, and the
place is one of:

| Place | Named as |
| --- | --- |
| A declaration | the value of `name` |
| An assignment | the value assigned to `name` |
| A parameter | the argument `name`, with "whose type the function's body relies on" for an inferred type |
| A result or `return` | the function's result |
| A struct field | the field `name` |
| An argument of a call through a function value | argument `n` |
| A call through a bare `fn` or with a spread, to a function with a parameter no check can establish | a call through a bare `fn` or with a spread, then the parameter |
| A value host code sends into a sink | refused at the send, as `invalid` |
| A conversion | the converted value |
| A `foreign` result | the result of foreign `module.name` |

A deep check adds the first part of the value that failed, as a path from
it, with that part's type and the type it must have:

```text
runtime error: expected list<{name: str}>, got list: the argument `people`: the part `[1].name` is num, but must be str
  --> lib.slug:4:13
  in <fn #1> at main.slug:9:12
```

Its location is the declaration, assignment, `return`, struct, or call; for
a parameter or a body's result, the function whose signature has the
annotation, with the call in the frames. A field a schema checks where the
struct is made names where the schema, which has the annotation, was
declared: `the field \`name\`, annotated in the schema at pets.slug:1:17`.

## Not checked

- A value the checker proved, whether its place is annotated or its type
  inferred.
- The elements of a bare `list` or `map`, which are `any|nil`: code narrows
  each where it uses it.
- What a function value will be called with: a function's parameter types
  are guaranteed only inside it, by its entry checks.
