# Native clutch archives

## Status

Accepted (2026-12-11). Amends [hash-pinned
dependencies](2026-12-10-hash-pinned-dependencies.md), and decides the native
archives that [clutch archives and
programs](2026-12-08-clutch-archives-and-programs.md) left open, replacing its
rule that an archive with `[native]` is a load error.

## Context

A clutch with native code cannot be archived, so it cannot be a dependency:
it must sit as a directory in a `clutch/` folder. Most of the standard
clutches have native code, so the runtime cannot stop bundling them until
archives can carry libraries.

A dynamic linker needs a library as a file, and a library is built for one
platform. A dependency's identity is one hash, and nobody should have to
download a library for a platform they are not on, nor should a project have
to pin a hash per platform.

## Decision

### A library is embedded or linked

`[native.libraries]` maps a platform to its library. The platforms are those
in use today: `macos-aarch64`, `macos-x86_64`, `linux-x86_64`, and
`windows-x86_64`. Each entry is either:

- a path inside the clutch, as today, for a library the archive **embeds**; or
- a `url` and `sha256` naming a clutch that holds the library, which the
  clutch **links** to.

```toml
[native.libraries]
"macos-aarch64" = "native/macos-aarch64/libslug_sqlite.dylib"

[native.libraries.linux-x86_64]
url = "https://example.org/sqlite-native-1.3.0-linux-x86_64.clutch"
sha256 = "…"
```

The publisher chooses: one archive with every library, a parent archive that
links one library clutch per platform, or a mix. A project pins only the
parent. The parent's hash covers the linked hashes, so what a project pins
still fixes every library it can load.

### Library clutches

A linked clutch is an ordinary clutch: an archive with a `name`, a
`version`, and `[native.libraries]`.

- It may have no `[modules]`. A manifest is valid with modules, embedded
  libraries, or both; one with neither is an error.
- It must **embed** a library for the platform it is linked under. It cannot
  link onward: links are one level deep.
- It supplies a file and nothing else. The parent declares the functions and
  resources, nothing imports from a library clutch, and neither direct-only
  visibility nor the one-provider rule applies to it. Several may share a
  name and version.

### Resolving and loading

A run resolves only the host platform. It fetches the linked clutch for that
platform, if there is one, into the store, and checks its hash like any
other; the other platforms' are not downloaded. A clutch with `[native]` and
no entry for the host is an error that lists the platforms it has.

The host loader writes the one library it needs to
`<root>/cache/sha256/<hash>/`, where `<hash>` is that of the archive holding
it, writing beside the destination and renaming into place, and reuses it
afterwards. Nothing else is extracted. Loading, the entry symbol, the ABI
check, and descriptor validation are unchanged, and the VM learns nothing of
archives or the cache.

`slug deps fetch` fetches what the host needs; `--all-platforms` fetches
every linked clutch, to prepare a store used by other platforms.

### Packing

`slug pack` accepts a clutch with `[native]`. The archive holds what it holds
today, and also:

- the `headers` and `sources` the manifest names, so that an installed clutch
  can be read and, later, built for a platform it has no library for;
- every embedded library the manifest names, which must exist.

Linked entries are copied as they are. A publisher therefore packs and
publishes the library clutches first, then writes their addresses and hashes
into the parent and packs it.

An archive named `<name>-<version>-<platform>.clutch` embeds a library for
that platform only. One named `<name>-<version>.clutch` may embed any number. `pack` uses the platform name for a clutch with no modules and one embedded
library, so the archives of a clutch's platforms do not collide.

Reading, compiling, and so packing a native clutch needs no library for the
packing platform. A missing one is reported when a program would load it, or,
for a dependency, when it resolves.

### Showing what is native

Native code runs with the user's full authority from the moment it loads,
outside every guarantee the language makes. `slug add` says that a clutch is
native, lists the platforms it has, and names the one that will be used.
`deps tree` marks native clutches.

## Consequences

- One store, one hash rule, and one fetch path serve libraries and source.
- A project has one entry per dependency on every platform.
- A publisher of a single all-platform archive makes every client download
  every library. That is their choice; linking avoids it.
- Local forks of native clutches work once the checkout holds a built library
  for the host, since a fork is packed like any clutch.
- On macOS arm64 a library must be signed, ad hoc at least, to load. A
  publisher signs the libraries it packs; Slug does not.
- The cache is disposable. An extracted library is trusted as the store is:
  whoever can write under the store root can change what is loaded.
- Removing the bundled clutches still needs the catalogue and a release
  process that builds, signs, and publishes each standard library.

## Migration

None for programs. Directory clutches, including every bundled one, keep
their path entries and load as before.

## Open

- A command that writes linked entries into a parent, as `slug add` does
  dependencies.
- Building from shipped sources for a platform with no library.
- Files a library needs beside it, such as a Windows dependency DLL or a
  resource: only the one named library is extracted.
- Linux libc variants and `linux-aarch64` in the platform names.
- Asking for confirmation before first loading a native clutch, and publisher
  trust.
