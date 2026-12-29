use super::*;

#[test]
fn named_arguments_can_skip_an_earlier_default_during_parameter_inference() {
    let path = fixture_path("named-skipped-default-inference");
    fs::write(
        &path,
        r#"
val render = fn(title:str, recursive:bool = false, exclude:list<str> = []) {
    println(title, recursive, exclude[0])
}
val run = fn(title) { render(title, exclude = ["dist"]) }
run("site")
"#,
    )
    .unwrap();
    let output = slug().arg(&path).output().unwrap();
    fs::remove_file(path).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "site false dist\n");
}

#[test]
fn executes_source_through_the_public_cli() {
    let path = fixture_path("success");
    fs::write(&path, "val total = 6 * 7\nprintln(total)\n").expect("write Slug source");
    let output = slug().arg(&path).output().expect("run Slug source");
    fs::remove_file(path).expect("remove Slug source");

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "42\n"
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn executes_bindings_assignments_comments_and_strings() {
    let path = fixture_path("state");
    fs::write(
        &path,
        "# track mutable state\nvar label = \"Slug\"\nlabel = label + \" VM\"\nprintln(label)\n",
    )
    .expect("write stateful Slug source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run stateful Slug source");
    fs::remove_file(path).expect("remove stateful Slug source");

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "Slug VM\n"
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn assignments_evaluate_to_the_assigned_value() {
    let path = fixture_path("assignment-value");
    fs::write(
        &path,
        "var makeCounter = fn(start:num = 0) {\n\
           var count = start\n\
           fn():num { count = count + 1 }\n\
         }\n\
         val c1 = makeCounter()\n\
         println(c1())\n",
    )
    .expect("write assignment-value source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run assignment-value source");
    fs::remove_file(path).expect("remove assignment-value source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "1\n");
}

#[test]
fn parses_raw_triple_quoted_and_extended_escaped_strings() {
    let path = fixture_path("string-forms");
    fs::write(
        &path,
        "val name = \"Slug\"\nprintln('C:\\Program Files\\Slug', \"escaped \\$ and \\{\", \"\"\"\nfirst\n  second\n\"\"\", '''\nliteral $name\n''')\n",
    )
    .expect("write string forms");
    let output = slug().arg(&path).output().expect("run string forms");
    fs::remove_file(path).expect("remove string forms");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "C:\\Program Files\\Slug escaped $ and \\{ first\n  second literal $name\n"
    );
}

#[test]
fn elides_newlines_adjacent_to_triple_string_delimiters() {
    let path = fixture_path("triple-string-final-newline");
    fs::write(&path, "println(\"\"\"\nfirst\nsecond\n\"\"\")\n")
        .expect("write triple string source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run triple string source");
    fs::remove_file(path).expect("remove triple string source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "first\nsecond\n");
}

#[test]
fn parses_one_to_three_digit_octal_string_escapes() {
    let path = fixture_path("octal-string-escapes");
    fs::write(&path, "println(\"\\101\\40\\141\")\n").expect("write octal escapes");
    let output = slug().arg(&path).output().expect("run octal escapes");
    fs::remove_file(path).expect("remove octal escapes");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "A a\n");
}

#[test]
fn interpolates_identifier_values_in_non_raw_strings() {
    let path = fixture_path("identifier-interpolation");
    fs::write(
        &path,
        "val name = \"Slug\"\nval total = 42\nprintln(\"Hello $name\", \"Total: $total\", '$name')\n",
    )
    .expect("write interpolation source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run interpolation source");
    fs::remove_file(&path).expect("remove interpolation source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "Hello Slug Total: 42 $name\n"
    );

    fs::write(&path, "\"$missing\"\n").expect("write unknown interpolation source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run unknown interpolation source");
    fs::remove_file(path).expect("remove unknown interpolation source");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.starts_with("slug: semantic error: unknown name `missing`"),
        "{stderr}"
    );
}

#[test]
fn executes_core_functions_blocks_conditionals_and_collections() {
    let path = fixture_path("core-language");
    fs::write(
        &path,
        "val choose = fn(a:num, b:num):num { if (a > b) { a } else { b } }\n\
         val make = fn(x:num) { fn(y:num):num { x + y } }\n\
         val total = { val first = 40\n first + 2 }\n\
         val values = [10, 20, 30]\n\
         val key = \"label\"\n\
         val user = {name: \"Slug\", [key]: 7}\n\
         println(choose(2, 9), make(40)(2), total, values[-1], user.name, user[key])\n",
    )
    .expect("write core Slug source");
    let output = slug().arg(&path).output().expect("run core Slug source");
    fs::remove_file(path).expect("remove core Slug source");

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "9 42 42 30 Slug 7\n"
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn slices_lists_with_an_omitted_start() {
    let path = fixture_path("list-slices");
    fs::write(
        &path,
        "val values = [10, 20, 30, 40, 50]\n\
         println(values[:2], values[0:2], values[1:4:2], values[-3:])\n\
         // An end before the start is an empty slice, as for strings and bytes.\n\
         println(values[3:1], values[3:1:2], values[-1:-3], \"abc\"[2:1] == \"\", 0x\"0102\"[2:1])\n",
    )
    .expect("write slice source");
    let output = slug().arg(&path).output().expect("run slice source");
    fs::remove_file(path).expect("remove slice source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "[10, 20] [10, 20] [20, 40] [30, 40, 50]\n[] [] [] true 0x\"\"\n"
    );
}

#[test]
fn slices_lists_and_bytes_with_a_step() {
    let path = fixture_path("stepped-slices");
    fs::write(
        &path,
        "val values = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]\n\
         val data = 0x\"00010203040506070809\"\n\
         println(values[::3], values[-4::2], values[8:2:2], data[1:8:3], data[7:3:2])\n\
         // Any positive step is allowed; one past the end selects only the start.\n\
         println(values[3::9223372036854775807], data[3::9223372036854775807], \"abcdef\"[3::9223372036854775807])\n",
    )
    .expect("write stepped slice source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run stepped slice source");
    fs::remove_file(path).expect("remove stepped slice source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "[0, 3, 6, 9] [6, 8] [] 0x\"010407\" 0x\"\"\n[3] 0x\"03\" d\n"
    );
}

#[test]
fn expands_list_and_call_spreads_in_source_order() {
    let path = fixture_path("spreads");
    fs::write(
        &path,
        "var order = \"\"\n\
         val mark = fn(value:str):str { order = order + value; value }\n\
         val values = [mark(\"a\"), ...[mark(\"b\")], ...[mark(\"c\")], mark(\"d\")]\n\
         val collect = fn(first:str, second:str, third:str, fourth:str):str { first + second + third + fourth }\n\
         println(values, collect(...[mark(\"e\")], ...[mark(\"f\")], mark(\"g\"), mark(\"h\")), order)\n",
    )
    .expect("write spread source");
    let output = slug().arg(&path).output().expect("run spread source");
    fs::remove_file(path).expect("remove spread source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "[\"a\", \"b\", \"c\", \"d\"] efgh abcdefgh\n"
    );
}

#[test]
fn binds_named_source_arguments_and_reports_binding_errors() {
    let path = fixture_path("named-arguments");
    fs::write(
        &path,
        "val format = fn(first:str, second:str, third:str):str { first + second + third }\n\
         println(format(first = \"a\", second = \"b\", third = \"c\"), format(\"a\", third = \"c\", second = \"b\"))\n",
    )
    .expect("write named argument source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run named argument source");
    fs::remove_file(path).expect("remove named argument source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "abc abc\n");

    for (kind, source) in [
        (
            "unknown-named-argument",
            "val f = fn(value:num):num { value }\nf(other = 1)\n",
        ),
        (
            "duplicate-named-argument",
            "val f = fn(value:num):num { value }\nf(value = 1, value = 2)\n",
        ),
        (
            "missing-required-argument",
            "val f = fn(value:num):num { value }\nf()\n",
        ),
        (
            "excess-positional-arguments",
            "val f = fn(value:num):num { value }\nf(1, 2)\n",
        ),
    ] {
        let path = fixture_path(kind);
        fs::write(&path, source).expect("write invalid named argument source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run invalid named argument source");
        fs::remove_file(path).expect("remove invalid named argument source");
        assert_eq!(output.status.code(), Some(1));
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.starts_with("slug: semantic error: no matching overload for `f`"),
            "{stderr}"
        );
    }
}

#[test]
fn combines_distinct_local_function_declarations_into_overloads() {
    let path = fixture_path("local-overloads");
    fs::write(
        &path,
        "val render = fn(value:num):str { \"number\" }\n\
         val render = fn(value:str):str { \"text\" }\n\
         println(render(1), render(\"x\"))\n\
         val main = fn() {\n\
           val render = fn(value:num):str { \"nested-number\" }\n\
           val render = fn(value:str):str { \"nested-text\" }\n\
           println(render(2), render(\"y\"))\n\
         }\n",
    )
    .expect("write local overload source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run local overload source");
    fs::remove_file(path).expect("remove local overload source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "number text\nnested-number nested-text\n"
    );
}

#[test]
fn prefers_non_variadic_overloads_when_the_variadic_rest_is_empty() {
    let path = fixture_path("empty-variadic-overload");
    fs::write(
        &path,
        "val f = fn(a, b = 2) { \"fixed\" }\n\
         val f = fn(a, b = 2, ...rest) { \"variadic\" }\n\
         println(f(1), f(1, 3), f(1, 3, 4))\n",
    )
    .expect("write empty variadic overload source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run empty variadic overload source");
    fs::remove_file(path).expect("remove empty variadic overload source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "fixed fixed variadic\n"
    );
}

#[test]
fn rejects_duplicate_local_callable_signatures() {
    let path = fixture_path("duplicate-local-overload");
    fs::write(
        &path,
        "val render = fn(value:num) { value }\nval render = fn(value:num) { value }\n",
    )
    .expect("write duplicate local overload source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run duplicate local overload source");
    fs::remove_file(path).expect("remove local overload source");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug: semantic error: duplicate callable signature for `render`")
    );
}

#[test]
fn rejects_duplicate_function_parameter_names() {
    let path = fixture_path("duplicate-parameter");
    fs::write(
        &path,
        "val duplicate = fn(value:num, value:num) { value }\n",
    )
    .expect("write duplicate parameter source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run duplicate parameter source");
    fs::remove_file(path).expect("remove duplicate parameter source");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug: semantic error: duplicate parameter 'value'")
    );
}

#[test]
fn binds_final_variadic_parameters() {
    let path = fixture_path("variadic-parameters");
    fs::write(
        &path,
        "val collect = fn(first:num, ...rest:num):[num, list<num>] { [first, rest] }\n\
         println(collect(1, 2, 3), collect(1), collect(first = 1, rest = [2, 3]))\n",
    )
    .expect("write variadic source");
    let output = slug().arg(&path).output().expect("run variadic source");
    fs::remove_file(path).expect("remove variadic source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "[1, [2, 3]] [1, []] [1, [2, 3]]\n"
    );

    let path = fixture_path("non-list-named-variadic");
    fs::write(
        &path,
        "val collect = fn(...rest:num):list<num> { rest }\ncollect(rest = 1)\n",
    )
    .expect("write invalid variadic source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run invalid variadic source");
    fs::remove_file(path).expect("remove invalid variadic source");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug: runtime error: variadic parameter `rest` expects a list")
    );
}

