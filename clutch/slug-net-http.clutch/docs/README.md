# slug-net-http

An HTTP/1.1 server with a router, on TCP. It is not an HTTP client.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-net-http.clutch/modules/http.slug).

```text
type Request = {
    method: str, path: str, query: map<str, str>,
    headers: map<str, str>, params: map<str, str>, body: bytes|nil,
    bodySource: Body|nil
}
type Answer = {status: num, headers: map<str, str>|nil, body: str|bytes|source<str|bytes>|nil}
type Response = str|Answer
type Handler = fn(Request):Response
type Route = [str, str, Handler]
type Options = {
    idleTimeout: num|nil, headerTimeout: num|nil,
    maxHeaderBytes: num|nil, maxBodyBytes: num|nil,
    maxConnections: num|nil
}
serve = fn(listener:tcp.Listener, handler:Handler, options:Options = {}):nil
body = fn(request:Request, maxBytes:num|nil = nil):bytes
read = fn(request:Request, maxBytes:num):bytes|nil
multipart = fn(request:Request, maxBytes:num):Parts
form = fn(request:Request):map<str, str>
mediaType = fn(name:str):str
router = fn(routes:list<Route>):Handler
```

## Serving

`serve(listener, handler, options)` serves HTTP on a [`slug.net.tcp`](https://sluglang.org/clutches/slug-net-tcp/)
listener, each connection in its own task, calling `handler` with each
request for its response. `router(routes)` builds a handler that
dispatches by method and path.

A project imports only what it declares, so one that listens pins
`slug-net-tcp` itself, beside this clutch:

```sh
slug add slug-net-http slug-net-tcp
```

```slug check
val tcp = import("slug.net.tcp")
val http = import("slug.net.http")

val listener = tcp.listen("127.0.0.1", 8080)
http.serve(listener, http.router([
    ["GET", "/hello/:name", fn(request) { "hello " + request.params.name }],
]))
```

### Stopping

`serve` returns when its listener is closed. To stop on Ctrl-C or SIGTERM, as
`docker stop` sends, close it from a task that waits for
[`slug.os.signal`](https://sluglang.org/clutches/slug-core/):

```slug check
val signal = import("slug.os.signal")
val tcp = import("slug.net.tcp")
val http = import("slug.net.http")

val main = fn() {
    val listener = tcp.listen("127.0.0.1", 8080)
    val stop = signal.notify(["int", "term"])
    spawn { select { recv stop }; tcp.close(listener) }
    nursery {
        http.serve(listener, fn(request) { "hello" })
    }
    println("stopped")
}
```

Once the listener is closed no connection is accepted, and requests already
being served finish. The `nursery` waits for them: without it, `serve` returns
at once, and what follows it, `defer`s included, runs while handlers may still
be using what it closes. A connection ends when its client closes it or it has
been idle for `idleTimeout`, so a client that keeps sending requests, or a
streamed response that does not end, keeps the nursery waiting. A second signal
ends the program at once.

### Periodic work

A job that runs beside the server is a task that waits for whichever comes
first, the interval or the word to stop. Here it goes inside the same
`nursery`, and the task that waits for the signal also closes `haltSink`:

```slug ignore
val [haltSink, halt] = chan<bool>()
nursery {
    val every = fn():nil {
        val again = select {
            recv halt /> fn(_) { false }
            after 60000 /> fn(_) {
                collect()
                true
            }
        }
        if (again) { recur() }
    }
    spawn { every() }
    spawn { select { recv stop }; close(haltSink); tcp.close(listener) }
    http.serve(listener, handler)
}
```

Tasks take turns, so a long `collect` delays requests until it finishes or
waits for something.

A request is a map of `method`, `path` (percent-decoded), `query` (a map
of decoded parameters), `headers` (a map from lowercased name to value,
repeated headers joined with ", "), and `params` (what `router` matched).
Its body is read only when the handler asks, each read with a limit that
suits the route: `body(request)` gives all of it, `read(request,
maxBytes)` gives it a piece at a time as it arrives, `form(request)`
decodes a form's fields, and `multipart(request, maxBytes)` reads a
`multipart/form-data` upload part by part. A handler that refuses a
request without reading its body saves the client from sending it. A
request built by hand, as a test builds one, can give its body as a
`body` field of bytes. The server sets `bodySource`, which reads a served
request's body; leave it out of a request built by hand. `mediaType(name)` gives a file name's media type
from its extension. A
response is a string, sent as a `200` text body, or a map of `status`, and
optionally `headers` and `body` (a string or bytes). The server adds
`Content-Length`, a default `Content-Type`, and `Connection: close` when it
closes the connection.

A body can also be the source of a channel of strings or bytes, `source<str|bytes>`, for a response that
arrives over time, such as server-sent events: the server writes each
value as it is received, and ends the response and closes the connection
when the channel is closed. When the client goes away, the server closes
the channel, so the next send into its sink fails. A handler that throws, or returns something that is
not a response, such as one with a header name that is not a token or a
header value with a line break, is answered with `500`, except that an `http.reject` error,
such as `form`'s for a body that does not decode, is answered with its
status.

The server reads requests as RFC 9112 describes: it decodes chunked
bodies, answers `Expect: 100-continue` when the handler first reads the
body, keeps HTTP/1.1 connections open and answers pipelined requests in
order, and rejects malformed requests with `400`, `408`, `413`, `414`,
`431`, `501`, or `505`, then closes the connection. A connection also
closes after a response whose request body the handler did not read to
its end.

## Defaults, routing, and bodies

`serve` runs until its TCP listener closes. It calls the handler for each
request. Defaults: idle/header timeouts 5000 ms, header limit 8192 bytes,
body limit 1048576 bytes, and unlimited connections. Options can be omitted.
Paths and query parameters are decoded; header names are lowercased.

A handler's parameter is a `Request`, a record type: annotate it
`http.Request`, not `map`, which a record type is not assignable to. A
request built by hand, as a test builds one, can give its body as `body`.

`router` takes `[method, pattern, handler]` entries. Patterns support `:name`
segments and a trailing `*rest`. The first matching route wins; GET also
handles HEAD. A matching path with the wrong method gives 405; no path gives
404. Parameters appear in `request.params`.

Read bodies deliberately with a limit. `body` caches the whole bytes value but
cannot follow streaming `read` or `multipart`. `read` returns chunks then
`nil`; its limit bounds the total body, not each returned chunk. `form` decodes
URL-encoded fields. `multipart` returns a reader whose `next()` returns a
part or `nil`. Parts provide `name`, nullable `filename`, `contentType`,
`headers`, `read()` for byte chunks, and `text(maxBytes)` for text. Moving to
the next part skips remaining bytes in the previous part. Malformed, wrong-type,
or oversized bodies can throw `http.reject` with a 400, 415, or 413 status.
