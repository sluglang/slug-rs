+++
title = "Clutches"
description = "Slug's standard libraries."
+++

# Clutches

A clutch's documentation is packed with it, so these pages describe the
versions in this release. A project pins one with `slug add <name>`.

To make your own, read [writing and publishing clutches](guide.md).

- [slug-core](slug-core/README.md): Collections, strings, bytes, numbers, JSON and TOML, test assertions, clocks, seeded random numbers, standard input, and stop signals.
- [slug-crypto](slug-crypto/README.md): SHA-256 content hashes and BIP-340 signature verification.
- [slug-db-sqlite](slug-db-sqlite/README.md): SQLite databases, prepared statements, and transactions. It needs the system's SQLite.
- [slug-io-fs](slug-io-fs/README.md): Files and directories, and watching a directory for changes.
- [slug-net-http](slug-net-http/README.md): An HTTP/1.1 server with a router, on TCP. It is not an HTTP client.
- [slug-net-mcp](slug-net-mcp/README.md): A Model Context Protocol server, offering tools to an AI agent.
- [slug-net-mcp-http](slug-net-mcp-http/README.md): The HTTP transport of that server.
- [slug-net-tcp](slug-net-tcp/README.md): TCP servers and clients over IPv4 and IPv6. Waiting parks only the calling task.
- [slug-random-secure](slug-random-secure/README.md): Unpredictable random numbers and tokens from the operating system.
- [slug-text-markdown](slug-text-markdown/README.md): Markdown to safe HTML, and a typed document tree.
- [slug-text-mustache](slug-text-mustache/README.md): Mustache templates.

Some libraries are released from their own repositories:

- [slug-arcade](https://github.com/sluglang/slug-arcade): A 2D game library: graphics, sound, keyboard and mouse input, and a 60 Hz frame clock, on macOS, Linux and Windows.
