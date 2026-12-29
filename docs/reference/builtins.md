# Builtins and built-in modules

What a program has without pinning a clutch: the implicit builtins, and the
modules `slug.channel` and `slug.test.runner`, which the installation holds in
`lib/`. A clutch's own documentation describes the modules it provides.

## Reading signatures

Signature blocks use Slug declaration notation with bodies omitted; they are
reference material, not runnable programs. Names on the left are module exports.
For example, after `val std = import("slug.std")`, call `std.map(values, f)`.
Parameter names are also named-argument labels. Defaults, variadic markers,
generic parameters, and return annotations are preserved. When a declaration
has no return annotation, the notes explain its behavior.

A function type is `fn(P1, ...):R`: its parameters, then its result. `T|nil` can be absent; `any`
excludes `nil`, while `any|nil` accepts every value. Annotations do not convert
values. Resource and exported type names are local to their module; qualify
them through an imported module binding when needed.

## Implicit builtins

[Builtin contract](https://github.com/sluglang/slug-rs/blob/master/lib/slug/builtin.slug).
These names are already available; do not import `slug.builtin`.

```text
print = fn(...values):nil
println = fn(...values):nil
len = fn(value:str|bytes|list|map):num
keys = fn<K, V>(m:map<K, V>):list<K>
chan = fn<T>(capacity:num = 0):[sink<T>, source<T>]
close = fn(channel:sink|source):nil
```

`print` and `println` write and flush space-separated values; only `println`
adds a newline. `len` counts Unicode scalars for strings, bytes for bytes, and
elements for lists/maps. Map key order is unspecified. `chan<T>(capacity)`
gives a channel's two ends: `val [sink, source] = chan<str>(8)`. Values are
sent into the `sink<T>` and received from the `source<T>`; a function given
only one end can only do that. Both ends can be shared and closed, and close
the same channel. `sink<T>` takes narrower types (a `sink<str|num>` is a
`sink<str>`) and `source<T>` gives wider ones (a `source<str>` is a
`source<str|num>`). A bare `source` gives `any|nil`; a bare `sink` can only
be closed. There is no `chan<T>` type. A capacity of zero is a rendezvous;
capacity must be a non-negative integer. Closing is idempotent; receives
drain queued values before returning `nil`.

`Error` is both a type and a function. The type is the closed record
`{| type: str, msg: str, code: any|nil, data: any|nil, cause: any|nil |}`.
The function is `Error(msg, type = "Error", code = nil, data = nil, cause = nil)`:
it returns a map of all five keys, and a call may name its arguments to skip
a default: `Error(type = "app.input", msg = "name is required")`. A module
that declares its own `type Error` shadows the type. A thrown error is any
value, and the runtime's own errors have this shape too, so
`defer onerror(e)` may match one with `e as Error` or by its keys.

The runtime also supplies these operations, described in the
[language specification](../language/language-specification.md):

| Operation | Result and restrictions |
|---|---|
| `cfg(key, default)` | Immutable configuration value or fallback; `key` is a string. Fallback-based string conversion is not validation. |
| `int(value)` | Truncates a finite number toward zero. |
| `stacktrace(error)` | A string for the active error; use inside its error handler. |
| `describe(module, unexported = false)` | List of declarations, each `{name: str, exported: bool, mutable: bool, task: bool, documentation: str\|nil, tags: list<{name: str, arguments: list<any\|nil>}>, value: any\|nil}`; initializes the named module. Unexported inspection requires permission. |
| `import("module.name")` | Module exports; module names and resolution are host-controlled. |
| `import<{name: Type, ...}>(moduleName)` | A computed module name: the record type names the exports used, checked against the modules' types before they run (`annotation_mismatch` if one does not fit). `import(computed)` without it is the compile error `untyped_import`. |
| `asset("name")` | Compile-time embedded bytes from the owning project's or clutch's assets; requires a literal name. |

## Channels: `slug.channel`

[Source](https://github.com/sluglang/slug-rs/blob/master/lib/slug/channel.slug).
Creation and closing use the implicit `chan` and `close` builtins.

```text
send = fn<T>(channel:sink<T>, payload:T):sink<T>
trySend = fn<T>(channel:sink<T>, payload:T):sink<T>|nil
recv = fn<T>(channel:source<T>, timeout:num = 0):T|nil
tryRecv = fn<T>(channel:source<T>):T|nil
await = fn<T>(handle:task<T>, timeout:num = 0):T
```

`send` blocks until accepted and returns the sink. Sending `nil` or sending
to a closed channel fails. `trySend` returns `nil` if it cannot send immediately.
`recv` waits for a value or returns `nil` once closed and drained. `tryRecv`
returns `nil` when no value is ready; it does not distinguish empty from closed.
Positive timeouts are milliseconds and throw `TimeoutError`; zero waits
indefinitely. `await` returns the task result or propagates its error.

## Test runner: `slug.test.runner`

Installed source: `lib/slug/test/runner.slug` in the Slug home.

```text
type Declaration = {name: str, value: any|nil, tags: list<Tag>}
type Tag = {name: str, arguments: list<any|nil>}
run = fn(modules:list<str>, discover:fn(str):list, verbose:bool = false,
         filter:str = "", places:map<str, str> = {}, heading:str = "",
         base:str = ""):num
```

Pass module names and an application-defined callback
`fn(name:str):list { describe(name) }`; the runner checks each declaration
it gives as a `Declaration`. Defining it in the test entry preserves
relative resolution of sibling test files. Only exported declarations are
discovered by default. The runner executes `@test` and `@testWith` tags,
continues after failures, and reports totals. Assertion failures and wrong
results count as failures; unexpected throws count as errors, including
`throw nil`. Discovery failures, malformed tags, and non-function tagged
values are errors too. Setup/tag errors do not count as executed tests.

Module names run once in supplied order, declarations in metadata order, and
examples in tag order. `verbose` prints passing tests as well as failures.
The result is 0 for success and 1 for any failure/error or no tests; return it
from the application's `main`. No filesystem scanning or legacy argument
parser is involved: [`slug test`](cli.md#testing) finds tests and calls it.
`filter` runs only the tests whose label holds it, `places` gives a location
for a label to print under a failure that threw nothing, `heading` leads the
totals, and a location under `base` is printed relative to it.
