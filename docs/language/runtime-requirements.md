# Slug Runtime Requirements

## Status and purpose

This document specifies the observable runtime obligations of a conforming
Slug implementation. The Rust implementation in this repository is the
reference implementation, but it does not define the language: a developer
must be able to implement Slug from this document, the
[Language Specification](language-specification.md), the public library
sources, and the source-level conformance fixtures without reading or copying
the Rust source.

These requirements deliberately do **not** standardize private VM bytecode,
opcode numbers, instruction layout, stack layout, garbage collection, host
threading, or a foreign-function ABI. Those are implementation choices. The
private bytecode must not be serialized or treated as a cross-version
interface. The separate `.cslug` whole-program artifact contract is specified in
[`../reference/compiled-artifacts.md`](../reference/compiled-artifacts.md); it is not a promise
about an implementation's private bytecode.

The requirements cover evaluation, host services, errors and cleanup, recursion,
and structured concurrency. An implementation may use an interpreter, bytecode
VM, JIT, or another execution strategy.

The keywords **MUST**, **MUST NOT**, **SHOULD**, and **MAY** in this document
describe conformance requirements. A requirement is observable when it changes
a Slug value, error, stream, module binding, task outcome, or the completion of
a conformance fixture.

## Conformance target

A conforming implementation MUST execute Slug source files and the public
library sources. It MUST NOT require the reference implementation's private
bytecode, Rust value representations, or host threads. The source-level
conformance target is:

- `../../tests/conformance`: entry fixtures, each consisting of a `.slug`
  source file and an adjacent, versioned `<stem>.fixture.toml` sidecar.
- `../../lib/slug`: the `slug.builtin` contract and the `slug.channel` module.
- `../../clutch`: the standard library, as clutches. `slug-core.clutch`
  provides `slug.std`, `slug.string`, `slug.math`, `slug.bytes`,
  `slug.fmt.json`, `slug.fmt.toml`, `slug.test`, `slug.time`, `slug.random`,
  `slug.io.stdin`, and `slug.os.signal`; other clutches provide filesystem,
  networking, database, and cryptography modules. Each clutch's `[tests]`
  declare its Slug test files.

Every entry fixture's sidecar defines its expected `success`, `parse-error`,
`semantic-error`, or `runtime-error` outcome. It can also make standard output,
standard error, a timeout, module and library roots, and a failure diagnostic
observable. A runner MUST reject missing or invalid sidecars rather
than infer expectations from directory names or host behavior. The full schema
and validation rules are specified in
[`../reference/conformance-fixtures.md`](../reference/conformance-fixtures.md).

### Fixture environment

For each fixture, the runner MUST set the fixture's module root, by default
the fixture directory, as the project module root, and the sidecar's
`library_root`, when present, as the library root. A dot-separated import name
`a.b` resolves to `a/b.slug`. The importing directory is searched before the
module root, and the module root before the library root. The fixture
receives no clutches, configuration, or environment, and no implicit host
bindings beyond the documented builtins and optional command-line arguments.

The reference command-line shapes are:

```text
slug [--diagnostic-format=json] [--allow-unexported] program.slug [arguments...]
slug [--diagnostic-format=json] compile program.slug output.cslug
slug [--diagnostic-format=json] program.cslug [arguments...]
slug [--diagnostic-format=json] run program.slug|program.cslug [arguments...]
slug [--diagnostic-format=json] --watch program.slug [arguments...]
slug [--diagnostic-format=json] report program.slug|program.cslug
slug --server
```

