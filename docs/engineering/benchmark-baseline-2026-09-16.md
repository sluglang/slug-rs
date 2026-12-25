# Source benchmark baseline — 2026-09-16

This is the initial end-to-end performance baseline for the Slug VM
optimization work. It is local evidence for comparing later runs on this
machine; it is not a portable performance claim or a timing-sensitive test.

## Environment

| Field                              | Value                                      |
|------------------------------------|--------------------------------------------|
| Slug runtime revision              | `e9ae658ef9553dc6b5c72c29323a2bfd3250de98` |
| Slug executable                    | `target/release/slug`                      |
| Slug version                       | `slug-vm 0.1.0`                            |
| CPython executable                 | `/usr/bin/python3`                         |
| CPython version                    | `Python 3.9.6`                             |
| Warmup runs per runtime/workload   | 3                                          |
| Timed samples per runtime/workload | 15                                         |
| Reported statistic                 | Median wall-clock duration                 |

`make bench-source` builds the Slug release executable, then starts one fresh
Slug or CPython process per sample. Timings therefore include process startup,
source loading and compilation, and program execution. Each workload pair is
validated against checked expected output before timing.

## Results

| Workload      | Slug median | CPython median | Slug / CPython |
|---------------|------------:|---------------:|---------------:|
| function-call |  152.707 ms |      32.870 ms |          4.65x |
| n-body        |   54.808 ms |      23.096 ms |          2.37x |
| spectral-norm |   17.603 ms |      21.243 ms |          0.83x |
| binary-trees  |  157.917 ms |      30.097 ms |          5.25x |

Values below `1.00x` mean Slug was faster in this run. The workload corpus is
Benchmark-Game-inspired rather than an upstream corpus port; see
[`benchmarking.md`](benchmarking.md) for its current scope and invocation.

## Interpretation

The first tuning targets are call/frame overhead and allocation-heavy
collection workloads. The nested numeric workload does not justify prioritizing
floating-point dispatch changes without more focused evidence. Future reports
should append a dated comparison rather than replace this baseline.

## Exact positional closure calls

After adding the exact positional closure-call fast path, a 15-sample run on
the same laptop reported the following medians. The worktree was dirty because
the VM change was not yet committed, so the displayed base revision (`8ef4f34d48abb7cffaefdb22ca2cd7e1b8b614de`) alone
does not identify this
implementation state. The runner now reports that condition explicitly.

| Workload      | Slug median | CPython median | Slug / CPython |
|---------------|------------:|---------------:|---------------:|
| function-call |  137.238 ms |      28.343 ms |          4.84x |
| n-body        |   54.405 ms |      24.251 ms |          2.24x |
| spectral-norm |   18.180 ms |      21.981 ms |          0.83x |
| binary-trees  |  141.585 ms |      32.553 ms |          4.35x |

The ratio is sensitive to the independently measured CPython median; compare
the absolute Slug medians as well. The internal `ordinary-calls-200` benchmark
fell from approximately 329 ms to 303 ms for 1,000 runs, and all 201,000
ordinary calls took the exact positional path.

## Compact positional calls and frame-local metrics

`CallPositional(argc)` now records the compiler's already-known positional
shape directly in private bytecode. A 15-sample local run, again from a dirty
worktree based on `7146ffa83786d8662694dcc7a6ffda02974ef6f4`, produced:

| Workload      | Slug median | CPython median | Slug / CPython |
|---------------|------------:|---------------:|---------------:|
| function-call |  137.040 ms |      28.746 ms |          4.77x |
| n-body        |   55.225 ms |      24.500 ms |          2.25x |
| spectral-norm |   18.410 ms |      22.494 ms |          0.82x |
| binary-trees  |  140.216 ms |      31.478 ms |          4.45x |