#[test]
fn evaluates_omitted_parameter_defaults_in_the_callee() {
    let path = fixture_path("default-parameters");
    fs::write(
        &path,
        "val suffix = \"!\"\nval greet = fn(name:str = \"Slug\", ending:str = suffix):str { name + ending }\nprintln(greet(), greet(name = \"Ada\"), greet(\"Rust\", \"?\"))\n",
    )
    .expect("write default parameter source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run default parameter source");
    fs::remove_file(path).expect("remove default parameter source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "Slug! Ada! Rust?\n"
    );
}

#[test]
fn default_expressions_capture_the_function_defining_environment() {
    let path = fixture_path("default-closure-environment");
    fs::write(
        &path,
        "val prefix = \"captured\"\n\
         val fromMaker = fn(suffix:str = prefix):str { suffix }\n\
         val caller = fn(prefix:str):str { fromMaker() }\n\
         println(caller(\"caller\"), fromMaker(suffix = \"explicit\"))\n",
    )
    .expect("write default closure source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run default closure source");
    fs::remove_file(path).expect("remove default closure source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "captured explicit\n"
    );
}

#[test]
fn function_match_bodies_observe_bound_defaults_and_variadics() {
    let path = fixture_path("function-match-call-binding");
    fs::write(
        &path,
        "val classify = fn(first = 1, ...rest) match {\n\
           [1, []] => \"default\"\n\
           [1, [2, 3]] => \"spread\"\n\
           _ => \"other\"\n\
         }\n\
         println(classify(), classify(1, 2, 3), classify(9))\n",
    )
    .expect("write function match source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run function match source");
    fs::remove_file(path).expect("remove function match source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "default spread other\n"
    );
}

