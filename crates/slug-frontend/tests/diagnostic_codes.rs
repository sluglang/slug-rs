use std::collections::HashSet;

use slug_frontend::{SourceErrorCode, compile};

#[test]
fn every_source_code_is_unique_and_registered() {
    let registry = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/reference/diagnostic-codes.md"
    ))
    .expect("read diagnostic code registry");
    let mut seen = HashSet::new();
    for code in SourceErrorCode::ALL {
        let name = code.as_str();
        assert!(seen.insert(name), "duplicate code `{name}`");
        assert!(
            registry.contains(&format!("| `{name}` |")),
            "`{name}` is missing from docs/reference/diagnostic-codes.md"
        );
    }
}

#[test]
fn source_errors_carry_their_failure_class() {
    for (source, code) in [
        ("val =", SourceErrorCode::ExpectedSyntax),
        ("val s = \"open", SourceErrorCode::UnterminatedLiteral),
        ("val x = 1\nx = 2", SourceErrorCode::ImmutableAssignment),
        ("val x:Missing = 1", SourceErrorCode::UnknownType),
        ("enum E {}", SourceErrorCode::EmptyEnum),
    ] {
        let error = compile("codes.slug", source).expect_err(source);
        assert_eq!(error.code, code, "{source}: {}", error.message);
    }
}

#[test]
fn source_errors_cover_the_offending_source() {
    for (source, (start, end)) in [
        ("val x = 1 + \"a\"", ((1, 9), (1, 16))),
        ("val x = 1\nx = 2", ((2, 1), (2, 6))),
        ("val = 1", ((1, 5), (1, 6))),
        ("val n = 1__0", ((1, 9), (1, 13))),
        (
            "enum E { C {x: num} }\nval p = E.C {x: 1}\np.y",
            ((3, 1), (3, 4)),
        ),
    ] {
        let error = compile("ranges.slug", source).expect_err(source);
        let range = error.range.unwrap_or_else(|| panic!("{source}: no range"));
        assert_eq!(
            (
                (range.start.line, range.start.column),
                (range.end.line, range.end.column)
            ),
            (start, end),
            "{source}: {}",
            error.message
        );
        let span = error.span.expect("span");
        assert!(
            (range.start.line, range.start.column) <= (span.line, span.column),
            "{source}: range starts after its span"
        );
    }
}

#[test]
fn source_errors_report_what_was_expected_and_found() {
    for (source, expected, actual) in [
        ("val x:num = \"a\"", Some("num"), Some("str")),
        ("val x = [1", Some("`]`"), Some("end of input")),
        ("match 1 { 1 2 }", Some("`=>`"), Some("number")),
        ("val = 1", None, Some("`=`")),
    ] {
        let error = compile("expected.slug", source).expect_err(source);
        assert_eq!(
            (error.expected.as_deref(), error.actual.as_deref()),
            (expected, actual),
            "{source}: {}",
            error.message
        );
    }
}

fn only_fix(source: &str) -> Option<String> {
    let error = compile("fixes.slug", source).expect_err(source);
    assert!(error.fixes().len() <= 1, "{source}: {:?}", error.fixes());
    error
        .fixes()
        .first()
        .map(|fix| fix.apply(source).expect("fix applies to its source"))
}

fn run(source: &str) -> slug_vm::Value {
    let program = compile("fixed.slug", source).unwrap_or_else(|error| panic!("{source}: {error}"));
    slug_vm::Vm::new()
        .run_named(&program, "main")
        .unwrap_or_else(|error| panic!("{source}: {error:?}"))
}

#[test]
fn closing_delimiters_missing_at_end_of_input_are_inserted() {
    for (source, fixed) in [
        ("val x = [1", "val x = [1]"),
        ("val f = fn() {\n  [1, (2", "val f = fn() {\n  [1, (2)]}"),
        ("val m = {a: 1", "val m = {a: 1}"),
    ] {
        let mut current = source.to_string();
        for _ in 0..4 {
            match only_fix(&current) {
                Some(next) => current = next,
                None => break,
            }
            if compile("fixes.slug", &current).is_ok() {
                break;
            }
        }
        assert_eq!(current, fixed, "{source}");
        compile("fixes.slug", &current).unwrap_or_else(|error| panic!("{current}: {error}"));
    }
}

#[test]
fn deleting_an_unreachable_case_preserves_the_result() {
    for source in [
        "match 1 {\n  _ => 1\n  2 => 2\n}",
        "enum Color { Red, Green }\nmatch Color.Red {\n  Color.Red => 1\n  Color.Green => 2\n  Color.Red => 3\n}",
    ] {
        let fixed = only_fix(source).unwrap_or_else(|| panic!("{source}: no fix"));
        assert!(
            !fixed.contains("=> 3") && !fixed.contains("2 => 2"),
            "{fixed}"
        );
        assert_eq!(run(&fixed), slug_vm::Value::Int(1), "{fixed}");
    }
}