The source-level timing change is within ordinary local variation, so this
slice is primarily a representation cleanup and measurement boundary. Its
new internal counters are more decisive: `ordinary-calls-200`, run 1,000
times, creates 202,000 frames but 402,000 frame-local vectors with total
capacity 1,604,000 and 602,000 argument values placed into locals. The extra
200,000 local vectors come from `recur` replacing locals without allocating a
new frame. A stack-window or reusable-frame-local experiment should therefore
measure whether it can eliminate that movement while preserving captures,
cleanup, suspension, and diagnostic-frame semantics.

## Direct-local `recur` reuse

`recur` now reuses its existing local vector only when every slot remains a
direct value. A frame whose local has been promoted to a captured binding cell
still receives a replacement vector, preserving the earlier iteration's cell
identity for an escaping closure.

A 15-sample local run from the dirty worktree based on
`152e535339ae5510e0d70ffeeaf2dc3a7967811f` reported:

| Workload      | Slug median | CPython median | Slug / CPython |
|---------------|------------:|---------------:|---------------:|
| function-call |  137.396 ms |      28.301 ms |          4.85x |
| n-body        |   54.254 ms |      23.694 ms |          2.29x |
| spectral-norm |   18.047 ms |      21.559 ms |          0.84x |
| binary-trees  |  138.314 ms |      30.788 ms |          4.49x |

The external figures remain within run-to-run variation, but the internal
accounting demonstrates the representation change precisely. Across 1,000
`ordinary-calls-200` runs, frame-local vectors fell from 402,000 to 202,000
and their total capacity from 1,604,000 to 804,000. All 200,000 `recur`
restarts reused direct locals; the 602,000 argument values written to locals
were unchanged. Conversely, `closures-retained-128` recorded 12,800
replacements and no reuse, demonstrating the captured-cell safety boundary.

## Exact positional stack-to-local initialization

Exact positional closure calls now construct their final frame-local vector
directly from the call's operand-stack values. This removes the temporary
`Vec<Value>` previously built solely to feed `frame_locals`; generic calls,
including defaults, named arguments, spreads, variadics, and native calls,
retain their existing binder path. Exact selected closures retain their
live-binding identity validation before taking this path.

A 15-sample local run from the dirty worktree based on
`548c35c140d376482e07c1eb5f69e3e6baca5ed8` reported:

| Workload      | Slug median | CPython median | Slug / CPython |
|---------------|------------:|---------------:|---------------:|
| function-call |  131.071 ms |      28.371 ms |          4.62x |
| n-body        |   55.072 ms |      24.647 ms |          2.23x |
| spectral-norm |   18.206 ms |      22.014 ms |          0.83x |
| binary-trees  |  132.982 ms |      30.870 ms |          4.31x |

The internal `ordinary-calls-200` benchmark now records zero temporary
closure argument vectors and 202,000 exact stack-to-local initializations
over 1,000 runs. Its final local-vector capacity falls from 804,000 to
202,000 slots because the final vector is allocated at the chunk's actual
local count, rather than inheriting and growing an intermediate vector's
capacity. The source call workload improved from 137.396 ms to 131.071 ms in
these samples; the allocation evidence is the more stable result.

## All-supplied frame parameters

Frames now represent an ordinary exact call's parameter state as `All` rather
than allocating `vec![true; arity]`. A bitmap remains only where argument
binding can distinguish supplied from defaulted parameters, including the
full-binding `recur` path. `JumpIfProvided` preserves its prior behavior by
asking the representation whether its parameter was supplied.

A 15-sample local run from the dirty worktree based on
`c33f2ec796aafe7e7da0e161fef2635444fc94a3` reported:

| Workload      | Slug median | CPython median | Slug / CPython |
|---------------|------------:|---------------:|---------------:|
| function-call |  128.403 ms |      28.397 ms |          4.52x |
| n-body        |   54.632 ms |      23.910 ms |          2.28x |
| spectral-norm |   18.405 ms |      22.078 ms |          0.83x |
| binary-trees  |  131.489 ms |      31.546 ms |          4.17x |

The internal counters show no provided bitmap for exact calls. The
`ordinary-calls-200` workload still records 201,000 bitmaps with total
capacity 400,000 because its 200,000 `recur` restarts use the generic binding
rules; this makes the remaining cost explicit rather than hiding it. Its
elapsed time fell from about 297.5 ms to 283.2 ms for 1,000 runs in these
local samples.

