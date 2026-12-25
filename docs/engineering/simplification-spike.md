# Simplification spike

Research spike on `spike/simplify` (started 2026-12-24): how much simpler can
the implementation become without losing capability, safety or performance?
Not a commitment to merge. Negative results are recorded here with the reason
they failed. The goal is fewer things to understand, not fewer lines.

The plan is a suggestion, not a contract.

## Baseline: master 0ae5bc1c (2026-12-24)

Host: this Mac, run with nothing else active. `SLUG_HOME` set to the repo.

- Release executable (LTO, 1 CGU, stripped, no PGO): 5.4 MB.
- PGO executable (`target/pgo/slug`): 6.2 MB.
- Startup (`startup.slug`, PGO): 3.9 ms median. Peak RSS of hello-world: 6.1 MB.
- Source lines (`src/`): slug-vm 33.3k, slug-frontend 34.9k, slug 8.0k,
  native-tier 7.0k, desktop-loader 6.9k, native-manifest 2.2k,
  native-adapter 1.7k, others under 1.4k each. About 96k in total.
- Test lines: about 36k, of which 27k are CLI tests in `crates/slug/tests`.
- `unsafe` occurrences in `src/`: native-adapter 59, native-tier 48,
  desktop-loader 33, vm 12, slug 4, embedded-build 1; frontend 0.

### Source benchmarks (PGO, 15 samples, median)

Hold-outs are marked.

| workload | ms |
|---|---|
| startup | 3.886 |
| function-call | 5.620 |
| typed-n-body | 4.970 |
| typed-spectral-norm | 5.005 |
| binary-trees | 9.097 |
| fannkuch-redux | 25.168 |
| shared-append | 57.435 |
| higher-order | 16.880 |
| closure-accumulate | 22.648 |
| fib | 9.935 |
| defer-errors | 27.779 |
| word-frequency | 13.801 |
| string-building | 7.522 |
| expression-evaluator (hold-out) | 57.136 |
| graph-search | 10.107 |
| text-wrap (hold-out) | 25.143 |
| polymorphic-record (hold-out) | 240.403 |
| invaders-game | 234.374 |
| crawl-game | 329.097 |
| crawl-ticks | 366.409 |
| crawl-history | 1180.531 |
| crawl-pages (hold-out) | 541.222 |
| crawl-crowd | 915.591 |
| http-server | 279.610 |
| tiny-interpreter | 471.644 |
| stack-machine (hold-out) | 102.754 |
| queens-knapsack (hold-out) | 14.345 |
| regex-scan (hold-out) | 169.422 |

Absolute times drift up to 30% within a session; compare candidates only with
interleaved `make bench-ab`, never against this table.

## Candidates

1. (Done: experiment 1.) Two forms of many bytecode ops. The compiler emits inline ops
   (`GetGlobal(String)`, `Interpolate(Vec<String>)`); `Program` rewrites them
   to `...Pooled(id)` twins in `pool_instruction_metadata`
   (`bytecode/program/mod.rs`), and `pack_instruction` then lowers the pooled
   twins to `PackedInstruction`. So 26 ops exist twice in one `Op` enum, and
   the verifier, the native tier and `vm/native.rs` carry arms for both
   although execution only ever sees the pooled form. Idea: lowering interns
   directly (or inline and pooled become two types, not one enum), so the
   inline variants, the rewrite pass and the unreachable arms go.
   Tests build many inline ops by hand (about 80 uses), which would need to
   move to a builder helper.

## Experiments

### 1. One form per bytecode op (kept, `46f502b5`)

Candidate 1, confirmed and done. Packed chunks store only ids and unpacking
only returns id forms, so the inline arms after installation were dead.
Lowering now holds a `ProgramBuilder` for the whole compilation and interns as
it emits. Removed: 23 inline `Op` variants, `ReadSource::Global(String)`, the
`pool_instruction_metadata` pass, the `unreachable!` arm in packing, and the
duplicate arms in the verifier, `NativeOperation` and the native tier.

The alternative of chunk-local pools remapped by `add_chunk` (as spans are)
was not tried: it keeps a remapping pass over every op that carries an id.

Measured against 0ae5bc1c:

- `crates/*/src`: +525 / -688 lines. Tests: +316 / -217.
- Release executable: 5,671,664 to 5,638,576 bytes (-33 KB). PGO: -17 KB.
- `make bench-ab`: geomean 0.99x tuned, 0.99x hold-out; no workload outside
  0.97x to 1.02x.
- Peak RSS: unchanged. Hello-world 6.1 MB on both. `http-server` reads 24 or
  27.5 MB on either binary according to when the background native compile
  lands (14.5 and 14.7 MB on both with `SLUG_NATIVE=off`), so a single median
  can move 4 MB with no code change.
