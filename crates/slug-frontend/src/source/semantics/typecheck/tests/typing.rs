//! Typing of declarations, operations, and values.

use super::*;

#[test]
fn a_function_reads_an_annotated_value_declared_after_it_as_its_type() {
    // So a cache a function reads, declared below it, is proven, and a
    // misuse of it is found.
    assert_eq!(
        check_count(
            "val get = fn(k:str):list<num> {\n\
               val c = cache\n\
               if (c != nil) { val v = c[k]; if (v != nil) { return v } }\n\
               []\n\
             }\n\
             task var cache:map<str, list<num>>|nil = nil\n"
        ),
        0
    );
    let error = compile_with_builtins("val f = fn():str { later }\nvar later:num = 1\n")
        .expect_err("a num is not a str");
    assert!(
        error.message.contains("expected str, got num"),
        "{}",
        error.message
    );
}

#[test]
fn a_field_of_an_annotated_var_is_of_its_declared_type() {
    // Not of the literal's that the `var` started from: `{}` is a bare
    // `map`, which a typed reader would check.
    assert_eq!(
        check_count(
            "type D = {m: map<str, list<str>>}\n\
             var d:D = {m: {}}\n\
             val f = fn():map<str, list<str>> {\n\
               val m = d.m\n\
               m\n\
             }\n"
        ),
        0
    );
}

#[test]
fn a_function_is_checked_when_first_needed() {
    // A call before the callee's declaration has its result, and a body
    // reads a value declared after it as its type; each is a `num` here,
    // which a `str` does not accept.
    for source in [
        "val early = fn() { later(1) }\nval later = fn(n:num) { n + 1 }\nval s:str = early()\n",
        "val reads = fn() { LIMIT + 1 }\nval LIMIT = 3\nval s:str = reads()\n",
    ] {
        let error = compile_with_builtins(source).expect_err(source);
        assert!(
            error.message.contains("expected str, got num"),
            "{}",
            error.message
        );
    }
    // A function's own parameter of a module function's name is that
    // parameter, not a call of the function.
    assert_eq!(
        check_count(
            "val reduce = fn<T, A>(vs:list<T>, v:A, f:fn(A, T):A):A match {\n\
               [[], ...] => v\n\
               [[h, ...t], ...] => recur(t, f(v, h), f)\n\
             }\n\
             val f = fn():list<num> { reduce([1, 2], [], fn(acc, x) { acc :+ x }) }\n"
        ),
        // The literal's entry check of `acc`, which the call through `f`
        // enters past.
        1
    );
}

#[test]
fn a_map_of_any_keys_read_by_any_key_gives_its_values() {
    compiles("val m:map<any, str> = {[1]: \"a\"}\nval k:any = 1\nval v:str|nil = m[k]\n");
    refuses(
        "val m:map<any, str> = {[1]: \"a\"}\nval k:any = 1\nval v:num = m[k]\n",
        "expected num, got str|nil",
    );
}

#[test]
fn arguments_before_a_spread_may_fill_the_variadic_parameter() {
    compiles(
        "val log = fn<T>(...values:T):list<T> { values }\n\
         val xs:list<str> = [\"b\"]\nval r:list<str> = log(\"a\", ...xs)\n",
    );
}

#[test]
fn a_list_given_by_name_fills_a_variadic_parameter() {
    compiles(
        "val collect = fn(first:num, ...rest:num):list<num> { rest }\n\
         val r = collect(first = 1, rest = [2, 3])\n",
    );
    refuses(
        "val collect = fn(first:num, ...rest:num):list<num> { rest }\n\
         val r = collect(first = 1, rest = [\"a\"])\n",
        "expected num, got str",
    );
}

#[test]
fn a_function_shadowing_a_builtin_is_not_what_code_before_it_names() {
    // Before the module's `println` is declared, `println` is the
    // builtin, so `original` calls it, as it does when it runs.
    compiles(
        "val original = println\n\
         val println = fn(x:any|nil):nil { original(\"PL:\", x) }\n",
    );
}

#[test]
fn a_placeholder_gives_no_value() {
    compiles("val f = fn():num { ??? }\nval g = fn(x:num):str { if (x > 0) { ??? }\n\"s\" }\n");
}

#[test]
fn closed_record_types_may_be_recursive() {
    // A record's fields may name it, directly or through an alias.
    compiles(
        "type Node = {| value: num, next: Node|nil |}\n\
         val n:Node = {value: 1, next: {value: 2, next: nil}}\n",
    );
    compiles(
        "type Leaf = {| value: num |}\ntype Pair = {| left: Tree, right: Tree |}\n\
         type Tree = Leaf|Pair\n\
         val t:Tree = {left: {value: 1}, right: {value: 2}}\n",
    );
    refuses(
        "type Node = {| value: num, next: Node|nil |}\n\
         val n:Node = {value: 1, next: 5}\n",
        "expected",
    );
}

#[test]
fn a_spread_into_a_variadic_parameter_binds_its_elements() {
    // The spread's element type fills the variadic parameter's, so the
    // generic result is known.
    refuses(
        "val g = fn<T>(x:num, ...p:T):list<T> { p }\n\
         val xs:list<str> = [\"a\"]\nval r:list<num> = g(1, ...xs)\n",
        "generic T was inferred as num",
    );
    compiles(
        "val g = fn<T>(x:num, ...p:T):list<T> { p }\n\
         val xs:list<str> = [\"a\"]\nval r:list<str> = g(1, ...xs)\n",
    );
}

