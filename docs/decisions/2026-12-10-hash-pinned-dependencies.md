# Hash-pinned dependencies

## Status

Accepted (2026-12-10); network fetching amended 2026-12-11, and running a
remote reference by [`slug run` runs every
target](2026-12-13-run-runs-every-target.md). Builds on [clutch archives and
programs](2026-12-08-clutch-archives-and-programs.md) and the [project
manifest](2026-12-08-project-manifest.md).

## Context

A program finds its clutches today in the distribution's `clutch/` folder,
a project's own `clutch/` folder, and the installed set, through one global
module-to-clutch map (`clutch/manifest.toml`). The runtime therefore ships
every standard clutch whether or not a program uses it, and a project cannot
say which clutch, at which content, it was written against.

The direction is a minimal runtime, clutches distributed independently, and
dependencies stated by the project. The model is Zig's: no mandatory central
repository and no version solver. A dependency is a location plus a hash; the
hash alone is its identity.

A clutch already declares the module names it provides in its `[modules]`
table, so a project need not map modules to clutches itself.

## Decision

### A dependency is a URL and a hash

`project.toml` gains `[dependencies]`. One entry per direct dependency:

```toml
[dependencies.markdown]
url = "https://example.org/markdown-2.0.0.clutch"
sha256 = "…"
```

- `sha256` is the dependency's identity. A fetched archive whose hash differs
  is rejected and not stored. `url` says only where to retrieve it, and may be
  a `file:` URL or a path.
- The table key is a local label for people and for `slug remove`. Nothing
  resolves through it. The clutch's own `name` and `version` are for people
  too; they never select or compare dependencies.
- `project.toml` is also the lockfile. `slug add` writes one entry, the
  direct dependency, and no tree. Each clutch declares its own dependencies
  with hashes in its `clutch.toml`, so the closure is the walk from the
  project's entries and needs no second record.

### The dependency set is the module search path

`import "slug.text.markdown"` resolves to the clutch, among the project's
dependency closure, whose `[modules]` provides that name.

- A project sees the modules of its **direct** dependencies only. A clutch
  sees the modules of the dependencies it declares only. Removing a
  dependency cannot break code that did not name it.
- **One module name has one provider in the whole graph.** Two different
  hashes providing the same module name is an error that names both, however
  far apart they are. So is the same name and version with different hashes.
  There is no version selection and no silent choice.
- A dependency that cannot be fetched, whose hash fails, or whose declared
  dependency lacks a hash is an error, not a fallback to another source.
- `clutch/manifest.toml` stops being a per-project concept. It remains in the
  distribution as the catalogue of recommended clutches: where a bare script
  may name a clutch on demand (below), and what `slug add <name>` offers.

### Bare scripts

`slug main.slug` has no `project.toml`. It may import the runtime's built-in
modules and the clutches in the distribution's catalogue. A catalogue clutch
is fetched into the shared store on first use. A script needing anything else
is a project.

### Running and fetching

Running resolves, fetches what is missing, verifies, then runs.
`slug deps fetch` does the same without running, to prepare for offline use.
Offline mode, `--offline` or `SLUG_OFFLINE`, fails on any missing dependency
instead of fetching. A repository or remote reference is run explicitly,
`slug run <ref>`; a filesystem target needs no `run`, and there is no
fallback from one to the other.

### Local forks

A flag replaces a dependency with a local checkout for one invocation:

```sh
slug run --fork markdown=../markdown .
slug test --fork markdown=../markdown
```

- The target is a directory with a `clutch.toml`, or a project with a
  `project.toml`. It replaces the clutch of that `name` wherever it appears in
  the closure, including as a dependency of a dependency.
- A name that matches nothing in the closure is an error.
- A fork is not hash-verified. Starting a run with a fork prints one line
  saying so.
- The original archive is still fetched and checked, since the match is by
  the name inside it. The fork is packed as `slug pack` would pack it, into a
  cache under the store root, so it is an archive like any other; a native
  clutch cannot be forked until archives can carry native code.
- `slug pack` refuses `--fork`. A manifest has no fork field; a permanent
  change is a new `url` and `sha256`.

### Fetching over HTTP

The hash is the identity, so the transport is untrusted: a download that
fails its hash is discarded. `http:` and `https:` addresses are fetched by
running the system `curl`, not by a client built into the runtime. That adds
no code or dependency to the binary, and the platform's certificate store
and proxy settings, including a corporate CA, apply as they do for any other
tool. A missing `curl`, or one that fails, is an error that says so. The
method can change later without changing the manifest, which records only
the address and the hash.

### Shared store and the project's `.slug/`

Verified archives live in a shared, content-addressed store under
`<root>/repo/sha256/<hash>.clutch`. Extracted native libraries and derived
resources live under `<root>/cache/`. Clutches are not copied into projects.
A project's `.slug/` holds only generated, gitignored material (dependency
inspection and documentation). The project's `clutch/` folder keeps working
for project-owned clutches; retiring it for dependencies is a later step,
after `--fork` can replace it.

The store root is set by an environment variable and defaults to a per-user
directory. This record does not name it: `SLUG_HOME` already means the
installed distribution, and the name for the data root is left to
implementation. Keeping the root separate from the install lets a later
change keep several runtime versions side by side behind a `current` link;
nothing here depends on that.

### Configuration is not toolchain settings

`slug.toml` stays program configuration only, as the [project
manifest](2026-12-08-project-manifest.md) set. Repository location, offline
mode, and, later, trusted publishers and corporate catalogues are toolchain
settings: environment variables and flags first, and a user-level toolchain
file under a different name when one is needed.

### Command surface

| Command | Does |
| ------- | ---- |
| `slug add <url\|name>` | Adds one `[dependencies]` entry, fetching to read the name and hash |
| `slug remove <label>` | Removes that entry |
| `slug deps tree` | Prints the closure and which module each provides |
| `slug deps fetch` | Fetches and verifies the closure |
| `slug repo install / list / find / purge` | Manage the shared store |
| `slug pack` | As today; records each dependency's hash in the archive |

`slug deps sync` is not adopted: nothing needs it beyond `deps fetch` and the
documentation refresh. `slug init`, `docs sync`, and standalone and
embedded packaging targets are separate decisions.

### Packing

A packed clutch declares its direct dependencies with `url` and `sha256`.
`pack` fails when a dependency has no hash, or when a fork is in effect.
Bundling dependencies into the archive (`--standalone`) is a later decision.

## Open

- Name of the store-root variable and its default per platform.
- Schemas for the catalogue, and for `url` forms other than `http:`,
  `https:`, `file:`, and paths.
- Signatures, publisher identity, and trust. One requirement is fixed now:
  clutch metadata flags native code, and `slug add` shows the flag.
- Whether the fork build cache for native clutches is keyed by source hash.
- Documentation extraction from dependencies.

## Consequences

- A project says exactly what it was written against, and the same hashes
  give the same program on any machine.
- No version solver, no lockfile separate from the manifest, no central
  service the runtime needs to be useful.
- The distribution can drop bundled clutches once the catalogue and fetch
  exist; until then the existing search order keeps working.
- Importing a transitive dependency's module requires adding it. A diamond
  that needs two versions of one clutch is unsupported, and fails with a
  conflict.
- Every clutch must carry its dependencies' hashes, which `pack` enforces.

## Migration

None until `[dependencies]` is implemented. Projects that rely on the
distribution's clutches keep working while the search order stands. A project
that uses a catalogue clutch adds it with `slug add` when the catalogue
replaces the bundled folder.
