# Slug Language Specification

## Status and scope

This document is the normative specification of the Slug language. It defines
the source-language behavior that a conforming Slug implementation must expose.
It does not prescribe a parser, bytecode format, object representation,
scheduler, or host-language implementation.

This edition specifies the source-language core, module system, metadata and
foreign declarations, semantic type checking, error behavior, and structured
concurrency. Library APIs are specified in their individual reference pages.

The developer's guide teaches the language and architectural decision records
explain why a decision was made. Neither is normative. The accompanying
[Runtime Requirements](runtime-requirements.md) specify the observable
execution requirements behind this language specification.

## Conformance and sources

A conforming implementation accepts programs described by this specification
and produces the specified observable behavior. Until every section has a
dedicated conformance case, the repository's tests are the executable evidence
for currently supported behavior:

- grammar: [`slug.ebnf`](slug.ebnf);
- accepted syntax and error behavior: `../../tests/conformance/legacy-syntax`;
- language-wide behavior: `make test`.

If an implementation, a test, and this specification disagree, treat that as a
documentation or implementation defect. Do not infer a language guarantee from
an implementation detail alone.

## Notation

The grammar uses the following EBNF conventions:

- `"token"` is a literal token.
- `A , B` means `A` followed by `B`.
- `A | B` means one alternative.
- `[ A ]` is optional.
- `{ A }` repeats zero or more times.

Unless stated otherwise, source examples use a newline as a statement
separator. Semicolons are also statement separators.

## Program structure

A program is a sequence of statements. A statement may be a declaration, a
control statement, a deferred expression, or an expression whose value is
ignored by the surrounding program.

```ebnf
program       = { statement_sep } , { statement , { statement_sep } } , EOF ;
statement_sep = ";" | NEWLINE ;
```

Newlines separate statements only where the lexer and parser permit automatic
statement termination. Authors should use parentheses or a continued operator
expression when a value spans lines. A newline after an infix operator, or
before a line that begins with one, continues the expression, with or without
comment lines between them. `-` and `!` are
also prefix operators, so a line beginning with `-` continues only when a space
follows the `-`, and one beginning with `!` only as `!=`: after `val k = f(x)`,
a line `-k + 1` is a statement of its own, while `    - k` subtracts. No
statement begins with `else`, so an `else` at the start of a line, after any
blank or comment lines, continues the `if` before it; a `;` before `else` still
ends that `if`.

These words are reserved and cannot be used as names: `as`, `defer`, `else`,
`enum`, `export`, `false`, `fn`, `foreign`, `fork`, `if`, `match`, `nil`,
`nursery`, `onerror`, `onsuccess`, `recur`, `resource`, `return`, `select`,
`spawn`, `throw`, `true`, `val`, and `var`. `limit` is a keyword only
directly after `nursery`, and `task` only directly before `var` or `val` at the
start of a statement; both are ordinary names elsewhere. A reserved word may still
be a map key, a property name after `.`, or a record field name, none of which
binds a name: `{nil: 1, match: true}` has the string keys `"nil"` and
`"match"`, read as `m.nil` and `m.match`. `true` and `false` are the exception
as map keys: like number and bytes literals, they are keys of their own type,
so `{true: 1}` has the boolean key `true`. A map pattern with a reserved key
needs an explicit pattern, `{nil: value}`, since the shorthand `{nil}` would
bind it.

Blocks are expressions containing statements:

```ebnf
block = "{" , { statement_sep } , { statement , { statement_sep } } , "}" ;
```

The value of a block is the value of its final expression. An empty block has
the value `nil`.

## Values and literals

Slug has the following literal value forms:

| Form | Examples |
|---|---|
| Nil | `nil` |
| Booleans | `true`, `false` |
| Numbers | `42`, `1_000`, `0x10` |
| Strings | `"slug"`, `'raw text'` |
| Bytes | `0x"414243"`, `0x""` |
| Lists | `[1, 2, 3]` |
| Maps | `{name: "Slug"}` |
| Functions | `fn(x) { x + 1 }` |

Strings are Slug's only textual value type. The language does not expose a
separate symbol or atom value; implementations may still intern identifiers
internally.

Double-quoted strings interpret escapes, `$identifier` interpolation, and
`${expression}` interpolation, which evaluates any expression in the enclosing
scope, once each, left to right, and inserts its value as `println` shows it
(see [Strings](strings.md)). A literal `$` before a name or `{`, as in a shell
or POM snippet, is written `\$`: `"\${name}"` is the text `${name}`. The
escapes are `\n`, `\r`, `\t`, `\b` (backspace), `\f` (form feed), `\\`, `\"`,
`\$`, and a backslash followed by one to three octal digits, such as `\101`
for `A`. A backslash followed by any other character is kept as written, so
`"\q"` is the two characters `\q`. Single-quoted strings are raw: they
interpret no escapes and no interpolation, so `'\\'` is two backslashes, `'\n'`
is a backslash and an `n`, and `'"'` is one double quote. Tripled quotes
(`'''` and `"""`) write multiline strings with the same rules as their single
forms; a newline right after the opening delimiter or right before the closing
one is omitted.

```slug
'say "hi"' == "say \"hi\""
'\\' == "\\\\"
len("\\") == 1
```

Bytes use pairs of hexadecimal digits. `0x""` is the empty bytes value; a
non-empty bytes literal must contain a whole number of pairs.

Bytes support integer indexing, list-style slices, and concatenation with
other bytes. Indexing returns a number from `0` through `255`; slicing and
concatenation return bytes.

```slug
val bytes = 0x"020304"
bytes[0] == 2
bytes[1:] == 0x"0304"
0x"0102" + 0x"0304" == 0x"01020304"
```

### Bytes templates

A bytes literal with `${expression:type}` fields among its hexadecimal pairs is
a template. It evaluates each expression once, left to right, and writes the
value as the field's type says. The pairs between fields are written as they
are, and there must be a whole number of them.

```slug
val x = 0x1234
0x"${x:u16be}00${x:u16le}" == 0x"1234003412"
0x"${-2:i16le}" == 0x"feff"
```

The integer types are `u8` and `i8`, and `u16`, `i16`, `u24`, `i24`, `u32`,
`i32` and `i64`, each followed by `le` (little-endian) or `be` (big-endian).
A field wider than a byte must name its byte order. Signed fields are two's
complement. The float types are `f32` and `f64`, also followed by `le` or
`be`. A `bytes` field places a bytes value of any length. The type follows the last `:` outside any brackets in the field.

A template that begins with a `bytes` field appends the rest to that value
where the program does not use it again, as `+` does, so a loop may build
bytes up either way. A template copies a module-level `var`, or a `var` a
function captures; add to one with `+`, as `out = out + 0x"${n:u8}"`.

A field's expression is a `num`, or `bytes` for a `bytes` field, checked when
the program is compiled; a value of type `any` is narrowed or converted first. A value an integer field is given that is not an
integer, or does not fit its type, is an error of type `type`; nothing is cut
off. A program that wants a number's low bits masks it, as in
`0x"${n & 0xffff:u16le}"`. A float field takes any number; `f32` rounds to the
nearest value it has, and a number too large for it is an error. A bytes
literal takes no spaces.

### Bytes patterns

The same form is a pattern, where each field is `${pattern:type}` and reads the
value its type would have written.

```slug
val read = fn(data:bytes):str {
    match data {
        0x"cafe${v:u8}${n:u16le}${body:bytes}" if n == len(body) => "v$v $body"
        _ => "unknown"
    }
}
read(0x"cafe02010041") == "v2 0x\"41\""
```

A number field's pattern is a name, `_`, `^name`, a number, or `name @` one of
these. A pattern has no negative numbers, so match one with `^name` or a guard,
and an `f32` field reads the rounded value, which a literal such as `0.1` does
not equal. A `bytes` field must be last, takes what is left, and may also be a list
or bytes pattern. Without one, the pattern matches only bytes of exactly its
length. The hexadecimal pairs must be equal. A float field whose bits are
infinite or not a number does not match, unless its pattern is `_`.

A value that is not bytes, is the wrong length, or differs is an ordinary
failed match. A bytes pattern never covers `bytes` for exhaustiveness, so a
match ends with `_` or a binding. It may also declare, as in
`val 0x"${width:u16le}${rest:bytes}" = data`.

Binding a `bytes` field copies what is left, so a loop that recurses on the
rest takes time in proportion to the square of the data's length. Read records
from a slice instead:

```slug
val sum = fn(data:bytes, at:num, total:num):num {
    match data[at:at + 3] {
        0x"${kind:u8}${value:u16le}" => recur(data, at + 3, total + kind * value)
        _ => total
    }
}
sum(0x"020100030200", 0, 0) == 8
```

Numbers may contain underscore separators. An integer literal without a
fraction or exponent must be at most 9223372036854775807; a larger one is an
`invalid_number` error, and written with a fraction (`.0`) it is a float.
A bare identifier or quoted string
used as a map key is a string key, so `{name: "Slug"}` and
`{"name": "Slug"}` are indexed with `["name"]`. A bracketed map key evaluates
an expression instead:

```slug
val key = "name"
val byName = {name: "Slug"}
val byQuotedName = {"name": "Slug"}
val byValue = {[key]: "Slug"}
```

Every Slug `num` is finite. A numeric literal, arithmetic operation, native
result, or other host-to-Slug conversion that would produce `NaN`, `+∞`, or
`-∞` fails with a checked error instead of producing a value. Ordinary finite
binary floating-point rounding remains observable.

## Bindings, scope, and assignment

`val` creates an immutable binding. `var` creates a binding that may later be
assigned. Both forms accept a match pattern on their left side. An identifier
binding may have a type annotation.

```ebnf
val_expr = "val" , match_pattern , [ ":" , type_annotation ] , "=" , expression ;
var_expr = "var" , match_pattern , [ ":" , type_annotation ] , "=" , expression ;
assignment = identifier , "=" , assignment | logical_or ;
```

Bindings are lexical. A name resolves to its nearest enclosing binding.
Inside a function, a block's `val name = fn ...` and `var name = fn ...`
declarations are visible throughout that block, so its functions may call one
another in any order, as at module level. Using such a function directly
before its declaration has run, or using another binding before the block
declares it, is a static error at the use. A module's function may read a
module-level `val` or `var` declared after it, which holds its value by the
time the function runs, and reads it as its type: a module's function bodies
are checked after its other declarations. A function called before its
declaration gives the result its body does. A name that is not declared, and
is not one the runtime provides to every module, is a static error that
suggests the names in scope it most likely misspells. The runtime provides
the names its `slug.builtin` contract declares, and the VM's `cfg`, `int`,
`stacktrace`, `describe`, and `Error`. When the compiler cannot know every
name the runtime will provide, because its host gives it no contract, a `{*}` declaration
selects from a map whose entries are known only when it runs, or the source is
an interactive session's, whose host may add names, an undeclared name is
instead looked up when it runs and is an error then. An
assignment changes an existing `var` binding and is invalid for a `val` binding
or an unknown name. It evaluates to the value assigned, so an assignment may be
the final expression of a function body or appear inside another expression.
An assignment whose value reads the `var` before calling a function that may
assign it, directly or through the functions it calls, is a static error,
because the assignment would discard the call's change: in
`output = output :+ render(evaluate(x))`, an `output` appended to while
`evaluate` runs is overwritten. Bind the call's result first and read the
`var` after it. Only calls of functions declared with `val name = fn ...` are
followed, and only through functions nested in the one that declares the
`var`, which share the same `var`.

