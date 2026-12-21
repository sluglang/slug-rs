# VM Optimization Plan

This document tracks planned improvements to the private Rust VM and bytecode.
It is an implementation roadmap, not a source-language specification or a
portable `.cslug` contract. The governing architecture choice is recorded in
[Adopt a measured private-bytecode optimization direction](../decisions/2026-08-22-vm-bytecode-optimization-direction.md).

## Goals and invariants

Optimization must preserve these boundaries:

- invalid source produces `SourceError` and invalid bytecode or runtime faults
  produce `RuntimeError`, never a host panic;
- source locations and language call frames remain available on failures;
- mutable bindings captured by sibling or nested closures share identity;
- private bytecode remains independent of the versioned `.cslug` format; and
- any metric on an execution path is opt-in behind a Cargo feature disabled by
  default, and compiles to a no-op in ordinary builds; and
- each change is measured independently so its effect is not attributed to a
  simultaneous operand-model rewrite.

## Implementation sequence

Work through the stages in order. A stage may change private bytecode and its
direct VM tests, but it must not change source-language semantics or the
portable `.cslug` contract. Land one independently measurable change at a
time; do not combine representation changes with a register-VM experiment.

| Stage | Outcome | Entry evidence | Completion gate |
|---|---|---|---|
| 0 | Repeatable measurements | Representative programs and counters | Baseline report checked into the change description or an adjacent note |
| 1 | Borrowed dispatch | Stage 0 clone and time baseline | No unconditional instruction clone; diagnostics unchanged |
| 2 | Verified private bytecode | Existing malformed-bytecode coverage | Structural defects rejected before execution, with runtime checks retained |
| 3 | Compact metadata | Stage 1 measurements | Indexed metadata and unchanged source locations |
| 4 | Direct ordinary locals | Capture and `recur` regression matrix | Uncaptured locals avoid binding cells without changing capture identity |
| 5 | Provisional scheduler scaling decision | Timer/select workload measurements | Initial bounded evidence, followed by the scaling audit below |
| 6 | Future compact encoding direction | Program-layout and dispatch measurements | Field-width direction recorded; installation remains future work |
| 7 | Stack/register decision | Results from stages 0--6 | Separate decision record, if a register prototype wins |

Every implementation stage runs `make test-vm` during iteration and `make
check` before handoff. Benchmark numbers inform engineering decisions but do
not become timing-sensitive test assertions.

## Stage 0: establish measurements

- [x] Add representative benchmarks for arithmetic and branches, calls,
  closures, `recur`, matching, deferred cleanup, and list/map operations.
- [x] Record executed instruction count, elapsed time, whole-instruction
  cloning, and frame/local allocation. Add `Value` clone or reference-count
  traffic only when an optimization needs that more specific evidence.
- [x] Put every execution-path counter behind a default-disabled `metrics`
  feature before treating benchmark results as ordinary VM performance.
- [x] Keep correctness tests separate from performance thresholds; benchmarks
  inform architecture and do not make timing a flaky test requirement.

The benchmark harness is invoked with `make bench-vm`, which enables the
default-disabled `metrics` feature. It compiles each representative source
workload once, then reports elapsed time plus the per-run VM counters
accumulated across the benchmark: executed instructions, whole-instruction
clones, frame creation, and frame-local binding-cell allocation. Keep
additional measurements, such as `Value` clone or reference-count traffic,
scoped to the representation change that needs them; do not instrument every
dynamic-value clone until a baseline identifies it as a candidate cost.
Program-layout measurements are computed only when explicitly requested and do
not require this feature; runtime counters must not add work to normal
dispatch.

`make measure-vm-memory` builds the release CLI and runs each checked-in source
fixture in its own process, reporting peak resident memory in bytes. It uses
`/usr/bin/time -l` on macOS and GNU `time` on Linux. The fixture set establishes
a minimal source-execution baseline plus retained-closure workloads at 128 and
1,024 items. Peak RSS includes process startup, the allocator, and mapped
runtime code, so it is directional host evidence rather than a portable CI
threshold.

### Initial baseline

The initial `make bench-vm` run establishes the following representation
counters per source-program invocation. These counts are stable regression
evidence; elapsed time remains machine-dependent and is intentionally not
recorded here.

| Workload | Instructions | Instruction clones | Frames | Local binding cells |
|---|---:|---:|---:|---:|
| arithmetic and branches | 2,825 | 2,825 | 2 | 2 |
| calls and closures | 32 | 32 | 3 | 2 |
| pattern matching | 28 | 28 | 2 | 3 |
| deferred cleanup | 26 | 26 | 3 | 1 |
| lists and maps | 35 | 35 | 1 | 0 |

The one-to-one instruction-clone ratio is the immediate justification for
Stage 1. Re-run the harness after that stage and compare counters and elapsed
time using the same workload set.

After the first Stage 1 slice, all five workloads report zero whole-instruction
clones. The arithmetic-and-branches workload completed 1,000 runs in about
286 ms on the baseline machine, compared with about 301 ms before the change.
This is directional evidence only; do not treat it as a portable timing
threshold. At this point, source spans were still cloned at the dispatch
boundary, so Stage 1 remained active until the diagnostic path could borrow or
otherwise defer spans.

The next Stage 1 slice borrows source spans for the common stack, arithmetic,
comparison, and control-flow operations. It records a separate source-span
clone counter for instructions that still require the owned-span path. The
arithmetic-and-branches workload now completes 1,000 runs in about 142 ms and
clones 611 source spans per run, down from 2,825 before borrowed-span dispatch.
Calls, `recur`, cleanup, and scheduler operations still use owned-span helper
APIs and are the remaining Stage 1 target.

List construction, map construction, and indexed access now share the borrowed
span path. The list-and-maps workload drops from 15 to 9 source-span clones per
invocation, while pattern matching drops from 9 to 8. These counts identify
`recur` and call binding as the next material sources of owned spans.

`recur` now borrows its span through argument extraction, expansion, and
parameter binding. The arithmetic-and-branches workload drops from 611 to 411
source-span clones per invocation and completes 1,000 runs in about 120 ms.
The remaining arithmetic clones are ordinary call, return, and declaration
operations rather than recurrence iterations.

Borrowed scope entry/exit and return handling reduce the arithmetic workload
from 411 to 5 source-span clones per invocation. The fast path preserves
cleanup-driven settlement when a scope exits or a function returns; it does
not assume those operations merely continue dispatch. The remaining clones are
function/declaration setup and ordinary calls, which require a separate
call-boundary refactor.

Global declarations, global lookup, closure construction, and ordinary calls
now use the borrowed-span path. An ordinary closure call clones its span only
to retain the call site in a durable call frame. The arithmetic workload now
has two source-span clones per invocation and completes 1,000 runs in about
100 ms across repeated warm runs. Spread, pipeline, import, cleanup, and
scheduler operations remain on owned-span paths.

Spread calls, selected overload calls, and pipeline calls now also retain a
borrowed span through argument expansion and overload binding. They clone only
when a selected closure or cross-module closure creates a durable call frame;
native call failures construct an owned diagnostic only on the error path.
Imports, cleanup, and scheduler operations remain for the Stage 1 ownership
audit.

Imports, list spreads, and deferred-action registration now borrow their spans
as well. The deferred-cleanup benchmark drops from three to two source-span
clones per invocation; the remaining clones are call-frame diagnostics and
other owned scheduler paths.

`select` now borrows its span while validating cases, resolving ready/default
cases, and constructing its registrations. It clones the span only after no
case can settle immediately, when the wait set is stored as a durable
`Suspension::Select`; resumed and closed-send errors therefore retain the
original source location.

Task spawning and explicit nursery setup now likewise borrow their spans while
validating operands and limits. They clone only when creating the task body
frame, which may outlive the instruction and must retain its call-site
diagnostics.

Struct construction, slicing, and match execution now borrow spans through
their normal path. A thrown value becomes a durable `RuntimeError`, so `throw`
clones its span only while constructing that error.

Interpolation, captures, global and module-metadata updates, overload setup,
and `select` handler application now complete the borrowed dispatch path. The
final benchmark ownership counts per invocation are: arithmetic and branches
1, calls and closures 2, pattern matching 1, deferred cleanup 1, and lists
and maps 0. The remaining clones are intentional durable owners: closure or
task call frames, suspended selects, and constructed runtime errors.

### Historical Stage 1 execution plan

Stage 1 was completed through the following narrow slices. The sequence is
retained as implementation history; it is not the current work queue.

1. **Variable-shape calls.** Thread borrowed spans through spread calls,
   pipeline calls, and imports, including argument expansion and native-call
   errors. Clone a span only when a closure frame must retain its call site or
   an error/suspended operation must own it. Cover positional, named, default,
   variadic, spread, selected-overload, and pipeline call paths.
2. **Cleanup and scheduling.** Borrow spans for `defer`, cleanup execution,
   task creation, and immediately-ready `select` cases. When a `select` or
   timed wait actually suspends, clone the span into its durable suspension
   state; that ownership boundary is intentional and should remain visible in
   the metrics. Preserve cancellation and winner-removes-losers behavior.
3. **Residual dispatch audit.** Classify every opcode still using the
   owned-span fallback. Move ordinary successful execution to the borrowed
   path, or document the durable owner that requires a clone. Add a
   per-opcode or per-category measurement only if the aggregate counter no
   longer identifies the remaining work clearly.
4. **Stage 1 closeout.** Capture the final benchmark counters beside the
   initial baseline and record the permitted clone boundaries: runtime-error
   construction, call-frame diagnostics, and suspended runtime state. Run
   `make check` before declaring the stage complete.

The slices used unchanged source locations and language frames for failed
calls, unchanged overload selection and argument binding, and reduced
source-span clones as their acceptance criteria. Bytecode verification and
metadata pooling began only after this borrowed-dispatch audit completed.

## Stage 1: borrow during dispatch

- [x] Make instruction fetch return a borrowed instruction and borrowed opcode.
- [x] Remove the unconditional `Instruction::clone` from the dispatch loop.
- [x] Clone names, descriptors, and source locations only on paths that need
  owned data, especially error construction and global definition.
- [x] Preserve all invalid-bytecode checks and existing runtime diagnostics.

Completion requires the VM and CLI suites plus a benchmark comparison showing
the change in instruction cloning and execution time.

## Next-stage decision gates

Once Stage 1 closes, begin Stage 2 with structural checks that are independent
of execution: chunk and constant references, jump targets, declared
arity/local consistency, local slots, and statically known metadata indices.
Add stack-height analysis only after those simple checks have focused tests;
keep runtime checks because private bytecode can still be constructed manually.

After the verifier is established, Stage 3 may introduce indexed source and
operand metadata. Stage 4's direct-local representation must follow its
capture/recur regression matrix, not benchmark pressure alone. Stage 5 is a
measurement decision, not a presumed queue replacement. Stages 6 and 7 remain
deferred until their stated size and dispatch evidence exists.

## Stage 2: verify private bytecode before execution

- [x] Add a verifier invoked at the public VM entry boundary before a frame is
  created.
- [x] Validate chunk and constant references, jump targets, local-slot bounds,
  declared arity/local consistency, and metadata-pool indices that can be
  checked without executing values.
- [x] Track conservative operand-stack state through control flow, including
  `TryMatch` success/failure temporaries, and reject statically provable
  underflow without rejecting valid variable-shape joins.
- [x] Keep the dispatch-time checks for all dynamic and verifier-independent
  failures: manually constructed private bytecode remains untrusted.
- [x] Add table-driven malformed-program tests plus generated malformed-program
  coverage
  asserting that arbitrary private bytecode returns `RuntimeError` rather than
  panicking.

Completion requires malformed bytecode to fail deterministically before
observable partial execution whenever the defect is statically knowable, and
all existing source-located runtime diagnostics to remain intact.

### Initial verifier slice

The verifier now runs before the root frame is allocated. It rejects invalid
local slots, jump targets, function-chunk references from constants and closure
creation, selected-call identities, and module-tag metadata references. The VM
retains dispatch-time checks for dynamic values, stack shape, captured slots,
and all operations a manually constructed program can still invalidate at run
time. Focused malformed-bytecode tests prove that the initial structural cases
return `RuntimeErrorKind::InvalidBytecode` before execution begins.

The structural pass also validates `Constant` pool reads and rejects empty
`select` instructions before stack values are consumed. The conservative
control-flow analysis is now enabled for every chunk. It tracks abstract stack
values through jumps, conditionals, calls, recurrence, cleanup, and scheduler
operations, retaining explicit markers for `TryMatch` bindings and result
flags. This models both match paths with their common temporary shape while
joining variable-height paths conservatively, so only underflows possible on a
reachable path are rejected.

Called chunks begin with their retained callee and arguments beneath their
frame-local operand values, while the public entry chunk begins empty. The
verifier seeds those states accordingly; this preserves valid guard fallthrough
and allows the same analysis to cover source-compiled match functions and
manually constructed bytecode.

Match metadata now receives its own structural pass: pinned operands, computed
map keys, nested constrained patterns, and schema-constrained match types must
all reference an operand supplied by the enclosing `TryMatch`. This preserves
the existing missing-operand diagnostic while moving its detection before
execution. The verifier also derives each pattern's binding count—including
alternative consistency and list/map rest bindings—and rejects a mismatched
`TryMatch` declaration before it can perturb the operand stack.

## Stage 3: compact source and opcode metadata

- [x] Intern source paths once per program or source table and identify them
  with `SourceId`.
- [x] Store compact `SpanId` references with bytecode and resolve them to the
  public `SourceSpan` form only when producing a diagnostic.
- [x] Move variable-size opcode data—global names, patterns, capture lists,
  schema fields, and struct field lists—into indexed chunk or program metadata
  pools.
- [x] Evaluate a compressed per-chunk source map after the simple indexed form
  is measured.
- [x] Keep Rust-owned metadata and layout out of the `.cslug` contract.

Completion requires unchanged source-located error behavior, malformed-index
tests for each metadata pool, and before/after instruction-size measurements.
All of these IDs, pools, and Rust layouts remain private implementation detail:
`.cslug` has no encoder or loader yet, and its future versioned representation
must translate into `Program`, `Chunk`, and `Op` rather than serialize them.

### Span-table slice

Programs now own interned source paths and span records. Instructions carry an
optional `SpanId`; `Chunk::emit_at` deduplicates local source spans before
`Program::add_chunk` remaps them into the program table. The VM resolves table
entries for borrowed dispatch and retains an owned public `SourceSpan` only for
errors, frames, throws, and suspension state that outlive the current lookup.
Malformed span indices are rejected before execution, and focused coverage
proves both deduplication and unchanged diagnostic locations.

### Opcode-metadata pool slice

`Program::add_chunk` now lowers build-time global names, captures, schema and
struct fields, and match patterns into checked program-owned pools. Installed
instructions contain typed pool IDs rather than variable-size operands, while
source compilation and focused bytecode construction retain the existing
ergonomic forms. Missing indices fail verification before dispatch; the next
Stage 3 work is to measure the resulting instruction layout and decide whether
the remaining opcode metadata warrants the same treatment. The VM dispatches
against borrowed pool entries directly; it does not reconstruct a legacy
variable-size opcode on the execution path. Closure creation retains a copied
capture recipe only because that recipe outlives the pool lookup.

### Direct pooled-dispatch measurement

The benchmark compared the resolver-based pooled-dispatch baseline with direct
borrowed-pool dispatch. Instruction layout is intentionally unchanged by this
execution-path-only change; instruction bytes remain as follows before and
after the change:

| Workload | Before/after instruction bytes |
|---|---:|
| arithmetic and branches | 2,432 / 2,432 |
| calls and closures | 2,432 / 2,432 |
| pattern matching | 2,816 / 2,816 |
| deferred cleanup | 1,856 / 1,856 |
| lists and maps | 2,624 / 2,624 |

On this local run, direct dispatch was directionally faster in every workload
(about 0–12%, with no claim of portability). The important result is that the
installed compact representation now remains compact through dispatch rather
than being re-expanded per execution.

### Compressed source-map evaluation

The benchmark harness now reports current instruction bytes, inline span-field
bytes, and the estimated bytes for a per-chunk run map. On the representative
programs, the compressed estimate is smaller, but the total instruction-layout
saving is modest:

| Workload | Inline span bytes | Compressed estimate | Saving |
|---|---:|---:|---:|
| arithmetic and branches | 304 | 200 | 34% |
| calls and closures | 304 | 128 | 58% |
| pattern matching | 352 | 144 | 59% |
| deferred cleanup | 232 | 112 | 52% |
| lists and maps | 328 | 168 | 49% |

Because this corresponds to only about 4–8% of whole instruction storage and
would add a source-map lookup on every fetch, the current direct `SpanId`
representation remains in place. Reconsider it with Stage 6's executable
layout decision; see [Defer a compressed per-chunk source map](../decisions/2026-08-30-defer-compressed-source-map.md).

## Stage 4: direct ordinary locals and promoted captures

- [x] Represent an ordinary frame local as a direct `Value`.
- [x] Promote a local to a shared binding cell when a closure captures it.
- [x] Make local reads and writes transparently handle direct and promoted
  storage.
- [x] Emit captures only for outer bindings referenced by a function body,
  using lazy capture creation or explicit free-variable analysis.
- [x] Preserve capture identity when `recur` replaces the active function's
  parameter and local values.

Focused coverage must include uncaptured mutable locals, capture before and
after assignment, sibling closures, captures through intermediate functions,
captured parameters, escaping captures across `recur`, and deferred closures.

Frames now store ordinary locals directly and promote a slot to a shared cell
only when `MakeClosure` captures that slot. Reads and writes handle both slot
forms transparently. The source compiler records captures lazily, including
the required intermediate capture when an inner function reaches past its
parent; unused visible bindings no longer become closure captures. Replacing a
frame's locals during `recur` leaves cells already held by escaping closures
intact, so a closure keeps its iteration's binding identity.

With `metrics` enabled, the current benchmark reports zero local binding-cell
allocations for arithmetic, pattern matching, cleanup, and list/map workloads.
The calls-and-closures workload reports one cell per invocation, corresponding
to its escaping capture. See [Use direct locals and promote escaping captures](../decisions/2026-08-30-direct-locals-promoted-captures.md).

## Stage 5: measure scheduler scaling before replacing queues

- [x] Extend the benchmark corpus with many timers, many `select` cases, and
  cancellation of suspended waits.
- [x] Record timer registration, next-deadline lookup, wakeup, and loser-removal
  costs separately from ordinary VM dispatch.
- [x] Retain FIFO ready queues and replace the timer vector only after the
  measurements identify its scans as material costs.
- [x] Do not replace the queues without evidence; if a replacement becomes justified, use a cancellation-safe timed-wait index
  (for example, a heap plus registration IDs), and preserve FIFO channel
  arbitration and winner-removes-losers semantics.

Completion requires either benchmark evidence that the current implementation
is adequate for the supported workload or focused regression tests proving
the selected replacement preserves scheduling semantics.

The benchmark now includes 32 concurrent timed tasks, one 16-case timed
`select`, and a fail-fast nursery workload with 16 suspended multi-wait tasks.
With `metrics`, it records timer registrations, deadline scans, timer wakeups,
and wait-registration removals. Per invocation, the timed-task workload records
32 registrations, one deadline scan, 32 wakeups, and 96 removals; the 16-case
select records 16, one, one, and 32 respectively. The cancellation-shaped
workload records 32 registrations and 64 removals while preserving the existing
focused cancellation regressions.

The initial bounded workloads retained the vector representation, but the later
128-timer scaling result made its scan work material. Timers now use an indexed
heap while FIFO arbitration remains unchanged. See [Use an indexed timer
heap](../decisions/2026-09-14-indexed-timer-heap.md).

This is a provisional bounded-workload decision, not a completed scaling
result. The counters record registrations, lookup calls, wakeups, and requested
removals; they do not count vector entries examined by deadline or removal
scans. The current workloads also perform one next-deadline lookup per
invocation. During the 2026-08-30 plan review, the cancellation-shaped workload
reported 16 timer wakeups per invocation and ran for approximately one 50 ms
timer interval, so it did not isolate pre-deadline fail-fast cancellation cost.
The scheduler measurement audit below must close these evidence gaps before a
larger supported workload is declared adequately measured.

## Stage 6: select a future compact executable direction

- [x] Select field widths and instruction formats from measured program limits;
  do not make Rust enum layout or host pointer width part of the format.
- [x] Keep regular operations for loads, moves, arithmetic, comparison, jumps,
  and returns.
- [x] Keep calls, closure creation, collection construction, matching, cleanup,
  throwing, and recurrence as medium-grained semantic operations where that
  avoids repeated dispatch or duplicated validation.
- [x] Do not add a fused superinstruction unless a benchmark identifies a stable
  hot sequence and the added verifier/compiler complexity is justified.

Compact encoding is independent of whether expression temporaries use an
operand stack or frame registers.

The layout report now records maximum chunk length, constant-pool size, local
frame size, and metadata-pool size. The representative corpus reaches at most 525 instructions in one
chunk, 16 constants, one local frame slot, and 33 metadata entries. These are
comfortably below 16-bit limits, but a future installed encoding adopts an
8-bit opcode tag plus 32-bit operand/index fields: `u32` aligns with the
existing checked metadata IDs and leaves room for larger real programs without
making host pointer width part of the design.

Installed programs now lower builder instructions into a private 24-byte packed
representation with three `u32` operands and pooled variable metadata. Regular
stack operations and the existing medium-grained semantic boundaries remain
the selected format; no benchmark has identified a stable sequence worth
fusing. See [Pack installed bytecode](../decisions/2026-09-14-packed-installed-bytecode.md).

## Stage 7: stack-versus-register decision gate

Do not convert to a register VM based only on the general performance of Lua or
another language. Build a prototype or lowering experiment after the earlier
stages and compare it with the optimized stack VM using the same programs.

A register proposal must report:

- dynamic instruction-count reduction;
- wall-clock and dispatch-time changes;
- executable and metadata size;
- additional `Value` clone, move, and drop traffic;
- temporary-slot allocation and control-flow-join complexity;
- call, multi-binding match, capture, cleanup, and `recur` behavior; and
- verifier changes needed for register bounds and definite initialization.

Adopting a register VM requires a new decision record. Until then, the operand
stack remains the implementation strategy, not a compatibility promise.

## Review findings and future work

The 2026-08-30 holistic review found no failing correctness suite, but it
identified ownership, verification, measurement, data-locality, and plan-status
work that must precede a stack/register decision. Work through these items in
order and land each independently measurable change. The existing direct-local
and borrowed-dispatch behavior remains the baseline.

