# Benchmarking

Slug maintains two complementary benchmark layers. Neither is a
timing-sensitive CI assertion; compare repeated local runs rather than
recording portable performance claims.

`make bench-vm` runs `crates/slug-frontend/benches/vm.rs`. It executes representative
source programs in-process and reports opt-in VM counters such as instruction
dispatch, frame-local vector creation and capacity, argument-to-local movement,
collection operations, and executable layout. Use it to identify the
implementation cost an internal representation change affects.

The same counters are available for any program, including the real-program
workloads that import modules or clutches and so cannot run in-process. A
`slug` executable built with the `metrics` feature prints them to stderr after
a program finishes when `SLUG_DUMP_METRICS` is set:

```sh
cargo build --release -p slug --bin slug --features metrics --target-dir target/metrics
SLUG_DUMP_METRICS=1 target/metrics/release/slug program.slug
```

A separate target directory keeps the counting build from replacing the
release executable the timing runners use.

Any `slug` executable on a desktop samples where a Slug program spends its
time; no special build is needed. `slug profile` runs a program and writes a
pprof file, read by `go tool pprof` and the viewers that take it, and prints
a short summary of where the time went, as the states it was in and the
functions with the most of it, to standard error:

```sh
slug profile [-o profile.pprof] [--period-us 1000] program.slug [arguments...]
```

The summary also says what the native tier did: how many of the hot
functions it compiled, how many entries to compiled code there were, how many
of those left it early, of which some were made only to take a sample, and
how many calls compiled code could not make for want of compiled code in the
callee. Below that it lists the functions with the most own time that the
tier left interpreted, each with the reason. A row of the own-time table ends
`[native tier]` or `[interpreted]` for the tier that ran the function, or the
share that was compiled when it ran in both. A sample taken in compiled code
makes it leave, so a profile of a native-heavy program can differ from a run
that is not profiled: when the profile is surprising, time the program plain
and profiled, and take a longer `--period-us` to see whether the shape
changes. Run with `SLUG_NATIVE=off` for a profile of the interpreter alone.

The pprof file has two values for each stack, the samples and the nanoseconds,
and labels each with its `state`: `interpreted`, `native tier`, `host`,
`import`, `idle`, or `unattributed`.

A lower-level output is folded stacks, which `SLUG_PROFILE` asks for. A timer
asks the VM for a sample every millisecond (`SLUG_PROFILE_PERIOD_US` sets it),
and the next call, `recur`, or loop back-edge takes it. At the end the run
writes one folded stack and its microseconds per line, the input of
flame-graph tools such as `inferno-flamegraph`:

```sh
SLUG_PROFILE=out.folded slug program.slug
```

Each frame is a function, named `module.function:line` by the name a `val`
gave it and the line its code starts on; the last entry of a stack is the
line the innermost function was running. A function nothing names is
`<fn #N>`, and one named like an earlier one, as an overload is, `name #N`. The native tier stays on, and time in compiled code is marked
`[native tier]`.

Some work has no check inside it. When a request for a sample arrives during
a call into the host, an `import`, or a wait, that sample is the call's: the
stack ends in `[host] slug.db.sqlite.statement.stepRaw` or
`[import] slug.string`, and a wait is the entry `(idle)`, with no function
above it. A line ends in `(unattributed)` for time that passed with no check
and no such call to explain it: a gap, under the stack the VM was in when it
next looked, not charged to a line.

Samples are taken at calls and `recur`s, so inside an interpreted loop the
line is where the `recur` sends control, not where the work was. A call into
the host that a native-tier function makes is charged to the stack where the
VM next looks, which is usually that function.

Calls into the host, `import`s, and waits that follow one another with no
check between them each keep their own stretch of the time, in the order they
ran: a program that does nothing at its top level but import modules shows
each import by name. What runs after the last check, as the program ends, is
`(unattributed)`, so a profile accounts for the whole run.

A program that is stopped by `SIGINT` or `SIGTERM`, as a server is, writes its
profile first, with the wait it was in as `(idle)`, and then ends as the
signal ends it: it is not asked to stop, so what it does when it is killed is
unchanged, and its exit status is the signal's. There are no signals on
Windows, so a program stopped there writes nothing.

Forks run on threads of their own and are sampled with the rest, by the same
timer. Their stacks are marked: `[fork]` is their first frame in folded
stacks and the summary, and pprof gives each sample a `thread` label, `main`
or `fork`. A fork's stacks begin where the fork does, and the stacks of all
forks that run the same code are summed. Samples are by the clock, so a
thread that waits is `(idle)`, and the time of every thread adds up: with
four forks busy, the run's busy time is about four times the time it took.
The summary tells waiting apart and takes its shares of busy time, so a
spawner that only waits on its forks does not dilute what they do.
The design is in `docs/decisions/2026-12-17-timer-sampled-profiler.md`.