- Behaviour: every metadata pool holds the same entries as master for all 28
  benchmark programs, and `slug report` uses the same names. Only the order
  differs: ids are assigned as code is emitted, so `.cslug` files can differ
  by a few bytes (names with larger ids take a byte more).
- Passed: `make lint`, `make test`, slim, cooperative, the native tier suites,
  clutches, the Crawl archive, docs and website checks, and the ESP32-S3
  checks.

Cost: a chunk built by hand is now tied to the program its ids came from.
Tests that build bytecode call `program.intern_global_name` and friends, and
those methods are public on `Program` and `ProgramBuilder` (an unstable
in-process boundary, not a stable API). Using one program's ids in another
fails verification when the id is out of range; an in-range id would
silently name something else.

Found on the way, and the next thing to look at (candidate 2): with one form
per op, `Op` and `PackedOpcode` are nearly one to one, joined by the pack and
unpack code in `packing.rs`. After installation only the verifier and the
native tier's lift read unpacked `Op`. `NativeOperation` is a third, partial
copy. Decide whether `Op` needs to outlive lowering before trimming
`NativeOperation` on its own. Leave the packed dispatch loop alone: see the
2026-10-12 record in `docs/planning/vm-optimization.md`.

### 2. Does `Op` need to outlive lowering? (yes; read-only, no code)

The question was whether the verifier and native tier could read packed
instructions, so that `Op` could go. They should not. `a`, `b` and `c` are
untyped and irregular: `MatchCase` stores target before operands,
`ConstantBinary` leaves `a` empty, `CallPositional` uses `b` as the proven
flag, and liveness hides move bits in operands that unpacking strips. Today
those rules live mostly in packing, liveness and dispatch; reading packed
instructions would spread them through every verifier and lift match.

Not tried: the reverse, executing a compact typed `Op` and dropping
`PackedOpcode`. `.cslug` would still need stable tags and a per-variant
operand encoding, so much of pack/unpack would move into the codec, and the
dispatch loop would be rewritten.

Smaller candidates this turned up, none started:

3. `NativeOperation` copies the `Op` variants `native_operation` runs. Now
   that `Op` carries only ids and scalars it could take `Op`. Keep the two
   from drifting: an op the compiler selects but the VM does not handle must
   fail a test, not fall back to the interpreter silently.
4. Verification unpacks a whole `Chunk`, cloning name, parameters, constants
   and captures only to read them.
5. `invalid_instructions` / `builder_limit_error` may duplicate what
   verification rejects anyway, since oversized operands saturate. Unproven.
6. The opcode set is listed by hand four times: `PackedOpcode`, `OPCODES`,
   pack and unpack.

### 3. `NativeOperation` removed (kept)

Candidate 3. `native_operation` takes `Op`, and `Vm::has_native_operation`
replaces the three lists of the same instructions (`NativeOperation::of` and
two in the native compiler).

The trade: the enum made a missing case in the VM a compile error. Now it
would fall back to the interpreter, so a test enumerates every opcode and
runs each one the predicate accepts, and a debug assertion names one that no
case handles. Removing the `Map` case on purpose failed that test.

- `crates/*/src`: +91 / -128 lines, the new test included.
- Release executable: 5,638,576 to 5,638,560 bytes.
- `make bench-ab` against `cd75d747`: geomean 0.99x tuned, 1.00x hold-out;
  no workload outside 0.94x to 1.02x.
- Passed: lint, tests, slim, cooperative, the native tier suites, clutches,
  the Crawl archive and the ESP32-S3 checks. Lint, tests, slim, cooperative
  and two native suites ran again after the test and rename.

Seen on the way: the `UpdateCapture` case repeats the body of `native_update`.
The larger question is how much of the `native_*` code in `vm/native.rs`
restates what the interpreter already does.

### 4. Is `vm/native.rs` a second implementation? (mostly not; read-only)

The value logic is already shared with the interpreter: `copy_value`,
`construct_struct`, `list_append`, `matches_pattern`, `binary_values`,
`apply_update` and so on. By role, the file's 1,444 lines are about 361 that
run an instruction, 429 for reads, unary operators, closures and matching, and
473 for calls and frames.

What repeats is the sequence around the shared cores, chiefly for updates and
copies (check that it cannot fail, release the variable, apply, assign). It is
written twice because the two sides fail differently. The interpreter consumes
its operands and raises. Native code must get its operands back untouched, so
that the interpreter can rerun the instruction and raise there.

Builtin calls already avoid this: `native_invoke` declines only before
anything runs, and reports a failure past the call (`exit_after_call` and
`NativeFailure`). Option: give `native_operation` the same contract, so one
function per instruction takes owned operands and returns a value or
`(kind, message)`, for both sides. The hand-back protocol and the operand
restoring in `runtime.rs` would go. Prototyped later: see experiment 20. To prove first:

- Spans, traces and `defer` actions match at the failure exit. A moved operand
  must not be a local that a `defer` can still read.