Every completed future-work item below must add a dated **Measurement record**
subsection immediately before the next numbered item. It must identify the
exact command, revision or pre-change derivation, workload sizes, relevant
before/after counters, and byte or allocation accounting where applicable.
It must distinguish measured values from values mechanically derived from the
previous implementation, state what storage the byte estimate excludes, and
avoid treating machine-dependent elapsed time as a threshold. A change is not
complete until its record explains whether semantic checks, diagnostics, and
the non-target scheduler or execution counters remained stable.

### 1. Share installed programs across executions

- [x] Replace per-task and per-nursery `Program::clone` operations with clones
  of one VM-owned installed program.
- [x] Make the public root execution boundary establish that owner once, while
  preserving the checked direct-bytecode API and module-relative closure
  behavior.
- [x] Record full-program clone count and estimated cloned bytes. The legacy
  `&Program` entry points make one root installation copy; VM-created
  `InstalledProgram` entry points make no full-program copies on root, task,
  or nursery paths.
- [ ] Re-run scheduler measurements after removing program-copy cost from task
  creation.

Completion requires program storage to remain approximately constant as task
count grows, apart from task-specific frames, stacks, captures, and suspension
state. Add focused coverage for root closures, imported-module closures,
nested nurseries, and tasks spawned by tasks.

#### Measurement record: ownership (2026-08-30)

`make bench-vm` after this change reports whole-program clone counters and
estimated copied inline instruction bytes. The compatibility benchmark uses
the retained `&Program` entry point, so every invocation still makes one root
installation copy. The before values are exact counts derived from the former
per-`Spawn` and per-`Nursery` `Program::clone` sites; that version did not yet
expose a program-clone counter. Estimated bytes use the benchmark's reported
inline instruction storage only, not heap-owned constants or metadata.

| Workload | Runs | Before clones / estimated bytes | After clones / estimated bytes | Change |
|---|---:|---:|---:|---:|
| many timers (32 spawned tasks) | 100 | 3,200 / 141,516,800 | 100 / 4,422,400 | 32× fewer |
| cancelled suspended waits (17 tasks plus nursery body) | 10 | 180 / 2,269,440 | 10 / 126,080 | 18× fewer |

The same run preserved the scheduler-work counters: many timers registered and
woke 3,200 timers, while cancelled suspended waits registered 320 timers and
woke 160 before cancellation. Elapsed time remains machine-dependent and is
therefore not a plan threshold. Future scheduler measurements should use
VM-created `InstalledProgram` values when they need to exclude the remaining
compatibility installation copy as well.

#### Measurement record: VM-owned installation (2026-09-14)

Command: `cargo bench -p slug-vm --bench vm --features metrics`. The benchmark
now installs each compiled program once, then executes its
`InstalledProgram` repeatedly. In the prior compatibility-wrapper benchmark,
the 1,000-run arithmetic workload reported 1,000 whole-program clones and
1,000 validation passes. The installed benchmark reports zero whole-program
clones and one installation validation for the same workload. The 1,000-run
ordinary-call workload has the same 0/1 clone/validation result. Task, frame,
and scheduler counters are unchanged by this ownership move; elapsed times are
machine-local evidence only and are not compared as a threshold.

### 2. Close statically knowable verifier gaps

- [x] Reject every reachable fallthrough past the end of a chunk before a
  frame is created; terminal paths must end in `Return`, `Throw`,
  `MatchFailure`, `NotImplemented`, or another explicitly modeled terminal.
- [x] Reject overflowing operand counts, including `Call(usize::MAX)`, in the
  structural pass instead of representing them as a zero-pop operation.
- [x] Track scope depth through control flow and reject a reachable unmatched
  `LeaveScope` before execution.
- [x] Expand malformed-program generation across opcode families, metadata
  indices, control-flow joins, captures, scopes, calls, and scheduler
  operations.

Tests for pre-execution rejection must also assert that globals, evaluated
module-tag data, task queues, and other observable VM state remain unchanged.
Dispatch-time checks remain required for defects that depend on dynamic
values or closure state.

#### Measurement record: verifier gaps (2026-08-30)

`cargo test --test vm` is the deterministic verification command. Before this
change, a reachable non-terminal final instruction passed structural
validation, `Call(usize::MAX)` reached dispatch through a zero-pop stack
effect, and `LeaveScope` failed only after frame creation. After the change,
focused malformed programs reject those cases, scope-depth conflicts at
control-flow joins, invalid metadata, function references, calls, maps, and
empty scheduler selections before dispatch. The generator combines malformed
opcode families over 64 seeded cases and asserts checked errors without host
panics. The global-mutation regression confirms a rejected program cannot
define a global; no allocation or byte estimate applies because this is a
validation-only change.

### 3. Remove the obsolete owned dispatch body

- [x] Delete the unreachable second opcode interpreter that follows the
  borrowed-dispatch outcome in `execute_raw`.
- [x] Remove owned-span helper variants that become unused, retaining explicit
  ownership only for runtime errors, call frames, suspended state, and other
  durable values.
- [x] Remove the `unreachable_code` lint allowance from the dispatch loop.

Completion requires one authoritative opcode dispatch implementation and the
same VM, CLI, malformed-bytecode, source-location, and call-frame behavior.

#### Measurement record: borrowed dispatch consolidation (2026-08-30)

`cargo test --features metrics --test vm` and `make check` are the
verification commands. Before this change, the executable contained two opcode
dispatch bodies and duplicate owned-span helper families, although the second
body was unreachable after the borrowed dispatcher returned. After the change,
one dispatch body and the borrowed-span helper family remain; only the owned
span conversion required for durable errors, frames, and suspended state is
retained. The metrics-enabled tests preserve zero successful-path source-span
clones in the representative arithmetic dispatch test, while source-location,
call-frame, malformed-bytecode, VM, and CLI coverage remain green. This is a
dead-code removal, so it has no independent allocation or byte estimate.

### 4. Audit scheduler scaling with cost-sensitive evidence

- [x] Count timer entries examined by deadline lookup and wakeup scans, plus
  channel, task, and timer entries examined during wait removal.
- [x] Record peak timer, ready-queue, channel-waiter, and task-waiter depth.
- [x] Exercise several workload sizes rather than one bounded point and report
  work growth alongside elapsed time.
- [x] Make the cancellation workload prove cancellation before its deadline;
  it must report zero timer wakeups and no timer-duration wall-clock floor.
- [x] Separate scheduler work from sleeping, VM construction, verification,
  and program ownership costs.

After this audit, either reaffirm the vector-backed queues with stated
supported limits or adopt the cancellation-safe timed-wait index.
FIFO channel arbitration and winner-removes-losers behavior remain mandatory.

#### Measurement record: scheduler scaling (2026-08-30)

`make bench-vm` runs the scaled timer workloads with the default-disabled
`metrics` feature. Before this audit, the scheduler exposed only registrations,
lookups, wakeups, and registration removals; entries examined, peaks, and
blocked scheduler time were not measured. After it, the benchmark distinguishes
time blocked in `SchedulerSignal::wait` from total wall time, while compilation
is outside the measured loop and program-clone counters report the remaining
root installation work.

| Timer tasks per run | Runs | Deadline entries examined | Wakeup entries examined | Peak timer / ready depth |
|--------------------:|-----:|--------------------------:|------------------------:|-------------------------:|
|                   8 |  100 |                       800 |                   2,400 |                    8 / 8 |
|                  32 |  100 |                     3,200 |                   9,616 |                  32 / 32 |
|                 128 |   25 |                     3,200 |                   9,729 |                128 / 128 |

Entry examination and peak depth grow with queue size as expected for the
retained vector-backed timer queue. The 8-, 32-, and 128-task runs spent about
125 ms, 121 ms, and 25 ms respectively blocked in scheduler waits; the latter
two use different repetition counts, so wall-clock values are directional only.
Removal counters also now report channel, task, and timer entries examined and
their observed queue peaks. The cancellation workload puts the failing task
first: across 10 runs it registered and woke zero timers, spent 0 ns in the
scheduler wait, and completed in about 1.1 ms total—there is no 50 ms timer
floor. The FIFO queues remain retained. The later 128-timer result reopened the
timed-wait-index decision and led to the indexed heap described below.

#### Measurement record: indexed timer heap (2026-09-14)

Command: `cargo bench -p slug-vm --bench vm --features metrics`. The indexed
heap preserves the 8/32/128-timer workloads' registration and wakeup counts,
but reduces deadline-root accesses and due-entry work to one per pending or due
timer. At 128 timers across 25 runs, deadline entries fell from 3,200 to 25 and
wakeup entries from 219,858 to 3,200. Timer-registration lookups during loser
removal were 3,200. Scheduler wait time remains machine-dependent and is not a
threshold; source behavior and the focused cancellation tests are unchanged.

### 5. Complete executable and allocation accounting

- [x] Measure inline instruction storage, heap-owned opcode operands,
  constants, metadata pools, source tables, capacities, and shared versus
  duplicated program storage.
- [x] Decide whether the remaining inline interpolation, spread, call,
  import, `select`, and `recur` descriptors should use typed pools.
- [x] Measure verifier time separately and decide whether an immutable
  `VerifiedProgram` installation boundary should avoid repeated whole-program
  verification.
- [x] Reserve scoped `Value` clone, move, drop, and reference-count traffic for
  the Stage 7 prototype rather than treating instruction bytes as total
  executable size. It is deliberately not installed as broad production
  instrumentation before that prototype exists.

Do not describe the current 64-byte typed instruction as a compact executable
encoding. Installing an 8-bit-tag/32-bit-operand representation remains a
future change that requires before/after total-size and dispatch evidence.

#### Measurement record: executable and allocation accounting (2026-08-30)

Command: `make bench-vm` (which enables the opt-in `metrics` feature).
`Program::layout_metrics` now reports the inline `Program` object, vector
capacities for chunks and constants, remaining inline opcode descriptors,
indexed metadata pools, and source tables. It intentionally does not claim
allocator-resident bytes for `HashMap` buckets, nested `Value` heap objects, or
the contents owned by nested metadata values. The shared-versus-duplicated
program counter remains `program_clones` and its estimated copied instruction
bytes, added in item 1.

| Workload                        | Program inline | Chunk storage | Constant capacity | Descriptor capacity | Metadata capacity | Source-table capacity | Verification time |
|---------------------------------|---------------:|--------------:|------------------:|--------------------:|------------------:|----------------------:|------------------:|
| calls and closures (1,000 runs) |          512 B |       3,068 B |             160 B |                48 B |             480 B |                 448 B |            2.8 ms |
| 32 timed tasks (100 runs)       |          512 B |      83,152 B |             320 B |                66 B |           5,760 B |               6,208 B |           17.3 ms |
| 128 timed tasks (25 runs)       |          512 B |     330,064 B |             320 B |               258 B |          22,656 B |              24,640 B |            7.0 ms |

The capacity figures are for one compiled program; verification time is the
aggregate across the stated runs and is directional machine-local evidence.
The remaining descriptor vectors are small in this corpus, so they stay inline
to preserve straightforward source construction. Pool them only if a
descriptor-specific allocation or dispatch measurement identifies a material
cost. Repeated validation is now measured separately and `Vm::install` owns
the immutable `InstalledProgram` boundary; borrowed `&Program` entry points
remain checked compatibility wrappers. `Value` traffic accounting is deferred
to the Stage 7 prototype, where its scope can distinguish register-lowering
traffic from the existing stack VM rather than imposing broad, non-actionable
instrumentation.

### 6. Make optimization metrics a tested contract

- [x] Run metrics-enabled VM tests in the normal handoff and CI gate while
  keeping the feature disabled in ordinary runtime builds.
- [x] Count source-span ownership consistently on diagnostic error paths, not
  only successful durable-frame and suspension paths.
- [x] Add focused failing-call, thrown-error, suspended-select, task, and
  native-error metric tests.
- [x] Retire counters that no longer provide actionable regression evidence,
  or make their instrumentation capable of detecting the regression they
  claim to measure.

Timing remains benchmark evidence rather than a correctness assertion. Stable
representation counters may use exact assertions when their ownership
boundary is intentional and documented.

#### Measurement record: optimization metrics contract (2026-08-30)

Command: `make test` (and therefore `make check`). Before this slice, the
normal test target omitted `--features metrics`, so feature-gated counter tests
did not run in the ordinary handoff gate. After it, `make test`, `make test-vm`,
and `make test-cli` all enable `metrics`, while normal library and binary builds
remain feature-disabled by default.

| Contract path | Before | After |
| --- | --- | --- |
| Normal handoff gate | Metrics tests excluded | Library, binary, and integration tests compile and run with `metrics` |
| Borrowed-span diagnostic | Error construction was not counted | `error_at` acquires its owned span through the counter |
| Failing call, throw, native error | No focused ownership assertions | Each source-located path asserts one owned-span boundary |
| Suspended `select`, spawned task | Scheduler counters only | Each durable state path asserts one owned-span boundary |

The existing exact instruction-clone, program-clone, and capture-promotion
tests remain actionable, and scheduler queue counters retain dedicated
assertions. No counter was retired: every retained counter now has a concrete
representation or ownership regression it can expose. `verification_time` and
`scheduler_wait_time` remain intentionally unasserted timing evidence; their
values belong in repeated benchmarks rather than correctness tests.

### 7. Improve hot-path data locality before changing the operand model

The current implementation already keeps each chunk's instructions, the
operand stack, frame list, ordinary local slots, and scheduler queues in
contiguous Rust collections. Direct locals also avoid a binding-cell allocation
and pointer chase until capture promotion is required. The remaining hot path
still combines a 64-byte instruction, eager span-table access, separately
allocated frame-local vectors, string-keyed global lookup, and pointer-heavy
runtime objects. Improve those costs in measured, independent slices before
attributing them to the stack operand model.

- [x] Extend layout reporting with `Value`, `LocalSlot`, `Frame`, closure,
  task-state, task-execution, and instruction size/alignment. Static layout
  reporting excludes heap allocations and allocator bookkeeping.
- [ ] Add portable allocation-count and peak-resident-memory measurements for
  representative workloads; use an external profiler or a narrowly scoped
  allocator experiment rather than a misleading in-process estimate.
- [x] Keep `SpanId` on the ordinary dispatch path and resolve it to
  `SourceSpan` only when an error, call frame, suspension, or another durable
  owner needs source information.
- [ ] Prototype one VM-owned contiguous local-slot arena. Frames retain a
  local-range base and length; calls append slots, returns truncate them, and
  `recur` replaces the active range without changing captured-cell identity.
- [x] Compare compiler-resolved global-slot IDs backed by contiguous module
  storage with the current pooled-name plus string-`HashMap` lookup. Retain the
  name map for linking, imports, host access, conflicts, and diagnostics.
  Implemented as runtime-resolved slots cached per closure rather than
  compiler-assigned IDs; see the 2026-10-12 global-slots record.
- [ ] After full executable accounting, prototype a fixed-width typed
  instruction with an opcode tag and 32-bit operands or metadata IDs. Measure
  a practical 16--24-byte target against the current 64-byte Rust enum; do not
  assume that a byte stream is required.
- [ ] Profile instructions per cycle, branch misses, L1 data misses, and
  last-level cache misses where supported. Keep portable allocation, size, and
  representation counters as the cross-platform baseline.
- [x] Measure collection access before replacing the cache-friendly small
  vector representation of maps or other values with a pointer-heavier index.
  Maps larger than 32 entries now add a compact index; smaller ones keep the
  vector. See stage 5 of the immutable collection plan.

Each prototype must report dispatch time, allocations, peak memory, cache or
portable locality proxies, `Value` clone/drop traffic, and changes in verifier
or compiler complexity. It must retain checked failures, source locations,
call frames, mutable-capture identity, cleanup behavior, scheduler semantics,
and `recur` behavior.

Do not introduce manual prefetching, a custom allocator, unsafe tagged
pointers, forced cache-line alignment, task arenas, or scheduler handle tables
without a profile showing that shared program ownership, lazy span resolution,
contiguous locals, indexed globals, and denser instructions are insufficient.
Rust allocator addresses are not themselves an optimization contract; favor
compact contiguous ownership and fewer allocations over attempts to prescribe
absolute memory locations.

#### Measurement record: locality reporting and lazy spans (2026-08-30)

Command: `make bench-vm` (with `metrics`). Before this slice, dispatch resolved
the program span table once for every fetched instruction. After it, dispatch
retains the `SpanId` in VM state and resolves the table only when a diagnostic,
call frame, spawned task, or suspension state takes ownership. The benchmark
reports both owned-span clones and the corresponding source-table lookups.

| Workload                             | Instructions | Before span-table lookups | After source-table lookups |
|--------------------------------------|-------------:|--------------------------:|---------------------------:|
| arithmetic and branches (1,000 runs) |    2,825,000 |                 2,825,000 |                      1,000 |
| calls and closures (1,000 runs)      |       32,000 |                    32,000 |                      2,000 |
| lists and maps (1,000 runs)          |       35,000 |                    35,000 |                          0 |

The same run reports host-local deterministic layouts: `Value` 40 B/8-byte
alignment, `LocalSlot` 40 B/8, `Frame` 152 B/8, `Closure` 72 B/8, `Task` 8
B/8, `TaskState` 192 B/8, `TaskExecution` 464 B/8, and `Instruction` 64 B/8.
These figures exclude vector capacities, heap payloads, reference-counted
objects, and allocator metadata. The arena, global-slot, and fixed-width
instruction proposals remain unchecked because no allocation, locality, or
dispatch evidence yet justifies changing their current representations. Cache
counter collection and collection-index changes likewise remain external
profiling gates.

### 8. Strengthen the Stage 7 comparison protocol

- [ ] Add warmup and repeated samples and report distributions rather than one
  aggregate `Instant` measurement.
- [ ] Separate compiler, verifier, VM setup, dispatch, scheduler wait, and
  teardown time.
- [ ] Include representative real modules and size-scaled synthetic workloads
  in addition to the small feature-focused corpus.
- [ ] Compare peak memory and allocation traffic as well as instruction count,
  elapsed time, and executable size.

Only begin a production register lowering after the shared-program,
verification, scheduler-measurement, full-layout, and hot-data-locality audits
above are closed. A prototype may proceed earlier only as an isolated
experiment whose results do not determine the production operand model.

### 9. Optimize the remaining source-level call and tree bottlenecks

The 2026-09-20 release-profile measurement makes ordinary calls and
binary-tree construction/matching the next source-level targets. This is a
private-runtime sequence governed by
[Measure call and tree VM costs before changing representations](../decisions/2026-09-20-measure-call-and-tree-vm-costs.md).
It does not change Slug syntax, semantics, diagnostics, or the portable
`.cslug` contract.

- [x] Add in-process `function-call` and `binary-trees` workloads equivalent
  to the checked-in source benchmarks. Retain their output assertions and
  compile each program once before repeated VM execution.
- [x] Record packed direct-dispatch and rich-op fallback instruction counts.
  Keep the counters behind `metrics`, assert their intended ownership in VM
  tests, and remove them if they stop distinguishing a decision.
- [x] Use the two workloads to establish frames, frame-local vector capacity,
  exact/generic call binding, collection construction, collection elements,
  and collection lookup baselines.
- [ ] If those counters cannot distinguish the binary-tree cost, add a
  temporary scoped experiment for `Value` cloning and `Rc` retain/release
  traffic. Do not retain broad production accounting without an actionable
  representation decision.
- [x] Prototype frame-transition-only synchronization of the VM's current
  global environment. Update it on frame push, return, recovery, and other
  frame-stack changes rather than at every instruction. Preserve frame-owned
  globals for imported and retained interactive closures, cleanup actions,
  suspension, and diagnostics.
- [x] Re-run the source-aligned call benchmark. If frame-local allocation is
  still material, compare a VM-local local-vector recycler with the planned
  contiguous local-slot arena; retain capture identity and `recur` behavior
  in either experiment.
- [x] Use the binary-tree result to decide whether a two-element-list
  construction fast path or additional packed match dispatch is justified.
  Do not add either merely because it is common in this one synthetic shape.
- [x] Re-run `make bench-source`, `make bench-vm`, and `make check` after each
  retained slice. Append a dated measurement record here with command,
  revision, profile, workload sizes, counter deltas, and diagnostic/capture
  regression coverage.

#### Measurement record: source benchmark and task selection (2026-09-20)

Command: `make bench-source`, on revision
`465d7d39bcdb2c180bbc1222f0b054cce5cc4717`, with a clean worktree, three
warmups, and 15 timed samples per runtime/workload. The release profile uses
`opt-level = 3`, LTO, one codegen unit, stripped symbols, and aborting panics.
The earlier packed-dispatch figures used the size-optimized release profile,
so this is a profile comparison rather than isolated VM-change attribution.

| Workload | Slug median | CPython median | Slug / CPython |
|---|---:|---:|---:|
| function-call | 44.678 ms | 25.953 ms | 1.72x |
| n-body | 18.913 ms | 21.500 ms | 0.88x |
| typed-n-body | 18.490 ms | 21.370 ms | 0.87x |
| spectral-norm | 7.680 ms | 19.986 ms | 0.38x |
| typed-spectral-norm | 7.110 ms | 20.031 ms | 0.35x |
| binary-trees | 49.839 ms | 29.049 ms | 1.72x |

`make bench-vm` on the same revision reports `ordinary-calls-200` completing
1,000 runs in 101.709 ms while creating 202,000 frames and 202,000
frame-local vectors. It executes 3,431,000 instructions, performs 201,000
exact positional closure calls, and uses no generic call binding. Existing
benchmarks do not yet make the equivalent binary-tree call, list, and match
cost visible; that is the first checklist item above. These timing figures are
host-local evidence, not performance assertions.

#### Measurement record: source-aligned in-process workloads (2026-09-20)

Command: `cargo bench -p slug-vm --bench vm --features metrics`, after adding
the two workloads at the checked-in source sizes and compiling each one once
before its repeated executions. The benchmark asserts the direct evaluation
results on every run: `100000` for `function-call` and `65535` for
`binary-trees`.

| Workload | Runs | Instructions | Frames | Local vectors / capacity | Exact calls | Collections / elements |
|---|---:|---:|---:|---:|---:|---:|
| function-call | 10 | 17,000,310 | 1,000,020 | 1,000,020 / 1,000,020 | 1,000,010 | 0 / 0 |
| binary-trees | 10 | 19,988,280 | 1,310,710 | 1,310,710 / 2,621,400 | 1,310,700 | 327,670 / 655,340 |

The benchmark still uses the existing installed-program boundary, so both
workloads performed one installation validation and no whole-program clones.
No runtime representation changed in this slice; source diagnostics, capture
behavior, and scheduler counters remain outside these synchronous workloads.

#### Measurement record: packed-dispatch accounting (2026-09-20)

Command: `cargo bench -p slug-vm --bench vm --features metrics`, after adding
the feature-gated counters. Focused VM coverage asserts that a four-instruction
packed-only program records four direct dispatches and no fallback, while a
program with one pooled `DefineGlobal` records three direct dispatches and one
rich-op fallback.

