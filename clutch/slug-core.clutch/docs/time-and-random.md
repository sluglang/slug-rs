# Time, dates and seeded randomness

## `slug.time`

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-core.clutch/modules/time.slug).

```text
nowMs = fn():num
monotonicMs = fn():num
monotonicNs = fn():num
sleepMs = fn(milliseconds:num):nil
```

`nowMs()` reads the wall clock, for timestamps a person or another system
will read: when a session started, when a row was written. `monotonicMs()`
reads a clock that never goes back, for measuring how long something took
or whether a deadline has passed; the wall clock can jump when it is set,
so a duration measured on it can come out wrong, even negative.

```slug ignore
val time = import("slug.time")

val start = time.monotonicMs()
work()
println("took ", time.monotonicMs() - start, " ms")
```

`monotonicNs` reads the same clock in nanoseconds, for timing what takes only a
few milliseconds, such as one frame of a game.

Both are whole milliseconds. Waiting goes through the scheduler: `sleepMs`
parks only the task that calls it, while the program's other tasks run.

`sleepMs` takes non-negative whole milliseconds.

## `slug.time.calendar`

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-core.clutch/modules/calendar.slug).

```text
toParts = fn(ms:num, offsetMinutes:num = 0):Parts
fromParts = fn(parts:{year, month, day, hour, minute, second, millisecond}, offsetMinutes:num = 0):num
format = fn(ms:num, offsetMinutes:num = 0):str
parse = fn(text:str):num|nil
formatHttp = fn(ms:num):str
parseHttp = fn(text:str):num|nil
isLeapYear = fn(year:num):bool
daysInMonth = fn(year:num, month:num):num

type Parts = {| year: num, month: num, day: num, hour: num, minute: num,
                second: num, millisecond: num, weekday: num |}
```

Turns the number `nowMs()` returns into a date, and back. An instant stays a
`num`, whole milliseconds since the Unix epoch; there is no date type.

```slug
val time = import("slug.time")
val calendar = import("slug.time.calendar")

val now = time.nowMs()
calendar.format(now)                          // "2026-12-20T15:39:01.250Z"
calendar.parse("2026-12-20T17:39:01+02:00")   // the instant, in milliseconds
calendar.toParts(now).weekday                 // 7, a Sunday
calendar.formatHttp(now)                      // "Sun, 20 Dec 2026 15:39:01 GMT"
```

- **Parts.** `month` is 1 to 12, `day` 1 to 31, `hour` 0 to 23, and `weekday` 1
  (Monday) to 7 (Sunday). `fromParts` takes the date, with the time fields
  defaulting to 0, and ignores a weekday.
- **Offsets.** `offsetMinutes` is east of UTC, from -1439 to 1439:
  `toParts(ms, 120)` is the wall clock two hours ahead. There are no zone names,
  daylight saving or tzdata; a program that needs a named zone gets the offset
  elsewhere and passes it in.
- **Text.** `format` writes RFC 3339 with milliseconds, so `parse` gives back
  what it was given. `parse` reads `T` or a space, a fraction of 1 to 9 digits
  (cut to milliseconds), and `Z` or `+HH:MM`. It returns `nil` for text that is
  not a real date and time: no offset, no time, `2026-02-30`, or a leap second.
  `formatHttp` and `parseHttp` are the form of `Date`, `Expires` and
  `Last-Modified`, always GMT and in whole seconds.
- **Range.** Years 0001 to 9999 of the proleptic Gregorian calendar. An instant
  or field outside it throws `calendar.range`, as does a day the month does not
  have: `fromParts` does not roll over into March. To move by days, add
  `86400000` to the number.

## `slug.random`

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-core.clutch/modules/random.slug).

```text
generator = fn(seed:num):Generator
type Generator = {
    next: fn():num, below: fn(num):num, between: fn(num, num):num,
    float: fn():num, pick: fn<T>(list<T>):T, shuffle: fn<T>(list<T>):list<T>,
    state: fn():num
}
```

The returned record's call shapes are `next()`, `below(n)`, `between(low, high)`,
`float()`, `pick(items)`, `shuffle(items)`, and `state()`. `pick` and `shuffle`
keep the list's element type: `pick` of a `list<Item>` is an `Item`, and
`shuffle` of one is a `list<Item>`, with no conversion. The same integer
seed gives the same sequence. `below` excludes its upper bound; `between`
includes both endpoints; `float` is at least zero and less than one.
Invalid ranges or an empty `pick` throw `random.range`. The generator is
stateful and unsuitable for secrets; use [`slug.random.secure`](https://sluglang.org/clutches/slug-random-secure/) for those.
