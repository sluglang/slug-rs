# Conversions only to checkable types

## Status

Accepted on 2026-12-06; not yet implemented. Follows [computed imports are
checked against an interface](2026-12-06-interface-checked-computed-imports.md),
which removed the last need for `as` to a function type.

## Context

A run-time check tests what a value is now. A list, map, or record is all
there is to check, so a deep check vouches for it. A function, channel, or
task is a promise about later: what it will return, deliver, or finish with.
The runtime can test its tag, that it is a function, but nothing short of
running it tests `fn<num, str>`.

`match` already refuses such a constraint as not runtime-checkable. `as`
accepts it, checks the tag only, and leaves the value unproven. The
transient machinery then checks it at every use:

- the result of every call through a function value (`CallPositionalResult`
  and the chunk signatures it compares);
- the function-value half of the parametricity analysis, which decides which
  generic calls check their results because an argument holds an unproven
  function;
- every receive from a `chan<T>` and every `select` receive case;
- every `await` of a `task<T>`.

Other languages take one of five routes ([the
discussion](#alternatives)): unchecked casts (TypeScript, Java's erased
generics), wrappers checked on every use (Typed Racket), transient checks at
every use (Reticulated Python, and Slug until now), types carried by every
value (Go, C#), or no conversion to such types at all, with data from outside
checked where it enters (Elm, Haskell, OCaml). Slug is strictly typed and
erases type arguments, as Java does, so a value cannot carry its full type:
`fn<T>(): chan<T> { chan(4) }` makes a channel without knowing `T`. That
leaves the last route, which is where strict typing already points.

What still makes these values unproven:

- **Functions:** `as` to a type holding `fn<...>`; a generic call whose
  result is checked at a type argument holding one, as
  `assertType<fn<num, num>>(v)`. A module's exports reached by reflection
  are `any|nil` and recovered the same way. Computed imports no longer are a
  source.
- **Tasks:** only `as` and checked generic results. `spawn` and `fork` type
  every task they make; no code converts to `task<T>`.
- **Channels:** `as` and checked generic results; one use, Crawl's web test,
  `stream as chan<str>`. And host code: `slug.io.stdin`, `slug.signal`, and
  `slug.io.fs` pass a channel to a `foreign` function, whose native producer
  sends values into it that nothing typed.

Two related facts surfaced while writing this record:

- **Bare `chan` is a soundness hole.** A typed channel narrowed to `chan`, as
  `match v { d:chan => send(d, 1) }`, accepts a value of any type, and a
  receiver of the `chan<str>` it was gets `1`, unchecked, since the channel
  was made by `chan()` and so is proven.
- **Bare `fn` is callable with any arguments.** The function called checks
  its own parameters on entry; that is the checked entry of the
  checked/proven entry split. The test runner relies on it: `work:fn` is
  called as `work(...arguments)`, as is `slug.test.check`'s `function:fn`.

## Decision

The principle: **a value's type is proven by how it was made; data from
outside is checked where it enters; a type no check can test cannot be
asserted.**

### What cannot be asserted

A type is **not checkable** when it holds, anywhere in it, a function type
with parameters or a result (`fn<...>`), a `chan<T>`, or a `task<T>`, or
when `match` already finds it not runtime-checkable. Bare `fn`, `chan`, and
`task` are checkable: their tag is all they say.

- `value as T` with `T` not checkable is the source error
  `uncheckable_conversion`. Its message names the part that cannot be checked
  and the typed routes: a record or enum of functions, a union narrowed by
  `match`, `import<I>(...)` for code chosen at run time, or a typed
  parameter.
- So is a generic call whose result would be checked against a type argument
  that is not checkable, as `assertType<fn<num, num>>(v)`: the check it
  would need is the one `as` cannot make.
- A `foreign` declaration, other than a builtin's, whose result type is not
  checkable is the same error. Host code cannot give Slug a proven function,
  channel, or task. No such declaration exists.

### Bare `chan` is receive-only

A value of type `chan` can be received from, giving `any|nil`, closed, and
selected on as a receive case. Sending through it is a source error,
`type_mismatch`: the channel's element type is unknown, so no value can be
shown to fit. The one use in the repository, the HTTP server streaming a
response body, only receives.

### Bare `fn` stays callable

A call through a value of type `fn` gives any arguments and returns `any|nil`,
as now. The function called checks its parameters on entry. The checked entry
therefore stays, used only by calls through a bare `fn`: every typed call,
direct or through a `fn<...>` value, uses the proven entry.

### Host sends are checked where they enter

When a channel is passed to a `foreign` function whose parameter is
`chan<T>`, and the host takes a native producer for it, the producer checks
each value it sends against `T` when the value enters the channel: a value
that does not conform is not delivered, and the producer reports a
`native.type` error to the host. `T` comes from the declaration, not from the
value, so erasure does not matter. Values are already converted from owned
native values when they drain, which is where the check runs.

A Slug-to-Slug send is proven by the checker, so no receive needs a check.

### What is removed

With every `fn<...>`, `chan<T>`, and `task<T>` value proven:

- the result check on a call through a function value, with
  `CallPositionalResult` and the chunk signatures it compares, which moves
  `.cslug` to format 3;
- the function-value half of the parametricity analysis: a generic call no
  longer checks its result because an argument holds a function;
- the receive and `select` receive checks;
- the `await` check.

What stays, all first-order data checks where data enters: `cfg` reads, `as`
to a checkable type, `foreign` results, host channel sends, generic results at
a type parameter the callee could not prove (`assertType<num>(v)`), and the
checked entry for bare-`fn` calls.

## Alternatives

- **Ban functions only.** Smaller, but leaves channel and task receive and
  await checks, and the bare-`chan` hole, for a smaller principle.
- **Reified channel and task types** (Go). Makes `as chan<T>` checkable, at
  the cost of a type on every channel and task, and fails for those made
  inside generic code, where `T` is erased.
- **Checking wrappers** (Typed Racket). Sound, but adds a value kind, changes
  identity and equality, and costs on every call, send, and receive.
- **Bare `fn` not callable.** Removes the checked entry too, but the test
  runner, and any code calling functions it holds only as `fn`, would need a
  typed replacement. Left for later.
- **Fix bare `chan` with a run-time check on send.** The channel's `T` is
  erased, so there is nothing to check against.

## Consequences

- `match` and `as` agree on what can be checked, and the language can say in
  one sentence what a check can vouch for.
- Every typed function, channel, and task value is proven; the run-time cost
  of calls through function values, receives, and awaits falls to that of
  their untyped forms.
- The bare-`chan` hole is closed.
- A bad value from host code fails at the producer, naming the declaration,
  rather than at a later receive.
- The proven/checked entry split stays, for bare `fn`. The native tier keeps
  taking kernel types from entry checks.

## Migration

- `as` to an uncheckable type, and a checked generic result at one, become the
  source error `uncheckable_conversion`: **Breaking** in the changelog.
  What converts to such a type today, all of it in tests:
  - Crawl's web test, `stream as chan<str>`: receives through the bare `chan`
    and narrows each value.
  - Calls of a value only checked to be a function, to exercise host or
    entry checks (`slug.core`'s string tests, the bounded-generics
    conformance fixture, the native-adapter and typed-native tests) or to
    call a function reached by reflection over a module's exports (the CLI
    module tests, `all[0].value as fn<num, num, num>`): convert to bare `fn`
    and call that, which checks the arguments on entry and gives `any|nil`.
  - VM tests that convert a channel made by an untyped test native, as
    `make_channel(0) as chan<any|nil>`: use the `chan` builtin, or the bare
    `chan` where they only receive.
- Sending through a bare `chan` becomes a source error: **Breaking**. Nothing
  in the repository does.
- `.cslug` format 3, for the removal of chunk signatures.
- `docs/language/annotation-checks.md` loses the rows for calls through
  function values, receives, awaits, and generic calls holding function
  values; the language specification states the principle where it describes
  `as`, and that bare `chan` is receive-only.
