# Regular expressions

## `slug.text.regex`

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-core.clutch/modules/regex.slug).

```text
type Regex                     // what compile returns; treat it as opaque
type Match = {| text: str, start: num, end: num,
                groups: list<str|nil>, named: map<str, str|nil> |}

compile = fn(pattern:str, flags:str = ""):Regex
test = fn(text:str, re:Regex):bool
find = fn(text:str, re:Regex, from:num = 0):Match|nil
findAll = fn(text:str, re:Regex):list<Match>
replace = fn(text:str, re:Regex, replacement:str, limit:num = 0):str
split = fn(text:str, re:Regex, limit:num = 0):list<str>
escape = fn(text:str):str
```

The text comes first, as in `slug.string`, so a pipeline reads in order.
Compile a pattern once and reuse it.

```slug
val regex = import("slug.text.regex")

val version = regex.compile('(?<major>\d+)\.(?<minor>\d+)')
val m:regex.Match = regex.find("slug 0.11.0", version) ?? throw "no version"
m.text               // "0.11"
m.named["major"]     // "0"
m.start              // 5, in characters

"a1b22c333" /> regex.findAll(regex.compile('\d+'))   // matches "1", "22", "333"
"2026-12-20" /> regex.replace(regex.compile('(\d+)-(\d+)-(\d+)'), '$3/$2/$1')
                                                     // "20/12/2026"
"a, b,c" /> regex.split(regex.compile(',\s*'))       // ["a", "b", "c"]
```

Write patterns in single quotes: a single-quoted string is raw, so `'\d+'` is
the pattern `\d+`, where `"\\d+"` says the same with more backslashes, and a
replacement `'${name}'` needs no escape for the `$`.

## Matching

- **A pattern may match anywhere** in the text. Anchor it with `^` and `$`, or
  `\A` and `\z`.
- **The match is leftmost-first**, as in Perl, RE2 and Rust: the match that
  starts earliest wins, and among those the one the pattern prefers. A greedy
  repeat takes more, a lazy one less, and the left side of `|` goes first, so
  `(a|ab)(c|bcd)` on `abcd` is `abcd`.
- **Positions are characters,** as Slug indexes a string, so
  `text[m.start:m.end] == m.text`, whatever the text holds.
- **`findAll`** returns the non-overlapping matches from left to right. An empty
  match right where the one before it ended is skipped, so `x*` over `aaa` finds
  four empty matches, and `a*` over `aab` finds `aa` and the empty match at the
  end.
- **`find`** looks from the character `from`, and keeps the text before it as
  context: `\b` and `^` see the characters they follow.
- **`groups`** holds groups 1 to n in order, `nil` for one that took no part.
  `named` holds the named groups, which are also in `groups`.
- **`replace`** writes `replacement` for each match, or for the first `limit`
  when `limit` is above 0. In it, `$1`, `$name` and `${name}` insert a group (a
  name is the longest run of letters, digits and `_`, so `$1a` means the group
  `1a`; write `${1}a`), `$0` inserts the whole match, and `$$` is a dollar
  sign. A group that does not exist is the empty string.
- **`split`** cuts the text at each match, as `slug.string.split` cuts at a piece
  of text; a `limit` above 0 gives at most that many pieces.
- **`escape`** puts a backslash before every character that has a meaning in a
  pattern, so a literal can be placed in one.

## Syntax

The dialect is that of RE2 and Rust's `regex` crate, without Unicode property
classes. There are no backreferences and no look-around.

| Syntax | Meaning |
| --- | --- |
| `a`, `\.`, `\n` `\t` `\r` `\f` `\v` `\a` | a character, escaped where it is special |
| `\x41`, `\x{1F600}`, `A`, `\u{41}`, `\U00000041` | a character by code |
| `.` | any character but `\n`; any character with `s` |
| `[abc]` `[a-z]` `[^abc]` | a class, a range, and a negation |
| `[[:alpha:]]` `[[:^digit:]]` | a POSIX class inside a class: `alnum alpha ascii blank cntrl digit graph lower print punct space upper word xdigit` |
| `\d` `\w` `\s` `\D` `\W` `\S` | ASCII digits; word characters `[0-9A-Za-z_]`; whitespace `[ \t\n\r\f\v]`; and their complements. They also work inside a class |
| `^` `$` | start and end of the text; of a line with `m` |
| `\A` `\z` | start and end of the text, with or without `m` |
| `\b` `\B` | a boundary between a word character (ASCII) and not, and its negation |
| `x*` `x+` `x?` | zero or more, one or more, zero or one; greedy |
| `x*?` `x+?` `x??` | the same, lazy |
| `x{n}` `x{n,}` `x{n,m}` and `…?` | counted repeat, greedy and lazy |
| `x\|y` | alternation; the left side is preferred |
| `(x)` | a numbered group |
| `(?<name>x)` `(?P<name>x)` | a named group, which is also numbered |
| `(?:x)` | a group that does not capture |
| `(?i)` `(?s)` `(?m)` `(?x)` | flags for the rest of the group: ignore case; `.` matches `\n`; `^` and `$` match at lines; ignore spaces and `#` comments |
| `(?i-s)` `(?i:x)` | flags turned on and off, and scoped to `x` |

The flags passed to `compile` (`"i"`, `"s"`, `"m"`, `"x"`) are the same as `(?…)`
at the start of the pattern.

Unicode: a literal or a class range may be any character (`[α-ω]` works), and
`.` and negated classes match a whole character. `\d`, `\w`, `\s` and `\b` are
ASCII, and `i` folds case one character at a time with `slug.string`'s `lower`
and `upper`, so it does not fold `ß` to `SS`. The `\p{…}` classes are not
supported.

## Errors and limits

- **`compile`** throws `regex.syntax` for a pattern it cannot read, with the
  position in the message (`a group that is never closed at 0`), and
  `regex.argument` for a flag other than `i`, `s`, `m` and `x`.
- **A pattern is limited:** at most 10,000 characters, a counted repeat of at
  most 1,000, and at most 100,000 instructions once compiled
  (`(a{1000}){1000}` is refused). Past a limit `compile` throws `regex.limit`.
- **`find`** throws `regex.argument` for a `from` outside the text. Matching
  never throws on any text.

## Cost

A pattern compiles to a program that runs once over the text, keeping every
live thread at each character (a Pike VM). The time is proportional to the
length of the text times the size of the program, and the memory to the size
of the program. There is no backtracking, so no pattern takes exponential time:
`(a+)+$` against two thousand `a`s and a `b` returns at once.

This engine is written in Slug and is much slower than a native one: on a
laptop, a release build scans roughly 250,000 characters a second with a
pattern of a few dozen instructions and several groups, and about a million with
a short one that starts with a literal character, where a native engine does
hundreds of millions. It suits log lines, fields, configuration and inputs of
thousands of characters; for megabytes of
text, scan with `slug.string` and `slug.bytes`, or narrow the text first.