`task var` declares a module variable that every task owns a copy of. It is
valid only at module top level, and may be exported, documented, and tagged
like any `var`. A task, started by `spawn` or `fork`, begins with its
spawner's value of each `task var` at the moment it starts, and its
assignments change only its own copy; the program's main task begins with the
declared value. `task val` is an error: a `val` never changes, so every task
already shares it.

```slug
task var acting:str|nil = nil
```

No task can change another task's copy. A `task var` that caches what a
shared `var` holds must therefore notice when another task replaces it: keep
a shared `var` counting the replacements, record in another `task var` the
count the cache was filled at, and start the cache over when they differ.

```slug
var world = 0             // counts new worlds; every task sees it
task var seen = {}        // this task's cache of the current world
task var seenWorld = 0    // the world `seen` belongs to

val cached = fn():map {
    if (seenWorld != world) {
        seen = {}
        seenWorld = world
    }
    seen
}
```

A binding's type is set by its first value. A `var` has a declared type that
every later assignment must conform to: its annotation, or else the type of
its initializer, except for a `nil` initializer, since `nil` there means no
value yet. A `var` that starts as `nil` is declared `nil` with the type of its
first assignment written in its scope, including one in a nested function,
and is `any|nil` when it has none. So
`var count = 0` accepts only numbers, and after `var best = nil` and
`best = 5`, `best = "s"` is an error that names the declaration to write,
`var best:num|str|nil = nil`. An accumulator such as `count = count + 1`
takes the type its other assignments give it. A `val` is never assigned again,
so `val none = nil` stays exactly `nil`. Within a function, an assignment or a
nil test refines the type that following code reads, but never the declared
type; a nested function reads a captured `var` by its declared type, since it
may run after any later assignment.

What was established about a `var` holds only while nothing can assign it. A
call of a function declared with `val name = fn ...` that assigns the `var`,
directly or through the functions it calls, ends it. When a function that can
assign the `var` is passed around, stored, exported, or spawned, any call, any
`select`, and leaving a `nursery` end it, since any of them may run that
function. A `defer` that assigns it ends it where its block exits. A value read
into a `val` is not affected:

```slug
var current:num|nil = 1
val clear = fn() { current = nil }

if (current != nil) {
    val now = current
    clear()
    now + 1             // valid: `now` is a num
    // current + 1      // semantic error: `current` may be `nil`
}
```

A `var` declared from a record without an annotation keeps its fields, as do
the records that are their values: a later value has at least those fields,
each of its type. A value that adds a key, or one that lacks a field, is an
error, and a field that starts as `nil` stays `nil` unless the annotation says
what else it holds. A `var` used as a map, whose keys come and go, is annotated:

```slug
var at = {x: 0, y: 0}
at = at + {x: 1}          // valid: the same fields
at = {x: 2, y: 3}         // valid
// at = {x: 2}            // semantic error: field `y` is missing

var seen:map<str, num> = {a: 1}
seen = seen + {b: 2}      // valid: a map
val a:num|nil = seen.a    // a map's key may be absent
```

At module top level, `{*}` may be used as a declaration pattern. It requires a
map with string keys and creates one top-level binding per entry. This is the
module-import selection form: `val {*} = import("slug.std")`. When its right
side is an import result, it also introduces that module's exported names into
the local compile-time type namespace; this never creates a runtime value for a
type-only export.

```slug
var count = 0
count = count + 1

val next = (count = count + 1)

val label = "requests"
```

## Expressions and operators

Slug is expression-oriented. Declarations, conditionals, blocks, matches, and
function literals can appear where an expression is expected.

Operator precedence, from lowest to highest, is:

| Operators | Associativity |
|---|---|
| `=` | right |
| `\|\|` | left |
| `&&` | left |
| `==` `!=` | left |
| `<` `<=` `>` `>=` | left |
| `??` | right |
| `\|` `^` `&` | left |
| `<<` `>>` | left |
| `+` `-` | left |
| `*` `/` `%` | left |
| `:+` | left |
| `+:` | right |
| postfix `as Type` | left |
| prefix `!` `-` `~` | right |
| pipeline `/>` | left |
| calls, indexing, dot access, and struct initialization | left |

`a ?? b` is `a` unless `a` is `nil`, in which case it evaluates and is `b`;
`b` is not evaluated otherwise. Only `nil` selects `b`: `false ?? true`,
`0 ?? 1`, and `"" ?? "x"` keep their left operand. Its type is `a`'s type
without `nil`, joined with `b`'s, so `readLine(file) ?? ""` is a `str` and
`counts[word] ?? 0` defaults a missing map entry. `??` binds more tightly than
comparison and less than the bitwise and arithmetic operators, and groups to
the right, so `a ?? b ?? c` tries each in turn and `count ?? 0 > 3` compares
`count ?? 0`. A line beginning with `??` continues the expression before it.

`return` or `throw` may follow `??` directly: `a ?? throw e` is
`a ?? { throw e }`, and takes the rest of the expression as its value.

Arithmetic on two integers gives an integer, and one whose result does not fit
is a runtime error. `/` gives an integer only when the division is exact and a
float otherwise, so `7 / 2` is `3.5`. `%` gives the remainder with the sign of
the dividend: `-7 % 2` is `-1`. For the quotient rounded toward zero, use
`div` from `slug.math`: `math.div(-7, 2)` is `-3`, exact for integers of any
size. `int(a / b)` is not exact for large integers, because the float quotient
holds only 53 bits.

Bitwise operators (`&`, `|`, and `^`) accept two integers or byte operands.
When either operand is bytes, an integer from `0` through `255` becomes a
one-byte value and the result is bytes. A shorter non-empty bytes operand
repeats to match the longer operand; an operation with empty bytes returns
empty bytes. `~` accepts either integers or bytes and complements every byte
of a bytes operand. Shifts (`<<`, `>>`) accept integers only. A shift count
must be an integer from `0` through `63`; invalid operand or shift-count
combinations are checked runtime type errors. Right shifts are arithmetic: they
preserve the sign of a negative integer.

Ordering comparisons (`<`, `<=`, `>`, `>=`) accept two numbers or two strings.
Strings compare lexicographically by their UTF-8 bytes, which is also their
Unicode scalar value order: `"Z" < "a"`, `"ab" < "abc"`, and `"é" > "z"`.
Comparing a number with a string, or ordering any other value, is a checked
runtime type error, and a statically known incompatible pair is a semantic
error. `==` and `!=` compare strings by content.

```slug
0x"ff00" & 0x"0ff0" == 0x"0f00"
0x"ff" ^ 0x"0000" == 0x"ffff"
255 & 0x"0ff0" == 0x"0ff0"
```

`+` concatenates two lists or two byte values into a new value of the same
collection type, and merges two maps into a new unordered map. In a map merge,
right-hand values overwrite matching left-hand keys. A payload struct of an enum case merged with a map,
`struct + {k: v}`, is a copy of it with the map's string keys' fields replaced,
keeping its case; a key it lacks is a runtime error. For a record type, a
literal may set only the fields the type lists. `map - key` returns a new
map without that key, leaving the map unchanged when the key is absent. It also concatenates
a string with any value, converting the right operand to its display form. The
directional collection operators also
produce new values: `collection :+ value` appends one value, while
`value +: collection` prepends one value. `+:` is right-associative, so
`1 +: 2 +: bytes` prepends `1` and then `2` to `bytes`. They accept lists or
bytes; a bytes element must be an integer from `0` through `255` or a one-byte
`bytes` value. Other collection operands produce a checked runtime type error.

```slug
"list of two + " + 1 == "list of two + 1"
"items: " + [1, 2] == "items: [1, 2]"
"data: " + {status: "ok"} == "data: {\"status\": \"ok\"}"
1 +: 0x"0203" + 0x"04" :+ 5 == 0x"0102030405"
0x"01" +: 0x"0203" + 0x"04" :+ 0x"05" == 0x"0102030405"
1 +: 2 +: 3 +: 0x"" == 0x"010203"
{name: "Slug"} + {name: "VM", version: 1} == {name: "VM", version: 1}
({name: "Slug", version: 1} - "name") == {version: 1}
```

`string * count` repeats a string `count` times. The count must be a
non-negative integer. Negative, non-integer, or counts whose result cannot be
represented or reserved produce checked runtime type errors.

`if` is an expression. Its condition is parenthesized, and both branches are
blocks or nested `if` expressions:

```slug
val max = fn(a, b) {
  if (a > b) { a } else { b }
}
```

The pipeline operator passes its left value as the first argument to the
expression on its right. Therefore `x /> f(y)` is equivalent to `f(x, y)`.
When the right expression is a `match` without an explicit subject, the left
value becomes that match's subject instead of a function argument.

```slug
val double = fn(n) { n * 2 }
val result = 10 /> double
```

### Pipeline match expressions

Use `value /> match { ... }` to classify or destructure a pipeline value. The
`match` on the right MUST omit its normal subject expression: the pipeline
supplies it. This is equivalent to `match value { ... }` and the selected case
result may continue through the pipeline.

```slug
val describe = fn(value) {
  value /> match {
    [] => "empty"
    [head, ...] if head > 0 => "positive head"
    _ => "other"
  }
}

val first = [1, 2, 3]
  /> match { [head, ...] => head }
  /> double
```

`value /> match other { ... }` is invalid because it supplies two subjects.
This form differs from `fn(...) match { ... }`: a pipeline match receives the
value to its left, while a function match body constructs its subject from the
function's already-bound parameters.

## Functions and calls

Functions are first-class values. A function has a parameter list and either a
block body or a pattern-matching body. Functions and foreign declarations may
declare generic type parameters, and declarations, parameters, returns, and
record fields may have type annotations.

```ebnf
function_literal = "fn" , [ type_parameters ] , "(" , [ parameters ] , ")" ,
                   [ ":" , type_annotation ] , ( block | match_body ) ;
type_parameters  = "<" , identifier , { "," , identifier } , ">" ;
parameter        = { tag } , [ "..." ] , ( identifier | "_" ) ,
                   [ ":" , type_annotation ] , [ "=" , expression ] ;
match_body       = "match" , "{" , [ match_case , { case_sep , match_case } ] , "}" ;
case_sep         = ";" | NEWLINE ;
```

Match cases are separated by a newline or `;`, as statements are; a `,`
separates the alternative patterns of one case. A function's `match` body
matches its arguments and takes no subject.

Parameters may have default expressions. A variadic parameter uses `...` and
must be final. Calls accept positional, named, and spread arguments:

`_` is a discard parameter. It accepts its positional argument but does not
introduce a name into the function body. Multiple discard parameters are
allowed. Because it has no binding name, a discard parameter cannot be supplied
by a named argument.

```ebnf
call_arg  = spread_expr | named_arg | expression ;
spread_expr = "..." , expression ;
named_arg = identifier , "=" , expression ;
```

Named arguments use `=`, not `:`.

```slug
val greet = fn(name, title = "Mx") { "Hello $title $name" }

greet("Slug")
greet(name = "Slug", title = "Dr")
```

Positional arguments bind from left to right. After a named argument, every
remaining argument must be named. A parameter may be assigned only once;
unknown names, duplicate assignments, too many positional arguments, and a
missing parameter without a default are errors. Excess positional values bind
to the final variadic parameter. A named value for a variadic parameter must be
a list. Default expressions evaluate in the function's defining module
environment, rather than the caller's environment.

