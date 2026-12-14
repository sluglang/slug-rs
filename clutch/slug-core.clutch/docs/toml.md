# TOML

`slug.fmt.toml`.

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
