//! Inference and checking of values, functions, calls, and types across modules.

use super::*;

#[test]
fn standard_results_read_through_the_pipeline() {
    let path = fixture_path("standard-results");
    fs::write(
        &path,
        "val {Result, or, orElse, orThrow} = import(\"slug.std\")\n\
         val parse = fn(text:str):Result<num, str> {\n\
           if (text == \"\") { Result.Error { error: \"empty\" } } else { Result.Ok { value: len(text) } }\n\
         }\n\
         val name:str|nil = nil\n\
         val held:Result<str|nil, str> = Result.Ok { value: name }\n\
         val maybe:num|nil = parse(\"\") /> or(nil)\n\
         val main = fn() {\n\
           println(parse(\"abc\") /> or(0), parse(\"\") /> or(0), maybe, held /> or(\"none\"))\n\
           println(parse(\"\") /> orElse(fn(e:str):num { len(e) }))\n\
           println(parse(\"ab\") /> orThrow(fn(e) { Error(type = \"parse\", msg = e) }))\n\
           parse(\"\") /> orThrow(fn(e) { Error(type = \"parse\", msg = e) })\n\
         }\n",
    )
    .expect("write standard results");
    let output = slug().arg(&path).output().expect("run standard results");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "3 0 nil nil\n5\n2\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("\"type\": \"parse\", \"msg\": \"empty\""),
        "{stderr}"
    );

    // `nil` widens an inferred type argument, and the result says so.
    fs::write(
        &path,
        "val {Result, or} = import(\"slug.std\")\n\
         val r:Result<num, str> = Result.Error { error: \"x\" }\n\
         val n:num = r /> or(nil)\n",
    )
    .expect("write widened result");
    let output = slug().arg(&path).output().expect("run widened result");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("expected num, got num|nil")
    );
    fs::remove_file(&path).expect("remove standard results source");
}

#[test]
fn function_literals_take_parameter_types_from_where_they_are_used() {
    let path = fixture_path("expected-function-literals");
    let prelude = "val mapped = fn<T, U>(xs:list<T>, f:fn(T):U, i:num = 0, acc:list<U> = []):list<U> {\n\
                     if (i == len(xs)) { acc } else { recur(xs, f, i + 1, acc :+ f(xs[i])) }\n\
                   }\n\
                   val apply = fn(f:fn(num):num):num { f(3) }\n";
    fs::write(
        &path,
        format!(
            "{prelude}\
             val names = mapped([1, 2, 3], fn(n) {{ \"#\" + n }})\n\
             val lengths:list<num> = mapped(names, fn(s) {{ len(s) }})\n\
             val doubled = [1, 2] /> mapped(fn(n) {{ n * 2 }})\n\
             val inc:fn(num):num = fn(x) {{ x + 1 }}\n\
             println(names, lengths, doubled, apply(fn(x) {{ x + 1 }}), inc(2))\n"
        ),
    )
    .expect("write expected function literals");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run expected function literals");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "[\"#1\", \"#2\", \"#3\"] [2, 2, 2] [2, 4] 4 3\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for (source, message) in [
        // `U` is inferred from the literal's result.
        (
            "val r:list<str> = mapped([1, 2], fn(n) { n * 2 })",
            "expected str, got num (generic U was inferred as str)",
        ),
        // `s` is a `str`, from the list.
        ("mapped([\"a\"], fn(s) { s - 2 })", "expected num, got str"),
        (
            "apply(fn(x) { x + \"!\" })",
            "operator `+` does not accept num and str",
        ),
        (
            "val inc:fn(num):num = fn(x) { x + 1 }\ninc(\"s\")",
            "expected num, got str",
        ),
    ] {
        fs::write(&path, format!("{prelude}{source}\n")).expect("write literal error");
        let output = slug().arg(&path).output().expect("run literal error");
        assert_eq!(output.status.code(), Some(1), "{source}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(message), "{source}: {stderr}");
    }
    fs::remove_file(&path).expect("remove expected function literal source");
}

#[test]
fn a_match_body_binds_its_arguments_with_their_types() {
    let path = fixture_path("typed-match-body");
    let prelude = "val mapped = fn<T, U>(xs:list<T>, f:fn(T):U, acc:list<U> = []):list<U> match {\n\
                     [[], ...] => acc\n\
                     [[h, ...t], ...] => recur(t, f, acc :+ f(h))\n\
                   }\n";
    fs::write(
        &path,
        format!(
            "{prelude}\
             val names = mapped([1, 2, 3], fn(n) {{ \"#\" + n }})\n\
             println(names, mapped(names, fn(s) {{ len(s) }}))\n"
        ),
    )
    .expect("write typed match body");
    let output = slug().arg(&path).output().expect("run typed match body");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "[\"#1\", \"#2\", \"#3\"] [2, 2, 2]\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::write(
        &path,
        "val t = fn(xs:list<str>, n:num):num match {\n  [[h, ...rest], m] => h - m\n  _ => 0\n}\n",
    )
    .expect("write mistyped match body");
    let output = slug().arg(&path).output().expect("run mistyped match body");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("expected num, got str")
    );
    fs::remove_file(&path).expect("remove typed match body source");
}