- A failed operation leaves the variable unchanged, as now.
- Plain numbers are not `update_cannot_fail`, so "decline unless it cannot
  fail" is no substitute: `total = total + i` would leave native code.
- The interpreter's handlers find the closure through the top frame; a shared
  function needs it passed in. Share only handlers already out of line
  (`ListAppend`, `ListPrepend` and global reads are inline on purpose), and
  measure.

The fallback, if the failure exit cannot be matched, is shared functions under
today's contract: less gain, less risk. Either way the gain is modest, perhaps
a couple of hundred lines (an estimate).

Metrics differ today, without changing behaviour: native `+:` on bytes records
no collection update, and a copy or update that fails in native code is
recorded again when the interpreter reruns it.

Also duplicated: closure construction (four places), and the frame built by
`enter_native_call` and `push_native_frame`.

An open question beyond this file: [remove structs](../decisions/2026-12-19-remove-structs.md)
keeps the struct implementation for enum payload cases. Whether payload cases
need a value kind, schema and instructions of their own has not been examined
here.

### 5. Can enum payload cases stop being structs? (no; read-only)

[Remove structs](../decisions/2026-12-19-remove-structs.md) kept the struct
value for payload cases. A map cannot replace it without changing what
programs see. Probed with a release build: a payload value equals no map and
no other case with the same fields, is `_: map` to nothing, may be a map key,
refuses `+` with an unknown field, and prints as `struct {...}`. JSON has its
own `$struct` form, and `Result.Ok` patterns need the case's identity. A map
carrying a hidden tag would move those rules into the most used collection,
to save a type that is 201 lines (`value/structs.rs`).

`StructCopy`, `CopyGlobal` and `CopyGlobalUpdate` are not leftovers: `+` with
a map literal emits them for maps too. Their names mislead.

Found instead: `copy` is rejected by the only parse route
(`copy_removal::reject_copies`), so the arms handling `ExprKind::StructCopy`
after parsing (checker, constraints, forks, updates, lowering) cannot run.
The variant itself is still needed to build the fix. All of it, with the
`struct` diagnostic, is already due to go in 0.12.0
([releasing](releasing.md), "Removing deprecated code").

Not examined: whether `MatchType::Schema` is reachable from source (it has a
`.cslug` tag and a VM test), and whether `DeclaredStruct` alone could identify
a case, replacing the `Struct(Some(operand))` form.

### 6. How many tree walks does the frontend need to spell out? (read-only)

Ten functions name all 32 `ExprKind` variants. One is the shared traversal,
`Expr::for_each_child`, and two really dispatch on every kind
(`expression_inner` in lowering, `check_expression_inner`). The other seven
mostly recurse into children: `contains_scoped_defer`, `forks::walk`,
`updates::walk`, `validate_expression_inner`, `collect`,
`collect_known_calls` and `collect_nil_partitions`. They could keep their
special arms and send the rest to the shared traversal, so a new kind would
need three exhaustive matches, not ten. Perhaps 400 to 500 lines, a rough
estimate.

The hand-written lists disagree, and it shows. Probed on 4d0a33cc:

- A `fork` in a tag argument or an enum payload default passes the check for
  forks during initialization and fails only when run (fixed in experiment 8).
  One in a foreign default passes too, rightly: that default is never
  compiled.
- Nil inference (`collect_nil_partitions`) does not enter `match`, indexing and
  other kinds. A body that works inside `if` is rejected in a single-arm
  `match`, or in an index.
- Simply visiting every child there is wrong: it matches names without scopes,
  so a `match` pattern that rebinds a parameter's name then rejects a program
  that works today.

For an implementation:

- Add a fallible `try_for_each_child` and build `for_each_child` on it.
- It does not visit expressions inside patterns, so walkers that handle
  patterns keep their `Declare` and `Match` arms.
- Deliberate skips stay explicit (nested functions in the constraint walkers,
  for one). Visit order differs for tags in `collect_known_calls`.
- A fallback arm stops the compiler asking each walker about a new kind. The
  exhaustive lists did not prevent the gaps above.
- Keep today's skips in the fork and nil walkers until the behaviour changes
  are agreed; each is its own change with a test.

Also seen: `collect` and `collect_known_calls` repeat the same path and join
logic for `if`, `match`, `select` and short-circuit operators. One flow walk
may be the larger win, with more risk. Not examined further.

### 7. The frontend walkers use the shared traversal (kept)

The work from experiment 6, with behaviour unchanged. `Expr` gained
`try_for_each_child`, and seven walkers keep only their special cases and
deliberate skips. A new expression kind now needs three exhaustive matches,
not ten.

- `crates/*/src`: +97 / -681 lines.
- All 290 `.slug` files in the repo give the same exit code, diagnostics and
  `.cslug` bytes as before, checked after each commit.
