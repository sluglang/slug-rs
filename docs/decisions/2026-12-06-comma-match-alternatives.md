# Keep `,` as the match-alternative separator

## Status

Accepted on 2026-12-06. Switching to `|` was implemented on a branch and
reverted before merge. This record explains why, so the question does not
have to be worked out again.

## Context

A match case separates its alternative patterns with `,`:
`"+", "-" => ...`. Agents often write `|` instead, as most pattern-matching
languages do. The first pilot after the strict-typing switch ran into this,
and the parser now reports every such `|` in one `expected_syntax`
diagnostic whose fix rewrites each one to `,`.

Other languages split by lineage:

- `|`: Rust, OCaml, F#, Scala, Haskell (or-patterns), Python 3.10 `match`,
  Java 21 type patterns. These are the pattern-matching languages, where an
  alternative is itself a pattern.
- `,`: Swift, Kotlin `when`, Go `switch`. These are switch statements, where
  the comma lists the labels of one case.

`|` is the more common choice, and the one agents assume. Adopting it was
considered, and implemented, on that basis.

## Decision

`,` remains the only separator between a case's alternatives. `|` between a
case's patterns stays an `expected_syntax` error. The parse reads it as `,`
and continues, so one diagnostic reports every `|` in the file, with one fix
that replaces each with `,`.

## Why not `|`

In Slug, `|` already means something in case position: it forms union types,
and a case's type constraint may be a union. `x: num | str => ...` is one
pattern constrained to `num | str`. With `|` as the separator, the same text
reads as two alternatives. Writing the union as two alternatives,
`x: num | x: str`, does not work either, because alternatives cannot
introduce bindings. The implemented switch had to:

- restrict a case constraint to a single type term and require union
  constraints to be parenthesized: `t: (str | bytes) => ...`;
- add parenthesized grouping to type annotations for that one purpose;
- add a diagnostic for `_: str | bytes`, which would otherwise parse `bytes`
  as a second pattern. That diagnostic can only recognize built-in type
  names, because an unqualified name in pattern position may be an enum
  case. So `_: struct<Foo> | Bar` reads `Bar` as a pattern that matches
  everything, and the only error is an indirect "case is unreachable" on
  later cases.

The comma has no such conflict. At the top level of a case it can only
separate alternatives: commas inside list and map patterns are enclosed in
their brackets, and a constraint's union `|` ends where the `,` begins.

Under strict typing, union constraints are a main way to narrow values such
as `Json` or `any | nil`, so their syntax matters more than how often they
appear in the repository today. Meanwhile, the cost of the agent habit is
bounded: one run, after which the diagnostic's fix corrects every `|` at
once. A rule with an exception and a trap that fails silently costs more
than that.

## Consequences

- One unambiguous rule: `,` separates alternatives, and `|` forms unions,
  including in case constraints.
- Agents that write `|` meet the diagnostic and its fix. Its wording, and the
  agent guide, are where that cost is kept low.
- Nested or-patterns (`[1 | 2, x]`) remain unsupported. A comma cannot
  express them inside list or map patterns. If they are ever added, this
  decision should be revisited along with them, since the separator and the
  nested form should agree.

## Migration

None.
