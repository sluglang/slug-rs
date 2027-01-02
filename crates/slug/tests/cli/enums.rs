//! Enums: payload and fieldless cases, their coverage, and their values.

use super::*;

#[test]
fn payload_enum_cases_construct_match_and_cover() {
    let path = fixture_path("payload-enums");
    fs::write(
        &path,
        "enum Result<T, E> {\n\
           Ok { value: T }\n\
           Error { error: E }\n\
         }\n\
         enum Shape { Circle { radius: num }, Square { side: num, label: str = \"sq\" }, Empty }\n\
         val parsed:Result<num, str> = Result.Ok { value: 3 }\n\
         val failed:Result<num, str> = Result.Error { error: \"bad\" }\n\
         val unwrapOr = fn<T>(r:Result<T, str>, fallback:T):T {\n\
           match r {\n\
             {value}: Result.Ok => value\n\
             _: Result.Error => fallback\n\
           }\n\
         }\n\
         val area = fn(s:Shape):num {\n\
           match s {\n\
             {radius}: Shape.Circle => radius * radius\n\
             {side}: Shape.Square => side * side\n\
             Shape.Empty => 0\n\
           }\n\
         }\n\
         val kind = fn(v) match { _: Shape => \"shape\"; _: list<Shape> => \"shapes\"; _ => \"?\" }\n\
         val named = fn(r:{radius: num}):num { r.radius }\n\
         val circle = Shape.Circle { radius: 2 }\n\
         val maybe = fn(r:Result<num, str>|nil):num { match r { {value}: Result.Ok => value; _ => -1 } }\n\
         val main = fn() {\n\
           println(unwrapOr(parsed, 0) + 1, unwrapOr(failed, 7), parsed == Result.Ok { value: 3 }, parsed == failed)\n\
           println(area(circle), area(Shape.Square { side: 3 }), area(Shape.Empty), Shape.Square { side: 1 }.label)\n\
           println(kind(circle), kind(Shape.Empty), kind([Shape.Empty, circle]), kind(3), named(circle), (circle + { radius: 5 }).radius, maybe(parsed), maybe(nil))\n\
         }\n",
    )
    .expect("write payload enums");
    let output = slug().arg(&path).output().expect("run payload enums");
    let expected = "4 7 true false\n\
                    4 9 0 sq\n\
                    shape shape shapes ? 2 5 3 -1\n";
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        expected,
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Enum values are constants, which a compiled artifact keeps.
    let artifact = path.with_extension("cslug");
    let compile = slug()
        .args([
            "compile",
            path.to_str().unwrap(),
            artifact.to_str().unwrap(),
        ])
        .output()
        .expect("compile payload enums");
    assert!(compile.status.success(), "{compile:?}");
    let run = slug()
        .args(["run", artifact.to_str().unwrap()])
        .output()
        .expect("run payload enums artifact");
    assert_eq!(String::from_utf8(run.stdout).unwrap(), expected);
    fs::remove_file(&artifact).expect("remove payload enums artifact");

    fs::remove_file(&path).expect("remove payload enum source");
}

