# Regular expressions: `slug.text.regex`

## Status

Accepted (2026-12-20), implemented.

## Context

`slug.string` has literal operations only: `split`, `contains`, `indexOf`,
`startsWith`, `endsWith` and `replace` all take a fixed piece of text. A program
that reads a log line, checks that an input looks like an identifier, pulls the
number out of `"retry in 30s"` or splits on "one or more spaces or commas" writes
a scanner by hand, character by character, as `slug.fmt.toml` and the Markdown
clutch do for their own grammars. That is the right tool for a grammar and the
wrong one for a pattern.

A regular expression engine is a well-understood piece of software with one
well-known way to go wrong: a backtracking matcher takes exponential time on
patterns such as `(a+)+$` against `aaaa…b`, and a program that matches a pattern
it did not write against text it did not write (a route, a filter, a user's
search) hands the caller a way to stop it. Which engine, and which language the
patterns are written in, decide whether that is possible.

Two other facts shape the choice:

- **Slug has no native regex and the team wants to prove the language can carry
  one.** The engine is written in Slug, in `slug-core`, with no native code and no
  new crate to watch. It is also the first library in the repository that is
  mostly a tight loop over text, which makes it a real workload for the VM's
  optimization work (compare the Crawl and tiny-interpreter measurements).
- **A string's positions are Unicode scalar values**, not UTF-8 bytes
  (`text[i]` is one character; `len` counts characters), so an engine that works
  over characters returns positions that index the same string.

## Decision

- **A new module, `slug.text.regex`, in `slug-core`,** written in Slug, with no
  native code. The name sits beside `slug.text.markdown` and `slug.text.mustache`,
  which are in their own clutches; the name is where a program looks for text
  tools, whichever clutch holds the module.

- **The engine is a Thompson NFA run as a Pike VM.** A pattern compiles to a
  small program of instructions (character, class, any, split, jump, save,
  assertion, match). The matcher steps every live thread over the text once,
  character by character, keeping threads in priority order. Matching takes time
  proportional to `len(text) × len(program)` and memory proportional to
  `len(program)`: there is no backtracking, so no pattern can take exponential
  time, and no recursion, so no pattern can overflow the stack.

