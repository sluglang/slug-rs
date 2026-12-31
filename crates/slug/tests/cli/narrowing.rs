//! Matches and narrowing: match constraints and coverage, nil tests, guards, and branches.

use super::*;

#[test]
fn matches_reifiable_type_constraints_and_narrows_case_bindings() {
    let path = fixture_path("match-type-constraints");
    fs::write(
        &path,
        "enum MarkerKind { Marker {} }\n\
         val classify = fn(value) match {\n\
           b: bool => if (b) { \"true\" } else { \"false\" }\n\
           {|first, second|}: map<str, str> => first + second\n\
           [head, ...]: list<num> => head\n\
           _: str|bytes => \"text\"\n\
           _: MarkerKind.Marker => \"struct\"\n\
           _: any => \"other\"\n\
           _ => \"nil\"\n\
         }\n\
         val takesBool = fn(value:bool) { value }\n\
         val narrowed = fn(value:any|nil) match {\n\
           b: bool => takesBool(b)\n\
           _ => false\n\
         }\n\
         val piped = true /> match { b: bool => b }\n\
         println(classify(true), classify({first: \"a\", second: \"b\"}), classify({first: \"a\", second: 2}), classify([7, 8]), classify([true]), classify(\"Slug\"), classify(MarkerKind.Marker {}), classify(1), classify(nil), narrowed(true), piped)\n",
    )
    .expect("write match type constraint source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run match type constraint source");
    fs::remove_file(path).expect("remove match type constraint source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "true ab other 7 other text struct other nil true true\n"
    );
}

#[test]
fn type_check_narrows_nilable_bindings_through_conditions() {
    let path = fixture_path("nil-control-flow-narrowing");
    fs::write(
        &path,
        "val use = fn(value:str):str { value + \"!\" }\n\
         val describe = fn(value:str|nil) {\n\
           if (value != nil) { use(value) } else { \"missing\" }\n\
         }\n\
         val describeEqual = fn(value:str|nil) {\n\
           if (value == nil) { \"missing\" } else { use(value) }\n\
         }\n\
         val reversedNotEqual = fn(value:str|nil) { if (nil != value) { use(value) } else { \"missing\" } }\n\
         val reversedEqual = fn(value:str|nil) { if (nil == value) { \"missing\" } else { use(value) } }\n\
         val andResult = fn(value:str|nil) { (value != nil) && use(value) }\n\
         val orResult = fn(value:str|nil) { (value == nil) || use(value) }\n\
         val composed = fn(value:str|nil) { (value != nil) && ((value != nil) && use(value)) }\n\
         val guarded = fn(value:str|nil) match { candidate if candidate != nil => use(candidate); _ => \"missing\" }\n\
         val nested = fn(value:str|nil) { if (value != nil) { if (value != nil) { use(value) } else { \"impossible\" } } else { \"missing\" } }\n\
         val shadowed = fn(value:str|nil) { if (value != nil) { val value:str = \"shadow\"; use(value) } else { \"missing\" } }\n\
         val assigned = fn(flag:bool) {\n\
           var value:str|nil = nil\n\
           if (flag) { value = \"left\" } else { value = \"right\" }\n\
           use(value)\n\
         }\n\
         println(describe(\"Slug\"), describe(nil), describeEqual(\"Slug\"), reversedNotEqual(\"reverse\"), reversedEqual(\"reverse\"), andResult(\"go\"), orResult(\"go\"), guarded(\"match\"), nested(\"nested\"), shadowed(\"outer\"), assigned(true))\n",
    )
    .expect("write nil narrowing source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run nil narrowing source");
    fs::remove_file(&path).expect("remove nil narrowing source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "Slug! missing Slug! reverse! reverse! go! go! match! nested! shadow! left!\n"
    );

    fs::write(
        &path,
        "val use = fn(value:str):str { value }\n\
         val invalid = fn(value:str|nil) {\n\
           if (value != nil) { use(value) }\n\
           use(value)\n\
         }\n",
    )
    .expect("write escaped nil narrowing source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run escaped nil narrowing source");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug: semantic error: expected str, got str|nil")
    );

    fs::write(
        &path,
        "val use = fn(value:str):str { value }\n\
         val incomplete = fn(flag:bool) {\n\
           var value:str|nil = nil\n\
           if (flag) { value = \"only\" }\n\
           use(value)\n\
         }\n",
    )
    .expect("write incomplete type-state source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run incomplete type-state source");
    fs::remove_file(path).expect("remove nil narrowing sources");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug: semantic error: expected str, got str|nil")
    );
}