## Derived frame diagnostic names

VM frames no longer retain a cloned function-name `String`. Each already owns
the program and closure chunk needed to recover that name when constructing a
runtime diagnostic, so the lookup now occurs only on the error path. Existing
function-name and source-call-site diagnostic tests protect the behavior.

A 15-sample local run from the dirty worktree based on
`f251761af6736102d244b045bad11679f2bfa6e0` reported:

| Workload      | Slug median | CPython median | Slug / CPython |
|---------------|------------:|---------------:|---------------:|
| function-call |  125.684 ms |      27.902 ms |          4.50x |
| n-body        |   54.309 ms |      23.346 ms |          2.33x |
| spectral-norm |   18.021 ms |      21.673 ms |          0.83x |
| binary-trees  |  125.912 ms |      30.567 ms |          4.12x |

`Frame` shrank from 184 to 160 bytes. The internal `ordinary-calls-200`
workload fell from about 283.2 ms to 278.4 ms for 1,000 runs in these local
samples. This leaves eager defer-scope allocation as the next small
frame-entry cost; compact call-site diagnostics need a separate design pass.

## Lazy defer-scope storage

Frames now track lexical scope depth without allocating cleanup storage. The
first executed `defer` materializes entries for the active root and nested
scopes; frames that never register a deferred action retain no scope stack.
This preserves cleanup ordering through nested scopes, `recur`, and error
recovery while removing an allocation from ordinary calls.

A 15-sample local run from the dirty worktree based on
`c680103d358f087e55901389b253e983b2e6af76` reported:

| Workload      | Slug median | CPython median | Slug / CPython |
|---------------|------------:|---------------:|---------------:|
| function-call |  114.994 ms |      27.206 ms |          4.23x |
| n-body        |   50.996 ms |      22.998 ms |          2.22x |
| spectral-norm |   17.091 ms |      21.328 ms |          0.80x |
| binary-trees  |  117.304 ms |      30.055 ms |          3.90x |

The internal counters report zero defer-scope stacks across ordinary call and
collection workloads, while `deferred-cleanup` materializes exactly 1,000
single-entry stacks in 1,000 runs. A compact `u32` depth field keeps `Frame`
at 160 bytes. The external function-call workload improved from 125.684 ms to
114.994 ms in these samples; as usual, repeated local runs are needed to
separate the durable effect from system variation.

## Restricted positional `recur`

The compiler now lowers a syntactically all-positional `recur(...)` to compact
`RecurPositional` bytecode. At runtime, that opcode restarts directly when the
active function's arity matches and it has neither defaults nor a variadic
parameter. Otherwise it retains the existing generic binder, so omitted
defaults, variadics, and malformed bytecode preserve their checked behavior.

A 15-sample local run from the dirty worktree based on
`47ccb3c018763a5549079fa85e548774a205ae71` reported:

| Workload      | Slug median | CPython median | Slug / CPython |
|---------------|------------:|---------------:|---------------:|
| function-call |  102.301 ms |      29.413 ms |          3.48x |
| n-body        |   43.917 ms |      24.755 ms |          1.77x |
| spectral-norm |   15.763 ms |      23.025 ms |          0.68x |
| binary-trees  |  120.173 ms |      34.963 ms |          3.44x |

The internal `ordinary-calls-200` workload recorded 200,000 exact positional
restarts and zero generic recur bindings across 1,000 runs, while keeping its
existing all-direct local-vector reuse. In these samples it completed in
227.240 ms, compared with about 266.456 ms in the preceding lazy-scope run.
The new counters separately expose exact and generic recur bindings, and a
defaulted-parameter test protects the generic fallback.

## Packed hot-op dispatch — 2026-09-19

Installed bytecode remains validated before execution, but the execution loop
now dispatches the common fixed-width instructions directly from
`PackedInstruction`, including pooled global loads and fixed-size lists. The
rich builder-facing `Op` is reconstructed only for the less common fallback
instructions while that transition is measured.