#[test]
fn an_annotation_on_a_call_fills_in_what_its_arguments_leave_open() {
    let path = fixture_path("expected-call-results");
    fs::write(
        &path,
        "val {reduce, find} = import(\"slug.std\")\n\
         val names:list<str> = reduce([1, 2], [], fn(acc, n) { acc :+ (\"#\" + n) })\n\
         val lengths:list<num> = [\"a\", \"bb\"] /> reduce([], fn(acc, s) { acc :+ len(s) })\n\
         val found:num|nil = find([nil, 3, 4], fn(v) { v != nil && v > 3 })\n\
         println(names, lengths, found, int(3.7) + 1)\n",
    )
    .expect("write expected call results");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run expected call results");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "[\"#1\", \"#2\"] [1, 2] 4 4\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for (source, message) in [
        // The accumulator is a `list<str>`, from the annotation, not `[]`.
        (
            "val {reduce} = import(\"slug.std\")\nval names:list<str> = reduce([1, 2], [], fn(acc, n) { acc :+ n })",
            "expected list<str>, got list<num|str> (generic A was inferred as list<str>)",
        ),
        (
            "val n = int(3) + \"x\"",
            "operator `+` does not accept num and str",
        ),
    ] {
        fs::write(&path, format!("{source}\n")).expect("write expected call error");
        let output = slug().arg(&path).output().expect("run expected call error");
        assert_eq!(output.status.code(), Some(1), "{source}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(message), "{source}: {stderr}");
    }
    fs::remove_file(&path).expect("remove expected call result source");
}

#[test]
fn pipes_values_into_calls_and_subjectless_matches() {
    let path = fixture_path("pipeline");
    fs::write(
        &path,
        "val add = fn(first:num, second:num):num { first + second }\nval double = fn(value:num):num { value * 2 }\nval total = 2 /> add(3) /> double\nval first = [1, 2, 3] /> match {\n  [head, ...] => head\n  [] => 0\n}\nprintln(total, first)\n",
    )
    .expect("write pipeline source");
    let output = slug().arg(&path).output().expect("run pipeline source");
    fs::remove_file(&path).expect("remove pipeline source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "10 1\n");

    fs::write(&path, "1 /> match 2 { _ => 3 }\n").expect("write invalid pipeline match source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run invalid pipeline match source");
    fs::remove_file(path).expect("remove invalid pipeline match source");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug: semantic error: pipeline match must omit its subject")
    );
}

#[test]
fn evaluates_checked_bitwise_and_shift_operators() {
    let path = fixture_path("bitwise-and-shifts");
    fs::write(
        &path,
        "println(6 & 3, 4 | 1, 6 ^ 3, ~0, 1 << 4, -8 >> 2, 0x\"ff00\" & 0x\"0ff0\", 0x\"ff\" ^ 0x\"0000\", 255 & 0x\"0ff0\", ~0x\"00ff\")\n",
    )
        .expect("write bitwise source");
    let output = slug().arg(&path).output().expect("run bitwise source");
    fs::remove_file(&path).expect("remove bitwise source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "2 5 5 -1 16 -2 0x\"0f00\" 0x\"ffff\" 0x\"0ff0\" 0x\"ff00\"\n"
    );

    for source in ["1 << -1\n", "1 << 64\n", "1.5 & 1\n", "~true\n"] {
        fs::write(&path, source).expect("write invalid bitwise source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run invalid bitwise source");
        assert_eq!(output.status.code(), Some(1));
        assert!(
            String::from_utf8(output.stderr)
                .unwrap()
                .starts_with("slug:")
        );
    }
    fs::remove_file(path).expect("remove invalid bitwise source");
}

#[test]
fn fused_local_constant_operations_match_their_standalone_forms() {
    let path = fixture_path("fused-local-constant");
    let run = |source: &str| {
        fs::write(&path, source).expect("write fused operation source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run fused operation source");
        (
            output.status.code(),
            String::from_utf8(output.stdout).expect("stdout is UTF-8"),
            String::from_utf8(output.stderr).expect("stderr is UTF-8"),
        )
    };
    let (code, stdout, stderr) = run(
        "val numbers = fn(x:num) { [x + 1, x - 1, x * 2, x / 2, x % 3, x == 4, x > 1, x < 1] }\n\
         val generic = fn(x:str) { [x + \"!\", x == \"a\"] }\n\
         val drop = fn(m: map) { m - \"a\" }\n\
         val build = fn(n:num, text:str):str { if (n == 0) { text } else { recur(n - 1, text + \"ab\") } }\n\
         println(numbers(4), numbers(4.5))\n\
         println(generic(\"a\"), drop({a: 1, b: 2}), len(build(1000, \"\")))\n",
    );
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(
        stdout,
        "[5, 3, 8, 2, 1, true, true, false] [5.5, 3.5, 9, 2.25, 1.5, false, true, false]\n\
         [\"a!\", true] {\"b\": 2} 2000\n"
    );

    fs::remove_file(&path).expect("remove fused operation source");
}

#[test]
fn full_positional_calls_skip_defaults_and_pipelines_prepend_their_value() {
    let path = fixture_path("positional-defaults");
    fs::write(
        &path,
        "val f = fn(a:num, b:num = 10, c:num = a + b):list<num> { [a, b, c] }\n\
         val loop = fn(n:num, acc:list<num> = []):list<num> { if (n == 0) { acc } else { recur(n - 1, acc :+ n) } }\n\
         val v = fn(a:num, ...rest:num):[num, list<num>] { [a, rest] }\n\
         println(f(1), f(1, 2), f(1, 2, 3), loop(3), loop(2, [9]))\n\
         println(v(1), v(1, 2), 5 /> f(), 5 /> f(6, 7), 1 /> v(2, 3))\n",
    )
    .expect("write positional defaults source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run positional defaults source");
    fs::remove_file(path).expect("remove positional defaults source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "[1, 10, 11] [1, 2, 3] [1, 2, 3] [3, 2, 1] [9, 2, 1]\n\
         [1, []] [1, [2]] [5, 10, 15] [5, 6, 7] [1, [2, 3]]\n"
    );
}

#[test]
fn keys_is_an_implicit_builtin_and_not_a_slug_std_export() {
    let path = fixture_path("keys-builtin");
    fs::write(
        &path,
        "val std = import(\"slug.std\")\n\
         val mixed = {name: \"Slug\", [7]: \"seven\", [true]: \"yes\"}\n\
         val pair = fn(values:list<any|nil>) { match values { [\"a\", \"b\"] => \"a and b\"; [\"b\", \"a\"] => \"a and b\"; _ => \"other\" } }\n\
         println(len(keys(mixed)), keys<str, num>({}), pair(keys({b: 2, a: 1})))\n\
         println(keys({k: 1}), true)\n\
         val shadow = fn(keys:str) { keys }\n\
         println(shadow(\"local wins\"))\n",
    )
    .expect("write keys builtin source");
    let output = slug().arg(&path).output().expect("run keys builtin source");
    fs::remove_file(path).expect("remove keys builtin source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "3 [] a and b\n[\"k\"] true\nlocal wins\n"
    );
}

#[test]
fn recursive_function_variables_accept_reassignment() {
    let path = fixture_path("recursive-function-variable");
    let run = |source: &str| {
        fs::write(&path, source).expect("write recursive function variable source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run recursive function variable source");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    // The recursive function's result is not inferred, so any function with
    // the same parameters may replace it, at module level or locally.
    let (code, stdout, stderr) = run(
        "var f = fn(n:num):str { if (n == 0) { \"old\" } else { f(n - 1) } }\n\
         val first = f(1)\n\
         f = fn(n:num):str { \"new\" }\n\
         val local = fn() {\n\
           var g = fn(n:num):str { if (n == 0) { \"old\" } else { g(n - 1) } }\n\
           g = fn(n:num):str { \"new\" }\n\
           g(0)\n\
         }\n\
         println(first, f(0), local())\n",
    );
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "old new new\n");

    // Known results must still match.
    let (code, _, stderr) = run("var g = fn(n:num):num { n }\ng = fn(n:num):str { \"x\" }\n");
    fs::remove_file(&path).expect("remove recursive function variable source");
    assert_eq!(code, Some(1));
    assert!(
        stderr.contains("expected fn(num):num, found fn(num):str"),
        "{stderr}"
    );
}

#[test]
fn early_returns_join_and_check_a_functions_result() {
    let path = fixture_path("early-return-results");
    let run = |source: &str| {
        fs::write(&path, source).expect("write early return source");
        let output = slug().arg(&path).output().expect("run early return source");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    // A recursive helper that returns early has its returns' type, not
    // `never`, and a return inside a match case or an onerror handler counts.
    let (code, stdout, stderr) = run("val peel = fn(n:num, out:list<num>):list<num> {\n\
           if (n == 0) { return out }\n\
           recur(n - 1, out :+ n)\n\
         }\n\
         val pick = fn(x:num):str { match x { 0 => { return \"zero\" }\n _ => \"other\" } }\n\
         val rescue = fn():str {\n\
           defer onerror(e) { return match e { {msg: m:str} => m; _ => throw e } }\n\
           throw Error(type = \"t\", msg = \"caught\")\n\
         }\n\
         println(peel(3, [])[0], pick(0), rescue())\n");
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "3 zero caught\n");

    // An early return's type is part of the inferred result.
    let (code, _, stderr) =
        run("val f = fn(n:num) {\n  if (n == 0) { return \"a\" }\n  5\n}\nval x:num = f(0)\n");
    assert_eq!(code, Some(1));
    assert!(stderr.contains("expected num, found num|str"), "{stderr}");

    // A declared result is checked at each return.
    let (code, _, stderr) =
        run("val f = fn(n:num):num {\n  if (n == 0) { return \"zero\" }\n  n\n}\n");
    fs::remove_file(&path).expect("remove early return source");
    assert_eq!(code, Some(1));
    assert!(stderr.contains("expected num, found str"), "{stderr}");
    assert!(stderr.contains(":2:24\n"), "{stderr}");
}

#[test]
fn a_nil_first_value_takes_its_var_type_from_the_first_assignment() {
    let path = fixture_path("nil-first-value");
    let run = |source: &str| {
        fs::write(&path, source).expect("write nil first value source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run nil first value source");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    // A `var` that starts as `nil` takes `nil` with the type of its first
    // assignment, even one in a closure, and an accumulator's is found from
    // its other assignments; an annotated `var` keeps its annotation; a
    // field that starts as `nil` may hold anything; and a `val` stays
    // exactly `nil`.
    let (code, stdout, stderr) = run("var best = nil\n\
         best = 5\n\
         val first:num = best\n\
         best = nil\n\
         var held = nil\n\
         val keep = fn(v:num) { held = v }\n\
         keep(2)\n\
         val doubled = if (held != nil) { held * 2 } else { 0 }\n\
         var count = nil\n\
         val bump = fn() { if (count == nil) { count = 0 } else { count = count + 1 } }\n\
         bump()\n\
         bump()\n\
         var mixed:num|str|nil = nil\n\
         mixed = 5\n\
         mixed = \"s\"\n\
         val none = nil\n\
         val kept:str|nil = none\n\
         enum SKind { S { e = nil, n = 0 } }\n\
         println(first, best, doubled, count, mixed, kept, SKind.S { e: \"text\" }.e, SKind.S { e: {k: 1} }.e)\n");
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "5 nil 4 1 s nil text {\"k\": 1}\n");

    // A later assignment of another type is a mismatch where it is written,
    // and a mismatch at a use names the first assignment. The first
    // assignment is the first written, even in a closure that runs later.
    for (source, message) in [
        (
            "var best = nil\nbest = 5\nbest = \"s\"\n",
            "expected num|nil, got str: `best` is `num|nil`, from its first value `nil` and \
             its first assignment at 2:8; to hold both, declare `var best:num|str|nil = nil`",
        ),
        (
            "var best = nil\nbest = 5\nval s:str = best\n",
            "expected str, got num: `best` is `num|nil`, from its first value `nil` and its \
             first assignment at 2:8",
        ),
        (
            "var x = nil\nval later = fn() { x = \"late\" }\nx = 5\n",
            "expected str|nil, got num: `x` is `str|nil`, from its first value `nil` and its \
             first assignment at 2:24",
        ),
    ] {
        let (code, _, stderr) = run(source);
        assert_eq!(code, Some(1), "{source}");
        assert!(stderr.contains(message), "{source}: {stderr}");
    }

    // A concrete first value still fixes the type.
    for source in [
        "var x = 0\nx = \"s\"\n",
        "var x = 0\nx = nil\n",
        "enum SKind { S { n = 0 } }\nSKind.S { n: \"seven\" }\n",
    ] {
        let (code, _, stderr) = run(source);
        assert_eq!(code, Some(1), "{source}");
        assert!(
            stderr.contains("semantic error: expected num"),
            "{source}: {stderr}"
        );
    }

    // With no assignment its type is `any|nil`, so a mismatch names the
    // declaration to annotate.
    for source in [
        "var n = 1\nvar held = nil\nval take = fn() { if (held != nil) { n = held } }\n",
        "var held = nil\nval take = fn():num { if (held != nil) { return held }; 0 }\n",
        "enum PKind { P { n:num } }\nvar held = nil\nval make = fn() { if (held != nil) { PKind.P { n: held } } }\n",
    ] {
        let (code, _, stderr) = run(source);
        assert_eq!(code, Some(1), "{source}");
        assert!(
            stderr.contains(
                "expected num, got any: `held` starts as `nil`, so its type is `any|nil`; \
                 declare the type it holds, as in `var held:num|nil = nil`"
            ),
            "{source}: {stderr}"
        );
    }
    let (code, _, stderr) = run("var held:num|nil = nil\nvar n = 1\n\
         val take = fn() { if (held != nil) { n = held } }\nheld = 2\ntake()\nprintln(n)\n");
    assert_eq!(code, Some(0), "{stderr}");
    fs::remove_file(&path).expect("remove nil first value source");
}

#[test]
fn list_literals_of_differing_types_are_tuples() {
    let path = fixture_path("tuple-literals");
    let run = |source: &str| {
        fs::write(&path, source).expect("write tuple source");
        let output = slug().arg(&path).output().expect("run tuple source");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    // A pair of a list and a map keeps each element's type, through a
    // constant index, a negative one, and destructuring, and is still a list.
    let (code, stdout, stderr) = run(
        "val parse = fn() { [[1, 2], {host: \"x\", te: \"chunked\"}] }\n\
         val parsed = parse()\n\
         val [parts, headers] = parse()\n\
         println(parsed[1][\"te\"], parsed[-1].host, len(parsed[0]), headers.host, parts[0] + 1)\n\
         println(len(parsed), [...parsed, 3], parsed :+ 4, {[[1, \"a\"]]: \"key\"}[[1, \"a\"]])\n\
         var grow = [1, \"a\"]\n\
         grow = grow :+ 2\n\
         val pairs = [[1, \"a\"]] :+ [2, \"b\"]\n\
         println(grow, pairs[1][1] + \"!\", [1, 2, 3] :+ 4)\n",
    );
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(
        stdout,
        "chunked x 2 x 2\n\
         2 [[1, 2], {\"host\": \"x\", \"te\": \"chunked\"}, 3] [[1, 2], {\"host\": \"x\", \"te\": \"chunked\"}, 4] key\n\
         [1, \"a\", 2] b! [1, 2, 3, 4]\n"
    );

    // A list literal checked against a tuple annotation has its elements'
    // types, in a declaration, a function result, and a return.
    let (code, stdout, stderr) = run("val point:[num, num] = [1, 2]\n\
         val bounds = fn(a:num, b:num):[num, num] { if (a > b) { return [b, a] }\n [a, b] }\n\
         val split = fn():[list, map] { [[1], {a: 1}] }\n\
         println(point, bounds(3, 1)[1] + 1, split()[1][\"a\"])\n");
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "[1, 2] 4 1\n");

    for (source, message) in [
        (
            "val p:[num, str] = [1, 2]\n",
            "expected [num, str], got [num, num]",
        ),
        (
            "val p:[num, num] = [1, 2, 3]\n",
            "expected [num, num], got list<num>",
        ),
    ] {
        let (code, _, stderr) = run(source);
        assert_eq!(code, Some(1), "{source}");
        assert!(stderr.contains(message), "{source}: {stderr}");
    }
    fs::remove_file(&path).expect("remove tuple source");
}

#[test]
fn an_error_handlers_value_joins_the_function_result() {
    let path = fixture_path("onerror-result");
    let run = |source: &str| {
        fs::write(&path, source).expect("write onerror result source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run onerror result source");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let (code, stdout, stderr) = run("val errorOf = fn(f:fn():any|nil):any|nil {\n\
           defer onerror(e) { e }\n\
           f()\n\
           nil\n\
         }\n\
         val caught = errorOf(fn() { throw Error(type = \"t\", msg = \"m\") })\n\
         println(match caught { {type: t} => t; _ => nil }, errorOf(fn() { 1 }))\n");
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "t nil\n");

    // A declared result is checked against the handler's value.
    let (code, _, stderr) = run("val f = fn():str {\n  defer onerror(e) { 0 }\n  \"ok\"\n}\n");
    fs::remove_file(&path).expect("remove onerror result source");
    assert_eq!(code, Some(1));
    assert!(stderr.contains("expected str, found num"), "{stderr}");
}

#[test]
fn a_declaration_replaces_an_implicit_builtin_of_the_same_name() {
    let path = fixture_path("builtin-shadowing");
    let run = |source: &str| {
        fs::write(&path, source).expect("write builtin shadowing source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run builtin shadowing source");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    // `fs.close` is one function, so an unannotated or nil-initialized
    // argument resolves to it, and the builtin `close` still closes channels.
    let (code, stdout, stderr) = run("val fs = import(\"slug.io.fs\")\n\
         val closeFile = fn(file) { fs.close(file) }\n\
         var file = nil\n\
         file = fs.openWrite(\"builtin-shadowing.txt\")\n\
         if (file != nil) { closeFile(file) }\n\
         val [ch, _] = chan<num>(1)\n\
         close(ch)\n\
         println(\"closed\")\n");
    let _ = fs::remove_file(path.with_file_name("builtin-shadowing.txt"));
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "closed\n");

    // A module's own `close` replaces the builtin there, as it does at runtime.
    let (code, _, stderr) = run("val close = fn(x:num) { x }\nclose(chan<num>(1)[0])\n");
    fs::remove_file(&path).expect("remove builtin shadowing source");
    assert_eq!(code, Some(1));
    assert!(stderr.contains("semantic error: expected num"), "{stderr}");
}

#[test]
fn a_type_parameter_reaches_a_parameter_of_any_value() {
    let path = fixture_path("generic-to-top");
    fs::write(
        &path,
        "val show = fn(x:any|nil) { x }\n\
         val loose = fn(x:any|nil):any|nil { x }\n\
         val pass = fn<T>(x:T):T { show(x)\nloose(x)\nx }\n\
         println(pass(1), pass(nil))\n",
    )
    .expect("write generic to top");
    let output = slug().arg(&path).output().expect("run generic to top");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "1 nil\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_converted_function_is_called_and_the_builtin_error_converts() {
    // A call of a converted function checks its result against the
    // function's result type, not the function type; an error converts to
    // `Error`, and a closed record of other fields does not.
    let path = fixture_path("conversion-calls");
    fs::write(
        &path,
        "val f = fn(a:num, b:num):num { a + b }\n\
         val v:any|nil = f\n\
         val e:any|nil = Error(msg = \"m\")\n\
         type Mine = {| msg: str |}\n\
         println((v as fn)(1, 2), (e as Error).msg)\n\
         e as Mine\n",
    )
    .expect("write conversion calls");
    let output = slug().arg(&path).output().expect("run conversion calls");
    fs::remove_file(&path).expect("remove conversion calls");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "3 m\n");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("expected {| msg: str |}"), "{stderr}");
}