- `make bench-ab` against `ef063b88`: geomean 1.00x tuned, 1.00x hold-out;
  no workload outside 0.99x to 1.02x. Release executable unchanged in size
  (32 bytes smaller).
- Passed: lint, tests, slim, cooperative, the native suite on whole programs,
  clutches and the Crawl archive.

The gaps in experiment 6 are still there, now written as explicit skips.

### 8. The fork check enters tags and enum defaults (behaviour change)

Agreed separately, as the spike otherwise preserves behaviour. A `fork` in a
tag argument (on any declaration) or an enum payload default during module
initialization is now reported when compiling, not when run, with a test for
each position. A foreign parameter's default stays unchecked: it never runs.

### 9. Where the `unsafe` is (read only)

About 150 occurrences in `src/` (see the baseline). The figure is a poor
measure on its own: it counts function pointer types and the paired Unix and
Windows versions, and misses trusted code with no keyword (the loads and
stores `compile.rs` emits, the C that `slug-native-manifest` generates, and
safe functions with preconditions, such as `copy_bytes` and the runtime's
`extern "C"` helpers). Stating those preconditions honestly would raise it.

| Where | What it is |
|---|---|
| native-adapter `raw.rs` | Reading shim tables, calling entries, and the producer functions: the C interface |
| native-tier `runtime.rs` | 26 helpers generated code calls, most repeating one contract, and the value layout |
| desktop-loader `dynamic_library.rs` | Opening, looking up and closing libraries on each platform |
| vm `sync.rs` | `Code`, `SoloCell`, `Sendable` |
| slug `watch.rs` | Signals |

Candidates, neither prototyped:

1. **Never unload native libraries** (tried: experiment 10). Where threads are
   on, a module's natives become immortal when it initializes, so a library in
   use mostly stays loaded already. Deciding so would remove the
   close calls on both platforms, the lease, the list of libraries kept for
   foreign workers and perhaps the `owner` argument. It reverses part of
   [Deterministic native clutch shutdown](../decisions/2026-09-07-deterministic-native-clutch-shutdown.md).
   To check first: builds without `threads`, a failed install, and Windows,
   where a loaded DLL cannot be replaced. Resources must still be released.
2. **State the helper contract in types.** `extern "C"` functions can take
   `&Context`, `&Value` and `&mut MaybeUninit<Value>`, so most simple helpers
   would need no `unsafe`. This states the trust in generated code once; it
   does not remove it. To check first: that no call passes an output slot, or a
   moved operand, that is also another argument, which references forbid and
   pointers allow. `native_call`, `native_cleanup` and `native_exit` stay raw.

Left alone: `Code` has measured fork scaling behind it
([decision](../decisions/2026-11-08-immortal-code-objects.md)); the producer
functions are a versioned C interface; the signal code is small.

Verification: that decision says `Code`'s `unsafe` is checked by Miri. It was,
when it landed, but nothing in the Makefile or CI repeats it (CI does run
ThreadSanitizer on the fork fixtures). Run today, the 8 `sync` and 2 `value`
tests pass; the 4 allocations Miri reports as leaked are what three tests make
immortal on purpose. A run of all `slug-vm` unit tests printed no result in ten
minutes and was stopped. A Miri job limited to `sync` would be cheap (42 s).

### 10. Native libraries are never closed (kept; accepted 2026-12-24)

Closes were logged in the four native CLI suites and the desktop loader's
unit tests; only `tests/typed_native.rs` closed any. A close here is the last
lease dropping; `dlopen` counts, so it need not unmap.

| Build | Opens | Closes | Where the closes came from |
|---|---|---|---|
| with threads | 26 | 7 or 8 | 7 from rejected clutches; once, not reproduced, one after a successful test |
| without | 26 | 17 | rejected clutches and ordinary VM teardown |

So experiment 9 overstated it: a rejected clutch's library was closed, and a
build without threads closed libraries routinely.

Now no path closes one. Two commits: the loader (close calls, the shared lease,
the list kept for foreign workers), then the adapter's `owner` argument, which
had nothing left to keep alive. The second changes a public signature of
`slug-native-adapter` and its generated code, and can be dropped on its own.