A 15-sample local run from the dirty worktree based on
`67071af698bb26e4cb9b7b62e024d2869a480fc0` reported:

| Workload      | Slug median | CPython median | Slug / CPython |
|---------------|------------:|---------------:|---------------:|
| function-call |   94.079 ms |      26.546 ms |          3.54x |
| n-body        |   39.863 ms |      22.158 ms |          1.80x |
| spectral-norm |   14.331 ms |      20.228 ms |          0.71x |
| binary-trees  |  107.960 ms |      29.421 ms |          3.67x |

The accompanying in-process benchmark recorded `ordinary-calls-200` at
210.427 ms for 1,000 runs, down from roughly 227 ms before the direct
hot-op path. This result also includes the preceding compact call-site
diagnostic representation, so it is a directional comparison rather than an
isolated attribution. The workload continues to preserve checked arithmetic,
collection-update metrics, and call-frame diagnostics; fallback instructions
retain the existing rich-op dispatcher.

## Type-informed numeric operator family — 2026-09-20

Semantic analysis now retains each checked expression's type for lowering.
When both operands of arithmetic or ordinary relational comparisons are proven
`num`, lowering emits private numeric bytecode. The family covers `+`, `-`,
`*`, `/`, `%`, `<`, `>`, `<=`, and `>=`. Every opcode still validates its
values at runtime because hosts may construct private bytecode directly. It
preserves integer overflow, division-by-zero, and mixed integer/float behavior.
Equality, bitwise operations, and match-guard comparisons retain their generic
opcodes because their semantics or accepted operands differ.

The in-process benchmark compares equivalent 200-step recursive sum programs.
The typed form declares both parameters as `num`; each workload executes
2,623,000 instructions over 1,000 runs.

| Workload                      |    Elapsed |
|-------------------------------|-----------:|
| arithmetic-and-branches       | 167.664 ms |
| typed-arithmetic-and-branches | 137.026 ms |

The paired source workloads give the full-process result below. The Python
implementations are identical within each pair; each typed Slug version adds
only established `num` annotations. Each value is the median of three
independent 15-sample benchmark medians.

| Workload            | Slug median | Python median | Slug / Python |
|---------------------|------------:|--------------:|--------------:|
| n-body              |   38.431 ms |     21.011 ms |         1.83x |
| typed-n-body        |   38.267 ms |     21.192 ms |         1.81x |
| spectral-norm       |   13.950 ms |     19.607 ms |         0.71x |
| typed-spectral-norm |   13.260 ms |     19.444 ms |         0.68x |

The n-body difference is within local variation, but typed spectral-norm is
about 5% faster. Keep these paired workloads as the gate for subsequent
type-informed optimizations; do not infer a general source-versus-CPython
improvement from this narrow result.

## Desktop release profile (`opt-level = 3`) — 2026-09-20

The desktop release profile now uses `opt-level = 3`; its former
size-optimized setting remains available through the separate `embedded`
profile. On revision `465d7d39bcdb2c180bbc1222f0b054cce5cc4717`, a clean
15-sample run with three warmups reported:

| Workload            | Slug median | CPython median | Slug / CPython |
|---------------------|------------:|---------------:|---------------:|
| function-call       |   44.678 ms |      25.953 ms |          1.72x |
| n-body              |   18.913 ms |      21.500 ms |          0.88x |
| typed-n-body        |   18.490 ms |      21.370 ms |          0.87x |
| spectral-norm       |    7.680 ms |      19.986 ms |          0.38x |
| typed-spectral-norm |    7.110 ms |      20.031 ms |          0.35x |
| binary-trees        |   49.839 ms |      29.049 ms |          1.72x |

Compared with the earlier size-optimized packed-dispatch result, the four
shared Slug workloads improved by roughly 46--54%. This is a release-profile
comparison, not attribution to a single VM change. The remaining source-level
targets are ordinary calls and binary-tree construction/matching; their
measurement and preservation gates are recorded in the
[VM optimization plan](../planning/vm-optimization.md).

