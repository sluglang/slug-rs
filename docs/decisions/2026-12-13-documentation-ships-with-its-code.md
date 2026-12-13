# Documentation ships with the code it describes

## Context

Library documentation lived in the repository's `docs/` and in a
hand-maintained copy under `agent-docs/`, apart from the clutches it described.
A project that pinned a clutch had no documentation of the version it pinned,
and the copies had drifted from each other.

## Decision

**What a package ships.** An archive keeps the documentation for its users in
`docs/`, with `README.md` as the entry page. The first paragraph of that page
says what the package is for. A clutch directory's `docs/` is that folder. A
project's `docs/` also holds its own notes, so it keeps the pages to be packed
in `docs/clutch/`, and `slug pack` puts them in the archive's `docs/`. No
manifest key names either.

**Links.** A link from one of these pages to another is relative. A link to
anything outside the folder is a full URL, so it still works after the folder
is copied elsewhere.

**Ownership.** A clutch's `docs/` states its behaviour. Its modules'
documentation comments summarise and do not repeat it. The repository's `docs/`
keeps what belongs to Slug itself: the language, the runtime, the command line,
the clutch format, the host interfaces, and the builtins and modules that are
not in a clutch.

**Versions.** The folder is part of the archive, so a change to it is a change
to the clutch, which needs a new version under
[versioning by change](2026-12-13-clutches-are-versioned-by-change.md).

**An installation** holds Slug's own documentation as `docs/language/`,
`docs/reference/` and `docs/generated/`, laid out as in the repository.

**The agent package** in `agent-docs/` holds the quick start and an index of the
standard clutches, so an agent knows which clutch to pin for what. The index is
generated from each clutch's manifest and the first paragraph of its
`docs/README.md`.

**A project's copy.** `.slug/docs/` holds Slug's documentation as `slug/`, and
each direct dependency's as a folder named by its label. Only direct
dependencies are there, because a project
[imports only what it declares](2026-12-13-local-clutches-are-declared.md).
`slug init`, `slug init --sync`, `slug add`, `slug remove` and
`slug deps fetch` write it, replacing it whole; the last is what a fresh clone
runs. Running a program does not touch it.

**No documentation command.** Browsing a project's documentation, and its
dependencies', is left to a local website served by the Slug Site Generator.

## Consequences

Documentation and code are pinned by one hash. A documentation fix reaches a
project when it takes the new version. An archive with a `docs/` folder
loads in Slug 0.8.0, which ignores it. A third-party clutch is not in the index.

## Migration

The networking, filesystem, signal, standard input, filesystem watch, Markdown
and Crawl pages move to their clutches, and their website addresses change.
`agent-docs/` loses its API references and library guide, which
`slug init --sync` removes from a project.