#[test]
fn uncertain_repairs_offer_no_fix() {
    for source in [
        "val x = [1 2]",
        "val s = \"open",
        "val x = 1\nx = 2",
        "val pin = 2\nmatch 1 {\n  _ => 1\n  ^pin => 2\n}",
        "match 1 { 1 2 }",
    ] {
        assert_eq!(only_fix(source), None, "{source}");
    }
}

#[test]
fn a_nil_result_ending_in_an_assignment_is_fixed_with_nil() {
    for source in [
        "var v = 0\nval f = fn():nil { v = 7 }\nf()\nv",
        "var v = 0\nval f = fn(c:bool):nil {\n  if (c) { v = 7 }\n}\nf(true)\nv",
        "var v = 0\nval f = fn(n:num):nil {\n  match n {\n    1 => { v = 7 }\n    _ => nil\n  }\n}\nf(1)\nv",
    ] {
        let fixed = only_fix(source).unwrap_or_else(|| panic!("{source}: no fix"));
        assert!(fixed.contains("; nil"), "{fixed}");
        assert_eq!(run(&fixed), slug_vm::Value::Int(7), "{fixed}");
    }
}

#[test]
fn a_nil_result_ending_in_another_value_only_suggests_nil() {
    let error = compile("fixes.slug", "val f = fn():nil { 5 }").expect_err("a num result");
    assert_eq!(error.fixes().len(), 0);
    assert_eq!(error.suggestions().len(), 1);
    assert_eq!(
        error.suggestions()[0]
            .apply("val f = fn():nil { 5 }")
            .expect("applies"),
        "val f = fn():nil { 5; nil }"
    );
}

#[test]
fn assigning_a_value_that_may_be_nil_suggests_a_default() {
    let pick = "val pick = fn(k:bool):num|nil { if (k) { 5 } else { nil } }\n";
    for (assignment, fixed) in [
        ("n = pick(false)", "n = pick(false) ?? 0"),
        (
            "n = if (1 > 2) { 5 } else { nil }",
            "n = (if (1 > 2) { 5 } else { nil }) ?? 0",
        ),
    ] {
        let source = format!("{pick}var n = 1\n{assignment}\nn");
        let error = compile("fixes.slug", &source).expect_err(&source);
        assert!(
            error.message.ends_with(
                "the value may be `nil`; give a default with `??`, or declare `var n:num|nil`"
            ),
            "{}",
            error.message
        );
        assert_eq!(error.fixes().len(), 0);
        assert_eq!(error.suggestions().len(), 1);
        let applied = error.suggestions()[0].apply(&source).expect("applies");
        assert_eq!(applied, format!("{pick}var n = 1\n{fixed}\nn"));
        assert_eq!(run(&applied), slug_vm::Value::Int(0), "{applied}");
    }
    // A type with no obvious default is explained but given no suggestion.
    let source =
        "type S = {| x: num |}\nval pick = fn():S|nil { nil }\nvar s:S = {x: 1}\ns = pick()";
    let error = compile("fixes.slug", source).expect_err(source);
    assert!(
        error.message.contains("the value may be `nil`"),
        "{}",
        error.message
    );
    assert_eq!(error.suggestions().len(), 0);
}

#[test]
fn a_copy_is_rewritten_as_plus_parenthesized_where_plus_would_regroup() {
    let schema = "val p = {n: 1, m: 2}\n";
    for (copy, merge, value) in [
        // Where `+` keeps the grouping, it replaces `copy`.
        ("(p copy { n: 5 }).n", "(p + { n: 5 }).n", 5),
        ("p copy { n: 5 } == p", "p + { n: 5 } == p", 0),
        (
            "(p copy { n: 5 } copy { m: 6 }).m",
            "(p copy { n: 5 } + { m: 6 }).m",
            6,
        ),
        // Elsewhere, it is parenthesized.
        ("p copy { n: 5 }.n", "(p + { n: 5 }).n", 5),
        ("-p copy { n: 5 }.n + 10", "-(p + { n: 5 }).n + 10", 5),
        (
            "([p] :+ p copy { n: 5 })[1].n",
            "([p] :+ (p + { n: 5 }))[1].n",
            5,
        ),
        ("1 + p copy { n: 5 }.n", "1 + (p + { n: 5 }).n", 6),
    ] {
        let source = format!("{schema}{copy}");
        let error = compile("fixes.slug", &source).expect_err(&source);
        assert_eq!(error.code.as_str(), "removed_syntax", "{source}");
        assert_eq!(
            only_fix(&source).as_deref(),
            Some(format!("{schema}{merge}").as_str()),
            "{source}"
        );
        // Fixed throughout, it keeps its value.
        let mut fixed = source;
        while let Some(next) = compile("fixes.slug", &fixed).err().and_then(|error| {
            (error.code.as_str() == "removed_syntax")
                .then(|| error.fixes()[0].apply(&fixed).expect("fix applies"))
        }) {
            fixed = next;
        }
        let expected = if copy.contains("==") {
            slug_vm::Value::Bool(false)
        } else {
            slug_vm::Value::Int(value)
        };
        assert_eq!(run(&fixed), expected, "{fixed}");
    }
}

