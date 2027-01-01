# Slug language essentials

Each Slug code block below can run as its own program. This guide covers common
application patterns; consult the upstream sources linked in [README](README.md)
for detailed rules and implementation availability.

## Bindings, expressions, and calls

```slug
val greet = fn(name:str, title:str = "Mx"):str {
    "Hello $title $name"
}
var count = 0
count = count + 1
println(greet(name = "Slug", title = "Dr"))
println(if (count > 0) { "ready" } else { "waiting" })
```

Use `val` for immutable bindings and `var` for reassignment. A block evaluates
to its final expression; an empty block is `nil`. Function declarations use
`val name = fn(...) { ... }`. Named arguments use `=`, while annotations and
map fields use `:`. `if` requires a parenthesized condition and brace blocks.
Newlines usually separate statements; use commas between collection entries.

Double quotes support escapes and `$name` or `${expression}` interpolation.
Single quotes are raw strings. `//` begins a line comment. Documentation blocks
use `/** ... */`: one line, or with `*` at the start of each non-empty content
line.

Bytes are written in hexadecimal, `0x"0102"`. To put numbers into bytes, write
fields with a type: `0x"${x:u16le}00${y:i32be}"`. The types are `u8`, `i8`, and
`u16`, `i16`, `u24`, `i24`, `u32`, `i32` or `i64` followed by `le` or `be`.
There is no `u64`. Floats are `f32` and `f64` with `le` or `be`, and `bytes`
places a bytes value. A value that does not fit is an error.

The same form is a pattern: `0x"cafe${size:u16le}${body:bytes}"` binds `size`
and `body`. A `bytes` field must be last, and a match needs a `_` case. To read
many records, match a slice, `data[at:at + 3]`, not the rest of the bytes,
which is copied each time.

## Types and narrowing

Common annotations are `num`, `str`, `bool`, `bytes`, `nil`, `list<T>`,
`map<K, V>`, and unions such as `str|nil`. `any` excludes `nil`; `any|nil`
includes every value. A function type is `fn(P1, ...):R`: its parameters, then its result; with type
parameters of its own, `fn<T>(list<T>):T`, a call through it infers them afresh,
so a record of generic functions keeps their generics. A
function that always throws returns `never`, `fn(msg:str):never`, and a call
to it ends its block as `throw` does.
Annotations do not coerce values. A `var`'s inferred type constrains later
assignments, so annotate a binding that intentionally holds several kinds of
value. A `var` record also keeps its fields: annotate one used as a map, as
`var seen:map<str, num> = {a: 1}`. A `nil` test of a `var` stops holding once a
call may have assigned it: read it into a `val` first, as `val now = current`,
and test that.

Slug is strictly typed: every value has a static type, inferred or annotated,
or the program does not compile. Annotate a parameter whose uses do not show
its type (`untyped_parameter`): `fn(x) { x / 2 }` is inferred as `num`, but
`fn(a, b) { a + b }` needs `a:num, b:num` or the like. A function literal
written where a function type is expected (an argument, an annotated binding,
a typed field or element, or a declared result) takes its parameter types from
it, so leave those unannotated: with `entries:list<{path: str}>`,
`each(entries, fn(entry) { entry.path })` makes `entry` a `{path: str}`, and
`val f:fn(str):num = fn(s) { len(s) }` makes `s` a `str`. A recursive
function's result comes from the paths that do not recurse:
`val fib = fn(n) { if (n < 2) { n } else { fib(n - 2) + fib(n - 1) } }` gives
`num`, unannotated. Annotate a declaration
from an empty literal, `var seen:list<str> = []`. A value of type `any|nil`,
as an element of a bare `list` or `map`, a caught error, or parsed JSON, is
narrowed with `match`, a nil test, or `as` before it is used, passed to a
typed parameter, or returned (`unnarrowed_any`, `type_mismatch`). `value as T`
checks the value where it is written, so `T` must be a type a check can
establish (`uncheckable_conversion`): not a type parameter of the enclosing
function, as `as list<T>`, so convert to the concrete type where the value is
used; and not `fn(...):R`, `task<T>`, `sink<T>`, or `source<T>`, whose check
sees only the kind, so convert to the bare `fn`, `task`, `sink`, or `source`.
A call through a bare `fn` gives `any|nil`.

```slug
val display = fn(value:str|nil):str {
    match value {
        nil => "missing"
        text => text
    }
}
println(display(nil))
println(display("ready"))
```

