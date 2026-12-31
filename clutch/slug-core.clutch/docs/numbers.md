# Numbers

`slug.math`.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-core.clutch/modules/math.slug).

```text
add = fn(left:num, right:num):num
div = fn(left:num, right:num):num
sqrt = fn(value:num):num
abs = fn(value:num):num
min = fn(left:num, right:num):num
max = fn(left:num, right:num):num

pi
radians = fn(degrees:num):num
degrees = fn(radians:num):num
sin, cos, tan = fn(value:num):num
asin, acos, atan = fn(value:num):num
atan2 = fn(y:num, x:num):num
hypot = fn(x:num, y:num):num
sinh, cosh, tanh = fn(value:num):num
asinh, acosh, atanh = fn(value:num):num
```

`div` truncates the quotient toward zero and preserves exact integer division
for large integers; `/` can produce a fractional quotient. Division by zero,
unrepresentable numeric results, and invalid square roots fail with checked
errors. See the source for each operation's range checks. Invalid operations throw an `Error` of type `math.range` or `math.domain`.

## Trigonometry

Angles are in radians. A library that takes degrees, as `slug.arcade` does for
rotation, needs `degrees` around the result:

```slug ignore
val math = import("slug.math")

val heading = math.degrees(math.atan2(targetY - y, targetX - x))
val vx = math.cos(math.radians(heading)) * speed
val vy = math.sin(math.radians(heading)) * speed
```

`atan2` takes `y` first. Results are floating point, so `sin(pi)` is a very
small number and not exactly 0; compare with a tolerance. The last digits can
differ between platforms.

## Rounding, powers and logarithms

`floor`, `ceil` and `round` give integers, so their results can index a list.
`round` goes away from zero when two integers are as near. `pow` gives an
integer for a whole result up to 2^53. `log` is the natural logarithm, with
`log2` and `log10` beside it.

```slug ignore
val math = import("slug.math")

val column = math.floor(x / 16)
val frequency = 440 * math.pow(2, semitones / 12)
```
