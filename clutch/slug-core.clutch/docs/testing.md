# Tests

`slug.test`.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-core.clutch/modules/test.slug).

```text
type Failure = {msg: str, expected: any|nil, actual: any|nil, error: any|nil}
fail = fn(message:str, expected:any|nil = nil, actual:any|nil = nil)
assertEqual = fn(actual:any|nil, expected:any|nil, message:str = "values differ"):nil
assertNotEqual = fn(actual:any|nil, unexpected:any|nil, message:str = "values are equal"):nil
assertTrue = fn(value:any|nil, message:str = "expected true"):nil
assertFalse = fn(value:any|nil, message:str = "expected false"):nil
assertNear = fn(actual:num, expected:num, tolerance:num, message:str = "values are not close"):nil
assertThrows = fn(work:fn, type:str|nil = nil):any|nil
attempt = fn(work:fn):{threw: bool, value: any|nil}
examples = fn(tag:{arguments: list}):list<{arguments: any|nil, expected: any|nil}>
check = fn(function:fn, arguments:any|nil, expected:any|nil):Failure|nil
runTest = fn(function:fn):Failure|nil
```

Assertions throw `test.failure` on failure; `fail` always throws. `assertTrue`
and `assertFalse` compare to the exact boolean. `assertNear` uses absolute
tolerance. `assertThrows` calls a zero-argument function and optionally checks
the thrown value's `type`; it returns the payload. To check that a value of
type `any|nil` is of a type, convert it, `value as {name: str}`: a value
that is not fails the test with a type error. `attempt` catches a thrown
value into `{threw: true, value}` or returns `{threw: false, value}`.

`@test` marks a zero-argument function: throwing or returning `false` fails.
`@testWith([arguments...], expected, ...)` supplies complete input/result pairs.
`examples` reads pairs but does not run them; an odd argument count produces
no examples. Validate that shape in a runner. `check` and `runTest` return
failure records instead of throwing; turn those into a failing test-process
exit. Tags alone do not run tests. See [testing a program](https://sluglang.org/docs/language/testing/).

A failed assertion's `data` is `{expected, actual}`.