Match cases use `=>` and are separated by newlines or semicolons. `_` is a
wildcard; ordinary names bind values, rather than comparing to an existing
variable. Use a pinned pattern (`^name`) to compare to an existing value.
Type constraints such as `items:list` narrow a case's value. A match must
cover every value its subject may have, or it does not compile: `[]` and
`[h, ...t]` cover a list, and a binding or `_` covers the rest. End a match
of an open-ended value, as a map or `any|nil`, with `_ => nil` when the
rest should give `nil`. A tag test in
`slug.std`'s `filter` or `find` narrows what they give, so `filter(events,
fn(e) { e.kind == "war" })` is a list of the `"war"` events.

A generic function's type parameter may be bounded by a record type, so the
function can read and set those fields and still give back the caller's own
record: `val shift = fn<T:{x: num}>(p:T):T { p + {x: p.x + 1} }`.

`value as Type` converts a value from outside the type system, such as parsed
JSON, to a type, checking it deeply and throwing `annotation_mismatch` when it
is not one: `val config = json.parse(text) as {name: str, port: num}`. Use it
at boundaries; use `match` when a mismatch should be handled rather than thrown.

## Immutable collections and records

```slug
val original = [1, 2]
val appended = original :+ 3
val combined = original + [3, 4]
val user = {name: "Slug", active: true}
val updated = user + { active: false }
val field = "score"
val scores = {[field]: 7}
println([original, appended, combined])
println([user.active, updated.active, scores["absent"] ?? 0])
```

Lists and maps are immutable values. Appending (`:+`), concatenating lists
(`+`), merging maps (`+`), and removing a map key (`-`) return new
values; `+` also replaces a record's fields, as `user + { active: false }`. Retain the result or reassign a `var`. A right-hand map merge overwrites
matching keys. Map order is unspecified. A missing map key returns `nil`.
`??` evaluates its fallback only for `nil`, preserving `false`, `0`, and `""`.
The fallback may leave instead: `name ?? return nil`, `name ?? throw ...`.

Bare map keys are strings: `{name: value}`, and `{nil: 1}` has the key `"nil"`;
but `true`, `false`, and numbers are keys of their own type, so a table of
keywords is written `{"true": ..., "false": ...}`. Computed keys need brackets:
`{[key]: value}`. Dot access reads string keys; there is no implicit receiver
when calling a function held in a map. Lists, strings, and bytes support negative
indices and slices such as `[1:3]`. String positions count Unicode scalars.

A record type says what a map holds. An open one, `{name: str}`, takes any
map with at least those fields. A closed one, `{| name: str, active: bool |}`,
lists every field:

```slug
type Named = {name: str}
val label = fn(value:Named):str { value.name }

type User = {| name: str, active: bool |}
val user:User = { name: "Slug", active: true }
val disabled:User = user + { active: false }
println(label(disabled))
println([disabled.name, disabled.active])
```

A value of a record type is an ordinary map literal; there is no constructor. A literal given a closed type may
list no other key, and a field it omits must take `nil`. For a default, write a
function that builds the literal. Declare shared types once at module level.

A record merge sets only the fields the left side's type lists. To add others,
as when building a template's context from a typed record, make it a map first:
`(data as map<str, any|nil>) + {dataMode: "demo"}`.

## Repetition and pipelines

```slug
val {map, each, reduce} = import("slug.std")
val doubled = [1, 2, 3] /> map(fn(n:num):num { n * 2 })
each(doubled, fn(n:num) { println(n) })
println(reduce(doubled, 0, fn(total:num, n:num):num { total + n }))
val sumTo = fn(n:num, total:num = 0):num {
    if (n == 0) { total } else { recur(n - 1, total + n) }
}
println(sumTo(10))
```

There are no `for`, `while`, or `loop` constructs. Use `map` for transformed
results, `filter` for selection, `reduce` for an accumulator, and `each` for
effects whose results you do not need. `/>` supplies its left side as the
call's leading argument. `recur(...)` restarts the current function without
growing its stack and must be in tail position.

## Errors and cleanup

```slug
val positive = fn(value:num):num {
    if (value <= 0) { throw "expected a positive number" }
    value
}
val safe = fn():num {
    defer onerror(error) { return 0 }
    positive(-1)
}
println(safe())
```

`throw` propagates a value. Use `defer { cleanup() }` to run cleanup when its
enclosing scope exits. `defer onsuccess` runs only after success.
`defer onerror(error)` recovers if its handler completes without throwing;
its result becomes the function result. A handler that only logs must end
with `throw error` to preserve failure. What it catches is `any|nil`:
match its shape, as `match error { {type: "io", msg: m} => ...; _ => throw
error }`, so errors it does not name keep propagating. Slug has no
`try`/`catch` syntax.
For expected invalid input, consider an explicit result value instead of
recovering from an unrelated runtime fault.

## Modules and concurrency

Imports use names such as `import("app.greeting")`; only declarations prefixed
with `export` are public. Prefer a module binding or explicit destructuring
over wildcard imports. Modules initialize once and imports observe live exported
bindings. Keep initialization dependencies simple and avoid cyclic use of values
before they initialize. See the [multi-module example](examples/README.md).

```slug
val main = fn() {
    val channels = import("slug.channel")
    nursery {
        val [outbox, messages] = chan<str>()
        val sender = spawn { channels.send(outbox, "hello") }
        println(channels.recv(messages))
        channels.await(sender)
        close(outbox)
    }
}
```

`spawn` shares captured bindings; the nursery owns and joins its children.
`fork` sees a snapshot and restricts shared writes, transferred values, native
calls, and module initialization. Initialize dependencies before forking.
`chan<T>()` gives a channel's two ends, `[sink<T>, source<T>]`: send into the
sink, receive from the source. Channels carry non-nil messages; receive
returns `nil` after a closed channel drains. `select` supports receive, send, task completion, and timers. Awaiting a
task uses `slug.channel.await`, not an `await` expression keyword. Consult the
runtime requirements before designing cancellation or parallel work.