#[test]
fn type_check_preserves_narrowing_after_terminating_if_branches() {
    let path = fixture_path("terminating-if-narrowing");
    fs::write(
        &path,
        "val use = fn(value:str):str { value + \"!\" }\n\
         val guard = fn(value:str|nil) {\n\
           if (value == nil) { return \"missing\" }\n\
           use(value)\n\
         }\n\
         val inverse = fn(value:str|nil) {\n\
           if (value != nil) { use(value) } else { return \"missing\" }\n\
           use(value)\n\
         }\n\
         println(guard(\"Slug\"), guard(nil), inverse(\"Flow\"))\n",
    )
    .expect("write terminating-if narrowing source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run terminating-if narrowing source");
    fs::remove_file(path).expect("remove terminating-if narrowing source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "Slug! missing Flow!\n"
    );
}

#[test]
fn type_check_treats_an_if_with_two_terminating_branches_as_terminating() {
    let path = fixture_path("terminating-if-expression");
    fs::write(
        &path,
        "val needs_str = fn(value:str):str { value }\n\
         val complete = fn(flag:bool):str {\n\
           if (flag) { return \"done\" } else { throw \"failed\" }\n\
           needs_str(42)\n\
         }\n\
         println(complete(true))\n",
    )
    .expect("write terminating-if expression source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run terminating-if expression source");
    fs::remove_file(path).expect("remove terminating-if expression source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "done\n");
}

#[test]
fn type_check_preserves_surviving_named_match_subject_facts() {
    let path = fixture_path("terminating-match-narrowing");
    fs::write(
        &path,
        "val use = fn(value:str):str { value + \"!\" }\n\
         val describe = fn(value:str|nil) {\n\
           match value { _:nil => return \"missing\"; text:str => use(text) }\n\
           use(value)\n\
         }\n\
         println(describe(\"Slug\"), describe(nil))\n",
    )
    .expect("write terminating-match narrowing source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run terminating-match narrowing source");
    fs::remove_file(path).expect("remove terminating-match narrowing source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "Slug! missing\n");
}

#[test]
fn type_check_keeps_guarded_match_facts_conservative_afterward() {
    let path = fixture_path("guarded-match-flow");
    fs::write(
        &path,
        "val use = fn(value:str):str { value }\n\
         val invalid = fn(value:str|nil) {\n\
           match value { text:str if true => use(text); _ => nil }\n\
           use(value)\n\
         }\n",
    )
    .expect("write guarded-match flow source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run guarded-match flow source");
    fs::remove_file(path).expect("remove guarded-match flow source");

    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug: semantic error: expected str, got str|nil")
    );
}

#[test]
fn type_check_preserves_facts_through_nested_guard_and_match_flow() {
    let path = fixture_path("nested-flow-narrowing");
    fs::write(
        &path,
        "val use = fn(value:str):str { value + \"!\" }\n\
         val describe = fn(value:str|num|nil) {\n\
           if (value == nil) { return \"missing\" }\n\
           match value { text:str => use(text); number:num => \"number\" }\n\
         }\n\
         println(describe(\"Slug\"), describe(1), describe(nil))\n",
    )
    .expect("write nested-flow narrowing source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run nested-flow narrowing source");
    fs::remove_file(path).expect("remove nested-flow narrowing source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "Slug! number missing\n"
    );
}

#[test]
fn type_check_preserves_nominal_identity_when_narrowing_flow_facts() {
    let path = fixture_path("nominal-flow-narrowing");
    fs::write(
        &path,
        "enum SKind { S {} }\n\
         enum TKind { T {} }\n\
         val use = fn(value:SKind.S|TKind.T):str { \"ready\" }\n\
         val describe = fn(value:SKind.S|TKind.T|nil) {\n\
           if (value == nil) { return \"missing\" }\n\
           use(value)\n\
         }\n\
         println(describe(SKind.S {}), describe(TKind.T {}), describe(nil))\n",
    )
    .expect("write nominal-flow narrowing source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run nominal-flow narrowing source");
    fs::remove_file(path).expect("remove nominal-flow narrowing source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "ready ready missing\n"
    );
}

#[test]
fn type_check_reports_closed_match_coverage_without_changing_dynamic_matches() {
    let path = fixture_path("match-coverage");
    fs::write(
        &path,
        "enum SKind { S {} }\n\
         enum TKind { T {} }\n\
         val classify = fn(value:str|nil) { match value { _:str => \"str\"; _:nil => \"nil\" } }\n\
         val guarded = fn(value:str|nil) { match value { _:str if true => \"guarded\"; _:str => \"str\"; _:nil => \"nil\" } }\n\
         val schema = fn(value:SKind.S|TKind.T) { match value { _:SKind.S => \"s\"; _:TKind.T => \"t\" } }\n\
         val structural = fn(values:list<num>) { match values { [head, ...] => head; [] => nil } }\n\
         println(classify(\"Slug\"), classify(nil), guarded(\"Slug\"), schema(SKind.S {}), schema(TKind.T {}), structural([]))\n",
    )
    .expect("write covered match source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run covered match source");
    fs::remove_file(&path).expect("remove covered match source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "str nil guarded s t nil\n"
    );

    for (source, expected) in [
        (
            "val value:str|nil = nil\nmatch value { _:str => \"str\" }\n",
            "non-exhaustive match; missing nil",
        ),
        (
            "val value:str|nil = nil\nmatch value { _:str => \"str\"; _:num => \"num\"; _:nil => \"nil\" }\n",
            "match case cannot match remaining type nil",
        ),
        (
            "val value:str|nil = nil\nmatch value { _:str => \"str\"; _:nil => \"nil\"; _ => \"never\" }\n",
            "match case is unreachable",
        ),
    ] {
        fs::write(&path, source).expect("write invalid match coverage source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run invalid match coverage source");
        assert_eq!(output.status.code(), Some(1));
        assert!(
            String::from_utf8(output.stderr)
                .unwrap()
                .starts_with(&format!("slug: semantic error: {expected}"))
        );
    }
    fs::remove_file(path).expect("remove invalid match coverage source");
}

#[test]
fn rejects_non_reifiable_match_type_constraints() {
    let path = fixture_path("invalid-match-type-constraint");
    fs::write(&path, "match value { _: fn(num):num => true }\n")
        .expect("write invalid match type constraint source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run invalid match type constraint source");
    fs::remove_file(path).expect("remove invalid match type constraint source");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug: semantic error: match type constraint is not runtime-checkable")
    );
}