#[test]
fn rejects_spread_arguments_for_statically_known_overloads() {
    for (kind, source) in [
        (
            "overloaded-call-spread",
            "val render = fn(value:num) { value }\n\
             val render = fn(value:str) { value }\n\
             val values = [1]\n\
             render(...values)\n",
        ),
        (
            "overloaded-pipeline-spread",
            "val render = fn(first:num, second:num) { first + second }\n\
             val render = fn(first:num, second:str) { first }\n\
             val values = [2]\n\
             1 /> render(...values)\n",
        ),
    ] {
        let path = fixture_path(kind);
        fs::write(&path, source).expect("write overloaded spread source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run overloaded spread source");
        fs::remove_file(path).expect("remove overloaded spread source");

        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8(output.stderr).unwrap().starts_with(
            "slug: semantic error: cannot resolve overload `render` with spread arguments"
        ));
    }
}

#[test]
fn constructs_and_compares_struct_values_with_stored_defaults() {
    let path = fixture_path("struct-foundation");
    fs::write(
        &path,
        "enum UserKind { User {\n\
           name:str,\n\
           sequence = 1,\n\
         } }\n\
         val first = UserKind.User {name: \"Slug\"}\n\
         val second = UserKind.User {name: \"Slug\"}\n\
         enum OtherKind { Other {name:str, sequence = 1} }\n\
         val other = OtherKind.Other {name: \"Slug\"}\n\
         println(first.name, first[\"sequence\"], UserKind.User == UserKind.User, first == second, first == other, match first { _ => \"matched\" })\n",
    )
    .expect("write struct foundation source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run struct foundation source");
    fs::remove_file(path).expect("remove struct foundation source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "Slug 1 true true false matched\n"
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn copies_structs_with_checked_replacement_fields() {
    let path = fixture_path("struct-copy");
    fs::write(
        &path,
        "enum UserKind { User { name:str, active = true } }\n\
         val first = UserKind.User { name: \"Slug\" }\n\
         val second = first + { active: false }\n\
         println(first.name, first.active, second.name, second.active, first == second)\n",
    )
    .expect("write struct copy source");
    let output = slug().arg(&path).output().expect("run struct copy source");
    fs::remove_file(&path).expect("remove struct copy source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "Slug true Slug false false\n"
    );

    fs::write(&path, "val value = 1\nvalue + { field: 2 }\n")
        .expect("write non-struct merge source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run non-struct merge source");
    fs::remove_file(path).expect("remove non-struct merge source");
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8(output.stderr).unwrap().starts_with(
        "slug: semantic error: operator `+` does not accept num and {| field: num |}"
    ));
}

#[test]
fn reports_checked_struct_schema_construction_and_access_errors() {
    let cases = [
        (
            "missing-struct-field",
            "enum UserKind { User {name} }\nUser {}\n",
            "slug: runtime error: missing required struct field 'name'",
        ),
        (
            "unknown-struct-field",
            "enum UserKind { User {name} }\nUser {other: 1}\n",
            "slug: runtime error: struct schema has no field 'other'",
        ),
        (
            "duplicate-struct-construction-field",
            "enum UserKind { User {name} }\nUser {name: \"a\", name: \"b\"}\n",
            "slug: runtime error: duplicate struct field 'name'",
        ),
        (
            "non-schema-construction",
            "1 {name: \"a\"}\n",
            "slug: runtime error: cannot construct struct from num",
        ),
        (
            "unknown-struct-access",
            "enum UserKind { User {name} }\nval user = UserKind.User {name: \"a\"}\nuser.other\n",
            "slug: runtime error: struct has no field 'other'",
        ),
        (
            "duplicate-schema-field",
            "struct {name, name}\n",
            "slug: semantic error: duplicate struct field 'name'",
        ),
    ];

    for (kind, source, expected) in cases {
        let path = fixture_path(kind);
        fs::write(&path, source).expect("write invalid struct source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run invalid struct source");
        fs::remove_file(path).expect("remove invalid struct source");
        let std::process::Output {
            status,
            stdout,
            stderr,
        } = output;
        let status = status.code();
        let stderr = String::from_utf8(stderr).expect("stderr is UTF-8");

        assert_eq!(status, Some(1));
        assert!(stdout.is_empty());
        assert!(
            stderr.starts_with("slug: "),
            "expected {expected}, got {stderr}"
        );
    }
}

#[test]
fn int_truncates_finite_numbers_toward_zero() {
    let path = fixture_path("int-builtin");
    fs::write(&path, "println(int(42), int(42.9), int(-42.9))\n")
        .expect("write int builtin source");
    let output = slug().arg(&path).output().expect("run int builtin source");
    fs::remove_file(&path).expect("remove int builtin source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "42 42 -42\n");
}

#[test]
fn rejects_non_finite_float_literals() {
    let path = fixture_path("non-finite-float");
    fs::write(&path, "1e999\n").expect("write non-finite float source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run non-finite float source");
    fs::remove_file(&path).expect("remove non-finite float source");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug: parse error: non-finite number")
    );
}

#[test]
fn rejects_arithmetic_that_overflows_to_infinity() {
    let path = fixture_path("non-finite-arithmetic");
    fs::write(&path, "1e308 * 1e308\n").expect("write overflowing arithmetic source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run overflowing arithmetic source");
    fs::remove_file(&path).expect("remove overflowing arithmetic source");

    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug: runtime error: numeric operation produced a non-finite number")
    );
}