Without a configured module root, the runner finds the
[project root](configuration.md#project-root) from the entry program's
directory, and imports search that project's `src/`.

When the program argument does not name a readable file in the working
directory or selected module root, the command-line runner searches its
configured library root for `<program>.slug`. This supports installed tools
such as `slug hello Ada` when `$SLUG_HOME/lib/hello.slug` is available. An
explicit `.slug` extension is retained during the fallback lookup.

`SLUG_MAX_FORKS`, a positive whole number, sets how many forks the runner
lets run at once (256 when unset); a fork started beyond it fails with a
fork error.

The desktop runner compiles functions that run often to machine code, which
runs them as the interpreter would; programs give the same output and the
same errors either way. `SLUG_NATIVE` chooses: `on` compiles a function in
the background once it is hot, `off` interprets everything, and `all`
compiles each function at its first call, for testing. It is `on` when unset,
except on Windows, where it is `off` until native code has been tested
there. `SLUG_NATIVE_THRESHOLD`, a positive whole number, sets how many calls
make a function hot.

Successful execution exits with status zero, unless `main` returns a number,
which becomes the exit status (see [Program entrypoint](language-specification.md#program-entrypoint)).
Parse, semantic, module-loading, or runtime failure exits nonzero and writes a
Slug diagnostic to standard error.
The optional runner flag `--diagnostic-format=json`, placed before the entry
program, selects the versioned JSON diagnostic representation defined in
[Error Behavior](errors.md#command-line-json-diagnostics). The optional runner
flag `--allow-unexported` grants the program the `describe.unexported`
permission, so `describe(module, unexported = true)` may return a module's
unexported declarations; only the user running slug can grant it. Runner flags
may appear in either order. Arguments after the entry program are program
arguments and cannot select a runner mode.
The final expression value is not implicitly printed by the command-line
runner. `print` and `println` write to standard output; only `println` appends
a newline. No library module yet writes to standard error; the runner
writes diagnostics there.

### Portable fixture metadata

An entry fixture's sidecar is part of the conformance suite, not part of the
language grammar. `success` requires exit status zero. Every error outcome
requires a nonzero exit status and a Slug diagnostic. Exact stream and
diagnostic fields are byte-for-byte observable, including final newlines;
absent optional fields are not compatibility promises. A future sidecar schema
MAY add an expected serialized result only after Slug defines a stable value
serialization.

### Required fixture library surface

The current source fixtures import only modules beside them. A conformance
environment MUST provide the builtins, which the runtime defines and the
host's `slug.builtin` contract declares: `import`, `int`, `len`, `keys`,
`print`, `println`, `chan`, `close`, `cfg`, `describe`, `stacktrace`, and
`Error`. A fixture that names a `library_root` may also import modules from
it, such as `slug.channel`.

The standard library is tested by each clutch's declared test files, run with
`slug test` against installed clutches, rather than by fixtures. The normative
signatures and behavior of library modules belong to their sources in
`../../clutch` and `../../lib/slug` and to their documentation comments. Another implementation may write them in another
language, but it MUST expose the same Slug-visible module names, exports,
results, errors, and stream behavior.

### Error observability

Every source-originated failure MUST identify a category, source path, line,
and column when the location is available. The portable categories are parse,
semantic, module, and runtime error. A runtime error MUST retain its Slug
payload and a Slug frame trace. Implementations MAY format diagnostics
differently unless fixture metadata marks text as exact. They MUST NOT expose a
host exception, stack trace, or panic as the Slug diagnostic.

### Finite numbers

Every Slug number MUST be finite. Implementations MUST reject `NaN`, positive
infinity, and negative infinity at source parsing, private-bytecode validation,
native result conversion, and every arithmetic result boundary with a checked
Slug error. This rule applies recursively to host-provided collections and
struct values. Hosts MUST NOT expose a non-finite value to Slug code.

## Conformance evidence

The source fixtures are the portable acceptance surface. The repository also
contains implementation tests, which may clarify a rule but are not a required
dependency for another implementation. Planning documents and decision records
are non-normative where they conflict with this document or the Language
Specification. An implementation must not trade away a requirement in this
document for an optimization.

## Required host services

The evaluator operates in a module environment and needs a small host-services
boundary. A conforming host MUST provide:

- entry-program acquisition and a module-resolution service with a stable
  diagnostic identity for each loaded source. The service MAY decline external
  imports, which then fail as checked module errors; a fixture host MUST
  provide the fixture-environment modules and resolution rules above;
- standard output and standard error streams;
- a process standard-input stream for `slug.io.stdin` when that module is
  available;
- delivery of interrupt and terminate requests for `slug.os.signal` when that
  module is available;
- filesystem access for `slug.io.fs` when that module is available;
- monotonic timer support for `after` select cases;
- a configurable default nursery limit;
- the immutable configuration service defined in [Configuration](configuration.md);
- a registry for declared foreign functions, when a program declares them.

The evaluator MUST keep these host capabilities separate from Slug bindings.
Host services cannot become names visible to a Slug program except as a
builtin its `slug.builtin` contract declares, an imported library module, or
a declared foreign function.

The host MAY obtain an entry program from source, a whole-program compiled
artifact, statically embedded data, or an in-memory embedding API. Imported
modules remain subject to the source module-resolution rules. Resolution policy
is a host service: the evaluator requests a logical module identity and MUST
NOT require filesystem paths, environment variables, package layout, or
storage access in order to execute an import. A host may use paths as private
cache keys or diagnostic labels when it has a filesystem, but that choice must
not alter the module-resolution and error behavior required above.

An import whose module fails initialization MUST report a checked module error.
Live export bindings already exposed through a cycle MUST become uninitialized
on that failure and observe the values defined by a later retry. A module that
finished initialization keeps its instance when another module in the cycle
fails.

Foreign functions are not required for the portable fixture set unless a
fixture imports a library that declares one. A declared function resolves by
its module name and local declaration name, not by an ambient host-global name.
If a required foreign function is unavailable, the implementation MUST report
a Slug module or foreign-resolution error rather than substitute host behavior
silently.

Optional embedded capabilities follow the source contracts in
[Embedded host modules](embedded-host-modules.md). A host selects them as a
whole module and retains the same checked unavailable-module behavior when it
does not select one.

## Configuration service

Before evaluating any program or imported module, a conforming runtime MUST
construct one immutable configuration store. It MUST expose that store through
the `cfg(key, default)` builtin and MUST NOT let later changes to its source
files, environment, or command line mutate values visible to a running Slug
program.

The reference configuration sources, from lowest to highest precedence, are:

1. `$SLUG_HOME/lib/slug.toml`, when `SLUG_HOME` is set;
2. `slug.toml` in the selected module root, which replaces colliding library
   keys. Unless the host selects a module root, the command-line runner reads
   `slug.toml` from the project root, the nearest directory from the entry
   program's own upward that holds a `project.toml`, and uses that project's
   `src/` as the module root; outside a project, the program's directory is
   the module root and holds the `slug.toml`
   ([project root](configuration.md#project-root));
3. environment variables beginning with `SLUG__`;
4. command-line options after the entry program name.

TOML tables flatten into dot-separated keys. For example,
`[slug.web.server] port = 3000` defines `slug.web.server.port`. Strip
`SLUG__` from an environment-variable name and replace every `__` with `.`:
`SLUG__slug__web__server__port=3001` defines the same key. Missing or malformed
configuration files currently contribute no values; a conforming implementation
MUST NOT expose host parser failures to Slug code merely because an optional
configuration file is absent or malformed.

The command-line option grammar is `--key=value`, `--key value`, `-k value`, or
a valueless boolean flag. Repeated options form a list. A command-line key
without a dot is prefixed with the entry module name, so `slug server.slug
--port 3002` defines `server.port`; dotted keys are absolute. A program's
`main` entrypoint may receive the original post-program arguments as a list or
their parsed option and positional forms as a map.

`cfg` requires exactly two arguments. Its first argument MUST be a string. A
dotted key is looked up as written. A non-dotted key is prefixed with the
current module's fully-qualified name, making `cfg("port", 8080)` in an
imported module independent of its importer's configuration. If no key exists,
`cfg` returns the supplied fallback. TOML values preserve their scalar or list
shape. Environment and command-line values begin as strings and are converted
to a number or boolean when the fallback has that type; with a list fallback a
single string becomes a one-element list. If conversion is unavailable, the
string remains a string.

### Host configuration profiles

These requirements describe the immutable store visible to Slug code, not a
required process-discovery mechanism. The desktop command-line host implements
the reference precedence above. A fixture host MUST construct its store only
from fixture metadata and declared fixture roots; it MUST NOT inherit ambient
project files, library files, environment variables, or command-line options.
A restricted or in-memory host MAY instead provide an empty store or values
selected explicitly by its embedding. It MUST NOT inspect filesystem,
environment, command-line, Clutch, or network state merely to satisfy `cfg`.

Every profile supplies one fixed store to the entry program and all imported
modules. Changing the host's inputs after evaluation begins cannot change that
store.

## Implementation checklist

An independent implementation can reach useful conformance in the following
order without adopting any reference-internal representation:

1. Parse and evaluate literals, lexical bindings, functions, calls, control
   flow, lists, maps, structs, and patterns from the Language Specification.
2. Implement source-order evaluation, language diagnostics, scope cleanup, and
   `recur` before adding task execution.
3. Load source modules, including exports, live imports, and cyclic
   initialization.
4. Run the versioned fixtures in `../../tests/conformance`, treating every
   host crash as a conformance failure.
5. Load clutches and run their declared tests, beginning with
   `slug-core.clutch` and its `slug.test` assertion library.
6. Implement channels, task handles, nurseries, spawn capture, `fork`,
   `task var`, await, timers, and `select`, then run the remaining fixtures.
7. Verify standard output, standard error, exit status, and diagnostic source
   location in addition to assertion results.

A passing fixture suite is necessary but not sufficient: the implementation
MUST also meet every observable rule in this document when a fixture does not
yet cover it.

## Program and function evaluation

For a program module, the runtime MUST perform these phases in order:

1. load and parse the source;
2. perform required semantic validation;
3. create the module environment and predeclare statically knowable top-level
   bindings for cyclic imports;
4. evaluate top-level statements in source order;
5. if top-level evaluation succeeds, invoke the program module's eligible
   local, top-level `main` function, when it defines one.

An eligible `main` has exactly one of these signatures: `fn()`, `fn(args:list)`,
or `fn(args:map)`. The parameter name is not significant. A one-parameter
entrypoint parameter MUST be required, non-variadic, and annotated exactly
`list` or `map`; a defaulted, variadic, unannotated, or differently annotated
parameter is not eligible. Imported `main` bindings are not entrypoints.

The runtime MUST reject a program with more than one eligible local `main` as a
semantic error. A module without an eligible local `main` finishes after
top-level evaluation. The selected function receives, respectively, no values,
the original post-program argument list, or the parsed argument map. The map
MUST contain `"options"` and `"positional"` entries, and its option keys MUST
use the configuration keys resulting from command-line parsing. Evaluation
completes with either a Slug value or a language runtime error, and a top-level
failure MUST prevent entrypoint invocation.

Both whole-program evaluation and direct function evaluation establish an
implicit root task owner. The runtime must settle that owner before returning a
result to its caller:

- spawned descendants are joined before root settlement;
- an unawaited descendant failure is propagated from root settlement;
- an awaited task retains its completed result for repeated awaits;
- ordinary function calls do not themselves create or settle a nursery.

Closures retain their required lexical bindings. A runtime may optimize their
storage, but must preserve the sharing and capture rules in the task section.

## Evaluation and observable values

The runtime MUST preserve source evaluation order wherever it is observable.
In particular, map-literal entries evaluate in source order rather than host
map iteration order. Call arguments, list elements, map entries, struct fields,
pipeline operands, match type constraints, and match guards evaluate left to
right before their containing operation proceeds. A match type constraint is
tested before its guard; a failed constraint is a failed case rather than a
runtime type error. Recursive list and map constraints inspect every element
or entry.

Map merge and key removal produce new map values; they do not
modify either operand. Maps are unordered: a runtime may choose any internal
entry layout, and map-key enumeration has unspecified order. This does not
relax source evaluation order for map-literal entries or merge operands. Map equality compares key/value membership rather than an
entry sequence.

String indexing and slicing operate on Unicode scalar values, never UTF-8 byte
offsets. A string index yields a one-character string, and a string slice yields
a string without splitting an encoded scalar value.

An ordering comparison in a match guard with incompatible operand types is a
false guard, not a runtime error, so evaluation proceeds to the next case.

Each struct-schema evaluation creates a distinct schema identity. Field default
expressions evaluate once, in declaration order, during that schema evaluation.
Construction evaluates supplied fields in source order, then validates and
fills the schema-ordered value. A struct value's equality requires the same
schema identity and equal field values; schema equality itself is identity.

Only `false` and `nil` are falsey. Every other value is truthy. The runtime
MUST preserve the language-level distinctions
between initialization and reassignment so immutable bindings, unknown names,
and uninitialized values report the correct language error.

Runtime representations of functions and other program metadata must
be immutable after preparation when they can be shared by closures or tasks.
Applying tags or binding a closure must not mutate shared constants or global
singleton values.

The implementation MUST preserve value identity where it is observable:

- repeated references to the same channel refer to one communication endpoint;
- a task handle identifies one completion and retains its result;
- a closure observes its captured binding cells according to the capture rules;
- imported live bindings resolve against their defining module.

The Language Specification and `slug.test.assertEqual` define language-level
equality used by source fixtures. An implementation MUST NOT replace this with
host-language pointer or reference equality for lists or maps. Struct
implementations may use host identity to represent schema identity, but must
also compare the instance field values required by the language rule.

## Language errors and diagnostic context

An explicit `throw` and a VM-generated language fault use one catchable error
completion path. A language runtime error must retain:

- the thrown payload or fault payload;
- a source position and source path when available;
- an immutable snapshot of Slug call frames.

The following are language faults, rather than host panics: undefined names,
invalid calls, invalid assignments, missing required arguments, invalid
collection access, and supported-operation type errors.

Internal verifier failures and impossible VM states are implementation faults,
not catchable language errors. A conforming VM must report them predictably and
must not expose a host panic as ordinary Slug program behavior. Deferred helper
frames must not appear in a user-facing Slug stack trace.

## Scope cleanup and errors

Each lexical scope owns its deferred actions. Normal scope exit runs applicable
actions in last-in, first-out order:

- `defer` runs for either completion outcome;
- `defer onsuccess` runs only after successful completion;
- `defer onerror(name)` runs only while an error is unwinding and receives that
  error binding.

An `onerror` deferred action may recover by returning normally. If a deferred
action throws while another error is active, the new error replaces the active
one and records the prior error as its cause. An error produced by `await`
follows ordinary error unwinding and cannot bypass cleanup.

Recovery completes the handler's enclosing function with the handler's result;
its caller then continues normally. Deferred actions still pending in that
function run as successful cleanup, while the caller's scopes remain active.

## `recur`

`recur` is Slug's only stack-safe looping mechanism. The language has no
`while`, `for`, or `loop` construct, and no `break` or `continue` statement;
programs express repetition through recursive functions. A `recur(...)` in a
valid tail position restarts the current function rather than making a new
recursive call.

`recur` reuses the current function execution rather than growing either the
VM call stack or host call stack. It evaluates all next arguments before
rebinding function parameters.

The function-root scope persists between `recur` iterations. Deferred actions
registered in that scope persist and run exactly once, in LIFO order, on the
function's final return or error. A nested lexical scope abandoned by `recur`
exits normally, including its deferred actions, before the next iteration
begins.

Function-root nursery state and any associated limiter identity also persist
across a `recur` iteration.

## Tasks and nurseries

### Optional runtime capability

An implementation MAY omit Slug-managed concurrency while retaining the same
source grammar, type checking, bytecode shape, channels, and native ingress.
In that configuration, an executed `spawn`, `nursery`, timer `select` case, or
task-await `select` case MUST return a checked `capability_unavailable`
runtime error naming the unavailable capability. Unreached operations remain valid. Channel readiness
operations remain available to the host-driven runtime.

### Host shutdown

`Vm::shutdown` is terminal. It cancels and releases any active host-driven
execution, including its channel waits and scheduler-owned tasks. Every later
host progress call returns a checked `VM has shut down` runtime error; it does
not report an ordinary stall or resume prior Slug execution.

### Ownership and lifetime

Every evaluation begins in an implicit root nursery. `spawn` creates a task and
registers it with the current dynamic nursery. A nursery is an ownership and
lifetime boundary, not a lexical binding environment and not an ordinary
function-call boundary.

Exiting a nursery waits for its remaining children. Awaiting a task consumes it
from nursery failure propagation, while preserving its cached result for later
awaits. A child failure that remains unobserved is propagated when its owning
nursery settles.

An explicit nursery uses logical fail-fast behavior. Its first observed
unhandled child failure is retained, sibling tasks are cancelled with the
reason `sibling cancelled due to fail-fast`, and the nursery then settles. Root
settlement is intentionally not fail-fast: it joins descendants and propagates
the first temporal unobserved failure without physically interrupting host
execution.

Cancellation is logical. The runtime reports cancellation through task
settlement, but is not required to forcibly terminate a host thread.

### Limits

`nursery limit N` limits tasks spawned directly by the task that opened that
nursery. Descendant tasks remain owned by the nursery for lifetime and failure
propagation but do not consume the opener's limiter. A permit is released only
after the admitted task terminates.

The limit bounds admitted child tasks, not host threads or scheduler workers.
An admitted task remains admitted while it runs Slug code, waits to be scheduled,
or blocks inside a synchronous native call. Host worker availability determines
physical progress but does not change nursery ownership, admission, or permit
release. Implementations must state their worker and progress policy separately
instead of interpreting `limit N` as a promise of `N` operating-system threads.

### Spawn capture

A spawned task shares the binding cells it captures, as an ordinary closure
does:

- an assignment by the spawner after `spawn` is visible to the task, and an
  assignment by the task is visible to the spawner, at the other's next turn;
- this holds whether the `spawn` is in the function that declares the binding,
  in a nested block such as an `if` or a `nursery` body, or in a nested
  function;
- root and loaded-module globals remain live and shared;
- a `task var` is per task, and a `fork` snapshots everything it captures.

A dedicated fixture in `../../tests/conformance` must cover this contract;
until it does, focused VM and CLI tests remain the implementation evidence.

## `await` and `select`

`slug.channel.await` waits for task settlement and returns its cached result or
propagates its error through normal cleanup. `slug.channel.send` and
`slug.channel.recv` are likewise source-library wrappers over `select` send and
receive cases. Awaiting a task marks its failure as observed by its owning
nursery.

`select` evaluates a set of receive, send, timer, task-await, and default
cases. A selected task-await failure follows the same ordinary error path as
`slug.channel.await`. The exact fairness and tie-breaking policy for multiple
ready cases is intentionally not specified yet. Implementations must preserve the
observable behavior covered by the `select` VM conformance fixtures and must
not leak host-level select panics into Slug programs.

Immediate readiness inspection MUST NOT wait for an unsettled task or otherwise
allow an initially unready case to become ready before the remaining cases are
inspected. Registering a task-await case does not observe its failure; only
selecting that case does.

## Channels

`channel(capacity)` creates a channel with a non-negative integer capacity.
Channels preserve message and waiter order with FIFO queues. A send transfers
directly to the oldest waiting receiver when one exists; otherwise it buffers
until capacity is exhausted, then parks its task. A receive takes the oldest
buffered message, pairs with the oldest waiting sender, or parks its task.
Receiving from a closed, drained channel returns `nil`. Closing is idempotent,
wakes parked receivers with `nil`, and resumes parked senders with the ordinary
closed-send runtime error.

Parking a task MUST retain its execution state, including frames, operand
stack, lexical bindings, and pending deferred actions. Resumption MUST deliver
the pending call result or error through that retained state; it MUST NOT rerun
the task from its entrypoint or bypass cleanup. Root evaluations participate in
the same scheduler and may park until an owned task wakes them. If an owner
cannot settle a parked task because no runnable task or timer can make
progress, it reports a checked blocked-task runtime error. Explicit nursery
bodies participate in the same scheduler and may park. A live native producer
is a possible source of progress; its notification competes with ready tasks
and the nearest timer deadline rather than an implementation polling timeout.

Cancelling a parked task MUST remove its channel-send, channel-receive,
task-await, and timer registrations before it settles. A later operation MUST
NOT observe or communicate with a cancelled waiter.

## Interactive session execution

An interactive host evaluates each complete top-level form as an ordered
interactive cell. A completed cell commits its bindings before the host starts
the following form. If a form suspends on a channel, task, timer, or `select`,
the host retains it as a session-owned background cell and MAY accept a later
binding-free cell from that same session. The later cell observes bindings
committed by earlier completed cells and can resume the background cell through
ordinary shared values such as channels.

This protocol behavior is independent of the runtime's execution carrier; an
implementation MAY use scheduler tasks or host-driven resumable executions.

While any background cell remains suspended, an interactive host MUST reject a
new cell that declares bindings. This prevents a later compiler snapshot from
overtaking the suspended cell's eventual binding commit. Once all background
cells settle, ordinary binding declarations are accepted again. Closing the
session cancels every retained background cell.

An interactive `submit` response MUST report the submitted cell's outcome
independently from retained session work. A completed cell returns
`{ "status": "completed", "value": ..., "session_state": "idle" | "stalled" }`.
A submitted cell that itself suspends returns
`{ "status": "stalled", "session_state": "stalled" }`. Incomplete source returns
`{ "status": "incomplete" }`. `session.poll` reports only
`{ "session_state": "idle" | "stalled" }`; it does not represent a submitted
cell. Runtime and source failures remain structured protocol errors.

## Required implementation isolation

The VM may use threads, frames, environments, stacks, or slots
internally. Those choices are conforming only when they preserve the contracts
above. The VM must not import a concrete host runtime merely to acquire runtime
services. Keep the dependency direction from runtime orchestration into VM
execution, with host services injected at the boundary. In particular, module
resolution and entry-program loading belong to the host boundary; VM execution
must not depend on filesystem or package-layout assumptions.

## Topics pending requirements

Future editions will define:

- a complete module initialization and cyclic-import contract;
- foreign-function calling, value adaptation, and resource ownership;
- scheduler fairness and precise `select` tie-breaking;
- VM validation requirements for malformed internal bytecode;
- memory management, resource limits, and host cancellation policy.
