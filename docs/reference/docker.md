# Running Slug in a container

`ghcr.io/sluglang/slug` is the published Slug release on Debian, for `amd64`
and `arm64`. It is the quickest way to try Slug: nothing is installed, and
`--rm` leaves nothing behind.

```sh
docker run --rm ghcr.io/sluglang/slug --version
docker run --rm ghcr.io/sluglang/slug run https://example.org/demo.clutch
```

Arguments go to `slug`. Tags are release versions, such as `:0.9.0`, and
`:latest`. Pin a version for anything you keep.

## A program of your own

The working directory is `/work`. Mount a folder to run what is in it:

```sh
docker run --rm -v "$PWD:/work:ro" ghcr.io/sluglang/slug hello.slug
```

The program runs as user 10001. To let it write into a mounted folder, run it
as yourself with `--user "$(id -u):$(id -g)"`, and give fetched clutches a
place with `-e SLUG_ROOT=/tmp/slug`.

## A server

A server must listen on every address inside the container, as
`127.0.0.1` there is not your machine's. Publish its port to your machine
alone:

```sh
docker run --rm -p 127.0.0.1:8080:8080 -v slug-work:/work \
  ghcr.io/sluglang/slug run https://example.org/app.clutch --host=0.0.0.0
```

`--host` is the program's own option. A program that always binds
`127.0.0.1` cannot be reached this way. Leave out `127.0.0.1:` in `-p` only to
let other machines in.

## What is kept

A container is discarded with what it wrote. Named volumes keep it:

- `-v slug-work:/work` keeps what a program saves in its working directory.
- `-v slug-store:/home/slug/.slug` keeps fetched clutches, so they are not
  fetched again.

`docker stop` sends `SIGTERM`, which a program can act on to save.

## What a container protects

A program in the container cannot read your files or change your machine,
beyond the folders you mount and the ports you publish. It **can** use the
network, and it sees the environment variables you pass with `-e`, so mount
and pass only what it needs. A container is not a boundary for code meant to
break out of one. For a program you do not know, also drop what it does not
need:

```sh
docker run --rm --cap-drop=ALL --security-opt=no-new-privileges --memory=512m \
  ghcr.io/sluglang/slug run https://example.org/demo.clutch
```

An address with `https:` is fetched as it is at that moment. Add
`#sha256=<hash>` to run only the file you expect.

## What the image lacks

- `slug.arcade`, which needs a display.
- A compiler, so no new native libraries are built in it.

The image is built by `.github/workflows/image.yml` from
[`docker/Dockerfile`](../../docker/Dockerfile).
