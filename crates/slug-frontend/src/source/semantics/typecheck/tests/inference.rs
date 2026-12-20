//! Parameter and result inference, and expected types.

use super::*;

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
fn a_fold_from_an_empty_start_is_of_what_its_function_makes() {
    // `reduce`'s accumulator, from `[]` or `{}`, is what the literal
    // makes of it, so a typed result needs no check.
    const REDUCE: &str = "val reduce = fn<T, A>(vs:list<T>, v:A, f:fn(A, T):A):A match {\n\
          [[], ...] => v\n\
          [[h, ...t], ...] => recur(t, f(v, h), f)\n\
        }\n";
    let fold = |start: &str, body: &str, result: &str| {
        format!(
            "{REDUCE}val f = fn():{result} {{ reduce([1, 2], {start}, fn(acc, x) {{ {body} }}) }}\n"
        )
    };
    // The one check left is the literal's entry check of `acc`, which
    // `reduce`'s call through `f`, a proven function, enters past.
    assert_eq!(check_count(&fold("[]", "acc :+ x", "list<num>")), 1);
    assert_eq!(
        check_count(&fold("{}", "acc + {[\"k\" + x]: x}", "map<str, num>")),
        1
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
        "val reduce = fn<T, A>(vs:list<T>, v:A, f:fn(A, T):A):A match {\n\
           [[], ...] => v\n\
           [[h, ...t], ...] => recur(t, f(v, h), f)\n\
         }\n\
         val start:[num, num] = [0, 0]\n\
         val r:[num, num] = reduce([1, 2], start, fn(acc, x) { [acc[0] + x, acc[1] + 1] })\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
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
            "got {| kind: str, type: num |}",
        ),
    ] {
        let error = compile_with_builtins(source).expect_err(source);
        assert!(error.message.contains(message), "{}", error.message);
    }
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
fn a_union_of_map_literals_merges_member_by_member() {
    compile_with_builtins("type I = {type: str, from: num|nil, to: num|nil}\n\
         val f = fn(at:bool):I {\n val location = if (at) { {from: 1, to: 2} } else { {} }\n location + {type: \"x\"}\n}\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn an_expected_type_reaches_the_calls_and_literals_that_make_a_value() {
    // A declared result's record field made by a call gives the call its
    // result, and so the function literal given to it its tuple.
    let source = "val map = fn<T, U>(vs:list<T>, f:fn(T):U, acc:list<U> = []):list<U> match {\n\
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

    assert_eq!(error.kind, crate::source::SourceErrorKind::Semantic);
    assert!(error.message.contains("expected num, got str"));
}
