# The Slug website

The source of [sluglang.org](https://sluglang.org/), built with the
[Slug Site Generator](https://github.com/sluglang/ssg) (SSG) 0.3.0.

```sh
ssg=ssg-0.3.0.clutch   # from the SSG releases
slug "$ssg" check --project website
slug "$ssg" serve --project website --port 8000
slug "$ssg" build --project website   # writes website/dist
```

- `content/` holds the pages written for the site. The documentation itself is
  mounted from `../docs`, so edit it there.
- `templates/home.mustache` and `assets/home.css` are the homepage. `make
  website-check` runs its code samples, those on the Get started page, and the
  first program in the root `README.md`.
- The `slug-docs` theme is fetched from SSG's release, by the address and hash
  in `site.toml`, and kept in `.ssg/` (not committed). Change both to move to
  a newer SSG's theme.
- `docs/planning`, `docs/engineering` and `docs/extras` are not published.
  Links to them, and to source files, go to GitHub.

The `Website` workflow publishes the site when a release is published, and can
be run by hand to publish between releases.
