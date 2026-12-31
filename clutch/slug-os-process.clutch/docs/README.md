# slug-os-process

Runs a program to its end and collects what it wrote.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-os-process.clutch/modules/process.slug).

```text
run = fn(argv:list<str>, options:Options = {}):Result<Output, RunError>

type Output = {status: num, signal: str|nil, stdout: bytes, stderr: bytes}
enum RunError { NotFound, Failed, TimedOut, TooLarge }
```

```slug check
val process = import("slug.os.process")
val {Result} = import("slug.std")
val {fromBytes} = import("slug.string")

match process.run(["git", "rev-parse", "HEAD"], {directory: "/work/project"}) {
    {value}: Result.Ok => value.stdout /> fromBytes() /> println()
    {error}: Result.Error => println("did not finish: ${error}")
}
```

`argv[0]` is the program, found on `PATH` unless it holds a separator. No
shell is involved: each element is one argument, passed as it is, so a file
name or address can never add a command. To use a shell, run
`["sh", "-c", "…"]`.

A nonzero exit status is a result, not an error. `Result.Error` is for a run
that did not finish:

| Error | Meaning |
|---|---|
| `NotFound { program }` | There is no such program. |
| `Failed { message }` | It could not be started, as for a missing working directory. |
| `TimedOut { stdout, stderr }` | It was killed at `timeoutMs`, with what it had written. |
| `TooLarge { limit }` | It wrote more than `maxBytes` and was killed. |

When a signal ends a program, `status` is 128 plus the signal number, as in
a shell, and `signal` names it, such as `"KILL"`.

## Options

| Option | Default | Meaning |
|---|---|---|
| `input` | empty | Bytes or text written to standard input, which is then closed. |
| `directory` | the caller's | Working directory. |
| `env` | `{}` | A map of variables to add or replace. |
| `inheritEnv` | `true` | With `false`, `env` is the whole environment. |
| `timeoutMs` | 60,000 | The program is killed after this; `0` sets no limit. |
| `maxBytes` | 16 MiB | The most each of stdout and stderr may hold; over it, the program is killed. |

An argument, a variable name or a value that holds a NUL byte, an empty
`argv`, and a variable name that is empty or holds `=` throw a
`process.argument` error, as the system would refuse them.

## Tasks, groups and cancelling

Each run is served by a native thread that replies through a channel, so only
the task that waits for it parks, and runs go on in parallel. Input, stdout
and stderr are handled together, so a full pipe cannot deadlock.

A program runs in a process group of its own (on Windows, a job object), so
that a timeout kills what it started as well. The terminal's Ctrl-C does not reach that group, so the
clutch kills the programs still running when the Slug program ends. A Slug
program killed outright leaves them running.

`run` defers a kill, which a cancelled task, or a `fork`, still runs. A task
that is ending cannot wait, so the kill only asks: it returns at once, and the
native thread reaps the program.

## Platforms

macOS, Linux and Windows. On Windows each program runs in a job object, which
plays the part of the process group: a timeout, a kill, or the end of the Slug
program takes what it started with it. Arguments are quoted for the usual
command-line rules, a program is found on the `PATH` in its environment
(`.exe` and `.com` are tried; the current directory is not searched), and
`.bat` and `.cmd` files are refused with `RunError.Failed`, since `cmd.exe`
parses their command lines by other rules, which allow injection. A program
ended by the system has no signal: `status` is its exit code, such as
`0xC0000005`, and `signal` is `nil`.

Not in this version: streaming output, long-running programs, a handle to
kill one, and pipelines. They can be added beside `run`.
