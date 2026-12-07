# Declared functions fit function types through their signatures

## Status

Accepted on 2026-12-06. Needed by [computed imports are checked against an
interface](2026-12-06-interface-checked-computed-imports.md), whose
conformance rule is this one.

## Context

A declared function's binding keeps its signatures: its type parameters,
which parameters have defaults, and whether the last is a rest parameter. A
call uses all of them, inferring type arguments and filling defaults. A
function named as a value has only its flattened function type, so the
checker rejected two programs whose functions fit:

```slug
val ident = fn<T>(x:T):T { x }
val h: fn<num, num> = ident        // expected fn<num, num>, found fn<T0, T0>

val inc = fn(x:num, step:num = 1):num { x + step }
val k: fn<num, num> = inc          // found fn<num, num, num>
```

`apply(map)`, for `slug.std`'s generic `map` with its defaulted `acc`, failed
the same way, and so would every generic or defaulted export an interface
import names.

## Decision

A name or module member bound to a declared function, used where a function
type is expected, has that type when one of its signatures fits it. A
signature fits `fn<R, P1, ..., Pn>` when a call of it with positional
arguments of types `P1` to `Pn`, where a result of type `R` is wanted, is well
typed and gives an `R`:

- its type parameters are inferred from `P1` to `Pn` and `R`, as a call infers
  them, and each must be determined;
- each `Pi` conforms to the parameter it binds, so parameters stay
  contravariant;
- a trailing parameter with a default may be left out, as a call may leave it
  out, and a rest parameter binds what is left;
- the result, with the inferred type arguments, conforms to `R`.

A function type is expected where `expect_down` already passes an expected
type: an annotated declaration, a call's argument for a parameter of
function type, when the callee has one signature and the parameter's type
does not depend on its type parameters, a field of a record literal or an
element of a list literal, a branch of an `if` or `match`, and a function's
result. A union with function members, as `fn<num, num>|nil`, is tried
member by member.

A declaration that fits only through the function's signatures is called as
its annotation says: `val k: fn<num, num> = inc` takes one argument.

The value is unchanged: the function itself, not a wrapper or an
instantiation. Type parameters are erased at run time, and a function fills
its own defaults, so a call through the value with fewer arguments binds them
as a direct call does.

Only declared functions are generic. A parameter or variable of function type
holds a value of one function type, and a `T` inside a generic function's
body is that function's type parameter, not a fresh one: such a value fits a
function type by assignability alone, as before.

Overload sets are left out: a name bound to several signatures fits only
through its flattened type, as before. Selecting a member statically is a
separate change, which could also let the VM's run-time selection by type
go.

## Consequences

- `val h: fn<num, num> = ident`, `apply(map)`, and
  `{map: map}` as a `{map: fn<list<num>, list<num>, fn<num, num>>}` are well
  typed.
- An interface import's conformance check is this rule, applied to each
  export the interface names.
- No `Type` change: the signatures already live on bindings. No VM change.
- A call through such a value checks its result, against `R`, unless
  something proves it, as for any call through a function value.

## Migration

None. Programs that compiled before mean the same; some that were rejected
now compile.
