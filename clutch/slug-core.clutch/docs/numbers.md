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
```

`div` truncates the quotient toward zero and preserves exact integer division
for large integers; `/` can produce a fractional quotient. Division by zero,
unrepresentable numeric results, and invalid square roots fail with checked
errors. See the source for each operation's range checks. Invalid operations throw an `Error` of type `math.range` or `math.domain`.