| Workload | Instructions | Packed direct | Rich-op fallback |
|---|---:|---:|---:|
| function-call (10 runs) | 17,000,310 | 16,000,230 | 1,000,080 |
| binary-trees (10 runs) | 19,988,280 | 17,694,500 | 2,293,780 |

The two categories sum to the executed-instruction count in both workloads.
They are opt-in metrics only: ordinary builds retain no counter updates.

#### Measurement record: call and collection baseline (2026-09-20)

Command: `cargo bench -p slug-vm --bench vm --features metrics`. The existing
frame, binding, and collection counters distinguish the two target shapes, so
this slice does not add broad `Value` or reference-count accounting.

| Workload | Frames | Local vectors / capacity | Exact / generic calls | Collections / elements | Lookups |
|---|---:|---:|---:|---:|---:|
| function-call (10 runs) | 1,000,020 | 1,000,020 / 1,000,020 | 1,000,010 / 0 | 0 / 0 | 0 |
| binary-trees (10 runs) | 1,310,710 | 1,310,710 / 2,621,400 | 1,310,700 / 0 | 327,670 / 655,340 | 0 |

All calls in both source-aligned programs use exact positional binding. The
tree workload's collection construction and element counts are substantial,
whereas collection lookup is absent; the next decision therefore needs to
separate construction/match work from the rich-op fallback before adding
value-traffic instrumentation.

#### Measurement record: frame-transition global synchronization (2026-09-20)

The VM now synchronizes its current global environment when a root, call, or
cleanup frame is pushed and when a return or recovery pops a frame. The
per-instruction synchronization assignment was removed. `make bench-source`,
`make bench-vm`, and `make check` passed; elapsed times remain host-local and
were not used as a retention threshold. The VM, module, interactive, cleanup,
and scheduler suites preserve frame-owned imported and retained closures.

#### Measurement record: local-vector recycler comparison (2026-09-21)

The recycler supplies a cleared prior frame-local vector after a frame returns,
without retaining captured cells. Across ten in-process runs it reused 999,990
of 1,000,020 frame entries in `function-call`, and 1,310,540 of 1,310,710 in
`binary-trees`. The same release benchmark recorded 569.442 ms and 591.665 ms
respectively; elapsed time is host-local and did not demonstrate an improvement
over the pre-recycler measurements. The recycler remains an isolated private
experiment; no contiguous local-slot arena is adopted without stronger
allocation and locality evidence. Focused capture and `recur` coverage passed.

#### Measurement record: binary-tree fast-path decision (2026-09-21)

The binary-tree workload performs 1,310,700 exact calls, constructs 327,670
collections with 655,340 supplied elements, and executes 2,293,780 rich-op
fallback instructions across ten runs. Those aggregate counters do not show a
dominant two-element-list construction or match-dispatch cost, so this plan
does not add either specialized fast path. The existing packed dispatch and
collection instrumentation remain the decision evidence.

#### Measurement record: packed scope entry (2026-09-21)

`EnterScope` was the dominant remaining rich-op fallback in the source-aligned
call workload: each non-terminal `recur` iteration enters its `if` branch and
restarts before its matching `LeaveScope` executes. The packed dispatcher now
performs the same checked scope-depth update directly; the rich-op path
retains the shared helper for builder-facing execution. A focused metrics test
proves a packed `EnterScope` no longer unpacks while a following `LeaveScope`
remains a fallback.

On `cargo bench -p slug-vm --bench vm --features metrics`, direct/fallback
dispatch changed from 16,000,230 / 1,000,080 to 17,000,240 / 70 across ten
`function-call` runs, and from 17,694,500 / 2,293,780 to 18,349,850 /
1,638,430 across ten `binary-trees` runs. The in-process elapsed samples were
498.787 ms to 477.552 ms for calls and 548.682 ms to 532.710 ms for trees.
Three independent 15-sample `make bench-source` runs reported function-call
medians of 45.026, 44.489, and 44.641 ms and binary-tree medians of 49.890,
49.130, and 49.406 ms. Source-level timing is within ordinary local variation,
so the retained evidence is the eliminated hot-path fallback and the
in-process result, not a portable end-to-end performance claim.

#### Measurement record: packed match execution (2026-09-21)

`TryMatch` now uses the packed instruction's validated pattern ID directly and
shares the existing binding-count and checked-error logic with the rich opcode.
Across ten binary-tree runs, packed direct dispatch rose from 18,349,850 to
19,332,890 while rich fallback fell from 1,638,430 to 655,390: 983,040 match
instructions no longer unpack a rich opcode. The local-vector recycler was
reapplied between these measurements, so its 623.400 ms combined in-process
tree checkpoint and the accompanying source benchmark are not an isolated
timing comparison for packed matching. The remaining recurring fallback is
`LeaveScope`; measure its no-defer path separately before changing it.

#### Measurement record: packed empty-scope exit (2026-09-21)

The packed dispatcher now exits a scope directly only when no defer scopes
have been materialized and the frame is not a cleanup action. Other exits
return to the rich-op cleanup path unchanged. Across ten binary-tree runs,
direct/fallback dispatch changed from 19,332,890 / 655,390 to 19,988,240 / 40,
eliminating the 65,535 ordinary `LeaveScope` operations per execution. With
the recycler active, the one in-process checkpoint was 556.865 ms for trees
and the 15-sample source median was 50.638 ms. Those are combined-representation
measurements, not an isolated performance claim; repeat them before selecting
another runtime representation change.

#### Measurement record: exact-call stack-to-local entry (2026-09-21)

Exact positional closure entry previously resolved stack arguments into a
transient `Vec<Value>` before immediately copying them into a recycled
frame-local vector. The direct path now resolves each operand-stack argument
into its final local slot, retaining the checked name-resolution failure and
the frame-owned closure/global behavior. The frame-local recycler records
reuse only after a frame actually enters, so a failed resolution cannot be
counted as a successful reuse.

On `cargo bench -p slug-vm --bench vm --features metrics`, the source-aligned
workloads recorded zero exact temporary argument vectors. One ten-run local
checkpoint changed `function-call` from 513.175 ms to 471.000 ms and
`binary-trees` from 553.175 ms to 491.750 ms; their instruction, call, frame,
and collection counts were unchanged. A subsequent 15-sample
`make bench-source` run on a dirty worktree reported 44.438 ms for
`function-call` (1.56x Slug / CPython) and 46.857 ms for `binary-trees`
(1.48x), compared with the immediately preceding baseline of 46.877 ms
(1.72x) and 50.912 ms (1.64x). CPython medians vary locally, so the retained
evidence is the removed per-call allocation plus the paired VM checkpoints;
these source ratios are not portable claims.

### 10. Reduce per-instruction overhead and indexed member lookup (deferred)

Profiling the native-call path on 2026-10-11 found two general costs that are
deferred while typed native calls are implemented.

- [ ] Reduce per-instruction overhead. A plain global read discarded as a
  statement (`GetGlobal`, `Pop`) costs about 44 ns over an empty `recur` loop
  on the measuring host, so roughly 20 ns per dispatched instruction before
  the operation's own work. This dominates short operations such as module
  member reads and should be addressed before adding further
  superinstructions.
- [ ] Make module member lookup independent of export count. `GetIndex` on an
  import map scans its entries in reverse, about 1.7 ns per entry; a
  64-export module adds about 100 ns in the worst position. The largest
  shipped module has 9 exports, so this is not yet material.

A position hint checked only by key is unsound for this: `Value::Map` keeps
duplicate keys (a lookup returns the last one), so a hint naming an earlier
duplicate would return the wrong value. A per-site runtime cache keyed by map
identity is sound only if it holds a reference that also prevents in-place
unique-owner map updates, which would regress update loops. The preferred
direction is a dedicated module-namespace value with indexed lookup, which
needs its own decision record.

#### Measurement record: native-call path and constant-key indexing (2026-10-11)

