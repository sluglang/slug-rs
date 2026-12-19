# Time and seeded randomness

## `slug.time`

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-core.clutch/modules/time.slug).

```text
nowMs = fn():num
monotonicMs = fn():num
sleepMs = fn(milliseconds:num):nil
```

`nowMs()` reads the wall clock, for timestamps a person or another system
will read: when a session started, when a row was written. `monotonicMs()`
reads a clock that never goes back, for measuring how long something took
or whether a deadline has passed; the wall clock can jump when it is set,
so a duration measured on it can come out wrong, even negative.

```slug
val time = import("slug.time")

val start = time.monotonicMs()
work()
println("took ", time.monotonicMs() - start, " ms")
```

Both are whole milliseconds. Waiting goes through the scheduler: `sleepMs`
parks only the task that calls it, while the program's other tasks run.

`sleepMs` takes non-negative whole milliseconds.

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