### Function match bodies

A function may use `match` directly after its parameter list and optional
return type instead of writing a block. This is a function match body, not an
ordinary `match expression`: it has no explicit subject expression. The runtime
constructs its subject from the arguments after ordinary positional, named,
default, and variadic binding has completed.

- With exactly one declared parameter, the subject is that parameter's value.
- With zero parameters or two or more parameters, the subject is a list of the
  declared parameter values in declaration order.
- A variadic parameter is already a list. Thus `fn(first, ...rest) match`
  matches `[first, rest]`, while `fn(...rest) match` matches `rest` directly.

Cases use the ordinary pattern, guard, result, and first-match rules. Generic
parameters and parameter or return annotations have the same meaning as for a
block-bodied function. The checker types the subject as the parameters are
typed in the body: a list subject is a tuple of their types, so in
`[[head, ...], mean]` above, `head` is a `num`. `recur(...)` remains valid in a tail-position case
result.

```slug
val differenceFromMean = fn(xs:list<num>, mean:num):num match {
  [[], _] => 0
  [[head, ...], mean] => head - mean
}

differenceFromMean([5, 8], 3) // 2
```

## Collections, access, and records

Lists, bytes, and strings support integer indexing and list-style slices.
Indices may be negative. String positions are Unicode scalar values, not UTF-8
bytes, and string indexing returns a one-character string. Slice syntax is
`[start:end]`, with an optional `:step`. The start, end, and step expressions
are each optional: an omitted start is `0`, an omitted end is the collection
length, and an omitted step is `1`. Negative slice bounds count from the end.
Bounds outside the collection are clamped to its limits, and a step must be a
positive integer. Slicing produces a new value of the same collection type;
maps cannot be sliced.

```slug
val xs = [10, 20, 30, 40]
xs[1]
xs[-1]
xs[1:3]
xs[:1]
"Slug"[3]
"héllo"[1:4]
```

Dot access is shorthand for string-key map access where supported:

```slug
val user = {name: "Slug"}
user.name
user["name"]
```

A fixed set of fields is a closed record type, `{| name: str, active: bool |}`,
and a value of it is a map literal given the type. Its keys are checked against
the type where the literal is annotated, and `value + { field: v }` creates a
new map with replaced fields. See [Record Types](record-types.md) for the rules.
A field a literal omits must take `nil`; a default is written by a function
that builds the literal.

```slug
type User = {| name: str, active: bool |}

val first:User = { name: "Slug", active: true }
val second:User = first + { active: false }
```

There is no `struct` declaration. An enum case may carry a payload, `Result.Ok { value: 1 }`;
its value is a struct of that case, with the fields in declaration order and
defaults, and it compares equal to another of the same case with equal fields.
The [Structs](structs.md) supplement describes enum payloads.

## Pattern matching

