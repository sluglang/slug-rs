# Fetch can send headers and a body, and read the response's headers

## Status

Accepted (2026-12-20). A function for each method.

## Context

`slug.net.fetch.fetch(url, options)` is a GET that returns `Result<bytes,
FetchError>`. A status of 400 or more is `FetchError.Status {code}`. An
application built on it (Engineering Adventure, items 27 and 29 of its feedback
doc) hit three limits:

- **No request headers.** A `User-Agent`, `Accept`, `If-None-Match` or a token
  cannot be sent.
- **No method or body.** OSV.dev's batch query is `POST /v1/querybatch` with a
  JSON body and is the only keyless way to ask for the advisories of an exact
  version.
- **No response headers.** A polite collector needs `ETag` and `Last-Modified`
  to cache, and `Retry-After` on a 429 or 503. The 429 is today a `Status
  {code}` with nothing else, and a 304 comes back as empty bytes that cannot be
  told from an empty body.

The application cannot work around it: `slug.os.process` could run `curl`, but a
project may import direct dependencies only, and it is a transitive one.

Three facts about `curl`, checked against 8.7.1, shape the design:

- A body can be given on standard input, `--data-binary @-`, which `run`
  already supports (`input`), so a body never reaches the argument list.
- `--dump-header -` writes each response's headers to standard output before
  its body, once for every redirect followed. `--write-out %{size_header}` is
  the total of their sizes, so the last block ends at exactly that offset and
  the body is the rest. It works in curl 7.63, the clutch's floor.
  `%{header_json}` needs 7.83, and Ubuntu 22.04 ships 7.81.
- `curl` forwards custom headers to the target of a redirect on another host.
  It drops only `Authorization` and `Cookie`.

## Decision

- **A function for each method.** `slug.net.fetch` exports `get`, `head`,
  `delete`, `options`, `post`, `put` and `patch`. The address comes first, so
  they pipe:

  ```slug
  val fetch = import("slug.net.fetch")

  url /> fetch.get({headers: {accept: "application/json"}})
  url /> fetch.post(body, {headers: {"content-type": "application/json"}})
  ```

  `get`, `head`, `delete` and `options` are `(url, options = {})`. `post`,
  `put` and `patch` are `(url, body, options = {})`, with `body` of `bytes` or
  `str`. A body cannot be given to a method that takes none, and a method is not
  an option: both are now a type error, not a runtime one. `CONNECT` and
  `TRACE` are not offered: `CONNECT` opens a tunnel, which is not a request
  with a response, and `TRACE` reflects a request's headers, which is a
  known way to leak credentials.
- **Each returns `Result<Response, FetchError>`,** where `Response = {|
  status: num, headers: map<str, list<str>>, body: bytes |}`. Any status is a
  `Response`: a 404, a 429 with `Retry-After`, and a 304 are the caller's to
  read, as is an error body, which APIs put detail in. `FetchError.Status` is
  not produced by them. `FetchError`'s other cases apply as they do now.
- **`fetch` keeps its behaviour.** It stays the simple GET that returns the body,
  or a `Status` error at 400 or more. Existing programs run as they do. It and
  the methods share one implementation, so the `curl` floor does not move, and
  it takes `headers` too, since an option it ignored would be a trap; it asks
  for no response headers, so its `curl` command is as it was.
- **Options** for the methods add to `fetch`'s:
  - `headers: map<str, str>|nil`: a name is a token, a value has no CR, LF or
    NUL, and `Host`, `Content-Length`, `Transfer-Encoding` and `Connection`
    are refused, since `curl` owns the framing. Each is passed as one `--header`
    argument, so no value can add an option, as an address cannot.
  - A body is sent through standard input, `--data-binary @-`, so it never
    reaches the argument list. With no `Content-Type` header, `curl` sends
    `application/x-www-form-urlencoded`; the caller sets the type it means.
- **Response headers** are parsed from the first `size_header` bytes of
  standard output, which `--dump-header -` fills with one block per response
  and `--write-out %{size_header}` sizes: the last block's status line is
  dropped, names are lowercased, and a repeated header is one name with every
  value in order. The body is the bytes after them, and `maxBytes` bounds the
  whole of standard output, headers included.
- **Redirects are not followed when headers or a body are sent.** With a
  `headers` option or a body, `maxRedirects` defaults to 0 and a 3xx is a
  `Response` with its `location`. A caller who passes `maxRedirects` accepts that
  every header goes to every host the chain visits, and that a redirect after
  a `POST` is followed as `curl` follows it, as a `GET`. A call with neither
  follows redirects as `fetch` does.
- **A status is a number,** with no flag beside it. A caller tests it.

## Consequences

- `slug-net-fetch` gains seven functions, `Response` and `headers`, a minor
  version. The README, the clutch index and the support table list them.
- The README says to use them through the module, `fetch.get(...)`: `slug.std`
  exports `get` and `put` for maps, and destructuring both keeps the first and
  warns.
- A 304 is `status: 304` with an empty `body`, and the caller keeps its cached
  copy. `ETag` and `Last-Modified` are in `headers`.
- A header value is visible in the process list to other local users while
  `curl` runs, since it is an argument. A token in `headers` is exposed that
  way. The body is not. The README says so; moving headers to a `--config -`
  file on standard input conflicts with the body, which uses it.
- A response to `HEAD`, a 204 and a 304 have no body, and `body` is empty.
- Streaming, cookies, a file upload and multipart bodies are not supported and
  can be added beside these.

## Migration

None. `fetch` and `FetchError` do not change.

## Not decided

- **Secrets in the argument list.** The alternative is a temporary file for the
  body and headers on standard input as a `curl` config. It needs the file
  system clutch, which a fetch-only project does not import, so it is left
  until a program needs it.
- **A JSON helper,** such as `postJson`, which would set the type and
  stringify. Left until the first users show how they write it.