#[test]
fn tuples_recursive_types_and_generic_structs_are_checked_deeply() {
    let path = fixture_path("deep-annotation-checks");
    fs::write(
        &path,
        "val {Result, or} = import(\"slug.std\")\n\
         val dynamic = fn(x:any|nil):any|nil { x }\n\
         type Tree = {value: num, children: list<Tree>}\n\
         val second = fn(p:[num, str]):str { p[1] }\n\
         val root = fn(t:Tree):num { t.value }\n\
         val take = fn(r:Result<num, str>):num { r /> or(0) }\n\
         enum Why {\n  Gone\n  Bad { code: num }\n}\n\
         val why = fn(r:Result<num, Why>):num { r /> or(-1) }\n\
         val tries = [\n\
           fn() { second(dynamic([\"a\", 1]) as [num, str]) },\n\
           fn() { root(dynamic({value: 1, children: [{value: \"x\", children: []}]}) as Tree) },\n\
           fn() { take(dynamic(Result.Ok { value: \"no\" }) as Result<num, str>) },\n\
         ]\n\
         val failed = fn(attempt:fn():any|nil):bool {\n\
           defer onerror(e) { return true }\n\
           attempt()\n\
           false\n\
         }\n\
         println(second(dynamic([1, \"a\"]) as [num, str]), root(dynamic({value: 1, children: [{value: 2, children: []}]}) as Tree), \
           take(dynamic(Result.Ok { value: 3 }) as Result<num, str>), \
           why(dynamic(Result.Error { error: Why.Bad { code: 1 } }) as Result<num, Why>), why(dynamic(Result.Error { error: Why.Gone }) as Result<num, Why>))\n\
         println(failed(tries[0]), failed(tries[1]), failed(tries[2]))\n",
    )
    .expect("write deep checks");
    let artifact = path.with_extension("cslug");
    let source = slug().arg(&path).output().expect("run deep checks");
    let compile = slug()
        .arg("compile")
        .arg(&path)
        .arg(&artifact)
        .output()
        .expect("compile deep checks");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let compiled = slug()
        .arg("run")
        .arg(&artifact)
        .output()
        .expect("run compiled deep checks");
    fs::remove_file(&path).expect("remove deep checks");
    fs::remove_file(&artifact).expect("remove compiled deep checks");
    for output in [source, compiled] {
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "a 1 3 -1 -1\ntrue true true\n",
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn a_list_literal_ending_a_branch_is_the_tuple_expected() {
    let path = fixture_path("tuple-branches");
    fs::write(
        &path,
        "val pair = fn(v:num|nil, e:num):[num, num] {\n\
           if (v == nil) { throw \"no value\" } else { [v, e] }\n\
         }\n\
         val pick = fn(k:str):[str, num] {\n\
           match k {\n\
             \"a\" => [\"first\", 1]\n\
             _ => [k, 0]\n\
           }\n\
         }\n\
         println(pair(1, 2), pick(\"a\"), pick(\"z\"))\n",
    )
    .expect("write tuple branches");
    let output = slug().arg(&path).output().expect("run tuple branches");
    fs::remove_file(&path).expect("remove tuple branches");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "[1, 2] [\"first\", 1] [\"z\", 0]\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_string_literal_type_is_checked_from_source_and_from_an_artifact() {
    // A value of unknown type annotated with a literal type is checked to be
    // that string, as the source runs and as its compiled artifact does.
    let path = fixture_path("literal-type");
    let artifact = path.with_extension("cslug");
    fs::write(
        &path,
        "val dyn = fn(x:any|nil):any|nil { x }\n\
         val ok:\"GET\"|\"POST\" = dyn(\"GET\") as \"GET\"|\"POST\"\n\
         println(ok)\n\
         val bad:\"GET\"|\"POST\" = dyn(\"PUT\") as \"GET\"|\"POST\"\n",
    )
    .expect("write literal type source");
    let source = slug().arg(&path).output().expect("run literal type source");
    let compile = slug()
        .args([
            "compile",
            path.to_str().unwrap(),
            artifact.to_str().unwrap(),
        ])
        .output()
        .expect("compile literal type artifact");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let compiled = slug()
        .args(["run", artifact.to_str().unwrap()])
        .output()
        .expect("run literal type artifact");
    fs::remove_file(&path).expect("remove literal type source");
    fs::remove_file(&artifact).expect("remove literal type artifact");
    for output in [source, compiled] {
        assert_eq!(String::from_utf8_lossy(&output.stdout), "GET\n");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("expected \"GET\"|\"POST\", got str"),
            "{stderr}"
        );
    }
}

#[test]
fn a_record_literal_start_takes_an_annotated_result_type() {
    let path = fixture_path("reduce-record-kinds");
    let fold = |start: &str| {
        format!(
            "val {{reduce}} = import(\"slug.std\")\n\
             type Chain = {{ok: bool, last: num}}\n\
             {start}\n\
             val r = [1, 2, 3] /> reduce(start, fn(acc:Chain, o:num):Chain {{ {{ok: acc.ok, last: o}} }})\n\
             println(r)\n"
        )
    };
    // With the type or without: a record written as a value gives way to the
    // declared type the callback returns.
    for start in [
        "val start = {ok: true, last: 0}",
        "val start:Chain = {ok: true, last: 0}",
    ] {
        fs::write(&path, fold(start)).expect("write fixture");
        let output = slug().arg(&path).output().expect("run slug");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"{\"ok\": true, \"last\": 3}\n");
    }
    fs::remove_file(&path).expect("remove fixture");
}

