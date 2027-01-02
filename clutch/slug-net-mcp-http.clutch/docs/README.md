# slug-net-mcp-http

Serves a [`slug.net.mcp`](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-net-mcp.clutch/docs/README.md) server over HTTP: one
`POST`, one JSON answer. It keeps no sessions and opens no streams.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-net-mcp-http.clutch/modules/http.slug).

```slug check
val mcp = import("slug.net.mcp")
val mcpHttp = import("slug.net.mcp.http")
val http = import("slug.net.http")
val tcp = import("slug.net.tcp")

val server = mcp.server({name: "clock", version: "1.0.0", tools: [
    mcp.tool({
        name: "greet",
        description: "Says hello.",
        input: {type: "object", properties: {name: {type: "string"}}, required: ["name"]},
        run: fn(arguments) { mcp.text("hello, ${arguments.name}") },
    }),
]})

val token = "read this from your configuration"

val handler = mcpHttp.handler(server, {
    authorize: fn(request) { request.headers["authorization"] == "Bearer ${token}" },
})

http.serve(tcp.listen("127.0.0.1", 8080), http.router([["POST", "/mcp", handler]]))
```

`handler` is a `slug.net.http` handler, so it is routed to beside an
application's other pages. Binding the address and terminating TLS are the
application's.

## Who is let in

`authorize` is required: it is given each request and answers whether it may be
served, before the body is read. A request it turns away gets 401 with
`WWW-Authenticate: Bearer`. A server open to anyone says so:
`authorize: fn(request) { true }`.

A token compared with `==` can be guessed a character at a time by someone who
can time the answers. Compare digests, with `slug.crypto.hash`, where that
matters. This is not MCP's OAuth authorization.

A request with an `Origin` header, which a browser page sends, gets 403 unless
the origin is listed in `origins`. This keeps a page elsewhere from reaching a
server on your machine. No CORS headers are sent and `OPTIONS` is not
answered, so a listed origin only helps a page served from the same origin.

## Options

| Option | Meaning | Default |
|---|---|---|
| `authorize` | whether a request may be served | required |
| `origins` | the `Origin` headers accepted | none |
| `maxBody` | the longest body read, in bytes; longer gets 413 | 65536 |

A body longer than `mcp.maxMessage` is refused whatever `maxBody` says.

## What is answered

| Request | Status |
|---|---|
| A request that is answered, errors from the tool included | 200 |
| A notification | 202, with no body |
| Not JSON, not a request, headers that do not match, a version not served | 400 |
| A 2026-07-28 request for a method there is not | 404 |
| A method other than `POST` | 405 |

A 2026-07-28 request names its version, method and tool in the
`MCP-Protocol-Version`, `Mcp-Method` and `Mcp-Name` headers, which must match
its body. An older request may send no version header.

The tools are those of `slug.net.mcp`, whose
[README](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-net-mcp.clutch/docs/README.md) says how they are written. Unlike over
standard input, calls are served at the same time, so a tool that changes
something must allow for that. The `x-mcp-header` schema keyword is not
supported.
