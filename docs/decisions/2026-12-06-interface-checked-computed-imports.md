# Computed imports are checked against an interface

## Status

Accepted on 2026-12-06; not yet implemented. Amended on 2026-12-06, before
implementation: candidate imports are deferred, and conformance is the rule
of [declared functions fit function types through their
signatures](2026-12-06-declared-functions-fit-function-types.md). Supersedes
[computed imports under strict typing](2026-12-04-computed-imports-under-strict-typing-superseded.md)
once implemented: that record is then renamed `-superseded`.

## Context

A computed import, one whose module names are not all string literals, is
typed today as a `map<str, any|nil>`, and each member is recovered with `as`
where it is used:

```slug
val std = import(prefix + "std")
val increments = std.map as fn<list<num>, list<num>, fn<num, num>>
```

A conversion to a function type checks only that the value is a function. So
every function a computed import gives is unproven, and it is held up only by
the transient machinery around function values: entry checks, result checks
at each call through a function value, signature comparison
(`CallPositionalResult`), and the parametricity analysis that decides which
generic calls check their results. That machinery is the largest part of the
runtime checking left under strict typing, and it has had a soundness hole
(functions held in generic struct fields, fixed in 0a95cb94).

Loading code chosen at run time is still worth having: picking an
implementation by configuration, and plugins. The 2026-12-04 record found
nothing using it but kept it.

Two facts make a typed form possible:

- The desktop host compiles an imported module with the checker when the
  import runs (`initialize_request`, `crates/slug-frontend/src/module.rs`).
  The static types of a computed module's exports exist at run time; they are
  dropped, and only the values reach the VM.
- Most computed names choose among modules known when the program is written.
  String literal types (`"a"|"b"`) can say so.

## Decision

### Interface imports: `import<I>(name, ...)`

A computed import names the interface it expects as a type argument:

```slug
type Plugin = {transform: fn<list<num>, list<num>>, name: str}

val plugin = import<Plugin>(pluginName)
plugin.transform([1, 2, 3])
```

- `I` is a record type, written out or by alias. Its fields are the exports
  the program uses. A field's type may name nominal types from a module that
  the program and the imported modules both import, as a shared contract
  module; nominal identity is the declaring module's, so the types match.
- The import is checked when it runs, by type and not by value: each field of
  `I` must be an export of the named modules, merged in argument order as
  `import` merges them, whose **static type** conforms to the field's type, by
  the rule that makes `val x:T = export` well typed. A declared function
  conforms through its signatures, by [declared functions fit function types
  through their signatures](2026-12-06-declared-functions-fit-function-types.md):
  `slug.std`'s generic `map`, with its defaulted `acc`, conforms to
  `fn<list<num>, list<num>, fn<num, num>>`.
- The check runs after the modules compile and before any of them is
  initialized, so a module that does not conform runs none of its code. A
  module already initialized is checked by its types alone.
- A module that does not conform is the checked runtime error
  `annotation_mismatch`, raised at the import, naming the export and the
  module: `expected fn<list<num>, list<num>>, got fn<str, str>: the export
  transform of plugins.upper`. A missing export is the same error, with `got`
  naming its absence.
- The import's value holds the interface's members only, so `val {*} =
  import<Plugin>(name)` binds exactly `I`'s fields. Its static type is `I`.
- Its members are proven. A function it gives was checked by its signature,
  so a call through it checks nothing the checker proved, as a call to a
  statically imported function does. No wrapper is made, and identity and
  equality are unchanged.

### Candidate imports: deferred

An import name whose static type is a union of string literals, as
`backend:"slug.store.sqlite"|"slug.store.memory"`, could be resolved by the
checker for each candidate when the program is compiled, with no run-time
check, on every host. It is deferred: the frontend learns a module's
dependencies from a syntactic scan before checking (`collect_imports`), which
also builds the artifact module graph, the REPL's imports, and the untyped
report. Candidate names are known only from a type, so supporting them moves
part of dependency discovery into the checker: a separate change.

Until then a name of such a type is a `str`, and the import needs an
interface.

### What else changes

- A computed import whose names are not all string literals and that gives no
  interface is the source error `untyped_import`. Its fix suggests
  `import<{...}>(...)` with the members the program reads.
- `map<str, any|nil>` is no longer the type of any import.
- An import whose names are all string literals is typed from its modules as
  before. `import<I>(...)` with literal names is allowed and checked at
  compile time, by the same rule.

### Hosts without the checker

A host that runs closed `.cslug` artifacts (`cslug/host.rs`,
`slug-static-host`) has no export types, and rejects an interface import
whose names are not all literals with a checked module error, as it rejects an
unavailable module: `this host cannot check the interface of a computed
import`.

Carrying export signatures in `.cslug`, with a subtype check the VM can run,
would lift this restriction. It is left until a closed host needs computed
imports.

## Alternatives

- **Keep `as` on members** (2026-12-04). Leaves every function from a
  computed import unproven, and with it the machinery above.
- **`import(name) as Plugin`.** Reuses `as`, but the check here is type
  against type, once, where `as` elsewhere checks a value. A type argument
  makes the difference visible where the import is written.
- **Checking wrappers.** `as fn<...>` on a member returns a function that
  checks its arguments and result on every call. Sound, but adds a wrapper
  kind of value to the VM, changes identity, and costs on every call.
- **Signatures on every function value.** `as fn<...>` compares the value's
  carried signature with the target. Generic functions make that subtyping
  with instantiation at run time: the checker inside the VM. An interface
  import makes the same check once per module, in the host, with the checker
  that exists.
- **Static imports only.** Simplest, and it loses selection by configuration
  and plugins.
- **Interface conformance by today's assignability.** The checker gave a
  declared function only its flattened function type, so no generic export,
  and no function with a defaulted parameter the interface leaves out, could
  conform. Extending assignability for declared functions, language-wide,
  was preferred to a rule of the interface check's own.

## Consequences

- Every function value a computed import gives is proven. A computed import
  stops being a source of unproven functions; what remains is an `as`
  conversion to a type holding a function type, and a type argument at a
  type parameter that a generic callee converts to with `as T`.
- That makes it possible to forbid `as` to a type that holds a function type,
  and then remove the function-value checks: `CallPositionalResult` and the
  chunk signatures, the function-value part of the parametricity analysis,
  and the checked/proven call-entry split. That is a separate decision; the
  native tier, which takes kernel types from entry checks, would need
  parameter types in chunk metadata first.
- Interface mismatches fail at the import, naming the export, instead of at
  some later call.
- The interface states what a program can reach through a computed import,
  which a reader or reviewer otherwise cannot see.
- `VmHost` gains a way to import against an interface,
  `check_import_interface`, defaulting to the rejection above; the compiled
  program refers to the interface by an index that the frontend host maps to
  the checker's type. As implemented, an interface import lowers to a call of
  a VM builtin under a name no source can write, `import<>`, given the
  exports, the index, and whether the checker checked it: no new opcode, and
  no `.cslug` format change.

## Migration

- `import(computed)` without an interface becomes the source error `untyped_import`: **Breaking** in the changelog. Nothing in the
  repository or in Orble computes an import name except the agent evaluation's
  review fixture `eval/agent/review/05-dynamic-import`, which becomes
  `import<{map: fn<list<num>, list<num>, fn<num, num>>}>(library)`; its answer
  is unchanged.
- The language specification's imports section and the agent docs describe
  the new forms; `docs/planning/typed-slug.md` links this record.
- No bytecode or `.cslug` format change: an interface import is a call of a
  builtin global, which artifacts encode by name.
