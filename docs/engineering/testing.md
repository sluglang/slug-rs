# Testing

Tests are evidence for specified behavior. They do not create a language
guarantee when the language documents say otherwise.

| Test | Use for | Focused command |
|---|---|---|
| `crates/slug-vm/tests/vm.rs` | Bytecode execution, values, globals, closures, frames, scheduler behavior, and source spans. | `make test-vm` |
| `crates/slug/tests/cli.rs` | Accepted source, printed output, exit status, and rendered diagnostics. | `make test-cli` |
| `crates/slug/tests/module_loader.rs` and its themes in `module_loader/` | Import resolution, module initialization, exports, live bindings, and module-backed type information. | `cargo test -p slug --features metrics --test module_loader` |
| `crates/slug/tests/configuration.rs` | Immutable configuration loading, precedence, conversions, and source builtins. | `cargo test -p slug --features metrics --test configuration` |
| `crates/slug/tests/conformance_runner.rs` | Fixture-sidecar parsing and process-level success or failure execution. | `cargo test -p slug --features metrics --test conformance_runner` |
| `crates/slug/tests/conformance_metadata.rs` | Rejection of malformed or incompatible fixture metadata. | `cargo test -p slug --features metrics --test conformance_metadata` |
| `crates/slug/tests/legacy_syntax_conformance.rs` | The repository's schema-1 fixtures in `tests/conformance/legacy-syntax/`. | `cargo test -p slug --features metrics --test legacy_syntax_conformance` |
| `crates/slug/tests/interactive_server.rs` | Server protocol lifecycle, sessions, output events, and root execution. | `cargo test -p slug --features metrics --test interactive_server` |
| `crates/slug-repl/tests/interactive_repl.rs` | Terminal client's process transport, prompts, and diagnostic rendering. | `cargo test -p slug-repl --features metrics --test interactive_repl` |
| `crates/slug-vm/tests/cslug_host.rs` | `.cslug` artifact encoding, verification, and host execution. | `cargo test -p slug-vm --test cslug_host` |
| `crates/slug/tests/restricted_host.rs` | The in-memory restricted host. | `cargo test -p slug --test restricted_host` |
| `crates/slug/tests/test_runner.rs` | `slug test` against clutches in a temporary `SLUG_HOME`. | `cargo test -p slug --test test_runner` |
| `tests/tools/test-runner.slug` | Installed application runner: tags, continuation, failure/error classification, duplicate modules, discovery errors, and empty suites. Deliberately failing inner suites are checked by the outer program. | `"$SLUG_HOME/target/release/slug" tests/tools/test-runner.slug` |
| `crates/slug/tests/typed_native.rs`, `typed_core.rs`, `typed_net.rs`, `typed_sqlite.rs` | Typed native clutches through the desktop loader: the binding model, `slug.core`, `slug.net.tcp`, and `slug.db.sqlite`. They need a C compiler, and SQLite for `typed_sqlite`. | `cargo test -p slug --test typed_native` (and so on) |
| Clutch `[tests]` files | Each clutch's Slug tests, run by `slug test` after staging native libraries. | `make test-clutches` |

The VM and CLI targets are common loops, so Make exposes them directly. Run the
listed `cargo test --test …` command for the remaining focused integration
boundaries; `make test` runs all of them. The corresponding Make aliases are
`test-frontend`, `test-modules`, `test-server`, and `test-repl`.

The stable `vm.rs` and `cli.rs` integration-test targets are facades, not one
undifferentiated behavior bucket. Their child modules are the first place to
add a regression when one applies: VM tests are grouped around bytecode,
calls/native functions, collections, concurrency, host lifecycle, and runtime
metrics/structural validation; CLI tests are grouped around basics, language
core, modules, types, patterns/cleanup, concurrency, filesystem, standard
input, and diagnostics. Keep the facade target name and existing assertions
stable while reorganizing tests.

## Feature matrix

`make check` runs formatting and Clippy checks, validates the default
scheduler runtime with metrics, invokes `make slim` for every supported
no-default-features configuration and `make cooperative` for the
concurrency-without-threads configuration, checks the documentation, and runs
`make test-clutches`. CI runs it as two parallel jobs, `make check-rust` and
`make check-programs`. `make slim`
runs tests and strict Clippy both without extra features and with `metrics`.
Use `cargo test -p slug-vm --no-default-features --test vm` for a focused slim VM loop.

Add a regression test with every behavior change. Error behavior must assert a
Slug error or CLI diagnostic rather than merely proving that execution did not
panic. Source syntax and user-visible behavior require a CLI test even when a
VM test covers the same execution path.
