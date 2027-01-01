//! Lexical forms: number, byte, and string literals, map literals, separators, and statement ends.

use super::*;

#[test]
fn a_type_argument_list_at_the_end_of_a_line_ends_its_statement() {
    // A generic alias's closing `>` ends a line as `list<num>`'s does, while
    // a trailing comparison still continues onto the next line.
    let path = fixture_path("alias-line-end");
    fs::write(
        &path,
        "type Pair<T, U> = [T, U]\n\
         type Twin<T> = Pair<T, T>\n\
         val twins:Twin<num> = [1, 2]\n\
         val more = 3 >\n\
           2\n\
         println(twins, more)\n",
    )
    .expect("write alias line ends");
    let output = slug().arg(&path).output().expect("run alias line ends");
    fs::remove_file(&path).expect("remove alias line ends");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "[1, 2] true\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn map_literals_reject_a_repeated_key() {
    let path = fixture_path("map-literal-repeated-keys");
    let run = |source: &str| {
        fs::write(&path, source).expect("write repeated-key source");
        let output = slug().arg(&path).output().expect("run repeated-key source");
        (
            output.status.code(),
            String::from_utf8(output.stdout).expect("stdout is UTF-8"),
            String::from_utf8(output.stderr).expect("stderr is UTF-8"),
        )
    };

    // Constant keys are checked at compile time, under key equivalence.
    for (source, key) in [
        ("println({a: 1, \"b\": 2, a: 3})\n", "a"),
        ("println({[1]: \"int\", [1.0]: \"float\"})\n", "1"),
    ] {
        let (code, stdout, stderr) = run(source);
        assert_eq!(code, Some(1), "{source}");
        assert_eq!(stdout, "", "{source}");
        assert!(
            stderr.contains(&format!("map literal repeats key `{key}`")),
            "{stderr}"
        );
    }

    // A computed key can only be checked when the literal is built.
    let (code, stdout, stderr) =
        run("val key = \"a\"\nprintln(\"before\")\nprintln({[key]: 1, a: 2})\n");
    assert_eq!(code, Some(1));
    assert_eq!(stdout, "before\n");
    assert!(stderr.contains("map literal repeats key \"a\""), "{stderr}");

    // Distinct keys, and merge, are unaffected: merge still overwrites.
    let (code, stdout, stderr) = run("val key = \"c\"\n\
         val map = {a: 1, [key]: 2, [1]: 3, [1.5]: 4}\n\
         println(len(map), map + {a: 9} == {a: 9, c: 2, [1.0]: 3, [1.5]: 4})\n");
    fs::remove_file(&path).expect("remove repeated-key source");
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "4 true\n");
}

#[test]
fn parses_multiline_maps_with_raw_quoted_keys() {
    let path = fixture_path("multiline-raw-quoted-map");
    fs::write(
        &path,
        "val m = {\n\
         'k1': 1,\n\
         'k2': 2\n\
         }\n\
         println(m)\n\
         println(m.k1, m.k2, len(keys(m)))\n",
    )
    .expect("write multiline map source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run multiline map source");
    fs::remove_file(path).expect("remove multiline map source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("stdout is UTF-8");
    let mut lines = stdout.lines();
    let display = lines.next().expect("map display line");
    assert!(
        display.starts_with('{') && display.ends_with('}'),
        "{display}"
    );
    assert!(display.contains("\"k1\": 1"), "{display}");
    assert!(display.contains("\"k2\": 2"), "{display}");
    assert_eq!(lines.next(), Some("1 2 2"));
    assert_eq!(lines.next(), None);
    assert!(output.stderr.is_empty());
}

#[test]
fn parses_decimal_hexadecimal_and_byte_literals() {
    let path = fixture_path("numeric-and-byte-literals");
    fs::write(
        &path,
        "val bytes = 0x\"020304\"\nprintln(1_000, 1.5, 2e3, 1.25e-2, 0x10, 0x_ff, 0x\"414243\", len(0x\"\"), bytes[0], bytes[1:])\n",
    )
    .expect("write numeric and byte literals");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run numeric and byte literals");
    fs::remove_file(path).expect("remove numeric and byte literals");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "1000 1.5 2000 0.0125 16 255 0x\"414243\" 0 2 0x\"0304\"\n"
    );
}

