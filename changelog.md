# Changelog

## Unreleased

- `slug.fmt.json` read some numbers, long fractions and large exponents, slowly
  enough for one small document to stall a program for seconds.
- `slug-net-mcp`, a new clutch: a Model Context Protocol server that offers
  tools, over standard input and output, as `val mcp = import("slug.net.mcp")`.
- `slug-net-mcp-http`, a new clutch: the same server over HTTP, as a
  `slug.net.http` handler.
- **Breaking:** an enum case with a payload prints as its case and fields, as
  `Result.Ok {"value": 1}`, where it printed as `struct {"value": 1}`.
- A fork in a compiled `.cslug` program could not call `len`, `println` or any
  other builtin.
- `slug.io.stderr`, in `slug-core`, writes to standard error with `print` and
  `println`, as `val err = import("slug.io.stderr")`.
- **Breaking:** a module declares each name at its top level once: a second
  `val`, `var` or `import` of a name, one bound by `{*}` included, is a
  `duplicate_name` error. Functions still overload one another, a function may
  declare a name again, and so may a later input to an interactive session. A
  function was checked against one declaration and read whichever was current,
  so `val x = 1`, a function using `x`, and then `val x = "a"` failed when it
  ran. A function declared over a function value, as `val g = twice` and then
  `val g = fn..`, is refused inside functions too.
- A name declared before a `{*}` keeps that declaration for the checker, as it
  does when it runs; the checker took the imported one.
- A type error on a `var` whose `nil` test a call or a wait ended now names
  that call, where it read as if the test had done nothing.
- A bytes template that begins with a `bytes` field, as
  `0x"${out:bytes}${n:u16be}"`, appends to that value where it is not used
  again, as `+` does. A loop building bytes up that way copied them all each
  time.

## 0.15.0 (2027-01-01)

- **Breaking:** a value that can only be `nil`, tested with `!= nil`, had no
  type in the branch that cannot run, so any use of it was accepted:
  `val y = if (x == nil) { "s" } else { x }` could then be passed as a `num`.
  It stays `nil`.
- **Breaking:** a name bound by a pattern against a union had no type, so any
  use of it was accepted: `val [_, v] = pair` on `["n", num]|["s", str]`, then
  `v - 1`. It now has the types of the members the pattern can match, here
  `num|str`. Match the tag, as `["n", v]`, to get one of them. A field a record
  type does not list, and an item of a value of a type parameter, are now
  `any|nil`, to be narrowed before use.
- `slug test` in a project that does not depend on `slug-core` says so, and how
  to add it. It reported a type error inside its own runner.
- A bytes literal can hold typed fields: `0x"${x:u16le}00${y:i32be}"` packs
  numbers into bytes, refusing a value that does not fit its field. It is much
  quicker than appending a byte at a time with `:+`. Fields may also be floats
  (`f32le`, `f64be`) or whole `bytes`.
- The same form is a pattern, reading bytes back:
  `0x"cafe${size:u16le}${body:bytes}"`, in a `match` or a declaration.
- A `match` case with alternatives, such as `1, _`, no longer narrows the
  subject to the type of some of them. The checker accepted code that then
  failed when it ran.
- Compiled code stays compiled inside a `fork`. Writing a `var` the fork
  declared, or calling a function made outside the fork that captures only
  values, sent the function and all its callers back to the interpreter.
- The guide to testing a program covers documentation snippets, which were
  described only under the developer commands, and Get started links to it.
- The catalogue pins `slug-arcade` 0.15.0, whose `columns` draws many
  one-pixel columns of a canvas in one call. It needs Slug 0.13.2 or later.

## 0.14.0 (2027-01-01)

- **Breaking:** `??`, `&&` and `||` whose right side never completes, as in
  `find(x) ?? throw "no"`, were typed `never`. A `never` value passed every
  check, and inside a function nothing after it was checked at all. The value
  now has its real type and the code after it is checked, so a program with a
  type error there no longer compiles.
- **Breaking:** `slug test` now checks the `slug` blocks in a project's
  `README.md`, `docs/` and `website/content/`, and a clutch's `README.md` and
  `docs/`, running each as a program. Mark fragments `slug ignore`, and blocks
  that should not run `slug check`. A fence may also say `compile_fail`,
  `throws` or `from=path`, which looks for the block's lines in that file.
- `std.reduce` walks its list by index, which is faster per element, as are
  `std.flatMap` and whatever else folds with it.
- The catalogue pins `slug-arcade` 0.14.0, which adds canvases, textures a
  game writes the pixels of, and whose wait for the next frame a profile counts
  as idle. It needs Slug 0.13.2 or later.

## 0.13.2 (2026-12-30)

- A setting of a native function that Slug does not know is warned about and
  ignored, where it was an error. A clutch or project whose `requires-slug` is
  later than this Slug now says so, not that it holds an unknown key.
- `len` is much cheaper in compiled code, which takes the length itself and
  makes no call.
- A native function may declare `waits = true` in `[native.functions]`, and
  `slug profile` then counts the time in it as idle. A game's wait for the next
  frame no longer reads as work.
- `slug profile` says what kept a function interpreted as the source has it,
  as `a call to an overloaded function, at line 1099 column 13`, in place of an
  instruction number and name.
- `slug profile` gave time to the wrong functions. A sample due in an
  interpreted function, or as compiled code returned, was counted against
  whatever was looked at next, often a function about to be called: `std.map`
  appeared interpreted though compiled, the interpreted function's own share
  read far too low, and one that returned without calling another could show
  no time at all.

## 0.13.1 (2026-12-30)

- `std.contains` takes about a third of the time on a long list, and `std.any`
  and `std.all` about half.
- `std.sort` takes a little over half the time, and about a sixth for a list
  already in order, which it now checks with one comparison per element. It
  stays stable; a comparator that counts or logs its calls sees different ones.
- A call that leaves out a parameter's default no longer checks the arguments
  it does give as it runs. A list or record passed this way was walked on every
  call, so the call took time proportional to its size. Calls that name an
  argument, and those that leave out a default other than a number, string,
  boolean, `nil`, `[]` or `{}`, still check.
- With the native tier, a function whose body only returns a parameter or a
  local, as `fn(big:Big, x:num):num { x }`, checked its arguments on every
  call, those the caller had already proven among them.
- A record written out as a generic argument gives way to the result a
  callback declares, as in `reduce(xs, {d: 0}, fn(best, x):Target {...})`. It
  was refused, `expected {| d: num |}, got {d: num}`, unless the callback's
  parameters were annotated or the start was declared as a `Target` first.
- A comment line no longer ends an expression that the next line continues with
  an operator, as `+`, `&&` or `/>`. It was `expected expression` at the
  operator.
- `slug pack` creates its output directory. It failed with "No such file or
  directory".

## 0.13.0 (2026-12-29)

- **Breaking:** `slug -V` is removed. `slug -v` and `slug --version` print the
  version.
- **Breaking:** `slug test` is a command, and tests projects as well as
  clutches. In a project it finds the `@test` and `@testWith` functions under
  `src/` and `tests/`, exported or not, with no list of modules; `--filter` and
  `--verbose` choose what is run and printed. It no longer needs
  `--allow-unexported`. A clutch run prints totals as the application runner
  does, a run with no tests fails, and a user's own `test.slug` is run with
  `slug run test`. `slug init` no longer writes `tests/all.slug`. A clutch
  directory that is not the installed one is refused, where the installed copy
  was tested in its name.
- A function nothing names is shown after the function it is written in, as
  `strike.<fn #21>`, in profiles and stack traces.
- The profiler's guide ships with Slug, as `docs/reference/profiling.md`, so
  `slug docs` finds it.
- `??` may be followed by `return` or `throw`, as in
  `names[key] ?? throw Error(type = "missing")`.
- A program writing to a pipe that has closed, as into `head`, ends quietly with
  status 141. It raised a `native.io` error. Its `defer` blocks do not run.
- `slug.time` has `monotonicNs`, the monotonic clock in nanoseconds.
- `slug.math` has `floor`, `ceil`, `round`, `pow`, `exp`, `log`, `log2` and
  `log10`. The three that round give integers, as `pow` does for a whole result.
- Every command takes `-h` and `--help`, and prints its usage. Options before a
  program are `slug`'s and those after it are the program's, so
  `slug app.slug -h` still passes `-h` to `app.slug`. An option `slug` does not
  have is now reported as one, rather than read as a file.
- A module that does not compile is reported as its own error, at its own line,
  when another module names one of its types. It was "`sim.Rock` cannot be
  resolved: module `sim` … has no types here, because it does not compile:",
  with the cause at the end of the line and no source.
- A clutch's `main` is its own where the clutch is a dependency too. `slug
  pack` failed for a project with `src/main.slug` that depends on a clutch with
  a program, and two such clutches could not be added to one project, each
  refused as providing `main` twice.
- `slug --watch test` runs the tests again after each change to the code or
  the tests, a fork's among them.
- `slug.test.runner` says where a failed assertion or an unexpected error was
  raised, with the calls that led there.
- The catalogue pins `slug-arcade` 0.12.1, whose `loop` takes a `Mix`, the
  volume and pitch.

## 0.12.0 (2026-12-28)

- **Breaking:** a call checks a function given as an argument as a binding
  does: its parameters must take what the expected function type is given.
  `g(show)`, where `g` takes a `fn(num|nil):nil` and `show` takes a `num`,
  compiled and could fail with a `nil` when it ran, as did a generic call
  where a later `nil` widened a type parameter an earlier function or sink
  had been accepted under. A function that takes more than it is given, as a
  `fn(num|str)` where a `fn(num)` is expected, is now accepted, where the
  call refused it, also where the parameter is built from a type parameter an
  earlier argument gave, as a `fn(list<num|nil>)` where a `fn(list<T>)` is
  expected and `T` is `num`.
- **Breaking:** a `var` declared from a record without an annotation keeps its
  fields: a later value has them all, with their types, and adds none.
  Annotate one used as a map, as `var seen:map<str, num> = {a: 1}`, whose
  reads may then be `nil`. A field that starts as `nil` stays `nil`, so
  declare what it will hold, as `var s:{n: num, target: num|nil} = {n: 0,
  target: nil}`. Before, such a `var` accepted a value without a field and
  still typed the field as its first value's, so a program could pass the
  check and fail with a `nil` when it ran.
- **Breaking:** what a `nil` test or an assignment established about a `var`
  no longer holds after something that may assign it: a call that reaches an
  assignment, or, when a function that assigns it is passed around, exported or
  spawned, any call or wait. Read it into a `val` first, as in `val now =
  current`, and test that. Before, such a program passed the check and could
  fail with a `nil` when it ran.
- **Breaking:** the diagnostics and fixes for removed syntax are gone:
  `struct`, `copy`, `Error {...}` and `fn<result, params>` now fail with an
  ordinary error that does not name the replacement. To have them rewritten,
  run the fixes with 0.11.5 before upgrading. `copy` and `struct` are no longer
  reserved, and may be used as names.
- A type parameter inferred from a map literal gives way to a declared record
  type that the literal meets. A `load` that returns `{n: 0}` now serves with
  an `update` that returns `State`, without `load` saying so, and a `reduce`
  whose starting value is written out takes its callback's annotated result
  type. A generic overload can now match where only one taking `any` did, and
  is then the one called.
- A `var` record's field that was built by a call or a slice, as in
  `var s = {pic: bytes[:3]}`, is no longer typed as possibly `nil`.
- `slug-arcade` has moved to
  [its own repository](https://github.com/sluglang/slug-arcade). The catalogue
  lists its 0.12.0, a 2D game library that keeps the earlier calls and adds
  Windows. A project pinned to an earlier archive is unaffected.
- `slug.math` has trigonometry: `sin`, `cos`, `tan`, `asin`, `acos`, `atan`,
  `atan2`, `hypot`, the hyperbolic functions and their inverses, `pi`, and
  `radians` and `degrees`.

## 0.11.5 (2026-12-27)

- `--fork-native name=path` forks as `--fork` does, building the clutch's
  native code first when its sources have changed. With `--watch`, a change to
  its C or Rust sources rebuilds and restarts the program.
- `--fork` of a native clutch needs only this platform's library. It failed
  unless every platform the clutch lists had been built, which `slug pack`
  still requires.

## 0.11.4 (2026-12-26)

- A project can hold native code: `project.toml` takes `[native]`, with its
  sources under `native/`, `slug stage` takes a project directory, and `slug
  pack` puts the library in the project's archive. A clutch under `clutch/` is
  no longer needed for it.
- `slug-lang/upgrading.md` tells a coding agent how to move a project to a
  newer Slug, clutch pins included.
- `slug-lang/language.md` no longer teaches `struct`, removed in 0.11.0; run
  `slug init --sync` to get the corrected page.

## 0.11.3 (2026-12-26)

- `slug docs` serves a project's `website/`, Slug's documentation and each
  dependency's as one site, and `slug docs mcp` offers the same to a coding
  agent over MCP. `slug init` writes `.mcp.json` and `.codex/config.toml` for it, and
  `slug init --sync` adds them to a project that lacks them. The site is built by
  SSG 0.5.3, which the release's catalogue pins as `ssg`, fetched on first use.
  Not on Windows yet.
- A warning from a fork inside a cancelled fork, or from a fork cancelled while
  running, that a deferred block failed, is no longer lost.

## 0.11.2 (2026-12-25)

- **`slug.io.fs.removeAll` deleted what a symbolic link pointed at** on macOS:
  given a link to a directory, it removed everything in the directory. It now
  removes only the link, as documented. It also removes a plain file there,
  which failed with `not_directory`.
- A new clutch, `slug-archive-zip`, adds `slug.archive.zip`: it lists, reads,
  extracts, and writes zip archives, zip64 ones included. Entries are read and
  written a chunk at a time, so an archive need not fit in memory. Extracting
  restores times and Unix permissions.
- `slug.io.fs` in `slug-io-fs` reads and sets permissions and modification
  times: `stat` gives `permissions`, nil on Windows, and `setPermissions(path,
  permissions)` and `setModified(path, ms)` set them.
- `slug.io.fs` in `slug-io-fs` reads and writes anywhere in a file:
  `readAt(file, offset, maxBytes)`, `writeAt(file, offset, content)`, and
  `size(file)`. They leave the position of `read`, `readLine`, and `write`
  alone.
- `slug.io.fs.rename` replaces a file that is open, on Windows as elsewhere.
  It failed there with `permission`.
- `slug completions zsh|bash|fish` prints a script that completes commands,
  program names, catalogue names and dependency labels on Tab.
- `slug stage app.clutch` builds a clutch directory's native library, so a
  native clutch can be kept in its own repository. It needs a C compiler.
- `[native.rust]` with `crate = "native/rs"` has a clutch's Rust crate built
  and linked with no script. `slug-crypto` and `slug-archive-zip` use it. An
  earlier `slug` refuses a manifest or archive that has the table.
- The native clutch libraries are faster and smaller. Their C was compiled
  with no optimisation. `slug-crypto`'s SHA-256, HMAC and Schnorr
  verification are now the Rust crates `sha2`, `hmac` and `secp256k1`, in place
  of our own C and a vendored libsecp256k1, so `cargo deny` checks them for
  advisories. On macOS, compared with 0.11.1, a verification is about 20 times
  faster and hashing 10 to 35 times, and `slug-crypto`'s library is under a
  fifth of its size and `slug-arcade`'s about a third. A native crash report
  names fewer functions.

## 0.11.1 (2026-12-25)

- Compiling a program that imports a large typed module is faster: importing
  the Crawl clutch takes about 6% less time.
- A run-time check of a `list`, `map` or record type is faster: it stops at the
  first part that fails, and looks record fields up without making a string for
  each. A `match` on a large list of records was about twice as fast.
- A loaded module takes less memory, about a third less live heap for a program
  importing `slug.text.markdown`, and `import()` of a module already
  initialized is about 3 times as fast from source.
- A native clutch library is never closed, now including one rejected as it
  loads. A process that opened a library may not see a rebuilt one until it is
  restarted, as was already so for most libraries in use.
- A `fork` in a declaration's tag argument or an enum payload case's default,
  at module top level, is now a compile error, `fork_during_initialization`, as
  elsewhere in module initialization. It was accepted and failed when run.
- `slug.fmt.xml.stringify` is about 8 times as fast on a large document, and
  `parse` about twice: `stringify` built one list of every piece of the output
  that each `:+` copied, which made it quadratic in the size of the document, and
  now returns each element as text. `parse` reads the text itself instead of a
  list of its characters, and splits text at a carriage return rather than
  replacing line ends in every run. The trees, the output and the error
  positions are unchanged.
- `slug.fmt.json.parse` is about 1.3 times as fast on text whose characters are
  all one byte: it finds the end of a string with the native byte search and
  reads whitespace from the bytes, instead of a character at a time. Text with
  other characters is read as before, with the same values and error offsets.
- The summary of `slug profile` says what the native tier did: the functions
  that took the most time and stayed interpreted, each with why, how many entries
  to compiled code there were and how many left early, and, of those, how many
  were made to take a sample. Each own-time row says whether the function ran
  compiled or interpreted. A hot function that cannot be compiled no longer has
  to be found by reading `SLUG_NATIVE_TRACE`.
- `slug.crypto.hmac` in `slug-crypto` adds HMAC-SHA256: `sha256(key, data)` makes
  a 32-byte tag and `verify(key, data, tag)` checks one in constant time, for
  signed cookies, webhooks and tokens. The key and data are bytes or text, and a
  key may be any length. It is checked against RFC 4231's test vectors.
- A call that names a builtin's arguments, as `Error(type = .., msg = ..)`, now
  has them put in order when the source is compiled, so that a function
  containing one can run as compiled code. A `throw` that never ran could keep
  a hot loop interpreted, 15 times slower. Calls of other functions, and
  interactive input, still bind names as the call runs.
- `slug.string.ord` and `slug.math.div` now run as compiled code, which they
  could not because of how they built their errors, so a loop that calls them
  no longer drops back to the interpreter at each call.
- Compiled code no longer re-checks a function's parameters where they need no
  check, in three more cases: a function whose parameter a closure captures, a
  call that gives every argument to a function with defaults, and a `recur`
  after compiled code has handed a function back to the interpreter. The check
  of a `list<T>` parameter reads the whole list, so such a function, once hot,
  could take far longer than interpreted, in the first two cases in proportion
  to the square of the list's length. Over 8,000 lines of text
  `slug.text.regex` took up to twice as long compiled as interpreted, and is now
  faster compiled.
- `slug.fmt.xml` in `slug-core` reads and writes XML: `parse` returns the root
  element as plain data (a record with `name`, `attributes` and `children`, where
  a child is an element or a string) and `stringify` writes one back, with
  escaping, sorted attributes and optional indentation. It is strict about
  well-formedness, reports errors with line and column, limits nesting, and
  cannot read a file or the network or expand an entity: a DOCTYPE with an
  internal subset is refused and only the five predefined entities and numeric
  references are defined. It is checked against the W3C XML Conformance Test
  Suite.
- `slug.text.regex` in `slug-core` matches regular expressions in time
  proportional to the text: `compile`, `test`, `find`, `findAll`, `replace`,
  `split` and `escape`, with groups, named groups, lazy repeats, flags and
  character positions. It is written in Slug as a Pike VM over the dialect of
  RE2 and Rust's `regex` crate (no backreferences or look-around), so no pattern
  takes exponential time, and it is checked against the test data of Rust's
  `regex` crate. It is much slower than a native engine and has no `\p{...}`
  classes yet.

- `slug add` leaves a clutch the project already pins as it is, and says so,
  where it failed: `slug add slug-core slug-crypto` in a new project adds
  `slug-crypto`. A label another dependency holds is still refused.

## 0.11.0 (2026-12-20)

- Compiled code no longer re-checks a function's parameters on every `recur`
  when the function has a default argument. The check of a `list<T>` parameter
  reads the whole list, so a loop that appended to one and had a default
  (`fn(items:list<T>, k:num = 0, out:list<T> = [])`) took time in proportion to
  the square of its length once it was hot: about a second for 4,000 elements
  and 4 seconds for 8,000, against milliseconds when interpreted.
- **Breaking:** `struct` is removed from the language: `val P = struct {...}`,
  `struct<P>` and `_: struct` are compile errors. A fixed set of fields is a
  closed record type, `type P = {| x: num, name: str |}`, and a value of it is a
  map literal, `val p:P = {x: 1, name: "a"}`. The error for a declaration
  carries a fix that rewrites it, and each `P {...}` in the file, with literal
  defaults filled in; one for `struct<S>` writes `S`. A generic schema, or a
  default computed at run time, is explained without a fix. Enum cases with
  payloads are unchanged. A payload field's default is now checked against its
  annotation. The builtin `schema` type is gone. A payload case now has a
  run-time identity of its own, so `x as pets.Pet` checks an alias of a private
  enum's case, and a mismatch between modules names them: `expected
  b.SchemaKind.Schema, got a.SchemaKind.Schema`. The `.cslug` format version
  is 4.

- **Breaking:** the tcp `Listener` and `Connection`, the fs `Watcher`, the test
  runner's outcomes, the Markdown `Position`, `Span` and `Document`, and the
  Crawl clutch's tables are closed record types, not structs. A `Connection` is
  a map, so it cannot be a map key any more: key by an id of your own. Markdown
  documents are map literals, `{children: [...]}`, with `span` optional, and the
  `md.Document {...}` constructors are gone.

- **Breaking:** `Error` is a closed record type and a function, not a struct.
  The type is `{| type: str, msg: str, code: any|nil, data: any|nil, cause:
  any|nil |}`, so a thrown error is a plain map of those five keys, as the
  runtime's own errors already were, and `e as map<str, any|nil>` converts it.
  The function is `Error(msg, type = "Error", code = nil, data = nil, cause =
  nil)`, a VM builtin: `Error(type = "app.input", msg = "name is required")`. A
  call may name arguments to skip a default. `Error {type: ..., msg: ...}` is a
  compile error with a fix that rewrites it as named arguments, and `struct<Error>`
  and `x: struct<Error>` patterns no longer apply: write `Error`, as in `x: Error
  => ...`. A module that declares its own `type Error` shadows the type.

- **Breaking:** a function type is written `fn(params):result`, as a function
  literal is, not `fn<result, params>`: `fn(num, num):num`, `fn():nil`, and
  `fn(fn(num):num, num):num`. The result is required, `:nil` for a function
  that gives nothing back, and it takes the rest of a union, so
  `fn(num):num|nil` returns `num|nil`; a function or `nil` is
  `(fn(num):num)|nil`. A type may now be grouped in parentheses anywhere, and
  types print this way in diagnostics. The old spelling is a compile error
  that names the replacement and carries the edit that makes it. Move code
  over by rewriting each `fn<R, P1, P2>` to `fn(P1, P2):R`, and any
  `fn<..>|nil` to `(fn(..):..)|nil`. Archives published before this release
  hold the old spelling and no longer compile, so re-pin to a release made
  after it. Compiled `.cslug` files are unaffected.

- **Breaking:** a module that declares, at its top level, a name one of its
  own `import`s bound is refused, as `duplicate_name` at the second
  declaration: `val people = import(..)` then `export val people = fn..`, or a
  destructured `find` and the module's own `find`. Before, it compiled and
  the earlier uses failed far away, at a use in another file or at run time
  with no location. Nothing in the repository or in Engineering Adventure did
  this. A declaration inside a function still shadows an import, and
  `export val word = word`, which exports an import as it is, is still
  accepted.

- **Breaking:** a typed function with a parameter no check at run time can
  establish, one that holds a `fn<..>`, `sink`, `source` or `task` type, as
  `fn(r:Request)` for a `Request` with a `fn` field, is no longer accepted
  where a bare `fn` is expected. A call through a bare `fn` could never enter
  it, and failed at run time with `annotation_mismatch` reciting the type; it
  is now a `type_mismatch` where the function is passed, saying so and to
  take it as its own type. Nothing in the repository or in Engineering
  Adventure did this.

- `slug.crypto.argon2` hashes passwords with Argon2id: `hash`, `verify` and
  `needsRehash`, over PHC strings, with a `secret` option for a pepper. The work
  runs on worker threads, so only the calling task waits. It is RustCrypto's
  `argon2` crate built into `slug-crypto`, whose own lockfile `cargo deny`
  checks, so building this clutch needs `cargo`.
  `slug-crypto` now needs `slug-random-secure` and the `events` native profile.

- Fixed a rare internal VM error, "code was checked", when several forks ran the
  same compiled function: one fork could settle the chunk between another's check
  for native code and its use. The call now falls back to the interpreter.

- `slug.time.calendar` converts the milliseconds `nowMs()` returns to and from
  calendar dates: `toParts` and `fromParts` with a fixed offset, RFC 3339
  `format` and `parse`, HTTP-date `formatHttp` and `parseHttp`, `isLeapYear`
  and `daysInMonth`. It is written in Slug, covers years 0001 to 9999, and has
  no time zone names.

- `slug.net.fetch` has a function for each method: `get`, `head`, `delete`,
  `options`, `post`, `put` and `patch`. Each returns a `Response`, `{status,
  headers, body}`, whatever the status, so a 304, a 429 with `Retry-After` and an
  error's body can be read. They take a `headers` option, and the three with a
  body take it as `bytes` or `str`; a request that sends either follows no
  redirect unless given `maxRedirects`. `fetch` is as it was, and now takes
  `headers` too. `maxRedirects: 0` now follows none, where `curl` had failed.

- `slug pack` writes `packed-with`, the version of Slug that packed an archive,
  into its manifest, and `slug deps tree`, `slug repo list` and `slug repo find`
  show it as `(packed with Slug 0.10.0)`, so a catalogue's mix of clutch versions
  says which Slug each was made for. It is information; `requires-slug` is still
  the limit. An archive packed by a different Slug now has a different hash, and
  a directory manifest that sets `packed-with` is refused.

- A `match` on a recursive union whose members share fields typed with the
  union, such as a syntax tree's `{kind: "x", a: Node, b: Node}` and `{kind:
  "y", a: Node, b: Node}`, overflowed the checker's stack. It no longer does.

- A closed record type, `{| name: str, version: str |}`, lists every key a
  value of it has. A typed record such as `type Dep = {name: str, ...}` is not
  `json.Json` or a `map<str, V>`, since a value of it may hold keys that are
  not; a closed one whose fields are, is, with no cast: `val j:json.Json =
  dep`. A map literal given a closed type must list no other key, a key it omits
  needs a field that takes `nil`, and a closed type is an open record of the
  same fields. It is checked at run time where an open record is, and a map with
  another key fails `as` and an entry check, naming the key; a struct is not a
  closed record. Types print as `{| ... |}` when they are a literal's or a
  closed record's. A merge into a closed record is closed: `+` sets a listed key
  or adds one, as every key is known. The diagnostic that told a literal from an open record type
  that printed alike is gone, as they no longer print alike.

- A generic function literal inside another generic function can name the
  outer function's type parameters: `fn<A>(a:A) { fn<B>(b:B):A { a } }` was
  "unknown type `A`". Inside the inner literal the outer parameter is a fixed
  type, as in the outer body, so `B` is not `A` and a call that gives it a
  `num` is refused, and an inner parameter of the same name shadows the outer
  one. The outer function's bounds hold there too.

- A function type may have type parameters of its own, `fn<T>(list<T>):T`,
  written wherever a type is. A call through a value of one infers them
  afresh, so a record of generic functions, `{pick: fn<T>(list<T>):T}`, keeps
  them: `g.pick([1, 2])` is a `num` and `g.pick(["a"])` a `str`. A parameter
  of the type may itself be polymorphic, and a parameter may not be named
  like a builtin type or repeated. A function generic in its own parameters
  is stored where one is expected if it is at least as general, so
  `fn<T>(xs:T):T` is stored where `fn<U>(list<U>):list<U>` is. A polymorphic
  value serves where a function of one type is, at the types that one asks of
  it: `mymap(lists, g.pick)` takes `g.pick` at the element type of `lists`.
  `as` cannot convert to a polymorphic type. A type parameter may have a
  bound, `fn<T:{x: num}>(T):T`, with the rules of a function's: the type
  argument of a call meets it, and a function that asks more of a type
  parameter than the type does is refused. A declared function with a bound
  is a polymorphic value of such a type, so it is no longer stored where a
  type promises it none: before, that compiled and failed at run time. A
  function literal with no parameter types, where a polymorphic type is
  expected, takes its parameters from it: `{pick: fn(xs) { xs[0] }}` for a
  `pick:fn<T>(list<T>):T` has `xs:list<T>`, with `T` opaque in the body.

- `slug.random`'s `pick` and `shuffle` keep the list's element type:
  `rng.pick(items)` is an `Item` and `rng.shuffle(items)` a `list<Item>` for a
  `list<Item>`, where they gave `any|nil` and a bare list and every use
  needed a conversion. `Generator` is a record of polymorphic functions. A
  program that converted their results still compiles. A call whose list is
  `[]` needs the type from somewhere, as `val none:list<str> = r.shuffle([])`.

- A generic call whose starting value is a record literal and whose callback's
  result is an annotated record type, as `reduce({ok: true}, fn(..):Chain ..)`,
  says why the two types, which print alike, differ, and how to fix it: give
  the starting value the type, `val start:Chain = ..`.

- `slug profile program.slug` profiles a program, in any desktop build, by
  time: a timer samples the call stack, native-tier code included. It writes a
  pprof file (`-o`, `profile.pprof` by default) for `go tool pprof` and the
  viewers that read it, and prints a short summary of where the time went to
  standard error. Host functions, `import`s, and waits are named in it, and
  time that no check saw is reported as unattributed.
  `SLUG_PROFILE=file` writes folded stacks, in microseconds, for flame-graph
  tools. It replaces the instruction sampler that needed a `metrics` build and
  could not see compiled code
  ([decision](docs/decisions/2026-12-17-timer-sampled-profiler.md)).

- A profile accounts for the whole run: imports and host calls with no safe
  point between them each keep their own time, and what runs after the last
  one is reported as unattributed, not dropped. A program that is stopped by
  `SIGINT` or `SIGTERM` writes its profile first, with the wait it was in as
  idle, then ends as the signal ends it (not on Windows).

- Forks are profiled with the rest of a program: their stacks are marked
  `[fork]` (and labelled `thread: fork` in pprof), and the summary takes its
  shares of busy time, with waiting told apart.

- A function a `val` names is named in error traces and profiles:
  `in divide`, not `in <fn #3>`. A function nothing names stays `<fn #N>`, and
  one that takes a name an earlier function has, an overload or a local of
  the same name elsewhere, is `name #N`.

- Importing a module that is already loaded no longer reads its source again,
  which made each `sqlite.query` and `sqlite.exec` pay for it.

- `slug add` says which clutches the ones it added use, and how to pin them,
  as `slug-net-tcp` for `slug-net-http`.

- An unknown name that a module the file imports exports says how to get it.

- Documentation: periodic work beside a server, SQLite migrations and file
  paths, adding fields to a typed record, and `asset()` text.

- `slug.string` has `contains`, `indexOf`, `startsWith`, `endsWith`, and
  `replace`. `indexOf` counts in characters.

- A documentation block on one line, `/** The limit. */`, needs no `*` of its
  own ([decision](docs/decisions/2026-12-16-one-line-doc-blocks.md)).

- Documentation: a `cfg` value of the wrong type throws, `slug.net.http`'s
  `Request` has `bodySource`, stopping a server on a signal, and typed SQL rows.

- `slug add` takes several clutches, `slug add slug-net-http slug-net-tcp`. A
  second argument that is not a clutch or an archive is still a label; one that
  names a clutch, which used to be a label, now adds that clutch.

- `slug init` writes `version = "0.1.0"`, so a new project can be packed.

- The test runner puts why a module cannot be discovered, with its file and
  line, on the error's first line.

- `slug.db.sqlite`'s `exec` refuses a statement with result columns before
  running it, and says to use `query`. Before, it ran the statement up to its
  first row and then failed.

- Documentation: serving HTTP needs `slug-net-tcp` pinned, macOS release
  downloads need their quarantine flag cleared, and `statement.query` returns
  `list<sqlite.Row>`.

## 0.10.0 (2026-12-15)

- **Breaking:** a cancelled task runs its `defer` and `defer onerror` blocks,
  before the nursery reports its failure, and so does a program that can no
  longer progress. Before, they were skipped, which left transactions open and
  connections unclosed. Awaiting a cancelled task raises an error of type
  `cancelled`, not `thrown`. A nursery that cancels a `fork` now waits for it
  ([decision](docs/decisions/2026-12-14-cancelled-tasks-run-defers.md)).
- `slug-db-sqlite` builds on Windows: staging compiles SQLite's amalgamation,
  checked against a pinned hash, since Windows has no system SQLite.
- New clutch `slug-os-process`, with `slug.os.process`: `run` runs a program to
  its end, without a shell, and collects its output, with input, a working
  directory, environment, a timeout and a size limit. A cancelled task kills
  the program. On Windows it runs in a job object.
- New clutch `slug-net-fetch`, with `slug.net.fetch`: `fetch` gets an address
  over HTTPS (or HTTP, when allowed) with `curl`, through `slug.os.process`,
  and returns the body or a typed error. It follows redirects within the
  protocols allowed and refuses a body over a limit.
- A function called from a `defer` that handles its own error no longer
  discards the surrounding error or return, and `defer onsuccess` is skipped
  once a `defer` throws.