## Packed scope entry — 2026-09-21

`EnterScope` was the dominant rich-op fallback in the source-aligned
function-call workload. The packed dispatcher now runs the same checked
scope-depth update without reconstructing the builder-facing opcode. This is a
private VM representation change; source semantics and diagnostics are
unchanged.

The in-process benchmark compiles each source workload once, then executes it
ten times through an installed program. The before and after figures below are
single local samples and show the intended runtime cost directly.

| Workload      |     Before |      After | Change |
|---------------|-----------:|-----------:|-------:|
| function-call | 498.787 ms | 477.552 ms |  -4.3% |
| binary-trees  | 548.682 ms | 532.710 ms |  -2.9% |

| Workload      | Direct / fallback before | Direct / fallback after |
|---------------|-------------------------:|------------------------:|
| function-call |   16,000,230 / 1,000,080 |         17,000,240 / 70 |
| binary-trees  |   17,694,500 / 2,293,780 |  18,349,850 / 1,638,430 |

Three independent `make bench-source` runs used three warmups and 15 timed
samples per runtime/workload. Their source-level medians remain within normal
local variation, so they do not establish an end-to-end improvement claim.

| Workload      |     Run 1 |     Run 2 |     Run 3 |
|---------------|----------:|----------:|----------:|
| function-call | 45.026 ms | 44.489 ms | 44.641 ms |
| binary-trees  | 49.890 ms | 49.130 ms | 49.406 ms |

The remaining binary-tree fallback work is approximately 98,302 `TryMatch`
instructions and 65,535 `LeaveScope` instructions per workload execution.
Evaluate those paths independently before retaining another packed fast path.

## Packed match execution — 2026-09-21

`TryMatch` now reads the already-validated pattern metadata directly from the
packed instruction, while sharing the same matching, binding-count validation,
and diagnostic path as the rich opcode. The local-vector recycler was
reapplied between the preceding scope-entry measurements and this slice, so
the timing figures below are a new combined-representation checkpoint, not an
isolated before/after comparison.

| Workload              | Packed direct | Rich fallback | Change from prior dispatch accounting |
|-----------------------|--------------:|--------------:|--------------------------------------:|
| binary-trees, 10 runs |    19,332,890 |       655,390 |               983,040 fewer fallbacks |

The remaining fallback count corresponds to the 65,535 `LeaveScope`
instructions per tree execution plus setup work. The packed-match change has a
focused VM metrics test; source match semantics and runtime error behavior are
unchanged.

| Workload            | Slug median | CPython median | Slug / CPython |
|---------------------|------------:|---------------:|---------------:|
| function-call       |   48.108 ms |      26.587 ms |          1.81x |
| n-body              |   19.299 ms |      22.258 ms |          0.87x |
| typed-n-body        |   18.766 ms |      22.440 ms |          0.84x |
| spectral-norm       |    7.804 ms |      20.431 ms |          0.38x |
| typed-spectral-norm |    7.133 ms |      20.332 ms |          0.35x |
| binary-trees        |   53.581 ms |      29.519 ms |          1.82x |

This is one 15-sample source run with three warmups, on a dirty worktree based
on `bda82a7d36f537a9d2dcc8c8f723580784fec367`. Repeat it after the next
isolated slice; do not treat it as evidence for or against either the recycler
or packed match execution by itself.

## Packed empty-scope exit — 2026-09-21

`LeaveScope` now exits directly only when the frame has no materialized defer
scopes and is not a cleanup-action frame. Deferred and recovery paths still
use the existing cleanup dispatcher. This removes the final recurring
binary-tree fallback without changing source cleanup semantics.

| Workload              | Packed direct | Rich fallback | Change from packed match checkpoint |
|-----------------------|--------------:|--------------:|------------------------------------:|
| binary-trees, 10 runs |    19,988,240 |            40 |             655,350 fewer fallbacks |

| Workload      | In-process checkpoint | Source median |
|---------------|----------------------:|--------------:|
| function-call |  514.828 ms / 10 runs |     47.816 ms |
| binary-trees  |  556.865 ms / 10 runs |     50.638 ms |