The completed slices are recorded in
[`completed/typed-native-call-dispatch-spike-results.md`](completed/typed-native-call-dispatch-spike-results.md)
and the dated
[benchmark baseline entry](../engineering/benchmark-baseline-2026-09-16.md#native-call-path-and-owned-value-resolution--2026-10-11).
`GetIndexConstant` (`ddfbe73`) then fused `Constant` and `GetIndex` for literal
keys. On the private profiling harness (median of five 2,000,000-iteration
runs, release build), a member read of a one-export module fell from 228 to
216 ns per loop iteration and a native call through an import from 311 to
301 ns; the 64-export worst case fell from 336 to 319 ns. Semantic checks,
duplicate-key behavior, and missing-key `nil` results are unchanged and
covered by `constant_key_indexing_matches_stack_key_indexing`.

### 11. Append to uniquely owned collections in place (deferred)

Deferred on 2026-10-11 while typed native calls are completed: make it work,
make it right, then make it fast. Typed `slug.db.sqlite` builds query results
in Slug with `collected + [row]` and each row with `values + entry`.
[Its step 2 measurement](completed/typed-native-calls-step-2.md#5-tests-and-measurement)
showed the per-row query cost growing with the result size, and building an
8,000-element list with `acc + [x]` in a `recur` loop took 0.11 s against
0.04 s for 4,000, so each list append copies the whole list.

- [x] Append to a list in place when the left operand is the only reference,
  as unique-owner map updates already do, and measure `+` on lists in a loop.
  Done by moving locals on their last read; see item 12.
- [x] Re-measure typed SQLite queries, and decide whether a per-row C helper
  that reads all of a row's columns in one call is still worth adding. Query
  cost no longer grows with result size; the helper stays undecided until a
  workload needs the remaining per-value native-call cost cut (item 12).

### 12. Value, ownership, and hot-path sweep (proposed)

The 2026-10-12 sweep revisited items 10 and 11 alongside a wider VM review.
Each candidate was judged on execution time, runtime footprint, and
implementation simplicity; the largest wins improve all three. The spikes are
measurement-only commits on local branch `spike/vm-sweep` (workloads and the
interleaved A/B harness are in its `spike/` directory). They are not merge
candidates.

Recommended order:

- [x] **24-byte `Value`.** Store list-view bounds as `u32`, make
  `CallableIdentity` a thin `Rc`, and keep a declared native's identity and
  resource signature behind one `Rc`. `Value` falls from 40 to 24 bytes, which
  shrinks the operand stack, locals, list elements, and map entries. About 25
  changed lines.
- [x] **Move locals on their last read (closes item 11).** An installation
  pass marks each `GetLocal` after which the slot is dead, and the VM moves
  the value out instead of cloning it. A sole-owner list then appends in
  place: a 20,000-element `acc :+ x` loop drops from 0.57 s to under 10 ms.
  Liveness is a single fixed-point pass over the packed code. `Recur`,
  `Return`, and `Throw` end liveness, `SetLocal` kills a slot, and
  `MakeClosure` keeps every slot live. A promoted (captured) slot is still
  cloned. The pass must also run on `.cslug`-loaded chunks.
- [x] **Fast exits on the call path (most of item 10).** Return without going
  through the cleanup queue when no defer scope, cleanup action, or pending
  cleanup exists. Restart an exact positional `recur` by moving stack
  arguments straight into direct locals, with no temporary vector or closure
  clone. Keep the frame's `Rc<Program>` across instructions instead of cloning
  it for every dispatch.
- [x] **Cheap global hashing.** Global names are short identifiers, so an
  in-tree FNV-1a hasher for the global environment replaces SipHash. This
  defers compiler-resolved global slots (item 7) until a profile needs them.
- [x] **Cold error construction.** Mark `error`/`error_at` `#[cold]` and
  `#[inline(never)]`.
- [x] **One packed dispatch loop.** This is the largest simplicity and size
  win, but it must be a deliberate rewrite rather than a deletion. The
  rich-`Op` fallback reconstructs an `Op` from the packed instruction, and 397
  of its lines are unreachable or duplicate the packed hot path: un-pooled
  variants that `pack_instruction` rejects, plus re-implementations of packed
  ops. The `span: Option<&SourceSpan>` parameter on 45 helpers is always
  `None` since diagnostics resolve the active `SpanId` lazily, and the owned
  `call` path duplicates `call_at` for the root call alone. Deleting only
  the dead arms made dispatch about 25–30% slower: LLVM merged the loop
  differently (measured with interleaved runs, so not host drift). The rewrite
  should therefore match once on `PackedOpcode`, keep the instruction pointer
  and chunk in loop locals that are refreshed on frame changes, and put
  explicit `#[inline]`/`#[cold]` boundaries on rare operations. Accept it only
  on an interleaved A/B run.

Measured but not recommended now: returning `Box<RuntimeError>` from
`VmResult` (104-byte to pointer-sized error) showed no execution change
within noise and saved 16 KB, while changing the public error API. A module
namespace value (item 10, second bullet) remains immaterial at nine exports.

#### Measurement record: sweep spikes (2026-10-12)

Command: `python3 -I spike/ladder.py` on branch `spike/vm-sweep`. It runs
seven interleaved rounds of every binary per workload and reports the median
wall-clock seconds. Release profile, base `e9b740c`. Workloads: 5,000,000
`function-call` iterations (fc), 5,000,000 discarded global reads (gg),
binary trees at depth 19 (bt), fannkuch-redux over eight values (fk), and a
20,000-element list append (ap).

| Step (cumulative) | fc | gg | bt | fk | ap | bt peak RSS |
|---|---:|---:|---:|---:|---:|---:|
| Base | 1.49 | 0.82 | 0.52 | 1.10 | 0.67 | 68.7 MB |
| 24-byte `Value` | 1.24 | 0.66 | 0.43 | 0.96 | 0.57 | 52.5 MB |
| + return/recur fast paths | 1.02 | 0.54 | 0.44 | 0.92 | 0.57 | 52.5 MB |
| + cached frame program | 0.95 | 0.50 | 0.41 | 0.87 | 0.58 | 52.5 MB |
| + move on last read | 0.94 | 0.49 | 0.41 | 0.79 | <0.01 | 52.6 MB |
| + FNV globals, cold errors | 0.88 | 0.40 | 0.38 | 0.75 | <0.01 | 52.5 MB |

Running sequential, non-interleaved runs drifted by up to 30% within one
session on the measuring laptop, so future comparisons should use interleaved
A/B runs. With `make bench-source`, `function-call` went from 34.3 to 20.8 ms
(1.34x to 0.80x CPython), `binary-trees` from 35.5 to 27.1 ms (1.25x to
0.93x), and `fannkuch-redux` from 117.7 to 81.7 ms (3.87x to 2.66x). The base
and spike runs were taken hours apart, so these are directional only. The full
workspace suite passed on the combined spike except
`records_direct_local_vector_reuse_across_recur`. The fast `recur` path does
not yet record that metric. Fannkuch's remaining gap comes from `+:` prepend
and from appends to list views, which always copy. That belongs to the
collection-representation work rather than to dispatch.

#### Measurement record: 24-byte `Value` (2026-10-12)

Command: the interleaved A/B harness from `spike/vm-sweep`, seven rounds,
release profile, comparing the pre-sweep binary with this change. `Value` falls
from 40 to 24 bytes on 64-bit hosts. `keeps_values_at_three_words` now asserts
that size. List views store `u32` bounds, `CallableIdentity` is a thin `Rc`,
module-binding names are thin `Rc`s, and a declared native shares its identity
and resource signature behind one `Rc<ForeignDeclaration>`.

| Workload | Before | After |
|---|---:|---:|
| fc (5M calls) | 1.50 s | 1.24 s |
| gg (5M global reads) | 0.82 s | 0.65 s |
| bt (trees, depth 19) | 0.52 s | 0.44 s |
| fk (fannkuch 8) | 1.09 s | 0.96 s |
| ap (20k appends) | 0.66 s | 0.57 s |
| bt peak RSS | 68.7 MB | 52.5 MB |

`make check` passed. No diagnostic, call-frame, or scheduler behavior changed;
the CLI binary size is unchanged within 16 bytes.

#### Probe: what one more word of `Value` costs (2026-11-20)

Before considering a 16-byte `Value` (every payload but `List`'s view
bounds, `DeclaredNative`, and `Binding` already fits in 8 bytes), a reverse
perturbation bounded it: a padding word in `List` made `Value` 32 bytes,
nothing else changed. PGO A/B of the interpreter against `b8efa615`, nine
interleaved rounds: tuned 1.01x, hold-out 1.01x; `fib` and `shared-append`
1.06x, `defer-errors` 1.04x, the Crawl workloads 1.00-1.02x, peak RSS
within noise. Going to 16 bytes would so gain about 1-2%, at the price of
an allocation per list slice. Not pursued: copying values is no longer
where the time goes.

#### Measurement record: move locals on last read (2026-10-12)

`liveness::mark_last_local_reads` runs when a chunk is installed, from either
`Program::add_chunk` or a decoded `.cslug` record, and sets packed operand `b`
on each final `GetLocal`. It recomputes the flag every time, so the flag never
comes from untrusted input. The VM moves a direct local out, leaving `nil`, and
still clones a captured cell. Focused tests cover an in-place append, an
earlier read that must clone, a read on only one branch, and a captured slot.

Interleaved A/B harness, seven rounds, against the 24-byte `Value` commit:

| Workload | Before | After |
|---|---:|---:|
| fc | 1.25 s | 1.22 s |
| gg | 0.65 s | 0.65 s |
| bt | 0.44 s | 0.43 s |
| fk | 0.96 s | 0.88 s |
| ap (20k appends) | 0.57 s | <0.01 s |

Typed `slug.db.sqlite` query cost was timed as the median of eleven runs: a
program that inserts N three-column rows and queries them, minus one that
only inserts. Results are in nanoseconds per row:

| Rows | Pre-sweep | 24-byte `Value` | Move on last read |
|---:|---:|---:|---:|
| 1,000 | 7,512 | 6,611 | 4,793 |
| 4,000 | 13,196 | 11,279 | 4,612 |
| 8,000 | 20,881 | 17,179 | 4,516 |

`collected + [row]` no longer copies the result list, so the per-row cost is
now flat. It remains about eight times the 0.13 prototype's 575 ns, mostly
native calls per column value. A per-row C helper is the next step if a
workload needs it. `make check` passed.

#### Measurement record: call-path fast exits (2026-10-12)

`Return` pops the frame directly when no defer scope, cleanup action, or
pending cleanup could observe it; otherwise it goes through the cleanup queue
as before. An exact positional `recur` moves its stack arguments straight into
direct locals. It falls back unchanged for captured locals, nested defer
scopes, unresolved bindings, or a malformed frame, and records the same
restart, argument-write, and local-vector-reuse metrics. The dispatch loop
keeps the active frame's `Rc<Program>` and refreshes it only when the top
frame's program changes.

Interleaved A/B harness, seven rounds, against the move-on-last-read commit:

| Workload | Before | After |
|---|---:|---:|
| fc | 1.22 s | 0.95 s |
| gg | 0.65 s | 0.50 s |
| bt | 0.43 s | 0.42 s |
| fk | 0.88 s | 0.79 s |

The existing defer, recovery, capture, and `recur` suites, together with
`records_direct_local_vector_reuse_across_recur`, cover the fallback
boundaries. `make check` passed. Item 10's per-instruction overhead remains
open for the single-dispatch rewrite.

#### Measurement record: global hashing and cold errors (2026-10-12)

The global environment is now a `platform::NameMap`, which hashes with FNV-1a
on hosted targets and stays a `BTreeMap` on freestanding ones. `Vm::error` and
`error_at` are `#[cold]` and `#[inline(never)]`. Interleaved A/B harness,
seven rounds, against the fast-exits commit:

| Workload | Pre-sweep | Before | After |
|---|---:|---:|---:|
| fc | 1.50 s | 0.95 s | 0.88 s |
| gg | 0.82 s | 0.51 s | 0.40 s |
| bt | 0.52 s | 0.41 s | 0.37 s |
| fk | 1.10 s | 0.79 s | 0.73 s |
| ap | 0.67 s | <0.01 s | <0.01 s |
| bt peak RSS | 68.7 MB | 52.6 MB | 52.5 MB |

`make bench-source` after the four sweep commits, with 15 samples, gave these
medians. CPython medians are from the same run; the pre-sweep Slug medians
were taken earlier the same day:

| Workload | Pre-sweep Slug | Slug | CPython | Slug / CPython |
|---|---:|---:|---:|---:|
| function-call | 34.312 ms | 20.376 ms | 27.221 ms | 0.75x |
| n-body | 14.416 ms | 9.214 ms | 22.898 ms | 0.40x |
| spectral-norm | 6.779 ms | 5.415 ms | 21.231 ms | 0.26x |
| binary-trees | 35.450 ms | 26.617 ms | 30.011 ms | 0.89x |
| fannkuch-redux | 117.653 ms | 80.314 ms | 31.917 ms | 2.52x |

`make check` passed. The release CLI binary is 32 bytes larger than before the
sweep.

#### Measurement record: wider source corpus (2026-10-12)

Before the dispatch-loop rewrite, the source corpus gained seven workloads
that the four landed commits were not tuned on (see
`docs/engineering/benchmarking.md`), and the spike's interleaved harness
became `make bench-ab`. Seven rounds, `master` (`a4ba29a`) against the four
sweep commits (`6d48f4a`):

| Workload | `master` | Sweep | Ratio |
|---|---:|---:|---:|
| function-call | 34.4 ms | 21.8 ms | 0.63x |
| n-body | 15.0 ms | 10.0 ms | 0.67x |
| typed-n-body | 14.8 ms | 9.7 ms | 0.66x |
| spectral-norm | 7.3 ms | 6.0 ms | 0.82x |
| typed-spectral-norm | 7.2 ms | 5.8 ms | 0.80x |
| binary-trees | 36.0 ms | 27.2 ms | 0.75x |
| fannkuch-redux | 115.9 ms | 81.4 ms | 0.70x |
| shared-append | 114.8 ms | 95.9 ms | 0.84x |
| higher-order | 335.7 ms | 60.2 ms | 0.18x |
| fib | 141.7 ms | 104.7 ms | 0.74x |
| defer-errors | 124.8 ms | 98.2 ms | 0.79x |
| word-frequency (hold-out) | 345.6 ms | 169.8 ms | 0.49x |
| string-building (hold-out) | 149.8 ms | 146.5 ms | 0.98x |
| expression-evaluator (hold-out) | 273.5 ms | 213.0 ms | 0.78x |

Geometric-mean ratio: tuned 0.65x, hold-out 0.72x. No workload regressed, so
the sweep generalizes beyond the workloads it was measured on. `higher-order`
gains most because `slug.std` `map` and `filter` build their results with
`acc :+ h` in `recur`, which now appends in place. `shared-append`, where the
move must not happen, still gains from the smaller `Value`. Only
`string-building` is flat: string concatenation was outside the sweep.

The same `make bench-source` run also shows how far the original corpus
understated the CPython gap. The original workloads range from 0.27x to 2.68x
CPython, but the new ones are 1.8x–6.0x: `string-building` 5.96x,
`word-frequency` 5.16x, `defer-errors` 2.83x, `expression-evaluator` 2.59x,
`higher-order` 2.21x, `fib` 1.96x, and `shared-append` 1.83x. `fib` against
`function-call` (0.81x) isolates ordinary call/return cost, which `recur`
loops bypass. Accept the dispatch-loop rewrite only on a `make bench-ab` run
whose hold-out geomean does not regress.

#### Measurement record: one packed dispatch loop (2026-10-12)

The rewrite landed in four steps, each accepted on its own `make bench-ab`
run against the previous step:

1. **One `PackedOpcode` match.** `execute_instruction` matches every opcode
   once and reads pooled metadata directly. The rich-`Op` fallback
   (`unpack_instruction` plus `execute_borrowed_span_op`, including every
   un-pooled arm that installation never emits) is gone, along with the
   `packed_direct_dispatches` and `rich_op_fallback_dispatches` metrics it
   needed. Large or rare operations live in `#[inline(never)]` helpers, and
   the rarest (global definition, overload combination, imports, struct
   schemas, tasks, `select`, scope cleanup) are also `#[cold]`. Tuned 0.95x,
   hold-out 0.98x, release binary 16.5 KB smaller. Unlike the spike's
   arm deletion, nothing regressed.
2. **No `span` parameters.** The 40 helpers whose `span: Option<&SourceSpan>`
   was always `None` lost it, about 600 call-site arguments in all. Only the
   native-call path, which can carry a host-supplied span, keeps one.
   Execution was unchanged (1.00x), as LLVM had already folded the constant.
3. **Inlined stack fast paths and a cached code slice.** A time profile of
   `fib` showed `pop_at` as a separate non-inlined call costing 13–17% of
   samples. `pop_at`, `pop_pair_at`, `peek_at`, `local_value`, and
   `take_local` are now `#[inline]`, with binding resolution and underflow in
   `#[cold]` helpers (tuned 0.95x, `fib` 0.86x). The dispatch loop then keeps
   the active chunk in a local, reloading it only when `frame_epoch` changes.
   `push_frame`, `pop_frame`, frame truncation and clearing, execution swaps,
   and `select` suspension bump the epoch. `next_instruction` is gone (tuned
   0.98x, hold-out 1.00x). The instruction pointer stays in the frame, since
   only jumps, `recur`, and cleanup write it.
4. **No owned `call`.** The root entrypoint call now goes through `call_at`
   after clearing `active_span`, so `main` still records no call site. The
   owned `call`, `bind_overload_arguments`, and `bind_call_arguments` twins
   are removed. Execution was unchanged.

Seven rounds, `5694f30` against the finished rewrite:

| Workload | Before | After | Ratio |
|---|---:|---:|---:|
| function-call | 22.9 ms | 19.6 ms | 0.85x |
| n-body | 10.7 ms | 9.6 ms | 0.90x |
| typed-n-body | 10.6 ms | 9.1 ms | 0.86x |
| spectral-norm | 6.3 ms | 5.8 ms | 0.91x |
| typed-spectral-norm | 6.4 ms | 5.8 ms | 0.90x |
| binary-trees | 27.8 ms | 25.6 ms | 0.92x |
| fannkuch-redux | 83.5 ms | 68.3 ms | 0.82x |
| shared-append | 98.6 ms | 96.1 ms | 0.98x |
| higher-order | 62.4 ms | 50.9 ms | 0.82x |
| fib | 109.4 ms | 91.2 ms | 0.83x |
| defer-errors | 101.6 ms | 81.7 ms | 0.80x |
| word-frequency (hold-out) | 187.1 ms | 170.2 ms | 0.91x |
| string-building (hold-out) | 151.2 ms | 152.4 ms | 1.01x |
| expression-evaluator (hold-out) | 223.2 ms | 193.0 ms | 0.86x |

Geometric-mean ratio: tuned 0.87x, hold-out 0.93x. `string-building` is
inside its spread; it is dominated by string concatenation, not dispatch. The
release binary fell from 1,859,200 to 1,842,608 bytes. `mod.rs` lost about
800 lines net. `make check` passed.

The same `fib` profile points at the next costs, all outside dispatch:
`Value` clone and drop are out-of-line calls; every call to a global function
hashes and compares its name (FNV plus `memcmp`, about 6–8% of `fib`), which
is the evidence item 7's compiler-resolved global slots was waiting for; and
`push_frame`/`pop_frame` swap the VM's `globals` `Rc` on every call.

With the span parameter gone, the `_at` suffix on VM helpers no longer meant
anything, so they were renamed without it: `call_at` is now `call`, `pop_at`
is `pop`, and so on. `current_waiter_at` became `blocking_waiter`, and the
pooled `import` and `select` wrappers were merged into the functions they
called. `error_at` keeps its name: it builds an error at the active span,
unlike `error`, which takes one explicitly.

#### Measurement record: cached global slots (2026-10-12)

A global environment is now a `GlobalTable`: values in definition order
behind a name→slot index. Nothing ever removes a global, and redefinition
replaces a value in place, so a slot stays valid for the table's lifetime.

Slots are resolved at run time, not assigned by the compiler. One
environment holds names from several sources: host builtins, native
modules, `slug.builtin`, imports, and every REPL submission. A program can
also run against more than one environment (interactive overlays, a
spawned task's copy). So a slot is only meaningful for one (program,
environment) pair, and compile-time IDs would need a link step at every
install, import, and overlay. Instead each `Closure` carries `global_slots`,
one `Cell<u32>` per global name of its program, filled on the name's first
read. `MakeClosure` and function constants share the creating closure's
table, since they have the same program and environment. A closure rebound
to another environment gets a fresh one, and the host-built root closure has
none and reads by name. `GetGlobal` reaches the table through the active
frame's closure, so calls pay nothing extra. A cached read is one bounds
check and one indexed clone, and an initialized module binding cell is read
through directly.

Seven rounds against `e0b7a1f`: tuned 0.97x, hold-out 0.97x. Calls through
globals gain most: `function-call` 0.89x, `fib` 0.93x, `binary-trees`
0.93x, and the hold-out `expression-evaluator` 0.91x. Numeric loops that
read no globals are unchanged. `word-frequency` measured 1.01x–1.03x over
three runs, inside its 5–9% spread. Its time profile is the same for both
builds: about 73% is `Value::eq` and `memcmp` from linear key scans in its
509-entry map. So the residual is layout or noise, not global reads, and
that linear scan is the real reason it runs 5x slower than CPython. It
belongs to item 7's last bullet on map representation. `make check` passed.

#### Measurement record: in-place string append (2026-10-13)

`string-building` ran at 5.5x CPython, and its time quadrupled when its
iteration count doubled. `text + line` copied the whole accumulated string
twice: `+` formatted into a `String`, then copied that into a new `Rc<str>`,
because a `str` cannot grow. A string is now an opaque `Str` behind
`Value::Str`, holding an `Rc<String>`, so `+` appends to a sole owner's
buffer in place. Move-on-last-read already makes an accumulator a sole
owner. A shared string is copied once into a buffer with room for the
appended text. `Rc<String>` costs a second allocation per string. That cost
did not register, even in the string-heavy `word-frequency`, because the
old path had a copy of its own. `string-building` moved to the tuned group
for this change, and `text-wrap`, which wraps a paragraph with indexing,
interpolation, and concatenation, replaced it as a hold-out.

Seven interleaved rounds against `b669666`:

| Workload | Before | After | Ratio |
|---|---:|---:|---:|
| string-building | 143.2 ms | 15.0 ms | 0.11x |
| word-frequency | 35.2 ms | 34.7 ms | 0.99x |
| text-wrap (hold-out) | 113.6 ms | 87.0 ms | 0.77x |
| expression-evaluator (hold-out) | 170.4 ms | 168.1 ms | 0.99x |

Every other workload is within its spread: tuned geomean 0.84x, hold-out
0.91x. Encapsulating `Str` alone took `string-building` to 0.50x by removing
the second copy, and the in-place append took it the rest of the way.
`string-building` is now 0.57x CPython, and 20,000 to 160,000 appends scale
linearly.

#### Measurement record: call path and scope elision (2026-10-13)

A time profile of `fib` put about 29% of its samples in call and return
bookkeeping. Four changes address it:

- An exact positional call moves its arguments from the operand stack into
  the callee's locals instead of cloning them. Live module bindings are the
  exception: they still need resolution, so those calls take the general
  path. Besides saving a clone and a drop per argument, a collection passed
  as an argument is now the callee's sole copy, so the callee can update it
  in place.
- `push_frame` and `pop_frame` replace the VM's global-environment
  reference only when the environment changes.
- The dispatch loop keeps the active program's reference across calls and
  returns within one program instead of cloning it on every frame change.
- The compiler emits `EnterScope`/`LeaveScope` only for a block that
  directly contains a `defer`. A block's runtime scope exists only to collect
  deferred work, and a `defer` belongs to its innermost enclosing block.
  `fib`'s recursive path falls from 19 instructions to 17.

Seven interleaved rounds against `ced94d3`: `fib` 0.93x, `function-call`
0.95x, `defer-errors` 0.97x, and the hold-out `graph-search` 0.66x.
`graph-search` passes its visited map to a helper that extends it, which
previously copied the map. Every other workload is within its spread: tuned
geomean 0.98x, hold-out 0.87x. `make check` passed.

What remains in `fib` is spread across dispatch, operand-stack pops, and
out-of-line `Value` clones and drops, each a few percent. Further gains
need fewer instructions per operation, such as a jump that pops its
condition, or cheaper ones, such as the contiguous local-slot arena from item
7.

#### Measurement record: fewer instructions per operation (2026-10-13)

A temporary opcode counter over the tuned corpus, with every workload
weighted equally, showed where dispatches go. `GetLocal` + `Constant` started
12.8% of all instruction pairs, mostly ahead of `Equal`, `Subtract`, `Add`,
and their `num` forms. That is the shape of every `recur` loop's test and
step. `JumpIfFalse` + `Pop` was another 7%: every conditional left its test
on the stack, and both branches popped it. Two compiler changes remove those
dispatches:

- `JumpIfFalsePop` consumes its condition. `if`, match cases and guards, and
  destructuring declarations use it, so neither branch pops. The match-guard
  failure path also loses its separate cleanup jump.
- The compiler fuses `GetLocal(slot)`, a value `Constant`, and one of fifteen
  operators into `LocalConstantBinary { slot, constant, operator }`. The
  operators are `+ - * / %` in generic and `num` forms, `==`, and `<`/`>` in
  generic and `num` forms. It evaluates the same operator functions and
  reports errors at the same span. The liveness pass treats it as a local
  read and sets a move bit in its operand when that read is the last, so
  `text + "ab"` in a `recur` loop still appends in place. The compiler fuses
  only when no patched jump lands on the constant or operator.

The compiler already knows types: when both operands are `num` it emits the
`num` operator, and a fused instruction carries it. The counter also showed
that generic `Add`, `Subtract`, and `Equal` run about twice as often as their
`num` forms, because inference rarely proves an unannotated `recur`
parameter is a number. Better inference is the next type-driven
opportunity.

Seven interleaved rounds against `4ca5d1d`:

| Workload | Before | After | Ratio |
|---|---:|---:|---:|
| fib | 77.3 ms | 55.8 ms | 0.72x |
| function-call | 17.0 ms | 13.4 ms | 0.79x |
| typed-n-body | 9.0 ms | 7.3 ms | 0.81x |
| n-body | 9.6 ms | 8.1 ms | 0.84x |
| binary-trees | 23.7 ms | 21.6 ms | 0.91x |
| text-wrap (hold-out) | 88.1 ms | 81.0 ms | 0.92x |

Tuned geomean 0.90x, hold-out 0.96x. No workload regressed beyond its
spread. `spectral-norm` read 1.03x with an 8-14% spread. `JumpIfFalsePop`
alone measured 0.98x; fusion accounts for the rest. `make check` passed.

#### Measurement record: higher-order calls and pattern bindings (2026-10-13)

Before working on `recur`-parameter inference, an upper bound was taken by
annotating every parameter as `num` in scaled copies of four workloads, with
the same binary. `function-call` and `word-frequency` were unchanged within
noise. `n-body` and `spectral-norm` improved about 5%. A `num` operator still
distinguishes integers from floats at run time, and a generic operator tests
the integer case first, so a proven `num` saves almost nothing per
operation. Inference was deferred until the VM can exploit known types.

Higher-order code had larger costs:

- A pipeline call `value /> callee(arguments)` with only positional
  arguments swaps `value` and `callee` in place and takes the positional call
  path, instead of rebuilding the stack with two temporary vectors and binding
  generically. Over 2,000,000 calls, `n /> f()` went from 0.25 s to 0.22 s;
  `f(n)` takes 0.21 s. The pipeline path calls `call_positional`'s parts
  rather than `call_positional` itself. A second caller of that function made
  `fib` 2% slower on repeated interleaved runs; calling the parts measured
  1.00x.
- The positional-call and in-place `recur` fast paths now accept a function
  with defaults when a call supplies every parameter positionally. Only a
  variadic parameter still needs generic binding. `slug.std`'s `map` and
  `filter` declare `acc = []`, so every iteration took the generic path,
  which allocated argument vectors and a provided-argument bitmap.
- `try_match` lets the pattern matcher push bindings straight onto the
  operand stack rather than into a fresh vector that was then copied there.

A profile of `apply(fn(x) { x + 1 }, n)` showed creating the closure itself
is cheap (under 5%); the cost is the second call per iteration. Closures
compare by identity, so a capture-free function literal cannot be shared
between evaluations.

Seven interleaved rounds against `905f718`: `higher-order` 0.82x,
`fannkuch-redux` 0.88x, `word-frequency` 0.93x, `binary-trees` 0.95x, and
the hold-out `expression-evaluator` 0.96x. Tuned geomean 0.96x, hold-out
0.98x, and no workload slower. `make check` passed.

## Cached string positions

Slug string positions count Unicode scalar values, and every `text[i]`
counted the whole string to bound the index, then walked to position `i`;
`len(text)` and slicing also counted it. A loop over a string's characters was
quadratic: a JSON parser written the obvious way took 3.72 s on a 130 KB
document. Each string now keeps its scalar count, updated as `+` appends in
place, so `len` is constant-time. An all-ASCII string, whose scalar and byte
positions agree, indexes and slices in constant time. Other strings build a
table of every 64th scalar's byte offset on first positional access, so a
lookup scans at most 64 characters; appending discards the table. A step-1
slice copies only its range rather than collecting every character.

The JSON parser fell from 3.72 s to 0.18 s on the 130 KB document and now
scales linearly. Seven interleaved rounds against `a218e85`: tuned geomean
1.00x and hold-out 0.97x, with `text-wrap` (hold-out) 0.93x, no workload
slower, and `string-building` peak memory 6.2 MB to 4.6 MB. `make check`
passed.

## Real programs as workloads, and step-1 `bytes` slices

VM work paused on 2026-10-13 so that real programs could choose the next
targets. Two now exist: the Space Invaders and HTTP server references from the
agent evaluation projects. Time profiles (Instruments, on a release build with
symbols kept) of each:

- Invaders, 20,000 headless frames: 3.14 s, 157 us a frame. Slicing was 24%
  of the samples: a `bytes` slice collected every index into a `Vec<usize>`,
  growing it one push at a time, then copied byte by byte. The game builds
  video RAM from `vram[a:b]` pieces. The rest is the usual interpreter
  spread; calls 16%, the arcade clutch's `frame` 7%.
- The HTTP server under keep-alive load: about 8,600 requests a second for
  `/hello` and 5,400 for an echo route, with 8 connections. The profile is
  flat. Native calls cost about 8%, of which the native work is about 3%: each
  call clones its arguments into a vector, drops the originals, and sweeps
  every tracked native resource in `NativeResourceRegistry::register`.

The source corpus gains three Slug-only workloads, copied from the eval
references so that later edits there do not change them: `invaders-game`
(7,300 frames of the `bot-long-1` inputs through `game.tick`, no clutch),
`http-server` (the reference module serving 4,228 requests to four keep-alive
clients in the same program), and the hold-out `tiny-interpreter` (the Tiny
reference running a small program), whose timing was first seen in the final
run below. The first two were profiled, so they are tuned.

A step-1 `bytes` slice now copies its range directly. Seven interleaved
rounds against `b4c0ce2`: `invaders-game` 0.72x (1031.7 to 742.1 ms), every
other workload 0.99-1.03x, tuned geomean 0.98x, hold-out 1.01x.

Next candidates from these profiles: step > 1 list and `bytes` slices still
collect an index vector; native calls could move their arguments and sweep
resources only when a call returns some; calls remain the largest share in
both programs (local-slot arena, item 4 of the paused list).

## Native calls read their arguments from the stack

The HTTP server's profile put native calls at about 18% of its time, against
about 4% for the natives' own work. Each call cloned its arguments into a new
vector, dropped that vector, and truncated the stack. Then
`NativeResourceRegistry::register` swept every tracked resource, even though
most calls (`len`, string functions) create none.

`Vm::call` now resolves any binding among the arguments in place and passes the
natives a slice of the operand stack. The stack is set aside for the call,
since invoking a native never touches it. `register` returns at once when a
call created no resources. Otherwise it drops dead entries only when the list
has doubled since the last compaction.

Seven interleaved rounds against `57c64d8`: `http-server` 0.94x, `text-wrap`
(hold-out) 0.90x, `invaders-game` 0.98x, tuned geomean 1.00x, hold-out
0.97x. `shared-append` measured 1.08x over 15 rounds, but it spends 87% of
its time cloning and dropping list elements, with one `len` call a step.
Builds of both revisions with symbols kept (`strip = "none"`,
line tables) ran its 30,000-step variant in 1339 and 1338 ms, so the
difference is code layout in the stripped binaries, not the change.

## Stepped slices select positions without an index vector

A list or `bytes` slice with a step above 1 still collected every selected
index into a vector, as step-1 `bytes` slices did before. It now walks the
range with `step_by`, so the result is allocated once at its exact size. The
loop's overflow check is gone with it. It made `xs[3::9223372036854775807]`
fail with "list slice step is too large", although the specification allows
any positive step; lists and `bytes` now select only the start, as strings
already did.

A microbenchmark of 3,000 `bytes[::2]` slices of 7,168 bytes and 3,000
`list[1::3]` slices of 4,096 elements fell from 37.2 to 23.4 ms (nine
interleaved runs against `4c329a6`). No source workload uses stepped slices.
Seven interleaved rounds against `4c329a6`: every workload inside its spread,
tuned geomean 1.01x, hold-out 1.00x.

## Map field lookups remember where they found their key

A Crawl solution written by an agent ran `bot-106` in 42 s against a 40 s
limit; the reference takes 9.9 s. It keeps its game state in maps: `g` has
21 keys and `g.player` 16, below the 32 entries at which a map builds a hash
index, so `g.player.x` scans about 18 keys. Each comparison went through
`Value::eq` to a text comparison, because no two string constants shared an
allocation, not even within one chunk. Key search was 9.3% of the run.

Indexing every map (a threshold of 0) measured 1.00x: the comparisons fell
from 12% to 4%, but hashing each lookup's key with the randomly keyed SipHash
cost 5.5%. Hashing would pay only with each string's hash stored once, which
needs one seed per process rather than per map; that remains an option for
large maps and runtime keys.

Two changes instead:

- `Vm::install` makes equal string constants share one allocation across the
  program, and `Str::eq` checks for the same pointer before comparing text.
  A map key built from a literal and a lookup by a constant then usually
  match by pointer.
- Each compiled chunk keeps one hint per constant, the entry position where a
  `GetIndexConstant` with that key last found it. Lowering gives each
  occurrence of a key its own constant, so this is one hint per lookup site.
  The lookup checks the hinted entry first and, when its key differs, falls
  back to the full lookup and updates the hint.

On `bot-106` (three interleaved runs, symbolized builds): sharing constants
alone 0.967x, both 0.894x (42.93 to 38.38 s), with identical final state. The
same hint for struct fields measured 0.960x on a loop of nothing but struct
field reads and 1.00x on the Crawl reference, so it was dropped; resolving
struct field positions at compile time, when the type is known, is the
better option if struct access ever shows in a profile.

`crawl-game` (the agent's solution playing the first 30 `bot-106` commands)
joins the tuned real programs. Seven interleaved rounds against `1b4569d`:
`crawl-game` 0.92x (912.0 to 839.1 ms), `tiny-interpreter` (hold-out) 0.94x,
every other workload 0.97-1.02x within its spread; tuned geomean 0.99x,
hold-out 0.98x.

## Second look at suggested optimizations (2026-10-24)

A batch of suggested optimizations was checked against the real-program
workloads, using counters from a `metrics` build of `slug`
(`SLUG_DUMP_METRICS`, see `docs/engineering/benchmarking.md`) before
building anything.

- Updating a uniquely owned list, `bytes`, map, or struct in place instead
  of unwrapping and rewrapping its `Rc`. The inner buffer was already
  reused; only the `Rc` allocation is saved. Prototyped: `invaders-game`
  (1.1M unique-owner updates) 0.98x, every other workload within its spread.
  Not kept.
- A binder that writes generic call arguments straight into locals. Exact
  positional calls are 94.5-99.99% of calls (`crawl-game` 253 generic of
  2.9M, `invaders-game` 3%, `http-server` 5.5%), so the upper bound is below
  1%. Not built.
- Checking a selected call's identity without building its runtime
  signature (`callable_signature` clones the identity and collects the
  parameter shape on every `CallSelected` call). `function-call` 0.94x,
  everything else within spread. Kept, as simpler code as well as faster.
- A contiguous local-slot arena: the earlier upper bound of 1-2% stands.
- Closure-aware last-read analysis: kept, below.

The last-read analysis treated every local as live at each `MakeClosure`, so
no read before a closure in the same pass could move. A loop that appends to
its accumulator and then creates a closure copies the whole list on every
iteration:

```slug
val build = fn(remaining, acc) {
    if (remaining == 0) { len(acc) } else {
        val next = acc :+ remaining
        val scale = fn(x) { x * remaining }
        recur(remaining - 1, next :+ scale(2))
    }
}
```

At 20,000 iterations it copied 400M elements and ran in 1.20 s. The analysis
now reads the closure's capture list and keeps only its captured local slots
live (a missing list still keeps every slot live): 0 elements copied, 0.02 s.
No benchmark workload has this shape. Seven interleaved rounds against
`ae51f93`: every workload 0.97-1.03x within its spread, tuned and hold-out
geomean 1.00x.

The tuned workload `closure-accumulate` now covers this shape: each step
appends to its accumulator and then filters and reduces with closures.
Against `ae51f93` (seven interleaved rounds): 648.1 to 70.5 ms (0.11x);
against CPython 1.87x.

## Statements push no discarded `nil` (2026-10-24)

An opcode-pair counter over the tuned workloads, taken to bound
compare-and-branch fusion, showed `Nil` followed by `Pop` at 8.9% of
`defer-errors`' pairs, 5.7% of `word-frequency`'s, and 5.1% of
`http-server`'s. Recording the source site of each such `Nil` found two
shapes: a declaration or `defer` in statement position, whose `nil` value
the block popped at once, and an `if` without `else` in statement position,
whose false path pushed `nil` only to pop it, and whose true path jumped over
that `nil`.

- `State::emit` drops a trailing `Nil` instead of emitting a `Pop`, unless a
  jump lands on the `Pop`; such a jump arrives with a value of its own.
- Every non-final item of a block, a function body, or the top level is
  compiled as a statement. An `if` without `else` there lowers to its
  condition, a `JumpIfFalsePop` past the branch, the branch, and one `Pop`.

Instructions dispatched: `defer-errors` -17.9%, `word-frequency` -11.4%,
`http-server` -10.1%, `string-building` -7.8%, `invaders-game` -5.3%,
`crawl-game` -3.4%, with identical output. Seven interleaved rounds against
`19b72be` (a noisy run, spreads up to 31% on the smallest workloads):
`http-server` and `defer-errors` 0.96x, `invaders-game` 0.98x, everything
else within its spread; tuned geomean 0.99x, hold-out 1.00x. The removed
instructions are the cheapest the VM has, so `word-frequency` held at 1.00x.

## A local `val` binds without a pattern match (2026-10-24)

While testing the statement change, a plain `val y = x + 1` in a function
turned out to lower through the general pattern matcher: `TryMatch`,
`JumpIfFalsePop`, `SetLocal`, `Jump`, plus a failure path of `Pop` and
`MatchFailure` that a name can never reach. A name always matches, so a
local one now lowers to `SetLocal` alone, which also skips the match's clone
of the value. `SetLocal` resolves a module binding as it pops, as the match
did, so `val early = a.from_a` still fails at the declaration when the
binding is uninitialized. A top-level name keeps the match: `DefineGlobal`
stores a binding unresolved, and top-level declarations run once.

Instructions dispatched, against the statement change: `word-frequency`
-19.3%, `string-building` -12.8%, `invaders-game` -7.0%, `http-server` -4.0%,
`crawl-game` -2.3%. `higher-order` and `binary-trees` barely move: their
`TryMatch` share is refutable `match` cases. Seven interleaved rounds against
`0236431`: `word-frequency` 0.92x, `invaders-game` 0.95x, `string-building`
and `function-call` 0.96x, `http-server` 0.97x, `crawl-game` 0.98x, with
hold-outs `tiny-interpreter` 0.95x and `text-wrap` 0.98x; tuned and hold-out
geomean 0.98x, no workload slower beyond its spread.

## Match cases test their subject in place (2026-10-25)

Each `match` case lowered to `Duplicate`, its pattern operands, `TryMatch`,
and `JumpIfFalsePop`. On failure `TryMatch` pushed one `nil` per binding
for the case's failure path to pop. A new `MatchCase { pattern, operands,
target }` instruction (packed as pattern, target, operand count; the binding
count comes from the pattern) pops the operands, matches the value under
them without consuming it, and on success pushes the bindings above it. On
failure it pushes nothing and jumps to `target`, the next case. The case
loses its `Duplicate`, its branch, and its failure `Pop`s, and the subject
is matched by move rather than through a clone.

The verifier now gives each successor its own stack height: a failed match
reaches its target with only the subject, while the next instruction has
the bindings too. Last-read analysis treats the target as a successor.
Destructuring declarations keep `TryMatch`, whose failure path ends in
`MatchFailure` and so gains nothing.

Instructions dispatched, against the local-`val` change: `higher-order`
-15.1%, `binary-trees` and `fannkuch-redux` -13.6%, `crawl-game` -3.6%,
`invaders-game` -2.4%, `http-server` -1.2%. Seven interleaved rounds against
`60bb8ce`: `binary-trees` and `higher-order` 0.95x, `fannkuch-redux` 0.97x,
`http-server` 0.98x, with hold-outs `expression-evaluator` and
`tiny-interpreter` 0.93x; `shared-append`, which has no `match`, read 1.02x
against a 1-2% spread. Tuned geomean 0.98x, hold-out 0.96x.

## Conditions compile to branches (2026-10-25)

A pair-count survey after `MatchCase` found conditions computed as values
and then tested: `if (a && b)` kept `a` with `JumpIfFalse` and popped it on
the true path, and `if (!c)`, `if (a != b)`, `a >= b`, and `a <= b` ran a
`Not` before the branch. Together about 7.5% of `invaders-game`'s
dispatches, 5.3% of `crawl-game`'s, and 3.4% of `http-server`'s.

The compiler now lowers every `if` condition (value, tail, and statement
forms) and every match guard through `branch`, which returns the jumps a
condition takes when its truthiness equals a given value. `&&` and `||`
become chained jumps, `!` flips which truthiness jumps, and `!=`, `>=`, and
`<=` branch on `==`, `<`, and `>` themselves. An `if` whose whole condition
is negated places its `else` branch first, so the negation costs nothing; a
negation inside `&&` or `||` that must jump on a truthy value uses a
`JumpIfFalsePop` over a `Jump`, which is never more work than the `Not` it
replaces. No instruction was added. A test runs 19 conditions in five `if`
forms and as a guard and checks each against the condition computed as a
value.

Instructions dispatched, against `bd8e484`: `invaders-game` -4.7%,
`http-server` -2.9%, `crawl-game` -0.9%. Crawl's remaining shapes are
`&&` chains returned as values by predicates (`inside`, `visible`, `free`),
which keep the value lowering; when every operand is a comparison or a `!`
the result is a bool, and a branch form pushing `true` or `false` would
remove one `Pop` per operand. Seven interleaved rounds: `invaders-game` and
`http-server` 0.98x, `graph-search` (hold-out) 0.98x, `crawl-game` 1.01x
within a 1% spread (1.00x on a 15-round rerun), everything else within
spread; tuned geomean 1.00x, hold-out 0.99x.

### Rejected: boolean `&&` and `||` values as branches

The follow-up lowered a value-context `&&` or `||` to jumps when its left
operand is always a boolean (a comparison, a `!`, or a nested `&&`/`||` of
those) and is negated or itself a `&&`/`||`; the deciding path pushed `true`
or `false`. A plain comparison on the left kept the old lowering, which
leaves its value with one fewer instruction on the short-circuit path.
Instructions dispatched, against `c42d53c`: `crawl-game` -2.3%,
`http-server` -2.1%, everything else under 0.1%. Time was 1.00x for every
real program on seven and on fifteen interleaved rounds (tuned 1.00x,
hold-out 0.99x): the removed `Pop` and `Not` are the cheapest instructions,
and each path adds a `Jump` or a constant. Not kept.

## Calls read module functions by name (2026-10-25)

The pair-count survey's third target was a call of a module-level function:
`GetGlobal`, the arguments, `CallPositional`. It was 13% of `fib`'s
dispatches, 11% of `function-call`'s, and 10.5% of `binary-trees`'s. The new
`CallGlobal` (appended; `a` is the global name, `b` the argument count) runs
after the arguments and reads the name itself. An exact positional closure
call moves the arguments into the frame with no callee on the stack, so the
frame's stack base is the first argument. Any other callee is pushed and
swapped down under the arguments and finishes as `CallPositional`.

Reading the callee after its arguments is the same only when the arguments
cannot rebind it. The compiler emits `CallGlobal` only when every argument
is a literal, name, interpolation, list, index, or built-in operator, which
run no Slug code. A call such as `g(g(n))` keeps the old shape for its outer
call. Only one ordering can differ: when the name is uninitialized and an
argument also fails, the argument's error is reported first. The callee
must also be a function the module declares at top level (`val f = fn`).
Natives such as `len` keep `CallPositional`, which calls them directly. Sent
through `CallGlobal`, they made `text-wrap` and `http-server` 1.03x.

The VM side was sensitive to code layout. Dispatch counts fell in every
variant, but time did not:

- Sharing the frame entry and inserting the callee with `Vec::insert` made
  `fib` 0.92x but `crawl-game` 1.02x. A profile showed `global_value`,
  `call_positional`, `call`, and `binary` called out of line from the
  dispatch loop, where they had been inlined.
- Inserting the callee and calling the unchanged `call_positional` made
  `fib` 1.07x: the `memmove` cost more than the dispatch saved.
- The kept form keeps one call site for `call_positional`, which the
  `CallPositional` and `CallGlobal` arms share. `call_global` is
  `#[inline(never)]`. `global_value` and the shared
  `enter_positional_closure` are `#[inline(always)]`.

Instructions dispatched, against `c42d53c`: `fib` -13.3%, `function-call`
-11.1%, `binary-trees` -10.5%, `defer-errors` -6.1%, `string-building` and
`word-frequency` -4.9% and -4.0%, real programs -0.5% to -1.6%. Seven
interleaved rounds, twice: `function-call` 0.91-0.94x, `fib` 0.92-0.93x,
`binary-trees` and `defer-errors` 0.93-0.95x, `closure-accumulate` 0.97x,
`crawl-game` 0.98-0.99x, everything else within spread. Tuned 0.98x,
hold-out 0.99x both times.

## Constant right operands fuse with computed left ones (2026-10-25)

`LocalConstantBinary` fuses `x - 1` only when the left operand is a local.
The pair survey found `Constant` followed by a fusable operator on a
computed left operand (`buffer[i] == 10`, `g.player.blind > 0`) in nearly
every workload: at least 4.6% of `invaders-game`'s dispatches, 3.4% of
`crawl-game`'s, and 6.6% of `spectral-norm`'s. The survey kept only each
workload's top pairs, so these are lower bounds.

`ConstantBinary` (appended; `b` is the constant, `c` the operator code)
pops the left operand and applies the operator with the constant on the
right. `State::emit` tries it after the local fusion. A jump may land on
the constant, as at the end of `(if c { a } else { b }) - 2`, because the
fused instruction takes its place and the jump arrives with the left
operand on the stack. It shares the `LocalConstantBinary` dispatch arm so
that `binary_values` keeps one call site in the loop (see the `CallGlobal`
layout notes above). It applies the same operators: the bitwise
operators are not fusable yet, so `invaders-game`'s `& 0xFF` (1.6% of
dispatches) still runs `Constant`, `BitAnd`.

Instructions dispatched, against `1ddbdd4`: `spectral-norm` -6.6%,
`defer-errors` -6.5%, `string-building` -5.1%, `crawl-game` -3.7%,
`invaders-game` -3.5%, `http-server` -2.7%, hold-outs -1.4% to -5.0%.
Seven interleaved rounds: `invaders-game` and `http-server` 0.97x,
`crawl-game` 0.98x, hold-outs 0.97-0.99x, tuned 0.99x, hold-out 0.98x. On
fifteen rounds: `crawl-game` and `http-server` 0.96x, `invaders-game` 0.98x.
The two `spectral-norm` variants read 0.98x and 1.03x within 7-9% spreads;
they run in 7 ms, mostly startup.

### Bitwise operators fuse too

`BinaryOperator` gained `BitAnd`, `BitOr`, `BitXor`, `ShiftLeft`, and
`ShiftRight`, appended so existing operator codes are unchanged. Both
`LocalConstantBinary` and `ConstantBinary` apply them through the shared
`bitwise` and `shift` helpers, so errors match the standalone instructions.
Only `invaders-game` uses them with constants: -2.8% of its dispatches.
Fifteen interleaved rounds against `13c58c9`: `invaders-game` 0.97x, then
0.96x on a second run. `http-server` read 1.02x, then 1.00x on a rerun, and
its instruction count is unchanged. Everything else was within spread;
tuned and hold-out geomeans 1.00x.

## Allocator and shared-list copies (2026-10-25)

The desktop executable uses mimalloc (see
[Use mimalloc in the desktop executable](../decisions/2026-10-25-desktop-allocator.md)).
Profile-guided builds against `90a47cd`: tuned geomean 0.92x, hold-out
0.89x, `shared-append` 1.24x.

`shared-append` appends to a list whose previous version stays live, so
`List::append` clones the shared vector at its exact length and pushes. The
push grows the block. The macOS allocator extends a large block in place;
mimalloc copies it, so each step copies the list twice. Copying once into a
buffer with room for the value did not recover it. Under PGO, the copy loop
alone decides the time: `Vec::clone` ran 1.0x, `extend_from_slice` 1.18x,
and a push loop 1.39x against the double copy. All three clone each 24-byte
value through the tag's jump table and increment heap reference counts, so
no safe single-copy loop beats the one `Vec::clone` is compiled to.

The fix is to not copy. A list whose range ends where its storage ends is
the storage's tip: no other list sees the elements past it. Appending to a
tip could push into the shared storage, because every other list keeps its
own range. That is O(1) amortized for `shared-append`'s shape and keeps
persistent semantics. It needs the storage to grow while shared, which
`Rc<Vec<Value>>` cannot do without `unsafe`, so it belongs with the
persistent-list representation work rather than a local change.

## Python baseline: CPython 3.15 (2026-10-25)

The `Slug / Python` ratios so far were measured against the macOS system
CPython 3.9.6 and included process startup. CPython 3.11 through 3.15 made
the interpreter much faster, and every source workload is short enough for
startup to weigh heavily. The source runner now times a `startup` program
pair and also reports each ratio with each runtime's `startup` median
subtracted ("less startup"). It leaves the ratio out when either side does
under 2 ms of work.

Five Python twins (`string-building`, `word-frequency`, `text-wrap`,
`graph-search`, and `expression-evaluator`) ran their loops at module level.
That made every variable a dictionary lookup, and in CPython 3.15 it made
`text += ...` on a module-level string quadratic: `string-building` took
49 ms there and 2.2 ms inside a function. Their Slug versions run inside
`main`, so the twins now do too. This changes only the reference side.

Slug `439f5f4` (profile-guided, mimalloc) against python-build-standalone's
CPython 3.15.1 (PGO, LTO, tail-call interpreter) and the system 3.9.6, 15
samples each:

| workload | Slug ms | 3.15 ms | whole | less startup | 3.9 less startup |
|---|---:|---:|---:|---:|---:|
| startup | 3.0 | 10.8 | 0.28x | - | - |
| function-call | 10.5 | 13.3 | 0.79x | 3.01x | 0.98x |
| n-body | 5.7 | 12.3 | 0.47x | - | 0.90x |
| typed-n-body | 5.9 | 12.2 | 0.48x | - | 1.18x |
| spectral-norm | 4.2 | 11.6 | 0.36x | - | - |
| typed-spectral-norm | 4.2 | 11.6 | 0.36x | - | - |
| binary-trees | 14.6 | 15.1 | 0.97x | 2.74x | 1.13x |
| fannkuch-redux | 34.2 | 17.8 | 1.92x | 4.45x | 2.57x |
| shared-append | 59.0 | 58.2 | 1.02x | 1.18x | 1.68x |
| higher-order | 31.1 | 16.6 | 1.88x | 4.91x | 3.09x |
| closure-accumulate | 46.7 | 21.0 | 2.23x | 4.32x | 2.54x |
| fib | 40.3 | 21.4 | 1.88x | 3.52x | 1.07x |
| defer-errors | 41.1 | 20.4 | 2.01x | 3.97x | 2.36x |
| word-frequency | 18.6 | 17.1 | 1.09x | 2.50x | 1.23x |
| string-building | 8.3 | 14.2 | 0.58x | 1.56x | 1.10x |
| expression-evaluator (hold-out) | 99.2 | 36.9 | 2.69x | 3.69x | 1.56x |
| graph-search (hold-out) | 10.7 | 13.6 | 0.78x | 2.75x | 2.12x |
| text-wrap (hold-out) | 44.1 | 18.1 | 2.43x | 5.63x | 2.49x |

Findings:

- Slug starts in 3.0 ms and CPython 3.15 in 10.8 ms. That alone wins every
  short program as a whole process, and it is a real advantage for scripts
  and tools.
- With startup removed, Slug is slower than CPython 3.15 on every workload
  that does enough work to measure: geometric mean 3.4x, against 1.7x for
  3.9. The workloads Slug wins as whole processes win on startup alone.
- The numeric workloads are too short to compare: CPython 3.15 does about
  1.5 ms of work in `n-body` and Slug about 2.7 ms. Scale them before
  claiming anything about numeric code.
- The largest gaps are calls and closures: `higher-order` 4.9x,
  `closure-accumulate` 4.3x, `fib` 3.5x, `function-call` 3.0x. They were
  near parity with 3.9, which had no specializing interpreter and allocated
  frames on the heap. CPython 3.11+ pushes frames inline in a contiguous
  stack and specializes calls to Python functions. Per-call cost, not just
  per-instruction dispatch, is what Stage 7 must measure.
- `shared-append` (1.18x) is the closest, because both runtimes copy the list
  on every step.

## Stage 7 counting experiment (2026-10-25)

Before building a register prototype, a counting build estimated how many
dispatches a register VM would execute for the same programs. It recorded
how often each instruction ran, then simulated each executed chunk's operand
stack. Each stack slot was a register reference (a local, or a temporary in
its own register above the locals) or a constant operand. Under that model:

- Loads of locals and constants, `Pop`, `Duplicate`, and `SetLocal` of a
  freshly computed value cost nothing.
- Every other instruction costs one dispatch, plus one copy for each
  operand a register machine would have to move:
  - call arguments, which must sit in consecutive registers that become the
    callee's frame;
  - values on the stack at a jump to a join, which must land in the same
    register on every path;
  - a stored local that a value still on the stack reads;
  - a `recur` argument whose parameter a later argument still reads.
- Collection constructors and interpolation take any registers ("operand
  lists"). Making them consecutive as well, as Lua does, adds under 1% on
  the real programs and up to 13% on `higher-order` and
  `closure-accumulate`.

Compare-and-branch fusion is left out of both sides, because the stack VM
could adopt it too. It would remove 4% to 11% of dispatches from the real
programs, and 12% to 15% from `fib` and `n-body`.

The experiment ran on `db8d968`. The patch was not committed. Time per
instruction is the profile-guided build's median from the CPython 3.15
report, less startup, divided by the stack dispatches:

| workload | stack dispatches | register dispatches | of which copies | ns per instruction |
|---|---:|---:|---:|---:|
| invaders-game | 48.3M | 79% | 5% | 9.9 |
| crawl-game | 54.7M | 80% | 9% | 10.8 |
| http-server | 40.6M | 80% | 6% | 11.8 |
| tiny-interpreter (hold-out) | 23.3M | 78% | 12% | 10.9 |
| expression-evaluator (hold-out) | 7.9M | 73% | 17% | 12.2 |
| fib | 4.1M | 100% | 8% | 9.0 |
| function-call | 0.8M | 100% | 13% | 9.3 |
| n-body | 0.4M | 75% | 0% | 6.8 |
| fannkuch-redux | 3.4M | 65% | 17% | 9.2 |
| higher-order | 2.6M | 62% | 14% | 11.0 |
| closure-accumulate | 3.7M | 60% | 14% | 11.8 |
| defer-errors | 2.9M | 92% | 18% | 13.3 |
| shared-append | 0.1M | 92% | 31% | 538 |

Findings:

- A register VM would execute about 80% of today's dispatches on the real
  programs. The literature's ~45% reduction for stack-to-register
  translation started from a plain JVM stack machine. This one already fuses
  the commonest local and constant operand patterns, which took much of that
  saving.
- Calls gain nothing. A call's arguments must be copied into the callee's
  window either way: the stack VM's `GetLocal` becomes the register VM's
  `MOVE`. `fib` and `function-call` run the same number of dispatches, and
  `recur` adds copies where a later argument reads a parameter.
- Slug spends 7 to 13 ns per instruction, even on `n-body`'s floating-point
  loop. Run 40 times longer, `n-body` still takes 6.7 ns per instruction and
  `fib(32)` 8.7 ns. CPython 3.15 runs the long `n-body` in 49 ms against
  Slug's 107 ms, with more instructions: about 12 bytecodes per iteration
  against Slug's 8. The gap is the cost of each instruction, not their number.
  A symbolized profile puts the whole loop inside `Vm::execute`, not in calls
  out of it.
- Removing a dispatch has bought about a third of its share in time so far
  (Nil/Pop and branch work). By that rate, a 20% reduction would be worth
  roughly 0.93x on the real programs. That is less than PGO or the
  allocator gave, for a rewrite of lowering, the verifier, the packed format,
  and `.cslug`.

Decision: keep the operand stack, and do not build a register prototype now.
The next work is the per-instruction cost inside `Vm::execute`: the fetch
and dispatch skeleton (frame lookup, instruction-pointer traffic through
memory, span bookkeeping, the per-instruction outcome and epoch checks) and
value clone and drop traffic. Revisit registers if that work brings the
per-instruction cost near CPython's, since a 20% dispatch reduction would
then be a larger share of what remains. Compare-and-branch fusion stays
available to the stack VM.

## Per-instruction cost: numbers in place (2026-10-25)

The disassembly of the profile-guided `Vm::execute` showed what one
instruction costs. `LocalConstantBinary` for `remaining == 0` made four
indirect jumps: the opcode, a jump on the constant's `Value` tag to clone it,
another on the local's tag to clone it, and one on the operator. Then it
called `Value::eq` out of line with both operands in memory and dropped both
clones. A `GetLocal` that moves its local passed the value through a
`VmResult<Value>` temporary on the machine stack before pushing it.

`numeric_binary` now applies an operator to two integers or two floats
without taking either value. It declines integer overflow, non-finite
results, and every other operand pair, all of which the owned operations
still report or compute. The fused constant arm tries it first, on the local
or the stack top in place. Each standalone `Add`, `Subtract`, `Multiply`,
comparison, and bitwise arm has a guard arm that replaces the top two stack
values in place. Nine interleaved rounds against `291635a`:

| workload | ratio |
|---|---:|
| fib | 0.82x |
| typed-n-body | 0.84x |
| function-call | 0.86x |
| invaders-game | 0.88x |
| binary-trees | 0.92x |
| text-wrap (hold-out) | 0.92x |
| http-server | 0.93x |
| crawl-game | 0.94x |
| tiny-interpreter (hold-out) | 0.98x |
| shared-append | 1.02x (spread 5%) |

Tuned geomean 0.92x, hold-out 0.97x. The fused constant arm alone gave
tuned 0.95x and hold-out 0.99x.

Rejected: boxing `RuntimeError`'s details so that `VmResult` is small. The
spills around `Result<Value, _>` temporaries were not caused by the error
variant's size, and the boxed build ran tuned 1.02x, hold-out 1.03x, and
`http-server` 1.07x, from layout changes.

## Per-instruction cost: the fetch chain (2026-10-25)

Instruction-level samples of `invaders-game` came from a stripped copy of
the symbolized profile-guided build. It keeps the layout, and `sample`
reports raw addresses for it. They put 43% of the samples on fetching the
next instruction, which was a chain of dependent loads. Each instruction
loaded `frames`' pointer and length, the frame, `frame.ip`, the code
slice's pointer and length, the instruction, its opcode, and the jump
table entry. The previous instruction's store of `ip + 1` was reloaded on
the way.

The loop now keeps `ip` and the code slice in locals. It still stores
`ip + 1` to the frame before each handler, because calls, suspension, and
errors read it there. That store is no longer on the next fetch's path.
Jumps, failed `MatchCase`s, and `recur` restarts return
`InstructionOutcome::Jump(target)` instead of writing the frame. A direct
`GetLocal` is also read inline rather than through `local_value`'s
`VmResult`, which the push staged through memory. Calls and returns already
change `frame_epoch`, which reloads `ip` from the new frame.

Against `3bed479`, five rounds: tuned 0.96x, hold-out 0.96x;
`http-server` 0.91x, `invaders-game` 0.93x, `fib` 0.93x, `crawl-game`
0.94x. The local `ip` alone gave tuned and hold-out 0.96x. Measured
directly against it, the inline `GetLocal` gave 0.99x for both, and
`http-server` 0.96x.

Rejected: a hand-written `Value::clone` that copies numbers, booleans, and
nil after one tag check and clones shared values out of line. Copying a
list's elements then made a call per shared element. `shared-append` ran
1.43x, and the tuned geomean lost the local `ip`'s gain.

What remains per instruction, from the same samples:

- The operand stack's length, pointer, and capacity live in the VM and go
  through memory on every push and pop. Each instruction's push therefore
  waits on the previous instruction's store of the length.
- Every handler that reads a local, a capture, or a global first
  re-derives the active frame from `frames`' pointer and length. Keeping
  the active frame in its own field touches about 90 sites: calls, returns,
  unwinding, and stack traces.
- Each instruction stores its span, stores `ip` to the frame, decodes the
  outcome, and checks `frame_epoch`: a few cheap operations each.

## Per-instruction cost: the active frame (2026-10-25)

Rejected: holding the active frame apart from its callers, so a handler
reaches it at a fixed place in the VM instead of through `frames`' pointer
and length. A `Frames` type with `Vec`'s interface held an
`Option<Frame>` and a vector of callers. Of the roughly 60 sites that use
`frames`, only the stack trace had to change.

Against `07e2e4e`, seven rounds: tuned 1.01x, hold-out 1.00x; `fib`
1.08x, `defer-errors` 1.10x, `binary-trees` 1.05x, and `invaders-game`,
`crawl-game`, and `http-server` 1.01x. The instructions that read the
frame gained nothing measurable. The pointer and length loads are
independent, so re-deriving the frame adds one load to the chain, and out
of order execution hides it. Calls paid for the change: a push copies the
`Frame`, about 150 bytes, into place and its caller out to the vector, and
a return copies both back, where one vector copy did before.

The remaining per-instruction costs above are still open, the operand
stack's length store first.

## Per-instruction cost: the operand stack's length (2026-10-25)

A measurement, not a change: how much of each instruction waits on the
operand stack's length going through memory. Keeping the stack pointer in
a register would take a redesign of most handlers, so the dispatch loop was
perturbed instead. Before each instruction, it pushed `nil` onto a vector,
passed the vector through `black_box`, and popped it again: two extra
store-to-load round trips through that vector's length. In one build the
vector was the operand stack, so the round trips sit on the chain the next
push and pop follow. In the control it was a separate vector off that
chain, so the build did the same work without the dependency.

| comparison | tuned | hold-out | `invaders-game` | `crawl-game` | `http-server` |
|---|---:|---:|---:|---:|---:|
| control / `7be5a69` (5 rounds) | 1.05x | 1.08x | 1.10x | 1.09x | 1.08x |
| operand stack / control (7 rounds) | 1.05x | 1.04x | 1.12x | 1.10x | 1.09x |

The length is on the critical path. On the real programs, each round trip
on it costs about 5% of the run, on top of what the same work costs off
it. Today's hottest instructions (`GetLocal`, `Constant`, `GetGlobal`,
`JumpIfFalsePop`, `SetLocal`) each make one such round trip, and a fused
binary operator on the stack top in place makes none. Removing one per
instruction is therefore worth up to about 5% on the real programs and
less on the tuned set. That is an upper bound: an added delay shows up in
full, but a removed one only helps until the next longest chain, such as
the instruction fetch, sets the pace.

The control's own cost is also informative. Roughly ten extra simple
operations per instruction, none on a critical chain, cost 5–10%. Each
instruction's remaining bookkeeping (storing its span and `ip`, decoding
its outcome, checking `frame_epoch`) is therefore worth about as much per
operation removed as the stack-length round trip, and it is far cheaper to
change.

