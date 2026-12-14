# Collections

`slug.std` works on lists and maps.

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-core.clutch/modules/std.slug).

```text
get = fn<K, V>(m:map<K, V>, k:K):V|nil
hasKey = fn<K, V>(m:map<K, V>, k:K):bool
must = fn<T>(value:T|nil, message:str = "expected a value, got nil"):T
put = fn<K, V>(m:map<K, V>, k:K, v:V):map<K, V>
remove = fn<K, V>(m:map<K, V>, k:K):map<K, V>
map = fn<T, U>(vs:list<T>, f:fn<U, T>, acc:list<U> = []):list<U>
each = fn<T>(vs:list<T>, f:fn<any|nil, T>):nil
filter = fn<T>(vs:list<T>, f:fn<bool, T>, acc:list<T> = []):list<T>
reduce = fn<T, A>(vs:list<T>, v:A, f:fn<A, A, T>):A
flatMap = fn<T>(vs:list<T>, f:fn<any|nil, T>):list<any|nil>
compact = fn<T>(xs:list<T|nil>, acc:list<T> = []):list<T>
find = fn<T>(xs:list<T>, f:fn<bool, T>):T|nil
contains = fn(xs:list<any|nil>, v:any|nil):bool
sort = fn<T>(xs:list<T>, less:fn<bool, T, T>):list<T>
any = fn<T>(xs:list<T>, f:fn<bool, T>):bool
all = fn<T>(xs:list<T>, f:fn<bool, T>):bool
range = fn(start:num, end:num):list<num>
range = fn(end:num):list<num>
times = fn(n:num, f:fn<any|nil, num>):nil
```

Collection changes produce new values. `map` collects callback results; `each`
discards them. `reduce` calls `f(accumulator, element)` in list order. `flatMap`
concatenates returned lists and treats a scalar as one element. `compact`
removes `nil`. `find` returns the first matching element or `nil`.
`any([], predicate)` is false; `all([], predicate)` is true.
`hasKey(m, k)` tests key presence, including keys whose value is `nil`, using
normal map key equality. Invalid keys fail as they do for map indexing.
`sort(xs, less)` preserves the element type and returns a stable sorted copy.
`must(value)` returns a value known to be present as its non-`nil` type, and
throws an `Error` of type `must` when it is `nil`.
`less(a, b)` is true when `a` comes before `b`; use `fn(a, b) { a < b }` for
ascending order. It must define a strict weak ordering; elements for which
neither comes before the other keep their original order. Inconsistent
comparators are not detected and have unspecified output order. Callback errors
propagate; empty and singleton lists do not call the comparator.
`range(end)` starts at zero; both ranges exclude `end` and are empty if the
end is no greater than the start. Use integer bounds for ranges and `times`.

The module also exports a result enum and extraction helpers:

```text
enum Result<T, E> { Ok { value: T }; Error { error: E } }
or = fn<T, E>(result:Result<T, E>, fallback:T):T
orElse = fn<T, E>(result:Result<T, E>, recover:fn<T, E>):T
orThrow = fn<T, E>(result:Result<T, E>, toError:fn<any, E>):T
```

`or` uses an already-evaluated fallback on error; `orElse` calls its recovery
function only on error; `orThrow` throws the converted error. These helpers
consume a `Result`, not a thrown exception. Many existing APIs still throw or
return `nil`; check each API rather than assuming it returns `Result`.