#[test]
fn an_error_construction_is_fixed_by_naming_each_argument() {
    for (source, fixed) in [
        (
            "val e = Error {type: \"t\", msg: \"m\"}\ne.msg",
            "val e = Error(type = \"t\", msg = \"m\")\ne.msg",
        ),
        (
            "val e = Error{msg: \"m: n\",\n  data: {a: [1, 2], b: {c: 3}}}\ne.msg",
            "val e = Error(msg = \"m: n\",\n  data = {a: [1, 2], b: {c: 3}})\ne.msg",
        ),
    ] {
        let error = compile("fixes.slug", source).expect_err(source);
        assert!(
            error.message.contains("`Error {...}` is removed"),
            "{}",
            error.message
        );
        assert_eq!(only_fix(source).as_deref(), Some(fixed), "{source}");
        assert_eq!(
            run(fixed),
            slug_vm::Value::string(if fixed.contains("m: n") { "m: n" } else { "m" }),
            "{fixed}"
        );
    }
}

#[test]
fn a_struct_declaration_is_fixed_to_a_closed_record_type() {
    for (source, fixed) in [
        (
            "val P = struct { x: num, name: str }\nval p = P { x: 1, name: \"a\" }\np.x",
            "type P = {| x: num, name: str |}\nval p = { x: 1, name: \"a\" }\np.x",
        ),
        (
            "val P = struct { x: num, tag = \"t\", on = true }\nval p = P { x: 1 }\np.x",
            "type P = {| x: num, tag: str, on: bool |}\nval p = { x: 1, tag: \"t\", on: true }\np.x",
        ),
    ] {
        let error = compile("fixes.slug", source).expect_err(source);
        assert_eq!(error.code.as_str(), "removed_syntax", "{source}");
        assert_eq!(only_fix(source).as_deref(), Some(fixed), "{source}");
        run(fixed);
    }
    // A generic schema, or a default computed at run time, is explained but
    // not rewritten.
    for source in [
        "val P = struct<T> { x: T }\n",
        "val f = fn() { 1 }\nval P = struct { x = f() }\n",
    ] {
        let error = compile("fixes.slug", source).expect_err(source);
        assert_eq!(error.code.as_str(), "removed_syntax", "{source}");
        assert!(error.fixes().is_empty(), "{source}");
    }
}

#[test]
fn a_struct_type_is_fixed_to_the_named_type() {
    let source = "enum K { P { x: num } }\nval f = fn(p:struct<K.P>):num { p.x }\n";
    let error = compile("fixes.slug", source).expect_err(source);
    assert_eq!(error.code.as_str(), "removed_syntax");
    assert_eq!(
        only_fix(source).as_deref(),
        Some("enum K { P { x: num } }\nval f = fn(p:K.P):num { p.x }\n")
    );
    // A bare `struct` names no type to write instead.
    let source = "val f = fn(p:struct):num { 1 }\n";
    let error = compile("fixes.slug", source).expect_err(source);
    assert_eq!(error.code.as_str(), "removed_syntax");
    assert!(error.fixes().is_empty());
}

#[test]
fn a_prefix_copy_is_fixed_by_writing_plus_after_the_value() {
    for (source, fixed) in [
        (
            "val p = {x: 1, y: 2}\nval q = copy p { y: 5 }\nq.x + q.y",
            "val p = {x: 1, y: 2}\nval q = p + { y: 5 }\nq.x + q.y",
        ),
        (
            "val m = {p: {x: 1, y: 2}}\nval q = copy m.p {\n  y: 5\n}\nq.x + q.y",
            "val m = {p: {x: 1, y: 2}}\nval q = m.p + {\n  y: 5\n}\nq.x + q.y",
        ),
    ] {
        let error = compile("fixes.slug", source).expect_err(source);
        assert!(
            error.message.contains("`copy` is removed"),
            "{}",
            error.message
        );
        assert_eq!(only_fix(source).as_deref(), Some(fixed), "{source}");
        assert_eq!(run(fixed), slug_vm::Value::Int(6), "{fixed}");
    }
    assert_eq!(only_fix("val q = copy p"), None);
}