#[test]
fn a_declaration_of_a_name_the_module_imported_is_refused_where_it_is() {
    let path = fixture_path("rebound-import");
    for (source, name) in [
        (
            "val string = import(\"slug.string\")\nexport val string = fn(n:num):str { \"n\" }\nprintln(string.trim(\" x \"))\n",
            "string",
        ),
        (
            "val {find} = import(\"slug.std\")\nexport val find = fn(id:str):str|nil { id }\nprintln(find(\"a\"))\n",
            "find",
        ),
        // Another import of the same name replaces it too.
        (
            "val m = import(\"slug.string\")\nval m = import(\"slug.std\")\nprintln(1)\n",
            "m",
        ),
    ] {
        fs::write(&path, source).expect("write fixture");
        let output = slug().arg(&path).output().expect("run slug");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{source}");
        assert!(
            stderr.contains(&format!(
                "`{name}` is already bound by an import in this module"
            )),
            "{stderr}"
        );
        assert!(stderr.contains("code: duplicate_name"), "{stderr}");
        // At the second declaration, not at a use of the name.
        assert!(
            stderr.contains("--> ") && stderr.contains(":2:"),
            "{stderr}"
        );
    }
    fs::remove_file(&path).expect("remove fixture");
}

#[test]
fn a_name_is_declared_again_to_overload_export_or_shadow_it() {
    let path = fixture_path("redeclared-names");
    fs::write(
        &path,
        "val string = import(\"slug.string\")\n\
         val x = 1\n\
         val f = fn(a:num):num { a }\n\
         val f = fn(a:str):str { a }\n\
         val {trim} = import(\"slug.string\")\n\
         export val trim = trim\n\
         val inner = fn():num {\n\
             val string = 3\n\
             string\n\
         }\n\
         println(x, f(1), inner(), string.trim(\" ok \"))\n",
    )
    .expect("write fixture");
    let output = slug().arg(&path).output().expect("run slug");
    fs::remove_file(&path).expect("remove fixture");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"1 1 3 ok\n");
}

