# slug-core

Collections, strings, bytes, numbers, JSON and TOML, test assertions, clocks,
seeded random numbers, standard input, and stop signals.

| Module | Page |
|---|---|
| `slug.std` | [Collections](collections.md) |
| `slug.string`, `slug.bytes` | [Strings and bytes](strings-and-bytes.md) |
| `slug.math` | [Numbers](numbers.md) |
| `slug.fmt.json`, `slug.fmt.toml` | [JSON and TOML](json-and-toml.md) |
| `slug.test` | [Tests](testing.md) |
| `slug.time`, `slug.random` | [Time and seeded randomness](time-and-random.md) |
| `slug.io.stdin` | [Standard input](standard-input.md) |
| `slug.os.signal` | [Signals](signals.md) |

## Example

Run as a source program with the installed runner and core clutch:

```slug
val std = import("slug.std")
val string = import("slug.string")
val json = import("slug.fmt.json")
val test = import("slug.test")

val main = fn() {
    val numbers = std.map(["1", "2", "3"], fn(text:str):num {
        string.toInt(text) ?? 0
    })
    test.assertEqual(std.reduce(numbers, 0, fn(a:num, b:num):num { a + b }), 6)
    match json.parseStrict('{"name":"Slug"}') {
        fields:map => test.assertEqual(fields["name"], "Slug")
        _ => test.fail("expected a JSON object")
    }
    println("core API example passed")
}
```
