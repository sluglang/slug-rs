# slug-core

Collections, strings, bytes, numbers, JSON and TOML, regular expressions, test assertions, clocks,
seeded random numbers, standard input and error, and stop signals.

| Module | Page |
|---|---|
| `slug.std` | [Collections](collections.md) |
| `slug.string`, `slug.bytes` | [Strings and bytes](strings-and-bytes.md) |
| `slug.math` | [Numbers](numbers.md) |
| `slug.fmt.json` | [JSON](json.md) |
| `slug.fmt.toml` | [TOML](toml.md) |
| `slug.fmt.xml` | [XML](xml.md) |
| `slug.text.regex` | [Regular expressions](text-patterns.md) |
| `slug.test` | [Tests](testing.md) |
| `slug.time`, `slug.time.calendar`, `slug.random` | [Time, dates and seeded randomness](time-and-random.md) |
| `slug.io.stdin` | [Standard input](standard-input.md) |
| `slug.io.stderr` | [Standard error](standard-error.md) |
| `slug.os.signal` | [Signals](signals.md) |

## Example

Run as a source program with the installed runner and core clutch:

```slug
val std = import("slug.std")
val string = import("slug.string")
val test = import("slug.test")

val main = fn() {
    val numbers = std.map(["1", "2", "3"], fn(text:str):num {
        string.toInt(text) ?? 0
    })
    test.assertEqual(std.reduce(numbers, 0, fn(a:num, b:num):num { a + b }), 6)
    test.assertEqual(string.join(["core", "API"], " "), "core API")
    println("core API example passed")
}
```
