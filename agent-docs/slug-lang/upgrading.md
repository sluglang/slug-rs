# Upgrading a project's Slug version

Upgrading changes the runtime, the project's pinned clutches, and this
directory. They move separately: installing a new Slug changes no file in a
project. Ask the user before installing or switching runners.

1. **Read what changed.** In the
   [changelog](https://github.com/sluglang/slug-rs/blob/master/changelog.md),
   read every section after the version the project uses, up to the new one.
   Releases before 1.0 can break code; look for **Breaking:**.
2. **Start from a passing project.** Run the application's checks with the old
   runner and commit, so a later failure is the upgrade's.
3. **Switch the runner.** The user installs the new release. Check
   `slug --version` with the path the project records, then update that record
   in `AGENTS.md`, and in CI, container images and scripts that name a version.
   A `SLUG_HOME` left in the environment makes a new `slug` use the old
   installation; unset it, or point it at the new one.
4. **Refresh the generated files.** `slug init --sync` replaces `slug-lang/`,
   rewrites `.slug/docs/`, and writes agent configuration that is missing.
   Read this page again afterwards, as it may have changed. It does not change
   `project.toml`, `AGENTS.md`, or any source.
5. **Run the checks** with the new runner and the old pins. Fix what the
   changelog explains. An error for removed syntax names its replacement,
   for one release. A project older than 0.11 that still uses `struct`, `copy`,
   `Error {...}` or `fn<result, params>` should upgrade to 0.11.5 first, the
   last release that rewrites them, then continue.
6. **Update the clutch pins.** `project.toml` keeps the versions it was given.
   Compare each pin's `sha256` with the entry of the same name in
   `catalogue.toml`, in the new installation's directory. For each that differs,
   remove it and add it again, giving the label if it is not the clutch's name:

   ```sh
   slug remove slug-io-fs
   slug add slug-io-fs
   ```

   `slug add` alone refuses a clutch the project already has. A clutch that did
   not change in a release keeps its earlier version and hash.

   A pin from outside the catalogue is updated the same way, with the address
   of a release from its own project. A clutch directory under `clutch/`, or a
   project's own native code, is built again with `slug stage`, with the user's
   confirmation.
7. **Run the checks again**, and `slug deps tree` to see what the project now
   uses. Raise `requires-slug` in `project.toml` if the code now needs the new
   release.

Report the old and new versions, the pins that moved, and what you changed to
make the checks pass.