#[test]
fn rejects_malformed_hexadecimal_and_byte_literals_with_locations() {
    for (kind, source, message) in [
        ("empty-hex", "0x\n", "expected hexadecimal digit"),
        (
            "odd-byte-literal",
            "0x\"f\"\n",
            "byte literal must contain complete hexadecimal byte pairs",
        ),
        (
            "invalid-byte-literal",
            "0x\"gg\"\n",
            "invalid hexadecimal digit in byte literal",
        ),
        (
            "double-decimal-separator",
            "1__000\n",
            "invalid number separator",
        ),
        (
            "trailing-hexadecimal-separator",
            "0xff_\n",
            "invalid hexadecimal number separator",
        ),
        ("missing-exponent", "1e\n", "expected exponent digit"),
    ] {
        let path = fixture_path(kind);
        fs::write(&path, source).expect("write malformed literal source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run malformed literal source");
        fs::remove_file(&path).expect("remove malformed literal source");

        assert_eq!(output.status.code(), Some(1));
        let stderr = String::from_utf8(output.stderr).expect("stderr is UTF-8");
        assert!(stderr.starts_with("slug: parse error:"), "{stderr}");
        assert!(stderr.contains(message), "{stderr}");
        assert!(
            stderr.contains(&format!("    --> {}:1:1\n", path.display())),
            "{stderr}"
        );
    }
}