## Per-instruction cost: span and outcome bookkeeping (2026-10-25)

Two of the bookkeeping steps each instruction ran are gone.

The dispatch loop stored each instruction's span in `active_span` before
running it. The frame's `ip` already points one past the executing
instruction, so diagnostics now look the span up from the active frame's
chunk at `ip - 1` when they need it, and the field is gone. The lookup
resolves in the active frame's program, as `active_span` did. An error
raised just after a call or return pushed or popped a frame now reports
the instruction that frame is executing instead of a span id from the
other frame's program.

`InstructionOutcome` carried a jump target and a settled `Value`. Packed
with `VmResult`'s error into one tag shared with `Value`'s discriminants,
it cost about a dozen instructions at the end of every handler: setting
the tag, moving the jump target through a vector register, and decoding
both with a chain of compares and selects. Jumps now write the dispatch
loop's `ip` through a `&mut usize`, which stays in a register because
`execute_instruction` is inlined into its one call site. A settled
execution leaves its value on the stack for the loop to pop. The outcome
is `Continue` or `Settled`, and the common handler tail is a single bit
test, the `frame_epoch` check, and the branch back.

Against `b9fad4c`, seven rounds: the span alone gave tuned and hold-out
0.99x. Both gave tuned 0.98x, hold-out 0.97x; `invaders-game` and
`crawl-game` 0.96x, `http-server` 0.98x, `tiny-interpreter` 0.96x.

