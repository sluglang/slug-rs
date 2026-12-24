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

1. Two forms of many bytecode ops. The compiler emits inline ops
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

(none yet)
