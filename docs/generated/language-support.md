# Language Support Matrix

What the current Rust implementation supports of the
[language documents](../language/README.md): 81 features are implemented,
10 partially, and 2 are specified only.

## Partially implemented

- Tags on `val`/`var` declarations and function parameters
- Documentation blocks on top-level `val`/`var`/`foreign` declarations
- Top-level `export` declaration metadata
- Source-level module imports and exported-value maps
- Cooperative task handles with `spawn`, `slug.channel.await`, failure settlement, cancellation-safe waits, explicit nurseries, queued direct-task limits, and suspended task resumption; freestanding builds (ESP32-S3) run tasks and timers on the host's clock
- Fork tasks (`fork`) and `task var`: snapshots, the write rule, sendable values, channels, natives, imports, and initialization; forks run on worker threads in `threads` builds and cooperatively otherwise; embedded multi-core pending
- Nominal `resource Name` declarations, separate exported type paths, strongly typed source signatures, and whole-case match constraints
- Contractive, regular recursive type aliases
- Nursery ownership and `select` receive/send/timer/task-await/default cases
- Standard library and remaining concurrency APIs

## Specified, not yet implemented

- Complete static checking
- Full language specification

## Removed

- Broad `resource` source type

## Implemented

- Lexical bindings and assignment
- List and map destructuring declarations
- Top-level `{*}` map selection declarations
- Decimal integer literals with `_` separators
- Floating-point, hexadecimal, and byte literals
- Double-quoted strings with basic escapes, Unicode-scalar indexing, and slicing
- Raw and triple-quoted strings with basic escapes
- One-to-three-digit octal escapes
- `$identifier` and `${expression}` interpolated strings
- Boolean and nil literals
- Lists and maps, including persistent map merge/removal and the `keys` builtin
- Arithmetic, string concatenation/repetition, and list/bytes concatenation (`+`, `-`, `*`, `/`, `%`)
- Equality and comparisons
- Lexicographic string ordering comparisons
- Integer bitwise, shift, and prefix `~` operators
- Directional list and bytes append/prepend (`:+`, `+:`)
- Pipeline operator (`/>`)
- Short-circuit logical-and and logical-or
- Functions, blocks, conditionals, and captures
- Literal, list, and byte-sequence pattern matching
- `name @ pattern` whole-value bindings
- Pinned `^name` patterns
- Non-binding match-case alternatives
- Non-exact string-key map patterns
- Computed map-pattern keys
- Named map rest captures
- Anonymous list and map rest patterns
- Exact map patterns
- Match guards
- Function match bodies
- Exhaustive matches: list, tuple, record, and literal coverage, `non_exhaustive_match` for every subject type, and the runtime `match` error
- Explicit function return
- The `never` result type for functions that do not return
- Language-level `throw` with checked payloads
- Plain `defer` cleanup on returns and errors
- `defer onsuccess` cleanup
- `defer onerror` cleanup and recovery
- Tail-position `recur(...)` with ordinary call binding
- List, map, and dot indexing
- List slicing
- Untyped struct schemas, construction, defaults, and field access
- Struct copies
- Whole-case type constraints, schema matching, and type narrowing
- `schema` types and nominal `struct<S>` construction inference
- Native function calls and `println`
- `int`, `print`, `len`, and `keys` builtins
- Implicit `slug.builtin` bindings and foundational Slug values
- Positional call spreads and list-literal spreads
- Named ordinary-function arguments
- Final variadic parameters
- Discard function parameters
- Call-time default parameters
- Type annotation syntax, direct body-derived unannotated parameter inference (including finite `+`, `-`, and `*` overload alternatives with a private 16-scheme widening cap, uniquely known direct callees, uniquely selected direct inferred alternatives, and direct nil guards), function-value inference/calls, nil-control-flow narrowing, closed match coverage, schema field checking, mandatory resolution, and checked known operations
- Generic call inference and explicit type applications
- Lexically scoped local callable metadata and mandatory call resolution
- Cached exported callable snapshots across static imports
- Canonical selected-overload lowering and live-binding dispatch
- Concrete-over-generic overload specificity
- `???` checked runtime placeholder
- Compile-time clutch assets with `asset(name)`
- Predeclared module bindings and cyclic initialization
- Live imported module bindings
- Imported-name shadowing and non-callable conflict warnings
- Callable import conflict warnings and overload sets
- Retained top-level declaration, tag, and documentation metadata
- Automatic local `main()`, `main(args:list)`, and `main(args:map)` entrypoint invocation
- Immutable configuration store and source precedence
- `cfg` builtin
- Builtin `chan` construction of `[sink<T>, source<T>]` end pairs and `close`, plus bounded FIFO channel operations through the `slug.channel` module and bounded thread-safe native producers
- Shared standard-input line stream and interactive helpers through core-Clutch `slug.io.stdin`
- Interrupt and terminate requests delivered on channels through core-Clutch `slug.os.signal`
- Payload-bearing and generic enum cases, `enum Result<T, E> { Ok { value: T } Error { error: E } }`, with whole-pattern constraints and closed-match coverage
- Fieldless nominal enums with required qualified cases
- Comma or newline separators between enum cases and struct schema fields
- Transparent `type Name = Annotation` aliases
- Generic `type Name<T, ...> = Annotation` aliases
- Structural record types `{name: str}` for maps and structs, with record-typed map literals and record match constraints
- Generic `struct<T, ...> {...}` schemas with inferred, erased type arguments and `struct<S<A, ...>>` annotations
- Foreign declaration syntax, metadata retention, and module-qualified host resolution
- Module declaration introspection with `describe`
- Checked source and runtime diagnostics with locations