#[test]
fn enum_cases_and_struct_fields_separate_with_commas_or_newlines() {
    let path = fixture_path("member-separators");
    let run = |source: &str| {
        fs::write(&path, source).expect("write separator source");
        let output = slug().arg(&path).output().expect("run separator source");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    let (code, stdout, stderr) = run("enum Lines {\n    red\n    green\n}\n\
         enum Commas { red, green, blue }\n\
         enum Mixed {\n    red,\n    green\n    blue,\n}\n\
         enum PointKind { Point {\n    x: num\n    y: num = 2\n} }\n\
         enum PairKind { Pair { left: num, right: num } }\n\
         println(Lines.green, Commas.blue, Mixed.blue)\n\
         println(PointKind.Point {\n  x: 1\n}, PairKind.Pair { left: 1, right: 2 })\n");
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(
        stdout,
        "Lines.green Commas.blue Mixed.blue\n\
         struct {\"x\": 1, \"y\": 2} struct {\"left\": 1, \"right\": 2}\n"
    );

    for (source, message) in [
        (
            "enum PointKind { Point {\n    x: num y: num\n} }\n",
            "expected comma or newline between struct fields",
        ),
        (
            "enum PointKind { Point { x: num } }\nprintln(PointKind.Point { x: 1 y: 2 })\n",
            "expected comma between struct fields",
        ),
        (
            "enum PointKind { Point { x, y } }\nprintln(PointKind.Point {\n  x: 1\n  y: 2\n})\n",
            "expected comma between struct fields",
        ),
        (
            "enum Colour { red green }\n",
            "expected comma or newline between enum cases",
        ),
        (
            "enum Colour { red; green }\n",
            "expected comma or newline between enum cases",
        ),
        (
            "enum PointKind { Point { x; y } }\n",
            "expected comma or newline between struct fields",
        ),
        ("enum Colour { red,, green }\n", "expected enum case name"),
        (
            "enum PointKind { Point { x,, y } }\n",
            "expected struct field name",
        ),
        (
            "enum PointKind { Point { x, y } }\nprintln(PointKind.Point { x: 1,, y: 2 })\n",
            "expected struct field name",
        ),
    ] {
        let (code, _, stderr) = run(source);
        assert_eq!(code, Some(1), "{source}");
        assert!(
            stderr.contains(&format!("parse error: {message}")),
            "{source}: {stderr}"
        );
    }
    fs::remove_file(&path).expect("remove separator source");
}

#[test]
fn double_quoted_strings_escape_backspace_and_form_feed() {
    let path = fixture_path("backspace-form-feed");
    fs::write(
        &path,
        "println(\"\\b\" == \"\\10\", \"\\f\" == \"\\14\", len(\"a\\bb\\fc\"), '\\b' == \"\\\\b\")\n",
    )
    .expect("write escape source");
    let output = slug().arg(&path).output().expect("run escape source");
    fs::remove_file(&path).expect("remove escape source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "true true 5 true\n"
    );
}

fn run_template(name: &str, source: &str) -> (bool, String, String) {
    let path = fixture_path(name);
    fs::write(&path, source).expect("write template source");
    let output = slug().arg(&path).output().expect("run template source");
    fs::remove_file(&path).expect("remove template source");
    (
        output.status.success(),
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        String::from_utf8(output.stderr).expect("stderr is UTF-8"),
    )
}

#[test]
fn a_bytes_template_packs_its_fields_in_the_order_and_byte_order_written() {
    let (ok, stdout, stderr) = run_template(
        "bytes-template",
        "val x = 0x1234\n\
         println(0x\"${x:u16be}${x:u16le}00${-2:i16le}ff${255:u8}\")\n\
         println(0x\"${-1:i64be}${1:u32be}${0x010203:u24le}\")\n\
         println(0x\"${127:i8}${-128:i8}${4294967295:u32le}${-8388608:i24be}\")\n\
         println(\"in a string: ${0x\"${x + 1:u16be}\"}\")\n\
         val put = fn(n:num, m:num) { 0x\"${n:u8}${[m, 2][1:][0]:u8}${{\"a\": m}[\"a\"]:u8}\" }\n\
         println(put(7, 9))\n\
         var seen = 0\n\
         val next = fn() { seen = seen + 1\n seen }\n\
         println(0x\"${next():u8}${next():u8}\", seen)\n",
    );
    assert!(ok, "{stderr}");
    assert_eq!(
        stdout,
        "0x\"1234341200feffffff\"\n\
         0x\"ffffffffffffffff00000001030201\"\n\
         0x\"7f80ffffffff800000\"\n\
         in a string: 0x\"1235\"\n\
         0x\"070209\"\n\
         0x\"0102\" 2\n"
    );
}

#[test]
fn a_bytes_template_refuses_a_value_its_field_cannot_hold() {
    for (value, message) in [
        ("300:u8", "300 does not fit a u8 field"),
        ("-1:u16be", "-1 does not fit a u16be field"),
        ("128:i8", "128 does not fit a i8 field"),
        ("4294967296:u32le", "does not fit a u32le field"),
        ("1.5:u8", "a u8 field needs an integer, got the float 1.5"),
        (
            "2.0:u8",
            "a u8 field needs an integer, got the float 2.0; `int` makes one",
        ),
    ] {
        let (ok, stdout, stderr) = run_template(
            "bytes-template-range",
            &format!("println(0x\"${{{value}}}\")\n"),
        );
        assert!(!ok, "{value}: {stdout}");
        assert!(stderr.contains(message), "{value}: {stderr}");
    }
}

#[test]
fn a_bytes_template_runs_from_a_compiled_program() {
    let source = fixture_path("bytes-template-compiled");
    let compiled = source.with_extension("cslug");
    fs::write(
        &source,
        "val x = 0x1234\nprintln(0x\"${x:u16be}00${-1:i32le}\")\n",
    )
    .expect("write template source");
    let output = slug()
        .arg("compile")
        .arg(&source)
        .arg(&compiled)
        .output()
        .expect("compile template source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = slug()
        .arg(&compiled)
        .output()
        .expect("run compiled template");
    fs::remove_file(&source).expect("remove template source");
    fs::remove_file(&compiled).expect("remove compiled template");
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "0x\"123400ffffffff\"\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_badly_written_bytes_template_is_refused_before_it_runs() {
    for (source, message) in [
        (
            "println(0x\"${1}\")",
            "a field in a byte literal needs a type",
        ),
        ("println(0x\"${1:u16}\")", "expected a field type after `:`"),
        ("println(0x\"$x\")", "is written `${value:type}`"),
        (
            "println(0x\"0${1:u8}0\")",
            "complete hexadecimal byte pairs",
        ),
        ("println(0x\"${:u8}\")", "slug: parse error"),
        ("println(0x\"${\"a\":u8}\")", "expected num, got str"),
        (
            "val f = fn(v:num|nil) { 0x\"${v:u8}\" }",
            "expected num, got num|nil",
        ),
        (
            "println(match 0x\"00\" { 0x\"${x:u8}\" => 1, _ => 2 })",
            "expected match pattern",
        ),
    ] {
        let (ok, stdout, stderr) = run_template(
            "bytes-template-syntax",
            &format!("println(\"started\")\n{source}\n"),
        );
        assert!(!ok, "{source}");
        assert_eq!(stdout, "", "{source}");
        assert!(stderr.contains(message), "{source}: {stderr}");
    }
}
