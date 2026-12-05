# Exhaustive matches

## Status

Accepted on 2026-12-04; steps 1 to 3 of its path, list and tuple
coverage, the compile error for every subject type, and the runtime error,
are implemented. Part of the path of [strict typing
only](2026-11-28-strict-typing-only.md). It replaces the rule of
[static match coverage](2026-08-29-static-match-coverage.md) that coverage
is checked only for closed subject types, and that a match no case matches
gives `nil`.

## Context

A `match` that no case matches gives `nil`. The checker already rejects a
non-exhaustive match when the subject is of a closed type: a scalar, an
enum, or a union of tagged records or tuples. `match k { "a" => 1 }` is
`non_exhaustive_match` ("missing str") for a `k:str`. The same match over a
list, a map, a record, or `any|nil` compiles and gives `nil` for whatever
it does not cover. So whether a gap is an error depends on the subject's
type, which nothing at the match shows.

The silent `nil` is a footgun:

- **Error handlers.** Under strict typing a `defer onerror(err)` handler
  narrows what it caught by matching its shape
  ([decided](../planning/typed-slug.md) on 2026-12-04). A handler written
  as `match err { {type: "io"} => ... }` without `_ => throw err` gives
  `nil` for every other error. A handler that completes recovers, so it
  swallows every error it does not name, with no diagnostic. In the strict
  pilots, agents wrote the `throw` each time, but nothing would have caught
  them if they had not.
- **Destructuring disagrees.** `val [a, b] = xs` throws the runtime error
  `match` when `xs` is not a pair, while `match xs { [a, b] => ... }` gives
  `nil`. The same pattern either throws or gives `nil` depending on where it
  is written.
- **The result type hides it.** A match that may fall through has `nil` in
  its type, which surfaces, if at all, far from the match, as a mismatch
  where the value is used.

How the repository uses the fallthrough, from a temporary trace of every
match over an open type with no case covering what remains (74 matches,
compiled with gradual typing):

- **38 already cover every value, but the checker cannot tell.** They are list
  and tuple patterns: `std.map`'s `[[], ...]` and `[[h, ...t], ...]`,
  `bindAll`'s `[]` and `[value, ...rest]`, `fromHex`'s guarded cases ending
  in `[at, _]` over a pair. List and tuple patterns do not establish
  coverage today.
- **27 have subjects of unknown type**, mostly in gradual benchmark code.
  Under strict typing their subjects have types.
- **About 9 rely on the `nil`**: a lone `[shown, more]` destructure, a
  `[0, _] => nil` beside one other case, and the like.

## Decision

A match must cover every value its subject may have. This is the language's
behaviour, under every subject type, not an option or a mode.

- **A match the checker cannot prove exhaustive is a compile error**,
  `non_exhaustive_match`, naming what remains uncovered where it can, as
  today's closed-type diagnostic does. A guard is still treated as possibly
  false.
- **`_ => nil` says that falling through is intended.** It is the one way
  to give `nil` for values no other case covers; there is no annotation or
  keyword for a partial match.
- **List and tuple patterns establish coverage.** For a list: `[]` and
  `[h, ...t]` together cover it; `[...rest]` and a binding cover it alone;
  patterns of each length up to a rest pattern cover it with that rest. For
  a tuple: items that each cover their element cover the tuple, as
  `[at, _]` covers a pair. A map or record pattern covers a record type
  when each key's pattern covers its field, and never covers a `map<K, V>`
  or `any|nil`, whose keys may be absent; such a subject needs a binding
  or `_`.
- **An unmatched match throws** the runtime error `match`, "no case of this
  match matched the value", as a failed destructuring does, rather than
  giving `nil`. Checked code cannot reach it; it is the backstop for a
  subject whose value broke its type, as through a native function, and
  for a subject of unknown type in gradual code, which the checker leaves
  to run time.
- **Unreachable cases** stay an error, `unreachable_match_case`, and gain
  the same list and tuple knowledge.

A subjectless match, a function body of cases over its arguments, follows
the same rule over the tuple of its arguments, and one a value is piped to,
over that value's type. A list literal subject, as `match [a, b]`, is the
tuple of its items' types, as long as it is written.

A subject of unknown type, or with unknown parts, as the arguments of a
function whose parameters have no types, is gradual code: its match is
checked once the subject has a type. Under strict typing every subject has
one, so the exemption ends with the switch.

## Consequences

- A gap in a match is found where the match is written, whatever the
  subject's type. An error handler that names some errors must say what
  happens to the rest.
- A match's result type no longer gains `nil` for values it does not cover:
  only a case that gives `nil` adds it.
- `match` and destructuring agree: a pattern that does not match throws
  `match` either way.

## Migration

- The repository's 9 or so matches that rely on the fallthrough gain
  `_ => nil`, and the 27 untyped ones are checked when their subjects are
  typed. With list and tuple coverage, the 38 that already cover every value
  need no change.
- Code outside the repository, as Orble's, that relies on the fallthrough
  fails to compile until it adds `_ => nil` or a case for what remains. The
  diagnostic says so, with a fix that adds the case.
- Compiled `.cslug` programs whose matches fell through now throw `match`
  there when run.

## Alternatives

- **Exhaustiveness opt-in**, as a `match!` or an annotation. It leaves the
  footgun wherever no one thinks to ask, and the checker already defaults to
  exhaustive for closed types.
- **Opt-out per match**, as a `partial match`. `_ => nil` already says it
  with no new syntax, and says what the fallthrough gives.
- **Exhaustiveness without list and tuple coverage.** The 38 correct matches
  would each need a `_` case that can never run, which the unreachable-case
  check could not flag, and which hides real gaps among them.
- **Keep the `nil` and warn.** Slug's diagnostics are errors; a warning that
  is usually right is a rule to make, not to suggest.

## Path

1. List and tuple coverage in the checker, for exhaustiveness and
   unreachable cases alike, with tests of each form above.
2. `non_exhaustive_match` for every subject type, with a fix adding `_ =>
   nil` or the missing case; the result type no longer gains `nil` for a
   gap.
3. The runtime `match` error for an unmatched match.
4. Migrate the repository's matches that rely on the fallthrough.
5. Specification (`match-and-destructuring.md`'s "If no case matches, the
   result is `nil`"), agent guides, diagnostic code registry, changelog,
   and the plan.
