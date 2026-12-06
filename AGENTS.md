# AGENTS.md

This repository is the reference implementation of the Slug language, in
Rust; the earlier Go implementation is legacy. It contains a checked bytecode
VM and the implemented subset of the language, which the support matrix
lists.
Build the language foundation before adding compatibility layers or speculative
abstractions.

## Repository map

```
crates/slug-vm/               Runtime, bytecode, dynamic values, and VM tests
crates/slug-frontend/         Source syntax, semantics, lowering, and module graph
crates/slug-loader/           Storage-independent import contracts
crates/slug-native-manifest/  Typed native binding model, canonical signatures, shim generator
crates/slug-native-adapter/   no_std typed shim calls for the VM; the only shim-calling code
crates/slug-typed-static-test/ Two typed C shims statically linked into one test image
crates/slug-desktop-loader/   Desktop import resolution and Clutch activation
crates/slug-nil-loader/       Deny-all resolver for restricted hosts
crates/slug-restricted-host/  In-memory restricted host facade
crates/slug/                  CLI, configuration, fixture tooling, and server mode
crates/slug-repl/             Terminal REPL client for `slug --server`
crates/slug-static-host/      Source contracts for statically selected modules
crates/slug-embedded-build/   Firmware build descriptors and static providers
firmware/   ESP32-S3 firmware (checked with `cargo +esp check`)
clutch/     Standard library and other modules, as clutches
lib/        The `slug.builtin` contract, `slug.channel`, and installed tools
tests/      Shared Slug conformance fixtures
docs/       Architecture, development policy, and canonical language documents
.agents/    Agent workflows and decision-record guidance
```

Read [README.md](README.md) before changing runtime behavior. For a source
language change, read the relevant file in `docs/language/` and
`.agents/workflows/language-change.md` before editing.

## Commands

Rust is installed through `rustup`; `rust-toolchain.toml` pins version 1.96.1.
Use the repository's `Cargo.lock`.

```sh
make fmt          # Format Rust sources
make fmt-check    # Verify formatting without editing
make lint         # Run Clippy with warnings treated as errors
make test         # Run unit and integration tests
make test-vm      # Run bytecode VM tests only
make test-cli     # Run public CLI tests only
make docs-generate # Regenerate the implementation support matrix
make docs-check   # Verify documentation inventory and generated output
make check        # Run format, lint, and the full test suite
cargo run -p slug -- --help
```

Run the narrowest test that proves a change while iterating. Before handing off
a Rust change, run `make check`. For documentation-only changes, run
`git diff --check` and validate every command or file reference you changed.

## Test routing

| Boundary | Test | Focused command |
|---|---|---|
| Private bytecode and VM/runtime behavior | `crates/slug-vm/tests/vm.rs` | `make test-vm` |
| Source syntax, CLI output, and diagnostics | `crates/slug/tests/cli.rs` | `make test-cli` |
| Imports, modules, exports, and live bindings | `crates/slug/tests/module_loader.rs` (tests by theme in `module_loader/`) | `cargo test -p slug --features metrics --test module_loader` |
| Configuration loading and `cfg`-related behavior | `crates/slug/tests/configuration.rs` | `cargo test -p slug --features metrics --test configuration` |
| Fixture execution behavior | `crates/slug/tests/conformance_runner.rs` | `cargo test -p slug --features metrics --test conformance_runner` |
| Fixture-sidecar validation | `crates/slug/tests/conformance_metadata.rs` | `cargo test -p slug --features metrics --test conformance_metadata` |
| Typed native manifest bindings and shim generator | `crates/slug-native-manifest/tests/manifest.rs`, `tests/shim.rs` (needs `cc`, or `clang` on Windows) | `cargo test -p slug-native-manifest` |
| Typed native adapter | `crates/slug-native-adapter/tests/adapter.rs` | `cargo test -p slug-native-adapter` |
| Typed native clutches through the desktop loader | `crates/slug/tests/typed_native.rs` (needs a C compiler) | `cargo test -p slug --test typed_native` |
| `slug.db.sqlite` on typed bindings (Unix, needs system SQLite) | `crates/slug/tests/typed_sqlite.rs` | `cargo test -p slug --test typed_sqlite` |
| `slug.io.fs` through the CLI (stages the clutch first) | `crates/slug/tests/cli/filesystem.rs` | `make test-filesystem-clutch` |
| Static typed providers (descriptor checks, build, two-shim link) | `crates/slug-embedded-build/tests/typed.rs`, `crates/slug-typed-static-test/` (need `cc` and `ar`) | `cargo test -p slug-embedded-build -p slug-typed-static-test` |
| Repository legacy-syntax fixtures | `crates/slug/tests/legacy_syntax_conformance.rs` | `cargo test -p slug --features metrics --test legacy_syntax_conformance` |

`make test` runs the full unit, binary, and integration suite. See
[`docs/engineering/testing.md`](docs/engineering/testing.md) for each layer's
scope and regression expectations.

## Tooling

When the IntelliJ IDEA MCP server is enabled, use it for repository navigation,
symbol-aware search, diagnostics, refactoring, and running IDE configurations.
Fall back to command-line tools when the server is unavailable or does not
support the required operation.

## Change rules

- Keep source-language semantics in `docs/language/`, not only in implementation
  code or tests.
- A syntax or semantic change must update the applicable specification,
  `docs/language/slug.ebnf`, and the README capability statement when it changes
  the implemented subset. Update focused design notes only when they own the
  affected feature.
- Prove bytecode behavior in `tests/vm.rs`. Prove source syntax, diagnostics,
  or observable output through `tests/cli.rs`.
- Keep bytecode in-process and unstable. Do not serialize it or treat opcode
  layouts, values, or variants as language or Rust API compatibility promises.
- Preserve checked failures: invalid source and runtime faults must produce
  `SourceError` or `RuntimeError`, never a host panic.
- Keep comments and public Rust documentation focused on non-obvious behavior,
  failure modes, ownership, or invariants.
- Do not edit `Cargo.lock` manually. Do not add dependencies unless they remove
  more owned complexity than they create.
- Do not change unrelated tests to make a refactor pass. If pre-existing tests
  fail, report the failure instead of hiding it.

## Design records

Create an agent note under `docs/decisions/` for a non-trivial decision that
changes syntax, semantics, runtime architecture, error behavior, or the
compatibility policy. Follow `docs/decisions/README.md`. Do not create a note
for mechanical edits or a local bug fix whose design is already specified.

Architectural Decision Records (ADRs) without a status suffix represent current
decisions. Files ending in `-superseded.md` or `-withdrawn.md` are historical
and must not be treated as current architectural guidance. When making
architectural changes, consult current ADRs first. Preserve historical ADRs and
update their status and references when replacing decisions.

## Working agreement

- Inspect existing code and tests before choosing an implementation.
- Keep commits scoped to one coherent prompt when a commit is requested.
- Commit messages MUST use Semantic Commit Messages with one of these types:
  `feat`, `refactor`, `fix`, or `chore`.
- Use the 50/72 commit-message format:

  ```text
  <semantic commit type>(<scope>): <subject>

  <body>
  ```
- Append user-visible repository changes to `changelog.md` under `Unreleased`.
- Do not commit secrets, build artifacts, or local editor state.
