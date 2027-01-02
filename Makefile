.PHONY: fuzz-checker fmt fmt-check lint test slim cooperative test-vm test-cli test-frontend test-loader test-nil-loader test-desktop-loader test-slug test-modules test-server test-repl test-native test-native-tier test-native-on test-native-all test-native-all-suite test-native-all-programs test-clutches test-crawl-archive bench-native-scalar stage-native-clutches test-filesystem-clutch test-process-clutches test-sqlite-clutch bench-vm bench-source bench-ab release-pgo measure-vm-memory docs-generate docs-check website-check deny check check-rust check-programs ci

fmt:
	cargo fmt --all

fmt-check:
	cargo fmt --all -- --check

# slug-vm alone with its default features: in the workspace, the native tier
# turns on native-hooks, which hides code only that feature uses.
lint:
	cargo clippy --workspace --all-targets --all-features -- -D warnings
	cargo clippy -p slug-vm --all-targets -- -D warnings

# The interpreter alone: the native tier, on by default, stays off.
test:
	SLUG_NATIVE=off cargo test --workspace --lib --bins --tests --features metrics

# The native tier needs threads; built in one command with the slim crates,
# it would turn threads on in slug-vm for all of them.
slim:
	cargo test --workspace --exclude slug-native-tier --no-default-features
	cargo test --workspace --exclude slug-native-tier --no-default-features --features metrics
	cargo clippy --workspace --exclude slug-native-tier --all-targets --no-default-features -- -D warnings
	cargo clippy --workspace --exclude slug-native-tier --all-targets --no-default-features --features metrics -- -D warnings

# Tasks and forks without threads, as single-core and embedded builds run
# them: forks take turns cooperatively.
cooperative:
	cargo test -p slug-vm --no-default-features --features concurrency
	cargo test -p slug --no-default-features --features concurrency --test legacy_syntax_conformance
	cargo clippy -p slug-vm --all-targets --no-default-features --features concurrency -- -D warnings

test-vm:
	cargo test -p slug-vm --features metrics --test vm

test-cli:
	cargo test -p slug --features metrics --test cli

# The native tier: its hooks and the slug binary built with it.
test-native-tier:
	cargo test -p slug-native-tier
	cargo test -p slug --features native --test cli native_tier

# The slug suite as programs run by default, with hot chunks compiled in
# the background.
test-native-on:
	SLUG_NATIVE=on cargo test -p slug --features metrics --tests --bins

# The binary that runs whole Slug programs as tests: optimised, with the
# debug build's checks (see [profile.checked]).
CHECKED_BUILD = cargo build --profile checked -p slug
CHECKED_SLUG = target/checked/slug

# Every chunk the tier can compile, compiled at its first entry: the slug
# suite (with the conformance corpus), the clutch suites, and the
# benchmarks must give exactly what the interpreter gives.
test-native-all: test-native-all-suite test-native-all-programs

test-native-all-suite:
	SLUG_NATIVE=all cargo test -p slug --features native,metrics --tests --bins

test-native-all-programs:
	$(CHECKED_BUILD)
	SLUG_HOME=$(CURDIR) SLUG_NATIVE=all $(CHECKED_SLUG) --allow-unexported test $(CLUTCH_SUITES)
	python3 -I scripts/native-differential.py $(CHECKED_SLUG)

# Focused subsystem aliases. Keep their integration-test target names stable.
test-frontend:
	cargo test -p slug-frontend --all-targets

test-loader:
	cargo test -p slug-loader --all-targets

test-nil-loader:
	cargo test -p slug-nil-loader --all-targets

test-desktop-loader:
	cargo test -p slug-desktop-loader --all-targets

test-slug:
	cargo test -p slug --all-targets

test-modules:
	cargo test -p slug --features metrics --test module_loader

test-server:
	cargo test -p slug --features metrics --test interactive_server

test-repl:
	cargo test -p slug-repl --features metrics --test interactive_repl

test-native:
	cargo test -p slug --test typed_native
	cargo test -p slug --test typed_sqlite
	cargo test -p slug --test typed_net
	cargo test -p slug --test typed_core
	cargo test -p slug-native-manifest

# The clutches' own tests, written in Slug and run by `slug test` with this
# repository as SLUG_HOME; slug.text.markdown's run compiled as well.
CLUTCH_SUITES = clutch/slug-core.clutch clutch/slug-io-fs.clutch clutch/slug-db-sqlite.clutch clutch/slug-os-process.clutch clutch/slug-random-secure.clutch clutch/slug-crypto.clutch clutch/slug-net-tcp.clutch clutch/slug-net-http.clutch clutch/slug-net-fetch.clutch clutch/slug-net-mcp.clutch clutch/slug-net-mcp-http.clutch clutch/slug-text-mustache.clutch clutch/slug-text-markdown.clutch clutch/slug-archive-zip.clutch

