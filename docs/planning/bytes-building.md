# Building bytes from numbers

Status: implemented (2027-01-01): the template, then the pattern, `f32` and
`f64`, and `bytes` fields. The rules are in the
[language specification](../language/language-specification.md#bytes-templates);
the `pack` function was not built.

## Problem

The only way to put a number into `bytes` is one byte at a time:

```slug
val le16 = fn(value:num):bytes { 0x"" :+ (value & 255) :+ ((value >> 8) & 255) }
val le32 = fn(value:num):bytes { le16(value & 0xffff) + le16((value >> 16) & 0xffff) }
```

`slug-archive-zip` carries these helpers, and anything that writes a file
format, a network protocol or a buffer for native code needs its own. It is
also slow. A Doom renderer whose forks pack 28-byte column records for one
native call spends about 16% of its profile on the packing, with about 9,300
records a frame.

## Other tools

| Tool | Writing | Reading |
|---|---|---|
| Erlang, Elixir bit syntax | `<<X:16/big, Y:32/little>>` | the same form as a pattern |
| Python `struct` | `pack(">HI", x, y)` | `unpack` with the same format |
| Go `encoding/binary` | `binary.BigEndian.AppendUint16(out, x)` | `binary.BigEndian.Uint16(b)` |
| Rust | `out.extend(x.to_be_bytes())` | `u16::from_be_bytes` |

## The two shapes

### A typed bytes template

Fields inside a bytes literal, written as string interpolation is:

```slug ignore
// A column record for a native call.
0x"${x:u16be}${top:u16be}${bottom:u16be}${tint:u24be}${flags:u8}${v:i32be}"

// A zip extended-timestamp field: hex digits and fields mix.
0x"${EXTENDED_TIME:u16le}050001${seconds:u32le}"

// A WAD thing.
0x"${x:i16le}${y:i16le}${angle:u16le}${kind:u16le}${flags:u16le}"
```

### A function

```slug ignore
bytes.pack("u16be u16be u16be u24be u8 i32be", [x, top, bottom, tint, flags, v])
bytes.pack("u16le u16le u8 u32le", [EXTENDED_TIME, 5, 1, seconds])
bytes.pack("i16le i16le u16le u16le u16le", [x, y, angle, kind, flags])
```

It cannot be a clutch function: a foreign function takes no list, so it needs
the VM as the template does.

## Measurements

Both were tried as throwaway VM builtins: `packList(format, values)`, and a
fixed twelve-field `packRecord` standing in for a compiled template. Both check
ranges. Non-PGO builds on an 8-core Mac, so compare the rows with each other
only.

12,000 records of 28 bytes, each appended to a `var`:

| | 1 thread | 4 forks |
|---|---|---|
| appending a constant (no record built) | 3.4–3.5 ms | 1.7–1.8 ms |
| `:+` chain | 11.6–12.0 ms | 3.6–3.7 ms |
| `packList` | 3.9–4.0 ms | 1.4–1.5 ms |
| template stand-in | 3.5–3.6 ms | 1.3–1.4 ms |

Either removes nearly all the cost of building a record. The constant row is no
floor: it is not clear why it is no cheaper than the builtins, so no ratio is
claimed from these figures.

The Doom renderer at one-pixel columns, without pipelining, 600 headless
frames, three runs each:

| Packing | Elapsed | Share of profile |
|---|---|---|
| `:+` chain | 14.7–15.9 s | 16% |
| `packList` | 13.5–13.9 s | 12% |
| template stand-in | 13.4–14.0 s | 11% |

**Speed does not choose between the two.** Reading a format string and building
a list each call cost little.

Not measured: a frame rate in a window; a real parsed template; and appending
fields straight into the target, which would save the temporary `bytes` both
stand-ins make.

## Comparison

| | Template | Function |
|---|---|---|
| Wrong field count | cannot happen | at run time, unless the checker reads literal formats |
| Unknown field type | compile error | as above |
| A value that is not a number | compile error | compile error for the whole list only |
| Reading the line | each value beside its type | values and types matched by position |
| A format chosen at run time | no | yes |
| A route to reading binary data | the same form as a pattern | a separate `unpack` returning an untyped list |
| Work | grammar, checker, compiler, VM, native tier | one builtin, native tier |

## Proposal

The template. Its case is the compile-time checks, readability and the route to
patterns, not speed. The function is the cheaper choice if those are not worth
a language change.

### Fields

`${expression:type}`, where `type` is one of:

- `u8`, `i8`;
- `u16`, `i16`, `u24`, `i24`, `u32`, `i32`, `i64`, each followed by `le` or
  `be`.

Byte order is always written for a field wider than a byte: the formats in this
repository already need both. `u64` is left out, since a `num` integer is a
signed 64-bit one. `i64` is in the first version, for completeness.

- A value outside the field's range fails with an error. Nothing is cut off
  silently; a program that wants the low bits writes `${n & 0xffff:u16le}`.
- A value that is not an integer fails. Use `int` first.
- Signed fields are two's complement.
- The checker rejects a value that cannot be a `num`, and an unknown type.

### Syntax

- `$` means nothing in a bytes literal today, so existing literals keep their
  meaning.
- `${...}` matches string interpolation. The `$name` short form is not offered:
  a field needs a type.
- The type follows the last `:` outside any bracket. Check this against `:+`
  and slices when writing the grammar.
- Hex digits around fields keep their rule: a whole number of pairs between
  one field and the next.
- No spaces inside a bytes literal, as today. They can be allowed later if
  needed.

### Implementation notes

- The native tier must compile the operation. A builtin it declines sends the
  function, and its callers, back to the interpreter.
- `out + 0x"..."` already appends in place when `out` is a `var` or a value
  read for the last time. Writing fields directly into `out` can follow if it
  measures as worthwhile.

## Later

- A `bytes` field of a given size in a pattern, such as a name of eight bytes
  or a body whose length an earlier field gives. Today the pattern takes the
  rest and a guard or a slice checks it.
- Binding the rest without copying it.
