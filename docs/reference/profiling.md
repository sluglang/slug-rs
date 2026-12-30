# Profiling

Any `slug` executable on a desktop has a profiler, which samples where a Slug
program spends its time; no special build is needed. `slug profile` runs a program and writes a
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
tier left interpreted, each with the reason, such as `a call to an overloaded
function, at line 12 column 5, is not compiled yet`, the line being one of the
function's own module. A row of the own-time table ends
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
and the next call, `recur`, or loop back-edge takes it. A function about to
start has run none of the time, so a sample taken there is its caller's. At the end the run
writes one folded stack and its microseconds per line, the input of
flame-graph tools such as `inferno-flamegraph`:

```sh
SLUG_PROFILE=out.folded slug program.slug
```

Each frame is a function, named `module.function:line` by the name a `val`
gave it and the line its code starts on; the last entry of a stack is the
line the innermost function was running. A function nothing names is
`<fn #N>`, after the name of the function it is written in, as in
`sim.strike.<fn #21>:120`, and one named like an earlier one, as an overload is,
`name #N`. The native tier stays on, and time in compiled code is marked
`[native tier]`.

Some work has no check inside it. When a request for a sample arrives during
a call into the host, an `import`, or a wait, that sample is the call's: the
stack ends in `[host] slug.db.sqlite.statement.stepRaw` or
`[import] slug.string`, and a wait is the entry `(idle)`, with no function
above it. A line ends in `(unattributed)` for time that passed with no check
and no such call to explain it: a gap, under the stack the VM was in when it
next looked, not charged to a line.

A native function whose project declares that it only waits,
[`waits = true`](clutches.md), is counted as `(idle)` too.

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
