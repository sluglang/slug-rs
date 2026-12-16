# slug-net-fetch

Fetches an address over HTTP or HTTPS, with `curl`.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-net-fetch.clutch/modules/fetch.slug).

```text
fetch = fn(url:str, options:Options = {}):Result<bytes, FetchError>

enum FetchError { NoCurl, Protocol, Status, TimedOut, Failed, TooLarge }
```

```slug
val fetch = import("slug.net.fetch")
val {Result} = import("slug.std")

match fetch.fetch("https://example.org/theme.ssg-theme", {maxBytes: 4194304}) {
    {value}: Result.Ok => println(len(value))
    {error}: Result.Error => println("could not fetch: ${error}")
}
```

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
| `maxRedirects` | 10 | |
| `connectTimeoutMs` | 30,000 | |
| `timeoutMs` | none | For the whole transfer. |
| `curl` | `"curl"` | The program to run. |

A transfer under 1 KiB a second for 30 seconds is given up, with or without
`timeoutMs`; a limit on the whole transfer would fail a large file on a slow
link.

## What it does and does not do

- `curl` runs without a shell and with `--disable` first, so a user's
  `.curlrc` cannot change the request. The address follows `--url`, so it can
  never add an option.
- Proxy variables and the system's certificates apply, as `curl` reads them.
- The status comes from `--write-out '%{stderr}%{http_code}'`, since `--fail`
  alone does not report it.
- It does not check what it fetched. A caller who knows what to expect checks
  it, as with `slug.crypto.hash`, and a caller who does not need that does not
  download `slug-crypto`.
- Cancelling the task kills `curl`, as for any [run](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-os-process.clutch/docs/README.md).