The preceding packed-match and current empty-scope-exit measurements both run
with the reapplied recycler. Each checkpoint is a single local sample; the
source timing should be repeated before assigning the apparent binary-tree
improvement to one slice. The key retained measurement is that only setup
instructions, not recursive call/tree execution, remain on rich fallback.

## Native-call path and owned-value resolution — 2026-10-11

Four VM refactors, made while profiling native calls, also affect general
execution. Integer `+`, `-`, and shift operators no longer allocate an unused
overflow message, and values the VM already owns are moved instead of
cloned when resolved after a stack pop. Declared native functions share
their identity and resource signature instead of copying them, and positional
native calls skip closure-only argument binding. Source semantics and
checked errors are unchanged.

Both revisions were measured back to back on the same laptop from clean trees:
`4629151` before the refactors and `a4c6c1f` after. Each source cell shows
two 15-sample runs with three warmups.

| Workload            | Before median       | After median        | Change |
|---------------------|--------------------:|--------------------:|-------:|
| function-call       | 38.184 / 38.019 ms  | 32.814 / 32.625 ms  |   −14% |
| n-body              | 16.575 / 16.824 ms  | 14.271 / 14.169 ms  |   −15% |
| typed-n-body        | 16.287 / 16.329 ms  | 14.288 / 13.801 ms  |   −14% |
| spectral-norm       |  7.538 /  7.717 ms  |  6.492 /  6.487 ms  |   −15% |
| typed-spectral-norm |  6.964 /  7.249 ms  |  6.361 /  6.189 ms  |   −12% |
| binary-trees        | 40.275 / 40.416 ms  | 35.583 / 34.928 ms  |   −13% |
| fannkuch-redux      | 136.867 / 136.865 ms | 119.849 / 117.713 ms |  −13% |

The in-process suite (`make bench-vm`, one checkpoint each) shows the same
direction. Its counters confirm the call-path change: native calls no longer
take generic argument binding.

| Workload                 | Before                | After                 | Generic call bindings |
|--------------------------|----------------------:|----------------------:|----------------------:|
| native-calls             |  73.339 ms / 1000 runs |  52.283 ms / 1000 runs |          200,000 → 0 |
| fannkuch-redux-7         | 1349.085 ms / 10 runs | 1173.728 ms / 10 runs |          223,600 → 0 |
| function-call            |  358.779 ms / 10 runs |  317.664 ms / 10 runs |                0 → 0 |
| binary-trees             |  384.037 ms / 10 runs |  334.306 ms / 10 runs |                0 → 0 |
| ordinary-calls-200       |  74.607 ms / 1000 runs |  65.559 ms / 1000 runs |                0 → 0 |
| arithmetic-and-branches  |  84.431 ms / 1000 runs |  75.684 ms / 1000 runs |                0 → 0 |

Timer- and select-bound workloads did not change beyond noise. Apart from
the generic bindings above, the instruction, dispatch, frame, and collection
counters are identical between the two revisions. Executable layout metadata
is 8 bytes smaller per callable identity (32 to 64 bytes in these programs),
because an identity is now a shared `Rc<str>` rather than an owned `String`. The timing change therefore comes
from per-operation cost rather than different execution. The native-call breakdown is recorded in
[`typed-native-call-dispatch-spike-results.md`](../planning/completed/typed-native-call-dispatch-spike-results.md).

## Current values — 2026-12-24

The source benchmarks as of `a27b7b4d`, the code released as 0.11.1. The tree
was clean and the build was the profile-guided one `make bench-source` makes.
The machine's load average was about 3.

| Field                              | Value                                           |
|------------------------------------|-------------------------------------------------|
| Slug runtime revision              | `a27b7b4d96b992c8867635fe21ec2f53cc6a5087`      |
| Slug executable                    | `target/pgo/slug` (`slug-vm 0.11.0`)            |
| CPython executable                 | `/usr/bin/python3`                              |
| CPython version                    | `Python 3.9.6`                                  |
| Warmup runs per runtime/workload   | 3                                               |
| Timed samples per runtime/workload | 15                                              |

