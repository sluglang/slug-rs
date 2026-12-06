# Recursive result inference

## Status

Accepted on 2026-12-06.

## Context

Under [strict typing](2026-11-28-strict-typing-only.md), a function without a
declared result is declared with an unknown one until its body is checked. A
call to itself in that body gives `unknown`, and since `unknown` absorbs every
union it joins, the body's result is `unknown` too: `fib` and `fact` were
`untyped_value` errors asking for `:num`, though every path that does not
recurse says what they give. Agents and people writing small examples met it
first.

## Decision

A function bound by name, its result not declared, whose body names it is
checked in trials before it is checked for real. The first trial assumes each
call to itself gives `never`, which no union keeps, so the paths that do not
recurse give a first result. Each next trial assumes the result the last one
found. When a trial finds a result assignable to the one it assumed, that is
the function's result, and the real check proceeds as if it were declared.
The assumption is then proven by induction: assuming the calls give no more
than it, the body gives no more than it.

A trial that fails, finds `never` (every path recurses) or `unknown`, or four
trials that do not settle leave the function as before, and the same error is
reported. Trials check in an environment whose records are copies
(`Environment::speculative`), so a failed or superseded trial leaves nothing
behind; unlike the `nil`-start trial, it keeps `nil`-started vars inferred.

## Consequences

- `fib`, `fact`, accumulating helpers, and loops ending in `nil` need no
  result annotation; a recursive function local to another may use its
  parameters.
- No program that compiled before is changed or rejected: the real check
  sees what a declared result would show it, and a function whose trials
  fail is checked as before.
- Each trial copies the module's records, so a module of many unannotated
  recursive functions checks in time quadratic in their number: 2,000 in one
  module take 1.4 s against 0.15 s annotated; 400, 0.07 s against 0.05 s.
  The repository's sources declare these results and do not change.
  An overlay of records would remove the copy if it matters.
- Mutual recursion is unchanged. A function whose result is `[]` or `{}` on
  its base path is still annotated, as any function giving an empty literal
  is.

## Migration

None: programs that compiled are unchanged. A result annotation on a
recursive function may be dropped where the inferred result is the same.