test-clutches:
	$(CHECKED_BUILD)
	cargo test --locked --manifest-path clutch/slug-crypto.clutch/native/crypto-rs/Cargo.toml
	SLUG_HOME=$(CURDIR) $(CHECKED_SLUG) --allow-unexported test $(CLUTCH_SUITES)
	SLUG_HOME=$(CURDIR) $(CHECKED_SLUG) compile clutch/slug-text-markdown.clutch/tests/compiled.slug target/slug-text-markdown-tests.cslug
	SLUG_HOME=$(CURDIR) $(CHECKED_SLUG) run target/slug-text-markdown-tests.cslug

# The frozen Crawl packed as a clutch archive and served from it: a real
# program with HTTP, SQLite and assets.
test-crawl-archive:
	$(CHECKED_BUILD)
	python3 -I scripts/crawl-archive-smoke.py $(CHECKED_SLUG)

bench-native-scalar:
	sh scripts/benchmark-native-scalar.sh

stage-native-clutches:
	sh scripts/stage-native-clutches.sh

# Stages the typed filesystem clutch and runs its CLI tests, then its own
# tests and those of the zip clutch built on it; `slug test` imports
# slug-core's native modules, so it stages that too.
test-filesystem-clutch:
	sh scripts/stage-native-clutches.sh slug-core.clutch slug-io-fs.clutch slug-archive-zip.clutch
	cargo test -p slug --features metrics --test cli filesystem
	cargo build -p slug
	SLUG_HOME=$(CURDIR) target/debug/slug --allow-unexported test clutch/slug-io-fs.clutch
	cargo test --locked --manifest-path clutch/slug-archive-zip.clutch/native/codec-rs/Cargo.toml
	SLUG_HOME=$(CURDIR) target/debug/slug --allow-unexported test clutch/slug-archive-zip.clutch

# Stages the process clutch and runs its tests and fetch's, which need it.
test-process-clutches:
	sh scripts/stage-native-clutches.sh slug-core.clutch slug-os-process.clutch
	cargo build -p slug
	SLUG_HOME=$(CURDIR) target/debug/slug --allow-unexported test clutch/slug-os-process.clutch clutch/slug-net-fetch.clutch

# Stages the SQLite clutch (building SQLite itself on Windows) and runs its tests.
test-sqlite-clutch:
	sh scripts/stage-native-clutches.sh slug-core.clutch slug-db-sqlite.clutch
	cargo build -p slug
	SLUG_HOME=$(CURDIR) target/debug/slug --allow-unexported test clutch/slug-db-sqlite.clutch

bench-vm:
	cargo bench -p slug-frontend --bench vm --features metrics

# Reports the profile-guided build, as released; set SLUG_BENCH_SLUG to
# report another executable.
bench-source:
	python3 -I scripts/pgo-build.py
	SLUG_BENCH_SLUG=$(or $(SLUG_BENCH_SLUG),$(CURDIR)/target/pgo/slug) cargo bench -p slug-frontend --bench source

# Interleaved A/B timing; BASE defaults to master, CANDIDATE to the working tree.
bench-ab:
	python3 -I scripts/bench-ab.py $(or $(BASE),master) $(CANDIDATE) $(BENCH_AB_ARGS)

# Release executables are profile-guided builds.
release-pgo:
	python3 -I scripts/pgo-build.py

measure-vm-memory:
	sh scripts/measure-vm-memory.sh

docs-generate:
	sh scripts/generate-language-support.sh
	python3 -I scripts/generate-clutch-index.py

docs-check:
	sh scripts/docs-check.sh

# Advisories against, and the sources of, each lockfile; needs `cargo-deny`.
# Not part of `check`: an advisory published today would fail unrelated work.
deny:
	cargo deny check advisories sources
	cargo deny --manifest-path firmware/slug-esp32-s3/Cargo.toml check advisories sources
	manifests=$$(python3 -I scripts/rust-clutch-crates.py) && for manifest in $$manifests; do \
		cargo deny --manifest-path $$manifest check advisories sources || exit 1; \
	done

# CI runs the two halves as parallel jobs: what Cargo builds and tests, and
# the whole Slug programs run on the checked binary.
website-check:
	cargo build -p slug --bin slug
	python3 scripts/check-website-samples.py target/debug/slug

# Random programs the checker accepts must not fail with a type error. Not part
# of CI: run it after a change to the type checker.
fuzz-checker:
	cargo build --release -p slug --bin slug
	python3 scripts/fuzz-checker.py

check-rust: fmt-check lint test slim cooperative test-native-tier test-native-on test-native-all-suite docs-check website-check

check-programs: test-native-all-programs test-clutches test-crawl-archive

check: check-rust check-programs

ci: check
