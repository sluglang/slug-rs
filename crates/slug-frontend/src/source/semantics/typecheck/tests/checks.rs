//! Where the checker leaves a runtime check, and what it proves unchecked.

use super::*;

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
fn a_call_through_a_function_value_trusts_its_result_and_checks_its_arguments() {
    // A function value is proven of its type, so what it returns is too;
    // a call enters it past its checks, checking where it is any argument
    // the checker cannot prove.
    let checks = recorded_checks(
        "val apply = fn(f:fn<str, num>) { f(1) }\n\
         val each = fn<T>(f:fn<T, num>) { f(1) }\n",
    );
    assert_eq!(
        checks,
        vec![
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