`make bench-source` builds the profile-guided `slug` executable (see
[Profile-guided builds](#profile-guided-builds)) and runs
`crates/slug-frontend/benches/source.rs`. The runner starts a fresh Slug or CPython
process for each sample, so its timings include source compilation, VM startup,
and program execution. It validates each checked-in pair of implementations
against its expected output before timing it. It reports the median and the
`Slug / Python` ratio, where values below `1.00x` mean Slug was faster.

The first workload, `startup`, prints one line. The "less startup" column
(`compute_slug_over_python` in JSON) subtracts each runtime's `startup`
median from both sides before dividing, so it compares the work a program
does rather than how fast each runtime starts. It is left out when either
side does under 2 ms of work, where it would be mostly noise. Quote it,
not the whole-process ratio, when comparing interpreter speed.
`startup` is also a tuned workload: `make bench-ab` times it, so startup
regressions show up, and profile-guided builds train on it.

The default CPython reference is `/usr/bin/python3`, which on macOS is the
old CPython 3.9. CPython 3.11 and later are much faster, so compare against
a current release for any claim about Slug's speed, such as a
[python-build-standalone](https://github.com/astral-sh/python-build-standalone)
build unpacked anywhere. Its resolved path and version, the Slug
executable/version, the current Git revision, and whether tracked local
changes were present appear in the report. Override either runtime
only for an explicitly labelled comparison:

```sh
SLUG_BENCH_PYTHON=/path/to/python3 make bench-source
SLUG_BENCH_SLUG=/path/to/slug make bench-source
SLUG_BENCH_SAMPLES=25 make bench-source
cargo bench -p slug-frontend --bench source -- --json
```

The initial workload corpus is Benchmark-Game-inspired, rather than a port of
the upstream corpus: function calls, untyped and `num`-annotated pairs of
small n-body-style floating-point loops and spectral-norm-style nested numeric
loops, binary trees, and a single-threaded fannkuch-redux port. Fannkuch-redux
adds permutation generation, indexed list reads, prefix reversal, and
persistent list construction; it is not a claim of Benchmarks Game result
comparability. It evaluates all 5,040 permutations of seven values, enough to
make list transformation materially outweigh fresh-process startup. Each pair
is intentionally written in the idioms currently
supported by Slug and Python; keep output checks and workload intent aligned
when adding a pair. Run a Python twin's work inside a function, as its Slug
version runs inside `main`: module-level loops make every variable a
dictionary lookup, and CPython 3.15 concatenates module-level strings in
quadratic time.

A second group widens the corpus beyond tight numeric `recur` loops, so that
an optimization tuned on one shape cannot pass unnoticed when it slows
another:

- `shared-append` appends to a list while the previous version stays live,
  so `:+` must copy rather than extend in place.
- `higher-order` runs `slug.std` `map`, `filter`, and `reduce` with closures
  that capture their caller's locals.
- `closure-accumulate` appends to an accumulator and then creates closures
  in the same loop step, so the append must still extend the list in place.
- `fib` is naive non-tail recursion: ordinary calls and returns with no
  `recur`.
- `defer-errors` registers scoped cleanup on every call and recovers a thrown
  error from one call in eight, so fast returns do not apply.
- `word-frequency` counts string keys in a persistent map and reads them back.
- `string-building` builds a report with interpolation and concatenation.
- `expression-evaluator` tokenizes, parses, constant-folds, and repeatedly
  evaluates arithmetic expressions over structs and maps: a small mixed
  program rather than a single hot loop.
- `graph-search` runs a breadth-first search over an integer-keyed adjacency
  map, growing visited and distance maps as it goes.
- `text-wrap` wraps a generated paragraph to a fixed width with indexing,
  interpolation, and concatenation.
- `polymorphic-record` calls a record of polymorphic functions, `pick`,
  `rotate`, and a bounded `shift`, at three types in a loop. A call through a
  polymorphic field is never proven, so each pays its entry checks: it
  measures that path, and the checker's cost for the literals checked against
  the record's type. It has no old-spelling form, so `make bench-ab` against a
  base from before polymorphic types cannot run it.

A third group is real programs, copied from the agent evaluation projects'
reference solutions, or from an agent's solution, so that edits there do not
change them. They have no CPython twin, so `make bench-source` reports only
their Slug time:

- `invaders-game` plays the Space Invaders reference for 7,300 frames with
  the `bot-long-1` case's recorded inputs, calling `game.tick` directly
  without the slug-arcade clutch.
- `crawl-game` plays the first 30 commands of the Crawl `bot-106` case in an
  agent's solution, which keeps its game state in maps and reads it by field
  (`g.player.x`), rendering the screen after each command without the
  slug-arcade clutch.
- `http-server` serves the HTTP reference's routes to four keep-alive clients
  in the same program, 4,228 requests over loopback. It needs the staged
  `slug-net-tcp` clutch (`make stage-native-clutches`); both runners set
  `SLUG_HOME` to the checkout when it is unset.
- `tiny-interpreter` runs a small program with recursion, closures, lists,
  and strings in the Tiny interpreter reference.
- `crawl-ticks`, `crawl-history`, `crawl-pages`, and `crawl-crowd` run the
  `slug-games-crawl` clutch as it ships: two players walking a fresh world
  for 300 ticks, a world's empires run for 100 years before one player's first
  screen is drawn, the web front end's pages rendered through
  `slug.text.mustache` after each of 60 ticks, and a crowd of 30 players
  each with an event stream.
- `stack-machine` compiles syntax trees to instruction lists and runs them by
  a dispatch on each instruction, with a `match` per step, as an interpreter
  written in Slug does.
- `queens-knapsack` solves eight queens by backtracking, then a 0/1 knapsack
  whose table is a list rebuilt one item at a time.
- `regex-scan` scans 400 generated log lines with `slug.text.regex`: a pattern
  with groups finds every match, another rewrites the text, and a third splits
  it, which is text scanning in a loop that the other workloads do not do.

`expression-evaluator`, `text-wrap`, `polymorphic-record`, `crawl-pages`,
`stack-machine`, `queens-knapsack`, and `regex-scan` are a hold-out set, marked `held_out`
in `crates/slug-frontend/benches/source.rs` and in both reports. Check them for
regressions, but never use them to choose or tune an optimization: they stay
useful only while nothing has been fitted to them. When a hold-out workload
does drive a change, move it to the tuned group and add a fresh hold-out.
`word-frequency` started as a hold-out. It moved to the tuned group when its
profile motivated the indexed-map work, and `graph-search` replaced it.
`string-building` likewise moved when it motivated in-place string append,
and `text-wrap` replaced it. `tiny-interpreter` moved when it motivated
work and `stack-machine` replaced it; `graph-search` moved and `queens-knapsack`
replaced it.

## Interleaved A/B comparison

`make bench-ab` compares two builds of `slug` over the source corpus and
decides whether a change is worth keeping. Sequential runs drifted by up to 30% within
one session on a laptop, which is larger than most single optimizations, so
the runner alternates the two binaries inside every round and alternates
which side goes first:

```sh
make bench-ab                                  # master vs. working tree
make bench-ab BASE=6d48f4a                     # another base revision
make bench-ab BASE=master CANDIDATE=feature/vm # two revisions
make bench-ab BENCH_AB_ARGS="--rounds 15 --only fib,binary-trees"
python3 -I scripts/bench-ab.py --bin old=/path/a --bin new=/path/b --json
```

Each revision is built once in a temporary detached worktree and cached under
`target/bench-ab/`; the working tree is rebuilt on every run. Both builds
must print identical output for every workload before timing starts. The
report gives each side's median wall-clock time, the candidate/base ratio,
each side's interquartile range relative to its median, and peak RSS, then
the geometric-mean ratio of the tuned and hold-out groups separately. Treat a
ratio inside the spread as noise, and read the hold-out geomean before
accepting a change.

## Profile-guided builds

Release executables are profile-guided builds, and the benchmark runners
measure them. `make release-pgo` builds one at `target/pgo/slug`. It
needs the toolchain's `llvm-profdata`, from `rustup component add
llvm-tools`. `scripts/pgo-build.py` builds an instrumented executable, runs
it once over every tuned workload, merges the profiles, and rebuilds with
them. It never trains on the hold-out workloads, so they show whether a
profile generalizes. It passes `--target` so build scripts are not
instrumented, and keeps its builds under `target/pgo/`, apart from the
ordinary release build.

On 2026-10-25 (`ee62cc3`) the profile-guided build ran every workload
faster than the ordinary release build of the same revision. The tuned
geomean was 0.86x and the hold-out geomean 0.85x. The real programs ran
0.83-0.86x and `shared-append` 0.52x.

A profile-guided build also chooses code layout from measured behavior, and
the dispatch loop's layout has swung single changes by several percent
(see `docs/planning/vm-optimization.md`). `make bench-ab` therefore compares
profile-guided builds on both sides. Each side trains on this checkout's
workloads, so both learn from the same programs. A revision's build is
cached under its commit and a hash of the training programs. Building one
takes about a minute and a half. `--no-pgo` compares ordinary release
builds:

```sh
make bench-ab BENCH_AB_ARGS="--no-pgo"
```

The in-process suite also includes a nested task tree. Unlike the timer and
large-`select` pressure cases, it measures structured task fanout, nested
nursery settlement, and task-await resumption together. It is a scheduler
coverage workload, not an asynchronous I/O throughput claim.

`fannkuch-redux-7` in the in-process suite runs the same seven-value program
and checks its final checksum, while exposing its list-construction, update,
and ownership counters. Use those counters to evaluate persistent-list changes
before interpreting end-to-end timing changes.
