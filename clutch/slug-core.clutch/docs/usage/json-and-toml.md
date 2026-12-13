# JSON and TOML

## `slug.fmt.json`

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

## `slug.fmt.toml`

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-core.clutch/modules/toml.slug).

```text
type Toml = bool|num|str|list<Toml>|map<str, Toml>
parse = fn(text:str):map<str, Toml>
```

Reads TOML documents (https://toml.io), the format of slug.toml
configuration and clutch manifests.

`parse` supports the part of TOML 1.0 those files use: comments, bare and
quoted keys, dotted keys, `[table]` headers, basic and literal strings,
decimal integers, booleans, arrays, and inline tables. Floats, dates and
times, multi-line strings, non-decimal integers, and arrays of tables
(`[[name]]`) are reported as unsupported rather than misread.

A document that is not valid, or uses an unsupported feature, throws an
`Error` whose `type` is `toml.parse` and whose `data` is `{line, column}`,
both counted from 1.

There is no exported TOML writer.
