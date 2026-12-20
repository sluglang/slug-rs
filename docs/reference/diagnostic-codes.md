# Diagnostic Codes

This document is normative. It lists every stable diagnostic code. A code names
a failure class; it is the stable key for tools and agents. Diagnostic message
text is not stable and may change while its code stays the same. A code is
never reused for a different failure class.

Codes appear as the `code` member of every [diagnostic document](diagnostics.md),
from `--diagnostic-format=json` and from the interactive server. They are
unique across categories.

## Source codes

Source codes classify parse and semantic errors. Rust hosts read them as
`slug_frontend::SourceErrorCode`.

| Code | Category | Failure | Example message |
|---|---|---|---|
| `unexpected_character` | parse | A character that starts no token. | ``unexpected character `#` `` |
| `unterminated_literal` | parse | A string, byte literal, block comment, or documentation block without its closing delimiter. | `unterminated string` |
| `invalid_number` | parse | A malformed number literal, including separators, hexadecimal digits, exponents, non-finite values, and integers larger than 9223372036854775807. An out-of-range integer offers to append `.0`, making it a float: as a fix when the float holds the same value, and otherwise as a suggestion, since the float rounds it. | `invalid number separator` |
| `invalid_byte_literal` | parse | A malformed `0x"..."` byte literal. | `byte literal must contain complete hexadecimal byte pairs` |
| `expected_syntax` | parse | The next token cannot continue the construct being parsed. A `copy` written before the value it copies offers to rewrite it: `copy p { x: 1 }` becomes `p + { x: 1 }`. | `expected }` |
| `removed_syntax` | parse | A form the language no longer has, with a fix that rewrites it. `Error {type: "t", msg: "m"}` becomes `Error(type = "t", msg = "m")`. `value copy { field: new }` becomes `value + { field: new }`, parenthesized where `+` would group differently, as `(p + { x: 1 }).x` for `p copy { x: 1 }.x`. | `` `copy` is removed; `value + { field: new }` sets a struct's fields `` |
| `invalid_documentation` | parse | A malformed or misplaced documentation block or tag. | `every non-empty documentation line must begin with *` (a block over several lines) |
| `top_level_only` | parse, semantic | A declaration form used below top level. | `export declarations are only valid at top level` |
| `invalid_parameters` | parse | A parameter list with a misplaced, repeated, or defaulted variadic parameter. | `variadic parameter must be final` |
| `invalid_argument_order` | parse | A positional or spread argument after a named argument. | `positional argument cannot appear after a named argument` |
| `invalid_pattern` | parse, semantic | A pattern form that is not allowed where it appears. | `list spread pattern must be final` |
| `empty_enum` | parse | An enum without cases. | `enum must declare at least one case` |
| `nesting_limit_exceeded` | parse | Source nested deeper than the parser accepts: more than 256 bracketed levels, `${}` in strings more than 32 deep, or an expression more than 4,096 levels deep. | `source nesting limit exceeded` |
| `duplicate_name` | parse, semantic | A name declared twice where names must be unique, such as fields, parameters, enum cases, types, or match bindings. | ``duplicate struct field `x` `` |
| `duplicate_signature` | semantic | Two callables with the same name and signature in one scope. | ``duplicate callable signature for `f` `` |
| `unknown_name` | semantic | A reference to a binding that the checker can prove does not exist. | ``unknown pinned binding `x` `` |
| `unknown_type` | semantic | A type, type constructor, enum, or type module prefix that does not exist. | ``unknown type `Missing` `` |
| `unknown_member` | semantic | A struct field or enum case that the type does not declare. | ``struct has no field `z` `` |
| `missing_field` | semantic | A struct construction without a required field. | ``missing required struct field `name` `` |
| `type_mismatch` | semantic | A value whose type does not satisfy its use. A function declared to produce `nil` whose body ends with another value offers to end the body with `nil`: as a fix when the value comes only from assignments, since an assignment's value is the value assigned, and otherwise as a suggestion. | `expected num, got str` |
| `invalid_type_arguments` | semantic | Type arguments of the wrong number or kind. | `wrong number of type arguments` |
| `recursive_type_alias` | semantic | A type alias that refers to itself. | `recursive type alias: A -> B -> A` |
| `immutable_assignment` | semantic | An assignment to a `val` binding. | ``cannot assign to immutable binding `x` `` |
| `invalid_control_flow` | semantic | `return` or `recur` where it is not allowed. | `recur is only valid in tail position` |
| `invalid_match` | semantic | A match whose subject or type constraints are malformed. | `match requires a subject or pipeline input` |
| `non_exhaustive_match` | semantic | A match that does not cover every possible value. | `non-exhaustive match; missing nil` |
| `unreachable_match_case` | semantic | A match case that earlier cases already cover. | `match case is unreachable` |
| `no_matching_overload` | semantic | A call that no overload or inferred alternative accepts. | ``no matching overload for `f` `` |
| `ambiguous_overload` | semantic | A call that more than one overload accepts equally. | ``ambiguous overload for `f` `` |
| `repeated_map_key` | semantic | A map literal that repeats a constant key. | ``map literal repeats key `a` `` |
| `lost_update` | semantic | An assignment to a `var` that reads it before a call that can assign it, so the call's change is discarded. | ``this assignment to `output` discards what the call to `evaluate` at 6:28 assigns to it: ...`` |
| `fork_write` | semantic | An assignment inside a `fork` to a binding declared outside it, other than a `task var`: the fork sees a snapshot, so the write could never reach its spawner. | ``a fork cannot change `total`, a module `var`: ...`` |
| `fork_during_initialization` | semantic | A `fork` in a module's top-level code, which runs while the module initializes. | `a fork cannot start while a module initializes: ...` |
| `unsendable_value` | semantic | A `fork` whose result is a task handle or native resource, which cannot leave the task that made it. | `this fork's result is a task<num>, which is not sendable: ...` |
| `invalid_entrypoint` | semantic | A program whose `main` entrypoint cannot be identified: more than one eligible `main`, or a top-level `main` that cannot be an entrypoint and would silently not run. | ``program has more than one eligible `main` entrypoint``; `` `main` is not an entrypoint until its parameter is annotated: write `args:list` for the raw arguments or `args:map` for parsed options `` |
| `invalid_asset` | semantic | An `asset` call that does not name a file its clutch ships: not one string literal, an invalid name, or a missing, differently-cased, or escaping file. | ``no asset `htmx.js` in slug-games-crawl.clutch's assets folder`` |
| `invalid_import` | semantic | An `import` of `slug.builtin`, whose names every module already has. | `` `slug.builtin` is not a module: its names, such as `Error` and `println`, are available in every module without an import `` |
| `untyped_parameter` | semantic | A parameter neither annotated nor inferred from its uses. | ``parameter `values` has no type: annotate it with the type of value it takes, ...`` |
| `untyped_value` | semantic | An expression whose type cannot be determined, as what an untyped function returns, a field its value's type does not list, or a declaration read before its type is known; or an import of a module whose types cannot be known, as one in an import cycle whose interface does not compile. An import of a module that cannot be loaded or does not compile fails when it is loaded, with that module's own error. | ``what `parse` returns has no type: annotate its result, or convert what it gives with `as` `` |
| `untyped_import` | semantic | An `import` whose module names are not all string literals and that names no interface: what it loads is known only when it runs. Give the exports it uses as a record type, `import<{name: Type}>(...)`. | ``this import's modules are computed, so their exports have no type: name the exports it uses, as `import<{map: fn(...):R}>(name)` `` |
| `uncheckable_conversion` | semantic | An `as` conversion, or a non-builtin `foreign` result, of a type no run-time check can establish: one that holds a type parameter, which is erased, or `fn(...):R`, `task<T>`, `sink<T>`, or `source<T>`, whose check sees only the kind. Convert to a concrete type where the value is used, or to the bare `fn`, `task`, `sink`, or `source`. | ``` `as` cannot convert to `list<T>`: it holds a type parameter, which no check at run time can see, so the value would be trusted unchecked ``` |
| `unnarrowed_any` | semantic | A read, call, or operation on a value of type `any` or `any\|nil` before it is narrowed by a `match` or converted with `as`; a string concatenation's right operand, which takes every value, is not one. | `this `*` operation uses a value of type any\|nil, which must be narrowed first: ...` |
| `bare_collection_type` | semantic | Reserved: a `list`, `map`, `fn`, `struct`, `task`, or `chan` annotation without type arguments. Not reported: a bare annotation holds values of any type. | ``` `list` here (list parameter `items`) says nothing of what it holds: ...``` |
| `internal` | semantic | An implementation invariant failed. Report it as a bug. | `missing resolved match constraint` |

