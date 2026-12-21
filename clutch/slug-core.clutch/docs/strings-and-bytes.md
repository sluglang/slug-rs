# Strings and bytes

## `slug.string`

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-core.clutch/modules/string.slug).

```text
ord = fn(character:str):num
chr = fn(code:num):str
fromBytes = fn(data:bytes):str
toBytes = fn(text:str):bytes
sort = fn(strings:list<str>):list<str>
join = fn(strings:list<str>, separator:str = ""):str
toInt = fn(text:str):num|nil
chars = fn(text:str):list<str>
split = fn(text:str, separator:str):list<str>
contains = fn(text:str, part:str):bool
indexOf = fn(text:str, part:str):num|nil
startsWith = fn(text:str, prefix:str):bool
endsWith = fn(text:str, suffix:str):bool
replace = fn(text:str, old:str, new:str):str
isDigit = fn(c:str):bool
isLetter = fn(c:str):bool
isSpace = fn(c:str):bool
trim = fn(text:str):str
lower = fn(text:str):str
upper = fn(text:str):str
```

`ord` requires one Unicode scalar; `chr` requires a valid scalar code point.
`toBytes` encodes UTF-8; invalid UTF-8 passed to `fromBytes` throws
`string.utf8`. `toInt` accepts signed decimal integers and returns `nil` for
invalid or out-of-range input, including surrounding spaces or fractions.
`split` requires a non-empty separator and preserves empty pieces.
`indexOf` counts in characters, as indexing and slicing do, and is `nil` for no
match. `replace` replaces every occurrence, and requires a non-empty string to
replace. `slug.std` has a `contains` of its own, for lists: a module using both
binds one of them under another name, as
`val {contains: containsText} = import("slug.string")`.
`chars` returns Unicode scalar strings. `isDigit`, `isLetter`, `lower`, and
`upper` use ASCII rules; `trim` removes spaces, tabs, CR, and LF at both ends.
`sort` returns a stable ascending copy using Slug string ordering.

These all work on literal text. For a pattern (several spaces or commas, a
number in a line, a name that must look a certain way), use
[`slug.text.regex`](text-patterns.md).

Out-of-range arguments throw `string.range`.

## `slug.bytes`

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-core.clutch/modules/bytes.slug).

```text
find = fn(data:bytes, needle:bytes, from:num = 0):num|nil
findAny = fn(data:bytes, set:bytes, from:num = 0):num|nil
toHex = fn(data:bytes):str
fromHex = fn(text:str):bytes
```

Search offsets count bytes. A missing match is `nil`; `from` outside zero
through the data length throws `bytes.range`. `toHex` produces lowercase hex;
`fromHex` accepts either case but requires complete pairs without whitespace
or a `0x` prefix, otherwise it throws `bytes.hex`.
