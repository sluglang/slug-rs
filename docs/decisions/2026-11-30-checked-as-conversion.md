# A checked `as` conversion

## Status

Accepted on 2026-11-30, and implemented. Part of the path of [strict typing
only](2026-11-28-strict-typing-only.md): one of the explicit runtime checks
that stay after the switch, beside `match`, `must`, and `assertType`.
`value as Type` lowers to a call of a builtin identity, `as<Type>(value)`,
whose result is unproven, so the call site checks it, or, where the type
names the enclosing function's type parameters, the caller does.

## Context

Data that arrives from outside the type system has to become typed somewhere:
a JSON document, a database row, a reply from a native thread, a snapshot read
back from storage. The migration met this at every boundary, and each one
grew the same private helper:

```slug
val rowsAs = fn<T>(rows:any|nil):T { rows }
```

`slug.db.sqlite`'s statement module has `rowsAs`, `slug.io.fs` `replyAs`,
Crawl's store `savedAs` and its generator `listAs`, and `slug.test`'s public
`assertType` is the same function. It works because a value the checker
cannot prove that reaches a type parameter in a result makes that result
unproven, and the caller, which knows what the type parameter is, checks the
value against it when it runs. So `val rows:list<{id: num}> =
sqlite.query(db, sql)` checks every row.

It has four problems:

- **It is invisible.** `fn<T>(v:any|nil):T { v }` reads as an unchecked
  cast. Nothing says it is checked, or where.
- **It can check nothing.** Where the caller's type argument is not inferred,
  the call checks nothing and says nothing: `fail(action, replyAs(failure))`
  in `slug.io.fs` did this until it was given `replyAs<Failure>`.
- **The switch would break it.** Strict typing rejects an `any|nil` given as
  a `T`, and the switch removes the implicit boundary checks of gradual
  typing, the ones these helpers rely on.
- **It spreads.** Every boundary needs one, and the gap that leaves generic
  functions out of record fields adds more, as `random.Generator`'s `pick`
  and `shuffle` did.

## Decision

Slug adds a checked conversion, `value as Type`, as a language feature.

- **`as` is a reserved word and a postfix form**, `expression as Type`. It
  binds tighter than every binary operator and looser than prefix operators,
  the pipeline, and calls, as Kotlin's does: `a + b as T` is `a + (b as
  T)`, `-x as T` is `(-x) as T`, and `json.parse(text) as Config` and `rows
  as list<T>` need no parentheses.
- **It checks what its type says, deeply, when it runs**, as an annotated
  declaration's check does, and gives the value as that type. A value that
  does not conform throws an `annotation_mismatch` error, whose message names
  the part that differs, as every type check's does.
- **Where its type mentions the enclosing function's type parameters**, as
  `rows as list<T>` in `fn<T>(...):list<T>`, what is known of them is
  checked there, and the rest by the caller, which knows them. This is the
  rule the private helpers rely on today, made a stated property of `as`
  rather than an accident of generic functions.
- **A conversion whose type cannot be determined is a compile error**, as
  every unknown type is under strict typing. Its type is written out, so
  inference is only of the caller's type arguments, through the enclosing
  function.
- **The checker knows what `as` gives**, so code after it needs no further
  narrowing. A conversion the checker can prove, of a value already of that
  type, is checked at compile time only and costs nothing when it runs.

`as` throws. A conversion that may fail without throwing is a `match`: `match
value { config: Config => ...; _ => ... }`. A `T|nil`-giving `as?` waits for
code that wants it.

`slug.test`'s `assertType<T>(value)` stays, as the test-friendly spelling:
it converts with `as` and fails the test, with the differing part named, when
the value does not conform.

## Consequences

- The private helpers go: `sqlite.query<T>`'s body becomes `rows(statement,
  []) as list<T>`, and fs's replies, Crawl's store and generator use `as`.
- Boundaries read as boundaries: where a value is checked is where `as` is
  written.
- The switch keeps one deferred check, the caller's check of an `as` that
  mentions type parameters, as part of `as`, and removes the rest of the
  implicit ones.
- The specification gains one expression form and one reserved word.

## Migration

Reserving `as` breaks a binding of that name. The colony evaluation
project's reference and workspace each define a helper `val as = fn(id,
body)`; it is renamed. No other repository source and no Orble source binds
`as`, where it appears only in strings.

## Alternatives

- **Keep the private helpers.** No language change, but each boundary keeps
  an invisible check that can silently check nothing, and the switch must
  keep exactly the implicit machinery it is meant to remove.
- **A builtin function, `cast<T>(value)`.** No new syntax, but a call reads
  as a computation, not a conversion, and it is the helper made public.
- **An unchecked `as`, as TypeScript's.** A promise to the compiler, which
  strict typing exists to remove.
- **Schemas as values, as Zod's.** A runtime description of each type to
  parse with; Slug's types already have one, reached through `as`.

## Path

1. Parse `as` and reserve it; rename the colony evaluation's helper.
2. Check and lower `as`: the deep runtime check of a concrete type, and the
   caller's check where the type mentions type parameters; a compile error
   for an undetermined type.
3. Replace the private helpers and `assertType`'s body with `as`.
4. Specification, agent guides, and changelog.