- Crawl lives in [its own repository](https://github.com/sluglang/crawl), with
  [a website](https://sluglang.github.io/crawl/). The `slug-games-crawl` clutch
  here is a frozen copy for benchmarks and checks, without its tests and
  documentation.
- A container image, `ghcr.io/sluglang/slug`, for `amd64` and `arm64`, runs
  Slug without installing it ([guide](docs/reference/docker.md)). The guide,
  the README and the Get started page run
  [Crawl](https://github.com/sluglang/crawl) in it.
- A clutch archive's file may be named `<name>.clutch`, without its version
  ([decision](docs/decisions/2026-12-14-unversioned-archive-names.md)), so a
  release can offer an address that stays the same, such as GitHub's
  `releases/latest/download/<name>.clutch`, for `slug run`.

## 0.9.0 (2026-12-13)

- **Breaking:** documentation of the standard clutches moved from `docs/` to
  each clutch's `docs/`, so it ships with the version it describes, and
  their website addresses changed. Module documentation comments are now
  summaries.

- **Breaking:** the agent documentation replaces its API references and library
  guide with `clutches.md`, an index of the standard clutches. `slug init --sync`
  removes `api-reference.md`, `api-desktop.md`, and `library.md` from a
  project, which its `AGENTS.md` may name.

- **Breaking:** a project imports only what it declares. A directory in a
  `clutch/` folder is no longer importable because it is there: declare it with
  `slug add`, or an entry with no `url` or `sha256`, such as
  `[dependencies.slug-core]`, which cannot be packed. A script outside any
  project imports through the catalogue, or in a source checkout from its
  `clutch/`, and no longer from a `clutch/` folder beside it
  ([decision](docs/decisions/2026-12-13-local-clutches-are-declared.md)).

- **Breaking:** `clutch/manifest.toml` is gone: a clutch directory is found by
  its name, and `slug pack` no longer refuses a project that has one
  ([decision](docs/decisions/2026-12-13-clutch-folders-need-no-index.md)).

- **Breaking:** a release no longer ships the standard clutches: its `clutch/`
  folder holds only the `slug-core` archive, so `slug init` and scripts that
  need nothing else work offline. A project pins what it imports with
  `slug add`, and a script outside any project fetches any other clutch as it
  loads, which needs the network once. A clutch run or packed declares what it
  imports in `[dependencies]`; a missing one is reported with the clutch to
  pin. The example projects in `agent-docs/` carry their pins. A source
  checkout still reads its own `clutch/`.

- **Breaking:** `slug pack` refuses an import that neither the archive nor its
  `[dependencies]` provide, even when an installed clutch does, since the
  archive would not run without it
  ([decision](docs/decisions/2026-12-13-pack-checks-declared-imports.md)).

- Security fixes:
  - `slug` no longer writes a project's documentation through a `.slug` that
    is a link, which could delete and create files outside the project.
  - `${}` in strings nests at most 32 deep, and nesting and chain limits run
    on into it. Deep nesting could overflow the stack or use a great deal of
    memory.
  - A clutch archive's member names are bounded (512 bytes, 64 parts, 16 MiB
    in all), as long ones could use a great deal of memory.
  - `slug run` and `slug report` read a `.cslug` only if it is a regular file
    within the size limit.

- `slug --watch` restarts a program when its sources change, including a
  local clutch's or a `--fork`'s. New code that does not compile leaves the
  running program alone
  ([decision](docs/decisions/2026-12-13-watch-restarts-on-change.md)).

- `slug run` runs a clutch from an `https:` address, or from an `http:` one
  that gives its hash: `slug run https://host/app.clutch#sha256=<hash>`.

- `slug run` runs everything `slug` does: source files, clutches, project
  directories, and `.cslug` artifacts, which `slug app.cslug` now runs too.
  Only `run` takes an address
  ([decision](docs/decisions/2026-12-13-run-runs-every-target.md)).

- Releases add Linux on arm64 (`linux-aarch64`), and the standard clutches
  carry its native libraries. Slug 0.8.0 rejects a clutch that lists this
  platform, so it cannot load the next release's native clutches.

- `slug init`, `slug add`, `slug remove`, and `slug deps fetch` write a
  project's `.slug/docs/`: Slug's documentation and each direct dependency's.
  `slug init --sync` rewrites it too.

- A release ships Slug's language and reference documentation, and the
  implementation support matrix, in `docs/`.

- `slug pack` includes the documentation for a package's users: a clutch's
  `docs/`, or a project's `docs/clutch/`, which the archive holds as `docs/`
  ([decision](docs/decisions/2026-12-13-documentation-ships-with-its-code.md)).

- Add the source of a public website in `website/`, built with the Slug Site
  Generator: a homepage, a getting-started page, and the language, reference,
  and decision documents. Publishing a release publishes the site.

- Group the language support matrix by status, without its evidence column,
  and check the website's code samples in `make check`.

- A pinned archive found in the project's `clutch/` folder, or the
  installation's, is used before anything is fetched
  ([decision](docs/decisions/2026-12-13-clutch-folders-hold-archives.md)).

- `slug-embedded` moved from `clutch/` to `firmware/`, so the two providers of
  `slug.time` no longer sit side by side. A firmware target descriptor names
  its contracts under `firmware/slug-embedded.clutch/`.

- A release raises the version of a standard clutch only when the clutch, or
  one it imports, changed; an unchanged one keeps its archive, address and hash
  ([decision](docs/decisions/2026-12-13-clutches-are-versioned-by-change.md)).

## 0.8.0 (2026-12-12)

- **Breaking:** the standard clutches are renamed with hyphens: `slug.core` is
  now `slug-core`, `slug.net.http` is `slug-net-http`, and so on, so that a
  dependency is a bare TOML key. Module names and imports are unchanged. Use
  the new name with `slug add`, `--fork`, and clutch directory paths. Clutch
  and project names may now hold `-`
  ([decision](docs/decisions/2026-12-12-hyphenated-clutch-names.md)).

- A catalogue clutch whose name or modules differ from its catalogue entry is
  no longer left in the store.

- A module's `var` read through its import map now gives the value it has at
  the read: in `[counter.count, counter.bump(), counter.count]` the first item
  no longer shows what `bump` changed. Compiled native code also no longer
  gives `<binding name>` in place of such a value.

- `slug init [directory]` makes a new project that pins `slug-core` and holds
  the agent documentation; `slug init --sync` updates that documentation.

- `slug add <name>` pins a clutch from the release's catalogue, and a script
  outside any project fetches, as it loads, the catalogue clutch for a module
  that is not installed. Nothing is fetched while a program runs.

- A clutch a project pins now replaces other pins of that name further down
  its dependencies, so a library built against an older `slug-core` can be
  used with a newer one; `slug deps tree` lists what was replaced. A
  dependency also takes the place of an installed clutch of its name.
- Releases publish the standard clutches as archives, with a
  `catalogue.toml` pinning them that ships in the distribution.

- Native clutches can be packed and depended on. `[native.libraries]` may
  embed a platform's library or link the clutch that holds it, pinned by
  `sha256`; only the running platform's library is fetched, and it is written
  once to `cache/sha256/` under `SLUG_ROOT`, keyed by the hash of the archive
  it came from; `slug repo purge` removes it with the archive. `slug add` and `deps tree` say
  which clutches are native, and `deps fetch --all-platforms` fetches every
  linked library. A clutch may now have libraries and no `[modules]`.

- `--fork name=path` runs a project or clutch with its dependency `name`
  replaced by a local clutch directory or project, for working on a
  dependency alongside the program that uses it. It is not hash-verified,
  says so on stderr, and `slug pack` refuses it.

- Dependencies can be fetched over `http:` and `https:`: Slug runs `curl`
  (or the program `SLUG_CURL` names), so the platform's certificate store,
  corporate CAs, and proxy settings apply. A download is checked against
  its pinned hash before it is stored; one over 256 MiB is refused, and one
  that stalls for 30 seconds is given up.

- `project.toml` and `clutch.toml` accept `[dependencies]`: each entry is a
  `url` and a lowercase hex `sha256`, the hash being the dependency's
  identity. A `url` may be a path with spaces; a relative one starts at the
  directory of the project or clutch that pins it, and `slug pack` refuses it. The tables are validated and kept through
  `slug pack`;
  fetching and resolving them follow in the
  [hash-pinned dependencies](docs/decisions/2026-12-10-hash-pinned-dependencies.md)
  decision.
- A shared, content-addressed store of clutch archives lives under
  `SLUG_ROOT` (default `~/.slug`) at `repo/sha256/<hash>.clutch`. An archive
  enters it only when its SHA-256 matches; `file:` URLs and paths can be
  fetched so far.
- A project's `[dependencies]` now resolve when it runs: each archive is
  fetched into the store if missing (not when `SLUG_OFFLINE` is set),
  checked against its hash, and its own `[dependencies]` are followed. The
  modules of every archive in the closure are importable; two archives
  providing one module, or one name and version pinned with two hashes, is
  an error. `slug pack` resolves them too.
- A project imports only from its direct dependencies, and a dependency only
  from the dependencies it declares: importing a transitive dependency's
  module is an error naming the dependency to add to `[dependencies]`.
  Clutches outside `[dependencies]`, such as the installed ones, are
  unaffected.
- `slug add`, `slug remove`, `slug deps tree|fetch`, and `slug repo
  install|list|find|purge` manage a project's `[dependencies]` and the store.
  `add` edits `project.toml` in place, keeping its comments.

## 0.7.0 (2026-12-09)

- **Breaking:** `project.toml` marks a project root in place of
  `slug.toml`, which is now configuration only. Add a `project.toml`, empty
  or with the project's `name`, `version`, `requires-slug`, and
  `[programs]`, to every project; its `requires-slug` is checked on every
  run.
- **Breaking:** Crawl's server is the clutch's program `play`, the module
  `slug.games.crawl.play` (was `play.slug`): run it with
  `slug clutch/slug.games.crawl.clutch`, or pack it and run
  `./slug.games.crawl-0.7.0.clutch`. Its options' configuration keys are
  now `slug.games.crawl.play.*` (were `play.*`). `make check` packs Crawl
  and serves its first page from the archive.
- **Breaking:** a function whose result at a type parameter the checker
  cannot prove, as one giving back what an untyped helper returns, is a
  type mismatch; its callers used to check the result.
- **Breaking:** a bare `fn` no longer serves where a function type is
  expected: `val g:fn<num, num> = f` for an `f:fn`, or passing it to a
  `fn<...>` parameter, is a type mismatch, since no check can establish what
  it takes or returns. A call through a bare `fn` or with a spread argument
  to a function with a parameter no entry check can establish, a `fn<...>`,
  `sink<T>`, `source<T>`, or `task<T>`, or a generic struct or enum holding
  one, is the run-time error `annotation_mismatch` naming the parameter.
  `@testWith` examples of such functions, as `slug.std`'s `map` and
  `filter`, move to `@test` functions; `slug.test`'s `runTest` takes a bare
  `fn`.
- **Breaking:** what host code gives is checked in full where it enters. A
  `foreign` result is checked against its annotation deeply, as `as` checks:
  a `list<str>` result holding a number is an `annotation_mismatch` naming
  the part, where only its kind was checked. A value a native producer
  sends into a `sink<T>` given to a `foreign` function is checked against
  `T`: one that is not a `T` is `invalid` to C, `NativeProducerStatus::
  Invalid` to Rust, and is not sent. A non-builtin `foreign` parameter that
  is a sink of a type parameter, which fixes no type to check those sends
  against, is the compile error `uncheckable_conversion`.
- **Breaking:** `as` no longer converts to `fn<...>`, `task<T>`, `sink<T>`,
  or `source<T>`, which it checked only to be a function, task, or channel
  end: it is the compile error `uncheckable_conversion`. Convert to the bare
  `fn`, `task`, `sink`, or `source`; a call through a bare `fn` gives
  `any|nil`, and the function called checks its arguments on entry. A
  `foreign` declaration outside the host's builtin contract cannot give such
  a result, or one at a type parameter. A call of a conversion to the bare
  `fn`, as `(v as fn)(1)`, compiles, and a bare `fn` is no longer reported
  as a value with no type.
- **Breaking:** a channel is a pair of ends. `chan<T>(capacity)` returns
  `[sink<T>, source<T>]`: `val [jobs, queue] = chan<num>(8)`. `send`,
  `trySend`, and `select`'s `send` case take a `sink<T>`; `recv`, `tryRecv`,
  and `select`'s `recv` case take a `source<T>`. A sink is contravariant and
  a source covariant, so a handler's `source<str>` is an `http.Answer`'s
  `source<str|bytes>` body. Both ends can be shared and closed, and close
  the same channel. The type `chan<T>` is removed, with the bare `chan`,
  which accepted a send of any value into a typed channel: the bare `source`
  gives `any|nil`, and the bare `sink` can only be closed. `match` tests
  `sink` and `source`. `slug.io.stdin.readLines`, `slug.os.signal.notify`,
  `slug.io.fs.ready`, and `slug.net.tcp.chunks` give sources; a `foreign`
  function that publishes, and a native `producer` argument, take a
  `sink<T>`. A `select` send case now checks its value against the sink's
  type, which it did not. `.cslug` moves to format 3
  ([trusted types are proven or checked](docs/decisions/2026-12-07-trusted-types-proven-or-checked.md)).
- **Breaking:** `as` converts only to a type a run-time check can establish:
  a conversion to a type that holds a type parameter, as `data as list<T>`,
  is the compile error `uncheckable_conversion`, as no check can see an
  erased type parameter; a function body giving back a value of type
  `any|nil` as a `T` is a type mismatch. `slug.test.assertType<T>(value)` is
  removed: write `value as T` with the concrete type. `slug.db.sqlite.query`
  and `slug.db.sqlite.statement.query` return `list<sqlite.Row>`: convert the
  rows where they are used, `sqlite.query(db, sql) as list<{id: num}>`,
  which checks each.
- **Breaking:** a call through a value of a function type gives exactly its
  type's parameters, positionally. One with another number of arguments, or
  a named argument, is a compile error saying so, as ``"`f` is a fn<num,
  num>, which takes 1 argument, but this call gives 2"``. It was left to run
  time: a call whose result was used reported the misleading "what `f`
  returns has no type", and one whose result was discarded compiled and
  failed with `arity` when it ran, or ran when the function held accepted
  more.
- **Breaking:** an `import` whose module names are not all string literals
  names the exports it uses as a record type, `import<{map: fn<list<num>,
  list<num>, fn<num, num>>}>(prefix + "std")`, and its value is of that
  type, holding those exports only. When it runs, before any of its modules'
  code does, the host checks the modules' exports' static types against it,
  a declared function through its signatures; one that does not fit is an
  `annotation_mismatch` at the import. Its functions are then proven, where
  a member converted with `as` was checked only to be a function. A computed
  import without one, which was a `map<str, any|nil>`, is the compile error
  `untyped_import`. With its names written out, `import<I>(...)` is checked
  when it compiles. A host running `.cslug` artifacts, which has no modules'
  types, rejects a computed interface import with a module error
  ([computed imports are checked against an interface](docs/decisions/2026-12-06-interface-checked-computed-imports.md)).
  The agent evaluation's review fixture 05 is the one source changed.
- **Breaking:** `.cslug` artifacts are format version 2: each function
  records its annotated result's signature. Version-1 artifacts are
  rejected; compile them again from source.
- A clutch's `clutch.toml` can state its `name` (which must match its
  directory), its `version` (`MAJOR.MINOR.PATCH`), and `requires-slug`, the
  lowest Slug it runs on; an older Slug reports an error naming both
  versions. `[programs]` names the modules a clutch can run, with
  `default-program` choosing one when there are several. The standard
  clutches carry Slug's version. First step of
  [clutch archives and programs](docs/decisions/2026-12-08-clutch-archives-and-programs.md).
- A clutch can be a zip archive, `<name>-<version>.clutch`, wherever a
  clutch directory is accepted, as in a repository's `manifest.toml`. The
  loader checks the whole archive when it indexes it (names, links,
  encryption, sizes, and limits of 16 MiB a member, 10,000 members, and
  256 MiB in all), and names a module in one `<archive>!/<member>`. A
  module in an archive imports by identity only. Native clutches cannot be
  archives yet.
- `slug app.clutch[:program] [arguments...]` runs a program of a clutch
  directory or archive, the default one when none is named. The clutch
  layers over the installed ones, in place of an installed clutch of its
  name; imports find only the library and clutches; configuration adds the
  clutch's own `slug.toml` under the working directory's project.
- `slug pack app.clutch [output-directory]` packs a clutch directory as
  `<name>-<version>.clutch`, the same bytes for the same files, with a
  `#!/usr/bin/env slug` line and the executable bit when it has programs.
  It compiles every module from the archive it wrote, so a relative import
  fails there, and leaves nothing behind when packing fails.
- `slug pack` packs a project in the standard layout too: its
  `project.toml` gives its `name` and `version`, every `.slug` file under
  `src/` becomes a module, and `src/main.slug` becomes its program unless
  it lists others. `slug.toml` and `assets/` go in; `tests/` stay out.
- `slug path/to/project[:program]` runs a project's program from source,
  with the program's module as its entry module, as its packed archive
  would.
- The module `main` is private to its clutch: no repository indexes it,
  and only its own clutch's modules and the entry program import it, so
  every app can have one.
- Calls through a value of a function type check no result and enter past
  the function's entry checks, as a direct call does; receives and
  `await`s check nothing; generic calls check no result. Every such value
  is proven, so the parametricity analysis, which let function literals
  given to `map` and its kin skip their entry checks, is gone, and with it
  `CallPositionalResult` and chunk result signatures.
- A declared function named where a function type is expected fits it
  through its signature: generic ones are instantiated, a trailing defaulted
  parameter may be left out, and a rest parameter takes what is left. `val
  h:fn<num, num> = ident`, for `ident = fn<T>(x:T):T`, and `apply(std.map)`,
  for an `apply` taking a `fn<list<num>, list<num>, fn<num, num>>`, were
  rejected; a binding so declared is called as its annotation says
  ([declared functions fit function types](docs/decisions/2026-12-06-declared-functions-fit-function-types.md)).
- A generic call whose argument holds a function value checks its result
  only when the callee could call such a function for a value of a type
  parameter: when its parameters give a function type, or a generic struct
  or enum, a type parameter. `must(owner.find(name))` in `tiny-interpreter`
  no longer deep-checks the `[Value]` it returns. A function held in a
  generic struct's field or an enum case's, as `get: fn<T>` in a
  `Box<num>`, now counts as one: `open(b)` for a generic `open` that calls
  `b.get()` let a converted function's `str` into a `num` unchecked.
  `tiny-interpreter` takes 0.85x as long (7 padded PGO rounds against
  `d1d73dfd`; tuned 0.98x, hold-outs 1.00x), 0.66x of `ac94de41` with
  function signatures deciding result checks.
- A call through a function value skips its result's check when the
  function called is a literal whose result annotation is the type the call
  checks: the function returns only such values. The interpreter and native
  code both skip it, and nothing a program sees changes
  ([function signatures decide result checks](docs/decisions/2026-12-06-function-signatures-decide-result-checks.md)).
  `tiny-interpreter`, whose scopes' `find` returned a deeply checked
  `[Value]|nil` about 465,000 times a run, takes 0.78x as long (7 padded
  PGO rounds against `ac94de41`; tuned 0.99x, hold-outs 1.00x, the rest
  inside their spread).

## 0.6.0 (2026-12-06)

- **Breaking:** a generic call whose arguments leave a type parameter of its
  result open, as `chan(1)` leaves `chan`'s `T`, is an `untyped_value` error
  at the call, which asks for its type argument, `chan<num>(1)`, or an
  annotation where its result goes. The error was reported at the binding
  the result reached, or for `channel.recv(chan(1))` at `channel.recv`, as
  if the callee had no type; and an unused `val c = chan(1)` compiled. A
  discarded call's result still needs no type. Seven channels in the
  repository's Slug sources are annotated, and in the Rust tests' programs
  channels and the rows of SQLite queries, which were passed only where any
  value is taken.
- **Breaking:** a `recur` argument must be of its parameter's type, as a
  call's must: `recur("x")` for a `num` parameter is a compile error, where
  it failed when it ran. A literal argument is what its parameter wants of
  it, so a tagged record passed to a recursive union is proven and not
  checked again (the switch to strict typing, step 3, with its
  documentation).
- **Breaking:** a value of type `any` is narrowed before it is passed as an
  argument, as before it is bound or returned (the switch to strict typing,
  step 2): `f(v)` with `v:any` and `f` taking a `num` is a compile error,
  where it was checked when it ran, and a generic call infers `any` for a
  type parameter given one, so `val n:num = id(v)` is an error too, where it
  ran and held a string. An unannotated declaration from an empty literal,
  `var seen = []`, is an `untyped_value` error that asks for the element
  type, `var seen:list<num> = []`: nothing after it gave it one, so what was
  read from it had no type. `{}` is a record only of fields that may be
  `nil`, so `f({})` where `f` takes `{x: num}` is a compile error, where it
  failed when it ran. A type argument no field of a construction determines
  is `never`, so `Result.Ok {value: 1}` is proven a `Result<num, str>`. An
  empty literal is proven of any list or map type wanted of it, so it, and
  a case or generic struct construction, is no longer checked when it runs;
  across the repository, what is still checked is a function's parameters on
  entry, a call's result through a function value, a `foreign` function's
  result, a conversion, and a `cfg` read.
- **Breaking:** Slug is strictly typed, and only that
  ([strict typing only](docs/decisions/2026-11-28-strict-typing-only.md),
  step 4, the switch). What the strict typing preview, `SLUG_STRICT=1`,
  rejected is now a compile error everywhere: a parameter neither annotated
  nor inferred from its uses (`untyped_parameter`), a value of no type
  (`untyped_value`), and an operation on `any` before it is narrowed
  (`unnarrowed_any`). A bare collection annotation, `list` or `map`, holds
  values of any type, `any|nil`. `SLUG_STRICT` and `SLUG_STRICT_REPORT` are
  gone, and the tests of gradual typing itself with them; the gradual
  machinery in the checker follows. The eval harness's `strict` arm keeps
  its prompt but no longer sets anything.
- **Breaking:** `copy` is removed. `value copy { field: new }` is now the
  compile error `removed_syntax`, whose fix rewrites it as
  `value + { field: new }`, adding parentheses where `+` groups differently,
  as `(p + { x: 1 }).x` for `p copy { x: 1 }.x`. `copy` stays reserved for
  now. A merge whose keys are known only when it runs, `r + {[k]: v}` or
  `r + changes`, is now allowed on a record type: a map gains a key it lacks
  and a struct fails on one. Every `copy` in the repository's Slug sources,
  tests and docs is rewritten.

- A recursive function's result is inferred: the paths that do not recurse
  give a first result, and the body is checked again assuming its calls to
  itself give that, until it gives no more than it assumes.
  `val fact = fn(n) { if (n < 2) { 1 } else { n * fact(n - 1) } }` is a
  `fn<num, num>` where it was an `untyped_value` error asking for `:num`.
- A `match` case's guard constrains a parameter on the paths of the cases
  after it when the case's patterns match any value: in
  `fn(n) match { _ if n < 2 => n; _ => n - 1 }`, `n` is a `num`, where it was
  an `untyped_parameter` error.
- The language specification and agent guide say that a function literal
  given where a function type is expected, as `each(entries, fn(entry) {...})`,
  takes its parameters' types from it; the specification said callers never
  contribute to a parameter's type, and agents annotated such parameters.

- An unavailable import no longer hides unrelated strict typing errors.
  Executing the import still reports the original module failure.
- If initialization fails in an import cycle, existing live exports are
  cleared and update when the module is retried, in source and compiled
  programs.

- Every `|` written between a match case's patterns, as other languages
  write alternatives, is reported by one `expected_syntax` diagnostic at the
  first, whose fix replaces each with the `,` Slug uses: the parse reads
  them as `,` and goes on. An agent in the first pilot after the switch met
  them one run at a time.
- A string concatenation takes a value of type `any` as its right operand,
  as it takes every value: `"" + value` is no longer `unnarrowed_any`. The
  message for another operation names its operator, as "this `*` operation".
- The agent guide says that `true` and `false`, like numbers, are map keys of
  their own type, where it said bare keys are strings, which led an agent to
  write a keyword table as `{true: true, false: true}`.

- The typed halves of the in-place update tests, whose gradual halves went
  with the switch, are tests of their own: a bytes, captured, module, and
  module field variable keep value semantics, and an update that fails, by a
  byte out of range, a field the struct lacks, or an operand that throws,
  leaves the variable as it was.

- A generic call's mismatch names a type parameter nothing determined, as
  `expected list<T>`, where it showed `list<unknown>`, and its hint to
  narrow a value of `any` shows `num` in its place, as `value as list<num>`.
  A read of a struct field declared with neither an annotation nor a default
  asks for its annotation in the schema, where it said the value did not
  list the field.
- The specification, the language guides, and the agent guides describe
  strict typing only: the inferred overload alternatives and what "remains
  dynamic" go, and the agent guides say what strict typing asks and how to
  fix its errors. The untyped `n-body` and `spectral-norm` benchmarks, which
  were identical to `typed-n-body` and `typed-spectral-norm`, are removed.

- The gradual machinery goes (the switch to strict typing, step 2): the
  checker's gradual branches, and inferred overload alternatives, the
  correlated schemes a function whose body applies `+`, `-`, or `*` to two
  untyped parameters had for each kind of operand, which strict typing
  rejects as untyped. Inference of a parameter's one type from its uses,
  as `fn(x) { x / 2 }`, and of `nil` from a test against it, stays.
- Updated the TextMate bundle for expression interpolation (including nested
  strings and braces), `fork`, `as`, `task var`, `??`, `???`, and the `\b`
  and `\f` string escapes.

- Releases: the archive now includes `agent-docs/`, the documentation package
  to copy into a Slug application for its agents. Its docs now write the
  runner as `slug`, the path an application records, and give both a release
  installation's `<home>/bin/slug` and a source checkout's
  `$SLUG_HOME/target/release/slug`; they named only the latter.

- `value + {field: v}` now sets a struct's fields wherever `copy` does, as a
  first step to removing `copy`. On a value known to be a `struct<P>`, `+` was
  rejected (``operator `+` does not accept struct<P> and {...}``); it now gets
  `copy`'s checks and messages: an unknown field, a field's type (with a
  generic schema's arguments), and a repeated key. A merge with keys known only
  when it runs, as `p + {[k]: v}` or `p + changes`, needs string keys, which
  the copy checks against the schema. A literal of string keys compiles to the
  copy itself, without building the map, so `p = p + {hp: 2}` runs as fast as
  `copy` (it was about 1.5x slower); added to a value that is neither a struct
  nor a map, the literal is added as before.

## 0.5.0 (2026-11-28)

- Releases: pushing a `v<version>` tag builds profile-guided CLI archives for
  macOS (aarch64), Linux (x86_64), and Windows (x86_64), checks each unpacked
  archive as an installation, and drafts a GitHub release with checksums and
  the changelog section as notes. An installed `slug` finds its library and
  clutches beside its `bin/` when `$SLUG_HOME` is unset, and `slug --version`
  names a release build's commit and CI build number. Every crate now takes
  its version from `[workspace.package]`.

- A type named through an import that has no types, such as `sqlite.Database`
  when `slug.db.sqlite` cannot load its native library on this platform, now
  says why: the module cannot be loaded (with its load error), does not
  compile (with its compile error), or imports the module being compiled.
  Named in a function body, such a type reported ``type prefix `sqlite` is not
  a module binding`` instead.

- `slug.io.fs` adds native macOS directory watching with recursive subscriptions,
  subtree exclusions, selectable readiness, bounded invalidation batches,
  explicit rescan on event loss, and idempotent cancellation. Other platforms
  return a checked unsupported-watch error.
  Fixed a type-checker panic when a named argument skips an earlier defaulted
  parameter, such as `fs.watch(".", exclude = ["dist"])`.

- `slug.text.markdown` adds a fully parsed typed document tree with original
  source spans, resolved reference links, post-order transformations, safe
  document rendering, plain-text extraction, and application-assigned heading
  IDs. Constructed and transformed trees have structural and resource checks;
  the existing `toHtml` API keeps its output and defaults.

- `slug.std` adds `hasKey(m, k)` to distinguish missing map keys from keys
  holding `nil`, and `sort(xs, less)` for stable sorting with a boolean
  comparator. Sorting preserves the input and its element type.

- Added the installed `slug.test.runner` application runner for `@test` and
  `@testWith`: it continues after failures, reports failures and errors with
  totals, rejects empty suites and malformed tags, and returns a process status
  for the application test entry. The clutch `slug test` tool is unchanged.

- Added a draft copyable Slug application agent package under `agent-docs/`,
  with an `AGENTS.md` template, language guidance, hand-maintained core and
  desktop API references, runnable examples for entrypoints, modules, `@test`
  and `@testWith` tests, configuration, and file cleanup, plus troubleshooting
  tables. Agents use the existing
  `$SLUG_HOME/target/release/slug`; runtime downloads, builds, substitutions,
  and native clutch staging require explicit user confirmation.

- `slug.fmt.json`'s `parse` and `parseStrict` return the new `Json` type,
  `nil|bool|num|str|list<Json>|map<str, Json>`, exported from the module.
  Code that uses a parsed document as a map or list must narrow it first,
  as with `match json.parse(text) { m: map => m }`. A list literal that ends
  an `if` or `match` branch is now the tuple an annotation expects. A call to
  a function declared later in its module or block takes the function's
  annotated result, `val [a, b] = pair` gives `a` and `b` their types, and
  an empty `[]` or `{}` in a tuple is of the element type expected, so fewer
  values need checking when the program runs.

- More of `slug.core` is typed. `slug.test` exports `Failure`, what `check`
  and `runTest` return, and its assertions say what they take and return.
  `slug.random` exports `Generator`, the record of functions `generator`
  returns: a program that annotated a generator `map` should say
  `random.Generator`, since a record type is not a `map`. `slug.std`'s `get`,
  `put`, and `remove` keep a map's key and value types, and
  `signal.notify` takes a `list<str>`.
- A function literal given to `map`, `filter`, `reduce`, or another generic
  function that only ever passes it what its own arguments and results give
  no longer checks its parameters when its other arguments are proven, so
  `reduce(xs, state, fn(s, x) { ... })` over typed state is not checked on
  each element.
- `m[k]` is one of `m`'s values, not `V|nil`, when `k` is one of `m`'s keys:
  a closure's parameter over `keys(m)`, as `filter(keys(m), fn(k) { m[k] >
  1 })`, or an element of a `val` bound to `keys(m)`.
- Crawl's region, empire, lore, and world state are typed: `region` exports
  `Counts` and `Visit`, `empire` exports `Empire`, `Faction`, `War`, `Land`,
  and narrower `Factions`, `Held`, and `Territories`, and `game` exports
  `World`. `rng.within` returns its body's type.
- The rest of Crawl is typed. `level` exports `Chunk`, with its `Room`s,
  `Thing`s (an `Item` lying at a `Spot`), `Monster`s, and the `Character`s,
  `Walls`, `Place`, and `Grave`s settlements and the engine add, and
  `typeOf(item)`, an item's type index; `town` exports `Settlement`; `empire`
  exports `Bounty`; and `game` exports `Player`, `Entry`, `Menu`, `Known`,
  `Game`, `Snapshot`, `Changes`, `Found`, `Action`, and `Options`, with
  `current`, `snapshot`, `changes`, `playerOf`, `here`, `menu`, `tick`, and
  the rest saying what they take and give. `load` takes `any`, since a
  snapshot may be from before settlements or empires. `changes` gives
  players with their memories empty, which `store.read` fills, rather than
  without them. Typed Crawl runs as fast as untyped.
- A list literal where a list of tuples is expected, or appended or
  prepended to one, is that list: `[[1, 2]]` for a `list<[num, num]>`, and
  `pairs :+ [x, y]` keeps a `list<[num, num]>`. So are a map literal's values
  where a map of tuples is expected or added to one, and a tuple field's new
  value in a `copy`. An empty `[]` or `{}` is one of any list or map type
  expected of it, and `xs ?? []` for a `list<T>|nil` is a `list<T>`; none of
  these is checked when the program runs.
- A fold from an empty start, as `reduce(xs, [], fn(acc, x) { acc :+ x })`
  or `reduce(ks, {}, fn(m, k) { m + {[k]: v} })`, has the type its function
  literal builds rather than a bare `list` or `map`, so a typed result is not
  checked on each return. A named function given to `map`, `filter`,
  `reduce`, or another parametric function in place of a literal, as
  `reduce(xs, start, step)`, is called past its checks when its other
  arguments are proven, as a literal would be. A `val` holding a `var`'s map
  ranges over its keys, as `filter(keys(m), fn(k) { m[k] ... })` does.
  Crawl's hot folds start from `[]` and `{}` again, and pass `insert` and
  `item` by name.
- A field of a binding annotated with a record type is of the field's
  declared type, not of the literal the binding was declared from: `val m =
  d.m` for `var d:D = {m: {}}` reads `D`'s field type, where it read a bare
  `map`.
  A record literal checked against a record type refines its fields, so an
  empty `{}` or a list literal in one is of the field's type.
- Under strict typing (`SLUG_STRICT=1`), what a `defer onerror(name)`
  handler binds is of type `any|nil`, as anything can be thrown, and is
  narrowed by matching its shape; it was unknown, so reading `name.type`
  passed unchecked. Under gradual typing it stays unknown, and no longer
  resolves to an outer binding of the same name. An annotated binding, as
  `onerror(e:str)`, is a parse error saying to match instead. A bare kind
  case binds the strict meaning of the kind, as `xs:list` a
  `list<any|nil>`, so a block arm reading it no longer leaves the `match`
  untyped. What a list or map pattern binds of an `any|nil` value, as
  `{msg: m}` of a caught error, is `any|nil`, where it was unknown and went
  unchecked.
- Every Rust test passes under strict typing (`SLUG_STRICT=1`) as under
  gradual typing. Tests of gradual typing itself begin `gradual_only!()`;
  tests of a runtime check reach it through a conversion, as a native
  function converted to a looser type, which the host then checks; the
  frontend's unit tests compile with the desktop builtin contract; and
  loader tests compile their programs through the loader, so imports have
  types.
- The strict report surveys as deep as a source nests, growing its stack as
  the checker does: a deeply nested expression overflowed it and aborted
  the compiler under `SLUG_STRICT=1`.
- Under strict typing the strict report no longer asks a type of a value a
  conversion gives one, `host() as chan<num>`, nor of a call whose result
  is discarded, as a statement; and a field read of a union of a map, a
  record, or a struct, `m.x` of a `map<str, str>|struct<Point>`, is any of
  their types for it, where a struct member had none.
- A call of a function converted with `as`, as `(f as fn<num, num>)(1)`,
  checked its result against the function type, and so always failed: it
  is checked against the function's result type. `as struct<Error>`
  rejected the builtin `Error`, whose schema the runtime defines rather
  than the builtin contract's declaration: a check finds the builtin
  contract's schemas by name.
- Under strict typing, what the strict report rejects is reported once the
  program otherwise compiles, so an unknown name is reported as one rather
  than as a value of no type; and an import that cannot be loaded, or does
  not compile, fails when it is loaded with its own error as the cause, as
  without strict typing, rather than as a module with no types.
- Every CLI test passes under strict typing, as under gradual typing.
- Typing the Rust tests' programs for strict typing found six checker
  gaps, now fixed: a `map<any, V>` read by a key of type `any` gives
  `V|nil` (it had no type); `{...}` covers every map and `{}` only the
  empty one, in match coverage; positional arguments past the fixed
  parameters, before a spread, fill the variadic parameter, as
  `log("tag:", ...values)`; a list given by name to a variadic parameter,
  `collect(rest = [2, 3])`, is checked by its elements; a module function
  that shadows an implicit builtin, as `println`, is not what code before
  its declaration names, as it is not when it runs; and `???` is of type
  `never`, as it always throws.
- The CLI tests' programs are being typed for strict typing. A test of
  gradual typing itself, as of an untyped parameter's inferred type, begins
  `gradual_only!()`, which ends it under `SLUG_STRICT=1`; the switch to
  strict typing deletes them. `types_and_values`, `patterns_and_cleanup`,
  and `language_core` pass under strict typing.
- The ESP32-S3 firmware programs, `blink.slug` and `tasks.slug`, are typed,
  so every Slug file in the repository but the fixtures meant to fail now
  compiles under strict typing.
- Under strict typing a module used as a value, an import binding or a
  static `import(...)` call, as a fork's result or a `var`'s, is the map
  of its exports, `map<str, any|nil>`, read by key, as a computed import
  is. It had no type.
- The conformance corpus is typed, and the fixture runner passes
  `SLUG_STRICT` to the programs it runs, which it cleared with the rest of
  its environment, so the corpus can be run under strict typing: every
  fixture conforms under it. A fixture that tested a bound's entry check
  through an unproven argument now calls through a function converted to
  a looser type.
- Struct types may be recursive: a schema declared by name is known
  throughout its module or block, so a field may name its own schema, as
  `next:struct<Node>|nil`, or one declared after it through an alias, as
  `type Tree = struct<Leaf>|struct<Pair>` with `Pair`'s fields of `Tree`.
  Both were `struct type argument ... must resolve to a schema binding`.
- A struct's field patterns count towards a match's coverage, as a record
  type's do: `{value}: struct<Num>` covers `struct<Num>`, as a struct has
  every field its schema declares.
- A list literal assigned to a variable is the tuple its type asks for, as
  in its declaration: `target = [x, y]` for a `target:[num, num]|nil`. It
  was a `list<num>`, which the tuple type rejected.
- The source benchmarks are typed, so every workload runs under strict
  typing with its expected output. The Invaders, Tiny, and HTTP workloads'
  modules are refreshed from the eval references they copy, which have
  since been typed, and Crawl-game's engine, an agent's map-based solution,
  keeps its state in record types. `n-body` and `spectral-norm` are now the
  same programs as `typed-n-body` and `typed-spectral-norm`.
- `slug.test.runner`'s `run` takes its discovery callback as `fn<list, str>`,
  checking each declaration it gives as a `Declaration`, where it took
  `fn<list<Declaration>, str>`: the documented callback,
  `fn(name:str):list { describe(name) }`, gives a `list<any|nil>` under
  strict typing, which that type did not accept.
- Every clutch test suite is typed, so all of them pass under strict typing
  (`SLUG_STRICT=1`) as under gradual typing. Tests read errors by their shape
  (`assertThrows(work, "random.range")`, or a match), annotate their
  helpers' callbacks, as `fn<any|nil, str>`, and reach what strict typing
  rejects at compile time, a mistyped argument or handler result, through a
  computed import or a conversion, so the runtime checks they test still run.
- **Breaking:** `slug.net.http`'s `Answer` body is
  `str|bytes|chan<str|bytes>|nil`, where it was a bare `chan`, which strict
  typing reads as `chan<any|nil>`. As channels are invariant, a streaming
  handler's channel is declared `chan<str|bytes>`; Crawl's event streams
  are, so its web module compiles under strict typing.
- Modules in an import cycle have types: a module checked while another in
  its cycle is being checked sees that one's interface, its types, schemas,
  and foreign functions, and its other exports by their annotations, where
  it saw no types at all. `slug.db.sqlite` and `slug.db.sqlite.statement`
  import each other, so their importers, as Crawl's store, now compile under
  strict typing. A module function now replaces an implicit builtin of the
  same name, as `close`, for calls before its declaration too.
- A spread into a variadic parameter after the fixed arguments, as
  `statement.query(prepared, ...parameters)`, binds the list's element type
  to the parameter, so a generic result is inferred from it; it was unknown.
- Markdown's `fail` and `limit`, the sort test's failing comparator, and the
  jobs reference's `invalid` declare their result `never`.
- `never` is a type annotation: the result of a function that does not
  return, as one that always throws, `fn(msg:str):never { throw ... }`. Its
  body must not complete or `return`, and a call to it ends its block as
  `throw` does, narrowing what follows. Its runtime check rejects every
  value, so untyped code returning through it throws `annotation_mismatch`.
- In an `onerror` handler, a non-exhaustive match over what it caught, as
  `match err { ... }` or `match err.type { ... }`, suggests ending with
  `_ => throw err`, rethrowing the errors the handler does not handle,
  rather than `_ => nil`, which would recover from them.
- The specification, `match-and-destructuring.md`'s new Coverage section,
  and the agent guide's language and troubleshooting pages say that every
  match is exhaustive, what covers a list, tuple, or record, and to end an
  `onerror` handler's match with `_ => throw error`.
- **Breaking:** a match no case of which matches throws the runtime error
  `match` ("no case of this match matched the value"), as a destructuring
  that does not match does, rather than giving `nil`
  ([exhaustive matches](docs/decisions/2026-12-04-exhaustive-matches.md),
  step 3). Checked matches cover every value; this is reached only by a
  subject of unknown type in gradual code, or a value that broke its type.
  `MatchFailure` carries which failure it is; existing bytecode's is a
  destructuring's.
- **Breaking:** every match must be exhaustive, whatever its subject's type
  ([exhaustive matches](docs/decisions/2026-12-04-exhaustive-matches.md),
  step 2). A match over a list, map, record, or `any|nil` that leaves
  values uncovered is `non_exhaustive_match` ("no case matches some values
  of ..."), with a suggestion to end it with `_ => nil`, which gives `nil`
  for the rest as such a match did. A subject of unknown type, in gradual
  code, is exempt until it has a type. A list literal subject, including a
  function's `match` body over its arguments, is covered as the tuple it
  is, and a subjectless match a value is piped to takes that value's type.
  Crawl's `choose` and the Crawl reference's `paginate` give pairs, typed
  as such, where they gave lists.
- Match coverage understands list, tuple, record, and literal patterns
  ([exhaustive matches](docs/decisions/2026-12-04-exhaustive-matches.md),
  step 1): `[]` and `[h, ...t]` cover a list, bindings of each element a
  tuple, `[true, _]` and `[false, _]` a pair of booleans, and map patterns
  of each field's values a record type. A case that earlier cases cover
  this way is `unreachable_match_case` ("earlier cases match every value it
  does"), and a closed match covered this way is exhaustive. A map pattern
  never covers a `map<K, V>` or `any|nil`, and a value of `any` or of a type
  parameter may be of each type a case names. Exhaustiveness is still
  required only of closed subject types for now.
- Under strict typing, a `match` or `if` whose branches give an empty
  literal's bare `list` or `map` beside the same kind of known contents is
  of that kind of known contents, as `[]` is too; the union kept the bare
  kind, which sorts first, so such a `match` with a case that throws was
  reported as having no type. A typed binding inside a pattern, as
  `{data: d:map}`, binds the strict meaning of its kind.
- `struct<m.S>` for a module `m` that does not compile says why, as other
  types of such a module do, rather than that `m.S` must resolve to a
  schema binding.
- Strict typing errors land where they arise: an import of a module that
  does not compile is reported where it is imported, with that module's
  error, rather than at what the importer uses of it; a module member and
  an operator are named as written; and a mismatch whose value is of any
  type says how to narrow it.
- A computed import, as `import(prefix + "std")`, is a `map<str, any|nil>`,
  whose members are converted with `as` where they are used, rather than
  of unknown type. The evaluation's dynamic import review fixture converts
  the `map` it imports so.
- Colony's workspace and the review fixtures, which agents are given, are
  strictly typed; colony's cases regenerate unchanged from its workspace.
- A bare kind case in a `match`, as `l:list`, binds what of the subject is
  of that kind, as a `Value`'s `list<Value>`, rather than a list of
  anything, through recursive types too. Crawl's store reads the stored
  world's seed as the number it is.
- Bounded generics: a function's type parameter may be bounded by a record
  type, `fn<T:{x: num}>(p:T):T { p + {x: p.x + 1} }`, so the function reads
  and sets the fields the bound lists and gives its caller back the caller's
  own record type. Bound fields are invariant, a literal argument's field
  types are widened, and a bounded parameter is checked against its bound on
  entry. Crawl's empire leads its sieges and wars with one `withLeader`, and
  the markdown specification runner indexes its examples with one
  `byExample`.
- `cfg(key, fallback)` is of its fallback's type, widened as a `var`'s first
  value is, and a configured value of another type throws
  `annotation_mismatch` where it is read.
- A function type conforms to another when its result is narrower and its
  parameters wider: a handler `fn(request) { "ok" }` serves as a `fn<any|nil,
  Request>`.
- The checker narrows the cases after a bare kind case, `l:list`, types a
  record pattern's bindings when its subject's union has members that are
  not records, accepts an alias cycle guarded anywhere along it, and reads a
  field of a union with a recursive member.
- Checking mutually recursive types is fast: a recursive type shares its
  body, unfolding it copies only the paths to its recursion, and each
  unfolding is computed once. The tiny evaluation's interpreter, whose
  syntax tree and values are mutually recursive, checks in 0.28s rather
  than 7.2s.
- Strict typing migration, the evaluation's references and task solutions:
  1,285 findings to 108, all in what agents are given, which is unchanged.
- `slug.std`'s `filter` and `find` narrow by their predicate: when its body
  narrows its parameter, as a tag test does, `filter(events, fn(e) { e.kind
  == "war" })` is a list of the union's `"war"` members, and `find` gives one
  or `nil`. Crawl's tests no longer convert such filters with `as`.
- Strict typing migration, the test suites: Crawl's, `slug.core`'s, and
  `slug.text.markdown`'s tests read state through their types, not `any`,
  converting data from outside the type system with `as`. A literal-key read
  of a declared map, `m["a"]`, is now of the map's value type rather than
  unknown, and the strict report no longer counts an enum read through a
  module, `store.StoreError`, as unknown.
- `value as Type`, a checked conversion: it gives the value as the type when
  it is one, checked deeply, and throws `annotation_mismatch` naming the part
  that differs otherwise; where the type names the function's type
  parameters, its caller checks the result. `as` is reserved, so the colony
  evaluation's helper of that name is now `asAnt`. It replaces the private
  conversion helpers at the SQLite, fs, and Crawl store and generator
  boundaries, and `slug.test.assertType` is `value as T`.
- Strict typing migration, the larger libraries: `slug.text.markdown`,
  Crawl's modules, and `slug.net.http`'s internals report nothing, from 134,
  168, and 40 findings.
  - `slug.text.markdown`'s parsers keep one node type, `inline.Raw`, a
    block's or an inline's fields, and its block parser a `Block` record;
    a reference definition is a `Reference`. Its options are records,
    `HtmlOptions`, `DocumentOptions`, and `RenderOptions`: an unknown one no
    longer compiles, and an option given as `nil` is its default.
  - Crawl's `game.load` takes a `Saved` snapshot, whose world may predate
    settlements or empires, and `store.read` gives one, checked as it is
    read; `web.serve` takes `ServeOptions`, and the empire's peoples, lands,
    and fallen settlements are typed.
  - `slug.net.http` types its connection reader, a request's body source,
    and `multipart`'s parts, `Part` and `Parts`; `Request` lists the
    `bodySource` a served request has.
  - The checker found on the way: a call of a function-valued field or of a
    call's result, as `g.state()` or `drawing().below(n)`, is of the
    function's result, where it was unknown; a spread call of one signature
    is of its result when that names no type parameter; `return` is `never`
    where it is written, as `throw` is, so `match x { nil => return y; v =>
    v }` is not `nil`; a union of map literals merges with another literal
    member by member; and destructuring a module's type that is not a value,
    as `val {Reference} = import(...)`, is a compile error, where it failed
    when it ran.
- Language gaps the migration found, filled:
  - A binding or wildcard inside a list or map pattern may name a type, as
    `[true, c: str]` or `{n: n: num}`: it matches only a value of that
    type, and binds it as that type, in match cases and destructuring.
  - A whole number is a literal type, as `0` or `-1`, as a string is:
    `[0, str]|[1]` narrows and is exhaustive by its numeric tag. Amended in
    the literal types decision record.
  - A constant index into a union of tuples, as `r[0]`, is one of their
    elements there, so `match r[0] { ... }` narrows `r` by string or
    number tags.
  - `describe` is typed: its declarations are records of `name`,
    `exported`, `mutable`, `task`, `documentation`, `tags`, and `value`.
    The test runners use it, and `slug.test.runner` exports `Declaration`
    and `Tag`.
  - `main(args:list<str>)` is an entrypoint, as `main(args:list)` is.
  - `slug.io.fs` types its I/O thread's replies by their status tags, each
    checked when it arrives, and the loader reads a union inside a foreign
    parameter's type, as `chan<list<any|nil>>`, as one member.
- Strict typing migration, first batch (the core library and the small
  clutches):
  - A `select` is typed: a receive from a `chan<T>` gives `T|nil`, an
    `await` of a `task<T>` its `T`, a send, a timer, and the default `nil`,
    and a function literal handler takes the case's value as its
    parameter. Before, every `select` was unknown. A case that typed code
    made unreachable, as a `_` after a typed match, is now reported.
  - A foreign function with `out` parameters may declare its result as the
    tuple of its values, as `[bool, str|nil]` for `(i64 code, out str
    character) -> bool`; the loader checks it against the manifest, and the
    core library, `slug.crypto`, `slug.db.sqlite`, `slug.io.fs`,
    `slug.net.tcp`, and `slug.random.secure` declare theirs so.
  - An inner function without type parameters of its own may name its
    enclosing function's, as `fn(i:num, ys:list<T>)` inside `fn<T>`: there
    `T` is the enclosing function's, a fixed type.
  - `m - k` takes a key of a `map<K, V>`'s own key type, so `slug.std`'s
    `remove` takes `k:K`.
  - `slug.fmt.json` exports `Options`, what `parse` and `parseStrict` take:
    an unknown option is now a compile error, where it threw `json.options`.
  - `sqlite.prepare` of SQL that holds no statement, only whitespace or
    comments, throws `sqlite.error`; it returned `nil` as a statement.
  - `slug.arcade` exports `Options`, what `open` takes.
- Typed boundaries for HTTP, SQLite, and Mustache:
  - `slug.net.http` exports `Response`, a string or an `Answer` of status,
    headers, and body; `Handler`, what `serve` calls and `router` builds;
    and `Route`. `Request` lists `body`, for requests built by hand. A
    handler's request is a `Request`, so a handler that annotates it `map`
    no longer compiles: annotate it `http.Request`. `router` takes its
    request as a `Request`, which a merge can set `params` on.
  - `slug.db.sqlite`'s `query`, and its statement's, are generic in the row
    type: the caller gives it, as `val rows:list<{id: num}> =
    sqlite.query(db, sql)` or `sqlite.query<{id: num}>(db, sql)`, and the
    rows are checked against it when they arrive. `Value` and `Row` are
    exported, for a column and a row of any columns.
  - `slug.text.mustache` exports `Template`, what `parse` returns; its
    tokens and nodes are tagged unions, and `render` takes data of any
    value, reading it by matching, so a typed view model is not checked
    against a recursive type on every render.
- A generic function whose result is made by an unproven generic call, as
  `fn<T>(...):list<T> { cast(data) }`, now has an unproven result too, so
  its callers check it; before, a value of the wrong type passed through.
- `xs :+ v` keeps the list's element type when the elements accept `v`, as
  any value for a `list<any|nil>`, rather than giving a bare `list`; the
  strict report no longer counts the value `:+` and `+:` store as an
  operation on `any`.
- Crawl's empire events are typed: a chronicle or annals entry is an
  `empire.Event`, a union of seventeen record types by `kind`, and a
  player's deed by `deed` too. `note` and `record` take whole events with
  their step, `clause` and lore read each kind's fields in its case, and a
  saved world is checked event by event when it loads. Events saved as
  text, from before events were data, are no longer told.
- `+` merges into a union of record types member by member, when every
  member lists the keys set.
- The last case of a match over a tag narrows to the one member left;
  before, a lone member was not a union, and the case kept the type the
  match began with.
- Checking types with large unions is faster: a union with nothing to
  substitute, widen, or resolve in it is kept as it is rather than rebuilt,
  members with different tags skip the test of whether one covers the
  other, and union members' sort keys are computed once.
- A match over a union of tagged records or tuples is exhaustive by its
  patterns: `{kind: "gold", amount}` or `["sell", s]` covers the members it
  may match, so cases for every member need no `_`, a missing member is
  reported, and a `_` after full coverage is unreachable.
- An expected type reaches the calls and literals that make a value before
  they are checked: a declared result's record field made by `map(xs, fn(x)
  { ... })` gives `map` its result and the function literal its own, so a
  list literal there is the tuple expected.
- Crawl's menu actions are typed: a menu entry's `act` is a union of tuples,
  `["buy", num]|["sell", str]|["page", str]|...`, which `choose` and `deal`
  match.
- Reading an export a statically imported module does not have, as
  `std.keys` (`keys` is a builtin, not a `slug.std` export), is an error when
  the program compiles, not `nil` when it runs.
- Crawl's items are typed by kind: `level.Item` is a union of `Gold`,
  `Potion`, `Scroll`, `Food`, `Weapon`, and `Armour`, each with only its own
  fields, and `level.typeOf` is gone; the engine and towns read an item's
  `type`, `bonus`, or `amount` in the cases of a match over its kind, or
  after testing it.
- A union of record or tuple types narrows by a tag: `item.kind ==
  "potion"`, `match item.kind { "potion" => ... }`, the pattern `{kind:
  "potion", type: t}`, and `["buy", n]` for `["buy", num]|["sell", str]` each
  make the binding the members they may match, and `_` the rest. A match
  over a tag that covers every member needs no `_`, and one over a union of
  string literals, as `"a"|"b"`, is exhaustive with a case for each; a case
  of a tag no member has is unreachable. A field every member of a union of
  records lists reads as any of their types for it.
- String literal types: `"potion"` in an annotation is the type of that one
  string, assignable to `str`, and literal types make unions, as
  `"GET"|"POST"`, tuples, as `["buy", num]`, and record fields, as `{kind:
  "potion", type: num}`. A string literal is of a literal type where one is
  expected, in an annotation, an argument, a result, or the elements and
  fields of literals under those, and otherwise a `str`; a list or map
  literal where a union of tuples or records is expected is the first
  member it conforms to. A check of a literal type tests the string at run
  time, from source and from a compiled artifact. Narrowing a union by a
  field's value follows.
- `slug.std` adds `must(value)`, which gives a value known to be present
  its non-`nil` type and throws an `Error` of type `must` when it is `nil`;
  `slug.test` adds `assertType<T>(value)`, which checks that a value of
  unknown type is a `T` and gives it as one, failing with an
  `annotation_mismatch` when it is not. Both are for code moving to strict
  typing: a generic function may now give back a value of type `any` as a
  type parameter, which each call checks, and a record type may be a type
  argument, as `assertType<{name: str}>(value)`.
- A module's function bodies are checked after its values and before what
  calls them, not in source order: a call of a function declared further
  down has its result, and a function reads a module value declared after
  it as that value's type. An annotated `var` keeps its annotation's tuple
  types; only an unannotated one, from a tuple literal, holds a list.
- A strict report, for surveying the move to [strict typing
  only](docs/decisions/2026-11-28-strict-typing-only.md): with
  `SLUG_STRICT_REPORT` naming a file, each module the checker accepts
  appends a JSON line there for each place strict typing would reject.
- `struct<data.Monster>` names a schema an imported module exports. A
  function literal given to a generic function whose other arguments say
  what it returns gives that, so `reduce(xs, start, fn(acc, x) { [acc[0] + x,
  acc[1] + 1] })` keeps a `[num, num]` start's tuple.
- A function reads a module's annotated value or `var` declared after it as
  its annotated type, not as unknown, so a cache declared below the function
  that reads it is not checked on every read.
- A type named through an import whose module does not compile, as
  `town.Settlement`, says which module it is and why it has no types, rather
  than that the import is an unknown module binding.
- A call of an imported module's function, as `empire.holder(e, k)`, enters
  past its checks as a call of a name does; a `foreign` function's never
  does. A `var` assigned a value the checker cannot prove is checked there
  and of its declared type after, so later updates are not checked again. A
  type alias may name an imported module's type. Large record types compile
  faster: their fields are shared rather than copied.
- `+` merges into a record type: `empire + {wars: wars}`, for `empire` of a
  record type, sets fields as `copy` does, so a typed program keeps its map
  records' idiom. Each key must be a field the type lists. At runtime,
  `struct + {k: v}` is now a copy of the struct with those fields replaced,
  where it was an error.
- A call that names its function and gives every parameter positionally
  checks the arguments the checker cannot prove where it is, and enters past
  the function's entry checks, as a full `recur` does: a proven list or map
  passed from helper to helper is no longer walked again by each. A failed
  check still names the parameter, as the entry check did. `crawl-pages`
  and `crawl-crowd` run 12% faster.
- `slug.text.markdown`'s helpers are typed, with the same output and speed.
- `slug.text.mustache` is typed: `render` takes a template as `str|map`, its
  data as `any|nil`, and its partials as `map<str, str>`.
- `slug.net.http` exports `Request` and `Options`, the types of a request
  as the server gives it and of what `serve` takes; `form` returns
  `map<str, str>`. `slug.io.fs` exports `Stat`, what `stat` returns, and
  `slug.db.sqlite`'s `transaction` returns its work's result's type.
- A `match` whose cases are `nil` and typed ones, such as `nil => 0` and
  `n:num => n` on a `num|nil`, is no longer reported as missing `nil`.
- A call to a function that only throws now narrows what follows it, as
  `throw` does: after `if (v == nil) { fail() }`, `v` is no longer `nil`, with
  no `else` needed. Code after such a call is unreachable and, as after
  `throw`, not type-checked.
- `slug.fmt.toml` is typed: it exports `Toml`, and `parse` returns
  `map<str, Toml>`, so a program narrows a nested table or array with
  `match` before using it. A generic call such as `keys(table)` on a map of
  a recursive type no longer crashes the checker.

- A `recur` no longer repeats its function's entry checks: it checks only the
  arguments the checker cannot prove, where it is. A recursive helper with a
  `list<num>` accumulator scanned the whole list on every iteration, which
  made building a list of 20,000 take most of a second.

- The native tier runs numeric kernels with their numbers in registers: a
  function whose parameters are annotated (or inferred) `num`, and whose body
  only computes, compares, branches, and recurs, runs about 7 times faster
  at scale. Typed n-body at 50 million steps went from 0.28 s to 0.04 s. A
  `recur` no longer repeats the entry checks its arguments already pass.

- Annotations are checked when the program runs. Where a value the checker
  could not prove reaches an annotated type, it is checked there: a
  declaration, an assignment, a parameter on entry, a function's result or
  `return`, a struct field, and a call through a function value or a generic
  call whose result its callee cannot vouch for. `val port:num =
  parse("80")`, for an unannotated `parse`, now fails with `expected num, got
  str` for the value of `port`, where before `port` held a string. The checks
  also cover types the checker inferred and relied on: a parameter's type
  from how its body uses it, and an unannotated `var`'s first value's type,
  which its assignments must keep. Where the checker proved a type, nothing
  is checked. `slug.string`'s `sort` and `join` now reject a non-string
  element by their `list<str>` annotation, with a `type` error, rather than
  their own `string.type` one. A `foreign` function's result is checked by
  kind when the host returns, and a schema checks its annotated fields
  wherever a struct of it is made or copied. An overload set called as a
  value takes the member whose parameters accept the arguments, where it
  took the first that accepted their number. Tuples are checked by position,
  recursive types by unfolding, and generic structs and enums by their
  fields with their type arguments: `struct<Box<num>>` and
  `Result<num, str>` check the value they hold. A struct type is checked by
  its schema's declaration, so one private to another module is checked as
  fully as a local one. A failed check has the code `annotation_mismatch`
  and names the part of the value that failed: `the part [1].name is num,
  but must be str`.

- A generic function may pass a value of its type parameter to a function
  that takes any value: `fn<T>(x:T):T { log(x); x }` was rejected with
  `expected any|nil, got T` when `log`'s parameter was unannotated or
  `any|nil`.

- An annotation on a call's result fills in what its arguments leave open:
  `val names:list<str> = reduce(xs, [], fn(acc, n) { ... })` makes `acc` a
  `list<str>` where `[]` said nothing, so `acc :+ n` with a number is
  caught. `int` is known to take and return a `num`, and `stacktrace` to
  return a `str`.

- `slug.std`'s `map`, `filter`, `reduce`, `each`, `flatMap`, `find`, `any`,
  `all`, and `times` have generic signatures, so a function passed to them
  takes its parameter's type from the list, and their results say what they
  hold: `map(names, fn(s) { len(s) })` over a `list<str>` is a `list<num>`,
  and `filter` keeps its list's element type. `keys` gives a `list<K>` for a
  `map<K, V>`. A new `compact` drops the `nil`s from a `list<T|nil>`, giving
  a `list<T>`, which `filter` cannot say: `held /> compact() /> filter(...)`.

- A function whose body is a `match` on its arguments, as `fn(xs:list<num>,
  n:num) match { [[h, ...], m] => h - m }`, binds its patterns with the
  parameters' types: `h` is a `num`. They were unknown before.

- A function literal takes its parameters' types from where it is used: as
  an argument, from the function type the callee expects there, so with a
  generic `map(xs:list<T>, f:fn<U, T>)`, `fn(n) { n * 2 }` over a `list<num>`
  gets `n:num` and the result is a `list<num>`; as the value of an annotated
  binding, `val inc:fn<num, num> = fn(x) { x + 1 }`, from the annotation.

- The checker knows the builtins' types: `len` and `keys` return a `num` and
  a `list`, `print` and `println` are checked like any function, and
  `len(nil)` is a source error rather than a runtime one. More of a program's
  types are known as a result: in Crawl, 18% of expressions have an unknown
  type, down from 20%; in `slug.net.http`, 8%, down from 14%. Calling `len`
  on an unannotated parameter still leaves the parameter's type open.

- A program with an enum compiles to a `.cslug` artifact: enum values are now
  valid artifact constants. Before, `slug compile` failed on any enum with
  "non-source literal value".

- Diagnostics name a generic's type parameters as written: `expected any,
  got Item` and `(generic Left was inferred as num)`, where they said `T0`.

- `slug.std` has a `Result` for operations that can fail: `Ok { value }` or
  `Error { error }`. `or`, `orElse`, and `orThrow` take the value out and
  read well through the pipeline: `read(path) /> or(defaults)`, `open(path)
  /> orThrow(fn(e) { Error {type: "store", msg: describe(e)} })`, and
  `/> or(nil)` for a `T|nil`.

- Generic type arguments can include `nil`: `identity(name)` with
  `name:str|nil` is a `str|nil`, and a `Box<str|nil>` or `Result<str|nil,
  E>` can be built. Inside a generic function a `T` may be `nil`, so it is no
  longer accepted where `any` is expected. A `nil` argument widens a type
  argument another argument fixed, so `or(result, nil)` is a `T|nil`.

- A function that accepts more than a parameter's type is accepted for it:
  `orThrow(fn(e) { ... })`, whose `e` takes anything, no longer fails to
  match an `E` inferred from the result.

- `val {Result} = import("slug.std")` brings the type `Result` with the
  value, so `Result<num, str>` can be written; before, only `val {*} =
  import(...)` brought types.

- Crawl's store returns its failures as values: `store.open` and
  `store.read` give a `slug.std` `Result`, `Ok` with the database or the
  saved world, or `Error` with a `StoreError`: `Missing` when no world is
  saved, or `WrongLayout` with the layout found and the one expected.
  `store.describe` says what an error means. They threw `crawl.store`
  errors before. A match on a `Result|nil` value no longer rejects a payload
  case as unable to match.

- Enum cases can carry data: `enum Result<T, E> { Ok { value: T } Error {
  error: E } }`. `Result.Ok { value: 3 }` builds a case as a struct is built,
  and is a `Result<num, str>`; a match takes it apart with `{value}:
  Result.Ok`, whose `value` has the type the subject's type arguments give.
  A closed match must handle every case, payload or fieldless. An enum can
  mix both kinds, and payload fields can have defaults.

- Struct schemas can take type parameters: `val Pair = struct<T, U> {
  first: T, second: U }`. Construction infers the type arguments from the
  fields, so `Pair { first: 1, second: "a" }` is a `struct<Pair<num, str>>`,
  and field reads, destructuring, and generic functions such as
  `fn<T, U>(pair:struct<Pair<T, U>>):T` see the field types filled in. Type
  arguments are not kept at run time, so a match constraint names the schema
  alone, as `struct<Pair>`.

- Record types describe maps and structs by their fields: `type Player =
  {name: str, hp: num, guild: str|nil}` accepts any map with those keys, or
  any struct with those fields, whatever else it holds; a map without a key
  reads `nil` there, so `guild` may be absent. A map literal such as
  `{name: "Ada", hp: 3}` now has a record type, so the checker knows what each
  key holds, through bindings, `+`, `copy`, field reads, and destructuring.
  A mismatch names the field: `expected {name: str}, got {name: num}: field
  `name` is num, but must be str`. Record types work in generic aliases,
  recursive aliases, and as match constraints, which check each field at run
  time.

- Type aliases can be recursive, for trees and nested data: `type Json =
  nil|bool|num|str|list<Json>|map<str, Json>` and `type Tree<T> = [T,
  list<Tree<T>>]`, directly or through other aliases. A reference back must be
  inside a type such as `list` or `map`, and a generic alias must refer back
  with its own type arguments; `type Loop = Loop|nil` is still an error. A
  recursive type cannot be a match type constraint yet.

- Type aliases can take type parameters: `type Optional<T> = T|nil` and
  `type Pair<T, U> = [T, U]` are filled in at each use, as `Optional<str>`,
  in annotations, other aliases, generic functions, match constraints, and
  from other modules as `shapes.Optional<num>`. A wrong number of type
  arguments is a source error. A generic alias's `>` at the end of a line
  ends the statement, as `list<num>`'s does.

- Native code no longer leaks the value a module variable is updated to
  (`total = total + i`, `log = log :+ entry`, a struct copy with one field
  changed): a long-running program that updates module variables, as
  Crawl's game does every tick, no longer grows its memory. A 4800-tick
  game now stays at 57 MB, where it had climbed to 85 MB.

- `slug.io.fs` handles paths longer than 260 characters on Windows, where
  Windows' file functions otherwise stop: each path is made absolute and
  given Windows' extended form, as Rust's standard library does.

- `slug.net.tcp` is ported to Windows, on Winsock: one I/O thread still
  serves every connection, polling their sockets with `WSAPoll`. On Windows
  a failure's message is the system's own description, in the user's
  language.

- `slug.io.fs` is ported to Windows. It also gains `separator`, the system's
  path separator (`\` on Windows, `/` elsewhere), and `join`, which builds
  a path from a list of parts with it. On Windows a failure's `errno` is
  the Windows error code, and its `code` is the same portable name as
  elsewhere.

- `slug test` finds a clutch's name and its test modules on Windows, where
  the clutch's path is written with `\`.

- A send on a channel no longer hands its value to a task in a fork that
  was just cancelled, or in one of that fork's own forks, before the fork
  has stopped waiting: the value was lost, and a live receiver waited
  forever. A cancelled fork's pending send is no longer received either.

- Calls to native and foreign functions no longer scan their result for
  non-finite numbers twice: a result is known not to hold one unless the
  function made a float that is not finite, which is still refused. A
  long HTTP server run is about 5% faster.

- Functions with `defer`, `onsuccess` and `onerror` actions, and
  functions that update module variables (`total = total + i`, `:+`,
  copying a struct with one field changed), now run as machine code,
  which also runs the deferred actions itself. A function whose action
  is a short closure runs about 2.7 times as fast; `defer-errors` runs
  18% faster. Leaving machine code no longer grows the interpreter's
  pool of local-variable storage without bound, which had cost a few
  MB in long runs.

- Code running inside a task with its own view of the module variables,
  such as a `spawn` with `task var`s or a `fork`, calls module functions
  directly from machine code instead of returning to the interpreter
  for each call: Crawl's web front end, whose handlers run that way, is
  3% faster with a crowd of players. A function that left machine code
  on most of its first calls, as one may while the functions it calls
  are still being compiled, is tried again later instead of staying
  interpreted for the rest of the run.

- More functions run as machine code: those written as `fn(...) match`,
  as std's `map`, `filter` and `find` are, and pipelines such as
  `x /> f(y)`. A call that leaves out trailing parameters whose defaults
  are constants, `[]`, `nil`, `true` or `false` (`xs /> filter(f)`)
  supplies them itself and is as fast as a full call, interpreted or
  not. A list passed on through a branch is no longer copied, which had
  made appending to it in a loop quadratic in native code. Of the
  benchmarks, `closure-accumulate` runs 13% faster and Crawl's game 12%.

- The `slug` runner compiles hot functions to machine code by default, on
  macOS, Linux, and Windows: a recursive integer function such as `fib`
  runs about 10 times faster than interpreted; of the benchmark programs,
  Invaders runs 29% faster, the HTTP server 13%, and Crawl's workloads
  7-17%, and the rest about as fast as before. Output and errors are the
  same either way. `SLUG_NATIVE=off` interprets everything. The binary is
  about 2.5 MB larger, and a program uses a few MB more memory.

- A new hold-out benchmark, `queens-knapsack`, counts the eight queens'
  solutions by backtracking and fills a 0/1 knapsack table one list at a
  time; `graph-search` moves to the tuned workloads, since the native
  tier's slowdown on it is now being profiled and fixed.

- A new hold-out benchmark, `stack-machine`, compiles small programs from
  syntax trees to instruction lists and runs them on a stack machine
  written in Slug; `tiny-interpreter` moves to the tuned workloads, since
  the native tier's slowdown on it is now being profiled and fixed.

- `slug.fmt.json`'s `parse` and `parseStrict` refuse a document with more
  than 1000 arrays and objects open at once, throwing `json.limit` with
  `data` `{limit: "depth", max, offset}`, `offset` being the bracket that
  opens one level too many. Each level held about 1.7 KB while it was read,
  so 300 KB of `[` cost about 250 MB; now a document is refused at its
  first level too many. An `options` argument sets the limit,
  `json.parse(text, {maxDepth: 5000})`, and `json.DEFAULT_MAX_DEPTH` names
  the default; an unknown option or a bad value throws `json.options`. A
  document nested deeper than 1000 that parsed before now needs the option.

- A deeply nested value no longer aborts the program. Interpolating or
  printing one, throwing one, using one as a map key, or a native function
  returning one walked it by recursion and overflowed the native stack at
  about 100,000 levels (fewer in a fork), killing the process with no Slug
  error to catch; a few hundred kilobytes of `[[[...` read by `json.parse`
  was enough. These now use a stack of their own and handle any depth.
  Equality, dropping, and `to_json` already did.

- Map keys are hashed and checked in place: a lookup or update on a map of
  more than 32 entries no longer builds a copy of its key first, and the
  key check of a map literal or update no longer does either. Maps keyed by
  lists or structs, such as `{[[x, y]]: cell}`, are 13-15% faster in
  microbenchmarks; other keys and the benchmark corpus are unchanged.

- A function in a library module can index a name it destructured from an
  import: after `val {TABLE} = import("tables")`, `TABLE[key]` and
  `TABLE.field` inside a function threw `cannot index binding`, because the
  in-place index read was given the import's live binding rather than its
  value. Calls, `len`, and reads outside functions were not affected.

- The `slug.text.markdown` clutch renders Markdown as safe HTML:
  `toHtml(source, options)`. The dialect is CommonMark 0.31.2 with GitHub's
  tables, strikethrough, and extended autolinks; raw HTML is shown as
  escaped text, and code is always escaped. The output holds only a fixed
  list of elements and attributes, and link and image URLs are classified
  as a browser reads them (after entities, without control characters) and
  held to the `links` and `images` allowlists, by default relative, `http`,
  `https`, and `mailto` links and relative images only; `javascript`,
  `vbscript`, `data`, and `file` are never allowed. `maxBytes` (65536) and
  `maxDepth` (32) bound the input, throwing `markdown.limit`. It is written
  in Slug, passes the CommonMark and GFM spec examples apart from 77
  documented raw-HTML and autolink differences, runs cmark's pathological
  inputs in linear time, and its tests run compiled as well as from source.

- `slug.fmt.json.parseStrict(text)` reads JSON as `parse` does but rejects
  an object, at any depth, that repeats a key, comparing keys after decoding
  escapes, so `"body"` and `"\u0062ody"` collide. It throws `json.parse`
  with `data` `{offset, key}`: the repeated key's opening quote and its
  decoded text. `parse` keeps last-value-wins and is no slower.

- `slug.bytes` writes and reads hexadecimal: `toHex(data)` gives lowercase
  digits, two a byte, and `fromHex(text)` reads them back in either case,
  throwing `bytes.hex` for a character that is not a digit or an odd number
  of digits. Both are native. `slug.crypto.hash`'s `hex` and
  `slug.random.secure`'s `token` now use `toHex`.

- `slug.crypto.schnorr` verifies BIP-340 Schnorr signatures over secp256k1:
  `verify(publicKey, message, signature)` is `true` or `false`, and a key
  that is not 32 bytes or a signature that is not 64 throws
  `schnorr.length`. It is bitcoin-core's libsecp256k1 0.8.0, vendored and
  compiled into the clutch, with no system dependencies; it passes BIP-340's
  test vectors and verifies signatures from `@noble/curves`. The clutch
  `slug.crypto.hash.clutch` is now `slug.crypto.clutch`, holding both.

- A spawned task shares every variable it captures, as any closure does: a
  `var` the spawner or the task assigns is seen by the other, however the
  `spawn` is nested. It used to snapshot the variables of the function holding
  the `spawn`, so a task's writes there were silently lost unless the `spawn`
  happened to sit in a `nursery` body or a nested function. To give a task a
  fixed value, bind it to a `val` before spawning. `fork` keeps its snapshot.

- A top-level `main` that cannot be an entrypoint, such as `fn(args)`
  without a `list` or `map` annotation, is an `invalid_entrypoint` error
  saying what to change. It used to be an ordinary function, so the program
  ran its top level and silently skipped `main`.

- `slug.crypto.hash` gives SHA-256 digests: `sha256Of(data)` at once, or
  `sha256()`, `update`, and `finish` for data fed in pieces, such as an
  upload hashed as it is written; `hex` writes a digest as hexadecimal. A
  small portable C implementation, with no system dependencies.

- `select { after 0 }` yields: a timer case is never ready at once, so the
  task parks and resumes after the other ready tasks, and the values native
  threads have sent, have had their turn. A loop around it used to keep the
  scheduler to itself and hold back replies from native I/O. A `_` default
  case is still the poll that never yields, and wins over `after 0`.

- `slug.net.http` reads request bodies only when the handler asks, with a
  limit each route chooses: `http.body(request)` gives the whole body,
  `http.read(request, maxBytes)` gives it a piece at a time as it arrives,
  and `http.multipart(request, maxBytes)` reads a `multipart/form-data`
  upload part by part, a file's data streamed as it comes. `form` reads
  through `body`. `Expect: 100-continue` is answered at the first read, so
  a handler that refuses a request saves the client from sending its body;
  an unread body closes the connection after the response. Requests no
  longer have a `body` field: use `http.body(request)`. A request built by
  hand for a test may still give one.

- `slug.io.fs` reads and writes bytes (`read`, and `write` of bytes),
  flushes to disk with `sync`, and works with paths: `stat`, `list`,
  `makeDirectory`, `rename`, `remove`, `removeAll`, and
  `temporaryDirectory`. Every operation runs on a native I/O thread, so a
  slow disk parks only the task waiting on it. Errors name the operation,
  the path, and the reason, with a portable `code` such as `not_found` in
  their `data`. The clutch supports macOS and Linux; its untested Windows
  entry is gone.

- Native producers can send a flat list of scalars as one message
  (producer API version 2, `slug_producer_send_list`), so a reply of
  several values arrives whole.

- A runtime built without concurrency reports `spawn`, `nursery`, and timer
  or task-await `select` cases as `capability_unavailable` errors, where
  they were `invalid_call`, so a program or test can tell a missing
  capability from a real fault.

- `slug.time` has clocks, on the desktop as well as boards: `nowMs()` is
  milliseconds since the Unix epoch on the wall clock, and `monotonicMs()`
  is milliseconds on a clock that never goes back, the one `select { after }`
  timers use, for durations and deadlines. `sleepMs` now waits as
  `select { after }` does, parking only the task that calls it, where on a
  board it used to stall every task. Boards have `monotonicMs` and
  `sleepMs`, but no `nowMs`.

- A case can match the builtin `Error` with `err: struct<Error>`, in
  source, artifacts, and interactive sessions; a local or module `Error`
  schema still takes its place. Writing a schema as a bare type, such as
  `err: Error`, now says to write `struct<Error>`. The compiler checks
  `Error {...}` against its contract, which found `slug.channel`'s `recv`
  and `await` timeouts throwing a missing-field error in place of their
  `TimeoutError`: they now carry a message.

- The runtime defines every builtin, and `slug.builtin` is only their
  contract: the declarations the compiler reads, built into `slug` and named
  by each embedded target. The VM defines `Error`, so a compiled program that
  throws `Error {...}` no longer fails with ``unknown name `Error` ``, on the
  desktop or the ESP32-S3, and programs have it without a library. A
  `slug/builtin.slug` beside a program no longer replaces the builtins, and
  `import("slug.builtin")` is an `invalid_import` error: use the names
  directly. Tests and the firmware build fail when a host's builtins differ
  from its contract.

- A Slug project has one layout: `slug.toml` at the root, modules in
  `src/`, embedded files in `assets/`, test programs in `tests/`, and native
  code in a project clutch under `clutch/`. Imports search `src/`, not the
  project root, so `src/orble/app.slug` is `orble.app`. Any module in the
  project, outside a clutch, embeds files from `assets/` with `asset`. A
  project without `src/` reports it when an import is not found. Programs
  with no `slug.toml` above them are unchanged.

- `scripts/stage-native-clutches.sh --repository DIR` stages the native
  clutches of any clutch repository, such as a project's: every clutch with
  a `[native]` table, rather than a fixed list of this checkout's.

- A project indexes its own clutches in `clutch/manifest.toml` at its root,
  layered over the installed ones, so it can ship modules with assets and
  native code beside its source. A module both index is a startup error
  naming each manifest.

- A `slug.toml` marks a project root. Slug looks for one in the entry
  program's directory and the directories above it, so `slug tests/check.slug`
  imports the project's top-level modules and reads its configuration. With
  none, the program's directory is the root, as before.

- Crawl's server finds what each player sees in forks, as it draws the
  pages, and keeps it on the world's task: `game.sightsOf` finds it and
  changes nothing, `game.applySights` keeps it, and `game.tick` takes
  `look: false` to leave it to them. Looking around was most of the
  world's step for a crowd. A player whose sight reaches a chunk not made
  yet is looked as on the world's task, which can make it. With 1000
  players on four forks, the step takes 31 ms on the main thread, from 60,
  and a tick 361-378 ms, from 390-409. The server answers key presses in
  half the time and finishes more ticks a second, using more cores: its
  looking runs beside the last tick's drawing.

- Crawl's server keeps the players who acted in a tick, and who were dead,
  as sets rather than lists. Each present player was looked for in the list
  of those who acted, about a million comparisons a tick with 1000 players
  in town, most of the tick's work outside the world's own. The world's
  step on the main thread takes 50 ms, from 90-96, and a tick on four
  forks 373-382 ms, from 420-432.

- `slug.net.tcp` reads and writes every connection on one thread, which
  waits on all their sockets at once (kqueue on macOS, epoll on Linux),
  where each connection had a reader thread and a writer thread of its own.
  A thread held a stack, and memory the allocator keeps for each thread,
  for as long as its connection was open: Crawl's server with 1000 players
  ran about 2000 threads. It now runs 9, and peaks at about 270 MB, from
  500, answering keys as fast. Reading, writing, backpressure, timeouts and
  closing behave as before.

- Crawl's server joins a player and draws a whole page in a task of its
  own. The game's caches are `task var`s, and a request ran in its
  connection's task, which for an event stream lives as long as the page
  is open: each page kept its own copy of what joining and drawing had
  cached, the town's thousand starting squares among them. With 1000
  players the server peaks at about 540 MB, from 670, and at 440 MB when
  nobody moves, from 700. Keys still run in the connection's task, since a
  new task waits its turn behind the tick.

- A nursery lets go of a task that settles with a value. It kept every
  task it started until it had 64 and then twice what remained, and with
  each task its result, so a loop that starts forks every tick held dozens
  of ticks' results. Crawl's crowd on four forks peaks at 251 MB, from
  535, and its server under 1000 players at 600 MB, from 840.

- Slug indexes a variable's collection where it is. `players[id]`,
  `record.field`, and `xs[i]`, where the collection is a name, used to take
  a reference to the whole collection first and drop it after; forks
  reading the same collection on other cores waited on each other for
  that count. A fork reads its snapshot of a module variable in place too.
  A key that calls something is still evaluated after the collection is
  read, as written. Four forks reading one large map now use the CPU of
  one, where they used twice as much; Crawl's workloads run 2-5% faster on
  one core.

- Crawl's server draws the pages while the world moves on. A tick used to
  wait 150 ms, move the world, and then wait for the forks to draw every
  page before the next could start. Now a tick starts every 150 ms, or as
  soon as the last ends when it takes longer, and drawing runs alongside
  it: each drawing starts once the last has been sent, and a tick that ends
  first leaves it to a later one, which draws the world as it is by then.
  A page that opens a stream while a drawing is under way was sent
  everything then, so the drawing's stale result for it is dropped.
  `tickOnce` still moves the world and draws at once.

- Crawl's outdoor sight finds the chunk a square is in by comparison
  rather than by dividing: sight reaches at most one chunk past the
  player's on each axis. Each step of each ray asked twice. With 1000
  players in one town a tick takes 0.15 s, from 0.20, and 1000 joins 5.2 s,
  from 6.3.

- Crawl redraws what a player remembers outdoors without asking of each
  square what is there. For every square they saw, `seeOutdoors` called
  `glyphAt`, which searched the chunk's items, graves, and remains in turn;
  now `thingsOf` maps each chunk's squares to the glyph of what lies there
  once, kept per task while those lists are unchanged, and a row is read
  from it and the terrain directly. What players remember is unchanged.
  With 1000 players in one town a tick takes 0.20 s, from 0.36, and 1000
  joins 6.3 s, from 6.9.

- Crawl finds who stands on a square without looking at every player. A
  step asked of everyone whether they stood on the square ahead
  (`playerIn`, then `playerIdIn` for whom), and a tick checked each present
  player against the list of those who had acted, so a tick in a crowd
  grew with the square of the players. `standing` now records the ids on
  each square by the records in `players`, kept by `savePlayer` wherever
  the engine saves one and rebuilt on load, and those who acted are a set.
  With 1000 players in one town a tick takes 0.35 s, from 0.51.

- Crawl works out the rays of outdoor sight once. Sight outdoors is the
  squares on Bresenham lines from the player to the edge of their sight box,
  each as far as they can see and up to the first tree, rock, or wall; the
  lines depend only on where they go relative to the player, so
  `sightRays` holds each ray's steps and `outdoorSight` only walks them,
  looking up the terrain (opaque terrain is now a set). What a player sees,
  and in what order, is unchanged. With 1000 players in one town, 1000 joins
  take 6.3 s, from 7.6, and a tick 0.51 s, from 0.58.

- Map lookups compare integer and string keys inline instead of through the
  general value comparison, which checks for bindings, containers, and its
  step budget before reaching the leaf case. A lookup in a 1000-entry map
  takes about 2 ns less with an integer key and 4 ns less with a string key
  (of about 50 and 25). PGO A/B: tuned 1.00x, hold-out 0.99x,
  `crawl-crowd` 0.98x.

- `bytes` held by a module-level or captured `var` update in place too:
  `buf = buf :+ byte` and `buf = buf + more` let go of the variable's own
  reference first, as maps, lists, and strings already did, when the update
  cannot fail (a byte is an integer from 0 through 255, or one byte).
  `crawl-game`, whose text renderer builds each row with `line = line :+
  ...` in a nested function, copied 95 million bytes and now copies 74
  thousand elements in all; it runs 0.94x as long. PGO A/B: tuned 0.99x,
  hold-out 0.99x.

- `slug.std` exports `each(vs, f)`, which calls `f` with each element in
  order for what it does and returns `nil`, keeping none of the results.
  Loops run for their effects used `map`, which keeps every result, and an
  assignment evaluates to the value assigned, so `map(xs, fn(x) { seen =
  seen + {[x]: true} })` kept a copy of `seen` for each element: memory and
  time grew with the square of the length (40,000 keys took 73 s). Crawl's
  empire layer used `map` so once, for the settlements' holders.

- Crawl places a new character without looking at every player for each
  square it tries. Once the start town fills, a join tried 50 random squares
  each asking of every player whether they stood there, then walked the
  rings around the town's middle square by square, rebuilding the set of
  taken squares from the chunk's sorted company. Now one look at everyone
  finds the squares players stand on (`occupied`), and each surface chunk's
  open ground is listed once, nearest its middle first (`groundOrder`, kept
  per task while the chunk's map is unchanged), so a join only skips the
  taken squares in that list. A thousand players join in 4.4 s, from 8.9;
  each lands where it did before.

- A `var` that a closure captures updates its collection in place. An
  assignment to a captured `var` whose value is a `+`, `-`, or `:+`
  compiles to one instruction, `UpdateCapture`, which empties the
  variable's cell before an operation that cannot fail, as `UpdateGlobal`
  does for a module-level name. Before, the cell kept its reference while
  the operator ran, so every update copied the whole collection: a loop
  adding 20,000 entries to `var found = {}` through a nested function, the
  usual shape of a Slug loop, copied 200 million elements and took 0.87 s,
  where a module variable took 0.01 s; 80,000 entries now take 0.03 s.
  Values read from the variable before keep what they were, a fork still
  cannot change a `var` it captured, and an update that fails leaves the
  variable as it was. Crawl's 1000 joins take 0.97x as long; PGO A/B:
  tuned 1.00x, hold-out 1.00x, `crawl-ticks` 0.96x.

- Crawl finds who a player sees by square in a crowd, and no longer sorts
  everyone to find one player. `game.peopleSeen(id)` gives the other
  players in the chunk whom a player sees, looking up who stands on each
  square in their sight (from a per-chunk index that `steady` keeps, as it
  keeps each chunk's company) when the chunk holds more people than that,
  and asking of each otherwise; pages use it for the map's `@`s, its `near`
  list, and the In view list, where they used to ask of everyone in the
  chunk. A move's bump into another player and a monster's choice of whom
  to chase scan the players for the first by id, where each sorted the
  chunk's whole company with `string.sort`, which is written in Slug. A
  tick in a crowd of 1000 players in one chunk takes 0.75 s, from 1.15,
  and of 500, 0.29 s, from 0.47 (four forks, client maps); pages are
  unchanged byte for byte, and the game plays out the same.

- Crawl's "In view" list names only the eight other players nearest you
  (in moves; those as near in the order of their ids), then says how many
  more there are, "and 143 others"; townsfolk and monsters are listed in
  full. In a crowded town it listed everyone in sight, often over a hundred
  names and about 13.5 KB per page, drawn again every tick as people moved.
  A tick in a crowd of 1000 players in one chunk takes 1.15 s, from 1.77,
  and of 500, 0.47 s, from 0.57 (four forks, client maps).

- Crawl's pages look once at what their player sees, not once for each
  person or monster they check. `game.seeing(id)` gives a function of
  (x, y) that says what `visible` would, worked out once from where the
  player stands (blindness, outdoor sight, the lit room); the engine's own
  `canSee` and `mapRows` use the same `seer`. Pages filter who is in view
  with it, and a map's `near` list now holds only the people its player
  sees, as the map draws an `@` nowhere else, so a page is no longer sent
  its map again when someone out of sight moves. In a crowd of 500 players
  in one chunk a tick takes 0.57 s, from 0.81, and of 1000, 1.77 s, from
  3.25 (four forks, client maps). Pages drawn by the server are unchanged
  byte for byte, and pages drawn by `crawl-map.js` look the same.

- Strings interpolate `${expression}`, as JavaScript, Kotlin, and Dart do:
  any expression, such as `"${total(values)}"`, `"${m.a}"`,
  `"${m["key"]}"`, or `"${if (ok) { "yes" } else { "no" }}"`, with braces
  and strings nesting inside. Each evaluates once, left to right, and
  becomes text as `$name` does. Before, `${...}` was silently left as text:
  agents wrote `"${total(values)}"` in eval runs and got that text, and a
  header check in `slug.net.http` validated the text `${headers[name]}`
  instead of the header. This reverses the earlier rule that strings
  interpolate only names. `\${` writes a literal `${`; an empty or
  unterminated `${` is a syntax error. The parser binds each expression to
  a hidden name in a block, so every later pass is unchanged.

- From the ninth review:
  - `==` takes time bounded by the size of what it compares: it recurses
    for at most 4,096 steps through containers and bindings, then starts
    again tracking the pairs of containers it has compared. Two lists
    built by doubling 40 times, `[acc, acc]`, share their parts 2^40 ways
    over, and comparing them never finished (`fork/shared-parts-equality`).
  - A chain of closures capturing values that hold closures drops without
    growing the native stack, on hosted builds and with the work list
    freestanding builds use, which hosted tests can now drive
    (`slug_vm::drop_with_work_list`); a 200,000-long chain of closures and
    lists overflowed it.
  - The spawner's check of a host's `cfg` answer for a fork stops once the
    fork is cancelled.
  - Recovering from a panic in an island, a failure taking its root off
    what it waits on no longer skips cancelling and joining its forks.

- From the eighth review:
  - Values nested deeper than the native stack can hold no longer crash:
    `==` recurses only 64 levels, through containers and module bindings,
    then goes on with a stack of its own that compares each pair of
    containers once; and dropping a list, map, or struct takes apart the
    nested values it alone holds with a loop. Before, comparing two lists
    nested 200,000 deep overflowed the stack, and so did merely dropping
    one when the program ended (`fork/deep-values`). The deep phase also
    ends any cycle through a module variable, replacing the binding-depth
    rule.
  - A fork's sendability check keeps one cursor per container it is
    inside, rather than every part it has yet to visit, and stops when the
    fork is cancelled, checking every 4,096 parts.
  - A worker that catches a panic in its island cleans it up as a
    cancelled one is, taking its root off whatever it waits on, and ends
    if that cleanup fails too, rather than take another island. A one-way
    host request (`warn`, native globals) from a fork cancelled before it
    is served is skipped, as a host call is.

- From the seventh review:
  - A value that reaches itself, as an import map does through a module
    `var` holding it, no longer hangs a fork's sendability check, which
    now walks each container, binding, and function once, nor overflows
    `==`, which compares identical containers at once and, past 32
    bindings followed inside each other, compares bindings by identity
    (`fork/cyclic-result`). Values cannot change, so only bindings can
    make one reach itself.
  - Enum patterns compare through the task's view, as literal and pinned
    patterns do.
  - A worker that catches a panic in its island cancels the island's
    forks and waits for them before reporting, as every other exit does.
  - A host call queued by a fork that was cancelled before it was served
    is skipped rather than run for nobody.

- From the sixth review:
  - An island waits for the forks it started on every exit, not only when
    it was cancelled, and a finished island tells its program's root: a
    fork whose body failed reported back while the fork it started was
    still stopping, and the program's run then waited for that fork with
    nothing left to wake it, hanging 98 times in 100
    (`fork/nested-outlives-failed-body`).
  - A fork does not start when its host's argument map is not sendable:
    a custom host can give any value there, which crossed to the worker
    unchecked.
  - Literal and pinned patterns compare as `==` does, reading module
    bindings through the task's view, so a fork matching a pinned import
    map agrees with `==` on every build.

- From the fifth review:
  - A whole program's run and `Vm::shutdown` wait only for that program's
    forks, counted by its thread group, not for every fork of the thread:
    a host running several VMs on one thread no longer has one wait for
    another's fork, and a host callback that runs a program cannot wait for
    the fork waiting on the callback.
  - `cfg` in a fork checks its fallback is sendable before asking the
    spawner's host (`fork/cfg-fallback-unsendable`), and the host's answer
    is checked before it crosses back; one that is not sendable gives the
    fork its fallback, with a warning.
  - Equality is one implementation that reads module bindings through a
    given reader: the VM's `==` reads them through its task's view, on
    every build, so freestanding builds now compare a fork's value holding
    a module `var` against its snapshot too; `PartialEq` elsewhere keeps the
    running view. The sendability checks a fork makes read through its own
    view the same way.

- From the fourth review:
  - A whole program's run (`run_program`, `run_named`, `blocking_run`, and
    the others) and `Vm::shutdown` return only once every fork the thread
    started has reported back, draining what they post: a fork a failure
    cancelled may hold the last reference to a resource, whose destruction
    it posts home, and that ran only if the thread happened to pump again.
    Module initialization does not wait, since forks may be waiting on it.
    An inbox dropped with work queued leaks it rather than drop a payload
    on another thread.
  - A fork's island rechecks cancellation after taking its wake snapshot,
    so a cancellation between its last check and its sleep no longer
    leaves it asleep; a fork waiting on a host call stops waiting once
    cancelled, its host answering with an error or nothing.
  - The running task's view, which `==` and the sendability checks read
    through, is installed for one execution and restored after it, and a
    fork's own outcome is checked through its own view: a task inside the
    fork that ran last, holding an unsendable `task var` copy, made the
    fork's result fail (`fork/outcome-own-view`).
  - Closing a channel revokes a native producer under the lock that
    publishes one, so one attached as the channel closes is not left open.
  - A fork imports or describes through `VmHost::import_initialized` and
    `describe_initialized`, which find and give an initialized module in
    one lookup and never initialize one, replacing `module_initialized`; a
    changing resolver can no longer approve one module and load another,
    and the virtual `slug.builtin` is answered too.

- The immortal-code decision records the retention it accepts: every fresh
  module graph, VM, or `run_program` call allocates code that is never
  freed, and immortal binding cells keep their values' data reachable; fine
  for process-lifetime module graphs, to revisit if long-lived embedding
  becomes a supported workload.

- Smaller fixes from the third review:
  - A module whose code is still running is not initialized: a fork
    importing or describing it meanwhile fails, as for one not yet
    started; before, it got the module's exports before they were set. A
    fork now needs a host's definite yes, and `ArtifactHost`, which said
    nothing, answers.
  - A channel's first native producer is published under the channel's
    lock, so two threads attaching at once share one producer instead of
    one sending into a producer the channel never drains.
  - A fork's receive rejects an unsendable value before the wake leaves the
    sender's thread, so the value never reaches the fork's thread.
  - `slug.net.http` frames a buffered response itself: a handler's
    `Transfer-Encoding` or `Connection` header is dropped, as its
    `Content-Length` was, rather than sent beside the server's.

- Native resources belong to the fork domain that made them, from the
  third review: a fork may hold its spawner's resource, as before, but a
  native call using it there, even of a function declared thread-safe on a
  thread-safe module, fails with `native.resource_owner` before the
  resource's state or payload is touched, which are the spawner's thread's.
  A resource whose last holder lets go on another thread has its payload
  destroyed on the thread that made it, posted there. Resource type
  registrations are `Send + Sync`, so a module holding its resource types
  can be made with `NativeModule::new_thread_safe`.

- Fork lifecycle and nested reads, from the third review:
  - A fork's island settles its children in its own loop, which a
    cancellation ends: before, once the fork's body had returned, a
    cancellation woke the island and it went back to waiting on a child's
    timer or producer, holding its worker and its place among the running
    forks.
  - A finished fork frees its place before its spawner can see it settle;
    at `SLUG_MAX_FORKS=1`, forks awaited one after another failed now and
    then with "cannot start" (3 of 5 runs of 2,000).
  - Comparing values with `==`, and checking what leaves a fork, read a
    module `var` inside a value, such as an import map, through the running
    task's snapshot, as `counter.count` does; before, they read the
    module's own cell, from another thread. Each thread records the view of
    the task it runs. Freestanding builds, which run one thread and have no
    thread-locals, still compare such a value against the variable itself.

- `scripts/fork-oversubscription.py` measures what running more CPU-bound
  forks than cores costs. On an 8-core machine, up to 16 times as many cost
  nothing measurable in wall time and about 3% in CPU time, so M:N
  scheduling of islands is parked: it would not buy throughput, only fewer
  threads for waiting forks (`docs/planning/fork-tasks.md`).

- HTTP and assets, from the security review:
  - `slug.net.http` answers a response whose header name is not a token,
    or whose header value holds a line break or another control
    character, with `500`; before, a handler echoing input into a header
    could split the response and add headers of the client's choosing.
  - `http.serve` takes `maxConnections`, opt-in: at the limit it accepts
    no more connections until one closes, and those arriving meanwhile wait
    in the listener's queue.
  - `tcp.accept` returns `nil`, as documented, when the listener closes
    after reporting a connection ready; it threw a closed-resource error.
  - A nursery, the root's included, drops tasks that have settled with
    nothing to report (a value, or a failure something awaited), pruning
    whenever its list has doubled; a server starting a task per connection
    kept every one, and its result, until it stopped.
  - A clutch's assets are read from its own `assets` folder: one that is a
    link to elsewhere passed for the folder, so a file it pointed to was
    read as an asset.

- Worker lifecycle, from the security review:
  - A cancelled fork's island cleans up before its worker takes another:
    it leaves the queue it waits in, cancels its nursery (each task
    leaving the channels and timers it waits on, and nested forks being
    cancelled), and waits for nested forks to report back, discarding what
    they post. Before, a later send could hand its value to a receiver in
    the cancelled fork that would never run, and nested forks ran on,
    unowned, posting to whichever island next used the thread
    (`fork/cancel-releases-waits`).
  - At most 256 forks run at once in a process, each on a worker thread;
    `slug_vm::set_fork_limit` changes it, and the `slug` runner reads
    `SLUG_MAX_FORKS`. A fork beyond it fails with a fork error rather than
    waiting, which could deadlock with the forks it would wait for. A thread
    that cannot be started fails its fork the same way, instead of
    panicking. Idle workers are kept for reuse only up to the forks that ran
    at once, so threads stay within the limit too.

- Native and host boundaries, from the security review:
  - `NativeFunction::declare_thread_safe` now returns a `Result`, and
    succeeds only for a function of a module made with
    `NativeModule::new_thread_safe`, whose state must be `Send + Sync`.
    Before, safe code could mark any function thread-safe, and a fork then
    read its module's state from another thread: the interactive server did
    exactly that, its `print` writing an `Rc<RefCell<..>>` output sink from
    forks, which is now an `Arc<Mutex<..>>`. The typed native adapter's
    state is read-only after install; its two switches (a table's activity
    and a binding's NULL-text rejection) are now atomic, and it vouches for
    the rest through `NativeModule::new_thread_safe_with_scope_unchecked`.
  - A fork's `describe` of a module not yet initialized fails as its
    `import` does: describing initializes the module, which ran its code on
    the spawner's thread wherever it served the fork's request
    (`fork/describe-uninitialized`).

- Fork isolation, from the security review:
  - A fork reads a module's `var` through an import map (`counter.count`)
    from its snapshot, as it reads one by name; before, it read the
    module's own cell, from another thread, seeing values set after it
    started (`fork/import-map-snapshot`). Every runtime binding resolution
    now goes through the task's view (`Value::resolve_in`), and a fork that
    reaches a `var` it has no snapshot of, from a module initialized after
    it started, gets an error rather than the live cell.
  - A fork's error leaves it only if what it carries is sendable, as its
    result does: its thrown value, a native error's data, and its causes'.
    One that is not becomes a fork error, with the original, stripped of
    its values, as its cause; before, a thrown function capturing the
    fork's `var` reached the parent (`fork/thrown-unsendable`).
  - A fork's parked receive checks the value it is woken with, closing the
    window where a sender on another thread read the channel as not yet
    crossed just before the fork's receive marked it.
  - A channel drains its native producer under its own lock, so two threads
    draining at once cannot buffer the producer's values out of order.

- Forks taking turns hold one task per fork domain mid-turn, not one for the
  whole scheduler. With a single slot, a second fork's yield overwrote the
  first's, and a task of the first fork could run before its own yielded
  task resumed: three forks each counting to 100,000 had their readers see
  9,997 (`fork/turns-within-a-fork` now covers forks yielding at once).
- The root's settlement only looks at whether its children have settled,
  using the count its nursery keeps, and leaves running them to `Vm::poll`
  or the blocking adapter. Before, once the root body returned, one `poll`
  ran the children for as long as they made progress: two tasks passing
  messages, or a yielding fork, kept it from returning to the host.
- `scripts/tsan-forks.py` has TSan write its reports to files, and fails a
  run on any report whatever the fixture outcome: a fixture expecting an
  error passed with TSan's exit status, and with `stderr_contains`, even
  with a race reported after the expected diagnostic.

- A fork's island is built on its worker from an explicit package of fork
  inputs (its closure, start span, task view, domain, module variables, and
  host arguments), not from the whole `Vm` its spawner prepared with its
  parent-owned fields overwritten there. What stays the spawner's (its host,
  the task, its inbox and thread group, its counters) travels apart and is
  used only through posts back to it, and the spawner's prepared execution
  is now released on its own thread. Tasks and islands build their VMs
  through one constructor whose every field is either inherited or starts
  empty, so a new `Vm` field cannot cross to a worker unnoticed. The package
  holds no `std` thread types, so a future core-1 worker on the ESP32-S3 can
  build from it too: the board stays on one core for now, with forks as
  islands there the long-term goal (`docs/planning/fork-tasks.md`).

- Every task starts through one scheduler operation. Before, a fork its
  nursery admitted at once went to a worker from the `fork` instruction,
  and still left an entry in the ready queue for the scheduler to skip,
  while a fork that waited for a permit went from the scheduler. Now an
  admitted fork leaves without a queue entry, and anything else waits in
  start order to be dispatched from the same place. `fork/mixed-start-order`
  pins down the order under a nursery limit: spawns and forks take permits
  in the order they started, whichever kind they are.

- A `nursery` no longer runs its body and children to the end inside the
  instruction that starts it. The task that starts one suspends until its
  body settles, as it would awaiting a task, and the body, once it returns,
  suspends until its children settle; every nursery shares one scheduler.
  So `Vm::poll` never blocks in a nursery waiting for a timer or a channel,
  and tasks outside a nursery keep running while it waits
  (`fork/nursery-waits-without-blocking`; before, they waited for the
  nursery to finish). A task cancelled while it waits in a nursery cancels
  the nursery's body and children too, which before ran on unowned
  (`fork/nursery-cancelled-with-its-task`). Fail-fast settlement is told
  when a child fails instead of rescanning every child after each turn, and
  wakes the body ahead of the siblings it cancels.

- Forks take turns on builds without `threads`, such as embedded ones: a
  fork busy computing yields after 10,000 calls, returns, or `recur`s, so a
  failing sibling runs and cancels it, as it would on another core
  (`fork/cancel-busy` and `fork/cancel-nested` hung there). Tasks outside
  forks still suspend only where the language says, and the tasks of one
  fork never interleave between suspensions: until a yielded fork runs
  again, the scheduler holds its domain (`fork/turns-within-a-fork`).
  Fail-fast settlement looks for a child's failure between scheduler turns
  rather than after the child it is driving finishes, which a busy child
  could put off forever. `make cooperative`, part of `make check`, runs
  slug-vm's tests and the conformance suites on such a build.
  `scripts/tsan-forks.py` runs the fixtures through the conformance runner
  (`slug-fixtures --timeout-scale`), so a fixture must also meet its
  expected outcome and output under TSan, not only avoid races.

- The ESP32-S3 firmware starts again: since the static provider check
  (735fa7f), it passed its builtins with its module providers to
  `install_static_providers`, which rejects any function the artifact's
  imports do not declare, and builtins are the artifact's implicit module,
  so every build reset at startup with "extra static provider function
  `slug.builtin.print`". Builtins now register with `register_builtin`, as
  the host tests do. On the board, the light walk runs, and the tasks demo
  blinked 920 times in three minutes at the expected 5.08 a second.

- Tasks run on freestanding (`no_std`) builds: the scheduler and timers
  read a platform clock, `std`'s on hosted builds and, on embedded ones,
  the microsecond clock a host gives the VM with `Vm::set_clock` or
  `ArtifactHost::set_clock`. `Vm::next_timer_in` tells a host that drives
  `poll` how long it may sleep before a timer is due. The ESP32-S3 firmware
  builds with `concurrency`, provides `chan` and `close` in the embedded
  `slug.builtin` contract, reads its system timer, and has a tasks demo
  (`esp32-s3-tasks.toml`, `programs/tasks.slug`): three LEDs blinking at
  their own pace on timers while the main task counts blinks from a channel.

- The agent evaluation has a `colony` project (phase 6 of the fork plan):
  its workspace starts with a working one-core ant colony simulation whose
  module variables hold what Crawl's drawing wrote, scratch context, a memo
  cache, and counters, and agents make each tick share its work among
  forks. Its 71 cases come from the starting module's own results, so they
  check the simulation is unchanged on any number of forks and from spawned
  tasks; a new `speedup` case kind times one program on one fork and on four
  (ratio at most 0.6). The reference passes all of them at a ratio of 0.33.
  The first Codex run (59 cases then) passed every case and found a gap in
  them: a `task var` cache that another task's `start` cannot clear goes
  stale in the task that ran the old world. Two cases now start a new world
  from a spawned task, and the reference's cache follows a world number.

- Under `threads`, a module's binding cells and their names, declared
  natives' declarations, and the import maps its `val`s hold are immortal
  once it initializes, with its code: every read of an export, a
  destructured import, or `game.name` cloned them, and forks on other cores
  contended on their counts. Map storage is a `slug_vm::Code` (which gains
  `try_unwrap`), and a native call borrows its member key rather than
  cloning it. Crawl's 1000 pages on eight forks: 1.26 s to 0.98 s, 0.92 s
  on 32, 4.1x one fork.

- Crawl's server can draw its pages in forks (`serve`'s `forks` option,
  `web.drawInForks`, `play.slug --forks=N`), the first real use of `fork`.
  Each tick, every nth present player goes to each of n forks, which find
  what each page needs (`changesFor`); the ticker then keeps each player's
  camera, map and parts and sends the events (`send`). To let forks look as
  a player, `game.player`, `acting`, and the drawing caches `companies` and
  `sights` are `task var`s, the read-only queries (`view`, `others`,
  `here`, `land`, `menu`, ...) use `lookAs`, which saves nothing back, and
  `rng.within` runs its body on a `task var` generator rather than swapping
  the game's. The camera is no longer stored as it is computed, only when a
  page is sent. A new test checks that forks send each page the same events
  as one task. One thousand players' pages: 4.0 s on one task, 2.2 s on two
  forks, 1.25-1.6 s on four or more (this 4P+4E laptop); the server's tick
  in a task of its own measures 0.99x, `crawl-ticks` 0.96x.

- `slug_vm::Code` frees its value after an acquire load of its count rather
  than an acquire fence, as `Arc` does under ThreadSanitizer, which does not
  model fences: with the fence, a closure freed on one thread after its last
  use on another read as a race (CI, `fork/channel-relay`). The ordering is
  the same; closure-heavy workloads measure 1.00x. `scripts/tsan-forks.py`
  prints both stacks of a report.

- ThreadSanitizer builds keep the system allocator (`--cfg slug_sanitized`,
  set by `scripts/tsan-forks.py`): TSan sees only the `malloc` and `free` it
  intercepts, so memory mimalloc freed on one thread and reused on another,
  as a fork's posted work is, read as a race on Linux CI. The typed native
  tests stage each clutch they rebuild in a directory of its own: a native
  library now stays loaded once its module initializes, and Windows cannot
  replace a loaded library.

- `make ci` passes with `threads`: the workspace allows clippy's
  `arc_with_non_send_sync`, since `slug_vm::Shared` is `Arc` there while
  values and hosts stay unsendable by type (the sendable check and
  `sync::Sendable` vet what crosses threads); the fork work is formatted, and
  the language support matrix says forks run on worker threads.

- The `slug.os.signal` tests run in builds without `concurrency` too: a
  program that keeps running after a signal now spins in `recur` rather than
  waiting on a timer, which those builds lack, so `select { after }` ended
  it with an error before the signal could (CI's slim run on Linux).

- `--metrics` and `--profile` count what forks do. A fork's island kept
  counters of its own that were dropped when it settled, and did not sample
  call stacks at all; now it samples when its spawner does, and both join
  the spawner's when the fork settles (counts and times add, peaks keep the
  larger). A fork's loop now counts as the same loop in a spawned task does
  (140 027 instructions, where the fork's used to show 19).

- A fork's host calls (importing an initialized module, configuration,
  warnings) no longer wait for their spawner to wait. Each thread's inbox
  has an attention flag, raised when a fork queues a host call or the
  thread's own fork is cancelled; every call, return, and `recur` of any VM
  on the thread reads it, in place of the cancellation check, and serves
  the queued calls. A spawner busy in a loop used to stall its forks until
  it next waited. Against bcc7e4c (5 interleaved PGO rounds): geomean 1.00x
  tuned, 1.01x hold-out; the outliers re-measured over 11 rounds at 1.00x.

- Debug builds check the rule that lets threads read binding cells and
  module tables without a lock: a cell another thread has reached panics if
  it is written while any fork runs, at the write, whether or not the two
  overlap in time (`slug_vm::sync::solo_check`). A panic on a fork's thread
  becomes that fork's error rather than leaving its spawner waiting.
  `scripts/tsan-forks.py` runs the fork fixtures under ThreadSanitizer, and
  CI runs it on a pinned nightly.

- A fork calls module functions as fast as the main thread does. Every call
  to a closure from outside the fork took the general call path to check
  its captures, even with none to check, and its copied arguments made `+`
  copy strings it could have appended to; only closures with captures take
  it now. Task views hash variables by address with one multiply instead of
  SipHash. Experiment 2 on one fork: 16.8 s to 14.5 s, against 13.9 s on
  the main thread; on eight forks 4.12 s to 3.7 s, as fast as the workers
  that initialized their own modules (3.7 s). Against f7c695a (5
  interleaved PGO rounds): geomean 1.01x tuned, 1.03x hold-out; the
  outliers re-measured over 11 rounds at 1.00x.

- A program's string constants are never counted either, once its module
  has initialized: strings use `slug_vm::Code`, and each program is walked
  once when it becomes immortal. A constant pushed on every call no longer
  contends across forks: 4M calls to `len("a")` took 0.39 s on eight forks
  and now 0.08 s (0.36 s on one). Experiment 2 on eight forks, paired runs:
  4.36 s to 4.12 s, 4.1x one fork. Against 35b7abe (5 interleaved PGO
  rounds): geomean 1.00x tuned, 0.99x hold-out.

- Code that forks share is never counted once its module has initialized
  (`docs/decisions/2026-11-08-immortal-code-objects.md`). Under `threads`,
  programs, closures, global tables, and native functions use
  `slug_vm::Code`, a reference-counted pointer whose count stops when its
  module finishes initializing: cloning or dropping it then only reads the
  count, so forks on many cores call shared functions without contending
  for their cache lines. 4M calls to a shared module function: 1.75 s on
  eight forks before, 0.12 s now (0.55 s on one). Experiment 2: 16.7 s on
  one fork, 8.7 s on two, 5.0 s on four, 4.4 s on eight, 3.8x, as against
  3.9x for workers that each initialized their own modules. Builds without
  `threads` keep `Rc`. Miri and ThreadSanitizer find nothing. Single
  threads gain too, since an immortal object's clone and drop skip their
  atomic operation (5 interleaved PGO rounds against 4509a8e: geomean 0.98x
  tuned, 0.99x hold-out; Crawl's workloads 0.96-0.98x). A first version,
  which inlined the freeing path into every drop, measured 1.03x and 1.04x.

- A call no longer clones its closure's program to find the chunk it runs;
  it borrows it. The clone was an atomic count on the one program every
  fork shares, made on every call, so calls stopped scaling across threads
  even to a fork's own closures: 4M calls to such a closure took 0.37 s on
  one fork and 0.43 s on eight, and now 0.08 s on eight. Experiment 2 on
  eight forks: 7.0 s to 5.9 s.

- A call no longer counts its program and global table: a closure always
  holds both, and its frame borrows them from it, so entering a function
  takes one reference (the closure) instead of three. Under `threads` those
  counts are atomic on objects every fork shares, so this is where forks
  contended. Experiment 2 on eight forks: 8.2 s to 7.0 s (one fork
  unchanged).

- Fixes from rerunning experiment 2 (Crawl's pages drawn by real forks):
  forks calling the same typed native at once could crash or corrupt
  values, since the native adapter counted its per-binding state with
  single-threaded `Rc`s on every call; it now borrows that state for the
  call instead, which is also cheaper. A fork's own copy of a `task var` is
  updated in place, as a `var` is, rather than copied whole on every
  update (24 s to 14.7 s for one fork drawing 1000 players). A fork reads
  a `val` through its global slot cache, and the cache is written only when
  it changes. A fork busy computing is cancelled too: an island checks its
  cancellation flag at every call, return, and `recur`, so a failed
  sibling stops it and the forks it started (`fork/cancel-busy`,
  `fork/cancel-nested`). New `typed_core` test
  `forks_call_typed_natives_at_once`; new fixture `fork/task-var-update`.

- Fix: forks exchanging messages could both wait forever, reported as
  blocked. A `select` checked its channels and then parked on them as two
  steps, so a send and a receive on different threads could each see the
  other absent and both park. A `select` about to wait now locks all its
  channels, in one order, through its last check and its parking, and the
  first wake to claim a `select` takes it, so no other case is taken as
  well. A thread about to sleep also checks for work posted to it a moment
  before, which the program's deadlock count could otherwise miss. Found by
  a new fixture, `fork/channel-relay`, in which three producers, a relay,
  and two consumers trade 6,000 messages. ThreadSanitizer finds no race in
  the fork fixtures (CLI built with `-Zsanitizer=thread` and `build-std`).

- Phase 4 of `fork`: forks run in parallel. Under `threads`, each fork its
  nursery admits moves to a worker thread as an island, a VM with its own
  scheduler; tasks it spawns run there with it. Workers are pooled, and a
  new one starts when none is idle, so forks waiting on one another never
  wait for a thread. A fork reaches its spawner only through its result,
  channels (a wake for a task on another thread is carried there to run),
  cancellation, and its host, whose calls are served on the spawner's
  thread; one `Sendable` wrapper is the only claim that any of it may cross
  threads. A fork nothing can wake is reported blocked, as a spawned task
  is: the program's threads count those asleep, and when all are, the root
  reports it. An entry program's `var`s are binding cells, as a module's
  are, so no global table changes once forks run. Eight CPU-bound forks
  run 5x faster than in sequence on an eight-core machine. Known gaps: a
  fork busy computing is cancelled only at its next wait; a fork's host
  calls wait until its spawner next waits; islands' metrics are not merged.

- Phase 3 of `fork`, first step: a `threads` build feature, on by default
  for the CLI, counts the VM's shared references atomically (`Arc`), so its
  values, closures, programs, and channels can later be shared with forks on
  other threads. Builds without it, embedded ones among them, keep `Rc`.
  Hosts and tests name the type as `slug_vm::Shared`. Measured against the
  `Rc` build (11 interleaved PGO rounds): geomean 1.01x tuned, 1.00x
  hold-out; Crawl's game 1.06x and closure-heavy code up to 1.06x. The
  inline caches in shared bytecode, each function's global slots and each
  map-key lookup's hint, are relaxed atomics, which cost nothing measured
  (0.99x on tuned workloads). Compiled
  chunks record a capture's name only when it is a `var`, the only name a
  fork's errors use. Module binding cells and global tables are
  `SoloCell`s rather than `RefCell`s: forks on other threads may read them
  at once, which a `RefCell`'s borrow count would race on. Each is written
  by one thread or only before any fork exists, so release builds read and
  write them with no bookkeeping; debug builds still check borrows.
  Under `threads`, a channel's queues sit behind a mutex, its native
  producer slot is a `OnceLock`, and whether it has crossed into a fork is
  an atomic flag; other builds keep their single-threaded cells. A
  binding's recorded kind, a native function's thread-safe flag, and a
  native module's registration sets are thread-safe too; a `threads` build
  asserts at compile time that binding names and strings are `Send + Sync`.

- Phase 2 of `fork`: forks run. A fork sees its captures and every module
  `var` as they were when it started; changing either fails, as does
  calling a function made outside it that captures a `var`, awaiting a task
  handle from outside it, returning or sending a task handle, resource, or
  such a function, calling a native function its clutch does not declare
  thread-safe, initializing a module, or starting while a module
  initializes, each a `fork` runtime error. Every task, spawned or forked,
  owns a copy of each `task var`, taken from its spawner. Forks run one at a
  time on the owning thread for now; all 30 fork conformance fixtures pass.
  Chunks record what each capture holds; hosts share a registry of module
  variables (`VmHost::module_variables`) and say whether a module has
  initialized (`VmHost::module_initialized`). The CLI's and REPL's
  builtins are declared thread-safe.

- `fork` may be typed at the REPL prompt: an interactive entry runs after
  the earlier ones have finished, so it is not reported as forking while a
  module initializes. REPL entries now get the other compile-time fork
  checks, which they skipped before.

- Phase 1 of `fork`: the language accepts `fork { ... }` and `task var`.
  `fork` is a reserved word and compiles to its own instruction, which
  reports that `fork` is not implemented yet until the runtime lands; `task`
  is a modifier only directly before `var` at module top level, so it stays
  usable as a name. The compiler reports what it can see: an assignment
  inside a fork to a binding declared outside it, other than a `task var`
  (`fork_write`); a fork in module top-level code
  (`fork_during_initialization`); and a fork whose result is a task handle
  or resource (`unsendable_value`). Module metadata and `.cslug` artifacts
  record `task var`s, and a clutch manifest's native function can declare
  `thread_safe = true`, as the core clutch's pure functions do. The
  specification and grammar describe forks and `task var`. Seven of the
  fork conformance fixtures now pass. The fixture runner rejects a
  `stderr_contains` fragment that the fixture's own source or path
  contains, since a diagnostic quotes both.

- Phase 0 of `fork`: the behavior of `fork` and `task var` is written down
  as 30 conformance fixtures in `tests/conformance/fork/`, covering
  snapshots, the write rule, sendable values, channels, nurseries, module
  initialization, and imports, and as two VM tests for native functions and
  resources. Fixture sidecars gain `pending`, which a fixture must keep
  failing until its feature lands, and `stderr_contains`, which checks a
  diagnostic's content without fixing its wording. The decision record now
  says a closure that captures a `var` is not sendable.

- Accepted a decision for parallel tasks: `fork { ... }` starts a task
  that sees a snapshot of its captures and every module's globals and may run
  on another core, while `spawn` keeps its meaning. A fork's writes to shared
  `var`s are checked errors, except to a module's `task var`s, which every
  task, spawned or forked, owns a copy of. Channels cross forks. Forks behave
  the same on single-threaded hosts, and threads are the default build on
  every multi-core target. A fork shares every `val` and copies only the
  `var`s, measured at about 1 µs for Crawl's 28.

- New core module `slug.bytes`: `find(data, needle, from = 0)` and
  `findAny(data, set, from = 0)` search bytes natively for a sequence or
  for any byte of a set, giving the offset or nil, and throw a
  `bytes.range` error for a `from` outside the bytes. They are the native
  searches `slug.string.split` and `slug.fmt.json` use, which keep their
  own bindings to them: through the module, the extra call per search made
  Crawl's history about 3% slower. The C searches now give -2 for a `from`
  out of range, so the module checks it only when nothing is found.

- `slug.fmt.json.stringify` writes a string with nothing to escape whole,
  found with a native byte search (`slug_core_find_any`), where it looked
  at every character in Slug. Crawl finds each chunk's players once while it
  draws pages (`game.steady`), where it sorted them again for every player.
  A player no longer looks around again when nothing they would see has
  changed: what they remember holds terrain, items, graves, and remains,
  so where they stand and a count of each nearby chunk's changes say when.
  Whether a square holds a player no longer sorts every player in its
  chunk, which made each player's arrival slower than the last. With 100
  players in the starting town a tick takes about 0.22 s, from 0.35 s, and
  200 players join in half the time; what pages are sent is unchanged byte
  for byte.

- `slug.string.split` finds its separator in native code: the core clutch's
  library gains `slug_core_find`, a byte search, so splitting costs a few
  native calls per part where it sliced and compared at every character.
  `slug.string.sort` merges bottom up, without slicing at each level or
  measuring both halves at every step, and runs about 2.5 times as fast.
  Both give the same results as before. Crawl, with 100 players in the
  starting town, ticks about 10% faster; it joins players about 15% faster.

- Crawl's pages are sent only what changed: after each tick, the map, and
  each other part of the game (the line above the map, a menu, the end of
  a game, the log, what is in view, the stats, and the pack) when what it
  shows changed, drawn only then. The page swaps each part in by its id.
  The whole game's HTML was drawn and pushed for every player every tick.
  Maps are drawn by the page by default now (`--render=server` sends them
  as HTML). With 100 players in the starting town a tick takes about
  0.4 s, from 0.9 s with whole pages.

- Crawl's web front end can have each page draw its own map:
  `play.slug --render=client` (or `serve`'s `render` option, or
  `web.renderMaps("client")`) sends each player what they see as data, in
  `map` events, and a `<crawl-map>` element in the new `crawl-map.js` draws
  it, square for square as the server would; the rest of the game is still
  HTML from the server, swapped in by HTMX. The server still decides what
  each player sees. With 100 players in the starting town a tick takes
  about 0.5 s, from 0.9 s. Server-drawn maps stay the default for now.

- Counting builds (`--features metrics`) sample a Slug program's call
  stacks when `SLUG_PROFILE` names a file, and write them there as folded
  stacks for flame-graph tools, each function named by its module and line.
  The benchmarking guide shows how.

- Crawl draws each player's page in time proportional to the players in
  view, where it grew with their square: every `@` on the map looked up
  the other players again, sorting every player's id in Slug. With 100
  players in the starting town, ticking takes about 40% fewer instructions,
  and pages are unchanged. A `crawl-crowd` source benchmark ticks 30
  players through the web front end without sockets.

- A program whose tasks spawn more tasks after `main` returns, as a
  server's open connections do while it stops, no longer panics with
  `RefCell already borrowed`: waiting for the remaining tasks held the
  scheduler's task list borrowed while they ran.

- Crawl: a new character no longer freezes the server when the starting
  town is full. Players who leave stay in the world, so with about a hundred
  of them every street inside the walls was taken, and the search for a
  free one never ended; with cooperative tasks, that stopped every page and
  key. A new character now tries 50 random streets, then takes the open
  square nearest the middle of the town, inside the walls or outside them,
  then in the chunks around it, nearest first.

- Assigning a module-level `var` a copy of itself whose last field updates
  that field, as in `player = player copy {memory: player.memory + entry}`,
  updates the field's collection in place when nothing else holds it, where
  it copied the whole map or list. Crawl's ticks run 0.91x as long. Its
  history, which never runs the new instruction, runs about 1.05x as long in
  profile-guided builds: the changed training profile leaves a few hot
  helpers out of the dispatch loop. Compiled artifacts use one more new
  instruction; older `.cslug` files still load.

- Assigning to a module-level `var` updates its collection in place:
  `players = players + {[id]: player}`, `items = items :+ item`, and
  `player = player copy {hp: 3}` copied the whole map, list, or struct,
  because the variable still held it while the operator ran. The Crawl
  clutch's 100 years of history run 0.94x as long; other programs are
  unchanged. A value read from the variable before keeps what it was, and an
  update that fails leaves the variable as it was. Compiled artifacts use two
  new instructions; older `.cslug` files still load.

- The source benchmarks run the Crawl clutch as it ships: `crawl-ticks`
  plays two players through 300 ticks of a fresh world, `crawl-history`
  runs 100 years of its empires' history, and the hold-out `crawl-pages`
  renders the web front end's page through `slug.text.mustache` after each
  of 60 ticks. Profile-guided builds are keyed on the checkout's clutch
  modules too, since these workloads, like `http-server`, import them.

- Compiling is about 5.7 times faster on a large program: the Crawl clutch
  (some 6,600 lines in 13 modules) compiles in 0.07 s, from 0.40 s, and
  starts that much sooner from source. Each imported module is compiled
  once: the compilation that made its type snapshot for its importers was
  thrown away and done again to run it (not when an import cycle cut that
  first compilation short). And the type checker's scopes are shared
  until changed, where each block, branch, `match` case, and function
  body copied every binding's type in scope. Compiled programs are
  unchanged byte for byte.

- `slug run` of a compiled `.cslug` program calls the native bindings of
  the installed clutches it uses (`slug.math`, `slug.string`, SQLite,
  `slug.random.secure`, ...). It used to stop at the first one with
  "foreign function `slug.math.addRaw` is not registered". The clutches
  are activated, and their declarations checked, as an import from source
  does.
- An `import` inside a function resolves from the module that made the
  function, not from the module that calls it. A relative import such as
  `import("helper")` in `sub/lib.slug`, run by a call from `main.slug`,
  used to find nothing, and in a compiled program so did any import in a
  function called from another module (crawl's SQLite saving failed so).
  `describe` resolves its module the same way.
- A module that fails while it is initialized is the cause of the import
  that failed. The error reads "cannot initialize a.slug: list index is
  out of bounds" (code `module`) and its `caused by:` is the runtime error
  itself, with its code (`out_of_bounds`), the failing line, and the
  imports it was reached through. It used to repeat "runtime error:" (and,
  from source, "cannot compile") once for each module of the chain, with
  only the code `module`. New: `ModuleLoadError::Initialization`,
  `InitializationFailure`, `ImportFailure::Initialization`.

- Crawl's factions have leaders: a name and title in the people's style
  ("Warlord Gruk Ashmaw", "Thane Dagna Flintbrow", "Chief Yip the Sly",
  "Lich Morvane the Pale"; human titles are Marshal, Warden and Reeve).
  A leader dies the likelier the longer they lead (most reigns are some 14
  years), may fall when their side loses a battle of a war, and falls with
  the faction's last land; a broken faction rises again under a new one.
  A new leader brings their own temper, rolling the faction's boldness and
  aggression afresh, which also ends the long peaces that set in once
  every faction had calmed to the least aggressive; and a faction now
  declares war on the other side at least 1% of seasons. Events carry their
  leader: "Warlord Gruk Ashmaw led the Blacktusk Horde to war with ...",
  "Wolfby fell to the Sootfang Warren, led by Chief Yip the Sly, in ...",
  "Under Thane Brokk Greybrow, the Stonebrow Clan fought ...", and the
  chronicle tells of successions ("... died; ... leads them now."). Townsfolk
  name their ruler ("... rules us, and taxes us hard."), guards the enemy's
  leader, and captains the leaders of the land below.
- Crawl has battlefields. Every battle and siege is counted in its
  territory's record (`empire.landOf` gives `battles` and `fought`), and
  land fought over five times or more is strewn, as you come into each of
  its chunks, with the remains of battle (`;`, `game.REMAINS`, a chunk's
  `remains`): half a mark for each battle, up to eight a chunk, settlements
  standing kept clear. Walking onto them says "Old bones and broken blades
  lie here, where the Gnash Pack fought the Stonebrow Clan.", and coming
  into the land "Many battles have been fought here." New: `lore.FIELD`,
  `lore.battlefield`, `lore.remains`, `lore.ruler`, `empire.leaderOf`.
  About a sixth of the land is a battlefield after a 100-year history, and
  fewer settlements fall in it (none to four) as the factions fight each
  other more.

- Crawl's factions go to war. A faction at peace may declare war on a
  neighbour, the likelier if aggressive or boxed in with no wild land left,
  the less against its own side if orderly; while at war both sides fight
  across their border most seasons, and peace comes when one side is worn
  down to 70% of its strength, the war passes three years, or their border
  is gone. A faction can fight one war at a time. Wars go into the
  chronicle ("The Gnash Pack went to war with the Stonebrow Clan.", "...
  made peace with ..., the richer by two lands.") and, when they end, the
  annals ("The Gnash Pack fought the Stonebrow Clan until the summer of
  year 3, and took two lands from them."), which keep the latest 40. In a
  100-year history, land now changes hands about ten times as often, with
  a war or two going on at a time, and in play two or three fights a
  season. A faction driven from all its land may rise again at its home
  band two years later ("The Mossback Brood rose again ..."). The home
  band's defence is 125% of a faction's power there, from 150%. Players'
  kills cost a faction half a percent of its strength each (at least 1),
  from a flat 1, so a few dozen in a season tell. Dealers say "Prices are
  up with the war against the Gnash Pack.", and guards "We're at war with
  the Gnash Pack, since the summer of year 30." New: `empire.enemyOf`,
  `empire.bleed` (exported), `lore.war`; `empire.atWar` takes a faction's
  index. A new world's history takes about 40% longer.

- Crawl remembers its players. A character who dies leaves a grave (`_` on
  the map) where they fell, with everything they carried, and their gold,
  laid on the free squares around it for anyone to recover; walking onto a
  grave reads it ("Here lies Mara, level 4, killed by the troll, in the
  summer of year 102."). Deaths go into the chronicle and the annals, and
  innkeepers keep a roll of the latest ("Ask after the fallen"). The annals
  also remember deeds: slaying a dragon, troll, ogre or wraith; a bounty
  claim of 100 gold or more; the first to reach each new depth from 5
  (`world.deepest`; "No one has come this deep before."); and ten or more
  kills of a faction's people in its land in one season, now that kills
  carry their killer's name (`empire.killed(e, key, kind, who)`). The
  annals keep the latest 60 of these; news and legends tell of them like
  any other event. New: `empire.record`, `lore.epitaph`, `lore.fallen`,
  `game.GRAVE`, a chunk's `graves`.

- Crawl's places tell their history. Coming into new land, by an edge or
  the stairs, says where it is and who holds it, and since when: "You are
  now in the shallows under the Ashmoor, held by the Gnash Pack since the
  autumn of year 34." (or "for as long as anyone remembers", or "which no
  one holds"), and how many times it has changed hands, if more than once.
  The stats' "Held by" shows the same "since" when hovered. A ruin's gate
  stone says who sacked it and when ("A broken stone by the gate reads:
  sacked by the Gnash Pack in the winter of year 67."), and a standing
  settlement's walls the assaults they held off. The empire keeps a record
  of each territory, `lands` (`empire.landOf`: since when its holder has
  held it, and how many times it has changed hands); ruins' `place`
  carries the settlement's name as `was`; `game.land` gives `since`; the
  words are `lore.arriving`, `lore.heldSince` and `lore.settlementPast`.

- Crawl's people tell of the world near them. Innkeepers' rumours, half
  the time, are news and legends weighed by how near they happened, how
  lately and how much they mattered: news fades with distance and is
  forgotten after three years, legends fade only with distance, and
  neither carries past a handful of regions. Guards name the nearest land a faction from below
  holds ("The Redaxe Horde hold the land in the shallows under the
  Ashmoor. They're right under our feet."), or the sieges their walls held;
  captains say whose land the bounties are for; traders and quartermasters
  greet you with why prices are what they are ("Prices are up since the
  Hollow Host took the land ..."), or their faction's greed or generosity;
  townsfolk pass on news ("Did you hear? ...") or remember their own
  sieges. Each says it half the time, and their usual lines otherwise. The
  new module `slug.games.crawl.lore` holds all of it; `empire.news` is
  gone, and `empire` exports `clause`, `factionName`, `times`, `dateOf` and
  `atWar` for it.

- Crawl's history is kept as events, not sentences: `{step, kind, by,
  against, at, name}`, the kinds settled, took, repelled, sacked, held, and
  broken (a faction driven from the last of its land), told in words by
  `empire.tell`. The chronicle keeps the latest 40 of them; the new annals
  keep the great ones for good: each siege as one entry, with how many
  assaults it held off and whether it fell, and every faction broken.
  Innkeepers tell legends from them ("Wolfby fell to the Sootfang Warren
  in the summer of year 53, after holding out six times since the autumn
  of year 46."). News that began with a settlement's name no longer has
  it lowercased.

- Crawl has a calendar. Each step of the empire layer is a season, four to
  a year: a season is 15 minutes of play (`--empire` now defaults to 6000
  ticks, from 400), and a year about an hour. The stats show the date
  ("Late spring, year 101"), and everyone playing is told when a new season
  comes ("Summer comes."). `--history=N` counts years, now 100 by default,
  run as 400 seasons; about two of a world's settlements fall in that
  time, none to five. A world saved before this keeps its old pace;
  start it again with `--new`.

- Crawl has eight more monsters, for nineteen: giant rats and wolves on the
  surface and in the shallows, goblins (with the orcs), giant ants,
  skeletons and wraiths (with the undead; a wraith's blows can sap
  strength), ogres (with the trolls), and, from depth 10, dragons, rare and
  alone, which never breed. The eval's eleven kinds keep their places and
  now live on below depth 8, to depth 12 and every depth beyond. The new
  module `slug.games.crawl.bestiary` is the table the game uses, with the
  flags `rare`, `solitary` and `weakens`; `slug.games.crawl.data` stays as
  the eval generates it. Forts post bounties on the new kinds of the
  peoples below.

- Crawl's players can name their characters: the page's header shows "You
  are" and the name, which is a box to type a new one in (`POST /name`).
  The new name, tidied to one line of at most 20 characters, takes on the
  next tick; the player is told, and so is everyone in sight ("Player 1 is
  now known as Aria."), and a new character after death keeps it. The
  engine takes it as the key "name" with `text`, as it does "say".

- Crawl says what a full pack leaves behind: "Your pack is full; you leave
  a potion of healing." (or, unidentified, "an amber potion"), and at a
  market "Your pack is full; there's no room for a scroll of identify."
  The eval's reference keeps its plain "Your pack is full.".

- Crawl's worlds have a history. Before anyone comes, a new world's empires
  live through years of history (`--history=N`, see the calendar above; the
  engine's `newGame` runs none unless `options.history` asks), about a
  second at start. In those years
  the factions from below can besiege settlements next to the land they
  hold; walls double a settlement's defence, but every siege it holds off
  wears them down, and one that falls is a ruin from then on. Most worlds
  lose a few of their settlements; the start town always stands.
  A ruin is the settlement as it stood, left to the years: walls fallen in
  or overgrown, doors gone, roads and floors grown over, no one there,
  monsters welcome, and the way down inside; the dungeon under it, down to
  depth 3, holds what the fallen left behind. Players arrive with the
  chronicle full, and innkeepers tell of falls ("Elmby fell to the Redaxe
  Horde in the summer of year 32. They say its cellars were never
  emptied.").

- Crawl has an empire layer. The world's regions, four chunks across, are
  held at four bands of depth (the surface, the shallows, the middle and
  the deep) by eight factions of six peoples: humans and dwarfs above;
  kobolds, orcs, trolls and the undead below. Each faction has a name in its
  people's style, a home band, and four traits (bold, aggressive, orderly,
  greedy) that shift as it wins, loses, or lives in peace. About once a
  minute (`--empire=N`, default 400 ticks) factions earn from their land,
  turn wealth into strength, which fades with distance from home, and push
  into the land beside theirs, settling wild land or fighting for held land;
  towns and forts stay human. What happens goes into a chronicle that
  innkeepers now tell as news. The layers below follow: a people's monsters
  thrive where their faction holds the land and fade elsewhere; players'
  kills weaken the faction; markets charge more while their holder is at
  war, and more or less as it is greedy; and a new captain in each fort
  pays standing bounties, a price a head, for the peoples below its region,
  for kills made in that region. The stats show who holds the land you are
  in. The new module `slug.games.crawl.empire` holds the rules, as pure
  functions; worlds saved before gain an empire when they load.

- Crawl's monsters live in populations. A region layer visits each chunk no
  one is in once every 20 ticks (`--region=N`), a share of the chunks each
  tick: there its monsters breed, up to what the chunk holds (two on the
  surface, four at depth 1, rising to eight), die off, faster away from
  the depths they belong to, crowd out the weakest, and move on to the
  chunks beside them, across edges and up and down stairs; an empty chunk
  can gain a wanderer, and loot turns up now and then. Chunks not made yet
  but beside ones that are keep their monsters as counts, which become
  real monsters when someone first goes there. Chunks someone is in, and
  towns and forts, are left alone. This replaces restocking after an
  absence (`--restock` is gone). The new module `slug.games.crawl.region`
  holds the rules, as pure functions of counts; the engine's snapshot and
  `changes` gain `populations`, which the store keeps in its own table.

- Crawl's surface has towns and forts, placed from the world's seed on land:
  a town nearest the middle, where every new character starts, and about one
  more town for every 200 chunks and a fort for every 250, each filling a
  chunk. A town has walls with four gates and roads out, a market, an inn,
  houses and guards; a fort is a palisade around a way down, with guards and
  a quartermaster. Their people are characters, who stand in place: walking
  into one opens their menu. Traders and quartermasters sell at fixed prices
  (what is bought is known for what it is) and buy for half, but not what you are wielding or wearing; innkeepers tell
  rumours (hints, for now) and sell a meal, which fills you, and a bed,
  which heals you; guards and townsfolk talk. Settlements never get
  monsters. The new module `slug.games.crawl.town` places and builds them
  and holds the prices and what people say. Worlds saved before this gain
  settlements on load, but chunks already made stay as they were, so
  `--new` gives a world with its start town.

- Crawl's players can meet. Walking into another player opens a menu over
  the map, which takes no time: Talk, a list of phrases one key each
  ("Hello!", "Follow me.", "Help!"…), and Give, an item from the pack or
  gold, which the other player gets at once. A box above the game (`/` to
  type) says anything up to 80 characters to everyone in sight. Running
  stops at another player without a menu, and players cannot attack each
  other. The engine adds `menu(id)`, `PHRASES`, and a `text` argument to
  `command`, for the key "say"; the web server adds `POST /say`.

- New core module `slug.os.signal`: `notify(["int", "term"])` returns a
  channel that receives `"int"` for Ctrl-C (SIGINT) and `"term"` for
  SIGTERM (Ctrl-Break on Windows) instead of the program ending, so it can
  stop the way it chooses, running its `defer`s. A second signal of the
  same kind ends the program at once. Crawl's `play.slug` uses it to save
  the world when it stops, and its web server ends open pages' streams
  when its listener closes, so the program can finish.

- Crawl's world is saved in SQLite, through `slug.db.sqlite`, and outlives
  the server: `play.slug` keeps it in `crawl.db` (`--db=PATH`), writes what
  changed every 20 ticks (`--save=N`), about a millisecond a player, and
  on start carries on the world the database holds, with every player's
  character waiting for their browser. `--new` starts a new world in its
  place. The new module `slug.games.crawl.store` keeps each chunk, player
  and remembered chunk as a row of JSON; the engine's `changes()` says
  what changed since it was last asked, and `web.resume` carries on a
  saved world.

- Crawl's world has a surface and bounds. Depth 0 is open country (ground,
  scrub, woods, lakes and rocky hills) drawn from smooth noise over the
  whole world, so it runs on across chunk edges and any open square of an
  edge leads across; each surface chunk has a way down (`%`), and depth 1's
  stairs up (`<`) lead back to it. Outdoors players see in daylight about 18
  columns across and 9 rows up and down, not through trees or rock, and on
  into the chunks beside theirs. The world is 32 by 32 chunks (`--size N`):
  the surface ends in sea, and dungeon edges at the bounds have no opening.
  New characters start on the surface near the middle. The engine adds
  `inView(id)` and `viewKey(x, y)`, so a page works out what a player sees
  once per render.

- Crawl's chunks have shorter corridors, with rooms as varied in size as
  before: rooms sit nearer the middle of their cells, at most one cell in a
  chunk is gone, and there are at most two extra corridors. Over 200 chunks,
  corridor squares fell from about 150 to 125 a chunk, and the longest
  straight corridor from 24 squares to 19.

- Crawl has touch controls: on a touch screen a bar stays at the bottom of
  the page, with a pad of the eight directions (Wait in the middle) and
  Run, which while on makes every direction run, Stairs, and Wait.

- Crawl's map is a window that follows the player: centred on them at
  first, it scrolls only when they come within a quarter of its width or
  height of an edge, and it is stitched from the chunk they are in and the
  chunks they remember around it, so walking through an opening scrolls on
  instead of jumping to a new map. The page sizes the window to fit (at most
  80 by 22) and asks for it on `/events?cols=&rows=`; on a narrow screen the
  panels go below the map. The engine adds `view(id, left, top, cols, rows)`.

- The `slug.random.secure` clutch gives unpredictable random numbers from
  the operating system's secure generator (`arc4random_buf`, `getrandom`, or
  `BCryptGenRandom`), through a small C library: `bytes(n)`, `token(size)`
  (hex, 128 bits by default), and `seed()`. Crawl's player cookies are now
  such tokens, so no one can guess another player's, and `play.slug`
  without `--seed` starts a fresh world each time and prints its seed.

- Crawl's chunks restock: one that no one has been in for 2000 ticks (about
  5 minutes; `play.slug --restock N`) gets fresh monsters and items, by the
  rules that first stocked it, when someone next enters it. Its rooms and
  corridors stay, and so do items players dropped there. `newGame` takes
  `{restockAfter}`.

- Each item in Crawl's pack panel has its own buttons: the use that fits
  it (Eat, Quaff, Read, Wield, Wear, or Take off) and Drop, shown only when
  they would do something. `POST /use` takes `action=drop` to drop an item.

- `slug.net.http` streams a response whose `body` is a channel of strings or
  bytes, such as server-sent events: it writes each value as it arrives and
  ends the response, and the connection, when the channel closes. When the
  client goes away, the server closes the channel, so the next send to it
  fails.

- Crawl's world runs on a tick (150 milliseconds by default; `play.slug
  --tick MS`). Keys queue for the next tick, at most four ahead per player,
  and each tick carries out one per player; monsters move every fourth tick
  (`--pace N`) whether anyone pressed a key or not, in each chunk where
  someone is playing. Open
  pages receive their game's HTML over server-sent events (`/events`) after
  each tick that changed it. A player whose page is closed is away, and their
  chunk stands still unless someone present is in it. The engine adds
  `tick(actions, present, monsterEvery)`; `command` still plays one turn per
  key.

- Several people can play Crawl's world at once: a `crawl` cookie names
  each browser's player, and a browser without one joins as a new player.
  Each command still advances the world at once. Players see each other as
  `@` in their own colour and in the In View panel, block each other, and
  each keeps their own log; each monster goes for the nearest player in its
  chunk. The engine's functions take a player id (`join`, `command`,
  `text`, `here`, `playerOf`, `others`, and the rest), and `newGame` starts
  an empty world.

- Crawl's world is endless: chunks of one map each, at (x, y) on every
  depth, generated from the world's seed when first entered. Walking off a
  map through the opening on its edge enters the next chunk, and stairs lead
  down and back up (`enter` takes either). A player who dies starts again
  as a new character on depth 1, in the same world. The Orb and its win are
  gone until the game has a new goal, and below depth 8 monsters come from
  depth 8's table.

- Crawl's engine keeps its state as a world (seed, turn, item appearances,
  and levels by depth) and a player (position, depth, stats, pack, what they
  have identified and remember, and their messages), the first step towards
  an endless world that several people play. `current()` returns `world`,
  `levels`, and `player`, `here()` the player's level, and snapshots hold
  the same. Games play exactly as before.

- `slug.random` generators have `state()`, where the sequence has reached;
  `generator(state)` continues from there, so a saved game can resume its
  random numbers exactly. Crawl's engine now draws from `slug.random` in place
  of its own copy of the generator, and plays exactly as before.

- Crawl's web front end draws the game from Mustache templates in its
  clutch's assets (`page.mustache`, `game.mustache`, `pack-item.mustache`)
  with `slug.text.mustache`, and serves its style and script as asset files.
  `slug.games.crawl.web` now builds only the data the templates show.

- The `slug.text.mustache` clutch renders Mustache templates:
  `parse(template)` and `render(template, data, partials)`, with variables,
  sections, inverted sections, comments, partials, set delimiters, and
  inheritance, and syntax errors at exact lines. It passes the Mustache
  specification's tests for those modules. It is the Mustache eval project's
  reference, which agents' runs of that project do not see.

- A clutch can ship other files, such as scripts or images, in an `assets`
  folder. `asset("htmx.js")` in one of its modules, test files, or programs
  embeds that file's bytes when the module compiles, so `.cslug` artifacts
  carry it and nothing reads it at run time. A name that is not a string
  literal, or that names no file with exactly that spelling, is a compile
  error with the code `invalid_asset`. `slug.games.crawl` now ships htmx as
  `assets/htmx.js`, unchanged, in place of a generated Slug module.

- `slug.net.http` adds `mediaType(name)`, a file name's media type from its
  extension, such as `text/javascript; charset=utf-8` for `htmx.js`.

- The `slug.games.crawl` clutch holds Crawl, the roguelike from the agent
  eval: its engine, unchanged apart from module names, and a web front end,
  `slug.games.crawl.web`, served by `slug.net.http` and drawn with a
  vendored HTMX. `slug clutch/slug.games.crawl.clutch/play.slug` serves it
  on port 8080. Eval runs never install it.

- `slug.net.http` adds `form(request)`, which decodes a
  `application/x-www-form-urlencoded` body's fields as the query is decoded.
  A handler that throws an `http.reject` error, as `form` does for a body
  that does not decode, is answered with that error's status instead of
  `500`.

- Prepending to a list that nothing else holds shifts its own storage
  instead of copying it into a new one.

- List patterns bind plain names and skip `_` items without a recursive
  match, and no longer copy the list they match. `[head, ...tail]` loops
  such as `slug.std`'s `map` run about 0.97x as long.

- A function whose body is a `match` on several parameters tests each
  parameter where it is, instead of building a list of them on every call.
  `slug.std`'s `map`, `filter`, and `reduce` are such functions:
  programs that use them heavily run about 0.75x as long, and Crawl 0.90x.

- On 64-bit targets a value's kind tag fills a word, so every value copies
  as three whole words. Programs run about 0.92x as long: Space Invaders
  and the HTTP reference server 0.92x, Crawl 0.94x. Values stay 24 bytes,
  and 32-bit targets such as the ESP32-S3 keep their 16-byte layout.

- The VM no longer records each instruction's source span as it runs, and
  looks it up from the call frame only when an error needs it. Each
  instruction also reports its result to the dispatch loop more cheaply.
  Programs run about 0.98x as long: Space Invaders and Crawl 0.96x, the
  HTTP reference server 0.98x.

- The VM fetches each instruction without reloading its position through
  the call frame, and reads ordinary locals directly. Programs run about
  0.96x as long: the HTTP reference server 0.91x, Space Invaders 0.93x,
  Crawl 0.94x.

- Arithmetic, comparisons, and bitwise operators on two integers or two
  floats compute without copying their operands. Space Invaders runs 0.88x
  as long, the HTTP reference server 0.93x, Crawl 0.94x, and recursive
  `fib` 0.82x.

- `make bench-source` also reports each Slug / Python ratio with both
  runtimes' startup time subtracted, from a new `startup` workload. The
  benchmarking guide recommends a current CPython reference: against CPython
  3.15 without startup, Slug runs the measurable workloads 3.4x as long.
  Python twins that looped at module level now run inside a function, like
  their Slug versions.

- The `slug` executable uses the mimalloc allocator. Allocation-heavy
  programs run faster: the HTTP reference server 0.87x as long, Crawl
  0.90x, and the hold-out benchmarks 0.89x overall. `shared-append`, which
  copies a growing list on every step, runs 1.24x as long.

- Release executables are profile-guided builds (`make release-pgo`),
  trained on the benchmark workloads. They run them 0.86x as long as the
  ordinary release build, including the hold-out workloads they never
  trained on. `make bench-source` and `make bench-ab` now measure
  profile-guided builds; `BENCH_AB_ARGS=--no-pgo` compares ordinary ones.

- Add the marketing favicon and Slug logo as reusable SVG assets in
  `docs/assets/`.

- The bitwise operators `&`, `|`, `^`, `<<`, and `>>` with a constant right
  operand, such as `value & 0xFF`, also run as one instruction. Space
  Invaders runs 0.96x as long.

- An operator whose right operand is a constant, such as `buffer[i] == 10`
  or `g.player.hp - 1`, runs as one instruction instead of two when its
  left operand is computed. Programs gain broadly: the HTTP reference
  server and Crawl run 0.96x as long, Space Invaders 0.98x.

- A call to a function the module declares at its top level, such as a
  recursive call, runs one instruction fewer: when its arguments cannot run
  code, the call reads the function by name after evaluating them instead
  of loading it first. `fib` runs 0.93x as long, `function-call` 0.91x,
  `binary-trees` 0.95x, and `defer-errors` 0.93x.

- `if` conditions and match guards branch directly instead of computing a
  value first: `&&` and `||` become jumps, and `!`, `!=`, `>=`, and `<=` no
  longer run a separate negation. Space Invaders and the HTTP reference
  server run 0.98x as long.

- Each `match` case runs one instruction to test its pattern instead of
  four, and no longer copies the matched value first. Programs that match
  heavily gain most: the Tiny interpreter and the `expression-evaluator`
  benchmark run 0.93x as long, `binary-trees` and `higher-order` 0.95x.

- A `val` declared inside a function binds its value directly instead of
  running the general pattern matcher, which took four instructions for a
  plain name. Space Invaders runs 0.95x as long, the Tiny interpreter 0.95x,
  and `word-frequency` 0.92x.

- Statements no longer push a `nil` only to discard it. A declaration or
  `defer` in a block, and an `if` without `else` used as a statement, now
  compile to fewer instructions: the HTTP reference server dispatches 10%
  fewer and runs 0.96x as long.

- Appending to a list in a loop no longer copies the whole list on every
  iteration when the loop body also creates a closure. Ownership analysis
  used to assume a closure might capture any local, so a read before the
  closure always copied; it now uses the closure's actual captures. A
  20,000-step loop of this shape went from 1.20 s to 0.02 s; other
  benchmark workloads, none of which have this shape, are unchanged. A new
  `closure-accumulate` workload covers it (0.11x).

- A `slug` built with the `metrics` feature prints the VM's internal counters
  after a program finishes when `SLUG_DUMP_METRICS` is set.

- Reading a map field by name, as in `game.player.x`, is faster. Equal
  string constants now share one allocation across a program, so equal keys
  usually compare by pointer, and each such lookup remembers where it last
  found its key and checks there first. An agent's Crawl solution, which
  keeps its state in maps, runs 0.92x as long, and the Tiny interpreter
  0.94x; other workloads are unchanged. A new `crawl-game` benchmark
  workload plays that solution.

- `slug.std` adds `range(end)`, `range(start, end)`, `times(n, f)`,
  `contains(xs, v)`, `any(xs, f)`, and `all(xs, f)`; `slug.math` adds `abs`,
  `min`, and `max`; `slug.string` adds `isDigit`, `isLetter`, and `isSpace`.
  Agents' programs each wrote their own versions of these: counting loops in
  24 of 115 eval runs, character tests in 38, list membership as
  `find(...) != nil` in 16, and `min`/`max`/`abs` in every crawl run.

- An index past either end of a list, `bytes`, or string is now an
  `out_of_bounds` error, in diagnostics and in the value `defer onerror`
  receives, instead of `type`, which it shared with real type errors. Agents
  grouping failures by code counted their own bad test data as type errors.

- Assigning a value that may be `nil` to a `var` that cannot hold it, such
  as `letter = find(...)` after `var letter = ""`, now says so: the message
  names a `??` default and the `var letter:str|nil` declaration, and a
  suggestion inserts ` ?? ""` (or `0`, `false`, `[]`, `{}` by type, with
  parentheses where `??` would bind wrongly).

- Deeply nested source no longer crashes the compiler. A sum of about 1,050
  terms, a long `??` or `else if` chain, deeply nested `spawn`s, or a deep
  `list<list<...>>` annotation overflowed the stack, and a debug build
  overflowed a 2 MiB thread at 21 nested calls. Compiler passes now grow
  their stack as they recurse, on any thread. Expressions may be 4,096
  levels deep, and type annotations and brace-less `spawn` now count toward
  the 256-level nesting limit; deeper source is a `nesting_limit_exceeded`
  error.

- Decoding a hostile `.cslug` artifact no longer aborts or runs for a long
  time. A chunk's arity and local count are bounded like other table counts,
  so a 193-byte artifact with an enormous local count no longer crashes
  `slug report` and `slug run` on a multi-exabyte allocation. The verifier
  keeps each instruction's stack height rather than a copy of its stack, and
  rejects backward and self jumps, which the compiler never emits; last-read
  analysis runs after verification within a 32 MiB budget per chunk. An
  artifact pushing a million values verified in 17.7 s before and verifies
  in 0.05 s now.

- A list or `bytes` slice with a step, such as `xs[::2]`, no longer builds a
  list of the selected positions first; a microbenchmark of stepped slices
  runs in 0.63x the time. A step past the end, such as
  `xs[3::9223372036854775807]`, now selects the start element, as it already
  did for strings, instead of failing with "slice step is too large".

- Native calls such as `len` and the `slug.string` functions read their
  arguments from the operand stack instead of a copy, and no longer scan
  every tracked native resource when they create none. The HTTP server
  reference handles requests in 0.94x the time.

- When `main` fails, its pending tasks are cancelled and the error is
  reported at once, as an explicit `nursery` already did. Previously the
  program kept running its tasks first: one waiting on a timer delayed the
  error until the timer fired, and one waiting in `slug.net.tcp`'s `accept`
  kept the program running forever without printing anything. A successful
  `main` still waits for its tasks.

- A step-1 `bytes` slice, `data[a:b]`, copies its range directly instead of
  collecting every index first. The Space Invaders reference game, which
  builds its video RAM from slices, runs in 0.72x the time.

- The source benchmarks include real programs without a CPython twin:
  `invaders-game` and `http-server`, from the agent evaluation references,
  and the hold-out `tiny-interpreter`. `make bench-source` reports their Slug
  time only, and both runners set `SLUG_HOME` to the checkout when it is unset
  so `http-server` finds the staged `slug.net.tcp` clutch.

- After branches rejoin, a binding's type is the union of its types in them.
  A narrowed `var` that one branch set to `nil` previously kept its narrowed
  type, so `if (x != nil) { if (c) { x = nil }; x + 1 }` compiled and failed
  only when `c` held; it is now a compile error.

- A nil test narrows a string-keyed member of an immutable binding: after
  `r.error != nil`, `r.error` is not `nil` on that path, through `&&`, past an
  early `return`, and in functions defined there. Previously only a name was
  narrowed, so code had to bind the member first. A `var`'s members are not
  narrowed, since an assignment may replace the value.

- `slug.fmt.json` reads and writes JSON: `parse` reads a document into maps,
  lists, strings, numbers, booleans, and `nil`, with every integer that fits
  in 64 bits exact and other numbers correctly rounded, and `stringify` writes
  compact, canonical JSON with sorted keys. Errors are `json.parse` with the
  offset and `json.type`. It is the library an agent wrote in the JSON
  project's json-fixes-2 run, chosen for passing every case and every extra
  check and parsing a 1 MB document in 0.66 s, five or more times faster than
  the others. The project's hidden suite runs as its Slug tests.

- Agent evaluation installs leave out clutch test directories, which hold
  project suites' hidden cases, and modules a project asks agents to write,
  now `slug.fmt.json`. The JSON project's suite gains a case for an integer
  written with an exponent, `7.2057594037927933e16`.

- The core clutch's behaviour is tested in Slug: `@testWith` examples on
  `slug.math`, `slug.string`, and `slug.fmt.toml` functions, which also
  document them, and test files under its `[tests]`. `make check` runs them
  with `make test-clutches`. The Rust tests keep one check of each native
  binding against a freshly built library.

- `slug test` runs a clutch's tests:
  `slug --allow-unexported test ./path/to/name.clutch`. It runs every `@test`
  function and `@testWith` example in the clutch's modules and its declared
  test files, prints each failure with its expected and actual values, and
  exits nonzero when any fail. The new `slug.test` module provides
  `assertEqual`, `assertNotEqual`, `assertTrue`, `assertFalse`, `assertNear`,
  `assertThrows`, and `fail`, which throw `test.failure` errors.

- A clutch declares its test files with `[tests] files = [...]` in
  `clutch.toml`. Each is a module named after the clutch and the file's path,
  so `tests/string.slug` in `slug.core.clutch` is `slug.core.tests.string`,
  and resolves only when slug runs with `--allow-unexported`.

- `slug.fmt.toml` reads TOML documents into maps, lists, strings, integers,
  and booleans, with comments, bare, quoted, and dotted keys, `[table]`
  headers, arrays, and inline tables. Floats, dates, multi-line strings,
  non-decimal integers, and arrays of tables are reported as unsupported.
  Errors are `toml.parse` with the line and column. Data format modules are
  named `slug.fmt.*`.

- `describe(module, unexported = false)` returns a module's top-level
  declarations, each with its name, whether it is exported or mutable, its
  documentation, its tags with their evaluated arguments, and its value, so
  a Slug program can find `@test` and `@testWith` declarations. Unexported
  declarations need the new `--allow-unexported` runner flag, which grants the
  `describe.unexported` permission; without it the request is a `permission`
  runtime error. Builtins now accept named arguments.

- The specification now describes integer arithmetic: when `/` gives an
  integer or a float, the sign of `%`, and `math.div` for an exact quotient
  rounded toward zero. The Tiny project's hidden suite gains a
  `large-division` group, which the reference failed until it used
  `math.div`.

- `slug.math` adds `div(left, right)`, the quotient rounded toward zero and
  exact for integers of any size, where `int(a / b)` loses precision because
  `/` gives a float for an inexact division. `slug.string` adds
  `toInt(text)`, which parses a decimal integer with an optional sign and
  returns `nil` for anything else, including values out of range. Agents
  writing the Tiny interpreter hand-wrote both in most runs.

- Match cases written on one line without a newline or `;` between them are
  reported as ``match cases are separated by a newline or `;` ``, with a fix
  replacing a `,` and a suggested `;` otherwise, instead of
  `expected match case separator`. A function `match` body written with a
  subject, as in `fn(x) match x { ... }`, now says that such a body matches
  its arguments, instead of `expected { after match subject`.

- An assignment that discards a change a call inside it makes is a compile
  error, `lost_update`. In `output = output :+ render(evaluate(x))`, `output`
  is read before `evaluate` runs, so anything `evaluate` appends to it is
  overwritten; the error names the call and suggests binding its result
  first. Agents writing the Tiny interpreter lost nested `print` output this
  way in four of five runs.

- A `|` between match patterns is reported as
  ``alternative match patterns are separated by `,`, not `|` `` with a fix
  that replaces it, instead of ``expected => after match pattern``.

- `i64::MIN % -1` is `0` rather than an integer overflow error; only the
  quotient of that division overflows.

- An unannotated `val` or `var` keeps the part of its value's type that the
  checker cannot infer dynamic, as it is where the value is used directly,
  instead of widening it to `any|nil`. `fn() { val b = parse(); b }` can now be
  used wherever `fn() { parse() }` can, where a list was previously rejected
  with `expected list, got any|nil`; likewise `[parse()]` keeps dynamic
  elements. Annotated bindings and struct fields are unchanged.

- A name that nothing declares is a compile error that suggests the names in
  scope it most likely misspells, as in
  ``unknown name `pirntln`; did you mean `println`?``, with each suggestion
  offered as a replacement edit. Such a name previously compiled and failed
  only when its use ran. Names the runtime provides, the exports of
  `slug.builtin` and the VM's `cfg`, `int`, and `stacktrace`, are known, as are
  the names a `{*}` import selects. When the compiler cannot know every name,
  as in an interactive session, the name is still looked up when it runs.

- Parameter type inference follows paths through the body: a parameter is
  constrained only when every path that finishes constrains it alike. A
  function that returns `a + b` early for strings and later divides `a` now
  accepts strings, where the division made `a` a number everywhere and, with
  dynamic arguments, compiled the early addition as numeric-only, which
  faulted at runtime. A parameter compared with a literal has that literal's
  type on the comparison's path, so `if (n == 0) { 1 } else { recur(n - 1) }`
  still infers `num`. Migration: a recursive helper whose base case returns a
  parameter untouched, such as `gcd(a, b)` returning `a`, now leaves it
  dynamic; annotate it to keep it checked when compiling.

- A line that begins with `-` or `!` touching its operand starts a statement:
  after `val k = f(x)`, a line `-k + 1` is no longer read as
  `val k = f(x) - k + 1`, which failed at runtime with ``unknown name `k` ``,
  and a line `!done` is no longer a parse error. A line beginning with `- `
  (a space after the `-`) or `!=` still continues the expression before it.

- A `var` that starts as `nil` takes the type of its first assignment:
  after `var ahead = nil` and `ahead = next()`, `ahead` is `nil` or a token
  everywhere, including in closures, where it was `any|nil`. A later
  assignment of another type is an error that names where the type came from
  and what to declare:
  ``expected num|nil, got str: `best` is `num|nil`, from its first value `nil`
  and its first assignment at 2:8; to hold both, declare
  `var best:num|str|nil = nil` ``. A `var` with no assignment, or whose first
  assignment's type is unknown, is still `any|nil`; struct fields are
  unchanged. Migration: a `var` that holds several types besides `nil` needs
  them declared.

- Lists, maps, and tasks are covariant: `val mixed:list<num|str> = [1, 2]` and
  `var record:map<str, any|nil> = {kind: "text"}` now check, where element
  types previously had to match exactly. Channels, which also take values in,
  still match exactly. Union normalization drops a member another member
  covers, so a function returning `{a: 1}` or `{a: 1, b: nil}` is typed
  `map<str, num|nil>` rather than a union of the two map types.

- Indexing or slicing a value whose type is a union of collections, such as
  a function's result that is one of two map shapes, now checks each member
  and yields any of their results: `{a: 1}` or `{a: "x"}` indexed by `a` is
  `num|str|nil`. Previously it failed with
  ``operator `[]` does not accept map<str, num>|map<str, str> and str``. A
  union with a member that cannot be indexed, such as `nil`, is still an
  error.

- A type mismatch whose value is a `var` that started as `nil` now says so and
  names the declaration to annotate:
  ``expected num, got any: `held` starts as `nil`, so its type is `any|nil`;
  declare the type it holds, as in `var held:num|nil = nil` ``. A nested
  function sees such a `var` only by its declared type, so state filled in by
  one closure and read by another previously failed with a bare
  `expected num, got any`.

- A function whose unannotated parameters meet in a `+`, `-`, or `*` is typed
  by that operation's overloads only when every value it returns is the
  operation itself. `fn(a, b) { val sum = a + b; [sum] }` was typed as
  returning `num`, so indexing its result failed to check and
  `val total:num = wrap(1, 2)` accepted a list. Other functions keep the
  result their body is checked to produce.

- The specification now states the string escapes: double-quoted strings
  interpret `\n`, `\r`, `\t`, `\b`, `\f`, `\\`, `\"`, `\$`, and octal escapes,
  and single-quoted strings are raw.

- Functions declared in a block with `val name = fn ...` can call functions
  declared later in the same block, so local helpers can be mutually
  recursive, as module-level functions already could. Previously the call
  compiled to a module lookup and failed at runtime with `unknown name`.
  Calling such a function before its declaration has run, or using a value
  the block declares later, is now a compile-time error at the use. A local
  function shadowing an outer one of the same name is now called by functions
  declared earlier in the block too.

- `a < b` is no longer misread as a type application when a `>` followed by
  `(` appears anywhere later in the file, which reported
  `expected > in type application` far from any generic call. Nested type
  arguments may also close with `>>`, as in `list<list<str>>` and
  `id<list<str>>(xs)`, which previously failed to parse.

- A module function named like an implicit builtin now replaces the builtin
  in the checker, as the specification and the runtime already did, rather
  than adding an overload. `fs.close(file)` with an unannotated or
  `nil`-initialized `file` previously failed with
  `ambiguous overload for close`, and `fs.close(channel)` type-checked and
  then failed at runtime.

- `task remains blocked with no runnable work` now reports where the blocked
  task waits, with its call frames: the `select`, receive, or await that can
  never complete. Previously it had no location.

- A `module_not_found` for a module whose file is in a directory above the
  search, as when a test in `tests/` imports a sibling of `tests/`, adds a
  suggestion naming that file, such as `../jobs.slug`.

- `slug.std`'s `map` and `find` accept lists that contain `nil`. `map` is no
  longer generic: its result holds whatever its function returns, so it is a
  plain `list`, where its old signature claimed the input's element type, and
  `val xs:list<str> = map(["a"], fn(s) { len(s) })` type-checked and then
  failed at runtime. `find` takes `list<T|nil>` and still returns `T|nil`.

- A `defer onerror` handler's value, which becomes the function's result when
  it recovers from an error, is now part of the function's inferred result and
  is checked against a declared result type. Previously
  `fn(f) { defer onerror(e) { e } ; f() ; nil }` was inferred to return `nil`,
  so using the returned error, as in `errorOf(...).type`, failed to type-check.

- Reserved words may be map keys, property names, and struct field names:
  `{nil: 1, copy: true}`, `m.copy`, `struct { default = 0 }`. Previously these
  failed with misleading errors such as `expected statement separator` at the
  `:`. A map pattern with a reserved key needs an explicit pattern,
  `{nil: value}`.

- New `??` operator: `a ?? b` is `a` unless it is `nil`, and otherwise
  evaluates `b`. Its type is `a`'s without `nil`, joined with `b`'s, so
  `fs.readLine(file) ?? ""` is a `str` and `counts[word] ?? 0` defaults a
  missing entry. It binds more tightly than comparison and groups to the right.

- A `var` or struct field whose first value is `nil` may later hold any value:
  `var best = nil` then `best = 5`, and `struct { error = nil }` constructed
  with `error: "boom"`, previously failed with `expected nil, got ...`. A
  `val` that is `nil` stays exactly `nil`. An annotated `var` now keeps its
  annotation after assignments: `var x:num|nil = nil`, `x = 5`, `x = nil`
  previously failed, because the first assignment replaced the declared type.
  Inside a nested function, a captured `var` reads as its declared type.

- A function's inferred result now includes the values of its early
  `return`s, and a declared result type is checked at each `return`.
  Previously `fn(n) { if (n == 0) { return "a" } ; 5 }` was inferred as `num`,
  so `val x:num = f(0)` passed checking and bound `"a"`; a recursive helper
  that returned early and ended in `recur(...)` was inferred as `never`; and
  `return "zero"` in a function declared `:num` was not reported.

- A list, call, or other bracketed expression inside a function body or
  other block may span lines, as at module level: `f(1,` then `2)` on the
  next line previously failed with `expected expression` inside any `{ }`.
  An exact map pattern `{| |}` also no longer makes newlines inside later
  brackets separate statements.

- `limit` is now an ordinary name except directly after `nursery`, so
  `val limit = 10` works. A reserved word used as a name now reports
  `` `copy` is a reserved word and cannot be used as a name `` instead of
  `expected match pattern` or `expected parameter name`, and the language
  specification lists the reserved words.

- An `else` at the start of a line continues the `if` before it, so `}` and
  `else {` may be on separate lines. Previously the `if` ended at the newline
  and the `else` failed with `expected expression`.

- A `var` holding a recursive function can be reassigned. The checker cannot
  infer such a function's result, and an unknown result or parameter in a
  function type now matches any type, so `var f = fn(n) { ... f(n - 1) }`
  followed by `f = fn(n) { "new" }` no longer fails with
  `expected fn<unknown, any|nil>, got fn<str, any|nil>`.

- A function declared inside another function can call itself by name, as in
  `val go = fn(n) { if (n == 0) { 0 } else { go(n - 1) } }`. Previously only
  module-level functions could; a local one compiled, then failed when called
  with the error unknown name `go`. A local function that called an outer
  function of the same name, such as `val log = fn(x) { log("> " + x) }`, now
  calls itself instead; rename it.

- Fixed nested closures capturing the wrong binding. A closure created inside
  a function that had already used a captured name, as in
  `fn() { val q = p ; val f = fn() { p } ; f() }`, failed with `capture 0 does
  not exist` or silently read another captured value; a parameter could stand
  in for an enclosing function's local in the same slot, so
  `fn(x) { fn() { x + g } }` read `x` for `g`; and a name captured across
  three or more function levels could resolve against the wrong function.

- A match case's binding or wildcard no longer has the whole subject type: it
  excludes what earlier unguarded cases match whole, such as `nil`. In
  `match fs.readLine(file) { nil => "" ; line => line }`, `line` is `str`, so
  the match can be a function's `str` result; previously `line` was `str|nil`
  and the function failed with `expected str, got str|nil`. A named subject
  narrows the same way inside the case.

- A function whose result does not match its declared type now points at the
  expression that produced the result, with its range, instead of the body's
  opening `{`.

- An integer literal larger than 9223372036854775807 now reports
  `integer literal is out of range; the largest is 9223372036854775807`
  instead of `invalid number`, and offers to append `.0`, making it a float:
  as a fix when the float holds the value exactly, and otherwise as a
  suggestion whose message gives the rounded value. Parse and semantic
  diagnostics can now carry `suggestions`.

- An import of a module that does not exist now has the code
  `module_not_found`, previously `module`, and suggests close module names:
  `import("slug.stdin")` suggests `slug.io.stdin`, and `import("utlis")`
  suggests a sibling `utils.slug`. The diagnostic points at the module name's
  string literal, and each suggestion is an edit replacing it, in a new
  `suggestions` member that holds likely but not certain corrections, separate
  from `fixes`. `defer onerror` sees such a failure with type
  `module_not_found`.

- Text diagnostics now render the same document as `--diagnostic-format=json`:
  after the source excerpt and frames they show the code, expected and actual
  values, native error code, fixes and suggestions with their edits, and the
  cause. The range is underlined rather than marked with one caret.

- An unannotated parameter constrained more than once in its body takes the
  narrower type when one constraint is assignable to the other. A number
  parameter passed on to a helper's unconstrained parameter, as in
  `fn(e) { if (e < 0) { -e } else { helper(e) } }`, previously failed with
  `parameter `e` has incompatible body requirements: num and any|nil`.

- Importing a module whose source does not compile now reports that module's
  own error. With `--diagnostic-format=json`, the `module` diagnostic's `cause`
  is the module's `parse` or `semantic` diagnostic, with its code, location,
  range, expected and actual values, and fixes; previously they were flattened
  into the message. Text output shows the module's error and source line under
  `caused by:`. A module whose own import fails to compile reports the
  innermost failing module. Errors at the end of input now show their source
  line.

- String `len`, indexing, and slicing no longer scan the whole string. Each
  string keeps its character count, ASCII strings index in constant time, and
  others look positions up in a table built on first use, so loops over a
  string's characters are linear rather than quadratic: a JSON parser on a
  130 KB document went from 3.72 s to 0.18 s. `slug.string` adds `chars`,
  which returns a string's characters as a list.

- An unannotated parameter that its body gives no type is now dynamic inside
  the function, so a result returned through it no longer fails static
  checking. `val s:str = go(2, "")` with a recursive helper
  `fn(i, out) { ... recur(i - 1, out + "x") }` previously reported
  `expected str, got any|nil`; it now compiles, and a mismatch is a runtime
  error as for other dynamic values.

- Double-quoted strings support `\b` (backspace) and `\f` (form feed)
  escapes. Previously `"\b"` was an unknown escape and kept its backslash.

- `slug.string` adds `sort`, a stable ascending sort of a list of strings in
  the order of `<`, and `join`, which concatenates a list of strings with an
  optional separator. Both throw `string.type` errors for a non-string element.

- The core clutch adds `slug.string`, the start of a string library. `ord`
  returns a one-character string's Unicode scalar value and `chr` returns the
  character for a scalar value: `ord("é")` is 233 and `chr(8364)` is `"€"`.
  Both throw `string.range` errors for invalid arguments. They are typed
  foreign functions in the core clutch's native library.

- Strings support `<`, `<=`, `>`, and `>=`, comparing lexicographically by
  UTF-8 bytes, so `"Z" < "a"` and `"ab" < "abc"`. Ordering a string against a
  number remains a type error. An unannotated parameter compared with a number
  literal is still inferred as `num`, one compared with a string literal is
  inferred as `str`, and comparing two unannotated parameters no longer forces
  them to be numbers, so `fn(a, b) { a < b }` works for strings.

- Enum cases and struct schema fields can be separated by a comma, one or more
  newlines, or both, with an optional trailing comma, so one case or field per
  line no longer needs commas. Semicolons and consecutive commas are not
  separators. Two members with no separator report `expected comma or newline
  between enum cases` or `... between struct fields`. Struct construction and
  copy still require commas between fields. An enum or struct left open at the
  end of a file reports `expected }` with its safe fix.

- `slug app.slug`, with a bare file name, now imports modules beside the
  program. It previously failed with `cannot read :` because the program's
  directory was taken to be the empty path; `slug ./app.slug` was unaffected.

- Diagnostics offer machine-applicable `fixes` when a fix cannot change the
  rest of the program: inserting a closing `)`, `]`, `}`, or `|}` missing at
  the end of a file, and deleting an unreachable match case whose patterns
  evaluate nothing. A block or match missing its `}` at the end of a file now
  reports `expected }` instead of a missing statement separator. Rust hosts
  apply fixes with `slug_frontend::apply_fix`; `SourcePosition` and
  `SourceRange` are now exported.

- Diagnostics report `expected` and `actual` when known: `val x:num = "a"`
  reports `num` and `str`, and `[1` at the end of a file reports `` `]` `` and
  `end of input`. Rust hosts read `SourceError::expected` and `::actual`.

- `--diagnostic-format=json` and the interactive server now emit the same
  version 2 diagnostic document, defined in `docs/reference/diagnostics.md`.
  `kind` is removed in favour of `code`; every member is always present; the
  command line also reports native error details; and interactive source
  errors use the categories `parse` and `semantic` instead of `source`. The
  REPL shows errors as `semantic error (type_mismatch): ...`.

- Parse and semantic diagnostics carry a `range`: the start and exclusive end
  of the offending source. A type error in `1 + "a"` covers the whole
  expression, and a parse error covers the offending token. `location` is
  unchanged. Runtime diagnostics keep point locations. Rust hosts read
  `SourceError::range`.

- Every diagnostic now has a stable `code`, such as `expected_syntax`,
  `type_mismatch`, or `divide_by_zero`, in `--diagnostic-format=json`
  documents and interactive server diagnostics. Codes name failure classes and
  stay fixed when message wording changes; `docs/reference/diagnostic-codes.md`
  lists them. Rust hosts read source codes as `SourceError::code`.

- `slug report program.slug` (or `program.cslug`) prints a JSON capability
  report without running the program: every module, the modules each one
  imports, `import` calls with computed names, the host-supplied builtins it
  references such as `println` and `cfg`, and its `foreign` and `resource`
  declarations. Reports name modules by import name, so the same program
  reports identically on any machine and two versions can be compared in
  review. See `docs/reference/capability-report.md`.

- Slug values have one JSON form, defined in `docs/reference/value-json.md`
  and available to Rust hosts as `Value::to_json`. Scalars and lists are plain
  JSON; maps, bytes, structs, enum cases, and opaque values such as functions
  are tagged objects. Map entries are sorted, so equal values encode
  identically. `--diagnostic-format=json` documents for thrown errors now
  carry the payload in a `thrown` member, and the interactive server uses this
  form for submitted values and diagnostic payloads.

- Pipeline calls such as `x /> f()` and calls that supply every parameter of
  a function with defaults take the fast call path, and pattern matches no
  longer allocate for their bindings. `slug.std` `map`/`filter`/`reduce`
  pipelines run about 18% faster, and list-pattern-heavy code about 12%.

- The compiler emits fewer instructions for common shapes: a conditional
  jump consumes its test, and an operation between a local and a constant,
  such as `n - 1` or `remaining == 0`, runs as one fused instruction.
  Recursive code runs about 28% faster and numeric loops about 15-20%
  faster. Compiled `.cslug` artifacts that use the new instructions need
  this VM.

- Calls move their arguments into the callee instead of copying them, skip
  redundant environment bookkeeping, and blocks without `defer` no longer
  open a runtime scope. Recursive code runs about 7% faster. A collection
  passed to a function that extends it is no longer copied: a breadth-first
  search that grows its visited map in a helper runs 1.5x faster.

- Building a string with `+` in a loop is no longer quadratic: when nothing
  else holds the left-hand string, `+` appends to it in place. A
  20,000-line report builds 9.5x faster. `Value::Str` holds an opaque string
  type that dereferences to `str`; `Value::string` accepts `&str`, `String`,
  `Rc<str>`, and similar.

- Maps with more than 32 entries keep a compact hash index beside their
  entries, so lookups and updates no longer scan every key. Counting words
  into a 509-key map runs 4.4x faster, and a breadth-first search over a
  3,000-node map 3.2x faster. Smaller maps are unchanged.
- A map literal that repeats a key is now an error: a semantic error for
  constant keys such as `{a: 1, a: 2}` or `{[1]: x, [1.0]: y}`, and a checked
  runtime error for computed keys that collide. Previously both entries were
  stored, so `len`, `keys`, printing, and equality counted the key twice. Use
  `+` to overwrite a key.
- Non-integral numbers such as `1.5` can be map keys, as documented; they
  were rejected with "num cannot be used as a map key".
- `Value::Map` holds an opaque map type; build one with `Value::map(entries)`
  or `Value::Map(entries.into())`.

- Reading a global, such as calling a top-level function, no longer hashes
  its name each time. Each closure caches the global's storage slot after
  the first read. Recursive and call-heavy code runs 7–11% faster.

- The VM dispatches every instruction through one match on the packed
  opcode, with no fallback that rebuilt the builder-facing `Op`. Stack
  access is inlined, and the active code is looked up only when the frame
  changes. Across the source benchmarks this runs about 13% faster (7% on
  the hold-out set), and the release binary is 16 KB smaller. The
  `packed_direct_dispatches` and `rich_op_fallback_dispatches` metrics are
  removed.

- The source benchmark corpus gained seven workloads beyond tight numeric
  loops: list appends to a shared list, `slug.std` higher-order functions,
  naive recursion, `defer` and error recovery, map counting, string building,
  and a small expression evaluator. Three are held out from tuning, so they
  catch optimizations overfitted to the rest. `make bench-ab` times two builds
  with interleaved runs, so host drift cannot pass as a speedup.

- Global reads hash names with FNV-1a instead of SipHash, and runtime error
  construction is kept out of the hot dispatch path. Global-read loops run
  about 20% faster.

- Function calls and `recur` loops run about 20% faster: a return with no
  pending `defer` skips the cleanup queue, an exact positional `recur` moves
  its arguments straight into the frame's locals, and the dispatch loop no
  longer clones the active program's reference on every instruction.

- Appending to a list held only by a local, such as `acc :+ x` or
  `acc + [x]` in a `recur` loop, now extends it in place instead of copying
  it: the VM moves a local on its last read. Building a 20,000-element list
  this way drops from 0.57 s to under 10 ms, and typed SQLite query cost no
  longer grows with the number of rows returned.

- Runtime values shrank from 40 to 24 bytes on 64-bit hosts, which cuts
  the memory used by stacks, locals, lists, and maps. Binary trees at depth
  19 peak at 52.5 MB instead of 68.7 MB and run about 15% faster.

- Reorganized the README around an introduction to the Slug language and the
  slug-rs implementation, with concise paths for trying the CLI, REPL, compiled
  artifacts, native modules, development, and deeper documentation.

- Completed step 4, and with it the typed native-call replacement: CI passed
  its exit gate, and its plan moved to `docs/planning/completed/`.

- The same-named resources test builds its clutch once instead of relinking
  the library between its two programs, which failed on Windows when the
  linker could not replace a DLL still held open.

- Superseded seventeen 0.13 prototype decision records, renamed with the
  `-superseded.md` suffix and linked to the typed native records that replace
  them. Twelve records whose rules still hold, including the producer
  semantics, cross-reference the typed records that now implement them.

- Removed the prototype from the native ABI and experimental clutch
  references, and deleted the helper SDK reference. The completed 0.13
  producer plan moved to `docs/planning/completed/`.

- Renamed the native build names: `make test-ffi-prototype` is now
  `make test-native`, `make bench-ffi-prototype-scalar` is now
  `make bench-native-scalar` (script `scripts/benchmark-native-scalar.sh`,
  local record `docs/planning/local/native-scalar.txt`), and the CI job
  `ffi-prototype` is now `native`.

- Removed the 0.13 C FFI prototype: its desktop loader, the
  `abi = "slug-ffi-prototype/0.13"` manifest form, the `include/` headers and
  helper SDK, and the prototype tests and C fixtures. Typed bindings are the
  only native clutch form. A manifest that still sets `abi` fails with the
  ordinary unknown-key error. `slug-desktop-loader` no longer exports
  `ABI_PROFILE`, `FfiPrototypeError`, or `FfiPrototypeLibrary`.

- The scalar-call VM controls (empty loop, Slug function, static Rust
  native) moved beside the typed scalar benchmark in `typed_native.rs`.

- `slug-desktop-loader` keeps its platform library loading in a
  `dynamic_library` module shared by native clutch forms, with errors
  reported as `NativeLibraryError`.

- A typed native function that a VM still holds after its clutch shuts down
  now fails with `native.plugin_inactive` instead of calling into the
  library, as the deterministic native shutdown rule requires and the 0.13
  prototype already did. `slug-native-adapter` returns an `Activity` switch
  with each installed table, which the desktop loader deactivates during
  clutch cleanup.

- Step 4 decisions accepted, except that a manifest still using the
  prototype `abi` key gets the ordinary unknown-key error rather than a
  dedicated one.

- Typed native tests now cover resource release during error unwinding and
  VM teardown, resource arguments on dynamic calls, and same-named resources
  in two modules, behavior previously tested only through the 0.13
  prototype.

- Planned step 4 of the typed native-call replacement: removing the 0.13
  prototype loader, its tests, headers, and helper SDK, after porting any
  loader coverage that typed clutches still need.

- Completed step 3 of the typed native-call replacement: CI passed its exit
  gate, and its plan moved to `docs/planning/completed/`. No first-party
  clutch uses the 0.13 prototype.

- Measured standard-input throughput through the CLI: typed and prototype
  `slug.io.stdin` are within noise, at roughly 0.7 to 0.85 µs per line. The
  native ABI, experimental clutch, and README docs now describe typed
  producers and the typed `slug.core` clutch.

- Fixed a race in which a program receiving from a native producer could
  fail with "task remains blocked with no runnable work" at end of stream.
  If the producer sent its last values and closed after the VM's final
  drain but before the VM checked for a live producer, the VM gave up with
  those values and the close still queued. It now drains once more. Reading
  100,000 lines through `slug.io.stdin` failed in about 3% of runs, on the
  prototype as well as on typed bindings.

- The `slug.core` clutch now uses typed native bindings. `slug.io.stdin`
  starts a plain C reader thread that sends lines through a producer minted
  from the module's channel, and `slug.math` wraps raw C functions. Failed
  `slug.math` calls now throw `Error` values typed `math.range` and
  `math.domain` instead of reporting native errors, so an uncaught failure
  reports the thrown struct. The shim build links libm on Linux.

- The typed producer test's C worker now declares `nanosleep` on Linux, where
  shims build with `-std=c11` and glibc hides POSIX functions without
  `_POSIX_C_SOURCE`.

- Typed native bindings accept a `producer` argument under the `events`
  profile: the adapter mints a producer from a buffered Slug channel and
  passes C a `slug_producer *` whose host function table sends nil, bool,
  integer, float, text, and bytes values, reports closed, closes, and
  releases. The shim build writes `slug_producer.h` beside each shim, and a
  library that receives a producer stays loaded.

- Native code can now send into a buffered channel that Slug created:
  `NativeCall::producer` mints a producer from a channel argument, sharing
  the channel's capacity with Slug senders. Closing the producer closes the
  channel, and the producer reports closed once the receiver or VM is gone.

- Decided typed native producers: a `producer` argument minted from a
  buffered Slug channel, host functions reached through the capability,
  copied text and bytes, and a generated `slug_producer.h` header.

- Planned step 3 of the typed native-call replacement: a `producer` binding
  type through which native code sends into a Slug-created channel, and
  moving the `slug.core` clutch (`slug.io.stdin`, `slug.math`) to typed
  bindings.

- Recorded in-place appends to uniquely owned lists as deferred VM
  optimization item 11, with the typed SQLite measurements that motivate it.

- Completed step 2 of the typed native-call replacement: CI passed its exit
  gate, and its plan moved to `docs/planning/completed/`.

- Implemented step 2 of the typed native-call replacement. It completes once
  CI passes its exit gate.

- `keys(map)` is now a builtin, declared in `slug.builtin` beside `len` and
  available in every module without an import, on desktop and embedded
  hosts. Its order is the map's unspecified enumeration order, as the maps
  documentation states. `slug.std` no longer exports `keys`: replace
  `val {keys} = import("slug.std")` or `std.keys(map)` with `keys(map)`. The
  `slug.core` prototype library no longer implements it.

- Measured typed `slug.db.sqlite` against the prototype: about 4x slower to
  insert, and slower to read rows back as results grow, because rows are
  built in Slug with copying list appends. The causes and follow-ups are
  recorded in the step 2 plan.

- `slug.db.sqlite`, `slug.db.sqlite.statement`, and
  `slug.db.sqlite.transaction` now run on typed native bindings: thin C
  helpers plus direct SQLite bindings, wrapped in Slug code that keeps every
  public name and signature. Failures are thrown as `Error` values whose
  `type` is `sqlite.error` or `sqlite.bind`, so an uncaught failure now
  reports `uncaught throw: struct {"type": "sqlite.error", ...}` at the
  wrapper instead of `native ...: message` at the call. Text columns may
  contain NUL bytes. A whole-number float such as `2.0` now binds as a SQLite
  integer. Run `make stage-native-clutches` to rebuild the library.

- Fixed deferred work that calls Slug functions more than one level deep.
  Inside `defer`, `defer onerror`, or `defer onsuccess`, a call chain such as
  `middle()` calling `leaf()`, or a called function returning from inside a
  block with locals, abandoned the rest of the deferred block without an
  error; on success it could produce a wrong value and then fail with
  "ended without Return".

- Fixed importing a clutch module that imports a sibling module of the same
  clutch while it initializes. The loader staged the clutch's native library
  a second time and failed with "foreign binding ... is already defined"; a
  clutch's activation now counts as active as soon as it registers.

- Typed native bindings accept length-delimited `out str` and `out bytes`
  results, borrowed or owned, which may contain NUL bytes. A signature may
  pass `handle<module.R>`, a resource another module of the same clutch
  declares, and the adapter installs a table's modules in one resource scope.

- Decided length-delimited `out str` and `out bytes` results, handles shared
  between a clutch's modules, and thin C helpers for typed native bindings.

- Typed native calls no longer allocate per call to decode results: the
  adapter decodes result cells straight into the Slug value. A scalar typed
  call dropped from 371 ns to 336 ns on the local benchmark, the same as the
  0.13 prototype callback.

- Planned step 2 of the typed native-call replacement: profile the adapter's
  per-call cost, add length-delimited `out str` and `out bytes` results and
  cross-module handles, move `slug.db.sqlite` to raw SQLite bindings plus
  Slug wrappers, and make `keys` a builtin.

- Completed step 1 of the typed native-call replacement: CI passed its exit
  gate on macOS, Linux, Windows, and the ESP32-S3 check, and its plan and
  measurements moved to `docs/planning/completed/`.

- Fixed the typed native clutch tests on Windows. Git can check their
  fixtures out with CRLF line endings, which made three tests' line-based
  edits match nothing; the tests now normalize line endings when loading
  them. The shim compiler tests likewise normalize the `\r\n` that C
  programs write to standard output on Windows.

- The typed native adapter now checks its cell and resource-slot lookups on
  each call, so a broken internal invariant reports `native_contract` instead
  of panicking the host.

- Recorded step 1 typed native-call measurements. The production typed path
  costs about 32 ns more per scalar call than the 0.13 callback, and the typed
  `slug.io.fs` clutch about 20% more per operation. A parity test runs one
  filesystem program through both clutches and requires identical results.
  Deleted the spike's bounded Rust dispatcher, its generated-shim fixtures,
  and their tests. Updated the native ABI, clutch, and README references for
  typed bindings. `make test-filesystem-clutch` stages only `slug.io.fs` and
  runs its CLI tests, and CI runs it on macOS and Linux.

- `slug.io.fs` now runs on typed native bindings. Its public functions are
  Slug wrappers over private typed `foreign` declarations, with the same
  names, signatures, 16 MiB line limit, and idempotent close. Failures are
  thrown as `Error` values whose `type` is `native.io` or `native.alloc`, so
  `defer onerror` can inspect them. An uncaught failure now reports
  `uncaught throw: struct {"type": "native.io", "msg": "cannot open file", ...}`
  at the wrapper's `throw` instead of `native `slug.io.fs.openRead`: cannot
  open file` at the call. A line containing a NUL byte now throws a
  `native.io` error. Run `make stage-native-clutches` to rebuild the library.

- Static targets can select typed C providers. A target-descriptor provider
  entry takes `kind = "typed"` and a `clutch`; the build checks the clutch's
  bindings against the module's `foreign` declarations and the target's
  `[firmware] profiles`, generates and cross-compiles the shim, links it, and
  generates the Rust registration that installs it through the shared
  adapter. Existing descriptors are unchanged. The ESP32-S3 firmware gains
  `esp32-s3-typed.toml`, which adds a small typed C provider.

- Desktop clutches can bind `foreign` declarations through typed native
  bindings. A `[native]` table without `abi` uses the typed form; the loader
  loads the clutch's shim library, verifies its table through the shared
  adapter, and checks every `foreign` declaration in each clutch module
  against its binding before the module is installed. A NULL text result for
  a declaration annotated `str` fails with `native.type`. The 0.13 prototype
  form is unchanged. `slug-native-shim stage` builds a typed clutch's
  library.

- Added the `slug-native-adapter` crate, the shared `no_std + alloc` code that
  calls generated shims. It verifies a shim table against the expected
  canonical signatures, registers each binding as a native function, encodes
  arguments with range, NUL, and resource checks, decodes results with UTF-8
  validation, runs cleanup on every path, and releases handles at most once.
  Boundary failures use the closed list of `native.*` codes; a nonzero entry
  status is a `native_contract` error.

- Added the typed native shim generator and a `slug-native-shim` binary to
  `slug-native-manifest`. It emits one C file per provider with a uniform
  entry per binding, exact-type header checks for each target and free
  function, owned-text release, and a provider-unique table with a
  dynamic-library alias. A check mode reports stale shims, and
  `make test-ffi-prototype` now runs its compiler tests on all three
  platforms.

- Added the `slug-native-manifest` crate. It parses a clutch's typed
  `[native]` bindings, validates them under the step 1 rules, and produces the
  canonical signature text that generated shims and loaders compare.

- Specified typed native manifest bindings: the `[native]` keys, signature
  grammar and canonical text, resource release and explicit close, build-time
  Slug/C type compatibility, a 16-cell limit, shim compiler flags and export,
  and generating shims at build time.

- Planned step 1 of the typed native-call replacement: the manifest model,
  shim generator, shared adapter, desktop and static binding paths, and moving
  `slug.io.fs` off the 0.13 prototype ABI.

- Decided how static targets select typed native providers. Each foreign
  module has exactly one Rust or manifest-bound C provider chosen at build
  time. Generated shims link side by side under provider-unique table names,
  and one shared `no_std` adapter makes every shim call.

- Decided three open typed native-call rules. Generated shims carry each
  binding's canonical signature text for stale-shim detection, with
  provider-unique table symbols. Returned text is always copied, and is
  either borrowed or owned by a named free function. Boundary failures use a
  closed list of codes, while library failures are mapped to thrown `Error`
  values by Slug wrappers.

- Completed the typed native-call dispatch spike after its focused tests
  passed on the macOS, Linux, and Windows CI matrix.

- Recorded the deferred VM follow-ups found while profiling native calls:
  per-instruction dispatch overhead and export-count-independent module
  member lookup.

- Member access and literal indexes such as `module.name`, `record.field`,
  and `values[0]` now compile to one instruction instead of two.

- Recorded before-and-after measurements for the native-call path and
  owned-value resolution refactors: native scalar calls are about 2.6x
  cheaper net of loop overhead, and the source benchmarks run 12-15% faster.

- Positional calls to native functions, including imported foreign
  functions, now skip closure-only argument binding.

- Reduced VM stack overhead by moving popped values instead of copying them
  when they are not live module bindings.

- Made declared foreign functions cheap to copy. A call to an imported native
  function no longer allocates copies of its identity and resource signature,
  removing most of the per-call overhead measured for native calls.

- Stopped allocating an unused error message on every successful integer
  addition, subtraction, and shift.

- Added an empty-loop control to the native scalar-call benchmark, so VM
  native-call costs can be reported without the benchmark loop's own cost.

- Fixed Windows DLL exports for the private typed-native-dispatch fixtures and
  generated shim entry points, restoring their cross-platform test coverage.

- Fixed the uniform shim spike to release a shim's cleanup record only after
  its results are decoded, and corrected the plain C benchmark so its volatile
  sink no longer adds per-iteration cost to both loops.

- Specified a uniform entry point for generated native shims: one C
  signature over fixed-size value cells, a single exported binding table,
  stale-shim detection by signature hash, and exact-type header checks on every
  binding. This removes the loader-side shape table the dispatch spike still
  needed.

- Added an isolated, release-only 0.13 native scalar-call baseline and local
  benchmark command for the typed native-call dispatch spike. Its raw,
  host-specific timing record is ignored rather than used as a CI threshold.

- Added private direct-C fixture coverage for the typed native-call dispatch
  spike, including a header-checked generated-shim candidate and a bounded
  Rust dispatcher candidate with checked filesystem-shaped failures.

- Selected generated C shims for header-backed typed native bindings after the
  dispatch spike showed header mismatch diagnostics without a local scalar-call
  regression against the 0.13 prototype path.

- Marked superseded ADRs with historical filename suffixes and reciprocal links
  to their accepted replacements, so current architectural guidance is
  identifiable without a separate registry.

- Proposed two native-interface decisions: additive `core` and `events`
  profiles for hosts from microcontroller to server, and typed native calls
  bound through the clutch manifest, with buffer resources, struct copies, and
  Slug-created channel producers. The 0.13 prototype C ABI is deprecated and
  frozen pending replacement.

- Added an ESP32-S3 cross-check to CI, centralized the PinPulse board output
  policy so its allow-list and HAL ownership map cannot drift, and reset the
  proof firmware after reporting startup or VM failures instead of spinning.
- Corrected package repository metadata, aligned the ESP32-S3 minimum Rust
  version with the workspace, and removed unused generated target metadata.
- Added generated bounded-input coverage proving that the `.cslug` decoder
  reports malformed artifacts without panicking.

- Removed the obsolete ESP32-specific frozen source recognizers and table
  loader. Firmware now has one descriptor-selected closed `.cslug` path, whose
  generated decode limits are shared by the build host and device.

- Simplified the PinPulse ESP32-S3 light-walk source into reusable clear,
  chase, and cycle helpers while preserving its output sequence and timing.

- Marked the descriptor-driven embedded static build-toolchain implementation
  plan complete; remaining CI, hardware-evidence, and measurement work is
  recorded as explicitly deferred follow-up.

- Made ESP32-S3 firmware application selection descriptor-driven. The default
  PinPulse light walk and the separate hello program cross-build through
  `SLUG_TARGET_DESCRIPTOR` without firmware Rust-source changes.

- Defined the descriptor-driven embedded static build boundary and its
  implementation plan: a selected Slug entry and closed source contracts
  compile to `.cslug`, which firmware embeds alongside statically linked
  native providers before flashing. The source language and runtime dynamic
  loading authority remain unchanged.

- Verified the closed `.cslug` PinPulse light walk on the ESP32-S3: all 29
  selected numeric outputs chase, flash together, and clear on device.

- Restored the embedded host's non-concurrent `slug.builtin` contract. Closed
  ESP32-S3 artifacts now support implicit and explicit `len`, `print`, and
  `println` without linking the source frontend.

- Added the PinPulse Shield's Slug light-walk program. It initializes and
  chases all 29 board-validated outputs, then flashes the full lap.

- Changed embedded `slug.gpio.write` to accept a physical GPIO number rather
  than a firmware alias. The ESP32-S3 profile now permits its documented 24
  safe outputs and lazily configures a selected pin on first write.

- Documented the reproducible ESP32-S3 toolchain, release build, USB flash,
  and non-interactive UART-monitor workflow for the closed `.cslug` firmware.

- Switched the ESP32-S3 blink firmware to compile and embed its closed v1
  `.cslug` graph, decode it under device limits, and register static GPIO/time
  providers through the VM-owned artifact host.

- Moved closed `.cslug` graph execution into `slug-vm`, so firmware hosts can
  decode and execute artifacts without linking the source frontend, and added
  static module-qualified native-function registration for embedded providers.

- Extracted the target-neutral `slug.gpio` and `slug.time` source contracts
  into the source-only `slug.embedded` Clutch for desktop simulation and
  firmware builds.

- Defined the version-2 compiled-module artifact contract: source and
  compiled providers may link into one closed `.cslug` program, while Clutch
  native capabilities remain host-selected rather than artifact-embedded.

- Defined the private general frozen-program path for ESP32-S3 firmware. It
  will compile a selected closed Slug entry graph during the firmware build
  while remaining distinct from portable `.cslug` artifacts.

- Moved ESP32-S3 private frozen-image table loading into the shared `no_std`
  VM, with checked entry and constant-reference validation before installation.

- Restored `no_std + alloc` compilation of the `.cslug` decoder so ESP32-S3
  firmware builds continue through the shared VM runtime.

- Added `slug compile source.slug output.cslug` and `slug run program.cslug`.
  Compiled artifacts preserve CLI builtins and execute their closed module graph
  without source resolver fallback.

- Added version-1 `.cslug` encoding and checked loading for closed
  whole-program graphs. Direct source execution remains in memory, while the
  ESP32-S3 deployment path continues to use its distinct private frozen image.

- Verified the ESP32-S3 GPIO proof on the PinPulse Shield: the frozen Slug
  program now repeatedly blinks its active-high GPIO 2 indicator after flash.

- Linked ESP32-S3 firmware-native GPIO and blocking-delay providers to the
  frozen blink image. The PinPulse Shield `led` alias now owns active-high
  GPIO 2 for the VM lifetime and emits proof UART transition traces.

- Added a deterministic desktop static-host simulator for the selected GPIO
  and time modules. It executes the normal import and foreign-call path while
  recording checked logical output writes and delay requests for embedded
  program testing.

- Extended the private ESP32-S3 frozen-image generator for a selected GPIO 2
  blink source, with build-time checks for modules, output aliases, delays,
  and unsupported operations. Firmware still boots the UART proof program.

- Added shared static-host source contracts for `slug.gpio.write` and
  `slug.time.sleepMs`, with checked import and signature coverage independent
  of ESP32 hardware.

- Moved imported-module activation sequencing to the frontend host boundary,
  keeping source resolution storage-independent while allowing static hosts to
  own native capability registration.

- Defined static Clutch providers for firmware-native modules and staged the
  ESP32-S3 `slug.gpio`/`slug.time` path to a portable-source LED blink proof.

- Added a target-selected `no_std + alloc` profile to `slug-vm` for freestanding
  ESP32-S3 builds. The proof firmware now executes shared Slug bytecode directly
  and reports its result over UART; desktop VM behavior is unchanged.

- Added a minimal UART-backed `println` native capability to the ESP32-S3 proof
  firmware, exercised through a direct Slug VM bytecode call.

- Added a checked firmware-local flash program loader for the ESP32-S3 proof,
  keeping its compact static image distinct from Slug's future portable
  compiled-artifact format.

- Defined the private frozen-firmware-image boundary: desktop compilation may
  generate firmware build input without publishing a `.cslug` artifact format.

- Added the first desktop frozen-image backend for the ESP32-S3 proof. It
  validates and emits the minimal `main { println("text") }` entry shape into
  firmware build input without linking the frontend to the device.

- Added a standalone ESP32-S3 bare-metal firmware bootstrap with a bounded
  allocator and UART readiness line. It is isolated from the desktop workspace
  while embedded Slug runtime support is developed.

- Recorded the bare-metal ESP32-S3 embedded-host boundary and staged proof of
  concept: a `no_std + alloc` runtime path, flash-resident source resolver,
  explicit UART `println` capability, a shared-core portability rule, and
  measured resource limits. Desktop Slug behavior is unchanged.

- Restored Windows compilation for the experimental native Clutch loader.

- Prevented project, library, and importer-relative module imports from
  following symlinks outside their configured lookup roots.

- Preserved opaque resolver module identities for runtime relative imports and
  activated each declared host plugin independently within a Clutch.

- Updated live crate ownership guidance to match the restructured workspace.

- Updated interactive server and REPL diagnostics to name the supported
  `slug --server` invocation.

- Removed unused serialization dependencies from the VM and made the frontend's
  benchmark-only serialization dependencies development-only.

- Moved fixture-sidecar parsing and external fixture execution from `slug-vm`
  to the `slug` executable host, leaving the VM free of filesystem, process,
  timing, and TOML dependencies. The nil loader is now test-only for `slug`.

- Simplified the crate seams after the loader reorganization: `slug-vm` no
  longer depends on loader contracts, resolver-owned activation transactions no
  longer leak into every module host, and the restricted host reuses the
  frontend's in-memory host assembly. Removed the retired `slug-server`
  compatibility package; use `slug --server`.

- Completed the crate and loader reorganization: `slug-vm` is runtime-only,
  `slug-frontend` owns source and module graphs, `slug-desktop-loader` owns
  desktop activation, and `slug` owns executable configuration and server
  assembly. Desktop Slug behavior is unchanged.

- Moved the interactive server and NDJSON protocol into `slug`, exposed it as
  `slug --server`, and updated `slug-repl` to launch that mode by default.

- Added in-memory graph coverage for importer identity, cycles, cache reuse,
  live exports, static snapshots, and checked missing-module failures.

- Added an injected-resolver frontend graph path. Static import analysis and
  runtime `import()` now share the same host-provided resolver.

- Moved source parsing, semantic analysis, lowering, diagnostics, and the
  module graph into `slug-frontend`; the `slug` executable now owns the CLI
  and fixture-runner binaries. Slug behavior is unchanged.

- Added an explicitly unstable VM host-callback and bytecode-builder seam for
  frontend migration. Desktop Slug behavior is unchanged.

- Recorded the crate reorganization and import-loader boundary: a runtime-only
  `slug-vm`, frontend-owned module graph, import-only loaders, a concrete nil
  loader, and a future `slug --server` executable migration. Desktop source
  behavior is unchanged; restricted hosts report unavailable imports as checked
  module errors.

- Added `int(num)` with truncation toward zero, and made finite numeric values
  a Slug runtime invariant across literals, arithmetic, bytecode, and native
  result conversion.

- Separated interactive protocol projection and native bindings, FFI
  platform-library ownership, VM installation ownership, and reusable semantic
  type relations from their orchestration modules without changing Slug behavior.

- Fixed interactive `var` redeclarations so later reads return the replacement
  value rather than a leaked binding wrapper.

- Recorded the host-owned module-resolution boundary and a staged plan for
  filesystem-free desktop and embedded module loading; Slug source behavior is
  unchanged.

- Added a metrics-enabled in-process Fannkuch-redux benchmark to expose
  persistent-list allocation and ownership costs alongside the source timing.

- Restored the Fannkuch-redux-inspired source benchmark with its list reversal
  expressed as an explicit match on the list parameter, rather than a
  multi-parameter function match.

- Added a nested task-tree VM benchmark, extending optimization coverage to
  structured scheduler fanout.

- Initialized exact positional closure parameters directly in recycled frame
  locals, removing the transient argument vector while retaining checked
  binding resolution and VM metrics coverage.

- Dispatched empty packed VM scope exits directly while preserving deferred and
  cleanup-action scope handling through the checked cleanup path.

- Dispatched packed VM match instructions directly while retaining checked
  pattern binding and runtime-error behavior.

- Dispatched packed VM scope entry directly while retaining checked scope-depth
  validation and rich-bytecode fallback behavior.

- Synchronized the VM's active global environment at frame transitions instead
  of on every instruction while preserving frame-owned closure environments.

- Added opt-in metrics distinguishing direct packed-bytecode dispatch from
  rich-op fallback dispatch, with focused ownership checks.

- Added metrics-enabled in-process `function-call` and `binary-trees`
  benchmarks aligned with the source benchmark inputs and checked results.

- Recorded the desktop `opt-level = 3` source-benchmark result and a measured
  private-VM task sequence for ordinary-call and binary-tree bottlenecks;
  Slug source semantics and portable bytecode remain unchanged.

- Capped private inferred overload alternatives at 16 canonical schemes per
  callable. Exhausting the cap widens only alternative metadata without a
  source error, while independently proven singleton facts remain precise.

- Implemented finite body-derived `*` overload alternatives for numeric
  multiplication and string repetition while retaining checked runtime counts.

- Implemented finite body-derived `-` overload alternatives for numeric
  subtraction and map-key removal. Known hashable map-key unions preserve map
  key/value types; dynamic operands retain generic checked runtime behavior.

- Implemented body-derived propagation from a uniquely selected inferred
  overload alternative at a direct known call. Selection uses independent body
  facts; ambiguous, structural, dynamic, and spread calls retain checked
  runtime behavior without forwarding an alternative set through a wrapper.

- Implemented body-derived parameter inference from uniquely known direct
  local, imported, and retained-session callables, plus direct `== nil` and
  `!= nil` input partitions. Dynamic, structural, spread, ambiguous, and
  cyclic call boundaries retain checked runtime behavior.

- Implemented finite body-derived `+` overload alternatives for known local
  and imported callables. Static calls preserve numeric, string, list, bytes,
  and map relationships; structural and dynamic calls retain checked runtime
  dispatch.

- Specified finite body-derived overload alternatives for known overloaded
  operator families, starting with `+`, and recorded their implementation plan.

- Implemented body-derived `num` inference for unannotated function parameters
  used by division, modulo, unary negation, and ordering comparisons. Solved
  signatures now drive static calls, overload identity, function values,
  exports, imports, and checked numeric lowering without adding runtime
  annotation validation.

- Retained semantic expression types through lowering and added checked numeric
  arithmetic and relational bytecode for source operands proven to be `num`.

- Retained ordinary VM call sites as compact installed-span references and
  resolve them only while rendering an error, preserving diagnostics while
  removing hot-path span cloning and shrinking call frames.

- Dispatched common installed VM instructions directly from their packed
  representation, retaining the checked rich-bytecode fallback for less
  frequent operations.

- Added crate-local contributor guidance for module loading, native ingress,
  and coupled value/runtime ownership.

- Documented the retained module-loader, runtime-value, and native-producer
  ownership boundaries after the post-VM refactoring review.

- Kept VM call/global execution, cleanup/error unwinding, and scheduler state
  cohesive while documenting their focused supporting modules and invariants.

- Grouped private VM call-shape metadata without fragmenting call execution,
  preserving directly traceable live-binding validation and frame creation.

- Moved VM call-frame, local-slot, supplied-argument, and checked operand-stack
  helpers into focused private modules while retaining cleanup and diagnostic
  paths.

- Isolated interactive source readiness and per-cell compiler snapshots while
  retaining resolver-backed compilation and commit-after-success behavior.

- Grouped source bytecode lowering and its lexical compiler state under the
  source lowering directory without changing compilation behavior.

- Grouped the private source semantic environment, type model, and type checker
  under the source semantics directory without changing analysis behavior.

- Moved the private lexer, parser, and AST into the source syntax directory
  while retaining their source-stage visibility and behavior.

- Split private bytecode ownership into metadata, builder operations, chunk
  storage, and program installation/validation modules while retaining the
  existing Rust exports and packed executable representation.

- Grouped VM integration cases by bytecode, calls/native behavior,
  collections, concurrency, host lifecycle, and runtime validation while
  retaining the `vm` integration-test target.

- Added architecture navigation, focused subsystem test aliases, and local
  contributor guidance for the staged organizational refactoring.

- Added a dependency-ordered plan for reorganizing Slug around discoverable
  architectural responsibilities, local invariants, and focused validation.

- Added restricted exact-positional `recur` bytecode that bypasses generic
  argument expansion and binding when the active function has no defaults or
  variadic parameter, while preserving the generic fallback and deferred
  cleanup behavior.

- Materialized VM defer-scope storage only when a frame registers its first
  deferred action, while retaining lexical-depth, `recur`, and error-unwind
  behavior.

- Removed duplicated function-name strings from VM frames; runtime diagnostics
  now recover names from the frame's existing program and closure chunk.

- Represented all-supplied frame parameters without allocating a provided-value
  bitmap, while retaining bitmaps for default-aware and `recur` binding paths.

- Initialized exact positional closure locals directly from operand-stack
  values, avoiding a temporary argument vector for each such call.

- Reused all-direct frame-local vectors across `recur` while preserving the
  replacement path required for captured local bindings.

- Added compact positional-call bytecode and frame-local allocation metrics to
  separate call-shape handling from frame and argument movement costs.

- Optimized exact positional source calls to closures by bypassing generic
  argument-binding intermediates while retaining selected-call live-binding
  validation.

- Added an end-to-end Slug-versus-local-CPython benchmark runner, documented
  its initial baseline, and checked source workloads for calls, numeric loops,
  and allocation-heavy binary trees.

- Made native owned-text and byte-send callbacks run before receivers can
  observe an accepted value, eliminating a cross-thread ownership race.

- Fixed a Linux crash when a detached C worker released its final producer
  capability while returning through its dynamically loaded library.

- Fixed slim-runtime `select` capability diagnostics for compiler-produced
  pooled bytecode, matching direct bytecode execution.

- Added a no-alias collection-update benchmark and metrics coverage for map
  `copy` operations, distinguishing unique-owner reuse from actual copying.

- Made mixed integer/float equality exact, preventing large integers from
  comparing equal merely because binary64 rounded them during conversion.

- Optimized immutable list, map, bytes, and struct updates to reuse uniquely
  owned backing allocations while preserving copy-on-write aliases.

- Added opt-in VM collection metrics, size-tiered collection benchmarks, and
  retained-map peak-RSS fixtures to guide the immutable collection redesign.

- Made Slug maps semantically unordered. Map key enumeration now has
  unspecified order; programs requiring an order must order returned keys.

- Added a staged plan for preserving immutable collection semantics while
  redesigning VM values and collection storage.

- Store installed VM bytecode as fixed-width packed instructions with pooled
  variable metadata, while retaining the public builder types only until a
  program is installed.

- Replaced the scheduler's linear timer vector with an indexed min-heap.
  Timed `select` cancellation now removes exact registrations without scanning
  every pending deadline, while equal deadlines retain registration order.

- Added VM-owned immutable `InstalledProgram` objects. Hosts now install a
  mutable program once, then reuse the checked executable without cloning or
  revalidating bytecode; portable bytecode loading remains deferred.

- Split the repository into a Cargo workspace with dedicated `slug-vm`,
  `slug-server`, and `slug-repl` crates. The terminal client now depends only
  on the server protocol crate, while VM and compiler dependencies remain
  behind the server.

- Fixed Windows native-clutch fixture builds and quoted Windows filesystem
  paths in generated Slug test programs.

- Made Ctrl-C discard the current `slug-repl` input line and return to its
  prompt instead of exiting with an input error.

- Added terminal-side cursor editing and per-session command history to
  `slug-repl`, while retaining plain line-oriented behavior for piped input.

- Made interactive protocol responses report a submitted cell's outcome and
  retained session state independently, so the REPL preserves completed values
  while unrelated background cells remain stalled.

- Made stalled interactive cells accept later binding-free input in both the
  scheduler-backed and slim host-driven runtimes, with retained-cell teardown
  on session close and server shutdown.

- Fixed interactive task supervision so spawned work runs and is cancelled with
  its submitted session form.

- Fixed cross-module deferred error recovery so an outer handler unwinds inner
  frames before resuming execution.

- Made VM frames own both their code and lexical globals, so imported and
  prior-interactive-cell closures suspend and resume in their caller's task
  rather than running in a nested VM.

- Isolated pending interactive-cell bindings until successful task settlement,
  while preserving mutation of existing bindings and shared channel/object
  effects. Background task failures now return from `session.poll` as runtime
  diagnostics.

- Let a stalled interactive top-level form remain session-owned while later
  binding-free REPL input resumes it through previously committed channels.

- Made `slug-repl` a protocol-only client that launches `slug-server` as a
  separate local process.

- Added an opt-in peak-RSS measurement target for minimal and retained-closure
  VM workloads.

- Made `slug --help` show the CLI version and whether it is a full or slim
  runtime build.

- Optimize release executables for size with symbol stripping, aborting panics,
  full link-time optimization, and a single codegen unit.

- Turned the interactive-session and REPL experiment into staged server-shell,
  persistence, isolation, output, stalled-runtime, slim-runtime, and terminal
  client task lists, including canonical diagnostic and output-sink
  prerequisites.

- Added the protocol-only `slug-server` executable with NDJSON
  initialize/open/close lifecycle handling and canonical structured diagnostic
  projections.

- Added persistent interactive source submission with session compiler
  snapshots, durable session environments, closure retention, and
  compile-failure atomicity.

- Routed `slug-server` `print` and `println` output into session-scoped NDJSON
  stdout events instead of raw protocol stdout.

- Added shared host-native bindings for interactive sessions through a
  host-backed overlay that preserves session-local shadowing and isolation.

- Verified multi-session isolation, closure ownership, session teardown, and
  host-provided shared-channel communication within the single interactive VM.

- Completed interactive output events with explicit stdout/stderr host emission,
  session attribution, response ordering, and safe queued background output.

- Added task-backed interactive submissions with `session.poll`, allowing one
  session to stall on native ingress while another session continues running.

- Made stalled interactive sessions protocol-equivalent in slim builds through
  detachable host-driven execution contexts and native progress polling.

- Added the `slug-repl` terminal client with persistent sessions, output-event
  rendering, structured diagnostics, and clean session shutdown.

- Added syntax-aware multiline input to `slug-repl`, with continuation prompts
  for incomplete functions and blocks while preserving immediate diagnostics for
  invalid source.

- Expanded `slug-repl` diagnostics to render preserved runtime stack frames,
  thrown values, native details, and chained causes without changing the
  protocol envelope.

- Moved interactive multiline accumulation and source readiness into each
  server session so thin clients submit one source fragment at a time.

- Confirmed `slug-server` keeps structured Slug diagnostics in NDJSON protocol
  responses on stdout while reserving stderr for non-protocol host failures.

- Unified full and slim interactive session state around one generic execution
  carrier while retaining their distinct task and host-driven runtime paths.

- Covered independent and resumed interactive-session output attribution while
  retaining protocol-only process stdout.

- Added server-side incremental source coverage for nested blocks, delimiters,
  strings, semantic failures, session isolation, and pending-input teardown.

- Covered thin-client prompt transitions driven solely by server readiness
  responses, including recovery after structured source errors.

- Recorded the interactive protocol's deferred correlation, cancellation,
  execution-context, parser-reuse, and runtime-rollback decisions.

- Archived the completed interactive-session final action list while retaining
  the original experiment plan for its unresolved interactive import-loader
  coverage.

- Made the documented implicit `len` builtin available in interactive sessions.

- Made `slug-server` construct the same configured module-resolution host as
  `slug`, including static import checking and the complete `slug.builtin`
  foundation module.

- Made `slug-repl session.slug` seed its persistent interactive session from
  the supplied source file before presenting the prompt.

- Made `slug-server app.slug` emit launched-program output as root-origin
  protocol events, distinct from session-attributed output.

- Restored scheduler-owned and slim native ingress, terminal host-execution
  shutdown, reusable blocked VMs, and the complete slim Cargo validation gate.

- Fixed default-feature release builds after the concurrency runtime split.

- Added the default-enabled `concurrency` Cargo feature. Slim builds retain
  channels and host-driven progress while reporting executed scheduler-only
  operations as checked unavailable-runtime-capability errors.

- Added host-driven VM progress through `Vm::poll` and
  `Vm::run_until_stalled`; native channel ingress now signals generic progress,
  while `Vm::blocking_run` owns blocking waits.

- Promoted `chan(capacity = 0)` and `close(channel)` to the implicit
  `slug.builtin` foundation; `slug.channel` now owns only send, receive, and
  task-await operations.

- Parse multiline map literals whose first entry follows the opening brace on a
  new line, including raw single-quoted string keys.

- Flush `print` and `println` before returning so `slug.io.stdin` prompts are
  visible before waiting for input.

- Moved `slug.math` into the bundled `slug.core` native Clutch while retaining
  its public module identity.

- Extended the private C FFI prototype to ABI 0.13 with explicit producer
  close plus nil, boolean, float, and bytes sends.

- Moved the shared standard-input reader into the `slug.core` native Clutch,
  leaving the `slug.io.stdin` public source API unchanged.

- Added ABI 0.13's callback-thread-only native channel-result clone operation,
  allowing `slug.io.stdin.readLines` to remain a direct exported foreign
  binding while returning its one shared stream receiver.

- Closed the stdin Clutch's receiver-handle teardown race by holding its state
  lock through callback-result cloning.

- Added a private header-only FFI helper SDK and migrated core standard input
  to its durable asynchronous stream helper.

- Documented the prototype ABI 0.13 channel-producer work required before
  moving `slug.io.stdin` out of the core executable.

- Moved `slug.std` into the bundled `slug.core` Clutch and extended prototype
  ABI 0.12 with checked, callback-scoped map-value traversal for its native
  `keys` adapter.

- Covered invariant nominal identity in nullable generic list inference.

- Reject unprovable spread-call shapes instead of bypassing argument validation.

- Kept Phase 6 generics parametric: it adds no bounds, variance, generic
  nominal declarations, specialization, or monomorphization.

- Explain inferred generic types in later argument mismatch diagnostics.

- Covered imported resource identity through list, map, channel, and task
  generic layers.

- Added end-to-end generic channel and task payload inference coverage.

- Kept unresolved generic substitutions as internal unknowns rather than `any`.

- Covered deterministic concrete, generic, and variadic-generic overload
  selection.

- Covered generic inference from named arguments with omitted defaults.

- Infer a sole variadic generic parameter from a statically typed list spread.

- Covered consistent inference for every supplied variadic generic argument.

- Covered higher-order generic inference through structural function arguments.

- Retained generic callable metadata through local immutable aliases.

- Preserved generic callable metadata through imported aliases and destructuring.

- Retained generic parameter and result substitution metadata in module exports.

- Covered equivalence between explicit and inferred generic substitutions.

- Kept independent generic substitutions isolated for parameterized maps.

- Infer non-nil generic variables structurally through nullable positions.

- Require repeated generic parameter occurrences to resolve to one exact type.

- Preserved imported nominal resource, enum, and struct identities through
  generic result substitution.

- Made generic inference descend through unions and every parameterized
  container shape.

- Added generic list-result inference coverage for primitive and nominal types.

- Added text and JSON diagnostic coverage for narrowed actual types.

- Preserved nominal schema identity while narrowing flow facts.

- Added nested guard-and-match control-flow narrowing coverage.

- Centralized reachability-aware semantic environment merging for branches.

- Kept guarded match alternatives conservative for post-match flow facts.

- Preserved the narrowed type of a named match subject after terminating
  alternatives are excluded from control flow.

- Narrow named match subjects to their case constraints during semantic
  analysis.

- Generalized flow facts to carry narrowed types independently of their source
  condition.

- Added nested short-circuit narrowing regression coverage.

- Added direct nil-narrowing coverage for equality and inequality in either
  operand order.

- Recognize `if` expressions with two terminating branches as non-continuing
  during semantic analysis.

- Preserved direct nil-narrowing facts after an `if` when the opposite branch
  terminates.

- Made `return` terminate semantic block flow while retaining its payload for
  inferred and declared function result types.

- Began Phase 5 control-flow typing with explicit continuation tracking that
  remains separate from expression value types.

- Preserved imported nominal callable signatures through nested module and
  Clutch snapshots, including SQLite `Database` and `Statement` resources.

- Added `slug --diagnostic-format=json program.slug`, a versioned JSON stderr
  diagnostic mode for parser, semantic/type, module, runtime, and runner
  startup failures.

- Added retained declaration tags and documentation for exported and local
  `resource` and `enum` declarations.

- Replaced the experimental native module initializer with a library descriptor
  that can provide multiple Slug modules from one loaded Clutch. SQLite now
  exposes direct database and prepared-statement modules through that boundary,
  and all C fixtures use the new ABI. ABI 0.10 makes library teardown the sole
  native lifecycle callback and removes the ignored module-level callback.

- Made ABI 0.11 native resource identity fully qualified by Slug module and
  resource name, allowing one library's modules to declare the same short
  resource name without collision.

- Added the pure-Slug `slug.db.sqlite.transaction` module to the SQLite Clutch,
  including commit/rollback helpers composed from its native database sibling.
  Prepared-statement failures now reset statements and clear bindings before
  they can be reused.

- Bound filesystem line reads to 16 MiB and reject invalid C-FFI collection
  handles before they can corrupt host memory.

- Added the `slug.db.sqlite` exploded Clutch experiment: variadic SQL bindings
  accept ordinary Slug scalar values and query results return native-built
  `list<map>` rows with NULL, number, text, and blob conversion.

- Made native implementation support clutch-owned rather than module-owned:
  one optional native library now initializes once and may support any subset
  of a clutch's modules, while pure-Slug modules need no marker.

- Made experimental native clutch shutdown deterministic: resource payloads are
  closed and destroyed into tombstones, module state and registrations are
  finalized, stale callbacks report `native.plugin_inactive`, and final
  library leases unload their dynamic libraries.

- Removed the remaining checked-versus-unchecked semantic-analysis branch;
  every source and module snapshot now uses the same mandatory type checker.

- Fixed CI's native-prototype job to use the default test surface, and made
  its backpressure regressions deterministic across runner scheduling.

- Stage the checkout's platform-native clutches before CI runs its CLI
  filesystem regressions.

- Made the version-0 native clutch loader and its dynamic-module regressions
  part of the default build and test surface. They remain experimental and
  intentionally incompatible across pre-release revisions.

- Promoted the SQLite C fixture into the `slug.sqlite` clutch source and added
  a repository-resolved native-clutch regression for its database and prepared
  statement resources.

- Promoted the stateless math C fixture into `slug.math` and added its
  repository-resolved native-clutch regression.

- Defined this checkout's clutch directory as a development repository and
  added `make stage-native-clutches` to stage current-platform native adapters,
  including Windows POSIX-shell hosts.

- Completed the clutch experiment with three distinct native providers and
  adopted local, mutable clutches as the active experimental composition model.

- Fixed deferred blocks that call a user-defined function so cleanup resumes
  the deferred action instead of falling through from the enclosing function.

- Defined the version-0 experimental clutch boundary: local exploded-clutch
  manifests, module-provider resolution, transactional native-plugin binding,
  and safe shutdown cleanup without native code unloading.

- Added a phased implementation plan for the experimental clutch resolver,
  scoped native plugins, `slug.io.fs` lifecycle slice, and future release gates.

- Kept the clutch experiment out of Cargo feature configuration; the dedicated
  experiment branch provides the required isolation.

- Implemented Phase 3 source-only clutch resolution through an explicit Rust
  host repository index, validated exploded manifests, existing-provider
  precedence, and cached ordinary module initialization.

- Implemented Phase 4 Rust-only clutch plugins with host-configured manifest
  entries, module-scoped staged foreign registrations, cleanup hooks, and
  rollback after initialization or declaration-validation failures.

- Implemented the test-only Phase 5 `slug.io.fs` clutch slice, including
  nominal imported `File` handles, error-unwinding cleanup, and explicit VM
  shutdown that closes resources before releasing clutch registrations.

- Made experimental clutches discoverable from `$SLUG_HOME/clutch` and moved
  the canonical `slug.io.fs` declaration there, with a minimal direct
  module-to-plugin manifest.

- Added a test build of the filesystem clutch's C FFI module,
  including checked `nil` and text result transfer, resource cleanup, and
  resident-code dynamic loading without a packaged binary layout.

- Replaced implicit clutch-directory scanning with
  `$SLUG_HOME/clutch/manifest.toml`, an explicit import-to-clutch repository
  index that verifies every selected clutch's own module declaration.

- Defined the version-0 exploded-clutch native-library layout: manifest-owned
  platform selection, exact prototype ABI selection, transactional loading,
  and process-resident library code.

- Implemented manifest-selected native clutches, including contained
  `native.source` and platform-library validation, descriptor staging, and an
  installed-layout filesystem C module test that runs through the public CLI.

- Made `slug.io.fs` the first fully native local clutch: committed its macOS
  ARM library, removed the Rust facade and CLI fallback, and retained checked
  unavailable-platform behavior for other hosts.

- Support loading test-only native FFI prototype modules on Linux and Windows,
  alongside macOS.

- Added a README quick start for writing and running a Slug program.

- Completed the Phase 3 expression-inference regression and conformance gate.

- Added diagnostic regressions for inferred scalar and nominal resource types.

- Documented the remaining intentional and future-phase `unknown` inference
  boundaries.

- Added nested inference regressions for conditional file results in lists and
  known call results flowing through another call.

- Added module-loader coverage that preserves inferred exported value and
  function-result types through imports.

- Added normalization regression coverage for nested, nominal, and
  non-returning inferred union members.

- Static inference now excludes non-returning `throw` and tail `recur` branches
  from composed expression result types.

- Added CLI regression coverage for normalized `match` case result types.

- Added CLI regression coverage for normalized `select` handler result types.

- Added CLI regression coverage that preserves scalar literal types through
  bindings and rejects incompatible later uses.

- Added CLI regression coverage for transitive inferred binding types and
  their source-level diagnostics.

- Added CLI regression coverage that annotated bindings expose their declared
  type after accepting a compatible inferred initializer.

- Documented fixed static types for inferred mutable bindings and added
  reassignment regression coverage.

- Added CLI regression coverage for inferred prefix-operator results, checked
  invalid operands, and dynamic operands.

- Added CLI regression coverage for binary-operator inference, dynamic
  operands, and checked incompatible operands.

- Added CLI regression coverage for inferred block results and lexical scope
  boundaries.

- Added CLI regression coverage for normalized `if` result types, including
  implicit `nil` branches.

- Added CLI regression coverage for inferred homogeneous, heterogeneous,
  nested, and empty list literal types.

- Documented list-spread inference and added coverage that keeps deliberate
  `any` distinct from genuinely unknown spread element types.

- Added CLI regression coverage for independently inferred map key and value
  types, including empty maps.

- Added CLI regression coverage for inferred list, map, string, and bytes
  index result types.

- Added CLI regression coverage that list, string, and bytes slices retain
  their known result types.

- Added CLI regression coverage that foreign file results retain their nominal
  resource type through bindings and list literals.

- `slug.channel.await` now preserves a spawned task's inferred payload type;
  generic inference now descends through structured parameter types.

- `slug.channel` now supports explicit and contextual generic channel element
  types, with typed send and receive operations.

- Source compilation now always performs semantic type checking. The
  `-type-check` CLI mode and checked-versus-unchecked compiler APIs were
  removed; dynamically uncertain operations retain checked runtime behavior.

- Added transparent top-level `type Name = Annotation` aliases, including
  cycle diagnostics and exported/imported compile-time type paths.

- Native callbacks can now inspect a borrowed fieldless enum declaration and
  case through the checked `NativeValueRef::as_enum_case` API.

- Added fieldless nominal enum declarations, qualified enum values, and
  qualified enum match patterns.

- Adopted nominal native resource handles, fieldless enums with required
  qualified cases, and transparent type aliases as the target language design.
  The broad `resource` source type has been removed; `slug.io.fs` and the C
  prototype fixtures now use exact resource types.

- Native resource registrations use the source-declared name directly, and
  source modules reject missing or extra registrations before their foreign
  bindings execute.

- Declared foreign resource parameters and results now validate at the native
  boundary, including dynamically selected foreign callables.

- Whole-case resource match constraints now use exact nominal identities,
  including imported handle types such as `fs.File`.

- Loaded module metadata now retains declared resource names without exposing
  a runtime resource-type value or constructor.

- Expanded nominal-resource diagnostics coverage for duplicate and imported
  declarations, native argument/result mismatches, and closed handles.

- Exported resource types now travel in a distinct compile-time module type
  namespace, with checked diagnostics for invalid qualified type paths.

- Top-level `{*}` module imports now bring exported type names into the local
  type namespace as well as selecting runtime value exports.

- Native channel producers now return ownership of a send value when a bounded
  mailbox is full or closed, allowing integrations to retry without cloning.
- Added a native-callback workload to the opt-in VM benchmark harness.

- Added a test-only C math-module FFI prototype with `add`,
  `sqrt`, ABI-major validation, and checked native error propagation.

- The C FFI prototype now validates fixed-width, length-delimited descriptors,
  dispatches callbacks by opaque member key, and atomically registers modules.

- The C FFI prototype now supports module-owned state, teardown callbacks, and
  a resident shared-library registry behind a platform-loader boundary.

- The C FFI prototype now validates declared opaque resource types and maps
  C-owned pointers through Slug's checked resource lifecycle.

- The C FFI prototype now proves C-resource cleanup across error unwinding and
  final shared-loader teardown, and supports C-owned cross-thread integer
  producer capabilities.

- Added a test-only SQLite C fixture proving callback-scoped text borrowing,
  opaque database handles, explicit close, and structured SQLite errors.

- The SQLite FFI fixture now includes prepared-statement resources, integer
  binding and stepping, explicit finalization, and checked parent-close errors.

- C producer capabilities now expose named sent/full/closed statuses, with a
  backpressure fixture that retains and retries an integer after a full send.

- C producers now observe receiver revocation through `closed` and can transfer
  heap-owned text buffers only after a successful, backpressure-aware send.

- Added the broad `resource` source type and `slug.io.fs` text-file resources
  with explicit `close`, `defer`-based lifecycle management, line reads, and
  write/append streams.

- Added `slug.io.stdin`: a bounded shared stream of normalized standard-input
  lines, plus `readLine`, `prompt`, and `confirm` helpers.

- Newline-separated match cases now parse inside callback blocks passed to a
  parenthesized call.

- The CLI now runs installed bare program names such as `slug hello Ada` from
  `$SLUG_HOME/lib/hello.slug` after local and module-root lookup.

- Strings now support negative integer indexing and list-style slicing by
  Unicode scalar value.

- Maps are immutable: `+` merges maps, `-` removes a key, `copy { key: value }`
  persistently updates string keys, and `slug.std.keys(map)` returns
  insertion-ordered keys.

- Match guards now retain the subject while a false guard falls through to the
  next case.

- Overload resolution now prefers a non-variadic candidate over an otherwise
  tied variadic candidate with an empty rest parameter.

- Function-root defers now persist across `recur` iterations and run on the
  function's final exit.

- Static string-key map members now retain their callable and nested-map
  bindings across checked dot-access chains.

- Directional `:+` and `+:` now append and prepend numeric or one-byte bytes
  values to bytes. `+:` is now right-associative.

- `+` now concatenates two bytes values.

- List patterns now match bytes as numeric byte sequences, including byte rest
  captures.

- Bytewise `&`, `|`, `^`, and `~` now support bytes operands; binary byte
  operands repeat when needed and accept one-byte integer operands.

- Bytes now support integer indexing and list-style slices.

- Empty byte literals (`0x""`) now produce an empty `bytes` value.

- Incompatible ordering comparisons in match guards now evaluate to `false`,
  allowing matching to continue with the next case.

- Pinned match cases can now follow a preceding case on the next line without
  being mistaken for a bitwise-XOR expression continuation.

- Map patterns now accept quoted static string keys, such as `{"status": 200}`.

- Map literals now accept quoted string keys, such as `{"status": "ok"}`.

- Empty map patterns (`{}`) now match only empty maps rather than every map.

- String concatenation now accepts any value as its right operand and renders
  it in its display form.

- Assignments now evaluate to their assigned value, allowing them to be used as
  final function expressions and within larger expressions.

- Added the contextual `stacktrace(error)` builtin for active error handlers.
  It renders available locations, call-site coordinates, and recursive causes
  without requiring source files to be available.

- Source parse and semantic diagnostics now render a contextual source excerpt
  and caret when the referenced source text is available, while retaining the
  location-only fallback for unavailable source.

- Invalid `{*}` match cases now report a checked source error instead of
  aborting during bytecode lowering.

- Added `slug.builtin.print(...values)` for space-separated standard-output
  writing without a trailing newline, and `slug.builtin.len(value)` for strings,
  bytes, lists, and maps.

- Documented the existing `cfg(key, default)` VM builtin beside the other
  `slug.builtin` foundational bindings.

- Added typed program entrypoints: a program may define one local `main()`;
  `main(args:list)` receives raw program arguments and `main(args:map)` receives
  parsed options and positionals. The `argv` and `argm` builtins are removed.

- Pinned Rust 1.96.1 for local and CI validation, including `rustfmt` and
  Clippy, with a deliberate toolchain-update policy.

- Clarified the public-but-unstable Rust bytecode embedding and testing surface;
  it remains distinct from the future portable `.cslug` format.

- Split the CLI and VM integration-test harnesses into feature-oriented modules
  with compact entry-point maps, preserving their existing test coverage.

- Aligned contributor test routing and language-handoff documentation with the
  versioned `conformance` fixture suite, and made documentation checks
  verify its mandatory repository paths.

- Added an AI-assisted development plan covering repository guidance accuracy,
  bounded working sets, crate-boundary clarity, and reproducible tooling.

- VM dispatch now retains `SpanId`s and resolves source-table entries only at
  diagnostic or durable ownership boundaries; benchmark output also reports
  runtime layout sizes and source-table lookup counts.

- The normal test targets now enable opt-in VM metrics; focused tests cover
  source-span ownership for diagnostic errors, suspended selects, spawned
  tasks, and native failures.

- Added an outstanding numeric-representation decision plan comparing the
  current checked integer/binary-float model with DEC64, IEEE decimal,
  fixed-point, runtime-specialized, arbitrary-decimal, and rational models,
  including semantic gates and VM-focused performance experiments.

- Expanded executable-layout accounting to include program, chunk, constant,
  descriptor, metadata, and source-table capacities, and added separately
  reported private-bytecode verification time to the opt-in VM metrics.

- Added opt-in scheduler scaling counters for queue scans, waiter-removal
  work, queue peaks, and blocked scheduler time, plus scaled timer benchmarks
  and a cancellation workload that proves it does not wait for its timers.

- Removed the obsolete unreachable owned VM dispatch body and its duplicate
  owned-span helpers; borrowed dispatch is now the sole opcode interpreter.

- Private-bytecode verification now rejects reachable chunk fallthrough,
  overflowing call and map operand counts, unmatched scopes, and scope-depth
  conflicts before any frame executes; malformed-opcode coverage was expanded.

- VM executions now share one installed immutable program across root closures,
  spawned tasks, and explicit nurseries. New `Rc<Program>` entry points avoid
  the compatibility wrapper's single root installation copy, and opt-in
  metrics and benchmark output report whole-program clones and estimated
  copied instruction bytes.

- The VM optimization plan now requires a dated, reproducible before/after
  measurement record for every completed future-work item.

- Audited the VM optimization plan against its implementation, clarified the
  provisional scheduler and compact-encoding decisions, and added prioritized
  follow-up work for program ownership, verification, dispatch cleanup,
  measurement, executable accounting, metrics coverage, hot-path data
  locality, and the register-VM comparison gate.

- Reorganized documentation into language, reference, engineering, planning,
  decisions, and generated areas; normalized supplemental language-document
  filenames and retained completed plans under `docs/planning/completed`.

- Expanded the private VM optimization plan with staged measurement, bytecode
  verification, capture-aware local storage, and scheduler-scaling gates.

- Private-bytecode verification now rejects `TryMatch` declarations whose
  binding count disagrees with their pattern metadata before execution.

- Sequenced the remaining borrowed-dispatch work around variable-shape calls,
  durable suspended state, and an opcode ownership audit before verifier work.

- Added a dependency-free VM benchmark harness and run-scoped dispatch,
  instruction-clone, frame, and local-binding-cell counters.

- Documented that future execution-path VM metrics must be default-disabled
  and compile to no-ops in ordinary builds.

- Added the default-disabled `metrics` feature for VM execution counters;
  `make bench-vm` enables it explicitly.

- VM dispatch now borrows private instructions rather than cloning every
  instruction before execution.

- Common VM stack, arithmetic, comparison, and control-flow operations now
  borrow instruction source spans until an error needs an owned diagnostic.

- VM list/map construction and indexed access now also borrow instruction
  source spans during successful execution.

- Tail-position `recur` now borrows source spans through argument binding and
  preserves its existing cleanup and captured-local behavior.

- VM scope exit and return handling now borrow source spans while preserving
  cleanup-driven completion behavior.

- Global declarations, closure construction, and ordinary calls now borrow
  source spans, cloning only call sites retained in runtime call frames.

- Spread, selected-overload, and pipeline calls now borrow spans through
  argument binding and native invocation, retaining ownership only for durable
  closure call frames or errors.

- Imports, list spreads, and deferred-action registration now borrow source
  spans during successful execution.

- `select` now borrows spans for ready/default execution and clones only when
  storing a suspended wait set for later scheduler diagnostics.

- Task spawning and nursery setup now borrow source spans until task-body
  execution frames are created.

- Struct, slice, and match VM operations now borrow source spans; `throw`
  retains one only for its durable runtime error.

- Completed borrowed-span VM dispatch for interpolation, captures, global and
  module metadata operations, overload setup, and `select` handler execution.

- Added initial private-bytecode verification before VM frame creation for
  local slots, jumps, function references, selected-call identities, and
  module-tag metadata.

- The private-bytecode verifier now also rejects missing constants and empty
  `select` instructions before execution.

- Added conservative private-bytecode stack-state verification for every
  chunk, including explicit `TryMatch` binding/result temporaries and
  called-frame operand prefixes.

- Private bytecode now stores compact span IDs backed by program-owned,
  source-path-interned metadata while preserving source-located diagnostics.

- Installed private bytecode now pools global names, match patterns, capture
  lists, schema fields, and struct field lists behind checked metadata IDs.

- VM dispatch now borrows pooled opcode metadata directly, avoiding transitional
  opcode reconstruction on the execution path.

- VM frames now store ordinary locals directly and create shared binding cells
  only when closures capture them; source compilation emits captures lazily.

- Added opt-in scheduler pressure benchmarks and counters for timer lifecycle
  and wait-registration cleanup; retained the existing vector/FIFO queues.

- Added executable-layout limit reporting and selected fixed-width fields for
  a future compact private encoding without creating a serialized opcode format.

- The VM benchmark now reports bytecode layout and source-map compression
  estimates to support future representation decisions.

- Private-bytecode verification now recursively validates match-pattern and
  match-type operand references before execution.

- Known struct fields now retain their declared types when bound by match and
  declaration destructuring patterns.

- `struct<S>` annotations now require `S` to resolve to a schema and retain
  stable schema identity through aliases, imports, and shadowing.

- Known local, aliased, and imported schemas now retain field metadata for
  optional checking. Construction, copies, and direct field access diagnose
  provable field-name, required-field, and field-value mistakes.

- Closed, type-constrained match subjects now receive optional diagnostics for
  uncovered members, disjoint cases, and unreachable unguarded cases. Guards
  and structural patterns remain conservative.

- Direct `== nil` and `!= nil` conditions now narrow nilable bindings within
  `if` branches and evaluated `&&`/`||` right-hand operands under
  `-type-check`, without leaking facts to the enclosing scope.

- Optional `-type-check` now validates statically known operator, index, and
  slice operands. It retains precise list/map access and list-combination
  result types while leaving unknown and `any` operands dynamic.

- Added the non-parameterized `schema` type for struct-schema values. Direct
  construction through a known schema binding `S` now infers `struct<S>`;
  `_: schema` distinguishes schema values from `_: struct` instances.

- Added whole-case match type constraints, including schema identity via
  `struct<User>`, recursive list/map checks, and case-local narrowing under
  `-type-check`. The former `Schema {field}` source pattern is replaced by
  `{field}: struct<Schema>`.

- Structural function values selected by expressions such as `if` now support
  precise positional call-result inference and optional arity/type checking.
  Named and spread function-value calls remain dynamic because structural
  function types do not carry call-label or variadic metadata.

- Function expressions and declared foreign functions now retain structural
  `fn<result, parameter...>` value types. Inferred function results propagate
  through direct bindings and calls, enabling precise optional checks for
  function-valued declarations and collections.

- Completed overload conformance coverage for both compiler modes, union and
  nilable specificity, named/defaulted/variadic calls, explicit generic
  applications, ambiguity, selected pipelines, and live replacement. Pipeline
  member calls now participate in static overload resolution.

- Defined spread-call resolution for static overload sets: calls with a
  `...spread` argument now fail semantically instead of selecting an overload
  from unknown runtime arity. Singleton known callables retain normal spread
  binding.

- Resolved `foreign` bindings now carry their private canonical callable
  identities. Statically selected foreign-only and mixed local/foreign
  overloads dispatch to the declared live member without native type checks.

- Local function declarations with the same name now form checked overload
  sets in module and nested lexical scopes. Distinct canonical signatures keep
  all live closures, duplicate signatures are semantic errors, and exported
  overloads remain one live binding.

- Defined `any` as the top type for non-nil values and `any|nil` as the
  universal value type. Unannotated parameters canonicalize to `any|nil`, while
  omitted binding and result annotations infer a precise type before falling
  back to `any|nil`; the checker's unknown state remains private.
- Added the canonical semantic type foundation and mandatory annotation
  resolution in both compiler modes. Unknown type names and invalid type
  constructor arity are checked source errors; optional checking now enforces
  `any` nilability, normalized unions, structured reflexivity, and non-nil bare
  generic inference.
- Added lexically scoped semantic bindings with ordered callable sets. Locally
  known calls now perform mandatory call-shape binding, generic inference, and
  parameter-type resolution in both compiler modes; nested declarations and
  parameters correctly shadow outer callable metadata, and immutable aliases
  retain it.
- Added cached semantic snapshots for exported callable sets. Loader-backed
  compilation installs imported signatures through module member access,
  explicit map destructuring, and `{*}` selection while preserving generic,
  nilability, default, and variadic metadata. This exposed and fixed
  `slug.channel.send` and `trySend` return annotations to retain `chan<any|nil>`.
- Lowered statically selected overload identities into private call and
  pipeline-call bytecode. Source callable closures retain their canonical
  input identities across module merging, and the VM dispatches the selected
  member from the current live binding without runtime type validation. A live
  binding that no longer contains the selected identity now fails with a
  checked call error instead of silently choosing another overload.
- Made lower generic arity the specificity tie-breaker when applicable
  overloads have equivalent instantiated parameter types. Concrete overloads
  now take priority over generic fallbacks independently of import order,
  while equally generic candidates remain ambiguous.

- Defined static overload signatures by their type parameters and inputs.
  Parameter annotations participate in mandatory overload resolution in every
  compiler mode, while `-type-check` adds diagnostics without changing
  selection. Return annotations remain available for checking and inference
  but do not participate in overload identity or selection. Signature equality
  uses canonical input structure, including alpha-normalized generics and
  normalized unions, rather than source spelling or assignability.

- Removed the ambient `send` and `recv` builtins. Channel operations are now
  available exclusively through the `slug.channel` source-library bindings,
  backed by `select` send and receive case forms.

- Removed the ambient `await` builtin. Task joining is now provided by the
  `slug.channel.await` source-library wrapper over the `select { await task }`
  case form.

- Removed the ambient `close` builtin. Channel closure is available exclusively
  through the exported `slug.channel.close` library binding.

- Added the implicit `slug.builtin` foundation module. Host registrations are
  available independently of its optional source file; that file documents
  host functions and supplies the standard `Error` schema. The module remains
  explicitly importable, and local declarations retain precedence.

- Added module-qualified declared-foreign resolution and the initial
  `slug.channel` library. Its `chan` and `close` bindings use the static host
  registry; source wrappers provide send, receive, non-blocking operations,
  and timed task/channel waits.

- `SLUG_HOME` now supplies both the optional library configuration and the
  `$SLUG_HOME/lib` source-library root used by `import`.

- Added `_` discard parameters for functions; they receive positional arguments
  without creating a body-visible binding.

- Added parsing and retained metadata for documented, tagged, and exported
  `foreign` declarations. Host foreign-resolution remains a later milestone.

- Fixed concurrency owner settlement, `select` arbitration, and native wakeups:
  failed owners now settle or cancel their children, explicit nursery bodies
  may suspend, losing task-await cases no longer suppress failures, waiter
  callbacks cannot reborrow task state, and native producer notifications
  compete correctly with timer deadlines without a fixed polling window.
- Implemented bounded native channel producers with restricted owned send
  values, thread-safe mailbox publication, shared capacity accounting with
  Slug sends, receiver-drop revocation, and checked close wakeups.
- Native callbacks can create a receiver/producer pair; accepted producer
  mailbox values are converted and delivered only by the VM thread when that
  receiver is read or selected.
- Implemented `select` for receive, send, millisecond timer, task-await, and
  default cases, including optional handlers. Select suspensions now remove all
  losing channel, task, and timer registrations as soon as one case wins.
- Added regression coverage for selected task failures: they now demonstrably
  follow ordinary `throw` cleanup and `defer onerror` recovery paths.
- Completed the structured-concurrency roadmap: root and explicit nurseries,
  task ownership and limits, cancellation, settlement, spawn capture, repeated
  awaits, channels, native producer capabilities, and `select` are complete.
- Added focused VM coverage for suspended select-await resumption, losing
  channel-waiter removal, cancellation of timer/channel waiters, and checked
  malformed private select bytecode errors.
- Added bounded FIFO channel builtins: `channel(capacity)`, `send`, `recv`,
  and idempotent `close`. Spawned tasks now suspend without unwinding their VM
  state, preserve deferred cleanup while blocked, and resume through FIFO
  sender/receiver queues. Root evaluations now suspend and resume through the
  same scheduler. Cancelling a parked task now removes its pending channel or
  task-await registration. `select` remains deferred.
- Added preliminary cooperative task handles through `spawn` and `await`, plus
  explicit `nursery` and `nursery limit N` source forms, as the first
  cooperative structured-concurrency slice; unawaited child failures now
  propagate when their root evaluation settles, and task VMs share live root
  and module globals with their parent evaluation. `nursery limit 0` now
  rejects direct spawns. Nested task VMs inherit their dynamic nursery, while
  an explicit nursery creates a distinct owner. Tasks defer execution until an
  await or owner settlement, preserving the specified spawn-capture boundary.
  Explicit nurseries now logically cancel pending siblings after their first
  unobserved child failure. Nursery task limits now admit direct children up to
  capacity, queue further direct spawns, and release admission slots when tasks
  settle; awaiting a queued task preserves the nursery's direct-child admission
  order. Task execution now uses a deterministic FIFO ready queue, so awaiting
  a later ready task first drives earlier spawned siblings.
- Fixed version 0 native resource cleanup across failed close callbacks,
  structured error data, shared module-loader runtimes, and long-lived resource
  registries; native callback panics no longer emit a host panic diagnostic.
- Replaced direct Rust `Value` exposure in native callbacks with the opaque,
  call-scoped version 0 facade, including checked conversions and result
  contracts, structured error code/message/data, panic containment,
  module-and-type-checked resources, idempotent close, and runtime teardown.
- Defined the opaque native extension interface that precedes concurrency,
  including synchronous calls without scheduler hints, structured errors,
  typed resources, revocable thread-safe channel producers, explicit shutdown,
  admission-based nursery limits, and the gate for a future versioned C ABI and
  external FFI loader.
- Added a minimal metadata-backed syntax conformance suite derived from the
  legacy Go Slug sources, covering supported syntax without legacy assertions.
- Simplified the specified program entrypoint rule: only a local, top-level
  zero-argument `main` in the program module is invoked after initialization.
- Implemented automatic invocation of the program module's local,
  zero-argument `main` after successful initialization.
- Made host-native bindings, including `println`, available while imported
  modules initialize.
- Added module fixture coverage for library fallback and imported-module failure
  locations, alongside resolution, caching, cycles, and live exports.
- Added immutable configuration collection with TOML, environment, and program
  option precedence.
- Added `cfg`, `argv`, and `argm` builtins with module-relative configuration
  keys and fallback-shaped environment and command-line conversion.
- Added versioned portable conformance-fixture metadata for expected outcomes,
  streams, roots, timeouts, and exact diagnostics.
- Added the `slug-fixtures` conformance runner, which isolates fixture hosts and
  rejects missing metadata, timeouts, crashes, stream mismatches, and diagnostic
  mismatches.
- Retained top-level declaration documentation and evaluated tag arguments in
  module instances for future metadata introspection.
- Added source-callable overload sets for distinct imported signatures and
  warnings when a later module duplicates an imported callable signature.
- Added module warnings for local bindings that shadow `{*}` imports and for
  duplicate non-callable names across a multi-module import.
- Made imported functions run in their defining module and preserve live
  exported binding values across calls.
- Predeclared statically known module bindings, allowing cyclic imports while
  reporting checked errors for reads before a binding initializes.
- Implemented top-level `{*}` map selection declarations, including importing
  every string-keyed module export into the current module scope.
- Added dedicated source-level `import(name, ...)` execution with checked
  string module names, shared cached resolution and initialization, nested
  importer-relative loading, and first-module-wins exported-map results.
- Added top-level `export` declaration parsing and retained exported-name
  metadata for the module loader.
- Added the `???` placeholder, which raises a checked `not implemented` runtime error.
- Reordered the language foundation roadmap so all `slug.*` public-library
  implementation follows the language, module, runtime-service, and VM work.
- Added declaration and parameter tag syntax with source-order tag-argument
  evaluation. Retained module metadata and `slug.meta` introspection remain
  future work.
- Added strict `/** ... */` documentation blocks attached to top-level
  declarations. Module documentation and metadata introspection remain future
  work.
- Replaced the export semantics formerly associated with `@export` with the
  `export` declaration keyword; `@export` remains an ordinary tag. Also
  replaced `@main` with source-ordered discovery of a local `main` function
  eligible for a zero-argument call in the target language specification.
- Added declaration, parameter, return, and struct-field annotation syntax,
  plus opt-in static validation through `-type-check`, generic call inference,
  and explicit type applications.
- Added schema-identity struct patterns with partial named-field matching.
- Added pipeline calls and subjectless pipeline `match` expressions with `/>`.
- Added checked `string * non-negative-integer` repetition.
- Added immutable list concatenation (`+`), append (`:+`), and prepend (`+:`)
  with checked list-operand failures.
- Added checked integer bitwise, shift, and prefix `~` operators.
- Added `$identifier` string interpolation; embedded expressions and property
  access remain deliberately unsupported.
- Added schema-preserving struct copies with checked replacement fields.
- Added source-level `%` with checked zero-division behavior.
- Added one-to-three-digit octal escapes in double-quoted strings.
- Added raw and triple-quoted strings, including the specified basic escape
  behavior and checked unterminated-string diagnostics.
- Added decimal floating-point, exponent, hexadecimal, and byte source
  literals with checked malformed-literal diagnostics.
- Added checked list slicing with optional start, end, and step expressions;
  `list[:end]` now starts at zero without requiring a redundant `0`.
- Added a detailed inventory of the expression foundation and split the language
  support matrix so partial literal, operator, collection, struct, annotation,
  and metadata support is explicit.
- Made tail-position `recur(...)` share ordinary positional, named, default,
  variadic, and spread argument binding, including function match bodies.
- Added call-time default parameters evaluated in the callee's defining
  environment.
- Added final variadic parameters, including checked named rest values.
- Added named ordinary-function arguments with checked unknown and duplicate
  parameter diagnostics.
- Added positional call spreads and list-literal spreads with left-to-right,
  single-evaluation behavior and checked non-list failures.
- Added a dependency-ordered language foundation roadmap covering complete call
  semantics, remaining expressions, modules, conformance, concurrency, and the
  gate for measured VM optimization.
- Documented the measured VM optimization plan, compact metadata direction,
  capture-aware local storage, and the decision gate for any future register
  VM.
- Added identity-bearing untyped struct schemas, stored field defaults, checked
  construction, structural instance equality, and field access.
- Added bracketed computed map-pattern keys, evaluated once through indexed
  runtime pattern operands.
- Added pinned `^name` patterns backed by indexed runtime pattern operands.
- Added comma-separated, non-binding alternatives within a `match` case.
- Added `name @ pattern` matching and destructuring to bind a whole value
  alongside its nested pattern bindings.
- Added anonymous final `...` patterns that discard remaining list items or
  map entries.
- Fixed deferred cleanup to preserve caller scopes, run older cleanup after a
  replacement error, and drain a deferred action's own cleanup before return.
- Fixed successful non-tail `match` stack cleanup and nested-scope cleanup
  before `recur(...)` starts its next iteration.

- Added `defer onerror(err)` cleanup, structured VM-fault bindings, and
  recovery that returns the handler result from the handling function.

- Adopted `{type, msg, data}` as the Slug-visible VM-fault value for future
  `defer onerror` handlers.

- Added `defer onsuccess` cleanup for normal scope completion.

- Extended plain `defer` cleanup to checked VM runtime faults.

- Added LIFO plain `defer` cleanup for normal returns and uncaught throws.

- Added checked language-level `throw` with the thrown Slug value, source
  location, and call frames retained by uncaught runtime errors.

- Clarified the policy requiring undocumented Slug-visible decisions to be
  recorded in their owning normative document before implementation.

- Added exact map patterns with `{| ... |}`.
- Added named `...rest` captures for non-exact map patterns.
- Added list and map destructuring for `val` and `var` declarations.
- Added function match bodies with their parameter-derived subjects.
- Added non-exact string-key map patterns for `match`.
- Added `if` guards for match cases.
- Added literal and list-pattern `match` expressions with case-local bindings.
- Preserved escaping closure captures across `recur(...)` iterations.
- Added stack-safe tail recursion through `recur(...)`.
- Clarified that Slug uses recursion, including tail-position `recur(...)`, for
  repetition and has no `while`, `for`, `loop`, `break`, or `continue` forms.
- Added explicit `return expression` for early exit from source functions.
- Removed symbols from the language value model. Bare map keys, map patterns,
  dot access, module exports, and configuration keys now use strings.
- Preserved integer precision in integer arithmetic and comparisons; rejected
  oversized bytecode calls without host overflow; and improved map dot lookup
  plus runtime frame names and call-site spans.
- Added parser nesting limits and support for `//`, `/* ... */`, and `/** ... */`
  comments.
- Fixed parser stack overflow risks for long prefix sequences and corrected
  comments, infix continuation, delimited multiline expressions, and brace
  disambiguation at source newlines.
- Added short-circuit `&&` and `||` expressions with operator-aware newline
  continuation.
- Added shared mutable binding cells so closures and sibling closures observe
  assignments to captured `var` bindings.
- Added a span-aware Rust source frontend for lexical bindings, functions and
  captures, blocks, conditionals, comparisons, and list/map indexing.
- Added source-located parse and semantic diagnostics plus source spans on
  emitted runtime instructions.
- Adopted a portable `.cslug` compiled-module compatibility contract and
  documented the required versioning, validation, and implementation gate.
- Added the Rust Slug bytecode VM foundation.
- Added initial source parsing, bytecode compilation, and CLI execution for
  bindings, assignments, literals, arithmetic, calls, comments, and `println`.
- Added Codex-focused repository guidance, language-change workflows, local
  validation targets, and continuous integration for agentic development.
- Moved language documentation under `docs/`, added scoped documentation
  guidance, and added an automatically checked language support matrix.