## Runtime codes

Runtime and module diagnostics use these codes: `invalid_bytecode`, `type`,
`name`, `arity`, `divide_by_zero`, `out_of_bounds`, `invalid_call`,
`capability_unavailable`, `native`, `native_contract`, `module`,
`module_not_found`, `not_implemented`, `match`, `thrown`, `permission`,
`fork`, or `annotation_mismatch`. `annotation_mismatch` is a value that
failed an [annotation check](../language/annotation-checks.md).
`match` is a pattern that did not match: a destructuring declaration's,
or a `match` no case of which matched, which a subject of unknown type
leaves to run time ([exhaustive
matches](../decisions/2026-12-04-exhaustive-matches.md)).
`capability_unavailable` is an operation the runtime build leaves
out: `spawn`, `nursery`, or a timer or task-await `select` case without
Slug-managed concurrency. `out_of_bounds` is an index past either end
of a list, `bytes`, or string. `fork` is something a `fork` cannot do: change
a variable declared outside it, use or pass on a value that is not sendable,
call a native function not declared thread-safe, or start or initialize a
module while one initializes. `permission` is an operation the user running slug
has not granted, such as `describe` of unexported declarations without
`--allow-unexported`. `module_not_found` is an import of a module that no root or clutch
provides; its diagnostic may carry [suggestions](diagnostics.md#suggestions).
Other module failures currently share the `module` code. When an imported
module does not compile, the `module` diagnostic's `cause` is that module's
source diagnostic, with its own code.

## Command-line startup codes

A command-line failure before a program runs, or the one failure after it,
has category `usage`, `io`, `host`, or `artifact`. Every `usage` failure has code `usage`; its message
names the subcommand. Other startup failures use these codes:

| Code | Category | Failure |
|---|---|---|
| `entry_read` | io | The entry source cannot be read. |
| `artifact_read` | io | A `.cslug` file cannot be read. |
| `artifact_write` | io | A `.cslug` file cannot be written. |
| `clutch` | host | A clutch cannot be activated. |
| `builtin` | host | Host builtins cannot be registered. |
| `exit_status` | host | `main` returned a number that is not an integer from 0 to 255. |
| `compile` | artifact | A program cannot be compiled into an artifact or report. |
| `encode` | artifact | An artifact cannot be encoded. |
| `decode` | artifact | A `.cslug` file cannot be decoded. |
| `load` | artifact | A decoded artifact cannot be loaded. |

The interactive server's `protocol` and `host` codes belong to its unstable
protocol and are not listed here.
