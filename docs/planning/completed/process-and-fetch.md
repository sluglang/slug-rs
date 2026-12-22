# Running programs, and fetching over HTTP

Status: done. Agreed 2026-12-14; both clutches shipped in Slug 0.10.0 on
2026-12-15 for macOS, Linux and Windows, see the
[decision](../../decisions/2026-12-15-process-and-fetch-clutches.md). SSG 0.3.0
takes a theme by address, and the Slug website and Crawl fetch `slug-docs`
from its release.

## Why

A Slug program cannot run another program, and cannot fetch an `https:`
address: `slug.net.http` is a server, and there is no TLS. The runtime itself
fetches clutches by running `curl`. The first program that needs the same is
[SSG](https://github.com/sluglang/ssg), which should take a theme from a
published address:

```toml
[theme]
url = "https://github.com/sluglang/ssg/releases/download/v0.3.0/slug-docs-0.3.0.ssg-theme"
sha256 = "…"
```

## Two clutches

| Clutch | Module | Contents |
|---|---|---|
| `slug-os-process` | `slug.os.process` | Native. Runs a program. |
| `slug-net-fetch` | `slug.net.fetch` | No native code of its own. Fetches with `curl`, through `slug.os.process`. |

Fetch is not part of `slug-net-http`: a server would then download the process
clutch for a client it does not use.

Pinning `slug-net-fetch` does not let a project import `slug.os.process`,
because a project imports only the clutches it pins. It does trust fetch's
code with running programs, as it trusts any native clutch.

No change to the VM, the language or the native ABI is expected.

## `slug.os.process`

The first version runs a program to its end and collects what it wrote.

```slug
// `signal` is set when a signal ended the program.
export type Output = {status: num, signal: str|nil, stdout: bytes, stderr: bytes}

export enum RunError {
    NotFound { program: str }
    Failed { message: str }                      // it could not be started
    TimedOut { stdout: bytes, stderr: bytes }
    TooLarge { limit: num }
}

// argv[0] is the program, found on PATH unless it holds a separator.
export val run = fn(argv:list<str>, options):Result<Output, RunError>
```

| Option | Default | Meaning |
|---|---|---|
| `input` | empty | Bytes written to standard input, which is then closed. |
| `directory` | the caller's | Working directory. |
| `env` | `{}` | Variables to add or replace. |
| `inheritEnv` | `true` | With `false`, `env` is the whole environment. |
| `timeoutMs` | 60,000 | The program is killed after this; `0` sets no limit. |
| `maxBytes` | 16 MiB | Limit for each of stdout and stderr; over it, the program is killed. |

- **A nonzero exit status is a result, not an error.** `RunError` is for a run
  that did not finish.
- **No shell.** Arguments are passed as they are, so a file name or address
  cannot add a command. A caller who wants a shell runs `["sh", "-c", …]`.
- **Only the waiting task parks.** Each run is served by a native thread that
  replies through a channel, as `slug.io.fs` does. Input, stdout and stderr
  are handled together, so a full pipe cannot deadlock.
- **Arguments cross the ABI as bytes.** A binding takes no list, so the Slug
  wrapper joins the arguments, and the environment, with NUL bytes. An
  argument holding NUL is refused, as the system would refuse it.

- **Process group.** A child runs in its own group (on Windows, a job object),
  so that a timeout kills what it started too. The terminal's Ctrl-C then does
  not reach it, so the clutch kills running children when the program ends. A
  program killed outright leaves them running.
- **A cancelled task kills its child.** `run` defers the kill, which a
  cancelled task or `fork` still runs. A task that is ending cannot wait, so
  the kill only asks: it returns at once, and the native thread reaps the
  child. A fork calls it too, so it is declared safe for forks.
- **Windows** takes one command line, so arguments are quoted for the usual
  rules. `.bat` and `.cmd` files parse it by other rules, which allows
  injection, and are refused at first.

Not in the first version: streaming, long-running processes, a handle to kill
a process, and pipelines. They can be added beside `run`.

## `slug.net.fetch`

```slug
export enum FetchError {
    NoCurl                                  // `curl` was not found
    Protocol { url: str }                   // not an allowed protocol
    Status { code: num }                    // the server answered 400 or more
    TimedOut                                // connecting, stalled, or `timeoutMs`
    Failed { exit: num, message: str }      // any other `curl` failure
    TooLarge { limit: num }
}

export val fetch = fn(url:str, options):Result<bytes, FetchError>
```

| Option | Default | Meaning |
|---|---|---|
| `protocols` | `["https"]` | Allowed for the address and its redirects; `"http"` may be added. |
| `maxBytes` | 16 MiB | Larger responses are refused. |
| `maxRedirects` | 10 | |
| `connectTimeoutMs` | 30,000 | |
| `timeoutMs` | none | For the whole transfer. |
| `curl` | `"curl"` | The program to run. |

- `curl` gets `--disable` first, so that a user's `.curlrc` cannot change the
  request; `--proto` and `--proto-redir` from `protocols`; and the address
  after `--url`. `file:` and other protocols are never allowed.
- A transfer under 1 KiB a second for 30 seconds is given up, as in the
  runtime's own downloads. There is no limit on the whole transfer by default,
  which would fail a large file on a slow link.
- Fetch passes its `timeoutMs` and `maxBytes` to `run`, so that `run`'s
  defaults of 60 seconds and 16 MiB do not apply. `curl`'s exit status 28 is
  `TimedOut`.
- The status code comes from `--write-out '%{stderr}%{http_code}'`, since
  `--fail` alone does not report it. Without `%{stderr}`, `--write-out` writes
  to standard output, among the fetched bytes. This needs `curl` 7.63 or
  later.
- Proxy variables and the system's certificates apply, as `curl` reads them.
- `curl` must be installed. macOS, Windows 10 and later, and the container
  image have it; a minimal Linux may not.

Fetch does not check what it fetched. A caller who knows what to expect checks
it, as with `slug.crypto.hash`, and a caller who does not need that does not
download `slug-crypto`.

The runtime keeps its own `curl` wrapper for clutches. It does not depend on
either clutch.

## Then SSG

`[theme]` takes `url` and `sha256` in place of `path`. SSG fetches the
`.ssg-theme` file once, checks its hash with `slug.crypto.hash`, keeps it under
that hash, and unpacks it as `theme
unpack` does; a stored theme needs no network. The hash is required: a theme
supplies the scripts a site's visitors run. Each SSG release attaches
`slug-docs`, and the three sites drop their copies.

This needs a Slug release that publishes both clutches.

## Steps

Each step ends with its tests and `make check` passing. Windows is part of the
first release.

- [x] `slug-os-process` on macOS and Linux: `run`, timeout, limits, tests.
- [x] `slug-os-process` on Windows, tested in CI.
- [x] `slug-net-fetch`, tested against a local server and a stand-in `curl`.
- [x] Publish both: `CLUTCHES` in `scripts/publish-clutches.py`, with
  `slug-os-process` depending on `slug-core`, for `Result`, and
  `slug-net-fetch` on `slug-core` and `slug-os-process`; the
  clutch suites, the docs, the clutch index, and a decision record.
- [x] A Slug release: 0.10.0.
- [x] SSG `[theme] url` (SSG 0.3.0), and the sites.
