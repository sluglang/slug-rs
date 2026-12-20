# Calendar dates: `slug.time.calendar`

## Status

Accepted (2026-12-20), implemented.

## Context

`slug.time` gives `nowMs()`, whole milliseconds since the Unix epoch, and
nothing to turn that number into a date a person reads or a system accepts.
Engineering Adventure (item 21 of its feedback doc) wrote the civil-date
arithmetic by hand to format and parse dates. Others will: a row's
`createdAt`, an `Expires` or `Last-Modified` header, a JSON field in RFC 3339,
a test that needs "the first of next month".

The arithmetic is exact and small (days from civil date and back, over the
proleptic Gregorian calendar), and needs no host call. Two things are not small:

- **Time zones.** A zone is a rule set (tzdata) that changes by government
  decision, and is a data dependency that goes stale. Offsets such as `+02:00`
  are plain arithmetic; zones such as `Europe/Paris` are not.
- **Where it lives.** `slug.time` is in `slug-core`, and the firmware has its own
  `slug.time` with no wall clock. A calendar needs no clock, so it should work
  for any number, on a board too.

## Decision

- **A new module, `slug.time.calendar`, in `slug-core`,** written in Slug with no
  native code. `slug.time` is unchanged.

  ```text
  type Parts = {| year: num, month: num, day: num,
                  hour: num, minute: num, second: num, millisecond: num,
                  weekday: num |}

  toParts = fn(ms:num, offsetMinutes:num = 0):Parts
  fromParts = fn(parts:{year: num, month: num, day: num,
                        hour: num|nil, minute: num|nil, second: num|nil,
                        millisecond: num|nil}, offsetMinutes:num = 0):num

  format = fn(ms:num, offsetMinutes:num = 0):str
  parse = fn(text:str):num|nil
  formatHttp = fn(ms:num):str
  parseHttp = fn(text:str):num|nil

  isLeapYear = fn(year:num):bool
  daysInMonth = fn(year:num, month:num):num
  ```

  ```slug
  val time = import("slug.time")
  val calendar = import("slug.time.calendar")

  val now = time.nowMs()
  calendar.format(now)                         // "2026-12-20T15:39:01.250Z"
  calendar.parse("2026-12-20T17:39:01+02:00")  // the same instant, in ms
  calendar.toParts(now).weekday                // 7, a Sunday
  calendar.formatHttp(now)                     // "Sun, 20 Dec 2026 15:39:01 GMT"
  ```

- **An instant stays a `num`: milliseconds since the Unix epoch,** as `nowMs`
  returns. There is no date type. `toParts` and `fromParts` convert; a program
  stores and compares the number.
- **`Parts` is a closed record** with `month` 1 to 12, `day` 1 to 31, `hour` 0 to
  23, and `weekday` 1 (Monday) to 7 (Sunday), as ISO 8601 numbers them. `fromParts`
  takes the fields to build a date, with the time fields defaulting to 0, and
  ignores a `weekday` it is given.
- **UTC and fixed offsets only.** `offsetMinutes` is the zone's offset from UTC
  in minutes, east positive, between -1439 and 1439. `toParts(ms, 120)` is the
  wall clock two hours ahead of UTC. No zone names, no daylight saving, and no
  tzdata. A program that needs a named zone gets the offset elsewhere and passes
  it in.
- **`format` writes RFC 3339 / ISO 8601,** `YYYY-MM-DDTHH:MM:SS.mmmZ` for offset 0
  and `…+02:00` otherwise. Milliseconds are always written, so a value round-trips
  through `parse` unchanged. It is the format JSON and most APIs use.
- **`parse` reads RFC 3339** with `T` or a space between date and time, `Z` or a
  numeric offset, and an optional fraction of a second of 1 to 9 digits, rounded
  down to milliseconds. It returns the instant in milliseconds, or `nil` when the
  text is not a date: a malformed date is a value at the edge, as `toInt` treats
  one, not a throw. It checks the calendar, so `2026-02-30` is `nil`. A leap
  second (`:60`) is `nil`, since an epoch number cannot hold one. A date with no
  time or no offset is `nil`; guessing a zone is how dates go wrong.
- **`formatHttp` and `parseHttp` read and write IMF-fixdate** (RFC 9110), the form
  of `Date`, `Expires` and `Last-Modified`, always GMT, in whole seconds
  (`formatHttp` drops the milliseconds; `parseHttp` gives a multiple of 1000).
  The obsolete RFC 850 and asctime forms are not read.
- **Range is year 0001 to 9999.** An instant outside it, or a field outside its
  range, throws `calendar.range`. The bounds keep every year four digits, as both
  formats need, and well inside a `num`'s exact integers.
- **A `fromParts` that names no real day** (`{year: 2026, month: 2, day: 30}`)
  throws `calendar.range`; it does not roll over to March. Date arithmetic that
  wants a rollover adds days to the number: `ms + 86400000 * n`.
- **The calendar is the proleptic Gregorian,** the algorithm of days from civil
  date and back that is exact for every year in range, with 1900 not a leap year
  and 2000 one. A date before 1582 is the Gregorian one, not what the calendar of
  the day called it.
- **Tests** are fixed values, not a second implementation: the epoch; 2000-02-29;
  1900-02-29 and 2100-02-29 as not real; 1969-12-31T23:59:59.999Z (negative
  milliseconds); 2038-01-19T03:14:08Z; the first and last instants in range; a
  weekday for a known day of each year in a leap cycle; RFC 9110's example
  `Sun, 06 Nov 1994 08:49:37 GMT`; RFC 3339's examples, with offsets, fractions,
  and the malformed forms; and a round trip of `toParts`/`fromParts` and
  `format`/`parse` over a sweep of days across the range, step by step.

## Consequences

- `slug-core` gains a module and its tests; no native code, no new platform
  libraries, and the module runs wherever Slug does. The firmware does not ship it
  unless it is asked to.
- `slug.net.fetch` and `slug.net.http` can read a response's `last-modified` or
  `retry-after` date and write a `Date` or `Expires` header with `parseHttp` and
  `formatHttp`; that wiring is not part of this record.
- The clutch's `time-and-random.md` page gains a section, and the README lists the
  module. The `slug.time` page says where a date is made from `nowMs()`.
- A date library in userland remains possible: the module is the arithmetic, not
  the whole of what a date library does.

## Migration

None. `slug.time` is unchanged.

## Not decided

- **Time zones.** A named zone needs tzdata, which is a data dependency with its
  own update path, like the vendored C libraries. If wanted it is a clutch of its
  own, `slug-time-zones`, giving an offset for a zone and an instant, which this
  module's `offsetMinutes` already accepts. The host's local offset
  (`localOffsetMinutes`) is a smaller addition, from the operating system, and
  would be native.
- **Pattern formatting** (`format(ms, "DD/MM/YYYY")`). A program that wants it
  builds it from `toParts`, which has the numbers; a pattern language wants
  padding and month names, so it waits for a use. `slug.string` has no padding
  function yet, which a program meets first.
- **Month and year arithmetic** (`addMonths`), where January 31 plus a month has no
  single right answer. Programs add days to the number until there is a decision
  on clamping.
- **The name,** `slug.time.calendar`, against `slug.date` or `slug.time.date`.
- **Durations** as a type or a formatter (`"2h 5m"`). Not part of this record.
- **Leap seconds** are not representable and are not planned.
