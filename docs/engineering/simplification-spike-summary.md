# Simplification spike: merge summary (2026-12-24)

`spike/simplify` against master at `0ae5bc1c`, which had not moved when this
was written. The experiments, including those that failed, are in
[the experiment log](simplification-spike.md).

## Recommendation

Merge it, after deciding the API and behaviour changes below. Speed is
unchanged, memory is lower and there is less to understand.

The gain in simplicity is modest, not radical: about 900 fewer lines of source
(1%) and seven fewer lines with `unsafe`. The larger candidates (dropping the
native tier or the combined instructions) were measured and did not justify it.

## Measurements

PGO builds of `0ae5bc1c` and `b81bec0e`, macOS arm64. Later commits are
documentation.

| Measure | master | branch |
|---|---|---|
| Benchmarks, 7 rounds, tuned / hold-out | 1.00x | 1.00x / 1.00x |
| Peak RSS, geomean of 27 benchmarks | 1.00 | 0.96 |
| `crawl-pages` peak RSS | 84.8 MB | 67.9 MB |
| Live heap, four library modules, from source | 23.7 MB | 15.8 MB |
| The same, from a `.cslug` | 12.0 MB | 8.6 MB |
| Start-up, hello world (200 runs) | 4.30 ms | 4.29 ms |
| Executable | 6,233,696 B | 6,183,968 B |
| Lines in `crates/*/src` | 97,234 | 96,314 |
| Lines with `unsafe` in `crates/*/src` | 157 | 150 |
| `#[test]` functions | 1,333 | 1,338 |
| Lines in `crates/*/tests` | 38,041 | 38,217 |

- No benchmark is slower beyond its spread. `http-server` read 1.03x with
  spreads of 2% and 6%; over 9 runs it retires the same instructions (5,336M
  and 5,331M). `invaders-game` peaks 1 MB higher.
- Live heap was read with the system allocator. With the shipped allocator the
  earlier gain in peak memory from source was not dependable (experiment 12).
- The dependencies, CI and Makefile are unchanged.

## Behaviour changes

Both are in the changelog.

- A `fork` in a declaration's tag argument or an enum payload case's default, at
  module top level, is a compile error. It was accepted and failed when run.
- A native clutch library is never closed, a rejected one included. A process
  may not see a rebuilt library until it restarts. This partly replaces an
  earlier [decision](../decisions/2026-09-07-deterministic-native-clutch-shutdown.md);
  see [the new one](../decisions/2026-12-24-native-libraries-stay-loaded.md).

## API changes to decide

The brief asked for public APIs to be preserved. These are not. Nothing in the
workflows, Makefile or scripts runs `cargo publish`, so they affect this
repository and anyone building against its source.

| Change | Who notices | Can it be dropped? |
|---|---|---|
| `Op` has one form per instruction; the `...Pooled` variants are gone and operands are ids from `Program` or `ProgramBuilder` | Anyone building bytecode by hand | Hard: later work builds on it |
| `NativeOperation` removed (hidden) | A replacement native tier | Hard, for the same reason |
| Adapter `install` loses `owner`; its contract now forbids unloading the code. Generated `typed_provider_functions()` takes no arguments | Embedders linking typed providers | Yes: reverting `694b24f8` conflicts only in one doc comment (keep the current line), then compiles and passes `typed_native` |
| `ModuleInstance.program` removed | Users of `slug-frontend` | Yes, at the cost of its memory |

Added to `Program`, and documented: `intern_global_name` and the `push_*`
methods that add an instruction's data to its tables. Added but hidden from the
documentation: `BinaryOperator::code` and `from_code`, `struct_fields` and
`global_name` on `ProgramBuilder`, a few id types. An id from another
program is rejected only when out of range. `.cslug` files from the same source
can differ by a few bytes from master's.

## What is in it

- One form for each bytecode instruction, and the opcode and operator lists
  written once, with a test pinning the opcode tags.
- Seven of the front end's tree walks share one traversal; the type-inference
  walks stay separate.
- Libraries never close, which removes the leases and close paths.
- Smaller loaded modules; verification reads compiled chunks in place.
- Repeated closure, frame, update and rebinding code removed.
- A test that failing updates report the same with and without native code.

`9c73a7e6` (an experiment) and `451b56f2` (its revert) cancel out. A squash
merge leaves no trace of them; if picking commits, skip both. Whether the other
commits apply one at a time has not been checked.

## Verification

On `b81bec0e`, all passed: `lint`, `test`, `slim`, `cooperative`,
`test-native`, `test-native-tier`, `test-native-on`, `test-native-all`,
`test-clutches`, `test-crawl-archive`, `docs-check`, `website-check`, the
ESP32-S3 checks (`slug-vm`, the adapter and three firmware configurations) and
Windows-gnu clippy. All of it ran on macOS. Linux, arm64 Linux,
ThreadSanitizer and running on Windows are left to CI.

## Left open

- Language changes that would simplify the implementation, listed in the log.
- One `Program` shared by the compile cache and the VM (about 3 MB).
- A Miri job for `slug-vm`'s `sync` module: nothing runs Miri today.
- Much of the native tier's VM code appears to compile in builds without it,
  embedded included. Not checked.
- Memory the native tier's compiler leaves in the allocator (experiment 19).
