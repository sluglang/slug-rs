# Virtual Machine

This directory owns execution. `mod.rs` owns the `Vm` type, instruction
dispatch (`execute_instruction`), and execution orchestration: installing,
running, polling, and settling. Every other runtime responsibility lives in
the module named for it, as the module docs say: the call path (`calls`),
frames and locals, the operand stack, cleanup and unwinding, runtime errors,
operations, globals updates and reads, `select`, scheduling, timers,
progress, forks and islands, modules and imports, host functions
(`foreign`), the native tier's interface (`native`), interactive
execution, and metrics.

The call path stays together in `calls.rs`: overload selection, argument
binding, live-binding validation, closure entry, and frame creation are
traced as one sequence, so a call's checks are visible in one place. Do
not split instruction dispatch by opcode: an opcode's arm stays in
`execute_instruction`, calling into the module that owns its work.

Keep bytecode as the `Program`/`Chunk`/`Instruction`/`Op` compiler-to-VM
boundary. Preserve checked `RuntimeError` failures with source spans and call
frames; never replace an invalid program or runtime fault with a host panic.
Native producers may enqueue restricted owned values and signal progress, but
may not execute Slug or mutate VM-owned execution state directly.

Add bytecode/runtime regressions under the stable `tests/vm.rs` facade, using
its behavior modules: `bytecode`, `calls_and_native`, `collections`,
`concurrency`, `lifecycle`, or `runtime`. Run `make test-vm`; use
`cargo test -p slug-vm --no-default-features --test vm` for a focused
slim-runtime check. Every module compiles under each feature set `make
check` and CI use (slim, cooperative, metrics, threads, native hooks, and the
`no_std` ESP32-S3 build). Run `make bench-vm` before and after a hot-path
relocation, without treating timings as a threshold.
