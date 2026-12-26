# Write a project in Slug

This is a copied application-writing guide. Read
[getting-started.md](getting-started.md) for setup and project layout, then
[language.md](language.md) before writing code. Find the clutch for what you
need in [clutches.md](clutches.md), and use the runnable
[examples](examples/README.md) as starting points. When something fails,
consult the [troubleshooting tables](troubleshooting.md). To move the project to
a newer Slug, follow [upgrading](upgrading.md).

The application's root `AGENTS.md` owns its commands, architecture, and local
conventions. Keep additions there or in application docs so this directory can
be replaced when updating. [VERSION](VERSION) identifies this package and its
implementation baseline. Confirm which runtime the application actually uses.

Use the existing Slug runner the application records for every Slug command;
these docs write it as `slug` (see [setup](getting-started.md#runner-and-library)
for a release installation's and a source checkout's paths). Downloading or building a runtime, substituting another executable,
or staging native clutches requires explicit user confirmation. If the
installation is unavailable, report the issue and ask how to proceed.

## Reference documentation

`slug init` and `slug add` write the documentation of the installed Slug and of
the project's dependencies under `.slug/docs/` in the project. It is generated:
do not edit or commit it.

| Need | Read |
|---|---|
| Implemented features | [Support matrix](../.slug/docs/slug/generated/language-support.md) |
| Language rules | [Language specification](../.slug/docs/slug/language/language-specification.md) and [grammar](../.slug/docs/slug/language/slug.ebnf) |
| Observable runtime rules | [Runtime requirements](../.slug/docs/slug/language/runtime-requirements.md) |
| Focused explanations | [Language documentation index](../.slug/docs/slug/language/README.md) |
| Builtins, channels, the test runner | [Builtins](../.slug/docs/slug/reference/builtins.md) |
| Packaging and resolution | [Clutches](../.slug/docs/slug/reference/clutches.md) |
| A dependency's modules | `.slug/docs/<clutch>/README.md` |

The specification describes the target language; the support matrix records
what this implementation supports. Neither a roadmap nor a specification
example alone proves availability. The guide summarizes those contracts and
does not redefine them. Report disagreements instead of silently choosing a
new behavior. The source of Slug and of its clutches is at
[sluglang/slug-rs](https://github.com/sluglang/slug-rs).

### Finding a page

A project's agent configuration offers the `slug-docs` MCP server, which
searches `.slug/docs/` together with the project's `website/`. When you do not
know which page covers something, use its `search_docs`, then `read_page` with
a `heading` to read only that section. When you know the page, or the server is
not available, read or search the files.

## A productive workflow

1. Confirm the recorded runner and its installed clutches work
   together. Follow the setup guidance if the installation is unavailable.
2. Inspect the application's modules and tests; select the smallest change.
3. Verify any unfamiliar syntax or callable signature before using it. Look
   operations up rather than guessing them.
4. Keep logic separate from entrypoint input/output and test it in Slug.
5. Run the application checks. Include the commands and results in handoff.

Use small runnable probes when behavior is unclear. Missing modules and native
libraries are setup failures to investigate; changing application semantics
does not resolve them.