`match` selects the first matching case. A case may have a guard introduced by
`if`. A match covers every value of its subject, or is the compile error
`non_exhaustive_match`; `_ => nil` gives `nil` for the values no other case
matches. List, tuple, record, and literal patterns count toward coverage, as
`[]` and `[h, ...t]` cover a list, and a guarded case covers nothing.
[Match and Destructuring](match-and-destructuring.md#coverage) gives the rules.
Pattern alternatives in one case are separated by `,`, as in
`"+", "-" => ...`, and are allowed only when they do not create bindings. If the subject is a map literal, it must be parenthesized to avoid
being read as the case block: `match ({name: "Slug"}) { {name} => name }`.
A guard whose ordering comparison receives incompatible operand types evaluates
to `false`, allowing matching to continue with the next case; ordering
comparisons outside guards retain their checked runtime-error behavior.

```slug
val classify = fn(value) {
  match value {
    0 => "zero"
    n if n > 0 => "positive"
    _ => "negative"
  }
}
```

Patterns include literals, `_` as a wildcard, identifier bindings, pinned
identifiers (`^name`), binding patterns (`name @ pattern`), list patterns
(which also match bytes as numeric byte sequences), and
map patterns. List and map patterns may have a final spread pattern such as
`...rest`. `{}` matches only an empty map. Exact non-empty map patterns use
`{|` and `|}` and do not permit a spread entry. A bare identifier or quoted
static string denotes a string map key; only a bare identifier may omit its
value pattern. A bracketed map-pattern key evaluates its expression once before
its pattern is tested, in the enclosing lexical scope before the pattern's
bindings exist. The resulting value must be a valid map key.

A whole case pattern may have a postfix type constraint, written
`pattern: Type`. It is part of matching rather than a declaration annotation:
the subject must satisfy both the constraint and the pattern before its guard
is evaluated. Type-constraint failure selects the next case and does not
produce a runtime type error. Inside a list or map pattern, a binding or
wildcard may have a constraint of its own, as `[true, c: str]` or `{n: n:
num}`: it matches only a value of that type, and binds it as that type. A map
entry is still `key: pattern`, so its binding's constraint follows it, and
`{n: str}` binds `str`. In a destructuring declaration, a value the
constraint rejects fails as any pattern that does not match.

```slug
match value {
  {} => "empty map"
  user @ {age: 43, name} => name
  {"status": 200} => "ready"
  {|k1, k2|}: map<str, str> => "two strings"
  b: bool => "$b is bool"
}
```

Direct value-category annotations, named resource and enum annotations,
enum payload cases such as `Result.Ok`, unions composed from runtime-checkable annotations, and
recursively checked `list<T>` and `map<K, V>` annotations are runtime-checkable.
`any` matches non-nil values;
`any|nil` matches every value. A payload case constraint requires that exact
case. Function signatures,
task, sink, or source payload types, tuple types, and generic parameters are not
runtime-checkable and are source errors in a case constraint. The focused
The [Match and Destructuring](match-and-destructuring.md) supplement defines
the complete rule.

A name a list or map pattern binds has the type the subject gives that place.
Against a union it is the union of what each member the pattern can match gives
there, so `[_, v]` on `["n", num]|["s", str]` binds `v` as `num|str`; match the
tag, as `["n", v]`, to get one member's type. A field a record type does not
list, and an item of a value of a type parameter, may hold any value, so the
name is `any|nil` and is narrowed before use. A destructuring declaration binds
the same types.

```slug check
val read = fn(entry:["n", num]|["s", str]):str {
    match entry {
        ["n", n] => "number ${n + 1}"
        ["s", s] => s
    }
}
```

During compilation, a match whose subject is a closed union of direct runtime
categories or exact enum payload cases receives conservative coverage
diagnostics. An unguarded irrefutable pattern (`_`, a binding, or an `@`
pattern around one) covers its whole type constraint; without a constraint it
covers every remaining member. The checker reports disjoint constrained cases,
unreachable unguarded cases, and uncovered remaining members. Guards are
always potentially false, and structural list, map, literal, and pinned
patterns do not establish coverage. A subject of type `any` is covered only by
a case that matches every value, as `_`, since no set of type constraints is
known to cover every value.

```slug
val headOrZero = fn(xs) {
  match xs {
    [head, ...] => head
    [] => 0
  }
}
```

## Control transfer and deferred work

`return expression` completes the current function. `throw expression` starts
language-level error propagation. `recur(...)` is a function-level tail-call
operation and is valid only in tail position.

For static inference, `throw` and valid tail-position `recur` have an internal
non-returning result. This is not source-level `never` syntax: it simply means
those expressions contribute no value type when composing the result of an
`if`, `match`, or `select` expression.

An uncaught `throw` terminates the current program with a runtime error that
retains the thrown Slug value, the `throw` source location, and available Slug
call frames.

## Recursion and repetition

Recursion is Slug's only source-language looping construct. Slug has no
`while`, `for`, or `loop` form, and it has no `break` or `continue` statement.
Programs express repetition by calling a function recursively. A function
declared with `val name = fn ...` or `var name = fn ...` may call itself by
`name` in its body, at module level or inside another function; inside a
function the new binding is visible to the body, so it shadows any outer
binding of the same name there. In a tail
position, `recur(...)` is the stack-safe form: it restarts the current function
with new argument values instead of making another call.

```slug
val sumTo = fn(n, total = 0) {
  if (n == 0) { total } else { recur(n - 1, total + n) }
}

sumTo(10) // 55
```

`defer` registers work to run when its enclosing scope exits. `defer onsuccess`
runs only after successful completion. `defer onerror(name)` runs only during
error propagation and binds the error to `name`.

A thrown value may be any Slug value, so the name a handler binds is of type
`any|nil` and is narrowed before it is used, as by matching its shape:
`match err { {type: "io", msg: m} => ...; _ => throw err }`. The binding takes
no annotation. A thrown `Error` and an error the runtime raises both match a
`{type: ..., msg: ...}` pattern. Slug has no `try` or `catch` construct;
`defer onerror` is the recovery mechanism. An error handler that completes
without throwing, whether by `return value` or by reaching the end of its
block, handles the active error: its value becomes its enclosing function's
result and its caller continues. A handler that only observes the error, to
log it or release something, must end with `throw err` to let it continue.
A throw from a deferred action replaces the active error and retains it as
the cause. Runtime faults, including invalid calls and unknown names, use the same
error-unwinding path. Errors include available source location and Slug call
frames, while deferred helper frames are omitted.

The current core subset implements `defer`, `defer onsuccess`, and `defer
onerror`: actions run in last-in, first-out order when their scope exits.

`defer onsuccess` runs only on normal scope completion. It is skipped while a
throw or checked runtime fault is unwinding. Once a handler recovers, the
scope is completing normally: the actions registered before that handler run
as on success, so `defer onsuccess` and plain `defer` actions run and earlier
`defer onerror` handlers do not. A handler that throws passes its error to the
handlers registered before it.

An error that a deferred block, or what it calls, raises and handles does not
disturb the return or error that the block interrupted.

A cancelled task runs what it deferred (see Concurrency), and so does a
program that can no longer progress, with its blocked-task error.

`defer onerror(err)` receives the original thrown value for `throw value`. For
a checked VM fault it receives a string-keyed map with `type`, `msg`, and
`data` fields. `type` is one of `invalid_bytecode`, `type`, `name`, `arity`,
`divide_by_zero`, `out_of_bounds` (an index past either end of a list, bytes,
or string), `invalid_call`, `capability_unavailable` (an operation this
runtime build leaves out, such as `spawn` without Slug-managed concurrency),
`native`, `native_contract`, `module`, `module_not_found`, `not_implemented`,
`match`, `permission`, or `annotation_mismatch` (a value that failed an
[annotation check](annotation-checks.md)); `msg` is its
diagnostic message; and `data` is `nil` until a fault defines structured extra
data.

```slug
// Recovers: a zero divisor gives nil, and the caller continues.
val divide = fn(a, b) {
  defer { println("finished") }
  defer onerror(err) { println("failed:", err); nil }
  if (b == 0) { throw "division by zero" }
  a / b
}

// Observes, then lets the error continue to the caller.
val load = fn(path) {
  defer onerror(err) { println("cannot load", path); throw err }
  readConfig(path)
}
```

## Modules, imports, and exports

`import(name, ...)` loads one or more named modules and returns a string-keyed
map of their exported bindings. Modules are loaded in argument order.
Module names use dot-separated paths such as `slug.std` and `slug.channel`.
Module availability and storage resolution are host services. A host may supply
source from a filesystem, embedded data, or another host-controlled provider;
it may also decline external module resolution entirely. In that case, every
explicit unavailable import is a checked module error.

The desktop command-line host resolves a module relative to the importing
source, then the project module root, before searching its configured library
root. It uses `$SLUG_HOME/lib` as that root when `SLUG_HOME` is set. Its
clutch providers, installed in `$SLUG_HOME/clutch` and a project's own
`clutch/`, are searched last ([Clutches](../reference/clutches.md)).
A missing or malformed module is a language error.

An import whose module names are all string literals is typed from the
modules it names. One whose names are computed, as `import(prefix + "std")`,
loads modules the checker cannot know, so it names the exports it uses as a
type argument, a record type, which is the import's type:

```slug
type Plugin = {transform: fn(list<num>):list<num>, name: str}
val plugin = import<Plugin>(pluginName)
val {map} = import<{map: fn(list<num>, fn(num):num):list<num>}>(prefix + "std")
```

When it runs, before any of its modules' code does, each field of the type
must be an export of the modules, merged as `import` merges them, whose
static type conforms to the field's, as `val x:T = export` would; a declared
function conforms through its signatures (see "Type annotations, unions, and
generic parameters"), so the generic `map` above does. A module that does
not conform is an `annotation_mismatch` at the import, naming the export and
the module. The value holds the
fields' exports only, and they are proven: a call of one checks nothing the
checker proved. The type argument names no type parameter. A computed import
without one is the compile error `untyped_import`. With its names written
out, `import<I>(...)` is checked when it compiles, and its value is the same.
A host that runs compiled `.cslug` artifacts has no modules' types, and
rejects a computed interface import with a checked module error
([computed imports are checked against an interface](../decisions/2026-12-06-interface-checked-computed-imports.md)).

Modules may import one another in a cycle, as `slug.db.sqlite` and
`slug.db.sqlite.statement` do. A module checked while another in its cycle
is being checked sees that one's interface: its types, schemas, and foreign
functions, and its other exports as their annotations give them, a function
by its signature. An export without an annotation has no type there, which is
the compile error `untyped_value`, so the exports a cycle shares are
annotated.

```slug
val math = import("mod.simple")
val answer = math["forty"]
val next = math.inc(answer)

var {*} = import(
  "slug.std",
  "slug.test",
  "imports.defaults"
)
```

Only a top-level declaration prefixed with the `export` keyword is exported.
The keyword may modify a `val`, `var`, `foreign`, `resource`, `enum`, or `type`
declaration and is invalid in a nested scope. Exported value bindings may be
selected from the module map or destructured with an ordinary binding pattern;
exported type names use the compile-time type namespace defined in
[Nominal types](nominal-types.md):

```slug
export val increment = fn(n) { n + 1 }
export foreign trim = fn(value:str)
```

```slug
val { map, filter } = import("slug.std")
var {*} = import("slug.channel")
```

A field of a module binding from a static `import`, as `math.inc`, names one
of the module's exported values; a name the module does not export is a
static error at the read, not `nil` when it runs.

Imports are live bindings, rather than snapshots. Reading an imported
non-function export observes its current binding in the defining module.
The read takes the value the binding has then: what a later part of the same
expression changes does not reach a value already read.
Modules are cached before top-level execution, so cyclic imports are allowed.
Statically knowable top-level bindings are declared before execution; using one
before it has initialized is a runtime error. If initialization fails, the
module's provisional exports become uninitialized again. A later import may
retry initialization. Existing live bindings to those exports observe the
retry, and modules that already initialized keep their state.

When an import cannot load its module or the imported source fails to compile,
executing the import reports that failure. The unavailable type information
from that import does not suppress type errors elsewhere in the importing
source.

A module declares each name at its top level once: a second declaration of a
name is a `duplicate_name` error, whether the first was a `val`, a `var`, or an
`import`. Its functions read a name whenever they are called, while each body
is checked once, against one declaration. Only functions and `foreign`
declarations, which overload one another, share a name, and `export val find =
find`, which exports a binding as it is. A `{*}` declaration binds its names as
an `import` does, except that a name the module declared before it keeps that
declaration, with a warning, and of two `{*}` declarations the first keeps a
name both bind. Inside a function, a declaration may shadow an
imported name, with a warning, or declare a name again. Each submission to an
interactive session is a unit of its own, so a later one may declare a name
again; a function from an earlier one is not checked again.

When multiple imported modules provide the same
non-function name, the first loaded binding is retained with a warning. Callable
imports with the same name and signature likewise retain the first loaded
callable and issue a warning; callables with distinct signatures combine into
the imported overload set.

### Assets

`asset(name)` evaluates to the contents, as `bytes`, of a file the module's
clutch ships in its `assets` folder. It is a compile-time form recognised by
name, like `import`: its one argument must be a string literal, and the
compiler reads the file through the host and embeds its bytes as a constant
of the compiled module, so a running program, a `.cslug` artifact, or a
firmware image never reads it again. A local binding named `asset` does not
change what a call to `asset` means.

```slug
val script = asset("htmx.js")          // assets/htmx.js
val logo = asset("images/logo.png")    // assets/images/logo.png
```

An asset is `bytes`, so text, such as a template, is converted where it is
used: `asset("page.mustache") /> slug.string.fromBytes()` is a `str`, and
throws if the file is not UTF-8. See [Pipelines](pipelines.md).

`name` is a path in the `assets` folder written with `/`: non-empty segments,
none `.` or `..`, without `\` or NUL. Each segment must match the file's
name exactly, case included, even where the file system ignores case. A
module whose source file is inside an indexed clutch, including that clutch's
test files and programs, has its own clutch's assets. Otherwise, a module whose
source file is inside a [project](configuration.md#project-root) has the
assets in the project's `assets` folder. Other modules have none, and a host
that provides no assets has none. A call that is not one string literal, is
piped, or names no such file is a compile error with the code
`invalid_asset`. See [Clutches](../reference/clutches.md#assets).

## Implicit builtin module

The builtins are predeclared in every module. The runtime defines all of
them: the VM defines `Error`, `cfg`, `int`, `stacktrace`, and `describe`, and
the host registers the functions it provides, such as `print`. `slug.builtin`
names their contract, the declarations the compiler reads for their names
and types, which the host supplies. It is not a module: no file found on the
module path is read as `slug.builtin`, and `import("slug.builtin")` is an
`invalid_import` error. Local declarations take precedence over builtins: a module
that declares a function named like a builtin, such as `close`, replaces the
builtin there rather than adding an overload to it, so `slug.io.fs`'s `close`
accepts only files. A host that
does not provide `slug.builtin` injects nothing; it does not create unbound
placeholder names.

The desktop contract, `lib/slug/builtin.slug`, is built into the `slug`
executable. It declares `Error`, `print(...values)`, `println(...values)`,
`len(value)`, `keys(map)`, `chan(capacity)`, and `close(end)`, and
documents `cfg(key, default)` and `int(value)`. It is never run. The builtins
are intentionally limited to primitives and universally shared values. General utilities and channel operations belong
to ordinary explicit modules such as `slug.channel` and `slug.std`.

The standard library consists of modules loaded through this same mechanism.
Its public API is defined by the library reference, not by this specification.

### Output

`print(...values)` and `println(...values)` each accept zero or more positional
arguments, evaluate them in ordinary left-to-right call order, and return
`nil`. Each argument is rendered using the value's display representation; a
`str` is written as its contents without quotes. The rendered arguments are
separated by one ASCII space. `print` writes no trailing newline, while
`println` appends exactly one `\n` after the final rendered argument. Thus
`print()` writes nothing and `println()` writes one newline. Both functions
write to standard output. Before either function returns, the host flushes
standard output, so a prompt written with `print` is visible before a subsequent
input operation waits.

### Length

`len(value)` accepts exactly one value and returns a non-negative integer:

- for `str`, the number of Unicode scalar values;
- for `bytes`, the number of bytes;
- for `list`, the number of elements; and
- for `map`, the number of entries.

Calling `len` with any other value, including `nil`, or with an argument count
other than one is a checked runtime error.

### Map keys

`keys(map)` accepts exactly one `map` and returns a new list of its keys, in
the map's unspecified enumeration order. Each key keeps its value type.
Calling `keys` with any other value, or with an argument count other than one,
is a checked runtime error.

### Integer conversion

`int(value)` accepts exactly one `num`. It returns an integer unchanged, or
truncates a finite floating-point value toward zero. The conversion fails with
a checked runtime error when the truncated value lies outside the supported
integer range.

```slug
int(42)    // 42
int(42.9)  // 42
int(-42.9) // -42
```

### Program entrypoint

After a program module's top-level statements succeed, the runtime invokes one
local, top-level function named `main` when it has one of these exact
signatures:

```slug
val main = fn() { ... }
val main = fn(args:list) { ... }
val main = fn(args:list<str>) { ... }
val main = fn(args:map) { ... }
```

The zero-argument form receives no values. The `list` form, which may be
written `list<str>`, receives the raw arguments following the entry program,
in order, each a string. The `map` form receives the
parsed argument map with `"options"` and `"positional"` entries. Its option-map
keys use the resulting configuration keys, including entry-module prefixes for
undotted options.

The parameter name is not significant, but the one parameter must be required,
non-variadic, and annotated exactly `list`, `list<str>`, or `map`. An unannotated parameter,
a parameter with another annotation, or a defaulted or variadic parameter does
not define an entrypoint. Imported `main` bindings do not participate.

A program may define at most one eligible local `main`; multiple eligible
declarations are a semantic error. A program with no eligible `main` whose top
level declares a function named `main` is also a semantic error, since that
`main` would silently not run: the error says what keeps it from being an
entrypoint, such as an unannotated parameter. Beside an eligible `main`, other
local functions named `main` remain ordinary callable declarations, as do
functions named `main` nested in other functions. If no local `main` exists,
evaluation ends after the top-level statements. A top-level failure prevents entrypoint
invocation.

When `main` returns a number, the runtime exits with it as the process's
status. It must be an integer from 0 to 255; any other number is reported as an
error and the status is 1. Any other result, including `nil`, is success, as is
the last value of a program without `main`.

```slug
val main = fn() {
  println("serve")
}
```

```slug
val main = fn(args:list) {
  println(args)
}
```

```slug
val main = fn(args:map) {
  println(args.positional)
}
```

## Configuration

`cfg(key, default)` is a builtin that reads the immutable, process-wide
configuration supplied by the runtime. Its key must be a string and its fallback
is required. If no configured value exists, it returns the fallback. Its result
is of the fallback's type, widened as a `var`'s first value is, so a list
literal's length and a map literal's keys are not part of it: `cfg("port",
8080)` is a `num`, and `cfg("words", ["a"])` a `list<str>`. A configured value
of another type throws an `annotation_mismatch` error where `cfg` is called,
naming the configured value. A key with
a dot is absolute. A key without a dot is relative to the calling module, so
`cfg("port", 8080)` in `slug.web.server` reads `slug.web.server.port`.

The configuration value is determined before program evaluation. Its source,
layering, key names, and value conversions are runtime requirements rather than
language syntax. See [Configuration](configuration.md) for the portable
configuration contract.

## Not implemented placeholder

`???` evaluates by raising a checked runtime error with the message `not implemented`.
It is a temporary source placeholder and does not produce a value.

## Tags, documentation, and foreign declarations

A tag has the form `@name` or `@name(arguments)` and prefixes a `val`, `var`,
`foreign`, `resource`, `enum`, or exported declaration. Tags may also prefix
function parameters.
Tag arguments are expressions evaluated in the declaration's module
environment. Tags attach metadata and do not, by themselves, change evaluation
semantics. `export` is a declaration modifier, not metadata. `@export` is its
retired export marker, but remains an ordinary valid tag name with no export
semantics. Write `export val` or `export foreign` to make a declaration
exported.

The current Rust subset accepts tags on `val`, `var`, `foreign`, `resource`,
and `enum` declarations and on function parameters. It evaluates their
arguments in the current lexical environment when the corresponding declaration
or function literal is evaluated; declaration tags run before the declared
value. Tagged foreign declarations retain their metadata. `describe` reports a
module's top-level declaration tags, as described below.

The subset also parses strict documentation blocks on top-level `val`, `var`,
`foreign`, `resource`, `enum`, and `type` declarations, as well as a first
module doc block followed by a blank line. It retains top-level declaration
documentation and evaluated tag metadata in the module model, which `describe`
reports. A type alias has no runtime declaration, so its documentation is for
readers of the source only, and a tag on one is a parse error.

`describe(module, unexported = false)` initializes the module named `module`,
resolved as `import` resolves it, and returns its top-level declarations in
source order, one map per declared binding:

| Key | Value |
|---|---|
| `name` | the binding's name |
| `exported` | whether the declaration is exported |
| `mutable` | whether it is a `var` |
| `task` | whether it is a `task var` |
| `documentation` | its doc block's text without the `*` markers, or `nil` |
| `tags` | its tags in order, each `{name, arguments}`, with the arguments as evaluated |
| `value` | the binding's value when the module finished initializing |

```slug
val examples = describe("calc")[0].tags   // [{name: "testWith", arguments: [[1, 2], 3]}]
```

By default only exported declarations are returned. `unexported = true` adds
the others, which bypasses the module's encapsulation, so it is allowed only
when the user running slug grants the `describe.unexported` permission with
`--allow-unexported` or by running `slug test`; otherwise it is a `permission`
runtime error. A host
without module metadata, such as one running a compiled `.cslug` artifact,
reports that it cannot describe modules.

```slug
@deprecated
export val increment = fn(n) { n + 1 }

export foreign trim = fn(value:str)
```

The `export` modifier makes a top-level binding visible to `import`. Callable
declarations with the same name form overloads when their signatures are
distinct. This applies independently in each lexical scope and at module scope;
later declarations append to the current scope's callable set rather than
replacing an earlier closure. This includes a local function and a `foreign` declaration.
A function value that a name was bound to, as by `val g = twice` or
`val {find} = shapes`, is not a callable declaration: a function declared under
that name in the same scope would replace the value rather than join it, and is
a `duplicate_name` error. A
duplicate callable signature is an error; a non-callable `val` remains
immutable.

Callable signature identity is canonical and structural. It includes generic
arity and use by declaration-order position, each parameter's call-visible
label, normalized annotation, default-presence, and variadic status. Generic
parameter names do not participate. Union annotations are flattened,
deduplicated, and canonically ordered; tuple elements and type arguments remain
ordered. An unannotated parameter canonicalizes to its body-derived type when
one is uniquely inferred (one that is not is a compile error); a discard
parameter has no call label. Default expressions and return annotations do
not participate in identity. Signature equality is distinct from assignability,
which is used only to determine overload applicability and specificity.

When applicable candidates have equivalent instantiated parameter types, the
candidate with lower generic arity is more specific. A non-generic concrete
overload therefore takes priority over a generic fallback that inference made
equivalent for this call. Candidates with equal generic arity remain tied;
declaration or import order does not resolve the ambiguity. As a final
tie-breaker, a non-variadic candidate takes priority over a variadic candidate
whose rest parameter would be empty; no ranking is based on the number of
omitted defaults.

A `foreign` declaration names a host-supplied callable in the current module.
Before that module initializes, the runtime resolves each declaration against
the host's module-qualified foreign-function registry. The host function is
then visible only through the declared local binding. The registered callable
must have the same arity range as the declaration, including omitted defaults
and variadic calls. An unavailable or incompatible binding is a checked
foreign-resolution runtime error; it is never silently substituted with an
unrelated host global.

Each resolved foreign binding privately retains the canonical identity of its
source declaration. This lets a statically selected overload dispatch to the
declared foreign member without exposing source type annotations to native code
or adding runtime type validation. Repeated compatible foreign declarations and
mixed foreign/local callable declarations therefore retain each distinct
declared member in their live overload set.

A doc block uses `/** ... */`. A block on one line, as `/** The limit. */`, is
its text. In a block over several lines every non-empty content line must begin
with `*`, otherwise parsing fails. At top level, a doc block attaches to the next
`val`, `var`, `foreign`, `resource`, or `enum` declaration, whether or not it
is exported, allowing intervening tags, the `export` modifier, and comments.
The first meaningful doc
block in a module is the module documentation when it is followed by a blank
line. Top-level declaration documentation and tags are observable through
`describe`.

## Static checking

Slug always performs semantic validation, including `recur` tail-position
validation, payload-schema checks, program-entrypoint signature validation,
and resolution of statically known overloads. Type annotations never coerce.
Where a value whose type the checker could not prove reaches an annotated or
inferred type, a runtime check verifies it there, as
[Annotation checks](annotation-checks.md) specifies; where the checker proved
the type, nothing is checked. Parameter annotations and body-derived
parameter types participate in mandatory resolution of statically known
overloads. Semantic analysis uses these facts for additional diagnostics during
every compilation. Those diagnostics prevent execution.

Because a call spread has runtime-determined arity, a call to a statically known
overload set with one or more `...spread` arguments is a semantic error. This
also applies when a pipeline supplies its leading positional argument. A call
to one statically known callable remains valid and uses ordinary runtime spread
binding.

The current Rust subset parses and retains declaration, parameter, return, and
struct-field annotations. Its semantic analysis rejects directly provable
annotation mismatches in declarations, parameter defaults, function returns,
struct defaults, and calls to statically known annotated functions. It infers
body-derived `num` parameter types from division, modulo, unary negation, and
ordering comparisons with a number literal, and `str` from ordering
comparisons with a string literal. Function expressions infer structural
`fn(P...):R` value types from their parameter annotations or solved body facts,
and declared or inferred results. That precision is retained through ordinary
bindings and collection inference. It infers generic arguments from
annotated call positions and supports explicit type applications. Successful
match type constraints narrow case-local bindings. A binding or wildcard case
without a constraint has the subject's type less what earlier unguarded cases
match whole: a `nil` literal, or a binding or wildcard pattern with or without
a constraint. So in `match line { nil => "" ; text => text }`, where `line` is
`str|nil`, `text` is `str`, and when the subject is a name, it narrows the same
way inside the case. Semantic analysis tracks an
expression's value type separately from whether its control flow can continue:
`return`, `throw`, and `recur(...)` terminate their current flow even when a
payload remains relevant to function result checking: a function's result
type is the union of its body's value, every `return` value in it, including
one in a match case or a `defer onerror` handler, and the value of each
`defer onerror` handler, which becomes the result when it recovers. A
declared result type is checked at each of them. A nil test narrows a name,
and also a string-keyed member of an immutable binding, such as a `val`,
parameter, or pattern binding: after `r.error != nil`, `r.error` and
`r["error"]` are not `nil` on that path, as they are past
`if (r.error == nil) { return ... }`. A `var`'s members are not narrowed,
since an assignment may replace the value. A member stays narrowed after
branches only when every branch that continues narrowed it. Nil tests combine:
where `a != nil && b != nil` holds, neither is `nil`; where
`a == nil || b == nil` fails, as past `if (a == nil || b == nil) { return 0 }`,
neither is `nil`; and `!` swaps where a test holds and fails. Broader
flow-sensitive narrowing and inference for dynamic expression forms remain
future work.

Operators, indexing, and slicing check
statically known operand families. Numeric arithmetic, bitwise and shift
operators, unary numeric operations, ordering comparisons, list append and
prepend, string concatenation and repetition, list concatenation, indexing,
and list slicing reject a fully known incompatible operand. Equality and
logical operators accept every value type, and so does a string
concatenation's right operand, as every value has a string form: `"" + value`.
Any other operation on a value of type `any`, or of a union that includes it,
is the compile error `unnarrowed_any` until the value is narrowed, by a match
or a nil test, or converted with `as`.
Successful operations retain their result type: list access yields its element
type, map access yields its value type plus `nil`, list slices retain their
element type, and list combination operations union their element types. The
`num` annotation is broader than the VM's integer-only bitwise, shift, index,
and slice-bound operations, so those expressions accept `num` statically and
retain their checked runtime error for a non-integral value.

For a map literal with a static string key, the checker retains the known
binding at that key through dot-access chains. This permits a callable or
nested map stored in a literal map to remain callable or indexable through
successive `.key` accesses; lookup of an unknown map key still has the generic
`V|nil` result type.

The bitwise operators `&`, `|`, and `^` accept two integers or byte operands.
When either operand is bytes, an integer from `0` through `255` becomes a
one-byte value and the shorter non-empty byte operand repeats to the longer
length. Unary `~` complements either an integer or every byte in a bytes value.

During semantic analysis, a direct binding comparison to `nil` refines that binding
within the relevant control-flow path. `if (value != nil)` excludes `nil` in
its then branch and gives `value` type `nil` in its else branch; `== nil`
reverses the facts. The same facts apply to the evaluated right operand of
short-circuit `&&` and `||`, and a successful match guard contributes its
facts to that case result. Branch facts do not escape to the enclosing scope.
For a mutable binding, a refined assignment type survives an `if` only when
both continuing paths agree on it. The result of `if`, `&&`, or `||` is the
union of its possible result values. Other predicates and incompatible joins
remain conservative.

When a statically known value has a structural function type but no declaration
callable metadata—for example, a function selected by an `if` expression—a
positional, non-spread call has the function type's result type. Its argument
types must match the structural parameter types when arity is known. Structural
function types do not encode parameter labels, defaults, or variadic status, so
arity mismatches, named calls, and spread calls retain ordinary dynamic call
behavior.

The checker recognizes the built-in value categories `nil`, `any`, `bool`,
`num`, `str`, `bytes`, `list`, `map`, `fn`, `task`, `sink`, `source`, plus declared resource and enum types, transparent aliases, unions,
and generic parameters. Its diagnostic precision is an implementation feature
and does not add runtime coercions or change the language's dynamic value model.

`never` is the type of no value: the result of a function that does not
return, as one that always throws, `fn(msg:str):never { throw ... }`. Its body
must not complete or `return`, and a call to it ends its block as `throw`
does, so `if (v == nil) { fail("missing") }` narrows `v` after it. Its check
rejects every value, so untyped code that returns through a `never` result
throws `annotation_mismatch`.

### Checked conversions

`value as Type` converts a value to a type, checking it when it runs: it
gives `value` as a `Type` when the value is one, checked deeply as an
annotated declaration's value is, and otherwise throws an
`annotation_mismatch` error naming the part that differs. It binds tighter
than every binary operator and looser than prefix operators, the pipeline, and
calls, so `a + b as T` is `a + (b as T)` and `-x as T` is `(-x) as T`. It is
how data from outside the type system, a parsed document, a database row, a
native reply, becomes typed: `json.parse(text) as Config`. A conversion of a
value the checker already proves is of the type costs nothing when it runs.

A type is trusted only when the checker proved it or a run-time check
established it, so `as` converts only to a type a check can establish, and a
conversion to a type that holds any other is the source error
`uncheckable_conversion`:

- A type parameter is erased, so no check can see it: `data as list<T>` in
  `fn<T>(data:any|nil):list<T>` is refused. Convert to the concrete type where
  the value is used instead, as `sqlite.query(db, sql) as list<{id: num}>`.
- `fn(...):R`, `task<T>`, `sink<T>`, and `source<T>` are promises about later:
  what a function returns and accepts, what a task finishes with, and what a
  channel accepts or delivers. A check sees only the value's kind, so `as`
  converts to the bare `fn`, `task`, `sink`, or `source`, which say no more;
  every task and source is a `task<any|nil>` and a `source<any|nil>`. A bare
  `fn` serves only where a bare `fn` is expected: `val g:fn(num):num = f`
  for an `f:fn` is a type mismatch. A typed function, task, or channel end
  comes from where it is made: a typed parameter, a record or enum that holds
  it, a union narrowed by `match`, or `import<I>(...)` for code chosen at run
  time.
- A call through a bare `fn`, or with a spread argument, passes values the
  checker did not prove, which the function called checks on entry; it gives
  `any|nil`. A parameter whose type no entry check can establish, one that
  holds a `fn(...):R`, `sink<T>`, `source<T>`, or `task<T>`, or a generic
  struct or enum whose fields do, cannot be checked so: such a call to a
  function that has one is the run-time error `annotation_mismatch`, naming
  the parameter. A parameter of a type parameter alone is fine: the function
  can only pass the value on, compare, narrow, or return it. Such a
  function is therefore not accepted where a bare `fn` is expected: passing
  `f` for an `f:fn(Request):str` whose `Request` holds a `fn(...):R` to a
  parameter `handle:fn` is a `type_mismatch` there, not a failure at the call.

A `foreign` declaration's result is checked in full when the host function
returns, so it too must be such a type, except in the host's `slug.builtin`
contract, whose functions the runtime implements with their types. What host
code sends into a `sink<T>` a `foreign` function is given is checked against
`T` where it enters the channel, so `T` must be a concrete type, not a type
parameter. A
conversion that may fail without throwing is a `match`: `match value { c:
Config => ...; _ => ... }`. `as` is a reserved word.

### Type annotations, unions, and generic parameters

Annotations may appear on an identifier binding, function parameter, function
return, foreign parameter or return, and struct field. They use the following
structural forms. Whitespace around punctuation is insignificant.

```ebnf
type_annotation = union_member , { "|" , union_member } ;
union_member    = named_type , [ "<" , type_annotation ,
                  { "," , type_annotation } , ">" ]
                | tuple_type
                | record_type
                | string ;
named_type      = type_path | "fn" ;
type_path       = identifier , { "." , identifier } ;
tuple_type      = "[" , [ type_annotation , { "," , type_annotation } ] , "]" ;
record_type     = "{" , field , { field_separator , field } ,
                  [ field_separator ] , "}" ;
field           = ( identifier | string ) , ":" , type_annotation ;
field_separator = "," | newline ;
```

A record type, such as `{name: str, hp: num}`, describes any map or struct
whose value at each listed field conforms to that field's type, whatever
other keys or fields it has; a map without a key reads `nil` there. A map
literal whose keys are all distinct string constants has a record type as
well as its map type. [Record Types](record-types.md) defines conformance,
field reads, and record match constraints.

A string literal, as `"potion"`, is a type in an annotation: the type of
that one string. It is assignable to `str`, which is not assignable to it,
and it may not interpolate. Literal types combine in unions, as
`"GET"|"POST"`, and in tuples and record fields, as `["buy", num]` and
`{kind: "potion", type: num}`. A string literal expression is a `str`,
except where it is checked against an expected type that includes a literal
type of it: a declaration's annotation, a parameter, a declared result,
`return`, a function literal's expected result, and the elements, fields,
and values of list, map, and record literals checked against those. There it
is that literal type, so `{kind: "potion", type: 0}` given where `{kind:
"potion", type: num}` is expected conforms, and a list or map literal given
where a union of tuple or record types is expected is the first member it
conforms to. A `val k = "potion"` is a `str`, and a type argument inferred
from a literal is a `str`. A value of a literal type takes part in
operations as a `str`. At run time a check of a literal type tests that the
value is that string. A union of record or tuple types narrows by a tag, a
field or constant position whose types are string literals, in `==` and
`!=` tests, the cases of a `match` over it, and map and list patterns, as
[Record Types](record-types.md) describes; a match over a tag is exhaustive
when it covers every member, by tag or by patterns of a tag and bindings,
and a string literal case covers that literal of a subject that lists it.

A whole number is a literal type too, as `0` or `-1`, and behaves as a
string literal type does: it is assignable to `num`; an integer literal is
that type where one is expected; it tags a union, as `[0, str]|[1]|[2, num,
str]`, which narrows and is exhaustive by it; and at run time a check of it
tests equality, so `1.0` is a `1`. Only whole numbers are literal types. A
constant index into a union of tuples, each long enough, as `r[0]`, is one of
their elements there, so a match over it narrows `r`.

`slug.std`'s `filter` and `find` give the elements their predicate holds
for, so a predicate whose body is a test that narrows its parameter, as a
tag test, a nil test, or their `&&`, `||`, and `!` do in an `if`, narrows
what they give: `filter(events, fn(e) { e.kind == "war" })` is a list of the
union's `"war"` members, and `find` gives one of them or `nil`. The checker
knows these two by what they do; a function of the same type, which may as
well give the elements its predicate fails, narrows nothing.

Where the type an expression must have is known before it is checked, in a
declaration's annotation, a function's declared result, or a function
literal's expected result, it reaches the calls, function literals, and
literals that make the value, through record fields, list elements, and
the branches of `if`, `match`, and blocks: so `{entries: map(xs, fn(x) {
{act: ["buy", x]} })}` for a declared `{entries: list<{act: Act}>}` gives
`map` its result and the literal its tuple. An argument's parameter type
reaches only its literals, since a parameter of several kinds, as
`str|list`, constrains a call rather than saying what it gives.

Reading `m[k]` from a `map<K, V>` gives `V|nil`, since `k` may be missing,
except where the checker knows `k` is one of `m`'s keys: `m` is named by an
immutable binding and constant fields, as `empire.kills`, and `k` is a
parameter of a function literal given, alongside `keys(m)`, to a generic
function that passes it that list's elements, as `filter(keys(m), fn(k) {
m[k] > 1 })`, or an element of a `val` bound to `keys(m)`. Then it gives `V`.

`A|B` describes a value that may conform to either `A` or `B`; it does not
convert between them. `nil` is an ordinary union member, so `str|nil` is the
nilable form of `str`. A declaration of `str` does not permit `nil`, while a
declaration of `str|nil` permits both a string and `nil`. Union members may be
nested within parameterized types, such as `list<str|nil>` and
`map<str, num|nil>`.

`any` is the top type for non-nil Slug values. Every non-nil type conforms to
`any`, but `nil` does not; `any|nil` is the universal type containing every
Slug value. Union normalization therefore reduces `any|str` to `any` and
`any|nil|str` to `any|nil`. An unrecognized annotation name is a source error,
not an unconstrained type. The analyzer may use a private unknown state while
inference is incomplete, but unknown is not a source-visible or exported type.

```slug
var label:str|nil = "ready"
label = nil

val names:list<str|nil> = ["Ada", nil]
val scores:map<str, num|nil> = {ada: 10, bob: nil}
```

Lists, maps, tasks, and sources only give their elements out, so they are
covariant: a `list<A>` conforms to `list<B>` when `A` conforms to `B`, a
`map<K, V>` to `map<J, W>` when `K` conforms to `J` and `V` to `W`, and a
`task<A>` to `task<B>` and a `source<A>` to `source<B>` when `A` conforms to
`B`. A sink only takes values in, so it is contravariant: a `sink<A>` conforms
to `sink<B>` when `B` conforms to `A`. A function gives its result out and
takes its parameters in, so `fn(P):R` conforms to `fn(Q):S` when `R`
conforms to `S` and `Q` to `P`: one that gives a narrower result, or takes a
wider parameter, serves where another is expected, as a handler `fn(request)
{ "ok" }`, a `fn(any|nil):str`, does as a `fn(Request):any|nil`. Union normalization drops a member that
another member covers, so `list<num>|list<num|str>` is `list<num|str>`.

```slug
val mixed:list<num|str> = [1, 2]
var record:map<str, any|nil> = {kind: "text"}
record = {kind: "number", value: 1}
```

An unannotated parameter derives its type from constraints in its declaring
function body; callers validate the completed signature but never contribute to
its inference. The one exception is a function literal written where a function
type is expected: as an argument, positional or named, to a parameter of
function type, including a generic one such as `each`'s `fn(T):any|nil` once
`T` is bound; as the initializer of an annotated binding; as a field or element
of a value whose annotation gives that position a function type; or as the
result of a function with a declared result. Each unannotated parameter of the
literal then takes the expected parameter type in its position, so it needs no
annotation, and its body is checked against that type:

```slug
val {each} = import("slug.std")
val total = fn(entries:list<{path: str, size: num}>):num {
  var sum = 0
  each(entries, fn(entry) { sum = sum + entry.size }) // entry: {path: str, size: num}
  sum
}
val measure:fn(str):num = fn(text) { len(text) }  // text: str
```

A direct call in that body may use an already-known, uniquely
resolved callee signature to constrain a parameter passed to one of its bound
argument positions. This is still body-derived inference: the call does not
derive or alter the callee's signature. Calls through function values,
spreads, ambiguous overloads, and unsupported recursive inference cycles do
not add such a constraint, and neither does a builtin's
parameter that accepts several kinds of value: `len(value)` leaves `value`
unconstrained, since `len`'s `str|bytes|list|map` says nothing about which one
the body has. Division, modulo, and unary
negation infer `num` when they require an unannotated parameter to be numeric.
An ordering comparison infers `num` for an unannotated parameter compared with
a number literal and `str` for one compared with a string literal. Comparing
two unannotated parameters adds no constraint, because they may be two
numbers or two strings. When one path through the body constrains a parameter
more than once, every constraint must hold: if one constraint's type is
assignable to the other's, the parameter takes the narrower type, so passing a
`num` parameter on to a callee's `any|nil` parameter keeps it `num`.
Constraints of which neither is assignable to the other, such as `num` and
`str`, are a static error.

Constraints follow the paths a call can take. A parameter is constrained only
when every path that finishes, by the body's end or a `return`, constrains it
to the same type; a path that throws does not finish. So the branches of an
`if` or `match`, the right operand of `&&`, `||`, and `??`, and the code after
an early `return` constrain only their own paths:

```slug
val half = fn(n, fallback:num) {
  if (fallback < 0) { return fallback }   // this path leaves n unconstrained,
  n / 2                                   // so n has no type: annotate it
}
```

A `match` case's guard is on the path of every later case too when the case's
patterns match any value, as `_` does, since the guard ran, and failed, before
a later case is tried: in `fn(n) match { _ if n < 2 => n; _ => n - 1 }`, `n`
is a `num` on both paths.

On the path where a parameter equals a literal, such as the `then` branch of
`if (n == 0)` or the right operand of `n != 0 && ...`, the parameter has the
literal's type. A recursive helper whose base case returns a parameter
untouched leaves that parameter unconstrained, so it is annotated. A
parameter default runs whenever its
argument is omitted, so its constraints hold on every path.

A nested function may never run, so it adds no constraint to an enclosing
function's parameter. It does narrow one the enclosing body already has: in
`fn(c) { defer tcp.close(c); val serve = fn() { tcp.read(c) }; serve() }`,
`close` accepts a listener or a connection and `read` only a connection, so
`c` is a connection. A nested function's own parameter of the same name is a
different binding.

A direct `value == nil` or `value != nil` test for an unannotated parameter
partitions its body requirements by reachable branch. The nil branch contributes
`nil`; the opposite branch contributes its non-nil requirements. Joining those
partitions may therefore infer `num|nil`:

```slug
val divideOrZero = fn(value) {
  if (value == nil) { 0 } else { value / 10 }
}
```

This direct-comparison rule does not extend to aliases, arbitrary predicates,
or mutation-sensitive facts. A parameter whose uses determine no one type is
the compile error `untyped_parameter`, which asks for its annotation:
`fn(a, b) { a + b }` may add numbers, strings, lists, bytes, or maps, and
`fn(out) { out }` does nothing with `out` that says what it is, so each is
annotated, as `fn(a:num, b:num) { a + b }`, or passed where its parameters'
types are known, as a callback is. An unannotated binding is inferred from
its initializer, and an unannotated function result from all reachable
result expressions. A function bound by name that calls itself is checked
first as if each such call gave nothing, so its other paths give its result,
then as if each call gave the result the last check found, until a check finds
no more than it assumed; that result is proven as a declared one would be. So
`val fact = fn(n) { if (n < 2) { 1 } else { n * fact(n - 1) } }` gives `num`.
A function whose every path calls itself, or whose result is not settled after
four checks, is annotated. A value the checker cannot type is the compile error
`untyped_value`, at the place its type is lost, as a read of a field a
record does not list. An explicit annotation remains the declaration's
public type even when its value is inferred more narrowly:

```slug
val inferred = fn() { 1 }             // fn():num
val widened = fn():any|nil { 1 }      // fn():any|nil
val nonNil = fn():any { "ready" }     // cannot return nil
val divided = fn(value) { value / 10 } // fn(num):num
```

Inference covers direct operand facts, such as `value / 10`, parameter
propagation from uniquely resolved non-generic direct calls, the parameters of
a function literal passed where its type is known, and direct nil-partitioned
parameters. A parameter outside them is annotated.

An inferred `var` binding fixes its static type from its initializer; later
assignments must conform to that type and do not widen it, so a record keeps
its fields. An annotated `var`
uses its annotation as the fixed type instead. A `var` declared from an empty
literal, `[]` or `{}`, is annotated, since nothing it starts with gives its
elements a type.

```slug
var count = 1
count = 2        // valid: num
count = "two"    // semantic error: expected num, got str
```

List-literal inference unions explicit element types with the element types of
known list spreads. Thus `[1, ...names]` is `list<num|str>` when `names` is
`list<str>`, and it is `list<any>` when `names` is `list<any>`.

The common parameterized forms are `list<T>`, `map<K, V>`,
`sink<T>`, `source<T>`, and `task<T>`. A bracketed type such as `[str, num]` is a
fixed-length tuple type. A list literal whose elements differ in type, with no
spread of a list of unknown length, is a tuple, so `[parts, headers]` keeps
each element's type: a constant index, including a negative one, reads that
element's type, and a list pattern without a rest binds each element's type.
A literal whose elements share a type is a list of it. A list literal checked
against a tuple annotation, in a declaration, a function result, or a
`return`, takes its elements' types, so `fn():[num, num] { [lo, hi] }` holds.
So does one that is an element of a list literal checked against a list of
tuples, as `[[1, 2]]` for a `list<[num, num]>`, a value of a map literal
checked against, or added to, a map of tuples, one appended or prepended to
a list of tuples, as `pairs :+ [x, y]`, and a tuple field's value in a
field update, `s + { field: [x, y] }`. An empty `[]` or `{}` is of any list or map type expected of it,
and `{}` of a record type whose every field may be `nil`. Since an empty
literal says nothing of what it holds, a declaration from one is annotated,
as `var seen:list<num> = []`; without an annotation it is a compile error
(`untyped_value`).
`xs ?? []`, for `xs` a `list<T>|nil`, is a `list<T>`.
A tuple is assignable to a tuple of the same length whose elements its own
are assignable to, and to a list whose element type its elements are; it takes
part in every other list operation as that list. A `var` initialized with a
tuple holds a list, since its later values need not have that length. A function type is written `fn(P1, P2, ...):R`:
the parameter types in parentheses, then `:` and the result type, as a
function literal is written, without names or a body. For example,
`fn(num, num):num` denotes a function that returns `num` and accepts two `num`
parameters. The result is required, `:nil` for a function that gives nothing
back, and it takes the rest of a union: `fn(num):num|nil` returns `num|nil`,
and `(fn(num):num)|nil` is a function or `nil`. A type may be grouped in
parentheses anywhere.
The spelling `fn<R, P1, ...>`, which put the result first, is an error that
names the replacement.

A function type may have type parameters of its own, written in angle brackets
before its parameters: `fn<T>(list<T>):T`. It is polymorphic, and may be written
wherever a type is, as a record's field type, a parameter's, or a result's. A
call through a value of it infers its parameters afresh, as a call of a
declared generic function does, so two calls of one `g.pick` may be at `num`
and at `str`. Its parameters are its own: `fn<T>(fn<U>(U):U, T):T` has a
parameter that is itself polymorphic, and a function that has one of the
enclosing function's type parameters in its type does not have it of its own.
A type parameter may not be named like a builtin type, or be repeated. A
function is stored where a polymorphic type is expected if it is at least as
general: the type's parameters are held opaque and the function's own are
inferred from them, so `fn<T>(xs:T):T` is stored where
`fn<U>(list<U>):list<U>` is expected, and a function of one type, or of a type
parameter of the function around it, is not. A polymorphic value serves where
a function of one type is expected, at the types that one asks of it: as an
argument of a generic function, at the types the function's other arguments
and its expected result give: given `lists`, `mymap(lists, g.pick)` takes
`g.pick` at the element type of `lists`. `as` cannot convert to a
polymorphic type. A type parameter of one may have a bound, as a function's
may, `fn<T:{x: num}>(T):T`: a record type that names no type parameter, which
the type argument of a call meets by having each field it lists at exactly its
type, so `s.shift({x: 1, y: 2})` keeps its argument's type. A function that
asks more of a type parameter than the type does, a bound with a field the
type's lacks, or one of another type, is not stored where it is expected, and
a declared function with a bound is a polymorphic value of such a type, so it
is not stored where a type promises it none. A function literal with no
parameter types, where a polymorphic type is expected, as a record field, an
argument, or a result, takes its parameters from it and is generic in its type
parameters, as if it had been written `fn<T>(xs:list<T>) {..}`: `{pick: fn(xs)
{ xs[0] }}` for a `pick:fn<T>(list<T>):T` has `xs:list<T>`, and the body can do
with a `T` only what holds of any type, or what the bound says. At run time
nothing changes: type parameters are erased, and the value is a function. A function type has no
parameter names, defaults, or rest parameter, so a call through a value of
one gives exactly its parameters, positionally: one with another number of
arguments, or with a named argument, is a compile error, whatever the
function the value holds would accept. Two function types match when
they have the same number of arguments and each pair is equal, or one of the
pair is a result or parameter the checker could not infer, such as a
recursive function's own result, which matches any type.

Resource types, enums, and aliases are declared as specified in
[Nominal types](nominal-types.md). There is no built-in broad `resource` type.
An imported module binding may qualify an exported type, as in `fs.File`.

A function or foreign declaration introduces generic parameters immediately
after `fn`. A parameter name is a type variable scoped to that declaration and
can appear in parameter, return, nested, and union annotations:

```slug
val identity = fn<T>(value:T):T { value }
val firstOrNil = fn<T>(values:list<T>):T|nil {
  if (len(values) == 0) { nil } else { values[0] }
}
```

Each call instantiates a generic declaration. The checker infers a type
argument from annotated argument positions and uses the same instantiation for
every occurrence of that parameter. Thus `fn<T>(left:T, right:T):T` requires
its two arguments to agree on `T`, except that `nil` in one position makes
another's `T` nilable: `fn<T>(left:T, right:T):T` called with a `str` and
`nil` has `T` as `str|nil`. A type argument may include `nil`, inferred or
explicit, so inside the declaration a `T` may be `nil` and does not conform to
`any`. A `T|nil` position takes the non-nil part of its argument, so passing
`str|nil` to `list<T|nil>` infers `T` as `str`; `nil` by itself does not infer
`T` through such a position.

Arguments are read in turn, and each must conform to its parameter at the type
arguments the whole call settles on. A type argument first read from a map
literal gives way to a declared, open record type that the literal conforms to,
so a `load` that returns `{n: 0}` serves with an `update` that returns
`type State = {n: num}`. The result a function literal declares does the same
before its unannotated parameters are typed, so
`reduce(xs, {n: 0}, fn(best, x):State {...})` takes `best` as a `State`. Two
literals are not joined, and a closed record type is kept.

A function's type parameter may have a bound, a record type, written out or
named by an alias, that mentions none of the function's type parameters:
`fn<T:{x: num}>(p:T):T { p + {x: p.x + 1} }`. A type argument meets the
bound when it conforms to it and has each field the bound lists of exactly
the bound's type, and any other fields: bound fields are invariant, so a
`{x: 0}` does not meet `{x: num}`, as setting its `x` to `1` would not keep
it a `{x: 0}`. A type argument inferred from a literal's record type has its
fields' literal types widened, so `shift({x: 1, y: 2})` instantiates `T` as
`{x: num, y: num}`; a struct meets a bound by its schema's fields. A call
whose type argument does not meet its bound is a compile error. In the
body, a value of a bounded `T` reads each field the bound lists as that
field's type, and a merge that sets fields the bound lists to values of
their types is still a `T`; reading or setting another field is a compile
error. A `T` conforms to whatever its bound conforms to. So a function that
changes a record gives its caller back the caller's own type: `shift(home)`
for a `{name: str, x: num}` is one. At run time a bounded parameter is
checked against its bound on entry, as other annotated parameters are.
Generic type aliases, structs, and enums take no bounds.

Inference descends through parameterized list, map, task, sink, source, tuple, and
function types. For example, passing `task<num>` to a `task<T>` parameter
infers `T` as `num`. A function argument's parameter types are compared the
other way round, since the function is given values of the expected type: a
`fn(e) { ... }`, whose `e` accepts anything, may be passed where a
`fn(T):any` is expected whatever `T` is.

A function literal takes the types of its unannotated parameters from where
it is used, when that says: as an argument to a callee with one signature,
from that parameter's function type, with the type arguments the arguments
before it determine; as the value of an annotated binding, from the
annotation. So in `mapped([1, 2], fn(n) { n * 2 })`, for `mapped =
fn<T, U>(xs:list<T>, f:fn(T):U):list<U>`, `n` is a `num` and the result a
`list<num>`, and `val inc:fn(num):num = fn(x) { x + 1 }` types `x` as a
`num`. These types replace what the body alone would imply, so a body that
needs something else is a source error. An overloaded callee gives none.

A declared function named where a function type is expected has that type
when one of its signatures fits it: when a call of it with positional
arguments of the type's parameter types, where a result of the type's result
type is wanted, would be well typed. Its type arguments are inferred as a
call's are, a trailing parameter with a default may be left out, and a rest
parameter takes what is left. So, for `ident = fn<T>(x:T):T` and `inc =
fn(x:num, step:num = 1):num`, `val h:fn(num):num = ident` and `val
k:fn(num):num = inc` are well typed, and `k` takes one argument, as its
annotation says. The name may be a module member, as `std.map`, and the
place an annotated binding, an argument of a callee with one signature
whose parameter type does not depend on the callee's type parameters, a
field of a record literal or an element of a list literal so annotated, or
a function's result. The value is the function itself. A parameter or
variable of a function type holds a function of that one type, so it fits
another function type only by conforming to it; so does an overloaded
function
([declared functions fit function types](../decisions/2026-12-06-declared-functions-fit-function-types.md)).

An annotation on a call's result fills in the type arguments its arguments
leave open: in `val names:list<str> = reduce(xs, [], f)`, the empty `[]`
says nothing of the accumulator's elements, so the annotation makes it a
`list<str>`, and `f` is given and held to one. A type argument an argument
determines keeps the argument's type.

Callers may provide type arguments explicitly with `name<Type>(...)`, for
example `identity<str>("Slug")`, through a module too, as
`test.assertType<{name: str}>(value)`. An explicit application must name a generic
function, provide exactly one type argument per declared parameter, and be
immediately followed by its call. Type arguments are checked against the
ordinary call arguments. Slug has no bounded generic parameters, variance
annotations, generic aliases, or user-declared nominal generic types.

A generic function may give back a value of type `any` or `any|nil` as a
result declared as one of its type parameters, as `fn<T>(value:any|nil):T {
value }` does. Its result is then unproven: each call checks what it gives
against the type it instantiates, so the call narrows the value, failing
when it is not of that type. A value of any other type must be of the type
parameter.

## Concurrency, channels, and `select`

`spawn` starts a child task from a block or function body and yields a task
handle. Every program and function evaluation has an implicit root nursery.
`nursery` creates an explicit ownership boundary, and `nursery limit N` limits
its direct child spawns.

```slug
val result = nursery fn() {
  val tasks = import("slug.channel")
  val task = spawn { 20 + 22 }
  tasks["await"](task)
}
```

Task completion is cached. Awaiting a task returns that result or propagates
its error. An await marks the task's failure as observed by its owning nursery;
repeated awaits return the same cached completion. The ordinary task-await API
is the `slug.channel.await` library callable. It is implemented with the
`await` `select` case form; `await` is not an independently reserved
expression keyword or a builtin. `await` is generic over the task payload:
`await(task<T>)` returns `T`.

Root evaluation, explicit nursery bodies, and spawned tasks suspend
cooperatively on task, channel, timer, and `select` operations. Owner
settlement runs after either a successful or failed body. A failed body
cancels every pending child, at the root as in an explicit nursery, and the
owner fails with the body's failure. After a successful body, settlement
propagates unobserved child failures, and an explicit nursery logically
cancels pending siblings after its first unobserved child failure;
cancellation does not forcibly interrupt host execution.

A cancelled task runs its deferred blocks, as if the operation it waits in
raised an error whose `type` is `cancelled`, before its owner fails. A nursery
it waits for is cancelled, and runs its blocks, first. A `defer onerror` runs,
but cannot resume the task: its result is dropped and unwinding carries on. An
operation that would wait fails instead, as does `spawn` or `fork`, and the
remaining blocks still run. A
block that fails is reported as a warning. A cancelled `fork` does the same on
its own thread, and its owner waits for it.

A nursery limiter admits direct children up to its limit and queues further
direct spawns, releasing an admission slot at settlement. Awaiting a queued
task first drives earlier admitted direct children, preserving admission
order. A nursery limit must be a positive integer, and an admitted task retains
its permit while suspended. Ready tasks begin in spawn order; awaiting a later
task therefore first drives earlier ready siblings.

A child belongs to the current dynamic nursery. Normal nursery exit waits for
its remaining children. An explicit nursery propagates its first unobserved
child failure and logically cancels siblings. Cancellation settles a task with
an error but does not forcibly interrupt a host thread. A task cancelled while
it waits for a nursery's body cancels that nursery, its body and children
with it. While a nursery waits, tasks outside it continue to run. After a successful
body, the root nursery joins its descendants before program completion.

The one exception is cancelling a `fork`: the thread that spawned it runs
nothing else until the fork has run its deferred blocks. A later version may
let other tasks run meanwhile, so a program must not rely on the pause.

A spawned task shares every binding it captures, as any closure does: a
`var` that the spawner or the task assigns is seen by the other, wherever the
`spawn` is nested, and module variables are shared too. Tasks take turns, so
another task's assignment can only appear while this one waits, in a `select`
or a blocking channel or task operation. To give a task the value a `var` has
when it starts, bind it to a `val` first: `val at = count; spawn { use(at) }`.
A `task var` is the exception: each task has its own (see Bindings). A fork,
below, sees a snapshot of everything instead.

### Forks

`fork` starts a child task like `spawn`, from a block or function body,
yielding a task handle that belongs to the current nursery and is awaited,
selected on, limited, cancelled, and settled as a spawned task is. What
differs is what it sees, which lets the runtime run it on another core:

- **A snapshot.** A fork sees its captures, immediate and outer, and every
  module variable as they were when it started. Later assignments by other
  tasks are not visible to it.
- **No writes to shared bindings.** Inside a fork, and in the tasks it
  spawns and the functions it calls, assigning a binding declared outside the
  fork is an error, unless it is a `task var`, whose copy is the fork's own.
  The compiler reports an assignment written inside the fork as a static
  error; one reached through a call is a runtime error when it runs. A fork's
  own bindings, and closures it makes over them, behave as in any task.
- **Results by value.** A fork's result, and every value it sends on a
  channel, must be sendable: nil, booleans, numbers, strings, bytes, enum
  cases, struct schemas, channel ends, lists, maps, and structs of sendable values,
  and closures that capture only sendable values and no `var`. Task handles,
  native resources, and closures over a `var` are not sendable. A fork may
  hold one in its snapshot, but using it there is a runtime error, as is
  returning or sending one; a fork whose result type is a task handle or
  resource is a static error.
- **Channels cross forks.** A fork can send and receive on any channel end
  it holds, and `select` in a fork waits on channels and timers as in any task.
- **Natives and modules.** Calling a native function that its clutch does not
  declare thread-safe is a runtime error in a fork. Importing a module that
  has initialized is allowed; importing one that has not is a runtime error,
  since initializing it runs code that writes its variables. A fork cannot
  start while a module initializes: a `fork` in module top-level code is a
  static error, and one reached from it is a runtime error. An interactive
  session's entries are the exception: each runs after the earlier ones
  have finished, so a `fork` may be typed at the prompt.

A fork has the same meaning on every build that has tasks. A build without
threads runs forks on one core, with the same snapshot and the same errors,
so a program's results do not depend on how many cores run it. Forks take
turns there: one busy computing yields after a while to the other tasks, so
a failing sibling can still cancel it. The tasks of one fork never
interleave between suspensions, on any build.

A build with threads runs each fork on a thread of its own, and may bound
how many run at once; a fork started beyond the bound fails with a fork
error rather than waiting, since the forks running may be waiting for it. A
fork that waits costs no processor time, so the bound is well above the
number of cores; a program pacing work to the cores does so with
`nursery limit`. A cancelled fork's tasks and nested forks are cancelled
with it, and stop waiting on anything outside it.

```slug
val main = fn() {
  val total = fork { sum(numbers) }
  println(select { await total })
}
```

`select` evaluates cases for channel receive, channel send, timers, task await,
and `_` as a default case. The selected case value is piped to its handler:

```slug
select {
  recv channel /> fn(value) { value }
  after 100 /> fn(_) { "timeout" }
  _ /> fn(_) { "default" }
}
```

A case selects with a value: a receive from a `source<T>`, the value it takes,
a `T`, or `nil` once the channel is closed and drained; an `await` of a
`task<T>`, its `T`; a send, a timer, and the default, `nil`. A case with no
handler gives its value, and a function literal handler takes it as its
parameter, so a `select` is of the union of what its cases give:
`select { recv c /> fn(x) { x }; after 5 /> fn(_) { "t" } }` for a
`source<num>` is a `num|str|nil`. A `send` case takes a `sink<T>` and a
value of type `T`.

`after` takes a non-negative integer delay in milliseconds and selects with
`nil` when that delay has elapsed. A timer case is never immediately ready:
even `after 0` parks, and resumes on the scheduler's next round, after the
tasks already ready and the values native producers have sent. So
`select { after 0 }` yields to the rest of the program, and
`select { recv channel; after 0 }` takes a value that is ready and otherwise
yields once. A `_` default case is the poll that never yields. A select with
no immediately ready non-default case parks until one registered case becomes
ready. The first case
made ready resumes the evaluation and removes every other case's waiter; those
losing cases must not consume a later channel value or task completion.
Checking immediate readiness does not run or wait for an unsettled task. A
losing task-await case does not mark that task's failure as observed.

`slug.channel.recv(channel)` blocks for a value or returns `nil` after a closed
channel has drained. Sending `nil` or sending on a closed channel is a runtime
error.
Closing a channel is idempotent. The selection policy among simultaneously
ready cases is intentionally unspecified.

`chan(capacity = 0)` and `close(end)` are implicitly available builtins,
declared by the host's `slug.builtin` contract. The public `slug.channel` surface is
`send(sink, value)`, `recv(source, timeout = 0)`, `await(handle,
timeout = 0)`, `trySend(sink, value)`, and `tryRecv(source)`. These are
library bindings, not global Slug bindings. `channel` is an internal runtime
operation. `capacity` is a non-negative integer. A zero-capacity channel
performs FIFO rendezvous between blocked senders and receivers; a positive
capacity retains that many FIFO messages. `send` returns its sink so callers
can chain sends with pipelines; `close` returns `nil`. A blocked sender that is
released because its channel closes fails as a normal `send on a closed channel`
runtime error, so its active deferred cleanup still runs.

`chan<T>(capacity)` returns the channel's two ends, `[sink<T>, source<T>]`:

```slug
val [jobs, queue] = chan<num>(8)
spawn { send(jobs, 1); close(jobs) }
recv(queue)                             // num|nil
```

Values are sent into the sink and received from the source. Both ends may be
shared, sent to other tasks and across forks, and closed; they share one
closed state, so closing either closes the channel. Two ends are equal when
they are ends of the same channel facing the same way. `T` is given as a type
argument or inferred from the expected type, as `val pair:[sink<num>,
source<num>] = chan()`; it is a source error when neither gives it.
`send(sink<T>, value)` requires `value` to conform to `T`, and
`recv(source<T>)` and `tryRecv(source<T>)` return `T|nil`. The bare `source`
is `source<any|nil>`. The bare `sink` takes no value, as what its channel
holds is not known; it can be closed. `chan` names only the builtin: there is
no `chan<T>` type.

## Implementation-independent limits

This specification deliberately leaves bytecode representation, host scheduling
fairness, foreign-function ABI details, memory management, and resource limits
to the runtime requirements and host implementation. Such choices must not
change the observable language behavior specified here.
