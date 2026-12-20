# Pipelines

Guide, not normative: how to write Slug with `/>`. The operator itself is
defined in the [Language Specification](language-specification.md#expressions-and-operators).

## Write data flowing left to right

`x /> f(y)` is `f(x, y)`. Slug's library functions take the value they work on
first, so a sequence of steps reads in the order it runs:

```slug
val {map, filter, reduce} = import("slug.std")

val total = [1, 2, 3, 4]
  /> filter(fn(n) { n % 2 == 0 })
  /> map(fn(n) { n * 10 })
  /> reduce(0, fn(sum, n) { sum + n })
```

Prefer this to nesting the same calls, `reduce(map(filter(xs, ...), ...), 0,
...)`, which reads from the inside out. A single step is a plain call: `len(xs)`
needs no pipeline. Use one when there are two steps or more, or when the first
value is the interesting one.

## Convert at the edge

A value often arrives in the wrong type for the next step. The conversion is
a step:

```slug
val string = import("slug.string")

val page = asset("page.mustache") /> string.fromBytes()
val title = 0x"68656c6c6f" /> string.fromBytes() /> string.upper()
```

`asset(name)` is `bytes`, as file and network reads are, and `fromBytes` gives
the `str` that a template or a parser wants. Write it as the next step, not as a
call around the first.

## Branch with `match`, finish with a default

A `match` on the right of a pipeline takes the value as its subject, and the
case it selects continues the pipeline:

```slug
val first = [1, 2, 3]
  /> match { [head, ...] => head; _ => nil }
```

For a `Result`, `or` ends the pipeline with a default:
`read(path) /> or(defaults)`.

## Use a function on the right, not a lambda

`x /> f` and `x /> f()` call a named function. A pipeline step that needs an
anonymous function is a sign the step wants a name:

```slug
val double = fn(n) { n * 2 }
val result = 10 /> double
```

## Designing functions for pipelines

A module's functions are used in chains, so design them to be chained:

- **The subject comes first.** The value a function works on is its first
  parameter, and the settings follow: `split(text, separator)`, `get(url,
  options)`, `post(url, body, options)`. `text /> split(" ")` then reads as the
  step it is. A function that takes the subject last, or in the middle, cannot
  be a step.
- **Return what the next step takes.** A function that converts, parses or
  fetches returns a value its natural next step accepts, not a wrapper the
  caller must unpack first. Where a result can fail, return a `Result`, which
  `or` and `match` end cleanly.
- **Give optional settings a trailing options record,** with defaults, so a
  step with none is `x /> f()` and one with some is `x /> f({limit: 10})`.
  Add to the record later without breaking a caller.
- **Name each function for the step,** a verb or a conversion: `fromBytes`,
  `parse`, `filter`. A function for each variant of an action, as `get` and
  `post`, is clearer in a chain than one function with a mode argument.
- **Keep the same shape across a module.** If most functions take a list
  first, a function that takes it second is a trap.

Check a new function by writing a three-step chain with it. If the chain does
not read in order, the signature is the problem.

## When not to

- Keep an expression with side effects out of the middle of a chain; bind the
  intermediate value with `val` and give it a name.
- Do not pipe into a call whose first argument is not the value, such as
  `println(label, value)`. Pass it as an argument.
