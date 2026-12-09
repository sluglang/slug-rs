# Match and Destructuring

`match` evaluates its optional subject once and tests cases from top to bottom.
The first matching case whose optional `if` guard is true supplies the result.
A match covers every value its subject may have: one that does not is the
compile error `non_exhaustive_match`. End it with `_ => nil` to give `nil` for
the values no other case matches.

```slug
match value {
  0, 1 => "small"
  n if n > 1 => "large"
  _ => "other"
}
```

When the subject is a map literal, parenthesize it to distinguish it from the
case block:

```slug
match ({name: "Slug"}) { {name} => name }
```

A match in a pipeline omits its subject because the pipeline supplies it:

```slug
value /> match { [head, ...] => head; _ => nil }
```

## Coverage

The checker proves a match covers its subject's values by the types its cases
take whole, as `n: num` and `_: str` cover a `num|str`, and by their
structure:

- `[]` and `[h, ...t]` together cover a list; a list pattern with a rest
  covers the lists at least as long as its items;
- items that each cover their element cover a tuple, as `[n, _]` covers a
  `[num, str]`, and a list literal subject, including a function's `match`
  body over its arguments, is the tuple it is;
- `true` and `false` cover a `bool`, `nil` covers `nil`, and a string or
  number literal covers its literal type;
- map patterns cover a record type when each field's patterns cover that
  field's values. A map pattern never covers a `map<K, V>` or `any|nil`,
  whose keys may be absent, so such a match ends with a binding or `_`.

A guard may be false, so a guarded case covers nothing. A case that earlier
cases already cover is `unreachable_match_case`. In an `onerror` handler,
whose caught value is `any|nil`, end a match of it with `_ => throw err`, so
errors it does not name keep propagating.

## Patterns

The target language pattern forms are:

- literals, including `nil`, numbers, strings, and booleans;
- `_` for a wildcard;
- an identifier to bind the matched value;
- `^name` to compare with an existing enclosing binding;
- `name @ pattern` to bind a value as well as require a nested pattern;
- list patterns, which also match bytes as a sequence of numeric bytes, with a
  final spread pattern such as `[head, ...tail]`;
- map patterns, with `{}` matching only an empty map and a final spread entry
  such as `{name, ...rest}`;
- a top-level declaration map selector, `{*}`, which binds every string-keyed
  map entry into the module scope;
- exact map patterns, delimited by `{|` and `|}`, which reject extra keys and
do not allow a spread entry; and
- a type constraint attached to a complete match-case pattern, such as
  `user @ {name}: struct<User>`.

A map entry without `:` uses a bare key name and binds it to a same-named
identifier. For example, `{name}` requires the `"name"` key and binds its value
to `name`. A quoted static string is also a string key, so `{"status": 200}`
matches that exact key-value pair. A bracketed map-pattern key evaluates its
expression once before its containing pattern is tested. For a case with
alternatives, all computed key expressions are evaluated in pattern traversal
order before any alternative is tested. Each expression uses the enclosing
lexical scope, before any bindings from that pattern exist, and its result must
be a valid map key. Unlike a bare identifier key, quoted and bracketed keys
must be followed by `:` and an explicit value pattern.

An empty map pattern, `{}`, matches only an empty map. Non-empty ordinary map
patterns permit additional keys; use `{| ... |}` to require an exact non-empty
map shape.

```slug
match user {
  {} => "empty"
  {name, age: years, ...rest} => name
  {"status": 200} => "ready"
  {[field]: value} => value
  {|name: "Slug"|} => "exact"
  _ => "other"
}
```

A list or map spread is final. An unnamed `...` discards the remainder and a
named form binds it. Comma-separated alternatives in one case are permitted
only when none of the alternatives introduces a binding. Alternatives are not
separated by `|`, which forms a union in a case's type constraint
(`x: num | str`); [the decision record](../decisions/2026-12-06-comma-match-alternatives.md)
explains why.

List patterns also apply to bytes. Each matched item is a `num` from `0`
through `255`, and a named remainder binds a `bytes` value. Thus `[]` matches
only empty bytes, while `[...]` matches every non-empty byte value.

`{*}` is a declaration-only form and is valid only at module top level. Its
right-hand side must be a map whose keys are strings. Each entry defines a
top-level binding with its key as the name and its value as the binding value.
It is intended for selecting a module's exported values and types, for example
`val {*} = import("slug.std")`; type-only exports become available only in the
local compile-time type namespace. It is not a rest pattern and cannot be mixed
with ordinary map-pattern entries.

### Type constraints

A case pattern may end in `: Type`. The constraint applies to the whole
pattern: the subject must satisfy both the type constraint and the structural
pattern before the optional guard is evaluated. A failed constraint is an
ordinary failed match, not a runtime type error.

```slug
match value {
  user @ {age: 43, name}: struct<User> => name
  {|k1, k2|}: map<str, str> => "two strings"
  b: bool => "$b is bool"
  _: struct => "another struct"
  _ => "other"
}
```

Type constraints are permitted only on whole case patterns. They are not
declaration annotations and cannot appear within list, map, or struct fields.
Consequently, `val value: str = "Slug"` remains a declaration annotation and
`{name: pattern}` remains a map-pattern entry.

The runtime-checkable annotations are the direct value categories `nil`,
`bool`, `num`, `str`, `bytes`, `resource`, `list`, `map`, `fn`, `task`, `sink`, `source`, `schema`,
and `struct`; `struct<Name>` schema identity; unions of runtime-checkable types;
and recursively checked `list<T>` and `map<K, V>` forms. `any` matches every
non-nil value, and `any|nil` matches every value. A collection constraint
checks every element or entry, including entries captured by a rest pattern.

Function signatures, task and channel payload annotations, tuple types, and
generic parameters are not runtime-checkable. Using one as a case constraint
is a source error. A `struct<Name>` constraint resolves `Name` as a schema
binding; an unknown name is a source error, while a resolved value that is not
a schema follows the checked runtime type-error path.

A successful constraint narrows the case bindings during semantic analysis. When
the match subject is a simple binding, it is narrowed to the same constraint
within that case; arbitrary expression aliases are not tracked.
For example, `b` has type `bool` in `b: bool`, and `name` has type `str` in
`{name}: map<str, str>`.

For a known `struct<S>` constraint, a named map-pattern field uses the field
type declared by `S`. The same field precision applies to declaration
destructuring of a known `struct<S>`.

The current Rust subset implements type constraints, including recursive list
and map checks, schema identity, and case-local narrowing during compilation.

`var` and `val` accept these patterns on their left side. A non-matching
destructuring declaration follows the language error path. See
[slug.ebnf](slug.ebnf) for the grammar and the Language Specification for
function match bodies.