What the handler tails still show:

- A push of a computed value goes through a tail shared by many handlers,
  which reassembles the 24-byte `Value` from a tag byte, seven unaligned
  payload bytes, and two words, with a round trip through the native
  stack.
- The instruction's `a` operand is spilled to the native stack on every
  dispatch.
- The `frame_epoch` check loads and compares on every instruction. Calls,
  returns, cleanup, and native callbacks all change frames, so replacing
  it with an outcome would need every such path to report one.

## Per-instruction cost: a word-sized value tag (2026-10-25)

The push tail that many handlers share stored a computed `Value` as a tag
byte, seven payload bytes in three partial stores (`stur`, `sturh`,
`strb`), and two words, with the seven bytes staged through the native
stack. Only `Bool` and `Builtin` keep a payload in bytes 1–7, but every
copy of every value carried them, including the clone in `GetLocal`.

`Value` is now `#[repr(u64)]` on 64-bit targets. The tag fills the first
word and every payload starts at the next, so a copy is three word moves:
`GetLocal`'s copy of an `Int` is one load pair and two stores into the
stack slot. Partial stores in `Vm::execute` went from 17 to 5. The payloads
are word-aligned there already, so `Value` stays 24 bytes and
`Option<Value>` still uses a spare tag. On the ESP32-S3 a word tag would
grow `Value` from 16 bytes to 24, since some 32-bit payloads need 12 bytes
after the tag, so 32-bit targets keep the default layout.

Against `db3ee9e`, nine rounds: tuned 0.93x, hold-out 0.91x;
`function-call` 0.89x, `fib` 0.90x, `invaders-game` and `http-server`
0.92x, `crawl-game` 0.94x, `tiny-interpreter` 0.91x. `shared-append` ran
0.93x, because copying a list copies its elements as words too.

Tried with it: `GetLocal` and `GetCapture` copying `Int`, `Float`, and
`Bool` after plain compares, before the derived `clone`'s jump on the tag.
Measured against the word tag alone, it gave tuned 1.00x, hold-out 0.99x,
and the real programs 0.99x, inside the spread, so it was dropped.

## Python baseline after the per-instruction round (2026-10-25)

Slug `f85517a` (profile-guided, mimalloc) against the same CPython 3.15.1,
15 samples each. The earlier columns are the `439f5f4` table above.

| workload | Slug ms | 3.15 ms | less startup | at `439f5f4` | change |
|---|---:|---:|---:|---:|---:|
| startup | 3.2 | 11.6 | - | - | - |
| function-call | 7.8 | 14.5 | 1.56x | 3.01x | 0.52x |
| binary-trees | 12.0 | 16.1 | 1.92x | 2.74x | 0.70x |
| fannkuch-redux | 27.7 | 18.4 | 3.59x | 4.45x | 0.81x |
| shared-append | 57.3 | 58.5 | 1.15x | 1.18x | 0.97x |
| higher-order | 24.4 | 16.5 | 4.27x | 4.91x | 0.87x |
| closure-accumulate | 38.0 | 20.9 | 3.72x | 4.32x | 0.86x |
| fib | 26.7 | 21.8 | 2.30x | 3.52x | 0.65x |
| defer-errors | 34.3 | 21.6 | 3.09x | 3.97x | 0.78x |
| word-frequency | 16.2 | 17.8 | 2.07x | 2.50x | 0.83x |
| string-building | 7.3 | 14.8 | 1.27x | 1.56x | 0.81x |
| expression-evaluator (hold-out) | 87.3 | 38.5 | 3.12x | 3.69x | 0.85x |
| graph-search (hold-out) | 8.9 | 14.4 | 2.01x | 2.75x | 0.73x |
| text-wrap (hold-out) | 35.6 | 19.0 | 4.33x | 5.63x | 0.77x |

With startup removed, the geometric mean over these 13 workloads went from
3.1x to 2.4x slower than CPython 3.15: tuned 2.9x to 2.3x, hold-out 3.9x to
3.0x. (The 3.4x quoted above, recomputed from that table's own column, is
3.1x.) CPython's startup ran 11.6 ms this time against 10.8 ms before, so
the machine was a few percent slower for both runtimes; the ratios cancel
most of it. The numeric workloads are still too short to compare.

As whole processes, the real programs ran 0.75x as long as at `439f5f4`
(`invaders-game`), 0.83x (`crawl-game`), 0.72x (`http-server`), and 0.85x
(`tiny-interpreter`).

What the gaps say now:

- Plain calls closed the most: `function-call` 1.6x and `fib` 2.3x, from
  3.0x and 3.5x. Fused global calls, numbers in place, and the word tag
  all land on them.
- Closures and higher-order calls closed the least: `higher-order` 4.3x,
  `closure-accumulate` 3.7x. Both spend their time in `slug.std`'s `map`,
  `filter`, and `reduce`, which are Slug functions. Each element runs a
  `[h, ...t]` match through the general `matches_pattern`, which builds
  its bindings and a list view for the tail, then an append to the
  accumulator and a call to the closure value. A compiled list pattern for
  the head-and-rest shape, or inlining the combinators' closures, would
  cut that path; the per-instruction skeleton is a small part of it.
- `fannkuch-redux` (3.6x) also runs on `[head, ...tail]` matches and
  appends, and `text-wrap` (4.3x) on string indexing, map lookups, and
  string concatenation and interpolation. Neither was profiled this round.
- `shared-append` is at parity because both runtimes copy the list on
  every step; append-to-tip storage would put Slug ahead.

## Parameter matches read their parameters in place (2026-10-25)

`fn(vs, f, acc) match { ... }` with more than one parameter is parsed as a
`match` on the list literal `[vs, f, acc]`. Every call therefore built that
list, matched it through the general `matches_pattern` (the list pattern,
then the item patterns inside it), shifted the bindings up past it with
`Vec::insert`, and popped it. `slug.std`'s `map`, `filter`, and `reduce`
are written this way, so `higher-order` built 110,763 three-element lists
and ran about 21 instructions per element.

`MatchLocals` (`a` pattern, `b` failure target, `c` operands) matches a
list pattern's items against the frame's first locals, item `i` against
local `i`, and pushes the bindings or jumps; there is no subject on the
stack. The compiler emits it when a `match` subject is a list literal whose
elements name locals `0, 1, ...` in order, and every case is a list
pattern of a length that can match, without a rest binding, and
constrained at most to being a list. Otherwise the whole match keeps the
general form, so a case such as `[x, ...more]` still builds the list. The
last-read analysis does not see patterns, so it treats `MatchLocals` as
reading every local. In a function's `match` body it is the first
instruction, so that blocks no moves; a later `match [a, b]` on the first
locals keeps the reads before it as copies.

Counts: `higher-order` built 41 lists instead of 110,763 and ran 2.00M
instructions instead of 2.56M; `closure-accumulate` 2.90M instead of
3.70M. `fannkuch-redux` matches single values, so it is unchanged.

Against `e384c24`, seven rounds: tuned 0.96x, hold-out 1.01x;
`higher-order` 0.75x, `closure-accumulate` 0.74x, `crawl-game` 0.93x
(it maps and filters through `slug.std`). `invaders-game` and
`tiny-interpreter` came in at 1.02x there and at 0.99x in a nine-round
rerun of the affected and unaffected programs, which gave `higher-order`
0.74x, `closure-accumulate` 0.73x, and `crawl-game` 0.90x. Neither uses a
parameter match, so both readings are layout noise.

Each element of `map` still runs a `[h, ...t]` match through the general
matcher, which creates a list view for `t`, plus the append and the
closure call. A specialized head-and-rest test, or calling a closure
argument without the general call path, is the next step on these
workloads.

### Plain list items skip the recursive match

`matches_pattern`'s list arm cloned the matched `List` (a reference-count
round trip) and recursed for every item. It now matches the borrowed list,
and pushes a `Binding` item or skips a `Wildcard` without recursing; other
items still recurse. Against `12fee82`, seven rounds: tuned 0.99x,
hold-out 1.01x; `higher-order` 0.97x, `closure-accumulate` 0.98x,
`fannkuch-redux` 0.99x, the rest within the spread.

The matcher was not most of the cost. Before the change it held 9% of
`higher-order`'s samples, as much as `call_positional_closure`.
Instruction-level samples now put the largest shares on the dispatch jump
(9%) and the moving `GetLocal` with its `frame_epoch` check (about 15%):
each `map` element costs its roughly 14 instructions plus the closure
call. The levers left on these workloads are fewer instructions per
element, such as `MatchLocals` writing its bindings straight into their
slots instead of pushing them for `SetLocal`s, and a cheaper call of a
closure value.

## Shared list copies, and two small follow-ups (2026-10-25)

A temporary split of `collection_elements_copied` by operation showed what
the real programs copy when they update a shared collection:

| workload | shared copies |
|---|---|
| `invaders-game` | `bytes + bytes`: 76M bytes |
| `crawl-game` | `bytes + bytes` 72M bytes, byte append 24M bytes, list append 1.8M values, `map + map` 1.9M entries |
| `http-server` | about 0.5M bytes in all |
| `tiny-interpreter` | `list + list` 0.4M values, `map + map` 0.16M entries |
| `fannkuch-redux` | list append 74k values |

The large counts are bytes, copied with `memcpy`: about 10 ms per program.
Shared list copies are a few million values at most, and no native updates
a list in place, so the counters cover all of them. A persistent vector
would make the 3M list lookups in `invaders-game` and the 6.7M in
`crawl-game` walk a tree, give up constant-time `[h, ...t]` views, and
replace `List`'s slice interface, to speed up `shared-append`, which copies
on purpose and is at parity with CPython. Not worth it now.

The split turned up `List::prepend` copying every list into a new vector,
even one nothing else held. A uniquely owned list now drops what lies
outside its range and shifts its own storage once; a shared one is still
copied once. It was measured only together with the change below, and
the pair was within the spread everywhere.

Rejected: `MatchLocals` storing its bindings in their locals itself, so
no `SetLocal`s follow it. The operand count and first binding slot shared
operand `c`, 16 bits each. It cut `higher-order` from 2.00M instructions
to 1.76M and its time by about 1% (eleven rounds against `a50f21d`:
`higher-order` 0.99x, `closure-accumulate` 1.00x, the rest 0.98–0.99x).
`SetLocal` is a short, predictable handler; removing dispatches pays only
when the removed handlers do real work, as with the value-context booleans
earlier. The packed operand was not worth that.

## Crawl as a workload, and module variables updated in place (2026-11-06)

The Crawl clutch (about 6,600 lines in 13 modules) is now three source
workloads that import it as it ships: `crawl-ticks` (two players, 300 ticks
of a fresh world from seed 6), `crawl-history` (100 years of its empires'
history, then one player's first screen), both tuned, and the hold-out
`crawl-pages` (the web front end's page, rendered through
`slug.text.mustache` after each of 60 ticks). `crawl-history` was briefly a
hold-out but was profiled before its timing was taken, so it moved to the
tuned group and `crawl-pages` was written instead. PGO builds are keyed on
the checkout's clutch modules too.

Both tuned profiles are flat: dispatch about 16%, value clone and drop
about 15%. Crawl keeps its state in module-level `var`s and updates them as
`players = players + {[id]: player}` or `player = player copy {...}` (34
sites). A local's last read moves its value (`bytecode/liveness.rs`), but a
module binding keeps its reference while the operator runs, so every such
update copied the whole collection: merge, copy, and drop came to about 8%
of `crawl-ticks` and 2% of `crawl-history`.

`UpdateGlobal { name, operator }` (`+`, `-`, `:+`) and `CopyGlobal { name,
fields }` replace the operator, `Duplicate`, and `SetGlobal` of an
assignment to a module-level name when no jump lands after the operator.
When the operation cannot fail (map plus map, list plus list, string plus
anything, list `:+` anything, map minus a valid key, a copy whose names are
distinct and, for a struct, its fields), the instruction drops the
binding's value first, so an operand it shared with is updated in place;
it then assigns the result through the cached binding cell. Dropping early
is invisible: nothing runs between the drop and the assignment. A failing
operation keeps the binding as it was. Both opcodes are appended, so older
`.cslug` artifacts still load.

Seven interleaved PGO rounds against `8c1a188`: `crawl-history` 0.94x
(spread 3%/4%), `crawl-game` 0.96x, `crawl-ticks` 0.99x, everything else
within its spread; tuned geomean 1.00x, hold-out 0.98x (`crawl-pages`
0.98x, `text-wrap` 0.95x). No workload regressed.

`crawl-ticks` gained little because its shared copies are elsewhere: about
250k updates of shared collections copy 17M elements in all. Most are
nested updates, `player = player copy {memory: player.memory + {[key]:
rows}}`, where `player.memory` is still held by `player` while it is merged,
and row lists rebuilt through calls (`write`, `remember`) in `see`. Moving
a nested field out of its parent before the update would need the
compiler to recognise `g copy {f: g.f OP e}`; not done.

### Nested field updates (2026-11-06)

`CopyGlobalUpdate { name, fields, operator }` fuses a `copy` whose last
field's value ends in `+`, `-`, or `:+` with that operator, for `player =
player copy {memory: player.memory + entry}`. When the operator and the copy
cannot fail, it drops the binding's value and, if the copied value is then
unshared, takes the last field's value out of it (leaving `nil` in place, so
a map keeps its entry order) before applying the operator; the copy writes
it back. Only the last field qualifies: an earlier field's update would be
followed by other fields' code, which could throw or read the variable.

The three global-update opcodes share one out-of-line call in the dispatch
loop. A separate arm for the new one made the plain release build's `fib`
1.19x and `invaders-game` 1.27x.

PGO, against `f76fe41`, four runs: `crawl-ticks` 0.89-0.93x,
`crawl-history` 1.03-1.08x, others within their spread (full run: tuned
1.01x, hold-out 1.01x, load 8 at the start). History never executes the new
instructions (no samples in them), and a symbolized release build without
PGO takes the same samples for it before and after (1755 vs 1744).
Symbolized PGO builds show the cause: with `crawl-ticks` no longer merging,
the training profile shifts, and the PGO build calls `numeric_binary` (from
`numeric_in_place`), `Value::eq` (from `MapStorage::position`), and
`drop_in_place<Value>` out of line (8 -> 36, 17 -> 39, 17 -> 39 samples).
`#[inline(always)]` on `numeric_binary` alone did not recover history
(1.06x) and was reverted. Accepted by the user; making the PGO build's
inlining of hot helpers deliberate is separate work.

## Captured variables updated in place (2026-11-13)

Found while profiling Crawl's joins: `var found = {}` updated by a nested
function, `found = found + {[k]: true}`, copied the whole map on every
update. `GetCapture` clones the value out of the variable's shared cell, so
the cell still holds it while the operator runs; module variables had the
same problem until `UpdateGlobal`, and locals move on their last read, but
captures had neither. Every update was a shared-owner update: 20,000 of them
copied 200,030,000 elements in 0.87 s, against 0.01 s for the same loop on a
module or `task var`, or threading the map through `recur`. Since Slug loops
are `recur` in nested functions, a local `var` accumulated in a loop is
almost always captured.

`UpdateCapture { slot, operator }` fuses `+`, `-`, or `:+` with the
assignment to a captured `var`, as `UpdateGlobal` does (same peephole, no
jump may land after the operator). It checks, as `SetCapture` does, that a
fork is not changing a captured variable before it touches the cell, then
empties the cell when the operation cannot fail. It shares the fused
updates' one out-of-line dispatch call (a first version with its own arm in
the loop measured `fib` 1.02x, just outside its spread). A captured local's own frame still
clones (`LocalSlot::Captured`); updates there rarely run in a loop, since
`recur` restarts the frame.