#[test]
fn never_is_the_result_of_a_function_that_does_not_return() {
    compiles(
        "val fail = fn(m:str):never { throw Error(type = \"t\", msg = m) }\n\
         val f = fn(v:num|nil):num {\n    if (v == nil) { fail(\"nil\") }\n    v + 1\n}\n",
    );
    compiles("val l:list<never> = []\n");
    refuses("val f = fn():never { 1 }\n", "expected never, got num");
    refuses(
        "val f = fn(v:num):never { if (v > 0) { throw Error(type = \"t\", msg = \"\") } }\n",
        "expected never",
    );
    refuses("val f = fn():never<num> { 1 }\n", "never");
}

#[test]
fn cfg_gives_its_fallbacks_type_widened_as_a_vars() {
    let error = compile_with_builtins("val n = cfg(\"n\", 1)\nval s:str = n\n")
        .expect_err("a configured num is not a str");
    assert!(
        error.message.contains("expected str, got num"),
        "{}",
        error.message
    );
    // A list literal's length is not the configured list's.
    compile_with_builtins(
        "val words = cfg(\"w\", [\"a\", \"b\"])\nval w:list<str> = words :+ \"c\"\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn a_recur_argument_is_of_its_parameter_type() {
    refuses(
        "val f = fn(n:num):num { if (n > 0) { recur(\"x\") } else { 0 } }\n",
        "expected num, got str",
    );
    // A literal is what its parameter wants of it, so a tagged record
    // is a member of a recursive union, proven, and not checked again.
    let checks = recorded_checks(
        "type E = {node: \"lit\", value: num}|{node: \"call\", callee: E, args: list<E>}\n\
         val go = fn(value:E, n:num):E {\n\
           if (n == 0) { value } else { recur({node: \"call\", callee: value, args: []}, n - 1) }\n\
         }\n",
    );
    assert!(!checks.iter().any(|(line, _, _)| *line == 3), "{checks:?}");
}

#[test]
fn a_string_concatenation_takes_a_value_of_any_type() {
    // Every value has a string form, so `"" + value` needs no narrowing.
    compiles("val show = fn(v:any|nil):str { \"\" + v }\n");
    refuses(
        "val twice = fn(v:any|nil) { v * 2 }\n",
        "this `*` operation uses a value of type any|nil, which must be narrowed first",
    );
}

#[test]
fn an_empty_map_is_a_record_only_of_nilable_fields() {
    refuses(
        "val f = fn(r:{x: num}):num { r.x }\nf({})\n",
        "expected {x: num}, got map: the empty map has no field `x`",
    );
    compiles("val f = fn(r:{x: num|nil}):num|nil { r.x }\nf({})\n");
}

#[test]
fn a_computed_import_names_the_exports_it_uses() {
    refuses(
        "val name = \"slug.\" + \"std\"\nval std = import(name)\n",
        "this import's modules are computed",
    );
    // Its value is of the interface's type.
    refuses(
        "val name = \"slug.\" + \"std\"\nval std = import<{len: fn(str):num}>(name)\nval z:bool = std\n",
        "got {len: fn(str):num}",
    );
    refuses("val std = import<{x: num}>(1)\n", "expected str, got num");
    refuses(
        "val std = import<list<num>>(\"a\" + \"b\")\n",
        "the record type of the exports it uses",
    );
    refuses(
        "val f = fn<T>(n:str):T { import<{x: T}>(n).x }\n",
        "names no type parameter",
    );
    refuses(
        "val std = import<{x: num}>(name = \"a\" + \"b\")\n",
        "positionally",
    );
}

#[test]
fn an_alias_cycle_through_a_list_is_contractive() {
    compile_with_builtins(
        "type Stmt = Block|{node: \"print\", text: str}\n\
         type Block = {node: \"block\", body: list<Stmt>}\n\
         val count = fn(s:Stmt):num {\n\
         match s.node {\n\
         \"block\" => len(s.body)\n\
         _ => 1\n\
         }\n\
         }\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn a_function_serves_with_a_narrower_result_or_wider_parameters() {
    compile_with_builtins("val f:fn(num):any|nil = fn(x:num):str { \"s\" }\n\
         val g:fn(num):num = fn(x:any|nil):num { 1 }\n\
         val handlers:list<[str, fn(num):any|nil]> = [[\"a\", fn(q) { \"s\" }], [\"b\", fn(q) { 1 }]]\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
    let error = compile_with_builtins("val h:fn(any|nil):num = fn(x:num):num { x }\n")
        .expect_err("a function taking only nums cannot take any value");
    assert!(
        error.message.contains("expected fn(any|nil):num"),
        "{}",
        error.message
    );
}

#[test]
fn a_return_leaves_where_it_is_written() {
    // `found` is never `nil`: the case that would give it returns.
    compile_with_builtins("val f = fn(t:str|nil):str {\n val found = match t {\n nil => return \"none\"\n s => s\n }\n found + \"!\"\n}\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn a_call_of_a_function_valued_field_is_of_its_result() {
    let error = compile_with_builtins("type G = {state: fn():num}\nval g:G = {state: fn() { 1 }}\nval mk = fn():G { g }\nval a:str = mk().state()\n",
    )
    .expect_err("state gives a num");
    assert!(
        error.message.contains("expected str, got num"),
        "{}",
        error.message
    );
}

#[test]
fn a_spread_call_of_one_signature_is_of_its_plain_result() {
    let error = compile_with_builtins("val f = fn(...xs:any|nil):num { 1 }\nval args:list<any|nil> = [1]\nval a:str = f(...args)\n",
    )
    .expect_err("f gives a num");
    assert!(
        error.message.contains("expected str, got num"),
        "{}",
        error.message
    );
}

#[test]
fn describe_gives_a_modules_declarations_typed() {
    let error = compile_with_builtins("val d = describe(\"slug.string\")[0]\nval n:num = d.name\n")
        .expect_err("a name is a str");
    assert!(
        error.message.contains("expected num, got str"),
        "{}",
        error.message
    );
}

#[test]
fn a_select_is_of_the_values_its_cases_select_with() {
    let compiles = |body: &str| compile_with_builtins(body);
    for (body, message) in [
        (
            "val [_, c] = chan<num>(1)\nval v:bool = select { recv c }\n",
            "got num|nil",
        ),
        ("val v:bool = select { after 1 }\n", "got nil"),
        (
            "val [_, c] = chan<num>(1)\nval v:bool = select { recv c /> fn(x) { x }\n after 5 /> fn(_) { \"t\" } }\n",
            "got num|str|nil",
        ),
    ] {
        let error = compiles(body).expect_err(body);
        assert!(error.message.contains(message), "{body}: {}", error.message);
    }
}

#[test]
fn a_channels_ends_take_and_give_what_their_types_say() {
    let refused = [
        // A sink takes values of its type only, in a call and in a `select`.
        (
            "val send = fn<T>(c:sink<T>, v:T):nil { select { send c, v } }\nval [s, _] = chan<str>(1)\nsend(s, 1)\n",
            "expected str, got num",
        ),
        (
            "val [s, _] = chan<str>(1)\nselect { send s, 1 }\n",
            "expected str, got num",
        ),
        // A bare sink takes none: what its channel holds is not known.
        (
            "val send = fn<T>(c:sink<T>, v:T):nil { select { send c, v } }\nval put = fn(c:sink) { send(c, 1)\n nil }\n",
            "expected sink<T>, got sink",
        ),
        (
            "val put = fn(c:sink) { select { send c, 1 } }\n",
            "a bare `sink` takes no value",
        ),
        (
            "val send = fn<T>(c:sink<T>, v:T):nil { select { send c, v } }\nval [s, _] = chan<str>(1)\nval v:any|nil = s\nmatch v { d:sink => send(d, 1); _ => nil }\n",
            "expected sink<T>, got sink",
        ),
        // Each end does what it is for.
        (
            "val recv = fn<T>(c:source<T>):T|nil { select { recv c } }\nval [s, _] = chan<str>(1)\nrecv(s)\n",
            "expected source<T>, got sink<str>",
        ),
        (
            "val [_, r] = chan<str>(1)\nselect { send r, \"x\" }\n",
            "a `send` case takes a sink, got source<str>",
        ),
        (
            "val [s, _] = chan<str>(1)\nselect { recv s }\n",
            "a `recv` case takes a source, got sink<str>",
        ),
        // A sink is contravariant: one that takes fewer types is not one that
        // takes more.
        (
            "val [s, _] = chan<str|num>(1)\nval wide:sink<str|num|bool> = s\n",
            "expected sink<bool|num|str>, got sink<num|str>",
        ),
        // A source is covariant.
        (
            "val [_, r] = chan<str|num>(1)\nval narrow:source<str> = r\n",
            "expected source<str>, got source<num|str>",
        ),
        (
            "val c:chan<num> = chan(1)\n",
            "`chan` makes a channel and is not a type",
        ),
    ];
    for (body, message) in refused {
        let error = compile_with_builtins(body).expect_err(body);
        assert!(error.message.contains(message), "{body}: {}", error.message);
    }
    for body in [
        "val [s, r] = chan<str|num>(1)\nval narrow:sink<str> = s\nval wide:source<str|num|bool> = r\n",
        "val [s, r] = chan<num>(1)\nval shut = fn(c:sink) { close(c) }\nshut(s)\nclose(r)\n",
        "val [_, r] = chan<num>(1)\nval v:any|nil = r\nmatch v { d:source => select { recv d }; _ => nil }\n",
    ] {
        compile_with_builtins(body).unwrap_or_else(|error| panic!("{body}: {}", error.message));
    }
}

#[test]
fn a_key_of_a_maps_own_key_type_removes() {
    compile_with_builtins("val remove = fn<K, V>(m:map<K, V>, k:K):map<K, V> { m - k }\n")
        .unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn appending_a_value_a_lists_elements_accept_keeps_their_type() {
    let compiles = |body: &str| compile_with_builtins(body);
    compiles("val xs:list<any|nil> = []\nval v:any|nil = 1\nval ys:list<any|nil> = xs :+ v\n")
        .unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn a_merge_into_a_union_of_records_sets_each_members_field() {
    const TYPES: &str = "type E = {kind: \"a\", by: num, leader: str|nil}|{kind: \"b\", who: str, leader: str|nil}\n";
    let compiles = |body: &str| compile_with_builtins(&format!("{TYPES}{body}"));
    compiles("val f = fn(e:E):E { e + {leader: \"x\"} }\n")
        .unwrap_or_else(|error| panic!("{}", error.message));
    // A field one member lacks is not set on any.
    let error = compiles("val f = fn(e:E):E { e + {who: \"x\"} }\n").expect_err("a has no who");
    assert!(
        error.message.contains("has no field `who`"),
        "{}",
        error.message
    );
}

#[test]
fn a_val_of_a_vars_value_ranges_over_its_keys() {
    // A `val` holding a `var`'s map is no `var`: its keys read values.
    compile_with_builtins(
        "val filter = fn<T>(vs:list<T>, f:fn(T):bool, acc:list<T> = []):list<T> match {\n\
           [[], ...] => acc\n\
           [[h, ...t], ...] if h /> f() => recur(t, f, acc :+ h)\n\
           [[h, ...t], ...] => recur(t, f, acc)\n\
         }\n\
         var things:map<str, list<num>> = {}\n\
         val f = fn():list<str> {\n\
           val now = things\n\
           filter(keys(now), fn(k) { len(now[k]) > 0 })\n\
         }\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn unprovable_spreads_do_not_bypass_argument_binding() {
    let parameters = [
        CallableParameter {
            label: Some("prefix".into()),
            value_type: Type::Str,
            has_default: false,
            variadic: false,
            inferred: false,
        },
        CallableParameter {
            label: Some("values".into()),
            value_type: Type::Generic(0),
            has_default: false,
            variadic: true,
            inferred: false,
        },
    ];
    let actuals = [Type::List(Some(Box::new(Type::Str)))];
    assert!(bind_arguments(&parameters, &[ArgumentShape::Spread], &actuals).is_none());
}

#[test]
fn a_function_with_an_unprovable_parameter_does_not_become_a_bare_fn() {
    let prelude = concat!(
        "type Next = fn(num):num\n",
        "type Request = {method: str, next: Next}\n",
        "val serve = fn(r:Request):str { r.method }\n",
    );
    // A call through a bare `fn` could never enter it.
    let error = compile_with_builtins(&format!(
        "{prelude}val get = fn(handle:fn):num {{ 1 }}\nget(serve)\n"
    ))
    .expect_err("a bare fn cannot be called with the request");
    assert!(
        error
            .message
            .contains("a call through a bare `fn` could not enter it"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("or a type alias of it"),
        "{}",
        error.message
    );
    // Where it is received with its type, or its parameters can be checked,
    // it is accepted.
    compiles(&format!(
        "{prelude}val get = fn(handle:fn(Request):str):num {{ 1 }}\nget(serve)\n"
    ));
    compiles(concat!(
        "val shout = fn(s:str):str { s }\n",
        "val get = fn(handle:fn):num { 1 }\n",
        "get(shout)\n",
    ));
}

#[test]
fn a_function_type_is_written_with_its_parameters_first() {
    compiles(concat!(
        "val inc:fn(num):num = fn(x:num):num { x + 1 }\n",
        "val now:fn():num = fn():num { 1 }\n",
        "val twice:fn(fn(num):num, num):num = fn(f:fn(num):num, x:num):num { f(f(x)) }\n",
        "val a:num = twice(inc, 1)\n",
        "val b:num = now()\n",
        "val any_function:fn = inc\n",
    ));
    // A function type prints as it is written.
    refuses("val f:fn(num):num = 1\n", "expected fn(num):num");
    refuses("val f:fn():str = 1\n", "expected fn():str");
}

#[test]
fn a_function_types_result_takes_the_rest_of_a_union() {
    // `fn(num):num|nil` returns `num|nil`; it is not a function or nil.
    compiles(concat!(
        "val maybe:fn(num):num|nil = fn(x:num):num|nil { nil }\n",
        "val r:num|nil = maybe(1)\n",
    ));
    refuses("val f:fn(num):num|nil = nil\n", "expected fn(num):num|nil");
    // A group makes it the function that is nilable, and prints grouped.
    compiles(concat!(
        "val f:(fn(num):num)|nil = nil\n",
        "val g:(fn(num):num)|nil = fn(x:num):num { x }\n",
    ));
    refuses(
        "val f:(fn(num):num)|nil = 1\n",
        "expected (fn(num):num)|nil",
    );
    // A group is a type wherever one is written.
    compiles("val xs:list<(fn(num):num)|nil> = [nil]\n");
}

#[test]
fn a_function_type_gives_its_result() {
    refuses("val f:fn(num) = 1\n", "a function type gives its result");
    refuses("val f:fn(num) = 1\n", "`:nil`");
}

#[test]
fn a_function_type_may_have_type_parameters_of_its_own() {
    // A record of generic functions: each call infers its own afresh.
    compiles(concat!(
        "type Generator = {pick: fn<T>(list<T>):T, shuffle: fn<T>(list<T>):list<T>}\n",
        "val make = fn():Generator {\n",
        "    {pick: fn<T>(xs:list<T>):T { xs[0] }, shuffle: fn<T>(xs:list<T>):list<T> { xs }}\n",
        "}\n",
        "val g = make()\n",
        "val n:num = g.pick([1, 2])\n",
        "val s:str = g.pick([\"a\"])\n",
        "val ys:list<str> = g.shuffle([\"a\"])\n",
    ));
    refuses(
        concat!(
            "type H = {id: fn<T>(T):T}\n",
            "val h:H = {id: fn<T>(x:T):T { x }}\n",
            "val r:str = h.id(1)\n",
        ),
        "expected str, got num",
    );
    // A parameter of the type, used at two types: the ADR's example.
    compiles(concat!(
        "val both = fn(f: fn<T>(list<T>):T, a:list<num>, b:list<str>):[num, str] { [f(a), f(b)] }\n",
        "val first = fn<T>(xs:list<T>):T { xs[0] }\n",
        "val r:[num, str] = both(first, [1], [\"a\"])\n",
    ));
    // Written wherever a type is, and a group around it.
    compiles(concat!(
        "type Table = {pickers: list<fn<T>(list<T>):T>}\n",
        "val maybe:(fn<T>(T):T)|nil = nil\n",
    ));
}

#[test]
fn a_polymorphic_type_inside_a_generic_function_keeps_the_functions_parameters() {
    compiles(concat!(
        "val call = fn<A>(g:fn<T>(T):T, a:A):A { g(a) }\n",
        "val r:num = call(fn<Q>(q:Q):Q { q }, 5)\n",
    ));
    // Its body may name a parameter of the function around it.
    compiles(concat!(
        "val keep = fn<A>(a:A, g:fn<T>(T, A):T):A {\n",
        "    val n:num = g(1, a)\n",
        "    a\n",
        "}\n",
    ));
    refuses(
        concat!(
            "val keep = fn<A>(a:A, g:fn<T>(T, A):T):A {\n",
            "    g(1, 2)\n",
            "    a\n",
            "}\n",
        ),
        "expected A, got num",
    );
}

#[test]
fn a_polymorphic_type_accepts_only_a_function_of_its_shape() {
    // Not a function of one type, or one whose result is not its parameter.
    for stored in ["fn(x:num):num { x }", "fn<T>(x:T):num { 1 }"] {
        refuses(
            &format!("type H = {{id: fn<T>(T):T}}\nval h:H = {{id: {stored}}}\n"),
            "but must be fn<T>(T):T",
        );
    }
    // A function of a type parameter of the function around it is not
    // generic in its own.
    refuses(
        concat!(
            "val f = fn<A>(a:A):A {\n",
            "    val r:{id: fn<T>(T):T} = {id: fn(x:A):A { a }}\n",
            "    a\n",
            "}\n",
        ),
        "must be fn<T>(T):T",
    );
    // A different name for the same type is the same type.
    compiles(concat!(
        "type A = {f: fn<T>(T):T}\n",
        "type B = {f: fn<U>(U):U}\n",
        "val a:A = {f: fn<V>(v:V):V { v }}\n",
        "val b:B = a\n",
    ));
}

#[test]
fn a_polymorphic_type_may_contain_another() {
    compiles(concat!(
        "type H = {outer: fn<T>(fn<U>(U):U, T):T}\n",
        "val h:H = {outer: fn<T>(f:fn<U>(U):U, t:T):T { f(t) }}\n",
        "val r:num = h.outer(fn<Q>(q:Q):Q { q }, 4)\n",
        "val s:str = h.outer(fn<Q>(q:Q):Q { q }, \"a\")\n",
    ));
}

#[test]
fn a_polymorphic_function_is_a_bare_fn_as_a_declared_one_is() {
    compiles(concat!(
        "type H = {take: fn<T>(list<T>):T}\n",
        "val h:H = {take: fn<T>(x:list<T>):T { x[0] }}\n",
        "val b:fn = h.take\n",
    ));
    // A parameter no check can establish keeps it out, as for any function.
    refuses(
        concat!(
            "type H = {run: fn<T>(fn(num):num, T):T}\n",
            "val h:H = {run: fn<T>(f:fn(num):num, t:T):T { t }}\n",
            "val b:fn = h.run\n",
        ),
        "expected fn, got fn<T>(fn(num):num, T):T",
    );
}

#[test]
fn a_function_types_type_parameters_are_checked() {
    refuses(
        "val f:fn<num>(list<num>):num = 1\n",
        "a type parameter cannot be named `num`",
    );
    refuses(
        "val f:fn<T, T>(T):T = 1\n",
        "type parameter `T` is repeated",
    );
    refuses(
        "val f:fn<T:num>(T):T = 1\n",
        "a type parameter's bound must be a record type, not num",
    );
    // The names are the function's own: one may shadow an enclosing one.
    compiles("val f = fn<T>(t:T, g:fn<T>(T):T):T { t }\n");
}

#[test]
fn a_polymorphic_type_prints_as_it_is_written() {
    refuses("val f:fn<T>(list<T>):T = 1\n", "expected fn<T>(list<T>):T");
    refuses("val f:(fn<T>(T):T)|nil = 1\n", "expected (fn<T>(T):T)|nil");
    refuses(
        "val f:{outer: fn<T>(fn<U>(U):U, T):T} = 1\n",
        "expected {outer: fn<T>(fn<U>(U):U, T):T}",
    );
}

#[test]
fn a_polymorphic_type_in_a_recursive_type_or_a_conversion() {
    // A recursive alias may name itself inside one, and a function that is
    // generic in its own parameter is stored where it is.
    compiles(concat!(
        "type Tree = {value: num, apply: fn<X>(X, Tree):X}\n",
        "val leaf:Tree = {value: 1, apply: fn<X>(x:X, t:Tree):X { x }}\n",
        "val shown:str = leaf.apply(\"s\", leaf)\n",
        "type Forest = {apply: fn<X>(X, list<Forest>):X}\n",
        "val grove:Forest = {apply: fn<X>(x:X, f:list<Forest>):X { x }}\n",
    ));
    // `as` cannot check one: it holds a type parameter.
    refuses(
        "val x = 1 as fn<T>(T):T\n",
        "`as` cannot convert to `fn<T>(T):T`: it holds a type parameter",
    );
}

#[test]
fn a_record_of_generic_functions_made_in_a_generic_function() {
    // The function it gives is of the enclosing type parameter, not generic
    // in its own, whatever the declared result says.
    refuses(
        "val f = fn<A>(a:A):{id: fn<T>(T):T} { {id: fn(x:A):A { a }} }\n",
        "field `id` is fn(A):A, but must be fn<T>(T):T",
    );
    compiles(concat!(
        "val f = fn<A>(a:A):{id: fn<T>(T):T} { {id: fn<T>(x:T):T { x }} }\n",
        "val s:str = f(1).id(\"s\")\n",
    ));
    // One polymorphic type returns another, each call at its own types.
    compiles(concat!(
        "type K = {mk: fn<T>(T):{get: fn<U>(U):[T, U]}}\n",
        "val k:K = {mk: fn<T>(t:T):{get: fn<U>(U):[T, U]} {\n",
        "    {get: fn<U>(u:U):[T, U] { [t, u] }}\n",
        "}}\n",
        "val r:[num, str] = k.mk(1).get(\"s\")\n",
    ));
}

#[test]
fn a_polymorphic_argument_fixes_the_type_parameters_around_it() {
    // `A` is given by the argument after the polymorphic one.
    compiles(concat!(
        "val keep = fn<A>(g:fn<T>(T, A):T, a:A):A { a }\n",
        "val r:num = keep(fn<Q>(q:Q, a:num):Q { q }, 5)\n",
    ));
    refuses(
        concat!(
            "val keep = fn<A>(g:fn<T>(T, A):T, a:A):A { a }\n",
            "keep(fn<Q>(q:Q, a:str):Q { q }, 5)\n",
        ),
        "expected",
    );
}

#[test]
fn a_call_through_a_polymorphic_type_takes_explicit_type_arguments() {
    compiles(concat!(
        "type H = {pick: fn<T>(list<T>):T}\n",
        "val h:H = {pick: fn<T>(xs:list<T>):T { xs[0] }}\n",
        "val n:num = h.pick<num>([1])\n",
        "val m:num = [1] /> h.pick\n",
    ));
    refuses(
        concat!(
            "type H = {pick: fn<T>(list<T>):T}\n",
            "val h:H = {pick: fn<T>(xs:list<T>):T { xs[0] }}\n",
            "h.pick<str>([1])\n",
        ),
        "expected str, got num (generic T was inferred as str)",
    );
}

#[test]
fn a_declared_generic_function_is_refused_where_a_polymorphic_type_is_inside_a_generic_one() {
    // A limitation: the type of a declared generic function does not say
    // which of its type parameters are its own, so inside a generic
    // function, whose own are fixed, it cannot be told from one that uses
    // them. It is refused, never accepted wrongly.
    refuses(
        concat!(
            "val first = fn<T>(xs:list<T>):T { xs[0] }\n",
            "val build = fn<A>(a:A):{pick: fn<T>(list<T>):T} { {pick: first} }\n",
        ),
        "must be fn<T>(list<T>):T",
    );
    // Outside one, it is stored as itself.
    compiles(concat!(
        "val first = fn<T>(xs:list<T>):T { xs[0] }\n",
        "val g:{pick: fn<T>(list<T>):T} = {pick: first}\n",
    ));
}

#[test]
fn a_function_at_least_as_general_is_stored_where_a_polymorphic_type_is() {
    // The expected type's parameters are held opaque, and the function's own
    // are inferred from them.
    compiles(concat!(
        "type R = {rev: fn<U>(list<U>):list<U>}\n",
        "val r:R = {rev: fn<T>(xs:T):T { xs }}\n",
        "val ys:list<num> = r.rev([1, 2])\n",
    ));
    // One with another parameter it does not use is as general.
    compiles(concat!(
        "type G = {id: fn<T>(T):T}\n",
        "val g:G = {id: fn<U, V>(x:U):U { x }}\n",
    ));
    // A polymorphic value is stored where one of its own type is.
    compiles(concat!(
        "type G = {id: fn<T>(T):T}\n",
        "val g:G = {id: fn<T>(x:T):T { x }}\n",
        "val also:G = {id: g.id}\n",
    ));
    // Less general is not: a function of one type, or of the enclosing
    // function's parameter, which is a type like any other.
    refuses(
        "type G = {id: fn<T>(T):T}\nval g:G = {id: fn<T>(x:T):num { 1 }}\n",
        "but must be fn<T>(T):T",
    );
    refuses(
        "val f = fn<A>(a:A):{id: fn<T>(T):T} { {id: fn(x:A):A { a }} }\n",
        "field `id` is fn(A):A, but must be fn<T>(T):T",
    );
}

#[test]
fn a_polymorphic_value_serves_where_a_function_of_one_type_is() {
    compiles(concat!(
        "type Gen = {pick: fn<T>(list<T>):T}\n",
        "val g:Gen = {pick: fn<T>(xs:list<T>):T { xs[0] }}\n",
        "val f:fn(list<str>):str = g.pick\n",
        "val r:{pick: fn(list<num>):num} = g\n",
    ));
    refuses(
        "type G = {id: fn<T>(T):T}\nval g:G = {id: fn<T>(x:T):T { x }}\nval f:fn(num):str = g.id\n",
        "expected fn(num):str, got fn<T>(T):T",
    );
    // As an argument, at the types the arguments before it give: the
    // parameter's, and so the result's.
    compiles(concat!(
        "val mymap = fn<T, U>(vs:list<T>, f:fn(T):U):list<U> { [f(vs[0])] }\n",
        "type Gen = {pick: fn<T>(list<T>):T}\n",
        "val g:Gen = {pick: fn<T>(xs:list<T>):T { xs[0] }}\n",
        "val lists:list<list<num>> = [[1, 2], [3]]\n",
        "val words:list<list<str>> = [[\"a\"], [\"b\"]]\n",
        "val a:list<num> = mymap(lists, g.pick)\n",
        "val b:list<str> = words /> mymap(g.pick)\n",
    ));
}

#[test]
fn a_polymorphic_value_is_a_function_among_the_types_a_function_is() {
    compiles(concat!(
        "type G = {id: fn<T>(T):T}\n",
        "val g:G = {id: fn<T>(x:T):T { x }}\n",
        "val maybe:(fn<T>(T):T)|nil = g.id\n",
        "val anything:any = g.id\n",
        "val list_of:list<fn<T>(T):T> = [g.id]\n",
    ));
    // Its result is a type parameter, which may be nil, so it does not give
    // what `any` excludes.
    refuses(
        concat!(
            "type H = {f: fn<T>(T):any}\n",
            "val h:H = {f: fn<U>(x:U):U { x }}\n",
        ),
        "must be fn<T>(T):any",
    );
}

#[test]
fn a_polymorphic_argument_is_at_the_types_the_other_arguments_and_the_result_give() {
    let prelude = concat!(
        "type G = {id: fn<T>(T):T}\n",
        "val g:G = {id: fn<T>(x:T):T { x }}\n",
    );
    // Before or after the argument that fixes its types.
    compiles(&format!(
        "{prelude}val apply = fn<T, U>(f:fn(T):U, v:T):U {{ f(v) }}\nval r:num = apply(g.id, 1)\n"
    ));
    compiles(&format!(
        "{prelude}val apply = fn<T, U>(v:T, f:fn(T):U):U {{ f(v) }}\nval r:num = apply(1, g.id)\n"
    ));
    // And what it gives is what those types say.
    refuses(
        &format!(
            "{prelude}val apply = fn<T, U>(f:fn(T):U, v:T):U {{ f(v) }}\nval r:str = apply(g.id, 1)\n"
        ),
        "expected str, got num",
    );
}

const SHIFT: &str = concat!(
    "type S = {shift: fn<T:{x: num}>(T):T}\n",
    "val s:S = {shift: fn<T:{x: num}>(p:T):T { p + {x: p.x + 1} }}\n",
);

#[test]
fn a_polymorphic_type_may_bound_its_type_parameters() {
    // A call keeps the caller's type, and the argument must meet the bound.
    compiles(&format!(
        "{SHIFT}val r:{{x: num, y: num}} = s.shift({{x: 1, y: 2}})\n"
    ));
    refuses(
        &format!("{SHIFT}val r = s.shift(5)\n"),
        "does not meet T's bound {x: num}",
    );
    // As one function of one type, at a type that meets it.
    compiles(&format!(
        "{SHIFT}val f:fn({{x: num, y: num}}):{{x: num, y: num}} = s.shift\n"
    ));
    refuses(
        &format!("{SHIFT}val f:fn(num):num = s.shift\n"),
        "expected fn(num):num, got fn<T:{x: num}>(T):T",
    );
    // A bound is part of the type, and a bound that is not a record is not
    // one.
    refuses(
        "type S = {id: fn<T:num>(T):T}\nval s:S = {id: fn<T>(x:T):T { x }}\n",
        "a type parameter's bound must be a record type, not num",
    );
}

#[test]
fn a_function_is_stored_where_a_bounded_type_is_if_it_needs_no_more() {
    // Less asked of the type parameter, or nothing, is as general.
    compiles(concat!(
        "type S = {shift: fn<T:{x: num, y: num}>(T):T}\n",
        "val s:S = {shift: fn<T:{x: num}>(p:T):T { p }}\n",
        "val t:S = {shift: fn<T>(p:T):T { p }}\n",
    ));
    // More asked is not, and fields are invariant: `x` of `num|nil` is not
    // `x` of `num`, either way.
    refuses(
        concat!(
            "type S = {shift: fn<T:{x: num}>(T):T}\n",
            "val s:S = {shift: fn<T:{x: num, y: num}>(p:T):T { p }}\n",
        ),
        "must be fn<T:{x: num}>(T):T",
    );
    refuses(
        concat!(
            "type S = {shift: fn<T:{x: num}>(T):T}\n",
            "val s:S = {shift: fn<T:{x: num|nil}>(p:T):T { p }}\n",
        ),
        "must be fn<T:{x: num}>(T):T",
    );
    refuses(
        concat!(
            "type S = {shift: fn<T:{x: num|nil}>(T):T}\n",
            "val s:S = {shift: fn<T:{x: num}>(p:T):T { p }}\n",
        ),
        "must be fn<T:{x: num|nil}>(T):T",
    );
}

#[test]
fn a_declared_bounded_function_is_a_polymorphic_value() {
    // It cannot be stored where a type promises it less.
    refuses(
        concat!(
            "val shift = fn<T:{x: num}>(p:T):T { p }\n",
            "type G = {id: fn<T>(T):T}\n",
            "val g:G = {id: shift}\n",
        ),
        "must be fn<T>(T):T",
    );
    // It can be an argument, at the type its other arguments give.
    let prelude = concat!(
        "val mymap = fn<T, U>(vs:list<T>, f:fn(T):U):list<U> { [f(vs[0])] }\n",
        "val bump = fn<T:{n: num}>(p:T):T { p + {n: p.n + 1} }\n",
    );
    compiles(&format!(
        "{prelude}val ps:list<{{n: num, tag: str}}> = [{{n: 1, tag: \"a\"}}]\nval out:list<{{n: num, tag: str}}> = mymap(ps, bump)\n"
    ));
    refuses(
        &format!(
            "{prelude}val ps:list<{{tag: str}}> = [{{tag: \"a\"}}]\nval out = mymap(ps, bump)\n"
        ),
        "expected",
    );
    // A recursive one still gives its result from its body.
    compiles(concat!(
        "val count = fn<T:{n: num}>(p:T, k:num) match {\n",
        "    [_, 0] => p\n",
        "    [_, _] => recur(p + {n: p.n + 1}, k - 1)\n",
        "}\n",
        "val r:{n: num, tag: str} = count({n: 0, tag: \"a\"}, 3)\n",
    ));
    // Inside a generic function, the one around keeps its parameter fixed.
    compiles(concat!(
        "val outer = fn<A>(a:A):A {\n",
        "    val inner = fn<T:{n: num}>(p:T, extra:A):T { p }\n",
        "    val r:{n: num} = inner({n: 1}, a)\n",
        "    a\n",
        "}\n",
    ));
}

#[test]
fn an_unannotated_literal_takes_its_parameters_from_a_polymorphic_type() {
    // In a record field, with the type parameter opaque in the body.
    compiles(concat!(
        "type Gen = {pick: fn<T>(list<T>):T}\n",
        "val g:Gen = {pick: fn(xs) { xs[0] }}\n",
        "val a:num = g.pick([1])\n",
        "val b:str = g.pick([\"a\"])\n",
    ));
    // As an argument, as a result, in a list, and inside a generic function.
    compiles(concat!(
        "val apply = fn(f:fn<T>(list<T>):T, a:list<num>):num { f(a) }\n",
        "val r:num = apply(fn(l) { l[0] }, [7])\n",
        "val mk = fn():fn<T>(list<T>):T { fn(xs) { xs[0] } }\n",
        "val many:list<fn<T>(list<T>):T> = [fn(xs) { xs[0] }]\n",
        "val outer = fn<A>(a:A, xs:list<A>):A {\n",
        "    val h:{pick: fn<T>(list<T>):T} = {pick: fn(ys) { ys[0] }}\n",
        "    h.pick(xs)\n",
        "}\n",
    ));
    // A bound says what the parameter has.
    compiles(concat!(
        "type S = {shift: fn<T:{x: num}>(T):T}\n",
        "val s:S = {shift: fn(p) { p + {x: p.x + 1} }}\n",
        "val r:{x: num, y: num} = s.shift({x: 1, y: 2})\n",
    ));
    // The parameter is opaque: its body can do nothing with it that holds of
    // no type, and what it gives must be of the type's result.
    refuses(
        "type Gen = {pick: fn<T>(list<T>):T}\nval g:Gen = {pick: fn(xs) { xs[0] + 1 }}\n",
        "operator `+` does not accept T and num",
    );
    refuses(
        "type Gen = {pick: fn<T>(list<T>):T}\nval g:Gen = {pick: fn(xs) { 1 }}\n",
        "must be fn<T>(list<T>):T",
    );
    refuses(
        "type Gen = {pick: fn<T>(list<T>):T}\nval g:Gen = {pick: fn(xs) { xs }}\n",
        "must be fn<T>(list<T>):T",
    );
}

#[test]
fn a_mismatch_names_the_call_that_ended_a_nil_test() {
    const DECLARED: &str = "var count:num|nil = 1\n\
        var other:num|nil = 1\n\
        val reset = fn():nil { count = nil }\n\
        val add = fn(n:num):num { n + 1 }\n\
        val same = fn(n:num|nil):num|nil { n }\n\
        val check = fn():bool { reset()\n true }\n\
        val pair = fn(a:num|nil, b:num|nil):nil { nil }\n\
        val second = fn(a:num|nil, b:num):nil { nil }\n";
    let message = |body: &str| {
        compile_with_builtins(&format!("{DECLARED}{body}"))
            .expect_err("the program is refused")
            .message
    };
    // An argument, an operand, a result from a block or a `return`, a call in
    // one branch, and a call made in a nursery's task.
    for body in [
        "val f = fn() { if (count != nil) { reset()\n add(count) } }\n",
        "val f = fn() { if (count != nil) { reset()\n count + 1 } }\n",
        "val f = fn():num { if (count == nil) { return 0 }\n reset()\n count }\n",
        "val f = fn():num { if (count == nil) { return 0 }\n reset()\n return count }\n",
        "val f = fn(b:bool) { if (count != nil) { if (b) { reset() }\n add(count) } }\n",
        "val f = fn() { if (count != nil) { nursery { spawn reset() }\n add(count) } }\n",
    ] {
        let message = message(body);
        assert!(
            message.contains("`count` no longer holds, since the call at"),
            "{body}: {message}"
        );
    }
    // A wait, during which a task spawned before the test assigns.
    let waited = message(
        "val [tx, ch] = chan()\n\
         val f = fn() { nursery { spawn reset()\n\
         if (count != nil) { select { recv ch /> fn(v) { v } }\n add(count) } } }\n",
    );
    assert!(waited.contains("another task may assign it"), "{waited}");
    // Nothing is said where no test was ended, an assignment came since, the
    // test is over anyway, or what is refused may be something else.
    for body in [
        "val f = fn() { add(count) }\n",
        "val f = fn() { if (count != nil) { reset()\n count = nil\n add(count) } }\n",
        "val f = fn() { if (count != nil) { reset() }\n add(count) }\n",
        "val f = fn() { val ok = count != nil && check()\n add(count) }\n",
        "val f = fn() { if (count != nil) { reset()\n add(same(count)) } }\n",
        "val f = fn() { if (count != nil) { reset()\n pair(count, \"x\") } }\n",
        "val f = fn() { if (count != nil) { reset()\n second(count, other) } }\n",
    ] {
        let message = message(body);
        assert!(!message.contains("no longer holds"), "{body}: {message}");
    }
}

#[test]
fn a_function_declared_over_a_function_value_is_refused() {
    const TWICE: &str = "val twice = fn(n:num):num { n * 2 }\n";
    // The value read by name or out of a record, and, at a module's top level,
    // a function declared before it.
    for body in [
        "val g = twice\nval a = g(2)\nval g = fn(s:str):str { s }\n",
        "val r = {g: twice}\nval {g} = r\nval g = fn(s:str):str { s }\n",
        "val g = twice\nforeign g = fn(s:str)\n",
        "val g = fn(s:str):str { s }\nval g = twice\n",
    ] {
        let error = compile_with_builtins(&format!("{TWICE}{body}"))
            .expect_err("the declaration would replace the value");
        assert_eq!(error.code, SourceErrorCode::DuplicateName, "{body}");
    }
    // Functions declared under one name are still overloads, and inside a
    // function a value declared over one replaces it.
    for body in [
        "val g = fn(n:num):num { n }\nval g = fn(s:str):str { s }\nval a = g(1)\nval b = g(\"a\")\n",
        "val f = fn() {\n val g = fn(s:str):str { s }\n val g = twice\n g(1)\n }\n",
    ] {
        compile_with_builtins(&format!("{TWICE}{body}")).expect(body);
    }
}
