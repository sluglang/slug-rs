# Trusted types are proven or checked

## Status

Accepted on 2026-12-07. The channel pair, the conversion bans, and the host
checks are implemented; the removals are not yet. Follows [computed imports are
checked against an interface](2026-12-06-interface-checked-computed-imports.md),
which removed the last need for `as` to a function type, and narrows [checked
`as` conversion](2026-11-30-checked-as-conversion.md).

## Context

A run-time check tests what a value is now. A list, map, or record is all
there is to check, so a deep check vouches for it. A function, channel, or
task is a promise about later: what it will return, deliver, or finish with.
The runtime can test its tag, that it is a function, but nothing short of
running it tests `fn<num, str>`. A type parameter cannot be tested at all: it
is erased.

`match` already refuses such constraints as not runtime-checkable. Elsewhere
the checker trusted types nothing established, and the transient machinery
checked them later, at every use:

- the result of every call through a function value (`CallPositionalResult`
  and the chunk signatures it compares);
- the parametricity analysis, which decides which generic calls check their
  results, because an argument holds an unproven function or the callee
  converts with `as T`;
- every receive from a `chan<T>`, every `select` receive case, and every
  `await` of a `task<T>`.

Languages take one of five routes: unchecked casts (TypeScript, Java's erased
generics), wrappers checked on every use (Typed Racket), transient checks at
every use (Reticulated Python, and Slug until now), types carried by every
value (Go, C#), or no conversion to such types, with data from outside checked
where it enters (Elm, Haskell, OCaml). Slug erases type arguments, as Java
does, so a value cannot carry its full type: `fn<T>(): chan<T> { chan(4) }`
makes a channel without knowing `T`. That leaves the last route, where strict
typing already points.

Writing this record found three holes of the same kind, open today:

- **A bare `chan` accepts any send.** A typed channel narrowed to `chan`, or
  passed to a parameter `c:chan`, is a `chan<any|nil>`:
  `fn(c:chan) { send(c, 1) }` given a `chan<str>` puts `1` in it, and a
  receiver of the `chan<str>` gets it unchecked, as the channel was made by
  `chan()` and so is proven.
- **`as T` in generic code checks nothing**, and the value it gives can reach
  a send: `fn<T>(c:chan<T>, x:any|nil) { send(c, x as T) }` puts a `num` in a
  `chan<str>`. It is safe today only where the value leaves through a checked
  result, or through a call of a function value, whose callee checks its
  arguments on entry.
- **A `foreign` result is checked by kind only**: a declared `list<str>` is
  checked to be a list, and its elements are trusted. A result at a type
  parameter is checked not at all.

## Decision

The principle: **a type is trusted only when the checker proved it or a
run-time check established it. A conversion is allowed only to a type a
run-time check can establish. Data from outside is checked, in full, where it
enters.**

### Checkable types

A type is **checkable** when a run-time check can establish it: it holds no
type parameter, no function type with parameters or a result (`fn<...>`), no
`sink<T>` or `source<T>`, no `task<T>`, and is not one `match` already finds
not runtime-checkable. The bare `fn`, `source`, `sink`, and `task` are
checkable: their tag is all they say.

- `value as T` with `T` not checkable is the source error
  `uncheckable_conversion`. That includes `as T` with `T` a type parameter.
  Its message names the part that cannot be checked and the typed routes: a
  record or enum of functions, a union narrowed by `match`, `import<I>(...)`
  for code chosen at run time, a typed parameter, or `as` with a concrete type
  where the value is used.
- `slug.test`'s `assertType<T>(value)`, which is `value as T`, is removed: its
  callers write `value as T` with the concrete type, which checks the same and
  fails the same way.
- A `foreign` declaration, other than a builtin's, whose result type is not
  checkable is the same error. Host code cannot give Slug a proven function,
  channel end, or task, nor a value at a type parameter, which no check can
  establish. Its parameters may be generic: they pass proven values to the
  host, except a sink, through which the host gives values back (below). A
  builtin's result stays proven: the runtime implements it with its
  signature.

### Host results are checked in full

A `foreign` result is checked against its declared type deeply, as `as`
checks a value, not by kind: a `list<str>` result is checked to be a list of
strings.

### Channels are a pair of ends

`chan<T>(capacity = 0)` returns `[sink<T>, source<T>]`:

```slug
val [jobs, queue] = chan<num>(8)
spawn { send(jobs, 1); close(jobs) }
recv(queue)                             // num|nil
```

- A **sink** is where values go in: `send`, `trySend`, and `select`'s `send`
  case take a `sink<T>`. `sink<T>` is contravariant: a `sink<str|num>` fits a
  `sink<str>`.
- A **source** is where they come out: `recv`, `tryRecv`, and `select`'s
  `recv` case take a `source<T>`. `source<T>` is covariant: a `source<str>`
  fits a `source<str|num>`.
- Both ends can be shared, sent to other tasks and across forks, and closed.
  They share one closed state: closing either is what `close` is today. Later
  sends fail, receivers drain and then get `nil`, and a native producer sees
  cancellation. A receiver closing to stop its producer, as the HTTP server
  does to a response body, still works.
- `T` is inferred as `chan` infers it today: from the type argument or the
  expected type of the destructuring. `chan` stays a builtin, so its result is
  proven.
- The bare `source` is `source<any|nil>`, the top of all sources: it can be
  received from, giving a value narrowed before use. The bare `sink` can only
  be closed: no value can be shown to fit an element type it does not know.
- The type `chan<T>` is removed; `chan` names only the builtin. A channel
  never accepts a send of a type it was not made for, so the bare-`chan` hole
  cannot be written.
- Two ends are equal when they are ends of the same channel facing the same
  way.

Libraries say which end they hand out: `stdin.readLines()`,
`signal.notify()`, and `tcp.chunks()` give sources; `http.Answer`'s body is a
`source<str|bytes>`, so a handler's `source<str>` fits. A `foreign` function
that publishes takes a `sink<T>`.

### Host sends are checked where they enter

When the host takes a native producer for a `sink<T>` passed to a `foreign`
parameter of that type, each value it sends is checked against `T` when it
enters the channel. A value that does not conform is not delivered, and the
producer reports a `native.type` error to the host. `T` comes from the
declaration, not the value, so erasure does not matter. So, found when this
was implemented, a non-builtin `foreign` parameter that is a sink of a type
parameter, `fn<T>(c:sink<T>)`, is refused as `uncheckable_conversion`: its
declaration fixes no `T`, and host code could send any value into a channel
of strings. Nothing outside tests declared one.

### Bare `fn` stays callable

A call through a value of type `fn` gives any arguments and returns `any|nil`,
as now; the function called checks its parameters on entry. The checked entry
stays for these calls only: every typed call, direct or through a `fn<...>`
value, uses the proven entry. The test runner calls its test functions this
way.

Amended on 2026-12-07, when the removals were implemented: an entry check
cannot establish a parameter of a `fn<...>`, `sink<T>`, `source<T>`, or
`task<T>` type any more than `as` can, so a call through a bare `fn` could
hand a function a `sink<num>` for its `sink<str>`. Such a call, and a call
with a spread argument, which reaches the parameters unproven the same way,
checks that the function it enters has no parameter of a type that holds
one, or of a generic struct or enum whose fields do; one that has is the
run-time error `annotation_mismatch`, naming the parameter (user decision,
2026-12-07, over allowing a bare `fn` no arguments, or making it not
callable). A parameter of a type parameter alone is allowed: values are
immutable, so the function can only pass such a value on, compare, narrow,
or return it, and the call gives `any|nil`. And a bare `fn` no longer
serves where a `fn<...>` is expected, which let a value nothing established
become a typed function. `@testWith` examples are such calls, so those of
`slug.std`'s higher-order functions became `@test` functions.

### What is removed

With every value at a type parameter, and every `fn<...>`, `source<T>`,
`sink<T>`, and `task<T>` value, proven:

- the result check on a call through a function value, with
  `CallPositionalResult` and the chunk signatures it compares, which moves
  `.cslug` to format 3;
- the parametricity analysis, both halves, and the result checks of generic
  calls;
- the receive, `select` receive, and `await` checks.

What stays, all first-order data checks where data enters: `cfg` reads, `as`
to a checkable type, `foreign` results, host channel sends, and the entry
check for calls through a bare `fn`.

## Alternatives

- **Ban function conversions only.** Leaves the channel and `as T` holes, and
  the receive and await checks.
- **`as T` only as a function's result**, where the call's check covers it.
  Works, but keeps a placement rule and the generic result checks.
- **Directional channel types over a full `chan<T>`** (Go's `<-chan T`).
  Sound, but keeps an invariant full type beside two variant ones, with
  inference choosing which end a full channel is used as. The pair gives
  direction by construction.
- **Bare `chan` receive-only, with `T` bound to `any|nil`** where it appears
  in no other parameter. Sound only by an argument about what a generic
  callee can produce: a hidden variance rule.
- **Reified channel and task types** (Go). Make `as chan<T>` checkable, at the
  cost of a type on every value, and fail inside generic code.
- **Checking wrappers** (Typed Racket). Sound, but add a value kind, change
  identity, and cost on every use.
- **Native modules trusted, as builtins are**, instead of checking their
  results in full. Fits the clutches this repository writes, not third-party
  native code.
- **Bare `fn` not callable.** Removes the checked entry too, but the test
  runner, and any code calling functions it holds only as `fn`, would need a
  typed replacement. Left for later.

## Consequences

- `match` and `as` agree on what can be checked, and the language can say in
  one sentence what a check vouches for.
- Every typed function, channel end, and task value is proven, and so is
  every value at a type parameter; calls through function values, receives,
  and awaits check nothing.
- The three holes are closed.
- Channel ownership is visible in code: a function given only a source cannot
  publish, and a host that publishes says so with a `sink<T>`.
- A bad value from host code fails where it enters, naming the declaration,
  rather than at a later use.
- The proven/checked entry split stays, for bare `fn`. The native tier keeps
  taking kernel types from entry checks.
- The VM gains sink and source value kinds, or a direction on the channel
  value, so `match` can test them; fork crossing, `select`, the native
  producer ABI (a producer is taken for a sink), and the embedded builtin
  change with it.

## Migration

No backward compatibility is kept; each change is **Breaking** in the
changelog.

- Channels: about 100 `chan(...)` calls, 210 `chan<...>` annotations, and 250
  send and receive sites across 60 files, many in Rust test strings and docs,
  move to ends. Code that sends and receives on one channel holds both.
- `as` to an uncheckable type, all of it in tests today:
  - Crawl's web test, `stream as chan<str>`, receives from the body's source.
  - Calls of a value only checked to be a function, to exercise host or entry
    checks (`slug.core`'s string tests, the bounded-generics conformance
    fixture, the native-adapter and typed-native tests), or to call a function
    reached by reflection over a module's exports (the CLI module tests): they
    convert to bare `fn` and call that.
  - VM tests that convert a channel made by an untyped test native use the
    `chan` builtin.
- `assertType`'s callers, about eight, all tests, write `as` with the
  concrete type.
- `as` to a type holding a type parameter outside tests, found when the ban
  was implemented: `slug.db.sqlite`'s `query<T>` and `statement.query<T>`
  return `list<Row>`, and their callers convert, `sqlite.query(db, sql) as
  list<{id: num}>` (user decision, 2026-12-07: a row decoder argument was
  considered, and can be added later as a separate function if generic code
  needs one); Crawl's `rng.shuffle<T>` shuffles its own list rather than
  converting the generator's.
- A function body giving back a value of type `any|nil` as a `T` was
  accepted, with its callers checking the result; it is a type mismatch.
- No non-builtin `foreign` declaration has a generic result. Native results
  whose elements are wrong now fail where they enter.
- `.cslug` format 3, for the removal of chunk signatures.
- `docs/language/annotation-checks.md` loses the rows for calls through
  function values, receives, awaits, and generic calls; the language
  specification describes channel ends and states the principle where it
  describes `as`; the native ABI describes producers taken for sinks.
