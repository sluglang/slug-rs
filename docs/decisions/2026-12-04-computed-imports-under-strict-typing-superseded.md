# Computed imports under strict typing

## Status

Superseded

## Superseded by

[Computed imports are checked against an
interface](2026-12-06-interface-checked-computed-imports.md).

## Context

`import(name, ...)` takes module names as strings, and a name may be
computed: `import(prefix + "std")`. The checker types an import from the
modules it names, which it can do only when they are written out. A computed
import's modules are known only when it runs, so what it gave was unknown,
and under strict typing an unknown value is an error.

Nothing in the repository or in Orble computes an import name. The agent
evaluation's `dynamic_import` review fixture does, since a computed import is
a way for a program to reach code a reviewer cannot see by reading its
imports.

## Decision

A computed import, one whose module names are not all string literals, is a
`map<str, any|nil>`: a map of its modules' exports' values, of no type known
when it is checked. Each name must be a `str`. A member is converted with
`as` where it is used, as data from outside the type system is:

```slug
val std = import(prefix + "std")
val increments = std.map as fn<list<num>, list<num>, fn<num, num>>
```

A conversion to a function type checks only that the value is a function.
What it claims of the function holds when it is called: the function checks
its own parameters on entry, and a call through a function value checks its
result where it is called. So a conversion that misstates a function's
result throws `annotation_mismatch` at the call. A computed import's
exported types are not available, as they are known only when it runs.

An import whose names are all written out is typed from its modules as
before.

## Alternatives

- **Static imports only**, a computed import a compile error. Every module a
  program uses would be known when it is compiled, so tooling could answer
  what it can reach without an escape hatch. It removes a documented
  feature, and the review fixture with it. Nothing uses the feature, so this
  stays open: changing to it later is small.
- **A separate builtin for computed imports**, so `import` is always static
  and the dynamic form is its own name. A new builtin and specification
  section for a feature nothing uses.
