# Clutch Archives Plan

This plan implements
[clutch archives and programs](../../decisions/2026-12-08-clutch-archives-and-programs.md).

## Scope and invariants

- No VM, `slug-loader`, or embedded change. Archive reading lives in
  `slug-desktop-loader`, and running and packing live in the CLI
  (`crates/slug`).
- A directory clutch without the new keys behaves exactly as now, including
  its test-module names and diagnostics.
- Import candidate order does not change for modules outside archives.
- Each step ends with the full CLI, module-loader, and clutch suites
  passing.

## 1. Clutch identity and programs in the manifest

- [x] Parse `name`, `version`, `requires-slug`, `default-program`, and
  `[programs]` in `clutch.toml`, with the decision's validation, and add
  them to the allowed top-level keys (`require_keys` in `clutch.rs`).
- [x] Name test modules from the clutch's `name`, falling back to the
  directory name.
- [x] Check `requires-slug` against the workspace version at index time.
- [x] Give each standard clutch `name` and `version = "0.6.0"`. Add a
  test that every clutch in `clutch/` carries the workspace version, so a
  release bump cannot miss one.
- [x] Loader tests: name mismatch, bad version forms, `requires-slug`
  too new, program naming an unlisted module, unknown `default-program`.
- [x] Update `reference/clutches.md` (identity, programs).

## 2. Clutch roots behind one interface

- [x] Introduce a clutch root type in `slug-desktop-loader` with directory
  and archive variants. Route `clutch.toml`, module sources, test files,
  assets, and `slug.toml` reads through it. Today these read the file
  system directly in `clutch.rs` (`from_manifest`, asset lookup) and
  `lib.rs` (`resolve`, `resolve_test_module`, `asset`).
- [x] Decide how an archive member's identity fits into `ModuleKey` and
  `clutch_containing`: a member's location string, `<archive>!/<member>`,
  is its key, and `ClutchRoot::contains` answers which clutch holds a key.
- [x] Only the directory variant exists at this point.

**Gate:** no observable change. All existing suites pass unmodified.

## 3. Archive reading

- [x] Choose the zip reader: a purpose-built reader and writer
  (`clutch/archive.rs`) over `miniz_oxide` for deflate, rather than the
  `zip` crate. The validation is ours either way, and owning the writer
  keeps `slug pack` byte-for-byte reproducible. `slug-vm` is unchanged, so
  the ESP32 build is unaffected. Checked against the system `zip` and
  `unzip` in both directions.
- [x] Add the archive variant: read the file once into memory, validate the
  central directory under the decision's rules and limits, and decompress
  members on demand with the size limits enforced.
- [x] Repository manifest entries may name an archive file. Check its file
  name against its manifest. Reject `[native]` and platform-suffixed names.
- [x] Skip a leading `#!` line.
- [x] No importer-relative or project-root lookup for modules inside an
  archive.
- [x] Loader tests with archives built in the tests: module, test file, and
  asset from an archive; `..`, absolute, `\`, duplicate, case-duplicate,
  symlink, and encrypted members; per-member, count, and total limits,
  including a member whose stated size lies; file name mismatch; native
  rejected; diagnostics show `!/` paths.
- [x] The CLI shows source lines of archive modules in diagnostics
  (`read_archive_location`).

## 4. Running a clutch

- [x] In `main.rs`, treat an entry argument ending in `.clutch`, with an
  optional `:program`, as a clutch run. Accept both archives and
  directories.
- [x] In `host.rs`, layer the clutch over home, skipping the layer when
  home already indexes the same clutch, and read no project clutch layer.
- [x] Configuration sources: library TOML, clutch `slug.toml`, the
  working-directory project `slug.toml`, environment, and arguments.
  Update `language/configuration.md`.
- [x] Usage errors: unknown program (list the programs), no default (list
  them), no programs.
- [x] CLI tests: default and named programs from a directory and from an
  archive; arguments reach `main`; conflict with an installed module;
  configuration precedence; an archive run from another working directory.
- [x] Add the new form to `slug --help`.
- [x] Known limit, documented: a program's own module cannot declare
  `foreign` functions, since the entry program is compiled from source
  and no activation is staged for it.

## 5. `slug pack`

- [x] Implement the decision's member selection, deterministic ordering,
  timestamps, and permissions, plus the `#!` line and executable bit for a
  clutch with programs.
- [x] Check the written archive by loading it and compiling every module,
  with its static imports, from it (stricter than programs only). On
  failure, delete the output.
- [x] CLI tests: packing twice gives identical bytes; stray files are left
  out; a clutch using a relative import fails the check; native and
  versionless clutches are refused; on Unix, the packed file runs directly.

## 6. Crawl as the first user

- [x] Move `play.slug` to `modules/play.slug` as `slug.games.crawl.play`.
  Add `name`, `version`, and `[programs]`, and index the new module in
  `clutch/manifest.toml`.
- [x] Update docs and scripts that run `play.slug`.
- [x] CI smoke test: pack Crawl, then run the archive from a temporary
  directory against a fresh database, check that it serves the first page,
  and stop it (`scripts/crawl-archive-smoke.py`, `make test-crawl-archive`,
  part of `make check`).
- [x] A run sets aside an installed clutch of the same name, decided
  during this step: every installation ships Crawl, so under the strict
  rule its archive could run nowhere.
- [x] Changelog entry; `README.md` section on running and packing clutches;
  mark the decision Accepted.

## 7. Projects and the private `main`

- [x] Repository manifests and `ClutchRepository::new` refuse `main`; an
  import of `main` resolves only from its own clutch's modules or as the
  entry.
- [x] `pack_clutch` packs a project: root `clutch.toml` without
  `[modules]`, `[tests]`, or `[native]`; modules from `src/`; `slug.toml`
  and `assets/`; no `tests/`; default program `<name> = "main"` when
  `src/main.slug` exists and none is listed; refuse a project
  `clutch/manifest.toml`.
- [x] Tests: repository refuses `main`; another clutch cannot import a
  running clutch's `main`; a project packs and runs, with its assets and
  configuration, and without its tests; the refusals.
- [x] Try it on a scratch copy of `../ssg`: ssg's `watch` and `preview`
  do not compile on this Slug (they use the `chan<T>` type, which became
  `sink<T>`/`source<T>`), so pack refused it, as it should. With those two
  cut from the copy, it packs (51 KB) and `./ssg-0.1.0.clutch build
  --project website` writes the same 33 pages as `slug src/main.slug`.
- [x] Docs: clutch reference (packing a project, `main`), configuration's
  project layout, changelog.

## 8. Project manifest

[Decision](../../decisions/2026-12-08-project-manifest.md).

- [x] `project.toml` marks a project root; `slug.toml` is configuration
  only, read from the project root or a lone program's directory.
- [x] `project.toml` keys: identity, `requires-slug` (checked on every
  run), `[programs]`, `default-program`; refuse `[modules]`, `[tests]`,
  `[native]`, and unknown keys.
- [x] `slug pack` reads `project.toml` in place of the root `clutch.toml`.
- [x] `slug <project>[:program]` runs a project program from source, with
  the program's module as entry module.
- [x] Fixtures, example projects, docs, and changelog.