#[test]
fn match_bindings_exclude_types_matched_by_earlier_cases() {
    let path = fixture_path("match-binding-narrowing");
    let run = |source: &str| {
        fs::write(&path, source).expect("write match narrowing source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run match narrowing source");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    // After `nil =>`, the binding, a wildcard's subject name, and a binding
    // after a constrained case are all `str`.
    let (code, stdout, stderr) = run("val g = fn(x:str|nil):str|nil { x }\n\
         val f = fn(p:str|nil):str { match g(p) { nil => \"none\" ; line => line } }\n\
         val h = fn(p:str|nil):str { val v = g(p)\n match v { nil => \"none\" ; _ => v } }\n\
         val k = fn(p:str|nil):nil { match g(p) { s: str => nil ; other => other } }\n\
         println(f(\"a\"), f(nil), h(\"b\"), k(nil))\n");
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "a none b nil\n");

    // A guarded case may not match, so it narrows nothing, and the error
    // covers the expression that produced the result.
    let (code, _, stderr) = run("val g = fn(x:str|nil):str|nil { x }\n\
         val f = fn(p:str|nil, q:bool):str {\n  match g(p) { nil if q => \"\" ; line => line }\n}\n");
    fs::remove_file(&path).expect("remove match narrowing source");
    assert_eq!(code, Some(1));
    assert!(stderr.contains("expected str, found str|nil"), "{stderr}");
    assert!(stderr.contains(":3:3\n"), "{stderr}");
}

#[test]
fn a_match_case_that_narrows_nothing_keeps_the_subject_type_it_reached() {
    let path = fixture_path("match-survivor-types");
    // The second case narrows nothing, so after the first match `body` may
    // still be anything but a string, and the second match's wildcard is
    // reachable. A case that returns still narrows what follows.
    fs::write(
        &path,
        "val kind = fn(body:str|bytes) {\n\
           val size = match body { text:str => 1; other => 2 }\n\
           match body { _:str => \"text\"; _ => \"other\" }\n\
         }\n\
         val next = fn(x:num|nil) {\n\
           match x { nil => return 0; _ => nil }\n\
           x + 1\n\
         }\n\
         println(kind(\"s\"), kind(0x\"00\"), next(2), next(nil))\n",
    )
    .expect("write match survivor source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run match survivor source");
    fs::remove_file(&path).expect("remove match survivor source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "text other 3 0\n"
    );
}

