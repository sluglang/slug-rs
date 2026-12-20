# JSON

`slug.fmt.json`.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-core.clutch/modules/json.slug).

```text
type Json = nil|bool|num|str|list<Json>|map<str, Json>
DEFAULT_MAX_DEPTH = 1000
type Options = {maxDepth: num|nil}
parse = fn(text:str, options:Options = {}):Json
parseStrict = fn(text:str, options:Options = {}):Json
stringify = fn(value:any|nil):str
```

Reads and writes JSON (RFC 8259) documents.

`parse` reads a document into Slug values: an object is a map with string
keys, where a repeated key's last value wins; an array a list; a string a
`str`; a number a `num`; `true` and `false` a `bool`; and `null` `nil`. A
number that is an integer fitting in 64 bits, however it is written, reads
as exactly that integer; any other reads as the nearest binary64 value,
rounding a tie to even. `stringify` writes a value as compact, canonical
JSON: no whitespace, map keys in ascending order, numbers as Slug displays
them.

An invalid document throws an `Error` whose `type` is `json.parse` and whose
`data` is `{offset}`, the index of the first character at which the text
can no longer be valid JSON, or its length when it ends too early. A value
with no JSON form throws one whose `type` is `json.type`.

`parseStrict` reads the same documents but rejects an object that repeats a
key, for protocols where a repeated key must not be silently resolved.

Both refuse a document with more than 1000 arrays and objects open at once,
throwing an `Error` whose `type` is `json.limit`: reading one costs memory
for every level, so untrusted input must not choose how deep it goes. The
`maxDepth` option raises or lowers the limit.

An invalid `maxDepth` throws `json.options`. Narrow the `Json` that `parse`
returns with `match` before using it as a list or map. `stringify` refuses
bytes, structs, enums, functions, and maps with keys that are not strings.

A typed record is not `Json` where its type is open: `type Dep = {name: str,
version: str}` lists the fields it checks, so a value of it may hold others
that are not `Json`, and passing one where `Json` is wanted is a type error.
Write the type closed, `type Dep = {| name: str, version: str |}`, to list
every key: a closed record whose fields are `Json` is `Json`, with no cast and
no check, so `val value:json.Json = dep` and `json.stringify(dep)` need no
conversion. A map read back with `parse` becomes a typed record with `as`,
which for a closed type also refuses a key it does not list.