#[test]
fn payload_enum_mistakes_are_named() {
    let path = fixture_path("payload-enum-errors");
    let prelude = "enum Result<T, E> {\n  Ok { value: T }\n  Error { error: E }\n}\n\
                   enum Shape { Circle { radius: num }, Empty }\n";
    for (source, message) in [
        (
            "val f = fn(r:Result<num, str>):num { match r { {value}: Result.Ok => value + \"x\"; _ => 0 } }",
            "operator `+` does not accept num and str",
        ),
        (
            "val f = fn(r:Result<num, str>):num { match r { {value}: Result.Ok => value } }",
            "non-exhaustive match; missing Result.Error",
        ),
        (
            "val f = fn(s:Shape):num { match s { {radius: 1}: Shape.Circle => 1; Shape.Empty => 0 } }",
            "non-exhaustive match; missing Shape.Circle",
        ),
        (
            "val f = fn(r:Result<num, str>):num { match r { _: Result.Ok => 1; _: Result.Ok => 2; _ => 3 } }",
            "match case cannot match remaining enum cases",
        ),
        (
            "val r:Result<num, str> = Result.Ok { value: \"s\" }",
            "expected Result<num, str>, got Result.Ok<str, never>",
        ),
        (
            "val r:Result<num> = Result.Ok { value: 1 }",
            "enum `Result` takes 2 type argument(s)",
        ),
        (
            "val pick = fn<Left, Right>(a:Left, b:Left, c:Right) { a }\npick(1, \"s\", 2)",
            "expected num, got str (generic Left was inferred as num)",
        ),
        (
            "val f = fn<Item>(value:Item):any { value }",
            "expected any, got Item",
        ),
        (
            "val s:Shape = Result.Ok { value: 1 }",
            "expected Shape, got Result.Ok<num, never>",
        ),
        (
            "val c = Shape.Circle { size: 1 }",
            "struct schema has no field `size`",
        ),
        (
            "val c = Shape.Circle {}",
            "missing required struct field `radius`",
        ),
        (
            "val f = fn(v) match { x: Result<num, str> => 1; _ => 2 }",
            "type arguments are not checked at run time, so match `Result`",
        ),
    ] {
        fs::write(&path, format!("{prelude}{source}\n")).expect("write payload enum error");
        let output = slug().arg(&path).output().expect("run payload enum error");
        assert_eq!(output.status.code(), Some(1), "{source}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(message), "{source}: {stderr}");
    }
    fs::remove_file(&path).expect("remove payload enum source");
}

#[test]
fn fieldless_enum_values_are_qualified_nominal_values() {
    let path = fixture_path("fieldless-enums");
    fs::write(
        &path,
        "enum SeekFrom {\n\
           Start,\n\
           Current,\n\
           End,\n\
         }\n\
         val from:SeekFrom = SeekFrom.Start\n\
         println(from == SeekFrom.Start, from == SeekFrom.End)\n\
         println(match from {\n\
           SeekFrom.Start => \"start\"\n\
           SeekFrom.Current => \"current\"\n\
           SeekFrom.End => \"end\"\n\
         })\n",
    )
    .expect("write enum source");
    let output = slug().arg(&path).output().expect("run enum source");
    fs::remove_file(&path).expect("remove enum source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "true false\nstart\n"
    );
}

#[test]
fn type_check_requires_unguarded_coverage_of_each_enum_case() {
    let path = fixture_path("enum-coverage");
    fs::write(
        &path,
        "enum SeekFrom { Start, End }\n\
         val from:SeekFrom = SeekFrom.Start\n\
         match from {\n\
           SeekFrom.Start => 0\n\
           SeekFrom.End => 1\n\
         }\n",
    )
    .expect("write exhaustive enum source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run exhaustive enum source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    fs::write(
        &path,
        "enum SeekFrom { Start, End }\n\
         val from:SeekFrom = SeekFrom.Start\n\
         match from { SeekFrom.Start => 0 }\n",
    )
    .expect("write non-exhaustive enum source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run non-exhaustive enum source");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("missing SeekFrom.End")
    );

    fs::write(
        &path,
        "enum SeekFrom { Start }\n\
         enum Origin { Start }\n\
         val from:SeekFrom = SeekFrom.Start\n\
         match from { Origin.Start => 0 }\n",
    )
    .expect("write mismatched enum source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run mismatched enum source");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("cannot match remaining enum cases")
    );

    fs::write(
        &path,
        "enum SeekFrom { Start, End }\n\
         val from:SeekFrom = SeekFrom.Start\n\
         match from {\n\
           SeekFrom.Start if true => 0\n\
           SeekFrom.End => 1\n\
         }\n",
    )
    .expect("write guarded enum source");
    let output = slug().arg(&path).output().expect("run guarded enum source");
    fs::remove_file(path).expect("remove enum source");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("missing SeekFrom.Start")
    );
}

#[test]
fn enum_values_are_map_keys() {
    let path = fixture_path("enum-map-keys");
    fs::write(
        &path,
        "enum Color { Red, Green, Blue }\n\
         val hex = {[Color.Red]: \"#f00\", [Color.Blue]: \"#00f\"}\n\
         // Past the size where a map indexes its keys by hash.\n\
         val fill = fn(i:num, m:map):map { if (i == 100) { m } else { recur(i + 1, m + {[i]: i}) } }\n\
         val large = fill(0, {}) + {[Color.Green]: \"green\"}\n\
         println(hex[Color.Red], hex[Color.Green], keys(hex), large[Color.Green], len(large - Color.Green))\n",
    )
    .expect("write enum key source");
    let output = slug().arg(&path).output().expect("run enum key source");
    fs::remove_file(&path).expect("remove enum key source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "#f00 nil [Color.Red, Color.Blue] green 100\n"
    );
}

#[test]
fn a_payload_case_prints_as_the_case_it_is() {
    let path = fixture_path("enum-print");
    let compiled = path.with_extension("cslug");
    fs::write(
        &path,
        "enum E { A, B{n:num} }\n\
         val x = E.B{n: 1}\n\
         val is = fn(v:E):bool { match v { _:E.B => true; E.A => false } }\n\
         println(x, E.A, [x + {n: 2}], is(x), is(E.A))\n",
    )
    .expect("write enum source");
    let source = slug().arg(&path).output().expect("run enum source");
    let compile = slug()
        .arg("compile")
        .arg(&path)
        .arg(&compiled)
        .output()
        .expect("compile enum source");
    assert!(compile.status.success());
    let artifact = slug()
        .arg("run")
        .arg(&compiled)
        .output()
        .expect("run enum artifact");
    fs::remove_file(path).expect("remove enum source");
    fs::remove_file(compiled).expect("remove enum artifact");
    for output in [source, artifact] {
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "E.B {\"n\": 1} E.A [E.B {\"n\": 2}] true false\n"
        );
    }
}