Not fixed, and not a bug: an assignment evaluates to the value assigned, so
`map(xs, fn(i) { g = g + {...} })` keeps every version of `g` in its result
and each update must copy (40,000 keys took 73 s). Persistent maps (the
collection redesign's stage 7) would make that cheap.

PGO, interleaved, seven rounds against `673666c`: tuned 1.00x, hold-out
1.00x; `crawl-ticks` 0.96x, `crawl-crowd` and `crawl-game` 0.98x, all others
within their spread. Crawl's 1000 joins: 9.17 s to 8.93 s; its captured
maps hold a few hundred entries, so the copies were a small share there.

### Bytes in fused updates (2026-11-13)

Splitting the copy counters by kind showed that the corpus's large shared
copies were bytes, not maps: `crawl-game` 95.2M of 95.3M elements,
`invaders-game` 76.2M of 76.3M; maps peaked at 2.7M (1000 Crawl joins).
`update_cannot_fail` listed no bytes case, so `UpdateGlobal` and
`UpdateCapture` kept the binding's reference for `bytes :+ byte` and
`bytes + bytes`. With both listed (an appended value must be an integer
0-255 or one byte, as `list_append` requires), `crawl-game` copies 74k
elements and runs 0.94x; tuned 0.99x, hold-out 0.99x. Invaders is
unchanged: its `write` rebuilds the 7168-byte video RAM from slices on every
call, starting from the shared constant `0x""`, so the copying is the
program's algorithm, not a missed release.

### Map key compare (2026-11-13)

A loop of `s + m[i % 1000]` (1000 integer keys) costs about 53 ns per lookup
over the same loop without it; indexing a list there instead costs about
26 ns, so half a lookup is the module-variable read and `Index`, half the
map. In the map, the profile showed the randomly keyed SipHash
(`MapIndex::home`, about 13 ns), the probe and key compare (about 11 ns,
through `Value::eq`, i.e. `equals_with`, `equals_shallow`, `equals_leaf`),
and `MapKey::from_value`. `same_key` now compares integer and string keys
inline in the scan, the index probe, and the hinted lookup, and leaves
other keys to the general comparison: integer lookups about 2 ns faster,
string lookups about 4 ns. PGO, interleaved, seven rounds against
`58166c9`: tuned 1.00x, hold-out 0.99x, `crawl-crowd` 0.98x, nothing outside
its spread. The hash is the next map cost; changing it trades away some of
SipHash's resistance to hash flooding.


## Diminishing returns: where VM tuning stands (2026-11-14)

The changes since the Crawl load work have each moved the corpus by about a
percent: `UpdateCapture` 1.00x (`crawl-ticks` 0.96x), bytes in fused updates
0.99x (`crawl-game` 0.94x), the map key compare 1.00x / 0.99x (`crawl-crowd`
0.98x). In the same weeks, changes to Crawl's own algorithms took a
1000-player tick from 3.25 s to 0.75 s and 1000 joins from 9.2 s to 4.4 s.

Profiles no longer show a dominant cost. Dispatch is about 2 ns an
instruction; what remains is the ordinary work of each instruction (stack
traffic, value copies with their reference counts, generic checks) spread
evenly. Measured on a loop of `s + m[i % 1000]`:

- reading a module-level `val`, a `var`, or a parameter costs about the same
  (a `var`'s binding cell adds about 4 ns); read plus index of a list is
  about 25 ns over two instructions, a 1000-entry map lookup about 53 ns, of
  which the map is about half (SipHash about 8-10 ns, probe and compare,
  `MapKey::from_value`);
- a temporary opcode-pair survey (reverted) found a field read
  (`GetIndexConstant`) at 4-9% of Crawl's instructions, 82-97% of them right
  after a variable read; elsewhere `fannkuch-redux` 3.5%, `invaders-game`
  and `http-server` about 1-2%, the rest near zero.

Decision: incremental tuning stops here. Peepholes now buy a few percent
each, and the corpus is better served by program-level work. Kept for later,
in order of expected value:

1. A fused variable-read-and-field instruction (local, global, and capture
   forms): one dispatch and one container copy and drop fewer for 4-9% of
   Crawl's instructions; estimated 3-6% there, little elsewhere.
2. A cheaper keyed map hash than SipHash-1-3, about 8-10 ns a lookup; it
   trades away some resistance to hash flooding, which the Crawl server's
   JSON input needs, so it waits for a decision on that.

Larger gains need structural work, each weeks for perhaps 10-30%: fewer
instructions per operation (register operands, or type-specialized
instructions where the compiler knows the types), compile-time struct field
positions (runtime hints measured 0.96x and were dropped), and cheaper
reference counting in `threads` builds (atomic counts cost 2-3%, 4-10% on
data-heavy programs). Take one up only when VM speed limits a real program.

## Index reads in place, for forks (2026-11-14)

Reading `players[id]` pushed a reference to the whole map, indexed it, and
dropped the reference. Each is an atomic count on the map, and forks on
other cores reading the same map take turns at the cache line that holds
that count: in a loop of `big["k" + (i % 20000)].y[1]` over a 20,000-entry
module map, 4 forks used twice the CPU of one, and `clone`/`drop` of the
map's storage were 18.5% of fork time.

`ReadIndex` and `ReadIndexConstant` index a local, a capture, or a module
binding where it is (`vm/reads.rs`): a `val`, a variable's own cell, or a
fork's snapshot of a variable, with anything else read as `GetGlobal` reads
it. The compiler fuses an index whose collection is a name; with a computed
key the name is read after the key, so it fuses only a key that cannot
assign anything (names, literals, indexes, and operators but `/>`). At a
local's last read the fused instruction moves it out of its slot as
`GetLocal` does (bit 31 of operand `b`, set by `bytecode::liveness`). A
first version that never moved made Crawl's page drawing 15-20% slower: the
record stayed alive in its slot, so what it held was shared, and later
in-place updates of it copied.

Results: in the loop above, 4 forks now use the CPU of one. PGO,
interleaved, seven rounds against `febd812`: tuned 0.99x, hold-out 0.99x;
`crawl-game` and `crawl-ticks` 0.95x, `crawl-crowd` 0.96x, `crawl-pages`
0.98x, and the two crowded workloads' peak memory about 5 MB lower. Crawl's
crowd drawing (1000 players in one town, PGO, interleaved) scales the same
as before within noise: about 1.3 s a tick on one fork, 0.8 s on two, 0.5-0.6
s on four, with CPU per tick up 20-25% at four. The cost that remains there
is elsewhere: element records every fork reads, and chains such as
`levels[key].items`, whose first step still clones the element.

Measuring fork scaling needs PGO builds of both sides, run interleaved on a
quiet machine: builds without PGO differed by 20-50% between the two sides
here, which showed Crawl not scaling at all.

## A nursery lets go of settled children (2026-11-14)

A nursery kept every task it started in a list, so that it could report a
failure nobody awaited and cancel what was still running, and pruned the
list only when it reached 64 tasks and then twice what remained. Each
settled task in the list kept its cached result alive. A loop that starts
forks every tick held up to about 64 tasks' results: for Crawl's server,
roughly 16 ticks of every player's drawn page. A program that built strings
in one fork a round and kept only the latest round peaked at 1.5 GB, against
84 MB without the fork; mimalloc's statistics looked like cross-thread page
reuse, but its reclaim options changed nothing, and wrapping each round in
its own `nursery` brought the peak to 95 MB.

The list now lives in the nursery's `NurseryWatch` as slots in start order
(`value.rs`). A task that settles with a value clears its slot at once; a
pending task and a failure nobody has awaited stay listed, so error
reporting and cancellation order are unchanged. The list is compacted when
half of it is empty, so a start costs a constant on average.

Results: the string program peaks at 91 MB, from 1,520; Crawl's crowd (12
ticks, 4 forks) at 251 MB, from 535, with no forks unchanged at 220; the
server under 1000 players on 4 forks at 602-605 MB, from 823-846, with
latency the same or slightly better. PGO, interleaved: tuned 1.01x, hold-out
1.00x.

## Where the benchmarks stand (2026-11-14)

Slug `ad2773a` (profile-guided, mimalloc) against python-build-standalone's
CPython 3.15.1 (`20261021`, PGO, LTO, tail-call interpreter), the build the
2026-10-25 tables used, on the same Apple M3. Two `make bench-source` runs of
15 samples each, averaged; they agreed within 2%. "At `f85517a`" is the last
table's ratio, and "Slug time" is Slug's own median against its median then.

| workload | Slug ms | 3.15 ms | less startup | at `f85517a` | Slug time |
|---|---:|---:|---:|---:|---:|
| startup | 3.5 | 10.7 | - | - | 1.09x |
| function-call | 7.7 | 13.1 | 1.74x | 1.56x | 0.99x |
| binary-trees | 11.9 | 15.0 | 1.92x | 1.92x | 0.99x |
| fannkuch-redux | 27.3 | 17.1 | 3.73x | 3.59x | 0.99x |
| shared-append | 55.2 | 57.3 | 1.11x | 1.15x | 0.96x |
| higher-order | 17.0 | 15.9 | 2.60x | 4.27x | 0.70x |
| closure-accumulate | 27.7 | 20.1 | 2.58x | 3.72x | 0.73x |
| fib | 27.5 | 20.8 | 2.37x | 2.30x | 1.03x |
| defer-errors | 32.6 | 20.0 | 3.12x | 3.09x | 0.95x |
| word-frequency | 16.4 | 16.5 | 2.22x | 2.07x | 1.01x |
| string-building | 7.6 | 13.6 | 1.41x | 1.27x | 1.04x |
| expression-evaluator (hold-out) | 82.3 | 36.4 | 3.06x | 3.12x | 0.94x |
| graph-search (hold-out) | 8.8 | 13.2 | 2.10x | 2.01x | 0.99x |
| text-wrap (hold-out) | 32.0 | 17.7 | 4.06x | 4.33x | 0.90x |

With startup removed, the geometric mean over these 13 workloads is 2.3x
slower than CPython 3.15, from 2.4x: tuned 2.2x (2.3x), hold-out 3.0x
(3.0x). Slug's own times are the steadier measure, since CPython ran 5-15%
faster than on 2026-10-25 (startup 10.7 ms against 11.6) and that alone
moves short workloads' ratios: across the 13, Slug takes 0.93x as long as at
`f85517a`. Nearly all of it is `higher-order` (0.70x) and
`closure-accumulate` (0.73x), the two the parameter-match work of 2026-10-25
aimed at, and `text-wrap` (0.90x); the rest moved by a few percent at most.
Startup is 3.5 ms, from 3.2, which has not been looked into. The numeric
workloads (`n-body`, `spectral-norm` and their typed twins) still do under
2 ms of work and run in 0.39-0.43x CPython's whole-process time.

The real programs have no CPython twin, and the Crawl ones change with the
game, so these are a baseline for what follows rather than a comparison:

| workload | Slug ms |
|---|---:|
| invaders-game | 307 |
| crawl-game | 325 |
| crawl-ticks | 306 |
| crawl-history | 1,176 |
| crawl-pages (hold-out) | 439 |
| crawl-crowd | 811 |
| http-server | 330 |
| tiny-interpreter (hold-out) | 186 |

### Crawl at scale

Since the diminishing-returns decision, most of the gains have come from
forks, memory, the TCP clutch, and Crawl's own code rather than the
interpreter. Crawl's crowd, 1000 players in one town, PGO, per tick:

| forks | time a tick | speedup | CPU a tick |
|---|---:|---:|---:|
| 1 | 1.24-1.26 s | 1.0x | 1.24-1.26 s |
| 2 | 0.73-0.74 s | 1.7x | 1.31-1.32 s |
| 4 | 0.36-0.46 s | 2.7-3.5x | 1.30-1.37 s |
| 8 | 0.39 s | 3.2x | 1.88 s |

The M3 has four performance cores; at 8 forks the efficiency cores join for
45% more CPU and no gain. At 4 forks the same work costs 3-10% more CPU than
on one, against 20-25% before indexing reads in place, and four separate
processes on this machine each lose 14-19%, so what remains between 4 forks
and 4x is the work still done on the main thread. That has since shrunk:
the world's step is 31 ms of a 361-378 ms tick, from 90-96 ms of 420-432
(the tick's sets, then sights found in forks, both in Crawl's code).

The Crawl server under the load test, 1000 players on 4 forks, against the
same test at the start of the day:

| | start of 2026-11-14 | now |
|---|---:|---:|
| key to move, median | about 1.6 s | 0.8-0.9 s |
| key POST round trip, median | - | 20-40 ms |
| peak memory | 823-846 MB | 270-375 MB |
| threads | about 2,000 | 9-13 |

Memory came from three fixes: the nursery's settled children (above), the
web front end's per-connection `task var` caches, and the TCP clutch, which
now reads and writes every connection on one I/O thread instead of two
threads each. The higher end of the memory and threads is the sight forks
running beside the previous tick's drawing. With every player in one town a
key still takes about two drawings to show, so 1000 players are served but
not yet responsive; a tick's drawing is about 1.0 s of CPU and needs to be
about three times faster, from more cores or less work per page.

## Map keys hashed in place (2026-11-17)

A map larger than `INDEX_THRESHOLD` used to build a `MapKey`, the key's
canonical form, for every lookup, insert, and index rebuild, only to hash it
and drop it. That cloned a string key's reference count and allocated a
vector for a list or struct key. `hash_map_key` now feeds the same canonical
bytes to the hasher straight from the `Value`, and `is_map_key` checks a key
without building anything, which also covers maps of every size (literal
and update key checks).

PGO A/B against 2be203b, 9 interleaved rounds: tuned 0.99x, hold-out 1.00x;
every Crawl workload, `http-server`, and `word-frequency` within spread
(0.99-1.01x). Microbenchmarks (scratchpad, PGO, 9 rounds):

| workload | ratio |
|---|---:|
| integer keys, 2000 entries (control) | 1.00x |
| runtime string keys, 2000 entries | 0.98x |
| `[x, y]` keys, 2350 entries | 0.87x |
| small maps built with `[x, y]` keys | 0.85x |
| string keys, shared map, 1 fork | 0.99x wall |
| string keys, shared map, 4 forks | 0.98x wall, 0.98x CPU |

Kept for list and struct keys. The string-key reference count was not a
measurable contention source: 4 forks cost the same ~3.5x CPU of one fork
before and after, so that overhead is elsewhere in the lookup loop.

## Deep values walked without recursion (2026-11-17)

Formatting a value (interpolation, `println`, `throw`), checking and hashing
a map key, and checking a native result for non-finite numbers recursed
through nested values, overflowing the native stack (aborting the process)
at about 100,000 levels on the main thread and fewer in a fork. Each now
recurses only 64 levels and walks anything deeper with a stack of its own.
A first version that always used the work list made formatting 3-7%
slower in microbenchmarks (an allocation per call); recursing first made
it 1-5% faster than before, as the hand-written recursion skips
`debug_list`'s builders.

PGO A/B against c40401e: 9 rounds over the corpus tuned 1.00x, hold-out
1.01x; 15 rounds on the workloads that moved: crawl-history 1.02x,
crawl-ticks/pages/crowd and http-server 1.01x, text-wrap 1.01x. The
list-key microbenchmarks read 1.01-1.02x, so the residue is likely the
depth count on the map-key path (Crawl keys a few maps by `[x, y]`).
Accepted for the crash fix; not chased.

## Ceilings before structural work (2026-11-17)

Before choosing among the structural options (trusted bytecode, quickening
with inline caches, ownership-based reference counting, typed register
lowering, a native-code tier), two scratch builds measured what the first
two could reach. Neither patch was committed.

### Trusted bytecode: 1.00x

A perturbation build ran verified bytecode with no checks the verifier
already guarantees: unchecked instruction fetch, unchecked stack pops and
peeks, unchecked frame, local, capture, and operand-constant access, and no
store of the instruction pointer to the frame for opcodes that cannot call,
return, or suspend (`Constant`, `Nil`, `Pop`, `GetLocal`, `SetLocal`,
`GetCapture`, the jumps, `ConstantBinary`, `LocalConstantBinary`).

PGO A/B against c6b8871, 9 interleaved rounds: tuned 1.00x, hold-out 1.00x,
every workload within 0.97-1.02x and inside its spread. The checks are
predicted branches that cost nothing measurable, so an unchecked fast path
is dropped as an option, along with the change to the workspace's
`unsafe_code = "deny"` it would have needed.

### Type stability per site

A counting build recorded, for each executed arithmetic or comparison, index
read, and call, its site and a key: the operand kinds, the container kind
(with the schema for structs), or the callee's identity. It ran on the tuned
workloads only; the hold-outs were not profiled.

| workload | arith share | arith dominant key | index share | call share | call dominant callee |
|---|---:|---:|---:|---:|---:|
| invaders-game | 25.0% | 100.0% | 7.0% | 4.4% | 97.2% |
| http-server | 15.5% | 99.9% | 6.7% | 9.0% | 99.9% |
| crawl-game | 13.9% | 99.0% | 14.4% | 8.9% | 91.0% |
| crawl-ticks | 25.1% | 98.6% | 12.9% | 3.6% | 99.7% |
| crawl-history | 13.0% | 99.9% | 6.1% | 4.9% | 97.2% |
| crawl-crowd | 19.4% | 99.3% | 9.7% | 7.1% | 99.9% |

"Share" is of all executed instructions; "dominant" is how many executions
matched their site's most common key, the hit rate of a one-entry inline
cache that never respecializes. Index reads matched 100% by container kind
everywhere. The microbenchmarks are monomorphic throughout.

Findings:

- Sites are almost perfectly stable, but the operations they cover are
  25-45% of a real program's instructions, and most are `Int` by `Int`
  arithmetic, which `numeric_in_place` already computes in place. A
  specialized instruction would remove a tag check, which the trusted
  bytecode build shows is not where the time goes. Generic quickening is
  not worth its cost here; where an inline cache could pay is in calls
  and map reads, which do real work.
- Struct field reads are about 0% of index reads in every workload; Crawl
  uses maps (50-60% of index reads). Compile-time struct field positions
  would not help the current programs.
- `typed-n-body` and `typed-spectral-norm` execute exactly as many
  instructions as their untyped twins, with `*Num` opcodes in place of the
  generic ones, and run in the same time. Declared types do not change the
  work today.
- Module bindings reach operations unresolved. `Int` by `Binding` (a
  destructured import's live binding) is 6-10% of Crawl's arithmetic, which
  misses the in-place path and resolves through `pop_slow`, and a `Binding`
  callee is 8-18% of Crawl's calls, resolved through the generic call path.
  Resolving the binding at the read would put both on the fast paths.

With the Stage 7 count (a register VM would execute about 80% of the
dispatches), these leave the cost of each instruction in value handling:
24-byte copies, reference-count increments and decrements, drops, and
operand-stack pushes, plus the work inside calls and map reads. The next
measurement sizes that traffic before ownership-based reference counting is
considered.

### Reference-count traffic: about 6-11% of real programs

Before considering ownership-based reference counting (borrow inference and
reuse of uniquely owned values, as Perceus does), two scratch builds sized
the traffic it would remove. A hand-written `Value::clone` counted the
reference-count increments each clone makes, attributed to the executing
opcode, and a counting global allocator counted allocations; the existing
metrics give copy-on-write updates. The tuned workloads only were counted.

| workload | increments per instruction | allocations per instruction | shared-owner updates |
|---|---:|---:|---:|
| invaders-game | 0.11 | 0.083 | 3.2% (76M elements copied) |
| http-server | 0.35 | 0.176 | 9.1% |
| crawl-game | 0.36 | 0.067 | 1.5% |
| crawl-ticks | 0.19 | 0.098 | 4.3% |
| crawl-history | 0.33 | 0.124 | 9.3% |
| crawl-crowd | 0.34 | 0.141 | 9.5% |

Increments come mostly from calls (`CallPositional`, `CallGlobal`),
`GetGlobal`, `GetCapture`, and constant-key index reads. Allocations come
from `MakeClosure` (20-27% in Crawl and `http-server`), calls, and index
reads (`GetIndex` 45% in `crawl-game`).

To price the traffic, a perturbation build gave every clone of a counted
value one extra increment and decrement (a `black_box`ed clone, dropped),
doubling the pairs. PGO A/B against the hand-written clone alone, 9
interleaved rounds: tuned 1.05x, hold-out 1.09x; `crawl-game` 1.11x,
`crawl-history`, `crawl-crowd`, and `http-server` 1.09x, `crawl-ticks`
1.06x, `invaders-game` 1.06x; `fib` 0.99x. Each extra pair cost 2.1-3.7 ns
(atomic counts, `threads` build), so the pairs real programs make today
take about 6-11% of their time. This is a lower bound in one way (clones of
`Rc` fields outside `Value::clone`, such as a frame's closure, were not
counted) and an upper bound in another (the extra pair touches a cache line
the real one just loaded).

Ownership-based counting would remove part of that 6-11%, not all of it,
and its reuse half has little to reuse: shared-owner updates are 2-10% of
collection updates, after the fused updates of 2026-11-06 and 2026-11-13.
`invaders-game`'s shared byte copies are the exception. That makes it a
few-percent option for weeks of compiler work, not the lever for a 2x
change.

Allocations, at 0.07-0.18 an instruction against 7-11 ns an instruction,
are the larger unmeasured cost: at 10 ns for an allocation and its free
they would be 8-25% of real programs' time. They are the next thing to
price, with the same perturbation method.

### Allocations: about 4-8% of real programs

The same perturbation priced allocation. The control build wrapped
mimalloc in a pass-through global allocator; the candidate's wrapper also
allocated and freed one extra block of the same layout before every
allocation. PGO A/B, 9 interleaved rounds: tuned 1.06x, hold-out 1.07x;
`crawl-ticks` and `crawl-crowd` 1.08x, `crawl-history` and `invaders-game`
1.07x, `http-server` 1.05x, `crawl-game` 1.04x; among the microbenchmarks
`defer-errors` 1.22x and `word-frequency` 1.13x, `fib` and
`shared-append` 1.00x.

Divided by each program's allocation count (execution and compilation),
an extra allocation and free cost 2.9-5.5 ns, so the allocator calls real
programs make take about 4-8% of their time. That is a lower bound: the
extra block is freed at once and comes back from mimalloc's free list hot,
while a real allocation is also initialized, touched again later, and
freed elsewhere.

Two sources are cheap to remove. Indexing a string builds a new `Str` (two
allocations) for every character, most of `crawl-game`'s `GetIndex`
allocations; a shared table of one-character ASCII strings would remove
them. `MakeClosure` allocates the closure, its capture vector, and a copy
of the program's capture metadata (`capture_sources.to_vec()`), which the
program already holds and could share.

Together the measured costs explain about a quarter of a real program's
time: reference counting 6-11%, allocator calls 4-8%, the dispatches a
register VM would remove about 7% (Stage 7 count), checks 0%. None is a
2x lever alone. `fib`, which neither counts nor allocates, is still 2.4x
CPython: about 40 ns a call against about 16 ns. The call path, entering
and leaving a frame, is the cost to size next.

### The call path: about two thirds of `fib`

`fib(37)` (`fib.slug` with a larger argument, 24M calls; `fib(35)` takes
34.5 ns a call) ran under `sample` on a `strip -x` copy of a symbolized
profile-guided build of 37083ae; `llvm-objdump -d -l` on the symbolized
build mapped the 1,612 samples to source lines. Profile-guided layout
splits inlined code, so each sample was assigned to the nearest preceding
`slug-vm` source line in address order and the lines grouped by role. The
attribution is approximate at block boundaries; the totals are the
finding.

| share of `fib` | what |
|---:|---|
| 27% | call: `CallGlobal` handler, `call_global`, `enter_positional_closure` (arity checks, locals vector from the pool, arguments drained into it), the call-span lookup, the 120-byte `Frame` push, the closure's atomic count |
| 27% | return: `return_without_cleanup`'s checks, `pop_frame` (with its globals compare), truncating the stack, recycling the locals, the frame's drop with its closure's atomic decrement |
| 13% | dispatch loop re-entry: a call and a return each change `frame_epoch`, so the inner loop exits and the outer loop reruns its suspension and attention checks, the program compare, the chunk lookup, and the instruction-pointer load |
| 10% | per-instruction skeleton and the opcode `match` |
| 23% | the instructions' own work (local reads, the compare and branch, the subtractions and the addition) |

About 68% of `fib`'s time, some 23 ns of each 34.5 ns call, goes to entering
and leaving a frame. CPython 3.15 takes about 16 ns for the whole call,
its arithmetic included.

Real programs call less often but not rarely: a frame every 24 instructions
in `crawl-history`, every 16 in `crawl-game`. At 23 ns a call and return,
the call path would be about 7% of `http-server`, 9-11% of
`crawl-crowd`, `invaders-game`, and `crawl-history`, and 20% of
`crawl-game` (frames created times 23 ns, against each program's time;
calls with captures or the general path cost more).

This is the first cost found that is large and in one place. A call path
redesign would take these together:

- locals in the operand stack, where the arguments already are, instead of
  a separate pooled vector the arguments are drained into;
- a smaller frame: the call span recovered from the caller's saved
  instruction pointer when an error needs it, and cleanup scopes, the
  provided-argument bitmap, and the cleanup flags moved out of the common
  frame;
- calls and returns that switch the dispatch loop's code and instruction
  pointer in place instead of leaving the inner loop;
- no atomic count per call for module functions, which live as long as
  their program (`Code` already has an immortal mark).

At 8 ns for a call and return, `fib` would take about 0.57x as long, near
CPython's per-call time, and the real programs 5-13% less (`crawl-game`
about 13%).

### Re-entry removed: 1.00x

The profile put 13% of `fib` in leaving and re-entering the dispatch loop
on each call and return. A scratch build removed it: when a call or
return changes the frame within the same program, the inner loop switches
its chunk, code slice, and instruction pointer in place and runs the
suspension and attention checks there, instead of breaking out to the
outer loop. PGO A/B against edec428, 9 interleaved rounds: tuned 1.00x,
hold-out 0.99x, `fib` 1.03x, every real program 0.99-1.01x. Not kept.

As with the fetch chain (43% of samples, 4% of time), the samples landed
on loads that wait for the call's own stores (the pushed frame, its
instruction pointer), not on work the re-entry adds. The profile shares
above say where the call path stalls, not what removing a piece buys.

