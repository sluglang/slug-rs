# The VM 2x program: what we did, what worked, what did not

Explored, not adopted as a whole. The work is kept on the branch
`spike/vm-2x` (named `perf/vm-2x` while it ran, as the decision records call
it), 24 commits ahead of `master` as of 2026-12-24. The goal
was to double the VM's speed. We did not, and this records why, so the next
attempt starts from what was measured.

Numbers are profile-guided A/B runs against master, interleaved, with
hold-out benchmarks that were never tuned against. "1.25x" means 25% faster.

## Result

| Workload | Faster than master |
|---|---|
| crawl-game, expression-evaluator | 1.25x |
| crawl-history | 1.21x |
| regex-scan, closure-accumulate, higher-order, polymorphic-record | 1.18-1.19x |
| text-wrap, stack-machine, http-server | 1.10-1.12x |
| crawl-pages, crawl-crowd, tiny-interpreter | 1.05-1.09x |
| crawl-ticks | 1.02x |
| Geomean, tuned set | 1.05x |
| Geomean, hold-out set | 1.14x |

No benchmark regressed beyond noise. Peak memory is level on small programs
and 5-11% lower on the Crawl programs. After the run, the frontend work
took a further 13% off importing the Crawl clutch (173 ms to 150 ms).

The `look` kernel, which the plan used as its yardstick, went 1.41x against
a 1.25x stage gate. Gate B (crawl-game 1.5x) was missed at 1.25x end to end,
though without the fixed import cost its runtime part is about 1.5x.

## The big wins

1. **Parameter list patterns in place.** `[]` and `[head, ...tail]` on a
   parameter were runtime calls: 8.2 million per crawl-history run. Testing
   them inline was the first change that moved Crawl at all, and the largest
   single one there.
2. **Shaped maps and in-place reads.** Records are maps at runtime. A record
   literal now shares one key list (a shape, at most 32 string keys, built at
   load time), and native code reads a field by walking to its address and
   cloning only the result. This took the `look` kernel from 1.0 to 0.71x
   of its time, 0.87x from shapes alone.
3. **Simple match patterns in place.** Literal, name and wildcard tests no
   longer go through the runtime: 0.90-0.98x on the interpreter-style
   benchmarks.

## The small wins

- Entering a closure held as a value without cloning it (about 2%).
- `len` read in place, through one helper call and one branch (3-4% on
  regex-scan).
- One-hop reads of a constant key from a global, capture or list, skipping
  the chain machinery (2.7% on crawl-ticks and crawl-game).
- Fusing chains of constant-key reads, and a direct helper for one key.
- Frontend: a signature's identity cached instead of formatted on every call
  check (3.8% of import); a fast hasher for the checker's tables (5.4%);
  searching record fields only for literal-typed ones (about 1%); sharing the
  module's expression tree instead of copying it (about 1%).

## The bad parts

- **We missed 2x, and the gap is structural.** After the list-pattern stage
  the cost is spread: about 23% clone and drop of counted values (6.6
  million function exits drop 1-7 each), 13% generated code, 13% calls and
  the adapter, 6% runtime reads. No lever above about 3% was left.
- **Fixed cost the VM cannot touch.** Importing `slug.games.crawl` costs
  150-157 ms of frontend work on every run: 44% of crawl-ticks, 58% of
  crawl-game. Subtracting it, the runtime-only gain on crawl-game is about
  1.4-1.5x and on crawl-history about 1.23x, and crawl-ticks is nearly flat.
- **Our own regression.** An inline guard for `len` emitted about 9 blocks at
  each of 24 sites and raised regex-scan's peak memory from 31.9 to about
  39 MB, because Cranelift's compile memory grows with blocks emitted. Fixed
  by moving the guard into a helper (one call, one branch) and emitting it
  only where the callee is the global `len`.
- **Gates we did not meet on their own terms.** Typed stage 3a reached about
  1.04x against 1.10x. The 3x gate for the kernel from untyped code was never
  tested, since the typed stage needed more than the cheap levers gave.
- **A false alarm.** A 1.07x "regression" on stack-machine was machine noise;
  reruns gave 1.01x. Single-workload ratios move up to 8% with environment
  size (see the stack-alignment note), so one run proves little.
- **Ideas that measured as not worth it.** A borrowed-argument convention
  for closures (about 4-6% of the run at best; a native-only mask is about
  1.5%). Native `Select`/`Spawn` gaps (1-4%). Wider values (+8 bytes cost
  1.02x). Escape analysis for records: native code builds 4 records in a
  crawl-history run and none in crawl-game, so there is nothing to remove.
- **Mistakes in the work.** An inline layout probe read past a shaped map's
  allocation and crashed (fixed by reading only the real words). A `git
  checkout` reverted an uncommitted helper. Concurrent builds disturbed a
  timing run. Lint failures were found late and fixed in style commits.

## What the measurements say about the next step

- **Interpreter share is about 1%.** All 75 hot functions in crawl-ticks
  compile; the VM interpreter is not a target.
