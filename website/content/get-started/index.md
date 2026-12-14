+++
title = "Get started"
description = "Install Slug, create a project, and run it."
order = 1
+++

# Get started

Slug ships as a single archive for macOS (Apple silicon), Linux (x86_64 and
arm64), and Windows (x86_64).

## Install

Download the archive for your platform from
[Releases](https://github.com/sluglang/slug-rs/releases) and unpack it. The
unpacked directory is the Slug home: it holds the programs, the standard
library, and the catalogue of clutches. Add its `bin/` directory to your `PATH`.

On Apple silicon, for release 0.9.0:

The binaries are not yet signed, so macOS quarantines a download made in a
browser. The `xattr` line below clears that.

```sh
tar -xzf slug-0.9.0-macos-aarch64.tar.gz
xattr -dr com.apple.quarantine slug-0.9.0-macos-aarch64
export PATH="$PWD/slug-0.9.0-macos-aarch64/bin:$PATH"
```

## Create a project

```sh
slug init greeter
cd greeter
slug .
slug tests/all.slug
```

`init` writes a program, a test, and the language documentation for coding
agents. The first run may download the clutches the project pins.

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
- [Developer commands](../docs/reference/cli.md) covers running, testing,
  dependencies, and packing.
- [Clutches](../docs/reference/clutches.md) explains libraries and packaged
  apps.
- [Language support](../docs/generated/language-support.md) lists what is
  implemented today.
