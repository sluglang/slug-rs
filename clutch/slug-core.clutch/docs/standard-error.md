# Standard error

The `slug.io.stderr` module writes to standard error, for diagnostics and
logging that must not mix with a program's output, as where standard output
carries a protocol.

```slug
val err = import("slug.io.stderr")

err.print("warning: ")
err.println("retrying after", 3, "seconds")
```

`print` and `println` take any values and write them as the builtins do,
separated by spaces; `println` adds a newline. Each call writes its text in one
piece and does not buffer it. When standard error cannot be written, as when
what read it has gone, they throw an `Error` of type `native.io`; the builtins
end the program quietly instead, as their reader was the program's purpose.

Import the module under a name. The builtins keep theirs over a `{*}` import,
with a warning, so `val {*} = import("slug.io.stderr")` still writes to
standard output.

An interactive server reports what the builtins write as `stdout` events. What
this module writes goes to the server's own standard error.