What no longer has to be understood: when a library may safely close, why
producer libraries differ, and what order teardown must take for that. The
loader and adapter sources are about 70 lines smaller, and `unsafe` in the
desktop loader fell from 33 to 26 (the adapter's count is unchanged). The
adapter's state is still declared thread-safe by an `unsafe` call, since its
`Rc` and `OnceCell` fields remain.

Cost: a process may not see a library rebuilt at the same path after opening
it. That was already so for most libraries with threads on; it is new for
rejected ones, and for builds without threads. It costs no retry in the REPL:
an import that failed on a bad library failed the same way after the library
was repaired, both before and after this change. On macOS a library replaced
by a new file was picked up even with the old one open (a small C program).
Linux and Windows were not tried; Linux is expected to return the old one, and
Windows to refuse to replace the file, which is why one test now stages each
clutch in its own directory.

### 11. What a running program keeps (read only)

macOS, release build, peak physical footprint unless said.

| Program | From source | From `.cslug` |
|---|---|---|
| hello world | 2.4 MB | |
| imports `slug.text.markdown` | 65 MB | 13 MB |
| imports markdown, mustache, json, xml | 70 MB | 16 MB |

The compiler dominates. A source run waiting after the import still holds
65 MB: 43 MB with `MIMALLOC_PURGE_DELAY=0`, so about 22 MB is freed memory the
allocator keeps, and 20 MB is live on the heap (system allocator, `heap`),
against 9.8 MB from `.cslug`.

Live allocations from source, by `malloc_history`:

| MB | What |
|---|---|
| 5.6 | The `members` tables of one module's semantic snapshot |
| 6.1 | Two deep copies of markdown's `Program`: the one installed from the compile cache, and the instance's |
| about 3 | The original `Program` in the compile cache, and the compiler's tables |

So a source run holds three copies of each module's `Program`: cached,
installed, and in the instance. From `.cslug`, the artifact host keeps the
decoded program and installs a copy (3.1 MB of 12.3). The 43 MB footprint with
purging is about 23 MB more than the live heap; that was not broken down.

Three causes, each separate:

- **Instance copy.** Nothing in the binary reads `ModuleInstance.program`.
  Deleting it (tried and reverted) took 2,000 runs of `import()` of an
  initialized module from 0.21 s to 0.07 s, as each one clones the instance.
  (Peaks fell 2 to 5 MB in single runs, within their variation: experiment 12.) The field is public in
  `slug-frontend`; tests were not built in the trial.
- **Interning tables.** `Program` keeps `span_ids` and `source_ids`, which only
  building it reads. `span_ids` is 1.27 MB of each 3 MB copy of markdown.
- **Large map literals.** The checker records a member for every key of a map
  literal, and a `SemanticBinding` is 864 bytes, stored in the table.
  `slug.text.markdown`'s `data.slug` holds literals of thousands of entries. One
  2,125-entry literal alone peaks at 28 MB to compile.

Candidates, in order (the first and third are done, experiment 12): delete the
instance's field; share one `Program` between
the cache (or artifact) and the VM, where `install` takes it by value to intern
string constants, and per-install state in chunks needs checking; keep the
interning tables with the builder, not the program; make `SemanticBinding`
small or shared.

Growth: 5,000 REPL entries, and 5,000 reassignments of a function `var`, left
the server at 2.4 MB, as 100 did. Redeclaring a function is rejected as a
duplicate signature. Longer-lived hosts and other ways of retaining immortal
code were not measured.

### 12. The instance's program copy and the build-only tables (kept)

`ModuleInstance.program`, a public field, is gone, and `span_ids` and
`source_ids` moved from `Program` to `ProgramBuilder`. `Program::add_chunk`,
used by tests and hand-built programs, indexes the spans afresh on each call.
Compiled output of all 290 tracked `.slug` files is unchanged.

| A program importing `slug.text.markdown`, waiting | Before | After |
|---|---|---|
| Live heap, from source | 20.4 MB | 13.7 MB |
| Live heap, from `.cslug` | 9.8 MB | 6.9 MB |

Peak footprint, median of five runs, before and after:

| Program | mimalloc (shipped) | mimalloc, purging at once | system allocator |
|---|---|---|---|
| imports markdown, source | 63.8 to 65.2 MB | 51.4 to 49.4 | 65.0 to 66.6 |
| four imports, source | 69.3 to 71.4 MB | 51.4 to 45.0 | 68.2 to 64.7 |
| four imports, `.cslug` | 16.1 to 13.0 MB | | |

So peak fell from `.cslug` and not dependably from source, where compiling sets
it and allocator layout moves it a few MB either way. 2,000 runs of `import()`
of an initialized module went from 0.21 s to 0.07 s. Two copies of each
`Program` remain from source (cached and installed), and two from `.cslug`.

### Checkpoint against master (`7294bfe3` against `0ae5bc1c`)

`make bench-ab`, PGO, 7 interleaved rounds: geomean 1.00x tuned and 1.00x
hold-out, ratios 0.98x to 1.02x, none slower beyond its spread. Peak RSS is 14
to 22% lower on the four Crawl workloads other than `crawl-game` (`crawl-pages`
87.5 to 68.4 MB) and 8% lower on `tiny-interpreter`; `invaders-game` rose from
26.5 to 27.4 MB.

### 13. Sharing semantic snapshots (tried, not kept)

The module graph deep-copies a `ModuleSnapshot` when it caches it and on every
reuse, and importers only read it, so it can be an `Rc` (a small change in the
frontend: compiled output unchanged, lint clean). Median of five runs:

| Source run | Shipped allocator | System allocator |
|---|---|---|
| imports markdown, peak | 65.3 to 67.0 MB | 66.6 to 59.7 MB |
| four imports, peak | 60.8 to 60.8 MB | 64.8 to 61.3 MB |
| instructions | unchanged | about 1% fewer |

The copies are real, but with the shipped allocator they do not move the peak,
and nothing gets simpler. It would not lower live memory either: the 5.6 MB in
experiment 11 is the one copy the cache keeps. What would reduce that is the
864-byte `SemanticBinding` per member, or not keeping snapshots in a plain run.

### 14. The opcode list written once (kept)

`PackedOpcode`, `BinaryOperator` and `GlobalUpdate` are declared by one small
macro, `listed_enum!`, which also emits each enum's `ALL`, so the separate tag
tables are gone, as is the native compiler's copy of the 20 binary operators.
A missed or misplaced entry in the old opcode table compiled. Two tests were
added first: one pins the 93 opcode names to their tags, which nothing did, and
one unpacks, packs and unpacks every opcode with its operands in every order.

`pack` and `unpack` stay as two matches. Both are exhaustive, so only operand
order was unchecked, which the test now covers. Generating them from a table
would need exceptions for `CallPositionalProven`, the two `ReadIndex` forms,
the moved-local flag and `ConstantBinary`'s unused operand, trading two plain
matches for a private macro language.

### 15. Verification reads compiled chunks (kept)

Candidate 4. Verification and the native tier's view rebuilt a whole `Chunk`
for each compiled one, copying its name, parameters, constants and captures,
only to read them. They now read the compiled chunk and unpack its
instructions alone, so `unpack_chunk` is gone, and with it the only place a
`Chunk` was made from anything but a compiler or a hand. Running a `.cslug`
of four library modules retires about 2% fewer instructions (132.3M to
129.9M, median of five). Compiled output is unchanged.

### 16. Repeated update, closure and frame code (kept)

The repetition noted in experiment 4, sorted by whether it can drift
unnoticed. Worth changing:

- The `UpdateCapture` arm of `native_operation` repeats `native_update` after
  its view and slot checks.
- A frame has `cleanup_action`, `cleanup_recovers` and `cleanup_owner_depth`.
  Every site sets the first exactly when the last is `Some`, and the other two
  are read only for a cleanup action, so one `Option` holds all three.
  `push_native_frame` never sets `recovers` because native code drops
  `onerror` actions and runs defers only on success.
- `Constant` and `MakeClosure`, interpreted and native, each write out the
  `Closure` they make, with its feature-gated fields.
- `rebind_interactive_value` (concurrency) and `rebind_slim_interactive_value`
  (without it) are the same function.

Left alone:

- `Frame` literals: the compiler rejects a missing field, and calls are hot.
- Global updates, interpreted and native: the interpreter handles unresolved
  names, task views and fork errors and consumes its operands; native code
  declines and hands them back. Only the shared failure contract of
  experiment 4 would join them, (prototyped later: experiment 20).

All four were then made. `Frame` holds `cleanup: Option<CleanupAction>`, which
also replaced `NativeCleanup` and the run-time check for a recovering action
without an owner. `made_closure` builds the four closures, `native_update`
serves `UpdateCapture`, and `rebind_closures` serves both interactive builds.
Against the commit before them, `make bench-ab` gave 0.99x tuned and 1.00x
hold-out with no workload slower beyond its spread. `regex-scan` peak memory
read higher in that run; nine repeats of each binary put it 0.8 MB lower. Repeats
also showed `defer-errors` retiring the same instructions (1.01x in time in that
run) and `tiny-interpreter` with the same peak memory (higher in that run).

### 17. Do the combined instructions earn their place? (yes; screened, no code)

Rule set before measuring: a combined instruction is a removal candidate if the
benchmarks stay within 1% overall with the native tier both on and off, and no
workload is repeatably more than 3% slower without it. A temporary switch made
the compiler emit the simpler sequences, so one PGO executable ran both forms:
27 workloads, 5 rounds, identical output. Ratios below are geomeans against
all instructions combined; above 1 is slower.

| Not emitted | native on: instructions / time | native off: instructions / time |
|---|---|---|
| A `LocalConstantBinary` | 1.00 / 1.00 | 1.02 / 1.02 |
| B A and `ConstantBinary` | 1.02 / 1.01 | 1.04 / 1.04 |
| C `CallGlobal` | 1.05 / 1.04 | 1.01 / 1.01 |
| D `ReadIndex`, `ReadIndexConstant` | 1.02 / 1.02 | 1.00 / 1.00 |
| E D and `GetIndexConstant` | 1.04 / 1.03 | 1.03 / 1.02 |

- None passes. `CallGlobal` matters most with native code (`fib` retires 1.96x
  the instructions without it) and the index reads likewise (`crawl-game` 1.08x
  for D, 1.22x for E).
- A is the near miss: free with native code, 2% without, which is what an
  embedded target runs (`typed-n-body` and `fib` about 1.09x).
- The tier compiled the same functions either way (one fewer for B), so none
  was declined. C and D cost far more with native code on than off, which
  suggests it compiles the combined forms better; the generated code was not
  examined, and early exits were not compared separately.
- Time per workload varied by up to about 10% on the shortest ones;
  instructions are the steadier column. The executable's profile was trained on
  the combined forms, which may flatter them.
- Not screened: `ConstantBinary` alone, the in-place updates and matches (they
  change what work is done, not only how many dispatches), `JumpIfFalsePop`,
  and the fork workload D was built for, since D failed without it.

### 18. What the native tier costs and gives (measured, no code)

Three sides, PGO with the same training set, 7 interleaved rounds, identical
output: the shipped build (on), the same executable with `SLUG_NATIVE=off`, and
a build without the `native` feature, so without `native-hooks` or Cranelift.

Gains, as the time without the tier over the time with it:

| | without the tier |
|---|---|
| 27 benchmarks, geomean | 1.19x tuned, 1.22x hold-out |
| Crawl: five benchmarks, then a run ten times longer (1.3 s) | 1.09x to 1.19x, then 1.26x |
| No faster with the tier | `typed-spectral-norm`, `graph-search`, `shared-append`, `tiny-interpreter` |
| Other real programs | `http-server` 1.17x, `invaders-game` 1.44x, `tiny-interpreter` 0.97x |
| `fib(34)`, 130 ms with the tier | 5.4x |
| A typed float loop of two additions, 30M turns, 31 ms (best case) | 29x |
| Hello world start | no difference (6 ms) |

The short benchmarks understate compute-bound code: `fib` is 2.4x at 13 ms and
5.4x at 130 ms. `SLUG_NATIVE=off` on the shipped build is 2 to 4% slower than
the build without the tier: the cost of the hooks, mixed with a profile trained
with the tier on.

Costs:

| | with | without |
|---|---|---|
| Executable | 6.2 MB | 4.1 MB |
| Crates linked | 87 | 51 |
| Peak RSS, geomean of benchmarks | 1.0 | 0.65 to 0.71 |
| `unsafe` uses in `crates/*/src` | 150 | about 102 |

- Memory is spent at run time, not by linking: with `SLUG_NATIVE=off` the
  shipped executable's peak is 0.71 of its peak with the tier on, against 0.69
  for the build without it. Many programs peak 3 to 9 MB higher with the tier,
  and `http-server` 26 MB against 13.5.
- Code: about 6,900 lines in `slug-native-tier`, 1,400 in `vm/native.rs` (only
  its two entry functions are called from the rest of the VM), 500 in
  `tiering.rs` and about 60 other `native-hooks` sites.
- Tests: `test-native-tier`, `test-native-on` and `test-native-all` take about
  130 s locally on a warm build, against 53 s for the interpreter's `test`. CI
  has a Windows job for the tier and steps in the arm64 job.
- Upkeep: of 537 commits since it merged (2026-11-21), 40 touch the tier crate,
  `tiering.rs` or `vm/native.rs`. Of 8 fixes among them, 5 were defects in the
  tier itself.
- Not a way out of the interpreter: it stays either way, as the fallback for
  exits and as the only engine on embedded targets, which gain nothing from
  removing the tier.

### 19. Where the native tier's memory goes (measured, no code)

Four runs of one build separated the parts: native off; the tier installed with
a threshold nothing reaches; chunks compiled but never installed (a temporary
switch); and the tier as shipped. Medians of 9, peak footprint:

| Part | Cost |
|---|---|
| Setting up the tier and its thread | 0 to 0.4 MB |
| Compiling, at the peak | fib 1.8 MB (1 function), `invaders-game` 8, `crawl-ticks` 3, `http-server` 11, `tiny-interpreter` 11, `regex-scan` 11 |
| Compiling, still held seconds later | 7 to 8 MB in four programs looped for 8 s |
| of which live heap | 1 to 1.7 MB (system allocator, `heap`) |
| Running the native code | nothing consistent |

So the cost is compiling. Live data explains only 1 to 1.7 MB of what stays:
the tier's own tables and code are small, and there is little to gain from
shrinking them. The rest appears to be free or fragmented space in the
allocator, but why it stays was not established (the live heap was read with the
system allocator, the retained figure with mimalloc). The retained and live
figures are single samples. In the 8 s samples the shipped tier also held 1 to
3 MB more than compiling alone, in all four programs, unexplained.

Two settings that need no code, 27 benchmarks, 9 rounds:

| Setting | Time | Peak footprint | Peak RSS |
|---|---|---|---|
| `MIMALLOC_PURGE_DELAY=0` | 1.00x | 0.96x (0.75x to 1.25x) | 1.00x |
| `SLUG_NATIVE_THRESHOLD=10000` | 1.04x | 0.95x | 0.96x |
| `SLUG_NATIVE_THRESHOLD=100000` | 1.16x | 0.76x | 0.81x |

Higher thresholds buy memory with speed, so the default stays. Returning freed
memory at once is free in time and lowers some peaks (`tiny-interpreter` 29 to
24 MB, `crawl-history` 63 to 54), while others peak higher and RSS does not
change. It mostly does not return the retained memory: looped for 8 s,
`invaders-game` held 19 MB against 18, `tiny-interpreter` 29 against 29,
`http-server` 14 against 15 and `regex-scan` 19 against 23. It applies to the
whole allocator, not only the tier, and was not tried with the tier off.

### 20. One failure contract for the interpreter and native code (prototyped, not kept)

The follow-up to experiment 4, for `UpdateGlobal` and `UpdateCapture`
(`9c73a7e6`, reverted). Native code checked that it could run the update
before taking any operand, then took them, ran it, and on failure left past the
instruction with the error, as it already does for a failed builtin.

It works:

- Error text, spans and traces matched the interpreter: uncaught several calls
  down, inside a deferred action, in a task, in a fork, and recovered by
  `defer onerror` with the variable unchanged and a deferred read of the operand
  intact. Leaving at the wrong
  instruction made the module case fail, so that case reaches the new path. The
  others were not checked separately, and a fork is expected to decline to the
  interpreter. The test is kept.
- Instructions retired were unchanged (`closure-accumulate`, `crawl-ticks`,
  `crawl-history`, native on and off). `lint`, `test`, `slim`,
  `test-native-tier`, `test-native-all` and `test-clutches` passed.

Dropped all the same. The first two points are measured, the last is judgement:

- For the two instructions, 192 lines added and 78 removed, the test aside. Much
  of the addition is one-off (the failure type, the status and the exit). Only
  the capture update is shared by both sides; the interpreter's global update
  also handles unresolved names and task views, so it stays separate.
- The case for returning to it: a full conversion would remove the hand-back.
  Every other instruction declines only on things checkable by reference (the
  variable, the task's view, a binding operand, its metadata), so all could
  decide before taking operands, and the restore loop, the `Err(operands)`
  returns and the clone made in case of failure would go.
- The estimate against: the gain looks modest, while each instruction needs its
  interpreter error reproduced as a kind and message (not checked for maps,
  structs and slices) and a failure test on a path that rarely runs.

Two contracts side by side are worse than one, so the two were not kept alone.

## Language changes that would simplify the implementation

Added to the brief on 2026-12-24: record where a small language change would
remove a lot of code. These are options for a decision, not work the spike
does, as the spike preserves semantics.

### A. Require annotations where context does not give a parameter's type

Status (2026-12-24): noted for further exploration. For now the spike keeps to
simplifications that ask nothing more of people writing Slug.

Today an unannotated parameter derives its type from how the body uses it
(language specification, around "derives its type from constraints").
`typecheck/constraints.rs` does that: 936 lines, with 422 lines of tests, and
two of the walkers above (`collect`, `collect_known_calls`) and the `nil` walk
with their gaps.

Measured by switching inference off: 5 of the 261 compiling `.slug` files stop
compiling, from three sources (the `arcade` clutch, one eval review file, one
legacy-syntax test). Each file reports only its first error, so more than
three parameters may need annotations. Parameters typed by context, such as a
lambda passed to a typed function, are not affected. The 256 files that compile
either way give identical `.cslug` bytes, so inference changes what is
accepted, not the code. Outside `constraints.rs` only `functions.rs` calls
into it (`parameter_constraints`, `solved_parameter_types`), so nearly all of
it would go.

The count covers tracked `.slug` files, not Slug source inside Rust tests or
documentation examples. Not known: how much out-of-repo programs rely on it,
or what the change does to checking time.

Until this is decided, the `nil` inference gaps (experiment 6) are not worth
fixing: A would delete that code.

### B. Delete the `copy` and `struct` migration errors

Already decided for 0.12.0 ([releasing](releasing.md)). Only error messages
change. `copy_removal.rs` is 193 lines, plus the `struct` rewrite in the
parser and the `StructCopy` expression arms (experiment 5).

### C. Make enum payload cases structural

As closed records with a tag, not nominal structs, they would need no struct
value, schema or construction instructions (experiment 5). Size not measured.
[Remove structs](../decisions/2026-12-19-remove-structs.md) chose to keep
them, so this would reopen that decision.

### D. Run deferred actions at function exit, not block exit (not examined)

It might remove `EnterScope` and `LeaveScope`, `contains_scoped_defer`, and
the scope tracking in frames and native exits. Check what it would mean for
`recur` and nested blocks first.

### E. Reject uses of module names before initialization (not examined)

`Value::Binding` checks recur throughout `vm/native.rs`. A compile-time rule
might remove them. First check where a binding can reach the operand stack.
