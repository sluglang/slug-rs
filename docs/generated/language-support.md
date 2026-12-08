# Language Support Matrix

Generated from `docs/language-support.tsv`; do not edit directly.

| Feature | Status | Evidence |
|---|---|---|
| Lexical bindings and assignment | implemented | `crates/slug/tests/cli.rs` |
| List and map destructuring declarations | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Top-level `{*}` map selection declarations | implemented | `crates/slug/tests/cli.rs` |
| Decimal integer literals with `_` separators | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Floating-point, hexadecimal, and byte literals | implemented | `crates/slug/tests/cli.rs` |
| Double-quoted strings with basic escapes, Unicode-scalar indexing, and slicing | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Raw and triple-quoted strings with basic escapes | implemented | `crates/slug/tests/cli.rs` |
| One-to-three-digit octal escapes | implemented | `crates/slug/tests/cli.rs` |
| `$identifier` and `${expression}` interpolated strings | implemented | `crates/slug/tests/cli.rs` and `tests/conformance/legacy-syntax/string-interpolation.slug` |
| Boolean and nil literals | implemented | `crates/slug/tests/cli.rs` |
| Lists and maps, including persistent map merge/removal and the `keys` builtin | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Arithmetic, string concatenation/repetition, and list/bytes concatenation (`+`, `-`, `*`, `/`, `%`) | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Equality and comparisons | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Lexicographic string ordering comparisons | implemented | `crates/slug/tests/cli.rs`, `crates/slug-vm/tests/vm.rs`, and `language/strings.md` |
| Integer bitwise, shift, and prefix `~` operators | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Directional list and bytes append/prepend (`:+`, `+:`) | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Pipeline operator (`/>`) | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Short-circuit logical-and and logical-or | implemented | `crates/slug/tests/cli.rs` |
| Functions, blocks, conditionals, and captures | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Literal, list, and byte-sequence pattern matching | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| `name @ pattern` whole-value bindings | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Pinned `^name` patterns | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Non-binding match-case alternatives | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Non-exact string-key map patterns | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Computed map-pattern keys | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Named map rest captures | implemented | `crates/slug/tests/cli.rs` |
| Anonymous list and map rest patterns | implemented | `crates/slug/tests/cli.rs` |
| Exact map patterns | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Match guards | implemented | `crates/slug/tests/cli.rs` |
| Function match bodies | implemented | `crates/slug/tests/cli.rs` |
| Exhaustive matches: list, tuple, record, and literal coverage, `non_exhaustive_match` for every subject type, and the runtime `match` error | implemented | `crates/slug-frontend/src/source/semantics/typecheck.rs` and `crates/slug/tests/cli.rs` |
| Explicit function return | implemented | `crates/slug/tests/cli.rs` |
| The `never` result type for functions that do not return | implemented | `crates/slug-frontend/src/source/semantics/typecheck/` and `crates/slug-frontend/src/source/lowering/compiler/` |
| Language-level `throw` with checked payloads | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Plain `defer` cleanup on returns and errors | implemented | `crates/slug/tests/cli.rs` |
| `defer onsuccess` cleanup | implemented | `crates/slug/tests/cli.rs` |
| `defer onerror` cleanup and recovery | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Tail-position `recur(...)` with ordinary call binding | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| List, map, and dot indexing | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| List slicing | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Untyped struct schemas, construction, defaults, and field access | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Struct copies | implemented | `crates/slug/tests/cli.rs` |
| Whole-case type constraints, schema matching, and type narrowing | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| `schema` types and nominal `struct<S>` construction inference | implemented | `crates/slug/tests/cli.rs`, `crates/slug/tests/module_loader.rs`, and `crates/slug-vm/tests/vm.rs` |
| Native function calls and `println` | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| `int`, `print`, `len`, and `keys` builtins | implemented | `crates/slug/tests/cli.rs` |
| Implicit `slug.builtin` bindings and foundational Slug values | implemented | `crates/slug/tests/cli.rs` |
| Positional call spreads and list-literal spreads | implemented | `crates/slug/tests/cli.rs` |
| Named ordinary-function arguments | implemented | `crates/slug/tests/cli.rs` |
| Final variadic parameters | implemented | `crates/slug/tests/cli.rs` |
| Discard function parameters | implemented | `crates/slug/tests/cli.rs` |
| Call-time default parameters | implemented | `crates/slug/tests/cli.rs` |
| Type annotation syntax, direct body-derived unannotated parameter inference (including finite `+`, `-`, and `*` overload alternatives with a private 16-scheme widening cap, uniquely known direct callees, uniquely selected direct inferred alternatives, and direct nil guards), function-value inference/calls, nil-control-flow narrowing, closed match coverage, schema field checking, mandatory resolution, and checked known operations | implemented | `crates/slug/tests/cli.rs`, `crates/slug/tests/module_loader.rs`, and `crates/slug/tests/interactive_server.rs` |
| Generic call inference and explicit type applications | implemented | `crates/slug/tests/cli.rs` |
| Lexically scoped local callable metadata and mandatory call resolution | implemented | `crates/slug/tests/cli.rs` and `crates/slug/tests/module_loader.rs` |
| Cached exported callable snapshots across static imports | implemented | `crates/slug/tests/module_loader.rs` |
| Canonical selected-overload lowering and live-binding dispatch | implemented | `crates/slug/tests/module_loader.rs` and `crates/slug-vm/tests/vm.rs` |
| Concrete-over-generic overload specificity | implemented | `crates/slug/tests/module_loader.rs` |
| Complete static checking | specified only | `language/language-specification.md` |
| Tags on `val`/`var` declarations and function parameters | partial | `crates/slug/tests/cli.rs` |
| Documentation blocks on top-level `val`/`var`/`foreign` declarations | partial | `crates/slug/tests/cli.rs` |
| `???` checked runtime placeholder | implemented | `crates/slug/tests/cli.rs` |
| Top-level `export` declaration metadata | partial | `crates/slug-vm/tests/vm.rs` |
| Source-level module imports and exported-value maps | partial | `crates/slug/tests/module_loader.rs` |
| Compile-time clutch assets with `asset(name)` | implemented | `crates/slug/tests/module_loader.rs` and `crates/slug/tests/cli/modules.rs` |
| Predeclared module bindings and cyclic initialization | implemented | `crates/slug/tests/module_loader.rs` |
| Live imported module bindings | implemented | `crates/slug/tests/module_loader.rs` |
| Imported-name shadowing and non-callable conflict warnings | implemented | `crates/slug/tests/cli.rs` and `crates/slug/tests/module_loader.rs` |
| Callable import conflict warnings and overload sets | implemented | `crates/slug/tests/module_loader.rs` |
| Retained top-level declaration, tag, and documentation metadata | implemented | `crates/slug/tests/module_loader.rs` |
| Automatic local `main()`, `main(args:list)`, and `main(args:map)` entrypoint invocation | implemented | `crates/slug/tests/cli.rs` |
| Immutable configuration store and source precedence | implemented | `crates/slug/tests/configuration.rs` |
| `cfg` builtin | implemented | `crates/slug/tests/configuration.rs` |
| Cooperative task handles with `spawn`, `slug.channel.await`, failure settlement, cancellation-safe waits, explicit nurseries, queued direct-task limits, and suspended task resumption; freestanding builds (ESP32-S3) run tasks and timers on the host's clock | partial | `crates/slug/tests/cli.rs` |
| Fork tasks (`fork`) and `task var`: snapshots, the write rule, sendable values, channels, natives, imports, and initialization; forks run on worker threads in `threads` builds and cooperatively otherwise; embedded multi-core pending | partial | `tests/conformance/fork/` and `crates/slug-vm/tests/vm.rs` |
| Builtin `chan` construction of `[sink<T>, source<T>]` end pairs and `close`, plus bounded FIFO channel operations through the `slug.channel` module and bounded thread-safe native producers | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Shared standard-input line stream and interactive helpers through core-Clutch `slug.io.stdin` | implemented | `crates/slug/tests/cli.rs` |
| Interrupt and terminate requests delivered on channels through core-Clutch `slug.os.signal` | implemented | `crates/slug/tests/typed_core.rs` |
| Broad `resource` source type | removed | `language/nominal-types.md` |
| Nominal `resource Name` declarations, separate exported type paths, strongly typed source signatures, and whole-case match constraints | partial | `crates/slug/tests/cli.rs`, `crates/slug/tests/module_loader.rs`, and `language/nominal-types.md` |
| Payload-bearing and generic enum cases, `enum Result<T, E> { Ok { value: T } Error { error: E } }`, with whole-pattern constraints and closed-match coverage | implemented | `crates/slug/tests/cli.rs`, `crates/slug/tests/module_loader.rs`, and `language/nominal-types.md` |
| Fieldless nominal enums with required qualified cases | implemented | `crates/slug/tests/cli.rs`, `crates/slug/tests/module_loader.rs`, and `language/nominal-types.md` |
| Comma or newline separators between enum cases and struct schema fields | implemented | `crates/slug/tests/cli.rs` and `language/slug.ebnf` |
| Transparent `type Name = Annotation` aliases | implemented | `language/nominal-types.md` |
| Generic `type Name<T, ...> = Annotation` aliases | implemented | `crates/slug/tests/cli.rs`, `crates/slug/tests/module_loader.rs`, and `language/nominal-types.md` |
| Structural record types `{name: str}` for maps and structs, with record-typed map literals and record match constraints | implemented | `crates/slug/tests/cli.rs` and `language/record-types.md` |
| Generic `struct<T, ...> {...}` schemas with inferred, erased type arguments and `struct<S<A, ...>>` annotations | implemented | `crates/slug/tests/cli.rs`, `crates/slug/tests/module_loader.rs`, and `language/structs.md` |
| Contractive, regular recursive type aliases | partial | `crates/slug/tests/cli.rs`, `crates/slug/tests/module_loader.rs`, and `language/nominal-types.md` |
| Nursery ownership and `select` receive/send/timer/task-await/default cases | partial | `crates/slug/tests/cli.rs` |
| Foreign declaration syntax, metadata retention, and module-qualified host resolution | implemented | `crates/slug/tests/cli.rs` and `crates/slug/tests/module_loader.rs` |
| Module declaration introspection with `describe` | implemented | `crates/slug/tests/cli.rs` and `crates/slug/tests/module_loader.rs` |
| Checked source and runtime diagnostics with locations | implemented | `crates/slug/tests/cli.rs` and `crates/slug-vm/tests/vm.rs` |
| Full language specification | specified only | `language/language-specification.md` |
| Standard library and remaining concurrency APIs | partial | `lib/slug/channel.slug`, `clutch/slug.core.clutch`, and `crates/slug/tests/test_runner.rs` |
