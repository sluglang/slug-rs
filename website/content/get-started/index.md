+++
title = "Get started"
description = "Install Slug, create a project, and run it."
order = 1
+++

# Get started

Slug ships as a single archive for macOS (Apple silicon), Linux (x86_64 and
arm64), and Windows (x86_64).

## Try it in a container

With Docker, nothing needs installing. This runs
[Crawl](https://github.com/sluglang/crawl), a roguelike written in Slug:

```sh
docker run --rm -p 127.0.0.1:8080:8080 -v crawl-world:/work \
  ghcr.io/sluglang/slug \
  run https://github.com/sluglang/crawl/releases/latest/download/crawl.clutch \
  --host=0.0.0.0
```

Then open <http://127.0.0.1:8080/>. Ctrl-C saves the world and stops. The
[container guide](../docs/reference/docker.md) covers running programs of
your own.

## Install

Download the archive for your platform from
[Releases](https://github.com/sluglang/slug-rs/releases) and unpack it. The
unpacked directory is the Slug home: it holds the programs, the standard
library, and the catalogue of clutches. Add its `bin/` directory to your `PATH`.

On Apple silicon, for release 0.15.0:

The binaries are not yet signed, so macOS quarantines a download made in a
browser. The `xattr` line below clears that.

```sh
tar -xzf slug-0.15.0-macos-aarch64.tar.gz
xattr -dr com.apple.quarantine slug-0.15.0-macos-aarch64
export PATH="$PWD/slug-0.15.0-macos-aarch64/bin:$PATH"
```

## Tab completion

To have Tab complete `slug`'s commands, program names, and dependencies, add
the line for your shell to its startup file, then open a new terminal:

```sh
eval "$(slug completions zsh)"       # in ~/.zshrc
eval "$(slug completions bash)"      # in ~/.bashrc
slug completions fish | source       # in ~/.config/fish/config.fish
```

Put it after the line that adds `slug` to your `PATH`. See
[shell completion](../docs/reference/cli.md#shell-completion) for what it
completes.

## Create a project

```sh
slug init greeter
cd greeter
slug .
slug test
```

`init` writes a program, a test, and the language documentation for coding
agents. The first run may download the clutches the project pins.

`slug docs` serves the project's `website/` with Slug's documentation and each
dependency's. A coding agent can search the same pages: `init` writes a
`.mcp.json` for it, and a `.codex/config.toml` for Codex. See
[documentation](../docs/reference/cli.md#documentation).

## Write a program

Save this as `hello.slug` and run `slug hello.slug`:

```slug
val greeting = fn(name:str) { "Hello, " + name + "!" }

val main = fn() {
    println(greeting("Slug"))
}
```

## Where next

- [The language specification](../docs/language/language-specification.md)
  defines what Slug programs mean.
- [Testing a program](../docs/language/testing.md) covers `@test`, `@testWith`
  and checking the examples in your documentation.
- [Developer commands](../docs/reference/cli.md) covers running, testing,
  dependencies, and packing.
- [Clutches](../docs/reference/clutches.md) explains libraries and packaged
  apps.
- [Language support](../docs/generated/language-support.md) lists what is
  implemented today.
