# slug-random-secure

Unpredictable random numbers and tokens from the operating system.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-random-secure.clutch/modules/secure.slug).

```text
bytes = fn(count:num):bytes
token = fn(size:num = 16):str
seed = fn():num
```

Draws from the operating system's cryptographically secure generator
(`arc4random_buf` on macOS, `getrandom` on Linux, `BCryptGenRandom` on
Windows), for values no one should be able to guess or repeat: session
tokens, ids, and fresh seeds. It cannot be seeded or replayed; use
`slug.random` for dice, maps, and anything that must come out the same
again.

```slug
val secure = import("slug.random.secure")

secure.token()                                   // 32 hex digits
val dice = import("slug.random").generator(secure.seed())
```

`bytes` takes 1 through 256. `token(size)` gives twice `size` hex digits and
`seed` a 32-bit unsigned integer. Failures throw `random.range` or `random.os`.