- **The syntax is the RE2 / Rust `regex` dialect,** and the module documents it
  as that. It has no backreferences and no look-around, which are what make a
  matcher backtrack. A program that wants either writes a scanner. Choosing the
  dialect also means a native engine could replace this one later without a
  program noticing, and that the same cases run against Rust's `regex` crate as a
  check ([Tests](#tests)).

  | Syntax | Meaning |
  | --- | --- |
  | `a`, `\.`, `\n` `\t` `\r` `\\` | a character, escaped where it is special |
  | `\x41`, `\u{1F600}` | a character by code |
  | `.` | any character but `\n`; any character with `(?s)` |
  | `[abc]`, `[a-z]`, `[^abc]` | a class and its negation; `\]`, `\-`, `\\` escape inside |
  | `\d` `\w` `\s` and `\D` `\W` `\S` | ASCII digits, word characters `[0-9A-Za-z_]`, and whitespace `[ \t\n\r\f\v]` |
  | `[[:alpha:]]` and the other POSIX names | ASCII classes inside a class |
  | `^` `$` | start and end of the text; of a line with `(?m)` |
  | `\A` `\z` | start and end of the text, with or without `(?m)` |
  | `\b` `\B` | a boundary between a word character and not, and its negation (ASCII) |
  | `x*` `x+` `x?` | zero or more, one or more, zero or one; greedy |
  | `x*?` `x+?` `x??` | the same, lazy |
  | `x{n}` `x{n,}` `x{n,m}` and `{…}?` | counted repetition, greedy and lazy |
  | `x\|y` | alternation; the left side is preferred |
  | `(x)` `(?:x)` `(?<name>x)` `(?P<name>x)` | a numbered group, a group that does not capture, a named group (either spelling) |
  | `(?i)` `(?s)` `(?m)` `(?x)` and `(?i:x)` | flags, for the rest of the group or for `x`: case-insensitive, `.` matches `\n`, multi-line anchors, free spacing with `#` comments |

- **Matching is leftmost-first,** as Perl, RE2 and Rust's `regex` do: the match
  that starts earliest wins, and among those the one the pattern prefers (greedy
  repeats take more, lazy ones less, the left of `|` first). `(a|ab)(c|bcd)` on
  `abcd` is `abcd`, not `abc`. This is the order a programmer who has used any
  other engine expects.

- **Unicode is by character, and shorthand classes are ASCII.** Every position
  and length is in characters. A literal or a class range may be any character,
  and `[α-ω]` works. `\d`, `\w`, `\s` and `\b` are ASCII, as in RE2's default;
  `(?i)` folds case with `slug.string`'s `lower`, which is the simple mapping.
  Unicode property classes (`\p{L}`, `\p{Greek}`) are not in the first version
  ([not decided](#not-decided)); until then `[\u{370}-\u{3FF}]` or
  `slug.string.isLetter` does the work.

- **The API.** The text is the first parameter, as in `slug.string`, so a
  pipeline reads in order (`line /> regex.find(pattern)`).

  ```text
  type Regex                       // opaque: what compile returns
  type Match = {| text: str, start: num, end: num,
                  groups: list<str|nil>, named: map<str, str|nil> |}

  compile = fn(pattern:str, flags:str = ""):Regex
  test = fn(text:str, re:Regex):bool
  find = fn(text:str, re:Regex, from:num = 0):Match|nil
  findAll = fn(text:str, re:Regex):list<Match>
  replace = fn(text:str, re:Regex, replacement:str, limit:num = 0):str
  split = fn(text:str, re:Regex, limit:num = 0):list<str>
  escape = fn(text:str):str
  ```

  ```slug
  val regex = import("slug.text.regex")

  val version = regex.compile("(?<major>\\d+)\\.(?<minor>\\d+)")
  val m = "slug 0.11.0" /> regex.find(version)
  m.text                // "0.11"
  m.named["major"]      // "0"
  m.start               // 5
  "a1b22c333" /> regex.findAll(regex.compile("\\d+"))
                        // matches "1", "22", "333"
  "2026-12-20" /> regex.replace(regex.compile("(\\d+)-(\\d+)-(\\d+)"), "$3/$2/$1")
                        // "20/12/2026"
  "a, b,c" /> regex.split(regex.compile(",\\s*"))   // ["a", "b", "c"]
  ```

  - `compile` takes the pattern and optional flags (`"i"`, `"s"`, `"m"`, `"x"`
    in any combination), which are the same as `(?i)` at the pattern's start.
    A program compiles once and reuses the result; `Regex` holds only the compiled program.
  - `find` returns the leftmost match at or after position `from`, or `nil`.
    `start` and `end` are character positions in `text`, with `end` exclusive,
    so `text[m.start:m.end] == m.text`. `groups` holds groups 1 to n in
    order, `nil` for a group that took no part; `named` holds the named ones,
    which are also in `groups`.
  - `findAll` returns every non-overlapping match, left to right. After an empty
    match the next search starts one character on, so `x*` on `"aaa"` gives four
    empty matches and not an endless list.
  - `replace` writes `replacement` for each match, or for the first `limit`
    matches when `limit` is above 0. In `replacement`, `$1`, `$name` and `${name}`
    are groups (a name is the longest run of letters, digits and `_`, as in Rust's
    `regex`, so `$1a` means the group `1a` and `${1}a` the group 1 and an `a`),
    `$0` is the whole match, and `$$` is a dollar sign. A reference to a group
    that does not exist is the empty string.
  - `split` cuts `text` at each match, as `slug.string.split` does at a literal; a
    `limit` above 0 gives at most that many pieces.
  - `escape` returns `text` with every syntax character escaped, so a literal can
    be placed in a pattern.

- **Errors.** `compile` throws `regex.syntax` for a pattern it cannot read, with
  the position in the message (`unclosed group at 7`, `repeat of nothing at 0`).
  A pattern is a program's own text, so a bad one is a bug, not a value at the
  edge; compare `slug.string.toInt`, whose text arrives from outside. `find` and
  the rest throw `regex.argument` for a `from` outside the text. Matching never
  throws on any text.

- **Limits keep a hostile pattern small.** A pattern longer than 10,000
  characters, a counted repeat above 1,000, or a compiled program above 100,000
  instructions throws `regex.limit` (`(a{1000}){1000}` is a million
  instructions and is refused, not built). With a program of bounded size and the
  Pike VM's bounded work per character, a pattern from anywhere has a known cost.
  The limits are constants in the module and are documented.

- **The first optimization is cheap and in Slug:** a pattern that begins with a
  literal prefix finds each candidate start with `indexOf` instead of stepping the
  VM at every position, and a pattern anchored with `^` stops after the first
  start. Anything beyond that (a lazily built DFA, a literal set) waits for the
  benchmark ([Not decided](#not-decided)).

- **The module is `slug-core`'s,** with a documentation page in the clutch
  (`docs/text-patterns.md`) giving the syntax table, the API and the cost model,
  and a short note in the strings page pointing at it for anything a literal
  `split` or `replace` cannot do.

### Tests

- **A table of fixed cases,** each a pattern, a text and the expected matches and
  groups, covering every row of the syntax table; the boundary cases (empty
  pattern, empty text, empty matches in `findAll`, `^` and `$` with and without
  `(?m)`, `\b` at the ends); the priority cases (`(a|ab)(c|bcd)`, greedy against
  lazy, nested groups); multi-character and astral text (`é`, `😀`), and
  positions that index the string; and each error.
- **A third-party corpus.** `scripts/regex-corpus` converts the test data of
  Rust's `regex` crate (`testdata/*.toml`, about 1,200 cases, MIT OR Apache-2.0)
  into `tests/regex_corpus.slug`: byte offsets become character positions, spans
  become group texts, and the cases outside the dialect (Unicode classes and
  semantics, the `u`, `U` and `R` flags, overlapping and other search kinds) are
  dropped and counted. About 650 cases and the patterns that must be refused remain.
  The expectations are the crate's own reviewed suite, not ones written for this
  engine, and it is what holds the "same as RE2/Rust" claim up. (This replaces the
  first idea of generating expectations with a throwaway program: the crate
  already has them.)
- **A cost test.** `(a+)+$` and `(a|aa)+$` against 5,000 `a`s and a `b` finish,
  where a backtracking engine would not in a lifetime; a pattern that hits each
  limit is refused.

### Benchmark

A workload in the `bench-ab` suite: matching a set of log-line patterns over a
fixed 1 MB text, a `findAll` with captures, and a `replace`, reported as
characters per second. It is the first measure of the VM on text scanning, and
the number that "pure Slug" optimization has to move.

## Consequences

- `slug-core` gains a module, its tests and a documentation page; no native code,
  no new library, no dependency to watch, and it runs wherever Slug does.
- It is slower than a native engine by a very large factor. Measured on a laptop
  with a release build: about 100,000 characters a second for a pattern of a few
  dozen instructions with groups, and about 400,000 for a short one
  (`crates/slug-frontend/benches/source/slug/regex-scan.slug`), against hundreds of
  millions for a native engine. The documentation says so and gives the cost
  model: fine for lines, fields, configuration and inputs of thousands of
  characters; for megabytes use a scanner, or wait for the optimization work.
- `slug.string.replace` and `split` stay literal. The two families are not merged:
  a literal `replace(text, ".", "")` must stay what it says.
- XML, HTTP routing and the test runner can use patterns; none of that is part of
  this record.
- Programs get one way to match text that cannot be made to run forever, which is
  a property the docs can state, not a thing every user has to know to avoid.

## Migration

None. The module is new.

## Not decided

- **Unicode property classes** (`\p{L}`, `\p{Lu}`, `\p{Greek}`) and Unicode-aware
  `\w`, `\d` and `\b`. They need data tables, which are large and have a version;
  `slug.string.isLetter` has some of this already, and the right source for the
  rest should be decided with it, not copied in here.
- **Full case folding** for `(?i)`. The first version folds with `lower`; Unicode's
  full folding (`ß` and `SS`) needs the same tables.
- **A lazily built DFA** (the next step RE2 takes) or a prefilter on a set of
  literals, if the benchmark says the Pike VM is the limit. A native engine
  behind the same API is a later option; this record keeps the dialect so that
  stays possible.
- **Group spans.** `Match` gives each group's text but not its positions; adding
  `spans` is compatible and waits for a use.
- **Streaming and byte matching** (`bytes` as the haystack). A regex over bytes is
  a different engine in the corners (invalid UTF-8) and is not part of this.
- **Match iteration as a lazy source** rather than a list, for large texts, once
  there is a standard way to write one.
- **Named flags** (`regex.compile(p, {ignoreCase: true})`) against a string of
  letters. The string is what `(?i)` is and is short; a record is more Slug-like.