- **Calls are mostly value callees.** 94% go through a value: 51% Slug
  closures, 26% natives, 18% declared natives. Native `len` is 58% of
  native calls.
- **Closures are what allocates.** About 1.0 million per crawl-history run
  and 200 thousand in crawl-game; a capturing closure costs about 79 ns to
  make, call and drop (6-8% of crawl-history). A smaller `Closure` (one
  allocation, one shared environment) might recover 2-3%.
- **Remaining runtime reads** are capture, cell and constant-index list
  reads; the one-hop read covers most of them.
- **The largest lever left is not in the VM.** Caching the checked and
  compiled output of unchanged clutch modules between runs would remove most
  of the 150 ms import. That adds on-disk state and needs an invalidation
  rule, so it needs a decision before work starts. The checker itself is now
  flat: type clone and drop and the call-checking path, no single hot spot.

## How the work was run

- All work on a long-lived branch in a worktree, so master stayed stable.
- Each stage measured before the next: a kernel gate first, then the Crawl
  and benchmark A/B, with PGO builds and untouched hold-outs.
- Every committed stage passed the full gate: lint, native-tier tests, the
  all-programs differential against the interpreter, native-on, the five
  ESP32-S3 checks, and torture runs with `slug-vm/shape-torture`.
- Differential tests (compiled against interpreted) were added for each new
  in-place path.

## What we would do differently

1. **Measure where the time goes before setting a target.** We opened with
   "2x" and a staged plan, and found late that 157 ms of every Crawl run is
   frontend import, a hard ceiling on end-to-end gains. A profile of whole-run
   time (import, check, compile, run) first would have put frontend and cache
   work in the plan from the start, not at the end.
2. **Measure a lever's count before building it.** The biggest win came from
   counting: 8.2 million runtime pattern matches per run. The misses were
   designed first and priced later: borrowed arguments, escape analysis, the
   Select/Spawn gaps. Each measured at 1-4% or nothing. Every ADR should carry
   a "how many times per run" number before approval.
3. **Start with what already exists, not layout theory.** The typed-native
   plan assumed layout was the main cost. In practice, testing and reading
   what already exists in place (patterns, fields, `len`) gave most of the
   gain. Shaped maps paid; flat structs and unboxed locals were never shown to
   be needed. Do inline what runtime calls do now, and change layout only
   when a profile asks.
4. **Track compile cost from day one.** Cranelift's peak memory grows with the
   blocks emitted, and we learned it from the `len` regression. Keep a memory
   number beside every speed number from the first stage, and default to a
   helper call plus one branch for guards.
5. **Run the cheap checks earlier.** Lint before every gate; a separate
   scratch worktree and target directory for instrumentation; no builds during
   an A/B.
6. **Trust single-workload ratios less.** The 1.07x "regression" was noise and
   stack alignment alone moves ratios up to 8%. Set the noise threshold up
   front and require two independent runs before chasing a regression or
   claiming a win.
7. **Report the end-to-end number at each stage.** Kernel gains (1.41x) were
   quoted while Crawl moved 1-5%. Both were true; the second is the one that
   matters, so it belongs in every update.

What we would keep: the long-lived branch in a worktree, the interleaved A/B
with untouched hold-outs, a differential test for every new in-place path,
the full gate on every stage, and stopping for a decision at each ADR.

## Still open

- Enum payload structs (their own stage, approved).
- Run-time shape creation (shapes are built at load time only).
- Typed-native stages 3b-3d from `2026-12-23-typed-native-code.md`.
- A smaller closure, a chunk-keyed direct closure call (about 2%), precise
  release at function exit (up to about 8%, complex).
- The compiled-module cache.

## What became of it

Added on 2026-12-24. Gains were measured against `master` before the
simplification and type-descriptor spikes merged.

**Adopted:** two frontend changes, retimed on current `master`: searching a
record's fields only for literal-typed ones, and sharing the module's
expressions instead of copying them.

**Not adopted:**

- **The native-tier work** (shaped maps, in-place reads and pattern tests,
  fused reads, the call shortcuts). It holds the larger gains, up to 1.25x, at
  the cost of hundreds of lines per step and a second way of doing what the
  runtime already does. In-place list and match pattern tests gave the most.
  Revisit them if pattern matching in the runtime is 15% or more of a real
  program's run.
- **The cached signature identity.** About 3% of import, with a cache every
  change to a signature must clear. Revisit if a profile of import shows
  signature formatting at 10% or more.
- **The fast hasher**, everywhere or on the checker's memo alone. The memo is
  keyed on types, so source code chooses its keys, and the hasher is unkeyed
  and pads a final chunk without its length, so `"\0"` to `"\0\0\0\0\0\0\0\0"`
  hash alike. A generated 2.8 MB module of 16,000 functions with such record
  types took 207 s to compile, against 1.9 s with the standard hasher; the
  same module with distinct letters took about 1.8 s with either. No compiler
  limit bounds the number of distinct types. Under profile guidance it added
  3% on `tiny-interpreter` and 1% on importing the Crawl clutch. Revisit only
  with a keyed hasher that resists chosen keys, a larger gain than that, and
  this test rerun.

