use super::{
    generics::{
        ArgumentShape, InstantiatedCandidate, bind_arguments, instantiate_candidate, more_specific,
    },
    *,
};
use crate::source::{
    ast::{Parameter, Prefix, TypeAnnotation},
    environment::{CallableParameter, CallableSignature},
    semantic::ResourceIdentity,
};

fn span() -> SourceSpan {
    SourceSpan::new("test.slug", 1, 1)
}

fn test_end() -> crate::source::SourcePosition {
    crate::source::SourcePosition { line: 1, column: 2 }
}

fn name(name: &str) -> Expr {
    Expr::new(ExprKind::Name(name.into()), span(), test_end())
}

fn parameter(name: &str) -> Parameter {
    Parameter {
        name: name.into(),
        discard: false,
        tags: Vec::new(),
        annotation: None,
        default: None,
        variadic: false,
    }
}

fn analyzed_signatures(source: &str) -> HashMap<String, CallableSignature> {
    let tokens = super::super::Lexer::new("test.slug", source)
        .tokens()
        .expect("source lexes");
    let expressions = super::super::Parser::new(tokens)
        .parse()
        .expect("source parses");
    analyze_with_imports(&expressions, ImportSnapshots::new(), None)
        .expect("source analyzes")
        .snapshot
        .exports
        .into_iter()
        .map(|(name, binding)| {
            let signature = binding
                .callables
                .into_iter()
                .next()
                .expect("exported function has one signature");
            (name, signature)
        })
        .collect()
}

/// The runtime checks the checker records for `source`, by line: each
/// as its line, its place, and its expected type.
fn recorded_checks(source: &str) -> Vec<(u32, CheckPlace, String)> {
    let tokens = super::super::Lexer::new("test.slug", source)
        .tokens()
        .expect("source lexes");
    let expressions = super::super::Parser::new(tokens)
        .parse()
        .expect("source parses");
    let mut checks = analyze_with_imports(&expressions, ImportSnapshots::new(), None)
        .expect("source analyzes")
        .boundary_checks
        .into_iter()
        .flat_map(|(span, checks)| {
            checks
                .into_iter()
                .map(move |check| (span.line, check.place, check.expected.to_string()))
        })
        .collect::<Vec<_>>();
    checks.sort_by(|left, right| format!("{left:?}").cmp(&format!("{right:?}")));
    checks
}

#[test]
fn only_a_value_the_checker_could_not_prove_is_checked_at_an_annotation() {
    let checks = recorded_checks(
        "val dynamic = fn(x) { x }\n\
         val literal:num = 1\n\
         val unknown:num = dynamic(2)\n\
         val numbers:list<num> = [1, 2]\n\
         val unknowns:list<num> = dynamic([1])\n\
         var count:num = 0\n\
         count = dynamic(3)\n\
         count = 4\n",
    );
    assert_eq!(
        checks,
        vec![
            (3, CheckPlace::Binding(Some("unknown".into())), "num".into()),
            (
                5,
                CheckPlace::Binding(Some("unknowns".into())),
                "list<num>".into()
            ),
            (7, CheckPlace::Assignment("count".into()), "num".into()),
        ]
    );
}

#[test]
fn a_function_checks_its_parameters_on_entry_and_an_unproven_result() {
    let checks = recorded_checks(
        "val dynamic = fn(x) { x }\n\
         val annotated = fn(n:num, rest) { n }\n\
         val inferred = fn(v) { v / 10 }\n\
         val unproven = fn(x):str { dynamic(x) }\n\
         val proven = fn(x):str { \"s\" }\n\
         val identity = fn<T>(x:T):T { x }\n\
         val early = fn(x):num { if (x == nil) { return dynamic(x) }\n 0 }\n",
    );
    let parameter = |name: &str, inferred| CheckPlace::Parameter {
        name: name.into(),
        index: 0,
        inferred,
    };
    assert_eq!(
        checks,
        vec![
            (2, parameter("n", false), "num".into()),
            (3, parameter("v", true), "num".into()),
            (4, CheckPlace::Result, "str".into()),
            (7, CheckPlace::Result, "num".into()),
        ]
    );
}

#[test]
fn a_recur_checks_only_the_arguments_the_checker_cannot_prove() {
    // `out :+ i` is a `list<num>` from a `list<num>` and a number; the
    // dynamic one is checked where the `recur` is, as it re-enters past
    // the entry checks.
    let checks = recorded_checks(
        "val dynamic = fn(x) { x }\n\
         val build = fn(i:num, out:list<num>) { if (i == 0) { out } else { recur(i - 1, out :+ i) } }\n\
         val loose = fn(i:num, out:list<num>) { if (i == 0) { out } else { recur(i - 1, dynamic(out)) } }\n",
    );
    let parameter = |name: &str, index| CheckPlace::Parameter {
        name: name.into(),
        index,
        inferred: false,
    };
    assert_eq!(
        checks,
        vec![
            (2, parameter("i", 0), "num".into()),
            (2, parameter("out", 1), "list<num>".into()),
            (3, parameter("i", 0), "num".into()),
            (3, parameter("out", 1), "list<num>".into()),
            (3, parameter("out", 1), "list<num>".into()),
        ]
    );
}

/// How many annotation checks `source` compiles to.
fn check_count(source: &str) -> usize {
    let program =
        compile_with_builtins(source).unwrap_or_else(|error| panic!("{source}: {}", error.message));
    (0..program.chunk_count())
        .map(|index| {
            program
                .chunk(index)
                .expect("existing chunk")
                .code
                .iter()
                .filter(|instruction| instruction.opcode == slug_vm::PackedOpcode::CheckFailed)
                .count()
        })
        .sum::<usize>()
}

#[test]
fn literals_take_the_tuple_types_expected_of_their_elements() {
    // A list literal where a list of tuples is expected, one appended or
    // prepended to one, a map or record literal's values where a map of
    // tuples is, and a tuple field's replacement in a copy, are those
    // tuples; so none needs a check.
    for source in [
        "val a:list<[num, num]> = [[1, 2]]\n",
        "val f = fn():list<[num, str]> { [[1, \"a\"], [2, \"b\"]] }\n",
        "val xs:list<[num, str]> = []\nval ys:list<[num, str]> = xs :+ [1, \"a\"]\n",
        "val xs:list<[num, num]> = []\nval ys:list<[num, num]> = [1, 2] +: xs\n",
        "val m:map<str, [num, num]> = {}\nval k = \"a\"\n\
         val n:map<str, [num, num]> = m + {[k]: [1, 2]}\n",
        "val k = \"a\"\nval n:map<str, [num, num]> = {[k]: [1, 2]}\n",
        "val m:map<str, [num, num]> = {a: [1, 2]}\n",
        "type P = {at: [num, num]|nil, n: num}\nval p:P = {n: 1}\nval q:P = p + {at: [1, 2]}\n",
        // An empty literal after `??` is one of the kind before it.
        "val pick = fn():list<num>|nil { nil }\nval xs:list<num> = pick() ?? []\n",
        "val pick = fn():map<str, num>|nil { nil }\nval m:map<str, num> = pick() ?? {}\n",
    ] {
        assert_eq!(check_count(source), 0, "{source}");
    }
    // A literal of another length is no such tuple.
    for source in [
        "val a:list<[num, num]> = [[1, 2, 3]]\n",
        "val m:map<str, [num, num]> = {a: [1]}\n",
        "val pick = fn():list<num>|nil { nil }\nval xs:list<num> = pick() ?? {}\n",
    ] {
        assert!(compile_with_builtins(source).is_err(), "{source}");
    }
}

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
fn a_fold_from_an_empty_start_is_of_what_its_function_makes() {
    // `reduce`'s accumulator, from `[]` or `{}`, is what the literal
    // makes of it, so a typed result needs no check.
    const REDUCE: &str = "val reduce = fn<T, A>(vs:list<T>, v:A, f:fn<A, A, T>):A match {\n\
          [[], ...] => v\n\
          [[h, ...t], ...] => recur(t, f(v, h), f)\n\
        }\n";
    let fold = |start: &str, body: &str, result: &str| {
        format!(
            "{REDUCE}val f = fn():{result} {{ reduce([1, 2], {start}, fn(acc, x) {{ {body} }}) }}\n"
        )
    };
    assert_eq!(check_count(&fold("[]", "acc :+ x", "list<num>")), 0);
    assert_eq!(
        check_count(&fold("{}", "acc + {[\"k\" + x]: x}", "map<str, num>")),
        0
    );
    // The type it infers holds where it is used.
    let error = compile_with_builtins(&format!(
        "{REDUCE}val r = reduce([1, 2], [], fn(acc, x) {{ acc :+ x }})\nval s:str = r\n"
    ))
    .expect_err("a list<num> is not a str");
    assert!(error.message.contains("got list<num>"), "{}", error.message);
    // A literal that does not keep what it first makes leaves the start
    // a bare list, as before.
    assert!(
        compile_with_builtins(&fold(
            "[]",
            "if (x > 1) { [\"s\"] } else { acc :+ x }",
            "list"
        ),)
        .is_ok()
    );
}

#[test]
fn a_function_literal_gives_the_tuple_its_call_expects() {
    // A literal whose result the call's other arguments determine, as a
    // fold's tuple accumulator, makes that tuple of a list literal.
    compile_with_builtins(
        "val reduce = fn<T, A>(vs:list<T>, v:A, f:fn<A, A, T>):A match {\n\
           [[], ...] => v\n\
           [[h, ...t], ...] => recur(t, f(v, h), f)\n\
         }\n\
         val start:[num, num] = [0, 0]\n\
         val r:[num, num] = reduce([1, 2], start, fn(acc, x) { [acc[0] + x, acc[1] + 1] })\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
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
            "val reduce = fn<T, A>(vs:list<T>, v:A, f:fn<A, A, T>):A match {\n\
               [[], ...] => v\n\
               [[h, ...t], ...] => recur(t, f(v, h), f)\n\
             }\n\
             val f = fn():list<num> { reduce([1, 2], [], fn(acc, x) { acc :+ x }) }\n"
        ),
        0
    );
}

