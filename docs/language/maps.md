# Maps

This supplement defines the currently implemented source syntax for maps. The
[Language Specification](language-specification.md) and the public `slug.std`
module define the broader collection API.

## Literals and keys

```slug
val byName = {name: "Slug", status: "ok"}
val byQuotedName = {"name": "Slug", "status": "ok"}
val field = "name"
val byValue = {[field]: "Slug"}
val multiline = {
  'first': 1,
  'second': 2,
}
```

A bare identifier or quoted string in a map literal is a string key. Therefore
`{name: x}`, `{"name": x}`, and `{["name"]: x}` use the same key. A number
literal, possibly negated, a bytes literal, `true`, or `false` is a key of its
own type: `{200: "OK", -1: "below", 0x"00": "zero", true: "yes"}`. Every other
reserved word is a string key, so `{nil: 1}` has the key `"nil"`. Bracketing a
key evaluates an expression, so `{[field]: x}` uses the value of `field` as its
key. Map literal entries are evaluated in source order. A literal must not
repeat a key, including through equal keys such as `1` and `1.0`: a repeated
constant key is a semantic error, and a repeated computed key is a checked
runtime type error when the literal is evaluated. Use `+` to overwrite a key.
Newlines immediately inside the braces or after an entry comma are whitespace;
entries remain comma-delimited. A literal whose keys are all distinct string
constants also has a [record type](record-types.md), so the checker knows
what each key holds.

A key must be hashable. Numbers, strings, bytes, booleans, enum values,
native resources, and channels are hashable, and so are lists and payload structs
whose elements and fields all are. An enum value equals another of the same
case of the same enum, and a resource or channel equals only itself, so
`{[file]: state}` keys state by the resource itself, whether or not it is
still open. A list equals a list of equal elements in the same order, so
`{[[x, y]]: cell}` keys a grid by coordinates, and a payload struct equals one
of the same case with equal fields. `nil`, maps, and functions are not valid
map keys, and neither is a list or payload struct containing one; the error names
what it contains.
An integer and a float key are equal only when the float exactly represents
that integer, so `1` and `1.0` address the same key without conflating large
integers above binary64's exact range. `0` and `-0.0` are equal. Every Slug
number is finite, so `NaN` and infinities cannot be map keys.

Map patterns use the same bare, quoted, literal, and bracketed key forms; a literal key needs an explicit pattern, as in `{200: status}`. A bracketed
map-pattern key is evaluated once before its pattern is tested; an unhashable
result follows the runtime type-error path.

## Access

```slug
val user = {name: "Slug"}
user.name       // string-key lookup
user["name"]   // equivalent string-key lookup
```

Bracket access evaluates its index expression. Dot access uses the property
identifier as a string key. Missing map keys evaluate to `nil`.

Maps do not have special method-call syntax. `m.key()` means ordinary lookup
followed by an ordinary call; no implicit map receiver is inserted.

## Typing a map literal

A literal's type is the type of what it holds, so `{name: "a", count: 1,
extra: nil}` is `map<str, num|str|nil>`, and `map<str, any>` does not accept
it: `any` excludes `nil`. Annotate a mixed literal as `map<str, any|nil>`, or,
better, name its fields with a [record type](record-types.md), `{name: str,
count: num, extra: str|nil}`, which also keeps each field's type when it is
read. Bind a value to its type before it joins a literal or a `match` whose arms
differ in shape: `val row:Row|nil = first(rows)`, then `{title: t, row: row}`.

## Persistent updates and keys

Maps are immutable, unordered values. `+` merges two maps into a new map, and
`-` removes one key into a new map. A right-hand merge value overwrites an
existing key. Removing a missing key leaves the map unchanged.

Two maps are equal when they have the same keys with equal values, regardless
of construction or enumeration order.

A map literal may give each constant key only once, so `{a: 1, a: 2}` is a
compile error. The same `+` sets a payload struct's fields; see
[Structs](structs.md#updating-fields).

```slug
val base = {name: "Slug", status: "ready"}
val updated = base + {status: "done", version: 1}
val withoutName = updated - "name"
val configured = withoutName + { timeout: 5000, mode: "fast" }
```

Maps are unordered. Map construction still evaluates entries in source order,
but that order is not retained by the resulting value. `keys(map)` is a
builtin that returns the current keys in unspecified order.
Programs that require an order must order the returned list explicitly. Keys
retain their language value types rather than being converted to strings.

```slug
len(keys(updated)) // 3
```