The absolute cost holds up when measured directly: a `recur` loop of 10M
iterations calling `increment(value)` took 405 ms against 171 ms with
`value + 1` written in place, 23.4 ns more per iteration (PGO build of
37083ae, medians of 7 interleaved runs). That is the call and return plus
the callee's three instructions. What the redesign would buy has to be
bounded by removing real work from the path (the locals vector, the frame's
size, the atomic counts), not by moving where the path stalls.

### Frame size: about 3 ns a call for 80 bytes

Module functions' closures are already immortal once the entry program
initializes (`run_program_settled` calls `immortalize_code` before
`main`), so a call to one makes no atomic read-modify-write; the profile's
`sync.rs` samples were the count loads stalling. That test had nothing to
remove and was not run.

`Frame` is 136 bytes; the fields every call uses (closure, instruction
pointer, stack base, locals, scope depth) need about 56, and the call span,
cleanup scopes, provided-argument bitmap, and cleanup fields take the
other 80. Moving those out touches about 75 sites, so a reverse
perturbation bounded it first: 80 bytes of padding, written on every push
and read on every pop, made the frame 216 bytes. PGO A/B against
8499cef, 9 interleaved rounds: tuned 1.02x, hold-out 1.01x; `fib` 1.07x
and `defer-errors` 1.07x, `function-call` 1.04x, the real programs
0.99-1.02x (`crawl-game` 1.02x). Per call that is 2.7-2.8 ns for 80 bytes
in `fib` and `crawl-game` alike.

Shrinking the frame by the same 80 bytes would therefore save at most
about 3 ns of the 23 ns call, some 7% of `fib` and 1-2% of the real
programs. Not worth the change alone; worth folding into a larger call
path change if one goes ahead.

### The locals vector: about 2-4 ns a call

Moving locals onto the operand stack would rewrite every local access
path, so the same doubling bounded what it could save: each exact
positional call (`enter_positional_closure`) first took a second vector
from the pool, filled it to the callee's local count, wrote its argument
slots with `nil`, cleared it, and returned it. PGO A/B against 2f41714,
9 interleaved rounds: tuned 1.03x, hold-out 1.03x; `fib` 1.04x
(1.6 ns a call), `crawl-game` 1.04x and `crawl-crowd` 1.02x (about 4 ns a
frame), the other real programs 1.00-1.02x. The doubled work writes
`nil`s where the real one moves arguments, so it reads a little low.

Where the call's 23 ns stand:

| piece | removing it buys |
|---|---|
| leaving and re-entering the dispatch loop | nothing (1.00x) |
| atomic closure counts | nothing for module functions, already immortal |
| the frame's 80 cold bytes | at most about 3 ns |
| the pooled locals vector | about 2-4 ns |

Together that is at most about 7 ns. The other 16 or so are spread over
the call and return instructions' own dispatch, the arity and binding
checks, the global read, the call-span lookup, frame bookkeeping, and the
stack truncation, with no piece large on its own. A call path redesign
that took all of these together could bring a call to perhaps 15 ns:
`fib` about 0.75x, the real programs 3-6%. That is worth doing when the
call path is next opened, but it does not close the 2.3x gap to CPython.

Across this round (checks, quickening, reference counts, allocations,
dispatch count, and the call path), the costs are spread thin: the largest
single removable piece is single-digit percent of a real program.
Interpreter work from here buys percents, as the 2026-11-14 decision
expected; a 2x step needs code that keeps values in machine registers
between operations, which only a native-code tier provides.

### Two runtime fixes from the native-tier gate (2026-11-18)

Gate 0 of [native-tier.md](native-tier.md) profiled Crawl's sight cast and
found two costs that both tiers pay, both cheap to remove:

- **One-character strings.** `row[x]` built a new string, two allocations
  and two frees, for every character read. With `threads`, an ASCII
  character now comes from a table of 128 immortal strings shared by every
  thread. Appending to one copies it, as appending to any shared string
  does. Builds without `threads` allocate as before.
- **Module `val`s read through a map.** A module's export map holds its
  names as live bindings, so `level.WIDTH` pushed a `Value::Binding`. Every
  use then resolved it again on the slow pop path, and arithmetic on it
  missed the in-place numeric path. A map read now returns an initialized
  `val` as its value (`Value::read_out`). That value can never change, so
  this is the same value the later resolution would give. A `var`, a task
  variable, and a `val` that has not run yet (an import cycle) stay
  bindings. A module-level `val w = level.WIDTH` now holds the value
  rather than an alias of the binding.

PGO A/B against `de4631a`, 9 interleaved rounds: tuned 0.99x, hold-outs
1.00x. The gain is on the Crawl workloads: `crawl-ticks` 0.94x,
`crawl-crowd` 0.97x (spread 1%), `crawl-game` 0.98x (spread 2%),
`crawl-pages` 0.97x (hold-out, inside its spread). Everything else is
within its spread.

## Where the benchmarks stand after strict typing (2026-12-06)

Slug `30c531d` (profile-guided, mimalloc, native tier on), after the switch
to strict typing, against the same CPython 3.15.1 (`20261021`) on the same
Apple M3. Two 15-sample `make bench-source` runs on the same executable,
averaged; they agreed within 2%. A first run was dropped because another
test suite was running alongside it, and the two kept runs waited for that
suite to finish. CPython still ran 4% slower than on 2026-11-14 (startup
11.8 ms against 10.7), so some background load remained; Slug's own times
are the measure to compare. "At `ad2773a`" is the 2026-11-14 ratio, and the
last two columns are each runtime's median against its own median then.

| workload | Slug ms | 3.15 ms | less startup | at `ad2773a` | Slug time | 3.15 time |
|---|---:|---:|---:|---:|---:|---:|
| startup | 4.1 | 11.8 | - | - | 1.18x | 1.10x |
| function-call | 5.6 | 13.9 | 0.68x | 1.74x | 0.73x | 1.06x |
| binary-trees | 9.0 | 15.5 | 1.31x | 1.92x | 0.76x | 1.03x |
| fannkuch-redux | 24.6 | 17.8 | 3.40x | 3.73x | 0.90x | 1.04x |
| shared-append | 57.3 | 58.1 | 1.15x | 1.11x | 1.04x | 1.01x |
| higher-order | 17.6 | 16.6 | 2.78x | 2.60x | 1.03x | 1.04x |
| closure-accumulate | 23.4 | 20.8 | 2.14x | 2.58x | 0.84x | 1.03x |
| fib | 9.6 | 21.5 | 0.57x | 2.37x | 0.35x | 1.03x |
| defer-errors | 27.2 | 21.1 | 2.48x | 3.12x | 0.84x | 1.06x |
| word-frequency | 13.2 | 17.3 | 1.64x | 2.22x | 0.81x | 1.05x |
| string-building | 7.4 | 14.4 | 1.27x | 1.41x | 0.98x | 1.06x |
| expression-evaluator (hold-out) | 78.1 | 37.4 | 2.88x | 3.06x | 0.95x | 1.03x |
| graph-search | 9.6 | 13.8 | 2.71x | 2.10x | 1.09x | 1.04x |
| text-wrap (hold-out) | 23.7 | 18.5 | 2.90x | 4.06x | 0.74x | 1.05x |
| typed-n-body | 5.0 | 12.8 | - | - | - | - |
| typed-spectral-norm | 4.9 | 11.8 | - | - | - | - |

With startup removed, the geometric mean over the same 13 workloads is 1.7x
slower than CPython 3.15, down from 2.3x: tuned 1.6x (2.2x), hold-out 2.9x
(3.0x). Across the 13, Slug takes 0.82x as long as at `ad2773a`, while
CPython took 1.04x. `fib` (0.35x) and `function-call` (0.73x) now run faster
than CPython, mostly because of the native tier (merged 2026-11-21). Their
"less startup" ratios rest on 1.5-5.5 ms of Slug work, so treat them as
rough. `graph-search` (1.09x) is the one workload that got slower beyond
noise, and it has not been looked into. Startup rose from 3.5 ms to 4.1 ms
(1.18x), which is more than CPython's 1.10x drift. The workloads were
rewritten for strict typing in `4bdd881`, so these are typed programs: the
same algorithms with annotations, not identical sources.

The real programs:

| workload | Slug ms | 2026-11-14 | ratio |
|---|---:|---:|---:|
| invaders-game | 210 | 307 | 0.68x |
| crawl-game | 284 | 325 | 0.87x |
| crawl-ticks | 322 | 306 | 1.05x |
| crawl-history | 1,140 | 1,176 | 0.97x |
| crawl-pages (hold-out) | 502 | 439 | 1.14x |
| crawl-crowd | 840 | 811 | 1.04x |
| http-server | 277 | 330 | 0.84x |
| tiny-interpreter | 681 | 186 | - |
| stack-machine (hold-out) | 85.5 | - | - |
| queens-knapsack (hold-out) | 13.7 | - | - |

These are less comparable than the small programs. Invaders, Tiny, and HTTP
were replaced in `4bdd881` with the typed eval references they copy, Crawl's
modules have changed with the game, and wall time includes type checking.
`tiny-interpreter` is a different program now. Split with `slug compile`
and `slug run`, it is about 250 ms compiling, most of it checking its
mutually recursive syntax tree and value types (the changelog records
0.28 s), and about 455 ms running. `crawl-pages` is about 210 ms compiling
and 340 ms running, so its 1.14x is likely checker time. The others compile
in 20-35 ms. Checking these two is the obvious next target.
`stack-machine` and `queens-knapsack` are new hold-outs since 2026-11-14,
and these are their first recorded times.

## What strict typing opens up (2026-12-06)

Slug has been strictly typed only since 2026-12-05: every value has a
static type, and the runtime checks left are entry checks, results of calls
through function values, schema fields, `foreign` results, conversions, and
`cfg` reads. Two measurements bound what more use of the types could gain
before anything is built.

### Removing every check: 0.97x

A build whose compiler emits no runtime checks at all
(`experiment/no-checks`, `emit_check` returns at once), against `ac94de41`,
7 padded PGO rounds. Every workload printed its expected output.

| workload | ratio | workload | ratio |
|---|---:|---|---:|
| crawl-game | 1.02x | crawl-pages (hold-out) | 0.95x |
| crawl-ticks | 0.98x | crawl-crowd | 0.97x |
| crawl-history | 0.96x | tiny-interpreter | **0.64x** |
| expression-evaluator (hold-out) | 0.97x | everything else | 0.97-1.03x |

Geomean: tuned 0.97x, hold-out 0.98x. Calls by name to a module's own
functions already enter past their checks (proven calls), and most checks
left test only a value's kind, in place. The one costly kind is
`tiny-interpreter`'s deep `CallResult` checks of `[Value]|nil` and
`[Value]` through function values (about 600k a run), as diagnosed when
the benchmarks were retyped. Crawl's peak RSS also fell 8-13% without
checks, which is not yet explained.

### Index reads by the receiver's static type

A counting build (`experiment/site-types`) wrote each index site's
receiver type and key kind at compile time and counted the reads each site
made at run time, with the native tier off. Shares of all index reads:

| workload | record, constant key | map, constant key | other large shares |
|---|---:|---:|---|
| crawl-game | 39% | 20% | list 13%, str 11%, bytes 9% |
| crawl-history | 27% | 8% | map by computed key 24%, list by constant 17% |
| crawl-crowd | 23% | 17% | list 17%, str 12% |
| crawl-ticks | 13% | 22% | list 20%, map by computed key 16% |
| crawl-pages (hold-out) | 16% | 10% | str 23%, list 15%, bytes 13% |
| tiny-interpreter | 72% | - | map by computed key 18% |
| queens-knapsack (hold-out) | - | - | struct 60%, list 40% |
| invaders-game | - | 2% | bytes 57%, tuple 26% |
| http-server | 6% | 2% | bytes 41%, str 18% |

Struct reads, which made compile-time struct positions look irrelevant in
2026-11, are still rare outside `queens-knapsack`; but typed Crawl now
reads records with constant keys, 13-39% of its reads. Width subtyping
means a record type does not fix a field's position, so a layout needs
shapes and a per-site cache, not a static offset.

### Candidates

1. **Function values carry their signature,** so a call through one need
   not check its result: the check moves to where a function of unknown
   signature (a host's, a conversion's) gets a function type. Bound:
   `tiny-interpreter` 0.64x, the rest about 1.00x.
2. **Record shapes with per-site caches** for constant-key record reads.
   Next step: price one read with a perturbation build before designing.
3. **Static types in chunk metadata for the native tier,** which today
   learns kinds only from entry checks: numeric kernels with list and
   record reads, and unboxed calls (`fib(35)` 0.19 s against Rust's
   0.04 s).
4. Small: proving cross-module calls (inside the 2-5% bound), tuple reads
   by constant index (cheap already), typed arithmetic (trusted bytecode
   measured 1.00x in 2026-11).

### Function signatures decide result checks (2026-12-06)

Candidate 1, as [decided](../decisions/2026-12-06-function-signatures-decide-result-checks.md):
a function literal with a result annotation records it in its chunk, as
the canonical form of its lowered check, and a call through a function
value whose only check is its result's (`CallPositionalResult`) returns
past the check when the callee's form is the same. Native code asks before
the call and branches past the match. Nothing a program sees changes.

In `tiny-interpreter` the comparison runs about 600,000 times a run and
holds for 465,000, the scopes' `find`. The other 135,000 are `must(...)`,
a generic call whose result is a type parameter, which this does not
cover: its check, the "generic call" row of the annotation-checks page,
remains.

A first build skipped only in the interpreter, and measured 1.00x on
`tiny-interpreter`: its hot callers run as native code, which ran the
check after the call. With the native tier off it ran 0.699 s to 0.541 s.

| workload | ratio |
|---|---:|
| tiny-interpreter | **0.78x** |
| everything else | 0.97-1.02x, inside spread |

7 padded PGO rounds against `ac94de41`: tuned 0.99x, hold-outs 1.00x.
The no-check ceiling was 0.64x; the rest is the `must` check.

### `must` no longer checks what it gives back (2026-12-06)

The rest of `tiny-interpreter`'s checks: `must(owner.find(name))`, a
generic call with an argument holding functions (its `[Value]` holds
closures' scopes), checked its result because a type argument might come
from an unchecked function. That only matters when the callee can call
such a function for a value of a type parameter: when its parameters put
a type parameter in a function type, or in a generic struct or enum, whose
fields may. `must<T>(value:T|nil):T` does not, so it returns only what it
was given.

Looking into generic structs' and enums' fields found a hole the old rule
had too: a `get: fn<T>` field of a `Box<num>` was not seen, so a generic
`open` calling `b.get()` let a converted function's `str` into a `num`.
Their fields now count.

| workload | ratio |
|---|---:|
| tiny-interpreter | **0.85x** (0.66x of `ac94de41`; ceiling 0.64x) |
| everything else | 0.96-1.02x |

7 padded PGO rounds against `d1d73dfd`: tuned 0.98x, hold-outs 1.00x.
`stack-machine` (hold-out) at 1.02x is just outside its 1% spread; it
makes no generic call with function arguments, so this is likely layout
noise. Candidate 1 is done: what is left of `tiny-interpreter`'s checks
costs about 3% of the no-check ceiling.

### Record reads cost 2-3 ns each (2026-12-06)

Candidate 2, record shapes for constant-key reads, priced before any
design. Two builds:

- **Doubled lookups** (`experiment/read-double`): every constant-key map
  or struct lookup runs twice, the extra one kept by `black_box`. Against
  `0a95cb94`, 7 padded PGO rounds: tuned 1.01x, hold-outs 1.00x.
- **Counts** (the site-survey build, native tier off): hinted map reads
  that hit their remembered position, misses, and constant-key struct
  reads.

| workload | lookups | hint hits | added | per lookup | share of run |
|---|---:|---:|---:|---:|---:|
| crawl-game | 3.96M | 99.99% | 11.9 ms | 3.0 ns | 4.2% |
| crawl-crowd | 3.76M | 99.9% | 12.0 ms | 3.2 ns | 1.4% |
| crawl-history | 3.05M | 99.9% | 6.9 ms | 2.3 ns | 0.6% |
| crawl-ticks | 1.63M | 99.7% | 4.5 ms | 2.8 ns | 1.4% |
| crawl-pages (hold-out) | 1.13M | 99.9% | 2.6 ms | 2.3 ns | 0.5% |
| tiny-interpreter | 1.86M | 99.99% | 0.4 ms | 0.2 ns | 0.1% |
| http-server | 0.19M | 82% | 4.2 ms | 22 ns | 1.5% |
| invaders-game | 0.17M (60% struct) | 99.9% | 1.8 ms | 10 ns | 0.9% |

The remembered position already does what a shape would: a hit is one
key compare at a known index, about 2-3 ns, so all constant-key lookups
together are 0.5-4% of a run, and record-typed ones about two thirds of
that. A shape check plus a load would still cost something, so shapes
would save at most 1-3% on Crawl, less elsewhere. `tiny-interpreter`'s
0.2 ns is below what the doubling can resolve; its reads are cheap or
mostly in native code. `http-server` misses its hints on 18% of reads,
maps of varying shape, at 22 ns each: still 1.5%.

So record reads are not worth shapes for speed. If records get a fixed
layout, the case would be building and merging them (13% of the gate-0
function's native time, 2026-11-17) or memory, not reads; neither is
measured yet.

### Static types for the native tier: little to gain now (2026-12-06)

Candidate 3, priced before building. What static types could give native
code, and where it stands:

- **Numeric kernels already form.** `typed-n-body` and
  `typed-spectral-norm` compile to arithmetic on unboxed numbers from their
  entry checks alone; types add nothing there.
- **Exits are calls, not guards.** About half of native activations
  finish in the interpreter (`invaders-game` 34k of 71k, `crawl-game` 20k
  of 31k). Counting exits by site (branch `experiment/exit-sites`) found
  every counted site a call: to a function without native code yet, and
  the callers leaving with it. That is tiering, not types.
- **Where types would matter:** callee result types, for calls between
  compiled functions passing numbers in registers (`fib(35)` 0.19 s against
  Rust's 0.04 s, but no real program here is recursive numeric code); and
  element and field types, for kernels with list and record reads, which no
  benchmark has in a hot loop (Invaders' byte reads are already known to
  give numbers).

Native modes, best of 3 PGO runs:

| workload | off | on | `all` (compile every function at first entry) |
|---|---:|---:|---:|
| invaders-game | 0.346 s | 0.232 s | 0.304 s |
| crawl-game | 0.392 s | 0.307 s | 0.410 s (129 ms compiling, 0 exits) |
| crawl-crowd | | 0.867 s | 1.261 s |

`crawl-game` with no exits and the compiling taken out would run about
0.28 s: better tiering, calling a function without native code without
leaving, is worth about 9% there. That is a comparison across modes, not
an A/B, and a tiering item rather than a typed one.

So the typed line closes here: candidate 1 took `tiny-interpreter` to
0.66x; candidates 2 and 3 measured too small to build. Left open: checking
function values at the boundary (1b, its own decision), pricing record
construction and merging, and the tiering item above.

## Compiled code re-checking parameters (2026-12-21)

Profiling `slug.text.regex` found three routes on which compiled code ran a
function's parameter checks where the interpreter skips them. A `list<T>` check
reads the whole list.

- A function with a captured parameter had no re-entry past its checks, so
  proven calls and full `recur`s checked everything (quadratic).
- A call past the checks into a function with defaults was ignored, for the
  same reason (quadratic).
- A full `recur` rewinding to instruction 0 to reach native code checked again,
  whether native code took the frame or declined it.

A/B against f1ff7a005 (PGO, 7 rounds, load 4-6): crawl-crowd 0.42x,
crawl-history 0.57x, crawl-pages 0.59x (hold-out), tiny-interpreter 0.85x,
nothing slower beyond its spread. Geomean tuned 0.91x, hold-out 0.88x.

Open: a compiled call to an uncompiled callee still leaves compiled code
(`slug.string.ord` is uncompiled for its `CallSpreadPooled`).