#[test]
fn nil_tests_combined_with_and_or_and_not_narrow_each_binding() {
    let path = fixture_path("combined-nil-tests");
    fs::write(
        &path,
        "val both = fn(a:num|nil, b:num|nil):num {\n\
             if (a != nil && b != nil) { a + b } else { 0 }\n\
         }\n\
         val either = fn(a:num|nil, b:num|nil):num {\n\
             if (a == nil || b == nil) { return 0 }\n\
             a + b\n\
         }\n\
         val negated = fn(a:num|nil):num { if (!(a == nil)) { a } else { 1 } }\n\
         val member = fn(r:map<str, num>):num { if (r.x != nil && r.y != nil) { r.x + r.y } else { 0 } }\n\
         println(both(1, 2), both(nil, 2), either(3, 4), either(3, nil), negated(5), negated(nil), member({x: 1, y: 2}))\n",
    )
    .expect("write combined nil test source");
    let output = slug().arg(&path).output().expect("run combined nil tests");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "3 0 7 0 5 1 3\n");

    // Either side of a holding `||` may be nil.
    fs::write(
        &path,
        "val f = fn(a:num|nil, b:num|nil):num { if (a != nil || b != nil) { a + b } else { 0 } }\n",
    )
    .expect("write disjunction source");
    let output = slug().arg(&path).output().expect("run disjunction source");
    fs::remove_file(&path).expect("remove combined nil test source");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("operator `+` does not accept num|nil"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_nil_test_narrows_a_member_of_an_immutable_binding() {
    let path = fixture_path("member-narrowing");
    let run = |source: &str| {
        fs::write(&path, source).expect("write member narrowing source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run member narrowing source");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let prelude = "val f = fn(n:num):{error: map<str, any|nil>|nil} { if (n > 0) { {error: {at: 1}} } else { {error: nil} } }\n";

    // A member tested against nil, by `.` or `[]`, through `&&`, past an early
    // return, and inside a function defined on the narrowed path.
    let (code, stdout, stderr) = run(&format!(
        "{prelude}\
         val r = f(1)\n\
         if (r.error != nil) {{ println(r.error + {{kind: \"dot\"}}) }}\n\
         if (r[\"error\"] != nil) {{ println(r[\"error\"] + {{kind: \"index\"}}) }}\n\
         val check = fn(result:{{error: map<str, any|nil>|nil}}) {{\n\
             if (result.error == nil) {{ return \"ok\" }}\n\
             result.error + {{kind: \"early\"}}\n\
         }}\n\
         println(check(r), check(f(0)))\n\
         val both = fn(a:{{x: num|nil}}) {{ if (a.x != nil && a.x > 1) {{ \"big\" }} else {{ \"small\" }} }}\n\
         println(both({{x: 2}}), both({{x: nil}}))\n\
         if (r.error != nil) {{ val later = fn() {{ r.error + {{kind: \"closure\"}} }}\nprintln(later()) }}\n"
    ));
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(
        stdout,
        "{\"at\": 1, \"kind\": \"dot\"}\n\
         {\"at\": 1, \"kind\": \"index\"}\n\
         {\"at\": 1, \"kind\": \"early\"} ok\n\
         big small\n\
         {\"at\": 1, \"kind\": \"closure\"}\n"
    );

    // A `var`'s member, and a member after branches that disagree, stay
    // possibly nil.
    for source in [
        "var v = f(1)\nif (v.error != nil) { v.error + {kind: \"x\"} }\n",
        "val r = f(1)\nif (r.error != nil) { 1 } else { 2 }\nr.error + {kind: \"x\"}\n",
    ] {
        let (code, _, stderr) = run(&format!("{prelude}{source}"));
        assert_eq!(code, Some(1), "{source}");
        assert!(
            // The member may still be nil.
            stderr.contains("|nil and {| kind: str |}"),
            "{source}: {stderr}"
        );
    }
    fs::remove_file(&path).expect("remove member narrowing source");
}

#[test]
fn branches_rejoin_with_the_union_of_their_types() {
    let path = fixture_path("branch-merge");
    let run = |source: &str| {
        fs::write(&path, source).expect("write branch merge source");
        let output = slug().arg(&path).output().expect("run branch merge source");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    // A branch that assigns `nil` to a narrowed `var` makes it possibly nil
    // again after the branches rejoin, where it previously kept the narrowed
    // type and failed only when that branch ran.
    let (code, _, stderr) = run("val f = fn(c:bool) {\n\
           var x:num|nil = 5\n\
           if (x != nil) {\n\
             if (c) { x = nil }\n\
             x + 1\n\
           }\n\
         }\n");
    assert_eq!(code, Some(1));
    assert!(
        stderr.contains("operator `+` does not accept num|nil and num"),
        "{stderr}"
    );

    // Branches that agree keep their type, and narrowing in both keeps it.
    let (code, stdout, stderr) = run("val f = fn(c:bool) {\n\
           var x:num|nil = nil\n\
           if (c) { x = 1 } else { x = 2 }\n\
           val y:num = x\n\
           y + 1\n\
         }\n\
         val g = fn(v:num|nil) {\n\
           if (v == nil) { return 0 }\n\
           if (v > 1) { v } else { v + 1 }\n\
         }\n\
         println(f(true), f(false), g(nil), g(5), g(1))\n");
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "2 3 0 5 2\n");
    fs::remove_file(&path).expect("remove branch merge source");
}

#[test]
fn nil_coalescing_removes_nil_from_the_left_type() {
    let path = fixture_path("nil-coalescing-types");
    let run = |source: &str| {
        fs::write(&path, source).expect("write nil coalescing type source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run nil coalescing type source");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let (code, stderr) =
        run("val maybe = fn(x:str|nil):str|nil { x }\nval s:str = maybe(nil) ?? \"\"\n");
    assert_eq!(code, Some(0), "{stderr}");
    let (code, stderr) =
        run("val maybe = fn(x:str|nil):str|nil { x }\nval n:num = maybe(nil) ?? 0\n");
    fs::remove_file(&path).expect("remove nil coalescing type source");
    assert_eq!(code, Some(1));
    assert!(stderr.contains("expected num, found num|str"), "{stderr}");
}

#[test]
fn a_nil_case_covers_nil() {
    let path = fixture_path("nil-covers-nil");
    fs::write(
        &path,
        "val f = fn(v:num|nil):num {\n\
           match v {\n\
             nil => 0\n\
             n:num => n\n\
           }\n\
         }\n\
         println(f(3), f(nil))\n",
    )
    .expect("write nil covers nil");
    let output = slug().arg(&path).output().expect("run nil covers nil");
    fs::remove_file(&path).expect("remove nil covers nil");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "3 0\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_call_that_only_throws_narrows_what_follows_it() {
    let path = fixture_path("never-narrows");
    fs::write(
        &path,
        "val fail = fn(why:str) { throw why }\n\
         val double = fn(v:num|nil):num {\n\
           if (v == nil) { fail(\"no value\") }\n\
           v * 2\n\
         }\n\
         println(double(4))\n",
    )
    .expect("write never narrows");
    let output = slug().arg(&path).output().expect("run never narrows");
    fs::remove_file(&path).expect("remove never narrows");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "8\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_test_of_a_var_stops_holding_when_the_var_may_change() {
    let directory = fixture_path("var-may-change");
    fs::create_dir_all(&directory).expect("create fixture directory");
    let path = directory.join("main.slug");
    fs::write(
        directory.join("state.slug"),
        "export var x:num|nil = 1\nexport val clear = fn() { x = nil }\n",
    )
    .expect("write module");
    let run = |body: &str| {
        fs::write(
            &path,
            format!(
                "val f = fn(n:num):num {{ n + 1 }}\n\
                 var x:num|nil = 1\n\
                 val clear = fn() {{ x = nil }}\n\
                 {body}\n"
            ),
        )
        .expect("write source");
        let output = slug().arg(&path).output().expect("run source");
        (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };

    // Each of these runs code that sets `x` to `nil` before reading it.
    for body in [
        "if (x != nil) { clear(); f(x) }",
        "val outer = fn() { clear() }\nif (x != nil) { outer(); f(x) }",
        "val go = fn(g:fn():num|nil) { g() }\nif (x != nil) { go(clear); f(x) }",
        "val ops = {go: clear}\nif (x != nil) { ops.go(); f(x) }",
        "x = 5\nclear()\nf(x)",
        "if (x != nil) { nursery { val t = spawn { clear() }\n select { await t } }\n f(x) }",
        "if (x != nil) { if (true) { clear() }; f(x) }",
        "if (x != nil) { match 1 { _ => { x = nil } }; f(x) }",
        "if (x != nil) { match x { n:num => { clear() } }; f(x) }",
        "if (x != nil) { true && { x = nil; true }; f(x) }",
        "val reset = fn():bool { x = nil; true }\nif (x != nil && reset()) { f(x) }",
        "if (x != nil) { 1 /> fn(n) { x = nil }; f(x) }",
        "val g = fn() { defer { x = nil }; nil }\nif (x != nil) { g(); f(x) }",
        "if (x != nil) { { defer { x = nil }; nil }; f(x) }",
        "val g = fn() { if (x != nil) { defer onerror(e) { f(x) }; clear(); throw Error(\"boom\") }\n 0 }",
        "val g = fn() { x = nil; defer onerror(e) { x = 5; 0 }; f(x) }",
        "val no = fn():bool { x = nil; false }\nif (x != nil) { match 1 { _ if no() => 0; _ => f(x) } }",
        "val no = fn():bool { x = nil; false }\nmatch x { nil => 0; _ if no() => 0; _ => f(x) }",
        "val reset = fn(n:num):bool { x = nil; true }\nif (x != nil && (1 /> reset)) { f(x) }",
        "val y:num|nil = 1\nx = nil\ny ?? { x = 5; 1 }\nf(x)",
        "val state = import(\"state\")\nif (state.x != nil) { state.clear(); f(state.x) }",
    ] {
        let (_, stderr) = run(body);
        assert!(stderr.contains("semantic error"), "{body}: {stderr}");
    }

    // Nothing here can change `x` between the test and the read.
    for body in [
        "if (x != nil) { println(f(x)) }",
        "val log = fn() { nil }\nif (x != nil) { log(); println(f(x)) }",
        "if (x != nil) { println(f(x)); clear() }",
        "val on = fn():bool { true }\nif (on() && x != nil) { println(f(x)) }",
        "val now = x\nif (now != nil) { clear(); println(f(now)) }",
        "if (x != nil) { { defer { x = nil }; println(f(x)) } }",
        "val g = fn() {\n if (x != nil) { match 2 { 1 => { x = nil; return 0 }; _ => nil }\n println(f(x)) }\n 0 }\ng()",
    ] {
        let (stdout, stderr) = run(body);
        assert_eq!(stdout, "2\n", "{body}: {stderr}");
    }
    fs::remove_dir_all(directory).expect("remove fixtures");
}

#[test]
fn a_right_side_that_only_sometimes_runs_does_not_end_its_block() {
    let prelude = "val f = fn(x:str):str|nil { x }\n\
                   val die = fn() { throw \"no\" }\n";
    let wrong = [
        "val a = f(\"x\") ?? throw \"no\"\nval n:num = a\n",
        "val g = fn() {\n val a = f(\"x\") ?? throw \"no\"\n val n:num = a\n }\n",
        "val g = fn() {\n val a = f(\"x\") ?? throw \"no\"\n val n:num = \"later\"\n }\n",
        "val g = fn() {\n val a = f(\"x\") ?? return 0\n val n:num = a\n 1\n }\n",
        "val g = fn() {\n val a = f(\"x\") ?? die()\n val n:num = a\n }\n",
        "val g = fn(t:bool) {\n val a = t || die()\n val n:num = a\n }\n",
        "val g = fn(t:bool) {\n val a = t && die()\n val n:num = a\n }\n",
        "val g = fn(x:str) { f(x) ?? throw \"no\" }\nval n:num = g(\"x\")\n",
        "val g = fn(n:num) { n == 0 || g(n - 1) }\nval n:num = g(3)\n",
        "val g = fn(n:num) { f(\"x\") ?? g(n - 1) }\nval n:num = g(3)\n",
    ];
    for (index, body) in wrong.iter().enumerate() {
        let path = fixture_path(&format!("short-circuit-never-{index}"));
        fs::write(&path, format!("{prelude}{body}")).expect("write source");
        let output = slug().arg(&path).output().expect("run source");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "accepted: {body}");
        assert!(error.contains("expected num"), "{body}: {error}");
    }

    let path = fixture_path("short-circuit-never-used");
    fs::write(
        &path,
        format!(
            "{prelude}\
             val a:str = f(\"a\") ?? throw \"no\"\n\
             val b = f(\"b\") ?? die()\n\
             val g = fn(x:str|nil):str {{ val c = x ?? return \"none\"\n c }}\n\
             println(a, b, g(nil), g(\"c\"))\n"
        ),
    )
    .expect("write source");
    let output = slug().arg(&path).output().expect("run source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "a b none c\n");
}