#[test]
fn nested_closures_capture_the_binding_they_name() {
    let path = fixture_path("nested-closure-captures");
    fs::write(
        &path,
        // A function that already captured `p` creates a closure that also
        // uses it; and in `parent`, local slot 0 (`x`) must not stand in
        // for the enclosing function's slot 0 (`g`).
        "val reused = fn() {\n\
           var p = 1\n\
           val inner = fn() { p = p + 1\n val f = fn() { p }\n f() }\n\
           inner()\n\
         }\n\
         val clash = fn() {\n\
           val g = \"g\"\n\
           val parent = fn(x:str) { val child = fn() { x + g }\n child() }\n\
           parent(\"x\")\n\
         }\n\
         val deep = fn() {\n\
           val v = \"deep\"\n\
           val b = fn(q:num) { val c = fn(r:num) { val d = fn() { v }\n d() }\n c(1) }\n\
           b(2)\n\
         }\n\
         val shared = fn() {\n\
           var n = 0\n\
           val outer = fn() { val bump = fn() { n = n + 1 }\n bump()\n bump()\n n }\n\
           outer() + n\n\
         }\n\
         println(reused(), clash(), deep(), shared())\n",
    )
    .expect("write nested closure source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run nested closure source");
    fs::remove_file(path).expect("remove nested closure source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "2 xg deep 4\n");
}

#[test]
fn local_functions_call_themselves_by_name() {
    let path = fixture_path("local-self-reference");
    fs::write(
        &path,
        // The local `go` shadows the module's; a nested closure reaches the
        // enclosing function by name; and a later overload calls the set.
        "val go = 99\n\
         val shadow = fn() {\n\
           val go = fn(n:num):str { if (n == 0) { \"inner\" } else { go(n - 1) } }\n\
           go(2)\n\
         }\n\
         val nested = fn() {\n\
           val walk = fn(xs:list<num>):num {\n\
             match xs { [] => 0 ; [head, ...rest] => { val add = fn() { head + walk(rest) }\n add() } }\n\
           }\n\
           walk([1, 2, 3])\n\
         }\n\
         val overloads = fn() {\n\
           val f = fn(a:str):str { \"one \" + a }\n\
           val f = fn(a:str, b:str):str { f(a) + b }\n\
           f(\"x\", \"y\")\n\
         }\n\
         println(go, shadow(), nested(), overloads())\n",
    )
    .expect("write local self-reference source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run local self-reference source");
    fs::remove_file(path).expect("remove local self-reference source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "99 inner 6 one xy\n"
    );
}

#[test]
fn else_may_start_a_line() {
    let path = fixture_path("else-newline");
    fs::write(
        &path,
        "val grade = fn(x) {\n\
           if (x > 1) {\n\
             \"big\"\n\
           }\n\
         \n\
           // a comment between\n\
           else if (x > 0) {\n\
             \"one\"\n\
           }\n\
           else {\n\
             \"small\"\n\
           }\n\
         }\n\
         val limit = 2\n\
         println(grade(5), grade(1), grade(0), limit)\n",
    )
    .expect("write else source");
    let output = slug().arg(&path).output().expect("run else source");
    fs::remove_file(path).expect("remove else source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "big one small 2\n"
    );
}

#[test]
fn bracketed_expressions_continue_across_lines_inside_blocks() {
    let path = fixture_path("multiline-brackets-in-blocks");
    fs::write(
        &path,
        // Inside a function body, a list and a call continue across lines,
        // while a callback block inside the call still separates its own
        // statements. An exact map pattern closes like any brace.
        "val add = fn(a:num, b:num):num { a + b }\n\
         val apply = fn(f:fn():num):num { f() }\n\
         val body = fn() {\n\
           val xs = [\n\
             1,\n\
             2,\n\
           ]\n\
           val sum = add(xs[0],\n\
             xs[1])\n\
           apply(fn() {\n\
             val a = sum\n\
             val b = 10\n\
             a + b\n\
           })\n\
         }\n\
         val m = {a: 1}\n\
         val shape = match m {\n\
           {|a|} => \"exact\"\n\
           _ => \"other\"\n\
         }\n\
         println(body(), [shape,\n\
           \"after\"])\n",
    )
    .expect("write multiline bracket source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run multiline bracket source");
    fs::remove_file(path).expect("remove multiline bracket source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "13 [\"exact\", \"after\"]\n"
    );
}

#[test]
fn nil_coalescing_defaults_only_nil_and_short_circuits() {
    let path = fixture_path("nil-coalescing");
    fs::write(
        &path,
        "val maybe = fn(x:str|nil):str|nil { x }\n\
         val number = fn(x:num|nil):num|nil { x }\n\
         val needStr = fn(s:str) { s }\n\
         var calls = 0\n\
         val side = fn() { calls = calls + 1\n \"side\" }\n\
         val counts = {a: 2}\n\
         enum UserKind { User { nickname = nil, name:str } }\n\
         val ada = UserKind.User { name: \"Ada\" }\n\
         println(needStr(maybe(\"x\") ?? \"\"), needStr(maybe(nil) ?? \"empty\"))\n\
         println(maybe(\"kept\") ?? side(), calls, maybe(nil) ?? side(), calls)\n\
         println(counts[\"a\"] ?? 0, counts[\"b\"] ?? 0, ada.nickname ?? ada.name ?? \"anonymous\")\n\
         println(number(nil) ?? 0 > 3, number(5) ?? 0 > 3, false ?? true, 0 ?? 1)\n\
         val total = counts[\"z\"]\n\
           ?? 10\n\
         val later = fn() {\n\
           ???\n\
         }\n\
         println(total)\n",
    )
    .expect("write nil coalescing source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run nil coalescing source");
    fs::remove_file(path).expect("remove nil coalescing source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "x empty\nkept 0 side 1\n2 0 Ada\nfalse true false 0\n10\n"
    );
}

#[test]
fn reserved_words_are_keys_properties_and_field_names() {
    let path = fixture_path("reserved-word-keys");
    fs::write(
        &path,
        "val m = {nil: 1, true: 2, if: 3, copy: 4}\n\
         val f = fn() {\n\
           val inner = {\n\
             default: \"d\",\n\
             type: \"t\",\n\
           }\n\
           inner.default\n\
         }\n\
         enum ConfigKind { Config { copy = false, return:str } }\n\
         val c = ConfigKind.Config { return: \"r\", copy: true }\n\
         val picked = match m {\n\
           {nil: one, if: three} => one + three\n\
           _ => 0\n\
         }\n\
         println(m, m.nil, m.copy, f(), c.copy, c.return, picked)\n",
    )
    .expect("write reserved word key source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run reserved word key source");
    fs::remove_file(path).expect("remove reserved word key source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "{\"nil\": 1, true: 2, \"if\": 3, \"copy\": 4} 1 4 d true r 4\n"
    );
}

#[test]
fn less_than_is_not_a_type_application_however_far_the_next_greater_is() {
    let path = fixture_path("less-than-lookahead");
    fs::write(
        &path,
        // The `> (` six lines below once made `i < size` parse as `i<...>(`.
        "val size = 3\n\
         val at = fn(i:num) { if (i < size) { \"in\" } else { \"out\" } }\n\
         val id = fn<T>(x:T):T { x }\n\
         val nested:list<list<str>> = [[\"a\"]]\n\
         val table:map<str, list<num>> = {a: [1]}\n\
         val check = fn(n:num) {\n\
           if (n > (size - 1)) { \"big\" } else { \"small\" }\n\
         }\n\
         println(at(1), at(5), check(9), id<list<str>>([\"b\"]), nested, table, 16 >> 2)\n",
    )
    .expect("write lookahead source");
    let output = slug().arg(&path).output().expect("run lookahead source");
    fs::remove_file(path).expect("remove lookahead source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "in out big [\"b\"] [[\"a\"]] {\"a\": [1]} 4\n"
    );
}

#[test]
fn local_functions_may_call_functions_declared_later_in_their_block() {
    let path = fixture_path("hoisted-local-functions");
    let run = |source: &str| {
        fs::write(&path, source).expect("write hoisting source");
        let output = slug().arg(&path).output().expect("run hoisting source");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let (code, stdout, stderr) = run("val g = fn() { \"outer g\" }\n\
         val outer = fn() {\n\
           val isEven = fn(n:num):bool { if (n == 0) { true } else { isOdd(n - 1) } }\n\
           val isOdd = fn(n:num):bool { if (n == 0) { false } else { isEven(n - 1) } }\n\
           val f = fn() { g() }\n\
           val g = fn() { \"inner g\" }\n\
           [isEven(10), isOdd(7), f()]\n\
         }\n\
         println(outer())\n");
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "[true, true, \"inner g\"]\n");

    // Using a function before its declaration has run, or a value declared
    // later, is reported where it is used.
    let (code, _, stderr) =
        run("val f = fn() {\n  val r = later()\n  val later = fn() { 1 }\n  r\n}\n");
    assert_eq!(code, Some(1));
    assert!(
        stderr.contains("`later` is used before its declaration"),
        "{stderr}"
    );
    let (code, _, stderr) =
        run("val f = fn() {\n  val use = fn():num { value + 1 }\n  val value = 1\n  use()\n}\n");
    fs::remove_file(&path).expect("remove hoisting source");
    assert_eq!(code, Some(1));
    assert!(
        stderr.contains("`value` is declared later in this block"),
        "{stderr}"
    );
}

/// The source compiler puts the named arguments of a builtin's call in
/// parameter order. These give what binding them as the call runs gave.
#[test]
fn named_arguments_of_a_builtin_keep_their_parameters_and_their_order() {
    let path = fixture_path("named-builtin-arguments");
    fs::write(
        &path,
        "val show = fn(e:Error) { println(e.type, e.msg, e.code, e.data) }\n\
         val note = fn(what:str):str { println(\"evaluating\", what); what }\n\
         val main = fn() {\n\
             var n = 1\n\
             val bump = fn():str { n = n + 1; \"after $n\" }\n\
             show(Error(type = \"t\", msg = \"m$n\"))\n\
             show(Error(data = 3, msg = \"gap\"))\n\
             show(Error(\"positional\", code = \"c\", type = \"t\"))\n\
             show(Error(type = note(\"first\"), msg = note(\"second\")))\n\
             show(Error(type = \"v$n\", msg = bump()))\n\
             show(Error(data = {n: n}, type = note(\"third\"), msg = bump()))\n\
             println(int(value = 4.7))\n\
         }\n",
    )
    .expect("write fixture");
    let output = slug().arg(&path).output().expect("run slug");
    fs::remove_file(&path).expect("remove fixture");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "t m1 nil nil\n\
         Error gap nil 3\n\
         t positional c nil\n\
         evaluating first\n\
         evaluating second\n\
         first second nil nil\n\
         v1 after 2 nil nil\n\
         evaluating third\n\
         third after 3 nil {\"n\": 2}\n\
         4\n"
    );
}

/// A name a module or a function binds is not the builtin's, so its
/// arguments are bound to the parameters of what it names.
#[test]
fn named_arguments_follow_whatever_shadows_a_builtin() {
    let mine_name = format!("slug_cli_own_error_{}", std::process::id());
    let mine = std::env::temp_dir().join(format!("{mine_name}.slug"));
    fs::write(
        &mine,
        "export val Error = fn(type:str, msg:str) { \"imported: \" + type + \",\" + msg }\n",
    )
    .expect("write module");
    let cases = [
        (
            "val later = fn() { Error(msg = \"m\", type = \"t\") }\n\
             val Error = fn(type:str, msg:str) { \"module: \" + type + \",\" + msg }\n\
             val main = fn() { println(later()) }\n"
                .to_string(),
            "module: t,m\n",
        ),
        (
            "val main = fn() {\n\
                 val Error = fn(type:str, msg:str) { \"local: \" + type + \",\" + msg }\n\
                 val inner = fn() { Error(msg = \"m\", type = \"t\") }\n\
                 println(inner())\n\
             }\n"
            .to_string(),
            "local: t,m\n",
        ),
        (
            format!(
                "val {{*}} = import(\"{mine_name}\")\n\
                 val main = fn() {{ println(Error(msg = \"m\", type = \"t\")) }}\n"
            ),
            // `{*}` does not replace a builtin, which the module already has.
            "{\"type\": \"t\", \"msg\": \"m\", \"code\": nil, \"data\": nil, \"cause\": nil}\n",
        ),
    ];
    for (index, (source, expected)) in cases.into_iter().enumerate() {
        let path = fixture_path(&format!("shadowed-builtin-{index}"));
        fs::write(&path, source).expect("write fixture");
        let output = slug().arg(&path).output().expect("run slug");
        fs::remove_file(&path).expect("remove fixture");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            expected,
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    fs::remove_file(&mine).expect("remove module");
}

#[test]
fn copy_and_struct_are_ordinary_names() {
    let directory = fixture_path("copy-and-struct-names");
    fs::create_dir_all(&directory).expect("create fixture directory");
    let path = directory.join("main.slug");
    fs::write(
        &path,
        "val copy = 1\nval struct = 2\nval s = {copy: copy, struct: struct}\nprintln(s.copy + s.struct)\n",
    )
    .expect("write source");
    let output = slug().arg(&path).output().expect("run source");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "3\n", "{output:?}");
    fs::remove_dir_all(directory).expect("remove fixtures");
}

#[test]
fn a_coalesce_may_return_or_throw() {
    let path = fixture_path("coalesce-leaves");
    fs::write(
        &path,
        "val doubled = fn(n:num|nil):num {\n\
             val value = n ?? return -1\n\
             value * 2\n\
         }\n\
         val needed = fn(n:num|nil):num {\n\
                 n ?? throw Error(type = \"missing\", msg = \"no n\")\n\
         }\n\
         println(doubled(4), doubled(nil), needed(7))\n\
         println(needed(nil))\n",
    )
    .expect("write Slug source");
    let output = slug().arg(&path).output().expect("run Slug source");
    fs::remove_file(path).expect("remove Slug source");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "8 -1 7\n",
        "{stderr}"
    );
    assert!(!output.status.success());
    assert!(stderr.contains("missing"), "{stderr}");
}

#[test]
fn a_closed_output_pipe_ends_the_program_quietly() {
    let path = fixture_path("closed-pipe");
    fs::write(
        &path,
        "val write = fn(n:num) { println(\"line\"); recur(n + 1) }\nwrite(0)\n",
    )
    .expect("write Slug source");
    let mut child = slug()
        .arg(&path)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("run Slug source");
    drop(child.stdout.take());
    let output = child.wait_with_output().expect("wait for Slug");
    fs::remove_file(path).expect("remove Slug source");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    assert_eq!(output.status.code(), Some(141));
}