#[test]
fn an_annotated_var_keeps_the_tuples_its_annotation_names() {
    // Only an unannotated `var` from a tuple literal holds a list.
    compile_with_builtins(
        "var c:map<str, list<[str, num]>> = {}\n\
         val get = fn(k:str):list<[str, num]> { c[k] ?? [] }\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn a_generic_narrows_a_value_of_any_type_by_its_callers_check() {
    // `any|nil` given back as `T` is checked where the call instantiates
    // `T`; any other type must be `T`.
    let narrowing = "type P = {name: str}\n\
         val assertType = fn<T>(value:any|nil):T { value }\n\
         val p = assertType<P>({name: \"a\"})\n\
         val s:str = p.name\n";
    assert!(check_count(narrowing) > 0);
    assert!(compile_with_builtins("val f = fn<T>(value:num):T { value }\n").is_err());
}

#[test]
fn a_string_literal_takes_the_literal_type_expected_of_it() {
    // Where a literal type is expected, a string literal is one: in a
    // declaration, an argument, a tuple's element, a record's field, a
    // union's member, and a literal's result; none needs a check.
    for source in [
        "val m:\"GET\"|\"POST\" = \"GET\"\n",
        "val t:[\"buy\", num] = [\"buy\", 2]\n",
        "type Act = [\"buy\", num]|[\"sell\", str]\n\
         val acts:list<Act> = [[\"buy\", 1], [\"sell\", \"a\"]]\n",
        "type Item = {kind: \"potion\", type: num}|{kind: \"gold\", amount: num}\n\
         val i:Item = {kind: \"gold\", amount: 3}\n",
        // A result's `match` cases end in records of the union's members.
        "type Item = {kind: \"potion\", type: num}|{kind: \"gold\", amount: num}\n\
         val make = fn():Item { match 1 { 1 => {kind: \"gold\", amount: 3}\n _ => {kind: \"potion\", type: 0} } }\n",
    ] {
        assert_eq!(check_count(source), 0, "{source}");
    }
    // An argument takes its parameter's literal type, and a literal type
    // takes part in operations as a `str`.
    for source in [
        "val f = fn(m:\"a\"|\"b\"):num { len(m) }\nval n:num = f(\"a\")\n",
        "type M = \"GET\"|\"POST\"\nval f = fn(m:M):str { m + \"!\" }\nval s = f(\"GET\")\n",
    ] {
        compile_with_builtins(source).unwrap_or_else(|error| panic!("{source}: {}", error.message));
    }
    // Elsewhere a string is a `str`, which a literal type does not
    // accept, and another literal is not one the type lists.
    for (source, message) in [
        (
            "val m:\"GET\"|\"POST\" = \"PUT\"\n",
            "expected \"GET\"|\"POST\", got str",
        ),
        (
            "val k = \"potion\"\nval p:{kind: \"potion\"} = {kind: k}\n",
            "a string is of a literal type only where it is written as that literal",
        ),
        (
            "type Item = {kind: \"potion\", type: num}|{kind: \"gold\", amount: num}\n\
             val i:Item = {kind: \"gold\", type: 3}\n",
            "got {kind: str, type: num}",
        ),
    ] {
        let error = compile_with_builtins(source).expect_err(source);
        assert!(error.message.contains(message), "{}", error.message);
    }
}

#[test]
fn a_union_of_records_or_tuples_narrows_by_its_tag() {
    const TYPES: &str = "type Potion = {kind: \"potion\", type: num}\n\
        type Gold = {kind: \"gold\", amount: num}\n\
        type Item = Potion|Gold\n\
        type Act = [\"buy\", num]|[\"sell\", str]\n";
    let compiles = |body: &str| compile_with_builtins(&format!("{TYPES}{body}"));
    // Each is a `num` where narrowed, which a `str` result rejects; a
    // narrowed member's fields are its own.
    for body in [
        "val f = fn(i:Item):str { if (i.kind == \"potion\") { i.type } else { \"\" } }\n",
        "val f = fn(i:Item):str { if (i.kind != \"potion\") { i.amount } else { \"\" } }\n",
        "val f = fn(i:Item):str { match i.kind { \"potion\" => \"\"\n _ => i.amount } }\n",
        "val f = fn(i:Item):str { match i { {kind: \"potion\", type: t} => t\n _ => \"\" } }\n",
        "val f = fn(a:Act):str { if (a[0] == \"buy\") { a[1] } else { \"\" } }\n",
        "val f = fn(a:Act):str { match a { [\"buy\", n] => n\n _ => \"\" } }\n",
    ] {
        let error = compiles(body).expect_err(body);
        assert!(
            error.message.contains("got num"),
            "{body}: {}",
            error.message
        );
    }
    // A match over every tag is exhaustive; one that misses a tag is not,
    // and a tag no member has is unreachable.
    compiles(
        "val f = fn(i:Item):num { match i.kind { \"potion\" => i.type\n \"gold\" => i.amount } }\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
    let missing = compiles("val f = fn(i:Item):num { match i.kind { \"potion\" => 1 } }\n")
        .expect_err("gold is not covered");
    assert!(
        missing.message.contains("missing \"gold\""),
        "{}",
        missing.message
    );
    let unreachable = compiles(
        "val f = fn(i:Item):num { match i.kind { \"potion\" => 1\n \"gold\" => 2\n \"food\" => 3 } }\n",
    )
    .expect_err("food is no tag");
    assert!(
        unreachable.message.contains("unreachable"),
        "{}",
        unreachable.message
    );
    // A `str` is matched as before.
    compiles("val f = fn(s:str):num { match s { \"a\" => 1\n _ => 2 } }\n")
        .unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn a_match_over_a_tagged_union_is_exhaustive_by_its_patterns() {
    const TYPES: &str = "type Item = {kind: \"potion\", type: num}|{kind: \"gold\", amount: num}\n\
        type Act = [\"buy\", num]|[\"sell\", str]\n";
    let compiles = |body: &str| compile_with_builtins(&format!("{TYPES}{body}"));
    for body in [
        "val f = fn(a:Act):num { match a { [\"buy\", n] => n\n [\"sell\", s] => len(s) } }\n",
        "val f = fn(i:Item):num { match i { {kind: \"potion\", type: t} => t\n {kind: \"gold\", amount} => amount } }\n",
        // A pattern with another constraint covers nothing alone.
        "val f = fn(i:Item):num { match i { {kind: \"potion\", type: 0} => 0\n _ => 1 } }\n",
    ] {
        compiles(body).unwrap_or_else(|error| panic!("{body}: {}", error.message));
    }
    for (body, message) in [
        (
            "val f = fn(a:Act):num { match a { [\"buy\", n] => n } }\n",
            "missing [\"sell\", str]",
        ),
        (
            "val f = fn(i:Item):num { match i { {kind: \"potion\", type: t} => t } }\n",
            "missing {amount: num, kind: \"gold\"}",
        ),
        (
            "val f = fn(i:Item):num { match i { {kind: \"potion\", type: t} => t\n {kind: \"gold\", amount} => amount\n _ => 9 } }\n",
            "unreachable",
        ),
    ] {
        let error = compiles(body).expect_err(body);
        assert!(error.message.contains(message), "{body}: {}", error.message);
    }
}

#[test]
fn as_converts_with_a_check_where_it_is_written() {
    let checks = recorded_checks("val v:any|nil = 1\nval n = v as num\nval m:num = 1 as num\n");
    // The unproven value is checked as the conversion; the proven one is
    // not checked at all.
    assert!(
        checks.iter().any(|(line, place, expected)| *line == 2
            && matches!(place, CheckPlace::Conversion)
            && expected == "num"),
        "{checks:?}"
    );
    assert!(!checks.iter().any(|(line, _, _)| *line == 3), "{checks:?}");
    // It binds tighter than binary operators: `1 + v as num` adds a num.
    compile_with_builtins("val v:any|nil = 1\nval n:num = 1 + v as num\n")
        .unwrap_or_else(|error| panic!("{}", error.message));
    let error = compile_with_builtins("val v:any|nil = 1\nval s:str = v as num\n")
        .expect_err("a num is not a str");
    assert!(
        error.message.contains("expected str, got num"),
        "{}",
        error.message
    );
}

/// A function's code past the checks of its annotated parameters, each
/// `GetLocal, CheckKinds, Pop` for a kind, or `GetLocal, MatchCase,
/// Jump, CheckFailed, Pop` for a type of parts, which a test of its body
/// looks past.
fn without_entry_checks(mut opcodes: Vec<slug_vm::PackedOpcode>) -> Vec<slug_vm::PackedOpcode> {
    use slug_vm::PackedOpcode::{CheckFailed, CheckKinds, GetLocal, Jump, MatchCase, Pop};
    loop {
        if opcodes.starts_with(&[GetLocal, CheckKinds, Pop]) {
            opcodes.drain(..3);
        } else if opcodes.starts_with(&[GetLocal, MatchCase, Jump, CheckFailed, Pop]) {
            opcodes.drain(..5);
        } else {
            return opcodes;
        }
    }
}

/// `source` compiled as the desktop host compiles it, with its builtin
/// contract's names and types, as `len`'s.
fn compile_with_builtins(source: &str) -> Result<slug_vm::Program, SourceError> {
    let contract = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../lib/slug/builtin.slug"
    ));
    super::super::compile_with_resolver(
        "test.slug",
        source,
        None,
        |name| {
            if name != "slug.builtin" {
                return Err(format!("no module `{name}` here"));
            }
            super::super::compile_with_resolver(
                "<slug.builtin>",
                contract,
                Some("slug.builtin"),
                |_| Err("the builtin contract imports nothing".into()),
                super::super::no_assets,
            )
            .map(|compiled| compiled.snapshot)
            .map_err(|error| error.message)
        },
        super::super::no_assets,
    )
    .map(|compiled| compiled.program)
}

fn compiles(source: &str) {
    compile_with_builtins(source).unwrap_or_else(|error| panic!("{}", error.message));
}

fn refuses(source: &str, message: &str) {
    let error = compile_with_builtins(source).expect_err(message);
    assert!(error.message.contains(message), "{}", error.message);
}

#[test]
fn list_and_tuple_patterns_establish_coverage() {
    let unreachable = "earlier cases match every value it does";
    // `[]` and `[h, ...t]` cover a list, so a case after them cannot match.
    refuses(
        "val f = fn(xs:list<num>):num { match xs { [] => 0; [h, ...t] => h; [_, ...] => 1 } }\n",
        unreachable,
    );
    // Bindings of each element cover a tuple.
    refuses(
        "val f = fn(p:[num, str]):num { match p { [n, _] => n; [_, _] => 0 } }\n",
        unreachable,
    );
    // Literal cases of each value cover a tuple of booleans.
    refuses(
        concat!(
            "val f = fn(p:[bool, bool]):num { match p { [true, true] => 1; ",
            "[true, false] => 2; [false, _] => 3; [_, _] => 4 } }\n",
        ),
        unreachable,
    );
    // Map patterns covering each field cover a record type.
    refuses(
        "val f = fn(p:{x: bool}):num { match p { {x: true} => 1; {x: false} => 2; _ => 3 } }\n",
        unreachable,
    );
    // Cases that leave values uncovered leave a later case reachable.
    compiles(
        "val f = fn(p:[bool, bool]):num { match p { [true, true] => 1; [false, _] => 3; _ => 4 } }\n",
    );
    compiles("val f = fn(xs:list<num>):num { match xs { [] => 0; [h] => h; _ => 2 } }\n");
    // A value of any type may be of each type a case names.
    compiles(
        "val f = fn(v:any|nil):num { match v { nil => 0; s:str => 1; b:bool => 2; _ => 3 } }\n",
    );
    // A map pattern never covers a map, whose keys may be absent.
    compiles("val f = fn(m:map<str, num>):num { match m { {a: a} => a; _ => 0 } }\n");
    // A type parameter's lists are covered as any list is.
    refuses(
        "val f = fn<T>(xs:list<T>):num { match xs { [] => 0; [h, ...t] => 1; _ => 2 } }\n",
        unreachable,
    );
}

#[test]
fn every_match_must_be_exhaustive() {
    let gap = "non-exhaustive match: no case matches some values of";
    // Of a list, a map, a record, or a value of any type, as of a `str`.
    refuses(
        "val f = fn(xs:list<num>):num { match xs { [a, b] => a } }\n",
        gap,
    );
    refuses(
        "val f = fn(m:map<str, num>):num { match m { {a: a} => a } }\n",
        gap,
    );
    refuses(
        "val f = fn(p:{x: num}):num { match p { {x: 0} => 0 } }\n",
        gap,
    );
    refuses(
        "val f = fn(v:any|nil):num { match v { {type: t:str} => 1 } }\n",
        gap,
    );
    // `_ => nil` says the rest gives `nil`.
    compiles("val f = fn(v:any|nil) { match v { {type: t:str} => t; _ => nil } }\n");
    compiles("val f = fn(xs:list<num>):num { match xs { [] => 0; [h, ...t] => h } }\n");
    // A list literal subject is as long as it is written.
    compiles("val n = match [1, 3] { [h, 2] => h; [l, r] => l + r }\n");
    compiles("val e = fn() match { [] => \"empty\" }\n");
    // A subjectless match takes the type of the value piped to it.
    compiles("val first = [1, 2] /> match { [h, ...] => h; [] => 0 }\n");
    refuses("val first = [1, 2] /> match { [h, ...] => h }\n", gap);
}

#[test]
fn a_non_exhaustive_match_suggests_a_last_case_giving_nil() {
    let error = compile_with_builtins("val f = fn(xs:list<num>) { match xs { [a] => a } }\n")
        .expect_err("not exhaustive");
    assert!(
        error.suggestions().iter().any(|suggestion| suggestion
            .edits
            .iter()
            .any(|edit| edit.text == "; _ => nil")),
        "{error:?}"
    );
}

#[test]
fn a_field_of_a_union_of_a_map_and_a_struct_is_any_members() {
    compiles(
        "val Point = struct { x:num }\n\
         val get = fn(m:map<str, str>|struct<Point>):num|str|nil { m.x }\n",
    );
    refuses(
        "val Point = struct { x:num }\n\
         val get = fn(m:map<str, str>|struct<Point>):num { m.x }\n",
        "expected num",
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
fn empty_and_rest_only_map_patterns_cover_as_they_match() {
    // `{...}` matches every map; `{}` only an empty one.
    compiles(
        "val f = fn(m:map<str, num>):str { match m { {} => \"empty\"; {...} => \"some\" } }\n",
    );
    refuses(
        "val f = fn(m:map<str, num>):str { match m { {} => \"empty\" } }\n",
        "non-exhaustive match",
    );
    compiles("val f = fn(r:{a: num}):str { match r { {} => \"empty\"; {a} => \"a\" } }\n");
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
fn struct_types_may_be_recursive() {
    // A schema's fields may name it, directly or through an alias.
    compiles(
        "val Node = struct { value:num, next:struct<Node>|nil }\n\
         val n = Node { value: 1, next: Node { value: 2, next: nil } }\n",
    );
    compiles(
        "val Leaf = struct { value:num }\nval Pair = struct { left:Tree, right:Tree }\n\
         type Tree = struct<Leaf>|struct<Pair>\n\
         val t:Tree = Pair { left: Leaf { value: 1 }, right: Leaf { value: 2 } }\n",
    );
    refuses(
        "val Node = struct { value:num, next:struct<Node>|nil }\n\
         val n = Node { value: 1, next: 5 }\n",
        "expected struct<Node>|nil, got num",
    );
}

#[test]
fn field_patterns_cover_a_struct() {
    // A struct has every field its schema declares, so a pattern of its
    // fields under its type covers it.
    compiles(
        "val Num = struct { value:num }\nval Var = struct { name:str }\n\
         type Node = struct<Num>|struct<Var>\n\
         val f = fn(n:Node):num { match n { {value}: struct<Num> => value; {name}: struct<Var> => len(name) } }\n",
    );
    refuses(
        "val Num = struct { value:num }\nval Var = struct { name:str }\n\
         type Node = struct<Num>|struct<Var>\n\
         val f = fn(n:Node):num { match n { {value: 0}: struct<Num> => 0; {name}: struct<Var> => len(name) } }\n",
        "non-exhaustive match",
    );
}

#[test]
fn an_assigned_list_literal_is_the_tuple_its_variable_takes() {
    compiles("var t:[num, num]|nil = nil\nt = [1, 2]\n");
    compiles("var t:[num, str] = [0, \"\"]\nval f = fn() { t = [1, \"a\"] }\n");
    refuses(
        "var t:[num, num] = [0, 0]\nt = [1, 2, 3]\n",
        "expected [num, num]",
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
        "val fail = fn(m:str):never { throw Error { type: \"t\", msg: m } }\n\
         val f = fn(v:num|nil):num {\n    if (v == nil) { fail(\"nil\") }\n    v + 1\n}\n",
    );
    compiles("val l:list<never> = []\n");
    refuses("val f = fn():never { 1 }\n", "expected never, got num");
    refuses(
        "val f = fn(v:num):never { if (v > 0) { throw Error { type: \"t\", msg: \"\" } } }\n",
        "expected never",
    );
    refuses("val f = fn():never<num> { 1 }\n", "never");
}

#[test]
fn coverage_of_many_columns_takes_no_exponential_time() {
    // Without the default matrix, checking a wildcard over 24 booleans
    // tries each of their 2^24 combinations.
    let parameters = (0..24)
        .map(|index| format!("p{index}:bool"))
        .collect::<Vec<_>>()
        .join(", ");
    compiles(&format!(
        "val f = fn({parameters}):num match {{ [true, ...] => 1; [_, true, ...] => 2; _ => 3 }}\n"
    ));
}

#[test]
fn structural_coverage_makes_a_closed_match_exhaustive() {
    // A tagged tuple union covered by list patterns of each tag.
    compiles(concat!(
        "type Act = [\"buy\", num]|[\"sell\", str]\n",
        "val f = fn(a:Act):num { match a { [\"buy\", n] => n; [\"sell\", _] => 0 } }\n",
    ));
}

#[test]
fn a_bounded_type_parameter_keeps_the_callers_record_type() {
    compiles(concat!(
        "val shift = fn<T:{x: num}>(p:T):T { p + {x: p.x + 1} }\n",
        "type Place = {name: str, x: num}\n",
        "val home:Place = {name: \"home\", x: 1}\n",
        "val name:str = shift(home).name\n",
        // A literal's field types are widened: `T` is `{x: num, y: num}`.
        "val moved = shift({x: 1, y: 2})\n",
        "val x:num = moved.x\n",
    ));
}

#[test]
fn a_type_argument_must_meet_its_bound_exactly() {
    let bound = "does not meet T's bound {x: num}";
    refuses(
        concat!(
            "val shift = fn<T:{x: num}>(p:T):T { p + {x: p.x + 1} }\n",
            "val r = shift({y: 1})\n"
        ),
        bound,
    );
    // A bound field is invariant: an `x` of `0` would not stay one.
    refuses(
        concat!(
            "val shift = fn<T:{x: num}>(p:T):T { p + {x: p.x + 1} }\n",
            "val z:{x: 0} = {x: 0}\nval r = shift(z)\n"
        ),
        bound,
    );
    refuses(
        concat!(
            "val shift = fn<T:{x: num}>(p:T):T { p + {x: p.x + 1} }\n",
            "val s:{x: str} = {x: \"a\"}\nval r = shift(s)\n"
        ),
        bound,
    );
}

#[test]
fn a_bounded_value_has_only_its_bounds_fields() {
    refuses(
        "val f = fn<T:{x: num}>(p:T):num { p.y }\n",
        "known only by its bound",
    );
    refuses(
        "val f = fn<T:{x: num}>(p:T):T { p + {y: 1} }\n",
        "whose bound {x: num} does not list it",
    );
    refuses(
        "val f = fn<T:{x: num}>(p:T):T { p + {x: \"s\"} }\n",
        "but its bound gives it num",
    );
    // A `T` serves where its bound does.
    compiles("val g = fn(q:{x: num}):num { q.x }\nval f = fn<T:{x: num}>(p:T):num { g(p) }\n");
}

#[test]
fn a_bound_is_a_record_type_of_no_type_parameter() {
    refuses("val f = fn<T:num>(p:T):T { p }\n", "must be a record type");
    refuses("val f = fn<T, U:{x: T}>(p:U):U { p }\n", "T");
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
fn a_value_of_any_type_says_how_to_narrow_it() {
    refuses(
        "val v:any|nil = 1\nval n:num = v\n",
        "expected num, got any|nil; a value of any type is narrowed first",
    );
}

#[test]
fn an_argument_of_any_type_is_narrowed_first() {
    // As a binding is, so a parameter is a guarantee, not a check.
    refuses(
        "val f = fn(n:num):num { n }\nval v:any|nil = 1\nf(v)\n",
        "expected num, got any|nil; a value of any type is narrowed first",
    );
    // A type argument inferred from one is `any`, as is what it gives.
    refuses(
        "val id = fn<T>(x:T):T { x }\nval v:any = 1\nval n:num = id(v)\n",
        "expected num, got any; a value of any type is narrowed first",
    );
}

#[test]
fn a_declaration_from_an_empty_literal_names_its_element_type() {
    // Nothing after `[]` gives `rows` an element type, so `rows[0]`
    // would have none.
    refuses(
        "val f = fn():num {\n  var rows = []\n  rows = rows :+ 1\n  rows[0]\n}\n",
        "`rows` starts as an empty list, which gives it no element type",
    );
    compiles("val f = fn():num {\n  var rows:list<num> = []\n  rows = rows :+ 1\n  rows[0]\n}\n");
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
fn a_generic_mismatch_names_the_type_parameter_nothing_determined() {
    refuses(
        "val first = fn<T>(xs:list<T>):T|nil { xs[0] }\nval v:any|nil = [1]\nfirst(v)\n",
        "expected list<T>, got any|nil; a value of any type is narrowed first: match it by \
         its type, or convert it with `as`, as `value as list<num>`",
    );
}

#[test]
fn a_generic_call_that_leaves_its_result_open_is_where_the_type_is_lost() {
    let open = "nothing in this call of `chan` determines its type parameter `T`";
    refuses("val c = chan(1)\n", open);
    // Not the binding the result reaches, nor a callee given it.
    refuses(
        "val first = fn<T>(c:chan<T>):T|nil { nil }\nval v = first(chan(1))\nval n:num|nil = v\n",
        open,
    );
    compiles("val c = chan<num>(1)\nval d:chan<str> = chan(1)\n");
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
fn a_read_of_an_unannotated_field_asks_for_its_annotation() {
    refuses(
        "val P = struct { name }\nval p = P { name: 1 }\nval n:num = p.name\n",
        "field `name` has no type: its schema declares it with neither an annotation nor a \
         default",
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
fn a_computed_import_is_a_map_of_any_value() {
    refuses(
        "val name = \"slug.\" + \"std\"\nval std = import(name)\nval z:bool = std\n",
        "got map<str, any|nil>",
    );
    refuses("val std = import(1)\n", "expected str, got num");
}

#[test]
fn a_bare_kind_case_binds_the_subjects_own_type() {
    // `l` is the subject's `list<V>`, not a list of anything, even
    // through a recursive type.
    refuses(
        "type V = nil|num|list<V>\n\
         val f = fn(v:V):bool {\n\
         match v {\n\
         l:list => l\n\
         _ => false\n\
         }\n\
         }\n",
        "list<V>",
    );
}

#[test]
fn a_bare_kind_case_leaves_the_other_members() {
    compile_with_builtins(
        "val f = fn(v:list<num>|{name: str}):str {\n\
         match v {\n\
         l:list => \"list\"\n\
         r => r.name\n\
         }\n\
         }\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn a_record_pattern_binds_its_fields_types() {
    let error = compile_with_builtins(
        "val f = fn(v:num|{kind: \"a\", xs: list<str>}|{kind: \"b\"}):bool {\n\
         match v {\n\
         {kind: \"a\", xs: xs} => xs\n\
         _ => false\n\
         }\n\
         }\n",
    )
    .expect_err("xs is a list<str>");
    assert!(error.message.contains("list<str>"), "{}", error.message);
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
    compile_with_builtins("val f:fn<any|nil, num> = fn(x:num):str { \"s\" }\n\
         val g:fn<num, num> = fn(x:any|nil):num { 1 }\n\
         val handlers:list<[str, fn<any|nil, num>]> = [[\"a\", fn(q) { \"s\" }], [\"b\", fn(q) { 1 }]]\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
    let error = compile_with_builtins("val h:fn<num, any|nil> = fn(x:num):num { x }\n")
        .expect_err("a function taking only nums cannot take any value");
    assert!(
        error.message.contains("expected fn<num, any|nil>"),
        "{}",
        error.message
    );
}

#[test]
fn only_std_filter_narrows_by_its_predicate() {
    // A function of `filter`'s type may give what its predicate fails, as
    // this one does, so a local `filter` narrows nothing.
    let error = compile_with_builtins(
        "val filter = fn<T>(xs:list<T>, keep:fn<bool, T>):list<T> { xs }\n\
         val events:list<{kind: \"war\"}|{kind: \"rose\"}> = [{kind: \"rose\"}]\n\
         val wars:list<{kind: \"war\"}> = filter(events, fn(a) { a.kind == \"war\" })\n",
    )
    .expect_err("a local filter does not narrow");
    assert!(
        error.message.contains("expected list<{kind: \"war\"}>"),
        "{}",
        error.message
    );
}

#[test]
fn a_literal_key_reads_a_typed_maps_value() {
    // The read is typed, not left unknown by the literal's member.
    let error = compile_with_builtins("val m:map<str, num> = {a: 1}\nval s:str = m[\"a\"]\n")
        .expect_err("a num is not a str");
    assert!(
        error.message.contains("expected str, got num"),
        "{}",
        error.message
    );
}

#[test]
fn as_of_a_type_parameter_leaves_its_check_to_the_caller() {
    let checks = recorded_checks(
        "val rowsOf = fn<T>(data:any|nil):list<T> { data as list<T> }\n\
         val one = fn<T>(data:any|nil):T { data as T }\n\
         val rows:list<{id: num}> = rowsOf([{id: 1}])\n\
         val n:num = one(1)\n",
    );
    for line in [3, 4] {
        assert!(
            checks
                .iter()
                .any(|(at, place, _)| *at == line && matches!(place, CheckPlace::CallResult)),
            "line {line}: {checks:?}"
        );
    }
}

#[test]
fn a_return_leaves_where_it_is_written() {
    // `found` is never `nil`: the case that would give it returns.
    compile_with_builtins("val f = fn(t:str|nil):str {\n val found = match t {\n nil => return \"none\"\n s => s\n }\n found + \"!\"\n}\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn a_union_of_map_literals_merges_member_by_member() {
    compile_with_builtins("type I = {type: str, from: num|nil, to: num|nil}\n\
         val f = fn(at:bool):I {\n val location = if (at) { {from: 1, to: 2} } else { {} }\n location + {type: \"x\"}\n}\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn a_call_of_a_function_valued_field_is_of_its_result() {
    let error = compile_with_builtins("type G = {state: fn<num>}\nval g:G = {state: fn() { 1 }}\nval mk = fn():G { g }\nval a:str = mk().state()\n",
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
fn a_typed_binding_inside_a_pattern_binds_its_type() {
    let compiles = |body: &str| compile_with_builtins(body);
    compiles(
        "val f = fn(r:[bool, str|nil]):str { match r {\n [true, c: str] => c\n _ => \"\"\n} }\n\
         val g = fn(m:map<str, any|nil>):num { match m {\n {n: n: num} => n + 1\n _ => 0\n} }\n\
         val [first: num, second] = [5, \"x\"]\n\
         val n:num = first\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
    let error = compiles(
        "val f = fn(r:[bool, str|nil]):num { match r {\n [true, c: str] => c\n _ => 0\n} }\n",
    )
    .expect_err("c is a str");
    assert!(error.message.contains("got num|str"), "{}", error.message);
}

#[test]
fn a_whole_number_is_a_literal_type_that_tags_a_union() {
    const REPLY: &str = "type Reply = [0, str]|[1]|[2, num, str]\n";
    let compiles = |body: &str| compile_with_builtins(body);
    compiles(&format!(
        "{REPLY}val read = fn(r:Reply):str {{ match r {{\n [0, line] => line\n [1] => \"end\"\n [2, errno, msg] => msg + errno\n}} }}\n\
         val tag = fn(r:Reply):str {{ match r[0] {{\n 0 => \"a\"\n 1 => \"b\"\n 2 => \"c\"\n}} }}\n\
         val code:0|1 = 1\n"
    ))
    .unwrap_or_else(|error| panic!("{}", error.message));
    for (body, message) in [
        (
            "val read = fn(r:Reply):str { match r {\n [0, line] => line\n} }\n",
            "missing",
        ),
        ("val c:0 = 1\n", "expected 0, got num"),
    ] {
        let error = compiles(&format!("{REPLY}{body}")).expect_err(body);
        assert!(error.message.contains(message), "{body}: {}", error.message);
    }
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
            "val c:chan<num> = chan(1)\nval v:bool = select { recv c }\n",
            "got num|nil",
        ),
        ("val v:bool = select { after 1 }\n", "got nil"),
        (
            "val c:chan<num> = chan(1)\nval v:bool = select { recv c /> fn(x) { x }\n after 5 /> fn(_) { \"t\" } }\n",
            "got num|str|nil",
        ),
    ] {
        let error = compiles(body).expect_err(body);
        assert!(error.message.contains(message), "{body}: {}", error.message);
    }
}

#[test]
fn an_inner_function_names_its_enclosing_functions_type_parameters() {
    let compiles = |body: &str| compile_with_builtins(body);
    compiles(
        "val first = fn<T>(xs:list<T>):T|nil {\n\
           val go = fn(i:num, ys:list<T>):T|nil { if (i < len(ys)) { ys[i] } else { nil } }\n\
           go(0, xs)\n\
         }\n\
         val n:num|nil = first([1, 2])\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
    // There `T` is the enclosing function's, fixed: not one to infer.
    let error = compiles("val f = fn<T>(x:T):T {\n val g = fn(y:T):T { y }\n g(1)\n}\n")
        .expect_err("1 is not a T");
    assert!(
        error.message.contains("expected T, got num"),
        "{}",
        error.message
    );
}

#[test]
fn a_key_of_a_maps_own_key_type_removes() {
    compile_with_builtins("val remove = fn<K, V>(m:map<K, V>, k:K):map<K, V> { m - k }\n")
        .unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn a_generic_result_made_by_an_unproven_generic_call_is_checked_by_its_caller() {
    // `rowsOf` returns `cast`'s result, which nothing in it could test:
    // its own caller checks it, as it would `cast`'s.
    let source = "val cast = fn<U>(v:any|nil):U { v }\n\
         val rowsOf = fn<T>(data:any|nil):list<T> { cast(data) }\n\
         val rows:list<{id: num}> = rowsOf([{id: \"x\"}])\n";
    let checks = recorded_checks(source);
    assert!(
        checks.iter().any(|(line, place, expected)| *line == 3
            && matches!(place, CheckPlace::CallResult)
            && expected == "list<{id: num}>"),
        "{checks:?}"
    );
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
fn a_matchs_last_tag_case_narrows_to_the_one_member_left() {
    // The earlier cases leave one member, which is not a union.
    let source = "type D = {kind: \"deed\", deed: \"slew\", what: str}|{kind: \"deed\", deed: \"weakened\", against: num}\n\
         val f = fn(e:D):str {\n\
           match e.deed {\n\
             \"slew\" => e.what\n\
             \"weakened\" => { val x:bool = e.against\n \"\" }\n\
           }\n\
         }\n";
    let error = compile_with_builtins(source).expect_err("against is a num");
    assert!(
        error.message.contains("expected bool, got num"),
        "{}",
        error.message
    );
}

#[test]
fn an_expected_type_reaches_the_calls_and_literals_that_make_a_value() {
    // A declared result's record field made by a call gives the call its
    // result, and so the function literal given to it its tuple.
    let source = "val map = fn<T, U>(vs:list<T>, f:fn<U, T>, acc:list<U> = []):list<U> match {\n\
           [[], ...] => acc\n\
           [[h, ...t], ...] => recur(t, f, acc :+ f(h))\n\
         }\n\
         type Act = [\"buy\", num]|[\"sell\", str]\n\
         type Menu = {entries: list<{key: str, act: Act}>}\n\
         val menu = fn():Menu {\n\
           {entries: map([1, 2], fn(i) { {key: \"k\", act: [\"buy\", i]} })}\n\
         }\n";
    compile_with_builtins(source).unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn a_val_of_a_vars_value_ranges_over_its_keys() {
    // A `val` holding a `var`'s map is no `var`: its keys read values.
    compile_with_builtins(
        "val filter = fn<T>(vs:list<T>, f:fn<bool, T>, acc:list<T> = []):list<T> match {\n\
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
fn a_checked_assignment_leaves_the_var_of_its_declared_type() {
    // The first assignment is checked; the copy after it is proven, so
    // only one check is made.
    let checks = recorded_checks(
        "type W = {n: num, s: list<str>}\n\
         var w:W = {n: 0, s: [\"a\"]}\n\
         val dyn = fn(x) { x }\n\
         val tick = fn() {\n\
           w = w + {s: dyn([\"x\"])}\n\
           w = w + {n: w.n + 1}\n\
         }\n",
    );
    let assignments = checks
        .iter()
        .filter(|(_, place, _)| matches!(place, CheckPlace::Assignment(_)))
        .map(|(line, _, _)| *line)
        .collect::<Vec<_>>();
    assert_eq!(assignments, vec![5]);
}

#[test]
fn a_call_checks_its_unproven_arguments_where_it_is() {
    // `f(1, m.k)` proves `1` and not `m.k`, a field `m`'s type does not
    // list, which the checker could not type: the call checks `m.k`
    // against `str`, at line 3, before it enters past `f`'s own checks.
    let checks = recorded_checks(
        "val f = fn(n:num, s:str):str { s }\n\
         val g = fn(m:{a: num}) {\n\
           f(1, m.k)\n\
         }\n",
    );
    assert!(checks.contains(&(
        3,
        CheckPlace::Parameter {
            name: "s".into(),
            index: 1,
            inferred: false,
        },
        "str".to_string(),
    )));
    assert!(
        !checks.iter().any(|(line, place, _)| *line == 3
            && matches!(place, CheckPlace::Parameter { index: 0, .. }))
    );
}

#[test]
fn a_generic_call_takes_a_recursive_type() {
    // Solving `V` to a recursive type once looked for functions in it by
    // unfolding it without end.
    recorded_checks(
        "type T = num|map<str, T>\n\
         val g = fn<V>(m:V):V { m }\n\
         val f = fn(m:T) { g(m) }\n",
    );
}

#[test]
fn forward_calls_destructuring_and_empty_literals_are_proven() {
    // `later` is declared after the call, `[v, j]` destructures a tuple,
    // and `[[], i]` holds an empty list where a `list<num>` is expected:
    // the checker proves each, so nothing is checked when it runs.
    let checks = recorded_checks(
        "val first = fn(i:num):[list<num>, num] {\n\
           val [v, j] = later(i)\n\
           if (j > 0) { [v, j] } else { [[], i] }\n\
         }\n\
         val later = fn(i:num):[list<num>, num] { [[i], i - 1] }\n",
    );
    let parameter = |name: &str, line| {
        (
            line,
            CheckPlace::Parameter {
                name: name.into(),
                index: 0,
                inferred: false,
            },
            "num".to_string(),
        )
    };
    assert_eq!(checks, vec![parameter("i", 1), parameter("i", 5)]);
}

#[test]
fn a_call_through_a_function_value_checks_its_result() {
    let checks = recorded_checks(
        "val apply = fn(f:fn<str, num>) { f(1) }\n\
         val each = fn<T>(f:fn<T, num>) { f(1) }\n",
    );
    assert_eq!(
        checks,
        vec![
            (1, CheckPlace::CallResult, "str".into()),
            (
                1,
                CheckPlace::Parameter {
                    name: "f".into(),
                    index: 0,
                    inferred: false
                },
                "fn<str, num>".into()
            ),
            (
                2,
                CheckPlace::Parameter {
                    name: "f".into(),
                    index: 0,
                    inferred: false
                },
                "fn<T0, num>".into()
            ),
        ]
    );
}

#[test]
fn a_struct_field_checks_a_value_the_checker_could_not_prove() {
    let checks = recorded_checks(
        "val dynamic = fn(x) { x }\n\
         val Pet = struct { name: str, age }\n\
         val rex = Pet { name: dynamic(\"Rex\"), age: dynamic(3) }\n\
         val proven = rex + { name: \"Max\" }\n\
         val unproven = rex + { name: dynamic(\"Max\") }\n",
    );
    assert_eq!(
        checks,
        vec![
            (2, CheckPlace::Field("name".into()), "str".into()),
            (3, CheckPlace::Field("name".into()), "str".into()),
            (5, CheckPlace::Field("name".into()), "str".into()),
        ]
    );
}

#[test]
fn a_generic_call_checks_a_result_its_callee_could_not_prove() {
    let checks = recorded_checks(
        "val dynamic = fn(x) { x }\n\
         val launder = fn<T>(x:T):T { dynamic(x) }\n\
         val n:num = launder(1)\n\
         val early = fn():num { later(1) }\n\
         val later = fn<T>(x:T):T { dynamic(x) }\n\
         val identity = fn<T>(x:T):T { x }\n\
         val m:num = identity(1)\n\
         val outer = fn():num {\n\
           val first = fn():num { second(1) }\n\
           val second = fn<T>(x:T):T { dynamic(x) }\n\
           first()\n\
         }\n",
    );
    assert_eq!(
        checks,
        vec![
            (3, CheckPlace::CallResult, "num".into()),
            // A call before its callee is checked takes its declared
            // result, which the callee turns out not to prove: the
            // call checks it, as any other.
            (4, CheckPlace::CallResult, "num".into()),
            (9, CheckPlace::CallResult, "num".into()),
        ]
    );
}

#[test]
fn a_type_argument_from_an_unchecked_function_value_leaves_the_result_unproven() {
    let checks = recorded_checks(
        "val apply = fn<T, U>(x:T, f:fn<U, T>):U { f(x) }\n\
         val viaValue = fn(g:fn<str, num>):str { apply(1, g) }\n\
         val viaLiteral = fn():str { apply(1, fn(n) { \"s\" }) }\n",
    );
    let parameter = |name: &str, index| CheckPlace::Parameter {
        name: name.into(),
        index,
        inferred: false,
    };
    assert_eq!(
        checks,
        vec![
            (1, parameter("f", 1), "fn<T1, T0>".into()),
            (2, CheckPlace::CallResult, "str".into()),
            (2, parameter("g", 0), "fn<str, num>".into()),
            (
                3,
                CheckPlace::Parameter {
                    name: "n".into(),
                    index: 0,
                    inferred: true,
                },
                "num".into()
            ),
        ]
    );
}

#[test]
fn a_foreign_result_and_a_schema_s_annotated_fields_are_checked() {
    let checks = recorded_checks(
        "foreign raw = fn(x:num):num\n\
         foreign loose = fn(x)\n\
         val Pet = struct { name: str, age }\n",
    );
    // A schema checks what its annotated fields are given, wherever the
    // struct is made: a construction may not know the schema.
    assert_eq!(
        checks,
        vec![
            (1, CheckPlace::ForeignResult, "num".into()),
            (3, CheckPlace::Field("name".into()), "str".into()),
        ]
    );
}

#[test]
fn inferred_signatures_propagate_direct_calls() {
    let signatures = analyzed_signatures(
        "export val divide = fn(value) { value / 10 }\n\
         export val apply = fn(value) { divide(value) }\n",
    );

    for name in ["divide", "apply"] {
        let signature = &signatures[name];
        assert_eq!(signature.parameters[0].value_type, Type::Num);
        assert_eq!(signature.result, Type::Num);
    }
}

#[test]
fn inferred_signatures_join_nil_partitions() {
    let signatures = analyzed_signatures(
        "export val divide = fn(value) { value / 10 }\n\
         export val nil_first = fn(value) { if (value == nil) { 0 } else { value / 10 } }\n\
         export val non_nil_first = fn(value) { if (value != nil) { value / 10 } else { 0 } }\n\
         export val wrapped = fn(value) { if (value == nil) { 0 } else { divide(value) } }\n",
    );

    for name in ["nil_first", "non_nil_first", "wrapped"] {
        let signature = &signatures[name];
        assert_eq!(
            signature.parameters[0].value_type,
            Type::union([Type::Nil, Type::Num])
        );
        assert_eq!(signature.result, Type::Num);
    }
}

fn binary(left: Expr, operator: Binary, right: Expr) -> Expr {
    Expr::new(
        ExprKind::Binary {
            left: Box::new(left),
            operator,
            right: Box::new(right),
        },
        span(),
        test_end(),
    )
}

fn candidate(bound_types: Vec<Type>) -> InstantiatedCandidate {
    InstantiatedCandidate {
        bound_types,
        undetermined: None,
        generic_arity: 0,
        non_variadic: true,
        uses_empty_variadic: false,
        result: Type::Unknown,
        identity: CallableSignature {
            generic_arity: 0,
            type_parameter_names: Vec::new(),
            parameters: Vec::new(),
            result: Type::Unknown,
            result_unproven: Some(false),
            parametric: false,
            bounds: Vec::new(),
        }
        .identity(),
    }
}

#[test]
fn parameter_constraints_follow_control_flow_paths() {
    let negate = || {
        Expr::new(
            ExprKind::Prefix {
                operators: vec![(Prefix::Negate, span())],
                value: Box::new(name("value")),
            },
            span(),
            test_end(),
        )
    };
    let body = |else_branch: Option<Expr>| {
        Expr::new(
            ExprKind::If {
                condition: Box::new(binary(name("value"), Binary::Less, name("limit"))),
                then_branch: Box::new(negate()),
                else_branch: else_branch.map(Box::new),
            },
            span(),
            test_end(),
        )
    };
    let parameters = [parameter("value"), parameter("limit")];

    // Both paths negate `value`, so it must be a number.
    let constraints =
        parameter_constraints(&parameters, &body(Some(negate())), &Environment::new())
            .expect("numeric body requirements collect");
    assert_eq!(constraints.requirements["value"].value_type, Type::Num);
    // Ordering two parameters may compare numbers or strings, so only the
    // negation constrains `value`, and `limit` stays unconstrained.
    assert_eq!(constraints.requirements["limit"].value_type, Type::Unknown);

    // Without an `else`, a path that does not negate `value` finishes, so
    // nothing requires it to be a number.
    let constraints = parameter_constraints(&parameters, &body(None), &Environment::new())
        .expect("numeric body requirements collect");
    assert_eq!(constraints.requirements["value"].value_type, Type::Unknown);
}

#[test]
fn a_guard_every_later_case_passes_constrains_their_paths() {
    // `_` always matches, so `n < 2` runs before the second case too:
    // both paths compare `n` with a number.
    compiles("val f = fn(n):num match {\n  _ if n < 2 => n\n  _ => n - 1\n}\nprintln(f(3))\n");
    // A guard after a pattern that may fail does not run on every path.
    refuses(
        "val f = fn(n) match {\n  0 if n < 2 => 1\n  _ => n\n}\nprintln(f(3))\n",
        "parameter `n` has no type",
    );
}

#[test]
fn a_recursive_function_gives_what_its_other_paths_do() {
    // The paths that do not recurse give `num`, and assuming the calls
    // do too, so does the body.
    compiles(
        "var fib = fn(n) match {\n  _ if n < 2 => n\n  _ => return fib(n - 2) + fib(n - 1)\n}\nval out:num = fib(10)\n",
    );
    compiles(
        "val fact = fn(n) { if (n < 2) { 1 } else { n * fact(n - 1) } }\nval out:num = fact(5)\n",
    );
    // A loop that ends with `nil` gives `nil`.
    compiles("val loop = fn(i:num) { if (i < 3) { loop(i + 1) } }\nloop(0)\n");
    // A function local to another, using its parameter.
    compiles(
        "val outer = fn(k:num) {\n  val go = fn(i) { if (i <= 0) { 0 } else { k + go(i - 1) } }\n  go(3)\n}\nval out:num = outer(2)\n",
    );
    // A result that widens as it recurs: the second round assumes `num`
    // and finds `num|str`, which the third round proves.
    compiles(
        "val f = fn(n:num) { if (n == 0) { 1 } else { if (n > 5) { \"big\" } else { f(n - 1) } } }\nval out:num|str = f(3)\n",
    );
    // The inferred result is checked where it is used.
    refuses(
        "val fact = fn(n) { if (n < 2) { 1 } else { n * fact(n - 1) } }\nval s:str = fact(3)\n",
        "expected str, got num",
    );
    // A function that only calls itself gives nothing it can be typed by.
    refuses(
        "val f = fn(n:num) { f(n + 1) }\nval out = f(1)\n",
        "what `f` returns has no type",
    );
}

#[test]
fn parameter_constraints_include_defaults_and_recur_arguments() {
    let mut value = parameter("value");
    value.default = Some(Expr::new(
        ExprKind::Binary {
            left: Box::new(name("value")),
            operator: Binary::Divide,
            right: Box::new(name("other")),
        },
        span(),
        test_end(),
    ));
    let body = Expr::new(
        ExprKind::Recur(vec![CallArgument::Positional(Expr::new(
            ExprKind::Binary {
                left: Box::new(name("other")),
                operator: Binary::Modulo,
                right: Box::new(name("value")),
            },
            span(),
            test_end(),
        ))]),
        span(),
        test_end(),
    );
    let constraints =
        parameter_constraints(&[value, parameter("other")], &body, &Environment::new())
            .expect("defaults and recur expressions collect");

    assert_eq!(constraints.requirements["value"].value_type, Type::Num);
    assert_eq!(constraints.requirements["other"].value_type, Type::Num);
}

#[test]
fn parameter_constraints_exclude_nested_and_ineligible_parameters() {
    let mut explicit = parameter("explicit");
    explicit.annotation = Some(TypeAnnotation::Name("str".into()));
    let mut rest = parameter("rest");
    rest.variadic = true;
    let mut discard = parameter("_");
    discard.discard = true;
    let body = Expr::new(
        ExprKind::Block(vec![
            Expr::new(
                ExprKind::Binary {
                    left: Box::new(name("explicit")),
                    operator: Binary::Divide,
                    right: Box::new(name("rest")),
                },
                span(),
                test_end(),
            ),
            Expr::new(
                ExprKind::Function {
                    type_parameters: Vec::new(),
                    type_bounds: Vec::new(),
                    parameters: vec![parameter("outer")],
                    return_annotation: None,
                    body: Box::new(Expr::new(
                        ExprKind::Binary {
                            left: Box::new(name("outer")),
                            operator: Binary::Divide,
                            right: Box::new(name("outer")),
                        },
                        span(),
                        test_end(),
                    )),
                },
                span(),
                test_end(),
            ),
        ]),
        span(),
        test_end(),
    );
    let constraints = parameter_constraints(
        &[parameter("outer"), explicit, rest, discard],
        &body,
        &Environment::new(),
    )
    .expect("ineligible and nested requirements are ignored");

    assert!(matches!(
        constraints.requirements["outer"].value_type,
        Type::Unknown
    ));
    assert!(!constraints.requirements.contains_key("explicit"));
    assert!(!constraints.requirements.contains_key("rest"));
    assert!(!constraints.requirements.contains_key("_"));
}

#[test]
fn solved_parameter_signature_rejects_an_incompatible_direct_call() {
    let error = compile_with_builtins("val divide = fn(value) { value / 10 }\ndivide(\"no\")")
        .expect_err("a known string argument cannot satisfy the inferred num parameter");

    assert_eq!(error.kind, super::super::SourceErrorKind::Semantic);
    assert!(error.message.contains("expected num, got str"));
}

#[test]
fn solved_parameter_facts_select_numeric_lowering_opcodes() {
    let program = compile_with_builtins(
        // A constant on the left keeps each operator a standalone
        // instruction; `value / 10` would fuse into `LocalConstantBinary`.
        "val divide = fn(value) { 10 / value }\nval before = fn(value) { 10 < value }",
    )
    .expect("numeric body constraints compile");
    let opcodes = (0..program.chunk_count())
        .flat_map(|index| {
            program
                .chunk(index)
                .expect("existing chunk")
                .code
                .iter()
                .map(|instruction| instruction.opcode)
        })
        .collect::<Vec<_>>();

    assert!(opcodes.contains(&slug_vm::PackedOpcode::DivideNum));
    assert!(opcodes.contains(&slug_vm::PackedOpcode::LessNum));
}

#[test]
fn local_constant_operations_fuse_unless_a_jump_lands_inside() {
    let opcodes = |source: &str| {
        let program = compile_with_builtins(source).expect("source compiles");
        without_entry_checks(
            program
                .chunk(0)
                .expect("function chunk")
                .code
                .iter()
                .map(|instruction| instruction.opcode)
                .collect::<Vec<_>>(),
        )
    };
    let fused = opcodes("val f = fn(x:num) { x - 1 }\nf(2)");
    assert!(fused.contains(&slug_vm::PackedOpcode::LocalConstantBinary));
    assert!(!fused.contains(&slug_vm::PackedOpcode::GetLocal));

    // The `else` branch's jump lands on `1`, so its `x` must stay a
    // separate instruction.
    let branched =
        opcodes("val f = fn(c:bool, x:num) { (if (c) { 0 } else { x }) - 1 }\nf(true, 2)");
    assert!(!branched.contains(&slug_vm::PackedOpcode::LocalConstantBinary));
}

#[test]
fn discarded_statement_values_push_nothing() {
    use slug_vm::PackedOpcode::{Jump, Nil, Pop};
    let opcodes = |source: &str| {
        let program = compile_with_builtins(source).expect("source compiles");
        without_entry_checks(
            program
                .chunk(0)
                .expect("function chunk")
                .code
                .iter()
                .map(|instruction| instruction.opcode)
                .collect::<Vec<_>>(),
        )
    };
    // A declaration's `nil` is not pushed only to be popped, and a plain
    // name binds without a pattern match.
    let declared = opcodes("val f = fn(x:num) {\n    val y = x + 1\n    y\n}\nf(2)");
    assert_eq!(
        declared,
        [
            slug_vm::PackedOpcode::LocalConstantBinary,
            slug_vm::PackedOpcode::SetLocal,
            slug_vm::PackedOpcode::GetLocal,
            slug_vm::PackedOpcode::Return,
        ]
    );

    // A statement `if` without `else` pops its branch's value and has
    // no `nil` branch to jump over.
    let guarded = opcodes("val f = fn(x:bool) {\n    if (x) { x }\n    2\n}\nf(true)");
    assert!(!guarded.contains(&Nil));
    assert!(!guarded.contains(&Jump));
    assert_eq!(guarded.iter().filter(|opcode| **opcode == Pop).count(), 1);

    // The `then` branch jumps to the `Pop` with its own value, so the
    // `nil` of the declaration ending the `else` branch stays.
    let branched =
        opcodes("val f = fn(c:bool) {\n    if (c) { 1 } else { val z = c }\n    2\n}\nf(true)");
    assert!(branched.contains(&Nil));
    assert!(branched.contains(&Pop));
}

#[test]
fn match_cases_test_their_subject_in_place() {
    use slug_vm::PackedOpcode::{Duplicate, JumpIfFalsePop, MatchCase, TryMatch};
    let program = compile_with_builtins(
        "val f = fn(x:num|list<num>) match {\n    1 => 10\n    [a, b] => a + b\n    _ => 0\n}\nf([1, 2])",
    )
    .expect("source compiles");
    let opcodes = without_entry_checks(
        program
            .chunk(0)
            .expect("function chunk")
            .code
            .iter()
            .map(|instruction| instruction.opcode)
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        opcodes
            .iter()
            .filter(|opcode| **opcode == MatchCase)
            .count(),
        3
    );
    for opcode in [Duplicate, TryMatch, JumpIfFalsePop] {
        assert!(!opcodes.contains(&opcode), "{opcodes:?}");
    }
}

#[test]
fn parameter_matches_read_parameters_in_place() {
    use slug_vm::PackedOpcode::{List, MatchCase, MatchLocals};
    let opcodes = |source: &str| {
        let program = compile_with_builtins(source).expect("source compiles");
        without_entry_checks(
            program
                .chunk(0)
                .expect("function chunk")
                .code
                .iter()
                .map(|instruction| instruction.opcode)
                .collect::<Vec<_>>(),
        )
    };
    let summed = opcodes(
        "val f = fn(xs:list<num>, n:num) match {\n    [[], _] => n\n    [[h, ...t], ...] => recur(t, n + h)\n}\nf([1], 0)",
    );
    assert_eq!(
        summed
            .iter()
            .filter(|opcode| **opcode == MatchLocals)
            .count(),
        2
    );
    for opcode in [List, MatchCase] {
        assert!(!summed.contains(&opcode), "{summed:?}");
    }

    // Binding the rest of the parameters needs the list itself.
    let rest = opcodes(
        "val f = fn(a:num, b:num) match {\n    [1, x] => x\n    [x, ...more] => x + len(more)\n}\nf(1, 2)",
    );
    assert!(rest.contains(&List), "{rest:?}");
    assert!(!rest.contains(&MatchLocals), "{rest:?}");
}

#[test]
fn conditions_branch_without_computing_a_value() {
    use slug_vm::PackedOpcode::{JumpIfFalse, Not, Pop};
    let opcodes = |source: &str| {
        let program = compile_with_builtins(source).expect("source compiles");
        without_entry_checks(
            program
                .chunk(0)
                .expect("function chunk")
                .code
                .iter()
                .map(|instruction| instruction.opcode)
                .collect::<Vec<_>>(),
        )
    };
    // A match pops its subject, so only the `if`s are free of `Pop`.
    for (source, absent) in [
        (
            "val f = fn(a:bool, b:bool) { if (a && !b) { 1 } else { 2 } }\nf(true, false)",
            &[Not, JumpIfFalse, Pop][..],
        ),
        (
            "val f = fn(a:num, b:num) { if (a != b || !a) { 1 } else { 2 } }\nf(1, 2)",
            &[Not, JumpIfFalse, Pop],
        ),
        (
            "val f = fn(a:num, b:num) { if (a >= b) { 1 } else { 2 } }\nf(1, 2)",
            &[Not, JumpIfFalse, Pop],
        ),
        (
            "val f = fn(a:num, b:num) match {\n    [x, y] if x <= y && !a => 1\n    _ => 2\n}\nf(1, 2)",
            &[Not, JumpIfFalse],
        ),
    ] {
        let opcodes = opcodes(source);
        for opcode in absent {
            assert!(!opcodes.contains(opcode), "{source}: {opcodes:?}");
        }
    }
}

#[test]
fn constant_right_operands_fuse_with_their_operator() {
    use slug_vm::PackedOpcode::{
        BitAnd, Constant, ConstantBinary, Equal, LocalConstantBinary, ShiftRight,
    };
    let opcodes = |source: &str| {
        let program = compile_with_builtins(source).expect("source compiles");
        without_entry_checks(
            program
                .chunk(0)
                .expect("function chunk")
                .code
                .iter()
                .map(|instruction| instruction.opcode)
                .collect::<Vec<_>>(),
        )
    };
    let indexed = opcodes("val f = fn(xs:list<num>, i:num) { xs[i] == 10 }\nf([10], 0)");
    assert!(indexed.contains(&ConstantBinary), "{indexed:?}");
    assert!(
        !indexed.contains(&Constant) && !indexed.contains(&Equal),
        "{indexed:?}"
    );
    // A local left operand keeps the fusion that skips the stack.
    let local = opcodes("val f = fn(n:num) { n - 1 }\nf(1)");
    assert!(local.contains(&LocalConstantBinary), "{local:?}");
    assert!(!local.contains(&ConstantBinary), "{local:?}");
    // Bitwise operators fuse in both forms.
    let masked = opcodes("val f = fn(xs:list<num>, n:num) { (xs[0] & 255) + (n >> 4) }\nf([1], 2)");
    assert!(
        masked.contains(&ConstantBinary) && masked.contains(&LocalConstantBinary),
        "{masked:?}"
    );
    assert!(
        !masked.contains(&BitAnd) && !masked.contains(&ShiftRight),
        "{masked:?}"
    );
}

#[test]
fn module_variable_updates_assign_in_the_operator() {
    use slug_vm::PackedOpcode::{
        Add, CopyGlobal, CopyGlobalUpdate, ListAppend, SetGlobal, StructCopy, Subtract,
        UpdateGlobal,
    };
    let opcodes = |source: &str| {
        let program = compile_with_builtins(source).expect("source compiles");
        without_entry_checks(
            program
                .chunk(0)
                .expect("function chunk")
                .code
                .iter()
                .map(|instruction| instruction.opcode)
                .collect::<Vec<_>>(),
        )
    };
    for (source, absent) in [
        (
            "var m:map<str, num> = {}\nval f = fn(k:str) { m = m + {[k]: 1} }\nf(\"a\")",
            Add,
        ),
        (
            "var m:map<str, num> = {a: 1}\nval f = fn(k:str) { m = m - k }\nf(\"a\")",
            Subtract,
        ),
        (
            "var l:list<num> = []\nval f = fn(v:num) { l = l :+ v }\nf(1)",
            ListAppend,
        ),
        (
            "var p = {hp: 1}\nval f = fn() { p = p + {hp: 2} }\nf()",
            StructCopy,
        ),
        (
            "var p = {hp: 1}\nval f = fn() { p = p + {hp: 2} }\nf()",
            StructCopy,
        ),
    ] {
        let opcodes = opcodes(source);
        assert!(
            opcodes.contains(&UpdateGlobal) || opcodes.contains(&CopyGlobal),
            "{source}: {opcodes:?}"
        );
        assert!(
            !opcodes.contains(&absent) && !opcodes.contains(&SetGlobal),
            "{source}: {opcodes:?}"
        );
    }
    // A copy whose last field updates the same field takes its operator in.
    let nested = opcodes(
        "var p:{hp: num, log: list<num>} = {hp: 1, log: []}\nval f = fn(m:num) { p = p + {hp: 2, log: p.log :+ m} }\nf(1)",
    );
    assert!(nested.contains(&CopyGlobalUpdate), "{nested:?}");
    assert!(
        !nested.contains(&ListAppend) && !nested.contains(&StructCopy),
        "{nested:?}"
    );
    // A jump past the operator would skip the assignment it now makes.
    let branched = opcodes(
        "var m:map<str, num> = {}\nval f = fn(c:bool) { m = if (c) { m + {a: 1} } else { m + {b: 2} } }\nf(true)",
    );
    assert!(branched.contains(&SetGlobal), "{branched:?}");
    // A local updates in place by moving its last read instead.
    let local = opcodes("val f = fn(xs:list<num>) { var l = xs\n l = l :+ 1\n l }\nf([])");
    assert!(!local.contains(&UpdateGlobal), "{local:?}");
}

#[test]
fn captured_variable_updates_assign_in_the_operator() {
    use slug_vm::PackedOpcode::{Add, ListAppend, SetCapture, Subtract, UpdateCapture};
    // Every chunk's opcodes: the closure's are among them.
    let opcodes = |source: &str| {
        let program = compile_with_builtins(source).expect("source compiles");
        (0..)
            .map_while(|index| program.chunk(index))
            .flat_map(|chunk| chunk.code.iter().map(|instruction| instruction.opcode))
            .collect::<Vec<_>>()
    };
    for (source, absent) in [
        (
            "val main = fn() { var m:map<str, num> = {}\n val f = fn(k:str) { m = m + {[k]: 1} }\n f(\"a\") }",
            Add,
        ),
        (
            "val main = fn() { var m:map<str, num> = {a: 1}\n val f = fn(k:str) { m = m - k }\n f(\"a\") }",
            Subtract,
        ),
        (
            "val main = fn() { var l:list<num> = []\n val f = fn(v:num) { l = l :+ v }\n f(1) }",
            ListAppend,
        ),
    ] {
        let opcodes = opcodes(source);
        assert!(opcodes.contains(&UpdateCapture), "{source}: {opcodes:?}");
        assert!(
            !opcodes.contains(&absent) && !opcodes.contains(&SetCapture),
            "{source}: {opcodes:?}"
        );
    }
    // A jump past the operator would skip the assignment it now makes.
    let branched = opcodes(
        "val main = fn() { var m:map<str, num> = {}\n val f = fn(c:bool) { m = if (c) { m + {a: 1} } else { m + {b: 2} } }\n f(true) }",
    );
    assert!(branched.contains(&SetCapture), "{branched:?}");
}

#[test]
fn module_function_calls_read_their_callee_after_the_arguments() {
    use slug_vm::PackedOpcode::{CallGlobal, CallPositional, GetGlobal};
    let counts = |source: &str| {
        let program = compile_with_builtins(source).expect("source compiles");
        let opcodes = (0..program.chunk_count())
            .flat_map(|index| {
                program
                    .chunk(index)
                    .expect("chunk")
                    .code
                    .iter()
                    .map(|instruction| instruction.opcode)
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        [CallGlobal, GetGlobal, CallPositional]
            .map(|opcode| opcodes.iter().filter(|found| **found == opcode).count())
    };
    // Arguments that run no code: one `CallGlobal`, no callee load.
    assert_eq!(
        counts(
            "val g = fn(x:num, y:list<str>):num { x }\nval f = fn(n:num, s:list<str>) { g(n - 1, [s[0], \"{s}\"]) }"
        ),
        [1, 0, 0]
    );
    // A call argument could rebind `g`, so the outer call reads it first.
    assert_eq!(
        counts("val g = fn(x:num):num { x }\nval f = fn(n:num) { g(g(n)) }"),
        [1, 1, 1]
    );
    // A native and a local function keep `CallPositional`.
    assert_eq!(
        counts("val f = fn(s:str) {\n    val h = fn(x:num):num { x }\n    h(len(s))\n}"),
        [0, 1, 2]
    );
}

#[test]
fn constant_index_keys_lower_to_one_instruction() {
    use slug_vm::PackedOpcode::{GetIndex, GetIndexConstant, ReadIndex, ReadIndexConstant};
    let opcodes = |source: &str| {
        let program = compile_with_builtins(source).expect("indexing compiles");
        (0..program.chunk_count())
            .flat_map(|index| {
                program
                    .chunk(index)
                    .expect("existing chunk")
                    .code
                    .iter()
                    .map(|instruction| instruction.opcode)
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };

    // A name's member is read in place.
    let member = opcodes("val record = {\"name\": 1}\nrecord.name\n");
    assert!(member.contains(&ReadIndexConstant), "{member:?}");
    assert!(!member.contains(&GetIndexConstant) && !member.contains(&GetIndex));
    // So is a local's or a capture's.
    let local = opcodes("val f = fn(r:{a: num, b: num}) { val g = fn() { r.a }\n r.b + g() }\n");
    assert_eq!(
        local.iter().filter(|op| **op == ReadIndexConstant).count(),
        2,
        "{local:?}"
    );
    // Another value's member keeps `GetIndexConstant`.
    let computed = opcodes("val f = fn() { {\"a\": 1} }\nf().a\n");
    assert!(computed.contains(&GetIndexConstant), "{computed:?}");
    assert!(!computed.contains(&ReadIndexConstant));

    // A computed key that cannot assign the name fuses too.
    let dynamic = opcodes("val values = [1, 2]\nval at = fn(index:num) { values[index + 1] }\n");
    assert!(dynamic.contains(&ReadIndex), "{dynamic:?}");
    assert!(!dynamic.contains(&GetIndex) && !dynamic.contains(&GetIndexConstant));
    // A key that calls something reads the name first, as written.
    let called =
        opcodes("var values = [1, 2]\nval k = fn() { 0 }\nval at = fn() { values[k()] }\n");
    assert!(called.contains(&GetIndex), "{called:?}");
    assert!(!called.contains(&ReadIndex));
}

#[test]
fn narrower_parameter_types_are_more_specific() {
    let narrow = candidate(vec![Type::Str]);
    let broad = candidate(vec![Type::universal()]);
    assert!(more_specific(&narrow, &broad));
    assert!(!more_specific(&broad, &narrow));
}

#[test]
fn incomparable_parameter_types_do_not_break_ties_by_order() {
    let string = candidate(vec![Type::Str]);
    let number = candidate(vec![Type::Num]);
    assert!(!more_specific(&string, &number));
    assert!(!more_specific(&number, &string));
}

#[test]
fn lower_generic_arity_breaks_equivalent_instantiation_ties() {
    let concrete = candidate(vec![Type::Str]);
    let mut generic = candidate(vec![Type::Str]);
    generic.generic_arity = 1;
    assert!(more_specific(&concrete, &generic));
    assert!(!more_specific(&generic, &concrete));
}

#[test]
fn generic_list_element_inference_preserves_known_result_types() {
    let signature = CallableSignature {
        generic_arity: 1,
        type_parameter_names: Vec::new(),
        parameters: vec![CallableParameter {
            label: Some("values".into()),
            value_type: Type::List(Some(Box::new(Type::Generic(0)))),
            has_default: false,
            variadic: false,
            inferred: false,
        }],
        result: Type::union([Type::Generic(0), Type::Nil]),
        result_unproven: Some(false),
        parametric: false,
        bounds: Vec::new(),
    };
    let database = Type::Resource(ResourceIdentity::declared("db.slug", "Database"));
    let status = Type::Enum(
        super::super::semantic::EnumIdentity::declared("status.slug", "Status"),
        Vec::new(),
    );
    let user = Type::Struct(
        Some(super::super::semantic::SchemaIdentity::declared(
            "user.slug",
            "User",
        )),
        Vec::new(),
    );

    for element in [Type::Str, database, status, user] {
        let actual = Type::List(Some(Box::new(element.clone())));
        let mut substitutions = HashMap::new();
        infer(
            &signature.parameters[0].value_type,
            &actual,
            &mut substitutions,
            &SourceSpan::new("test", 1, 1),
        )
        .expect("infer list element type");
        assert_eq!(
            substitute(&signature.result, &substitutions),
            Type::union([element, Type::Nil])
        );
    }
}

#[test]
fn generic_inference_descends_through_structured_container_positions() {
    let span = SourceSpan::new("test", 1, 1);
    let cases = [
        (
            Type::List(Some(Box::new(Type::Generic(0)))),
            Type::List(Some(Box::new(Type::Str))),
        ),
        (
            Type::Map(Some((
                Box::new(Type::Generic(0)),
                Box::new(Type::Generic(1)),
            ))),
            Type::Map(Some((Box::new(Type::Str), Box::new(Type::Num)))),
        ),
        (
            Type::Channel(Some(Box::new(Type::Generic(0)))),
            Type::Channel(Some(Box::new(Type::Str))),
        ),
        (
            Type::Task(Some(Box::new(Type::Generic(0)))),
            Type::Task(Some(Box::new(Type::Num))),
        ),
        (
            Type::Function(Some(vec![Type::Generic(0), Type::Generic(1)])),
            Type::Function(Some(vec![Type::Str, Type::Num])),
        ),
        (
            Type::Tuple(vec![Type::Generic(0), Type::Generic(1)]),
            Type::Tuple(vec![Type::Str, Type::Num]),
        ),
        (
            Type::union([Type::Generic(0), Type::Bool]),
            Type::union([Type::Str, Type::Bool]),
        ),
    ];

    for (expected, actual) in cases {
        let mut substitutions = HashMap::new();
        infer(&expected, &actual, &mut substitutions, &span)
            .expect("infer through structured generic position");
        assert_ne!(substitute(&expected, &substitutions), expected);
    }
}

#[test]
fn repeated_generic_parameters_require_one_exact_non_nil_type() {
    let span = SourceSpan::new("test", 1, 1);
    for (expected, actuals) in [
        (
            vec![Type::Generic(0), Type::Generic(0)],
            vec![Type::Str, Type::Str],
        ),
        (
            vec![
                Type::List(Some(Box::new(Type::Generic(0)))),
                Type::Generic(0),
            ],
            vec![Type::List(Some(Box::new(Type::Str))), Type::Str],
        ),
    ] {
        let mut substitutions = HashMap::new();
        for (expected, actual) in expected.iter().zip(&actuals) {
            infer(expected, actual, &mut substitutions, &span)
                .expect("matching occurrences infer the same type");
        }
        assert_eq!(substitutions.get(&0), Some(&Type::Str));
    }

    let mut substitutions = HashMap::new();
    infer(&Type::Generic(0), &Type::Str, &mut substitutions, &span)
        .expect("first occurrence infers string");
    let error = infer(&Type::Generic(0), &Type::Num, &mut substitutions, &span)
        .expect_err("incompatible occurrence is rejected instead of widened");
    assert!(error.to_string().starts_with("expected str, got num"));
}

#[test]
fn nullable_generic_positions_extract_the_non_nil_type() {
    let span = SourceSpan::new("test", 1, 1);
    for (expected, actual) in [
        (
            Type::union([Type::Generic(0), Type::Nil]),
            Type::union([Type::Str, Type::Nil]),
        ),
        (
            Type::List(Some(Box::new(Type::union([Type::Generic(0), Type::Nil])))),
            Type::List(Some(Box::new(Type::union([Type::Str, Type::Nil])))),
        ),
    ] {
        let mut substitutions = HashMap::new();
        infer(&expected, &actual, &mut substitutions, &span)
            .expect("nullable position infers its non-nil component");
        assert_eq!(substitutions.get(&0), Some(&Type::Str));
    }

    // A bare parameter takes the whole type, `nil` included.
    let mut substitutions = HashMap::new();
    infer(
        &Type::Generic(0),
        &Type::union([Type::Str, Type::Nil]),
        &mut substitutions,
        &span,
    )
    .expect("a bare parameter may be nilable");
    assert_eq!(
        substitutions.get(&0),
        Some(&Type::union([Type::Str, Type::Nil]))
    );
}

#[test]
fn independent_generic_parameters_do_not_contaminate_each_other() {
    let span = SourceSpan::new("test", 1, 1);
    let expected = Type::Map(Some((
        Box::new(Type::Generic(0)),
        Box::new(Type::Generic(1)),
    )));
    let actual = Type::Map(Some((Box::new(Type::Str), Box::new(Type::Num))));
    let mut substitutions = HashMap::new();
    infer(&expected, &actual, &mut substitutions, &span)
        .expect("independent map key and value generics infer");
    assert_eq!(substitutions.get(&0), Some(&Type::Str));
    assert_eq!(substitutions.get(&1), Some(&Type::Num));
}

#[test]
fn explicit_generic_arguments_match_inferred_substitutions() {
    let signature = CallableSignature {
        generic_arity: 1,
        type_parameter_names: Vec::new(),
        parameters: vec![CallableParameter {
            label: Some("values".into()),
            value_type: Type::List(Some(Box::new(Type::Generic(0)))),
            has_default: false,
            variadic: false,
            inferred: false,
        }],
        result: Type::union([Type::Generic(0), Type::Nil]),
        result_unproven: Some(false),
        parametric: false,
        bounds: Vec::new(),
    };
    let actual = Type::List(Some(Box::new(Type::Str)));
    let mut inferred = HashMap::new();
    infer(
        &signature.parameters[0].value_type,
        &actual,
        &mut inferred,
        &SourceSpan::new("test", 1, 1),
    )
    .expect("infer explicit-equivalent substitution");
    let explicit = HashMap::from([(0, Type::Str)]);
    assert_eq!(
        substitute(&signature.result, &inferred),
        substitute(&signature.result, &explicit)
    );
}

#[test]
fn known_list_spreads_infer_a_sole_variadic_generic_parameter() {
    let parameter = CallableParameter {
        label: Some("values".into()),
        value_type: Type::Generic(0),
        has_default: false,
        variadic: true,
        inferred: false,
    };
    let actual = Type::List(Some(Box::new(Type::Str)));
    let parameters = [parameter];
    let actuals = [actual];
    let bound = bind_arguments(&parameters, &[ArgumentShape::Spread], &actuals)
        .expect("known spread binds");
    let mut substitutions = HashMap::new();
    infer(
        &bound.values[0].1.value_type,
        bound.values[0].2,
        &mut substitutions,
        &SourceSpan::new("test", 1, 1),
    )
    .expect("spread element infers generic");
    assert_eq!(substitutions.get(&0), Some(&Type::Str));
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
fn nullable_generic_lists_preserve_invariant_nominal_elements() {
    let file = Type::Resource(ResourceIdentity::declared("files.slug", "File"));
    let socket = Type::Resource(ResourceIdentity::declared("sockets.slug", "Socket"));
    let expected = Type::List(Some(Box::new(Type::union([Type::Generic(0), Type::Nil]))));
    let file_list = Type::List(Some(Box::new(Type::union([file.clone(), Type::Nil]))));
    let socket_list = Type::List(Some(Box::new(Type::union([socket, Type::Nil]))));
    let span = SourceSpan::new("test", 1, 1);
    let mut substitutions = HashMap::new();
    infer(&expected, &file_list, &mut substitutions, &span)
        .expect("nullable file list infers File");
    assert_eq!(substitutions.get(&0), Some(&file));
    assert!(infer(&expected, &socket_list, &mut substitutions, &span).is_err());
}

#[test]
fn named_generic_arguments_contribute_without_defaulted_parameters() {
    let parameters = [
        CallableParameter {
            label: Some("value".into()),
            value_type: Type::Generic(0),
            has_default: false,
            variadic: false,
            inferred: false,
        },
        CallableParameter {
            label: Some("fallback".into()),
            value_type: Type::Generic(0),
            has_default: true,
            variadic: false,
            inferred: false,
        },
    ];
    let actuals = [Type::Str];
    let bound = bind_arguments(&parameters, &[ArgumentShape::Named("value")], &actuals)
        .expect("named required argument binds with omitted default");
    let mut substitutions = HashMap::new();
    infer(
        &bound.values[0].1.value_type,
        bound.values[0].2,
        &mut substitutions,
        &SourceSpan::new("test", 1, 1),
    )
    .expect("named argument infers generic");
    assert_eq!(substitutions.get(&0), Some(&Type::Str));
}

#[test]
fn unresolved_generic_substitutions_remain_unknown_not_any() {
    let mut substitutions = HashMap::new();
    infer(
        &Type::Generic(0),
        &Type::Unknown,
        &mut substitutions,
        &SourceSpan::new("test", 1, 1),
    )
    .expect("dynamic evidence does not resolve a generic");
    assert!(substitutions.is_empty());
    assert_eq!(substitute(&Type::Generic(0), &substitutions), Type::Unknown);
}

#[test]
fn generic_mismatch_diagnostics_include_the_inferred_type() {
    let signature = CallableSignature {
        generic_arity: 1,
        type_parameter_names: Vec::new(),
        parameters: vec![
            CallableParameter {
                label: None,
                value_type: Type::Generic(0),
                has_default: false,
                variadic: false,
                inferred: false,
            },
            CallableParameter {
                label: None,
                value_type: Type::Generic(0),
                has_default: false,
                variadic: false,
                inferred: false,
            },
        ],
        result: Type::Generic(0),
        result_unproven: Some(false),
        parametric: false,
        bounds: Vec::new(),
    };
    let result = instantiate_candidate(
        &signature,
        &[ArgumentShape::Positional, ArgumentShape::Positional],
        &[Type::Str, Type::Num],
        None,
        &[],
        &SourceSpan::new("test", 1, 1),
        &Environment::new(),
        true,
        None,
    );
    let Err(error) = result else {
        panic!("incompatible generic arguments must fail");
    };
    assert!(error.message.contains("generic T0 was inferred as str"));
}
