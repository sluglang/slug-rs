# slug-net-fetch

Fetches an address over HTTP or HTTPS, with `curl`.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-net-fetch.clutch/modules/fetch.slug).

```text
fetch = fn(url:str, options:Options = {}):Result<bytes, FetchError>

get, head, delete, options = fn(url:str, options:Options = {}):Result<Response, FetchError>
post, put, patch = fn(url:str, body:bytes|str, options:Options = {}):Result<Response, FetchError>

type Response = {| status: num, headers: map<str, list<str>>, body: bytes |}
enum FetchError { NoCurl, Protocol, Status, TimedOut, Failed, TooLarge }
```

```slug check
val fetch = import("slug.net.fetch")
val {Result} = import("slug.std")

match fetch.fetch("https://example.org/theme.ssg-theme", {maxBytes: 4194304}) {
    {value}: Result.Ok => println(len(value))
    {error}: Result.Error => println("could not fetch: ${error}")
}
```

`fetch` is the simple form: the body, or an error for a status of 400 or more.
The methods, `get` to `patch`, give the whole `Response`, whatever its status,
so a caller can read an error's body, `ETag` and `Last-Modified` for caching,
and `Retry-After`. They pipe, with the address first:

```slug check
val fetch = import("slug.net.fetch")
val {Result} = import("slug.std")

val answer = "https://api.example.org/items"
  /> fetch.post("{\"name\": \"a\"}", {headers: {"content-type": "application/json"}})

match answer {
    {value}: Result.Ok => println(value.status, value.headers["location"])
    {error}: Result.Error => println("could not fetch: ${error}")
}
```

Use them through the module, `fetch.get(...)`: `slug.std` exports `get` and
`put` for maps, and destructuring both keeps the first and warns.

It has no native code. It runs `curl` through
[`slug.os.process`](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-os-process.clutch/docs/README.md), so a project
that pins this clutch must pin that one too, and `curl` must be installed.
macOS, Windows 10 and later, and the container image have it; a minimal Linux
may not (`FetchError.NoCurl`). `curl` 7.63 or later is needed.

| Error | Meaning |
|---|---|
| `NoCurl` | `curl` was not found. |
| `Protocol { url }` | The address, or a redirect, is not an allowed protocol. |
| `Status { code }` | The server answered 400 or more. |
| `TimedOut` | Connecting, a stalled transfer, or `timeoutMs`. |
| `Failed { exit, message }` | Any other `curl` failure, with its exit status and what it said. |
| `TooLarge { limit }` | The body is larger than `maxBytes`. |

## Options

| Option | Default | Meaning |
|---|---|---|
| `protocols` | `["https"]` | Allowed for the address and its redirects; `"http"` may be added. Nothing else is ever allowed, `file:` included. |
| `maxBytes` | 16 MiB | Larger responses are refused. |
| `maxRedirects` | 10, or 0 where headers or a body are sent | |
| `connectTimeoutMs` | 30,000 | |
| `timeoutMs` | none | For the whole transfer. |
| `curl` | `"curl"` | The program to run. |
| `headers` | none | Request headers, `{name: value}`. A name is a token, a value has no line break or NUL, and `Host`, `Content-Length`, `Transfer-Encoding` and `Connection` are `curl`'s own. Anything else throws a `fetch.argument` error. |

A `body` is sent through standard input, so it is never in the process list; a
header value is, while `curl` runs, so a token in `headers` is visible to other
users of the machine. With no `Content-Type` header, `curl` sends
`application/x-www-form-urlencoded`.

A request that sends a header or a body follows no redirect unless it is given
`maxRedirects`, since `curl` sends each header to every host the chain visits,
and follows a redirect after a `POST` as a `GET`. Its 3xx is a `Response` with
a `location`. `maxRedirects: 0` is a request that follows none.

A transfer under 1 KiB a second for 30 seconds is given up, with or without
`timeoutMs`; a limit on the whole transfer would fail a large file on a slow
link.

## What it does and does not do

- `curl` runs without a shell and with `--disable` first, so a user's
  `.curlrc` cannot change the request. The address follows `--url`, so it can
  never add an option.
- Proxy variables and the system's certificates apply, as `curl` reads them.
- The status comes from `--write-out`, since `--fail` alone does not report it.
  The methods also take the size of the headers from it, read the headers
  `curl` dumps before the body, and give the last response's, with lowercased
  names and each value of a repeated header in order. A `HEAD` and a 304 have
  an empty `body`.
- It does not check what it fetched. A caller who knows what to expect checks
  it, as with `slug.crypto.hash`, and a caller who does not need that does not
  download `slug-crypto`.
- Cancelling the task kills `curl`, as for any [run](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-os-process.clutch/docs/README.md).
