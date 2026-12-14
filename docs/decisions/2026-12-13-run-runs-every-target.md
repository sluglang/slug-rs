# `slug run` runs every target, and only it fetches

## Status

Accepted (2026-12-13). Amends the rule for remote references in [hash-pinned
dependencies](2026-12-10-hash-pinned-dependencies.md#running-and-fetching).

## Context

That record says a remote reference is run explicitly, `slug run <ref>`, and
a filesystem target needs no `run`. `slug run` itself only ran a compiled
`.cslug` artifact, and no remote reference could be run at all.

Keeping `run` for some targets and not others means a user has to know which
is which. Someone trying Slug should be able to run a clutch from an address
without first downloading it, and should not do so by accident.

## Decision

### `run` is the long form

`slug run <target>` runs anything `slug <target>` runs: a source file, a
clutch directory or archive, a project directory, or a compiled artifact.
`slug <target>` is its short form for every target on the filesystem. An
artifact is a file named `.cslug`, or one that starts with an artifact's
header.

`run` is followed by options or a target, never a command, so
`slug run deps` runs the file or directory `deps`.

### Only `run` uses the network for a target

A target holding `://` is an address. `slug <address>` is a usage error.
There is no fallback in either direction: a path that does not exist is not
looked up anywhere else.

### What `run` fetches

An `https:` or `http:` address of a clutch archive:

```text
slug run https://host/app.clutch[:program][#sha256=<hash>] [arguments...]
```

- The hash is optional. With it, a stored archive of that hash is used without
  fetching, and a fetched one must have it. Without it the address is fetched
  on every run, redirects must stay on `https:`, and offline mode fails.
- Plain `http:` needs the hash.
- The fetched archive goes into the store, and each run says on standard error
  which address and hash it is running.

Running an address without a hash trusts whoever serves it, as `slug add`
does for the address it is given. The clutch's own dependencies stay pinned
by hash.

## Consequences

- A fetched clutch has the permissions of any Slug program: files, network,
  environment, and configuration from the working directory. Nothing here
  sandboxes it.
- Addresses of source files and artifacts, other schemes, and names looked up
  in a catalogue or repository are not run. They need their own decision.

## Migration

None. `slug run program.cslug` behaves as before, and an artifact under
another name is still recognised by its header.