#[test]
fn a_function_passed_as_a_bare_fn_that_could_not_be_called_is_refused_where_it_is_passed() {
    let path = fixture_path("bare-fn-unprovable");
    fs::write(
        &path,
        "type Request = {method: str, next: fn(num):num}\n\
         val serve = fn(r:Request):str { r.method }\n\
         val get = fn(handle:fn, path:str):str {\n\
             val reply = handle({method: \"GET\", next: fn(n:num):num { n }})\n\
             path\n\
         }\n\
         println(get(serve, \"/x\"))\n",
    )
    .expect("write fixture");
    let output = slug().arg(&path).output().expect("run slug");
    fs::remove_file(&path).expect("remove fixture");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    // At the call that passes it, not at the call through the bare `fn`,
    // before the program runs.
    assert!(stderr.contains("semantic error"), "{stderr}");
    assert!(
        stderr.contains("--> ") && stderr.contains(":7:"),
        "{stderr}"
    );
    assert!(
        stderr.contains("a call through a bare `fn` could not enter it"),
        "{stderr}"
    );
    assert!(stderr.contains("code: type_mismatch"), "{stderr}");
}

#[test]
fn a_var_record_keeps_its_fields() {
    let path = fixture_path("var-record-shape");
    let run = |source: &str| {
        fs::write(&path, source).expect("write var record source");
        let output = slug().arg(&path).output().expect("run var record source");
        (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };

    // Fields, nested ones too, keep their types through updates, and one a
    // call or a slice built is not taken to be `nil`.
    let (stdout, stderr) = run("val next = fn(n:num):num { n + 1 }\n\
         val take = fn(b:bytes):num { len(b) }\n\
         val pic = 0x\"0001\"\n\
         var s = {pos: {x: next(0)}, pic: pic[:1]}\n\
         val step = fn() { s = s + {pos: {x: next(s.pos.x)}} }\n\
         step()\n\
         println(s.pos.x, take(s.pic))\n");
    assert_eq!(stdout, "2 1\n", "{stderr}");

    // A value of another shape would leave a field typed that is not there.
    for assignment in [
        "s = {b: 2}",
        "s = s + {b: 2}",
        "s = {a: nil}",
        "s = {a: \"one\"}",
    ] {
        let (_, stderr) = run(&format!("var s = {{a: 1}}\n{assignment}\n"));
        assert!(stderr.contains("semantic error"), "{assignment}: {stderr}");
    }

    // A map's key may be absent, whatever it was first declared from.
    let (_, stderr) = run("val one = 1\n\
         var seen:map<str, num> = {a: one}\n\
         seen = {b: 2}\n\
         val a:num = seen.a\n");
    assert!(stderr.contains("expected num, got num|nil"), "{stderr}");
    fs::remove_file(path).expect("remove var record fixture");
}

#[test]
fn a_module_declares_a_name_once() {
    let path = fixture_path("declared-once");
    let run = |source: &str| {
        fs::write(&path, source).expect("write fixture");
        slug().arg(&path).output().expect("run slug")
    };
    for source in [
        "val x = 1\nval x = 2\n",
        "var x = 1\nvar x = 2\n",
        "val x = 1\nval f = fn():num { x + 1 }\nprintln(f())\nval x = \"a\"\n",
        "val x = 1\nval {x} = {x: \"a\"}\n",
        "val r = {f: fn(n:num) { n }}\nval {f} = r\nval f = fn(s:str) { s }\n",
        "val {*} = import(\"slug.std\")\nval f = fn() { range(0, 3) }\nval range = 5\n",
        "val r = {a: 1}\nval {*} = r\nval a = \"x\"\n",
        "val {*} = import(\"slug.std\")\nenum range { A }\n",
    ] {
        let output = run(source);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{source}");
        assert!(stderr.contains("code: duplicate_name"), "{source}{stderr}");
    }
    // A declaration before a `{*}` keeps its name, for the checker as when
    // it runs.
    // Of two `{*}` declarations, the first keeps a name both bind.
    let output = run("val {*} = {a: 1}\nval {*} = {a: \"x\"}\nprintln(len(a))\n");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("semantic error"), "{stderr}");
    let output = run("val range = 5\n\
         val f = fn():num { range + 1 }\n\
         val {*} = import(\"slug.std\")\n\
         println(f(), range)\n");
    fs::remove_file(&path).expect("remove fixture");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"6 5\n");
}