The caveats under the 2026-12-21 values apply: CPython 3.9 is old, and these
are single runs.

| Workload             | Slug median | CPython median | Slug / CPython | Less startup |
|----------------------|------------:|---------------:|---------------:|-------------:|
| startup              |    3.407 ms |      19.726 ms |          0.17x |            - |
| function-call        |    5.165 ms |      27.097 ms |          0.19x |            - |
| typed-n-body         |    4.188 ms |      22.424 ms |          0.19x |            - |
| typed-spectral-norm  |    4.277 ms |      20.546 ms |          0.21x |            - |
| binary-trees         |    8.109 ms |      29.959 ms |          0.27x |        0.46x |
| fannkuch-redux       |   24.220 ms |      31.797 ms |          0.76x |        1.72x |
| shared-append        |   57.077 ms |      53.345 ms |          1.07x |        1.60x |
| higher-order         |   15.672 ms |      28.141 ms |          0.56x |        1.46x |
| closure-accumulate   |   21.718 ms |      36.563 ms |          0.59x |        1.09x |
| fib                  |    9.095 ms |      54.923 ms |          0.17x |        0.16x |
| defer-errors         |   27.286 ms |      36.434 ms |          0.75x |        1.43x |
| word-frequency       |   13.170 ms |      32.160 ms |          0.41x |        0.79x |
| string-building      |    6.902 ms |      24.706 ms |          0.28x |        0.70x |
| expression-evaluator |   56.355 ms |      82.932 ms |          0.68x |        0.84x |
| graph-search         |    9.194 ms |      23.270 ms |          0.40x |        1.63x |
| text-wrap            |   24.587 ms |      36.514 ms |          0.67x |        1.26x |
| polymorphic-record   |  231.993 ms |     178.206 ms |          1.30x |        1.44x |

| Workload (no CPython twin) | Slug median |
|----------------------------|------------:|
| invaders-game              |  230.987 ms |
| crawl-game                 |  318.032 ms |
| crawl-ticks                |  337.129 ms |
| crawl-history              | 1129.045 ms |
| crawl-pages                |  509.884 ms |
| crawl-crowd                |  885.756 ms |
| http-server                |  281.316 ms |
| tiny-interpreter           |  458.297 ms |
| stack-machine              |  101.863 ms |
| queens-knapsack            |   13.608 ms |
| regex-scan                 |  164.307 ms |

`expression-evaluator`, `text-wrap`, `polymorphic-record`, `crawl-pages`, `stack-machine`, `queens-knapsack`, and `regex-scan` are hold-outs.

## Values — 2026-12-21

The source benchmarks as of `e398084a`, which has the compiled-code parameter
re-check fixes and the compile-time binding of a builtin's named arguments.
The tree was clean and the build was the profile-guided one `make
bench-source` makes. The machine's load average was about 1.5.

| Field                              | Value                                           |
|------------------------------------|-------------------------------------------------|
| Slug runtime revision              | `e398084a53ceea12b4acd8a4902496082ec918ad`      |
| Slug executable                    | `target/pgo/slug` (`slug-vm 0.11.0`)            |
| CPython executable                 | `/usr/bin/python3`                              |
| CPython version                    | `Python 3.9.6`                                  |
| Warmup runs per runtime/workload   | 3                                               |
| Timed samples per runtime/workload | 15                                              |

CPython 3.9 is much slower than a current release, so the Python columns
flatter Slug: use the "less startup" column for the work a program does, and
repeat with a newer CPython for any claim about speed. Workloads with no
CPython twin show only Slug's time.

