# An MCP server library

Status: Accepted

## Context

Two Slug projects serve the Model Context Protocol, each with its own protocol
code:

- SSG, behind `slug docs`, over stdio (`ssg.mcp`, about 100 lines). It speaks
  the `initialize` protocol, up to 2025-06-18.
- Engineering Adventure, over HTTP (`adventure.mcp.server`, about 250 lines,
  part of it its own tools). It speaks the `initialize` protocol up to
  2025-11-25 and the per-request protocol of 2026-07-28.

Both parse JSON-RPC, choose error codes, negotiate a version, list tools and
call them. Engineering Adventure also keeps a tool list, a table of each
tool's argument names, and a chain that dispatches on the name, in step by
hand.

The protocol changed shape in 2026-07-28: there is no `initialize` and no
`ping`, every request carries its version in `_meta`, and a server must
implement `server/discover`. A change like this is better made once.

## Decision

Two clutches in this repository, written in Slug, with no native code.
Both are built.

| Clutch | Module | Depends on | Holds |
|---|---|---|---|
| `slug-net-mcp` | `slug.net.mcp` | `slug-core` | the protocol, tools, and stdio |
| `slug-net-mcp-http` | `slug.net.mcp.http` | `slug-core`, `slug-net-mcp`, `slug-net-http`, `slug-net-tcp` | the HTTP transport |

They are separate because a project pins every clutch it loads, and a stdio
server has no use for the HTTP ones.

### A tool is declared once

Its name, description, input schema and function are one value:

```text
mcp.tool({
    name: "get_project",
    description: "One project, by its id.",
    input: {
        type: "object",
        properties: {project: {type: "string"}},
        required: ["project"],
    },
    readOnly: true,
    run: fn(arguments) { mcp.structured(answers.project(view, arguments.project)) },
})
```

A server is its name, version, instructions and list of tools. Building one
refuses a repeated tool name, a name the specification does not allow, and a
schema the library cannot check.

### Arguments are checked before the function runs

The library checks a stated part of JSON Schema: `type`, `properties`,
`required`, `additionalProperties`, `items`, `enum`, `minimum` and `maximum`,
with `description` and `default` passed through. A schema with any other
keyword is refused when the server is built, so that no constraint is
advertised and then ignored. `additionalProperties` is `false` unless the
schema says otherwise.

A default is not filled in: the function reads an absent argument as absent.

### Failures

| What went wrong | What the client gets |
|---|---|
| Not JSON, not a request, unknown method or tool | a JSON-RPC error |
| Arguments that fail the schema | a result with `isError`, naming the argument |
| A function that calls `mcp.refuse(message)` | a result with `isError` and the message |
| A function that throws anything else | a JSON-RPC internal error with no detail |

The last keeps an application's messages, which may hold secrets, from the
client. The server writes the error to standard error, with
`slug.io.stderr`, or passes it to an `onError` function the server was built
with, so the application can record it its own way. The library needs the
`slug-core` release that adds `slug.io.stderr`.

### The core does no input or output

One message goes in, and a reply, or nothing for a notification, comes out,
with the HTTP status it would take. Both transports are built on it, and a
project tests its tools through it without a process or a socket.

### Protocol versions

The core serves 2026-07-28 and the `initialize` versions 2025-11-25,
2025-06-18 and, for SSG's present clients, 2024-11-05. 2025-03-26 is left
out, as that version requires a server to take batched messages. It tells
them apart by the request, as the specification allows a server to: a request
with the version in `_meta` is answered by the newer rules, with
`resultType`, and `ttlMs` and `cacheScope` on the tool list. `initialize` and
`ping` are the older rules only.

### Transports

**stdio** reads one message a line and writes one reply a line. A function run
by a stdio server must not print to standard output, which is the protocol's;
`slug.io.stderr` is where it logs.

**HTTP** answers `POST` only, with one JSON body: no sessions and no streams.
It:

- refuses a request with an `Origin` header unless the origin is listed;
- refuses a body over a limit, 64 KiB unless set;
- requires an `authorize` function of the request, so that an open server is
  written out rather than left by omission;
- checks the `MCP-Protocol-Version`, `Mcp-Method` and `Mcp-Name` headers, and
  answers a mismatch with error -32020 and status 400.

It is a handler for `slug.net.http`, so an application routes to it beside its
other pages. Binding the address and terminating TLS stay the application's.

### Not in this version

Resources, prompts, completion, logging, subscriptions, multi-round-trip
requests, streamed replies, sessions, MCP's OAuth authorization, and a client.
Each waits for a project that needs it.

## Consequences

- A protocol change is made in one place, and each project takes it with a
  new pin.
- SSG gains the 2026-07-28 protocol and argument checking. It also gains a
  dependency, which `slug docs` then loads, so the clutch is released before
  the SSG that uses it.
- A tool's arguments are typed no further than its schema: the function reads
  them from a map, and casts what it uses.
- The library is proven only when SSG and Engineering Adventure can each
  delete their protocol code without hooks made for them.

## Settled while building

- Over HTTP a request of an older version may omit `MCP-Protocol-Version`, as
  clients before 2025-06-18 send none. The old HTTP and SSE transport of
  2024-11-05 is not served.
- Scratch ports of SSG and Engineering Adventure onto the clutches pass their
  MCP tests with no hooks. One assertion each was dropped, SSG's of
  `listChanged: false` and Engineering Adventure's that discovery lists only
  2026-07-28, as was SSG's unit test of a site that does not build, which its
  end-to-end script covers.

- Tool names may hold a dot, as the specification allows.

- `tool` takes no type for the arguments. Each is declared by its schema and
  read from a map.
- Over HTTP an unknown method is 404 for 2026-07-28, as it requires, and 200
  for the older versions.
- A server is made of fixed tools. One whose data changes, as SSG's and
  Engineering Adventure's do, reads it when a tool is called, which needs no
  hook.
- The list of versions an unsupported request is answered with, and
  `server/discover`, name every version served, as the specification's
  example does.

## Migration

None: both clutches are new. Each project moves when it chooses.

## Sources

The [specification](https://modelcontextprotocol.io/specification/2026-07-28/changelog)
of 2026-07-28, its
[versioning](https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning),
[HTTP](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http),
[stdio](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio)
and [tools](https://modelcontextprotocol.io/specification/2026-07-28/server/tools)
pages, and those of 2025-11-25.
