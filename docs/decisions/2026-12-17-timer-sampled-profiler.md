# Timer-sampled profiler

Status: Proposed

## Context

`SLUG_PROFILE` exists only in `metrics` builds. It records the Slug call stack
every 997 interpreted instructions, which has three faults found by trying it
on a real application:

- It cannot see native-tier code, which neither counts instructions nor
  samples, and the tier is on by default. A hot loop showed 320 thousand of
  142 million instructions; an SQLite-backed web app's startup showed 281
  million of 914 million.
- Instructions are not time. A native call, a module load, or a large copy
  counts as one.
- It exists only in builds made from a checkout, so developers working in the
  language cannot use it.

A throwaway spike replaced the counter with a timer thread that raises a flag
the VM already checks, and takes the sample at the next safe point. On release
builds, with the native tier on, sampling every 1 ms cost under 2% on loops
and recursion and nothing measurable on the web app's startup; every 0.1 ms
cost 3 to 9%. Two findings shape this record:

- The tier stops running a function natively when most of its entries exit
  early. Sample exits must not count, or sampling every 1 ms made a loop 55%
  slower and every 0.1 ms made it 7 times slower.
- A sample is charged to the next safe point, so work that has none is charged
  to the wrong line. The spike put 30% of the web app's time on the first
  line of `sqlite.prepare`. It was `import`, which re-read the module's source
  on every call, and timing `import` where it returned moved the 30% onto it.

## Decision

Profiling is a capability of the VM and its host, not of the language or of
compiled programs. The instruction set and the bytecode format do not change,
and no instruction exists to profile. The same compiled program runs with and
without profiling, and profiling never turns the native tier off.

**Collection.** A timer raises a sample request on the VM's attention flag.
The next safe point, in the interpreter or in native code that has left to it,
records the Slug call stack weighted by the time since the previous sample,
read from a clock, not counted in ticks. Sample exits do not count against a
function's native-tier record.

**Where time goes.** A sample is in one of these states: interpreted Slug,
native-tier Slug, a native function (the leaf names it), loading a module, idle
(waiting for I/O, a timer, or a channel), or unattributed. Where the VM hands
control to the host or to a long operation (a native function, an `import`,
a wait), it notes whether a sample request arrived while it ran. If one did,
that sample is the operation's: its whole time is charged to the caller's
stack with a leaf naming it, and the innermost operation is the one named, so
nested ones are not counted twice. Nothing is timed per call. Idle time is its
own state, with no function above it, not time on the next function. Native
code records that it was native when it leaves for a sample.

**A missing boundary shows.** The timer stamps each request. A sample taken
long after its request, and not covered by a timed boundary, is reported as
unattributed under the stack that took it, so work that has no safe point
appears as a visible gap, not as time on a line.

**Names.** A function a `val` names takes that name as its chunk's name, so
error traces and profiles say `divide`, not `<fn #3>`; the chunk already holds
the line it starts on and its module's name. A program names a chunk once, so
the second function of a name, an overload or a local of the same name, is
`name #N`; a function nothing names stays `<fn #N>`, and `main` is the
module's. Instructions and the bytecode format do not change.

**Data and output.** The VM keeps a bounded profile: a limit on distinct
stacks, with the rest folded into one entry. The `slug` executable writes it
as a pprof profile, and as a short text summary of the top functions by their
own time and with their callees, for agents and for the terminal. The VM
exposes the data, not a format. Analysis beyond that is left to tools that read
pprof.

**Cost.** Profiling is built into desktop builds and off until requested.
Available and not enabled, it must stay indistinguishable from noise and at
most 1%. On 2026-12-17 the spike's hooks, on the code at `dfef458c`, measured
0.997x (tuned) and 0.992x (hold-out) against it in an interleaved,
profile-guided `make bench-ab` of seven rounds, so none of the 25 workloads was
outside its own spread. Sampling at the default rate of 1 ms should stay under
5% on representative workloads, which the implementation checks the same way.
The `metrics` feature keeps the VM's internal counters and stays separate.
Builds without threads, the embedded ones, leave profiling out, since the
timer is a thread.

**Command line.** `slug profile [-o file.pprof] [--period-us n] program
[arguments...]` runs a program as `slug` would and writes the pprof file
(`profile.pprof` by default) and the summary, on standard error. `SLUG_PROFILE`
stays as the low-level output, folded stacks for flame-graph tools.

**Left for the implementation to settle (the feature question is closed: desktop
builds always include profiling):**

- Blocking and contention profiles, and sampling by native stack, which
  would see inside compiled code. Neither is needed for the first version.

**The end of a run, and signals.** Work with no safe point in it can be the
last thing a run does, or all of it, so the run's end takes the sample that no
safe point came for: what ran outside any check keeps its own stretches, in
order, and the rest is unattributed. A process stopped by `SIGINT` or
`SIGTERM` writes its profile from a snapshot that any thread can read, which
counts a wait in progress as idle, and then ends as the signal would have,
without asking the program to stop: a graceful stop would be a new semantic,
for `defer` blocks and exit codes, and is not decided here.

**Forks.** A fork is an island on a thread of its own, so it is sampled on
its own thread: one timer asks every island for a sample, each fork keeps its
own stacks, and when it ends they are merged into the spawner's profile, with
equal stacks summed, within the same limit on distinct stacks. A fork's stacks
are marked `forked`, so they read apart from the spawner's; they are not
told apart one fork from another, which keeps the profile bounded however
many forks run. This is how Go, async-profiler, and py-spy treat threads, and
unlike Node, which gives each worker a profile of its own. Samples are by the
clock, so every thread's waiting is idle time and the busy time of all
threads adds up past the time the run took. The summary takes its shares of
busy time, with waiting told apart.

## Consequences

`SLUG_PROFILE` keeps writing folded stacks, now sampled by time, with function
names; `slug profile` is how a developer or an agent asks for a profile. The
instruction-counting sampler under `metrics` is removed; the counters stay.
Error traces name functions, so text that expected `<fn #N>` for a named
function changes.

The tier's exit accounting and the places the VM times (native functions,
module loading, waiting) must stay aligned with the profiler, and a new
operation that can run long without a safe point needs a timed boundary or
shows as unattributed. The unattributed state is how that is noticed.

Samples taken from native code leave it, so a profile perturbs a native-heavy
program slightly more than an interpreted one; the cost targets above are
measured on both.

*Update, 2026-12-21.* A sample taken in compiled code does cost the function
its place: it leaves, and the interpreter re-enters compiled code at the next
call or `recur`. On a build in which that re-entry ran the function's
parameter checks again, a regex loop that took 1 s plain took 20 s sampled
every 0.5 ms, and the profile then blamed the loop's own functions: sampling
had changed what it measured. That re-check is fixed, and such a profile now
matches a plain run, but sampling can distort a run in a way no single
profile can detect. The summary therefore reports how many exits were made to
take a sample, and how many calls compiled code could not make and which hot
functions the tier left interpreted, so that a reader can compare with a plain
run, or take a longer period, before trusting a surprising profile.

## Migration

None for Slug programs or bytecode. Anything that matched `<fn #N>` in an error
trace for a function a `val` names sees its name instead. Frames in the folded
output are `module.function:line`, not `module:line`.