| Workload             | Slug median | CPython median | Slug / CPython | Less startup |
|----------------------|------------:|---------------:|---------------:|-------------:|
| startup              |    3.283 ms |      16.989 ms |          0.19x |            - |
| function-call        |    4.764 ms |      23.758 ms |          0.20x |            - |
| typed-n-body         |    4.242 ms |      19.245 ms |          0.22x |            - |
| typed-spectral-norm  |    4.176 ms |      17.688 ms |          0.24x |            - |
| binary-trees         |    8.313 ms |      26.656 ms |          0.31x |        0.52x |
| fannkuch-redux       |   25.066 ms |      28.353 ms |          0.88x |        1.92x |
| shared-append        |   55.724 ms |      49.679 ms |          1.12x |        1.60x |
| higher-order         |   16.313 ms |      24.897 ms |          0.66x |        1.65x |
| closure-accumulate   |   22.003 ms |      32.952 ms |          0.67x |        1.17x |
| fib                  |    8.868 ms |      51.311 ms |          0.17x |        0.16x |
| defer-errors         |   26.787 ms |      32.726 ms |          0.82x |        1.49x |
| word-frequency       |   12.728 ms |      29.539 ms |          0.43x |        0.75x |
| string-building      |    6.898 ms |      22.875 ms |          0.30x |        0.61x |
| expression-evaluator |   62.536 ms |      81.618 ms |          0.77x |        0.92x |
| graph-search         |    8.801 ms |      21.069 ms |          0.42x |        1.35x |
| text-wrap            |   24.314 ms |      34.283 ms |          0.71x |        1.22x |
| polymorphic-record   |  232.770 ms |     174.049 ms |          1.34x |        1.46x |

| Workload (no CPython twin) | Slug median |
|----------------------------|------------:|
| invaders-game              |   222.432 ms |
| crawl-game                 |   313.635 ms |
| crawl-ticks                |   338.459 ms |
| crawl-history              |  1152.952 ms |
| crawl-pages                |   504.645 ms |
| crawl-crowd                |   870.042 ms |
| http-server                |   286.117 ms |
| tiny-interpreter           |   449.365 ms |
| stack-machine              |    98.180 ms |
| queens-knapsack            |    13.106 ms |

`expression-evaluator`, `text-wrap`, `polymorphic-record`, `crawl-pages`,
`stack-machine`, and `queens-knapsack` are hold-outs, as `source.rs` marks
them. These are single runs of 15 samples each: a difference of a few percent
between two workloads, or between this run and an older one, is within what
the machine's load and the size of the environment can move. Compare revisions
with `make bench-ab`, not with the numbers of two separate runs.

### What the compiled-code fix changed

The fix that stops compiled code re-checking parameters was measured against
`master` (`f1ff7a00`) with `make bench-ab`, profile-guided, seven interleaved
rounds, with the machine's load at 4 to 6. Ratios are the candidate's time over
`master`'s, so below `1.00x` is faster:

| Workload         | Candidate / master |
|------------------|-------------------:|
| crawl-history    |              0.57x |
| crawl-pages      |              0.59x |
| crawl-crowd      |              0.42x |
| tiny-interpreter |              0.85x |
| text-wrap        |              0.93x |

The other workloads were within the spread of the rounds. The geometric mean
over the tuned workloads was 0.91x and over the hold-outs 0.88x. The change
does not touch the interpreter's own paths, so the gains are where compiled
code re-checked a `list<T>` parameter: a function whose parameter a closure
captures, a call that gives every argument to a function with defaults, and a
`recur` after compiled code handed the function back to the interpreter.

`slug.text.regex` over 8,000 lines of text (about 426,000 characters), `master`
to this revision, each run once after the other, so the ratios are rough:

| Workload                        | `master` | Now      |
|---------------------------------|---------:|---------:|
| `findAll`                       | 14.5 s   | 1.7 s    |
| `replace`                       | 12.0 s   | 0.49 s   |
| `split`                         | 3.6 s    | 0.60 s   |
| held-out mix of 500 lines       | 20.5 s   | 0.56 s   |

Its library changes alone, with the same executable, made it 1.5 to 1.8 times
faster compiled and 1.1 to 1.3 times faster interpreted. Binding a builtin's
named arguments when the source is compiled took a hot function with a
`throw Error(type = .., msg = ..)` that never ran from 0.30 s to 0.02 s over
3 million iterations.
