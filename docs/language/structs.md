# Structs

There is no `struct` declaration. A fixed set of fields is a [closed record
type](record-types.md), `{| name: str |}`, and its values are
maps. The `struct` form that earlier versions had is a compile error whose
fix rewrites it; see the [decision](../decisions/2026-12-19-remove-structs.md).

What remains is the value an enum case with a payload makes. This supplement
describes it: construction, defaults, access, equality, updates, and patterns.

## Payload cases

An enum case may list fields, with optional annotations and defaults, separated
by commas or newlines. A field without a default is required.

```slug
enum Account {
  Guest
  User { name: str, active: bool = true }
}

val user = Account.User { name: "Slug" }
```

A case is its own schema, with an identity of the enum's, qualified by the
case. Default expressions evaluate once, in declaration order, when the enum
is declared, and a default is checked against its field's annotation where it
can be typed. An unannotated field's type is set by its default, as a `var`'s is
by its initializer: `count = 0` accepts only numbers, and a field with neither
annotation nor default has no type, so reading it is the compile error
`untyped_value`.

A generic enum's cases may name its type parameters; see
[Nominal types](nominal-types.md#enumerations).

## Construction

Applying a case to a brace-delimited field list constructs a value. Fields are
separated by commas, with an optional trailing comma; newlines may follow a comma
or precede the closing brace. A missing comma is a parse error: `expected comma
between struct fields`.

Provided field expressions evaluate in source order. Construction rejects an
unknown or repeated field and a missing required field, at compile time where
the case is known, and fills omitted fields with their stored defaults. An empty
construction used directly as a match subject is parenthesized to distinguish
it from the match case block: `match (Marker {}) { _ => true }`.

## Access and equality

Dot access and string-key bracket access read a field; an unknown field is a
compile error where the case is known, and a runtime error otherwise. Two
payload values are equal when they are of the same case and their field values
are equal in declaration order. A payload value is not a map, so it conforms to
an open [record type](record-types.md) but not to a closed one, and it may be a
map key when its fields are valid keys.

## Updating fields

`value + { field: replacement }` creates a new value of the same case with the
named fields replaced; fields it does not name keep their values. For a known
case, an unknown field, a replacement of the wrong type, and a key given twice
are errors. A key computed when it runs, as `p + {[name]: v}`, or a map built at
run time, as `p + changes`, must be a string, and is checked when it runs.
`+` binds less tightly than `.field`, so a field of the result needs
parentheses: `(p + { x: 1 }).x`.

## Patterns

Fields use ordinary map-pattern syntax, with the case as a type constraint:
`user @ {name, active: true}: Account.User` matches a value of that case whose
named fields match. Field requirements are partial: omitted fields are ignored,
and a shorthand field such as `name` binds that field. A field bound from a known
case has its declared type. See [Match and
Destructuring](match-and-destructuring.md).
