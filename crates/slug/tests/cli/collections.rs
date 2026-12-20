//! Collections: map keys, list and map updates, aliasing, and concatenation.

use super::*;

#[test]
fn type_check_validates_known_operations_and_preserves_collection_results() {
    let path = fixture_path("checked-expression-operations");
    fs::write(
        &path,
        "val numbers:list<num> = [1, 2]\n\
         val labels:map<str, str> = {first: \"Slug\"}\n\
         val item:num = numbers[0]\n\
         val maybe:str|nil = labels.first\n\
         val slice:list<num> = numbers[0:1]\n\
         val letter:str = \"Slug\"[3]\n\
         val textSlice:str = \"Slug\"[1:3]\n\
         val joined:list<num> = numbers + [3]\n\
         val appended:list<num> = joined :+ 4\n\
         val prepended:list<num> = 0 +: appended\n\
         val repeated:str = \"go\" * 2\n\
         val rendered:str = \"list of two + \" + len(numbers)\n\
         println(item, maybe, slice, letter, textSlice, prepended, repeated, rendered)\n",
    )
    .expect("write checked expression source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run checked expression source");
    fs::remove_file(&path).expect("remove checked expression source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "1 Slug [1] g lu [0, 1, 2, 3, 4] gogo list of two + 2\n"
    );

    for (source, expected) in [
        ("val value = \"name\" - 1\n", "expected num, got str"),
        ("val value = [1][\"first\"]\n", "expected num, got str"),
        ("val value = {name: 1}[true]\n", "expected str, got bool"),
        (
            "val value = 1[0]\n",
            "operator `[]` does not accept num and num",
        ),
        ("val value = 1[0:1]\n", "expected list, got num"),
    ] {
        fs::write(&path, source).expect("write invalid checked expression source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run invalid checked expression source");
        assert_eq!(output.status.code(), Some(1));
        assert!(
            String::from_utf8(output.stderr)
                .unwrap()
                .starts_with(&format!("slug: semantic error: {expected}"))
        );
    }
    fs::remove_file(path).expect("remove invalid checked expression source");
}

#[test]
fn type_check_preserves_static_map_members_across_dot_chains() {
    let path = fixture_path("checked-map-member-chains");
    fs::write(
        &path,
        "val times_two = fn(value:num):num { value * 2 }\n\
         val m1 = {key: times_two}\n\
         val m2 = {key: m1}\n\
         val m3 = {key: m2}\n\
         println(10 /> m1.key, 10 /> m2.key.key, 10 /> m3.key.key.key)\n",
    )
    .expect("write checked map member chain source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run checked map member chain source");
    fs::remove_file(path).expect("remove checked map member chain source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "20 20 20\n");
}

#[test]
fn type_check_allows_strings_to_concatenate_lists_and_maps() {
    let path = fixture_path("string-collection-concatenation");
    fs::write(
        &path,
        "val listText:str = \"items: \" + [1, 2]\nval mapText:str = \"data: \" + {status: \"ok\"}\nprintln(listText, mapText)\n",
    )
    .expect("write string collection concatenation source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run string collection concatenation source");
    fs::remove_file(path).expect("remove string collection concatenation source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "items: [1, 2] data: {\"status\": \"ok\"}\n"
    );
}

#[test]
fn appends_and_prepends_list_values_with_checked_operands() {
    let path = fixture_path("list-concatenation");
    fs::write(
        &path,
        "val original = [1, 2]\nval appended = original :+ 3\nval combined = original + [3, 4]\nprintln(original, appended, 0 +: original, combined, len(0x\"0102\" + 0x\"0304\"), 1 +: 0x\"0203\" + 0x\"04\" :+ 5, 0x\"01\" +: 0x\"0203\" + 0x\"04\" :+ 0x\"05\", 1 +: 2 +: 3 +: 0x\"\")\n",
    )
        .expect("write list concatenation source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run list concatenation source");
    fs::remove_file(&path).expect("remove list concatenation source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "[1, 2] [1, 2, 3] [0, 1, 2] [1, 2, 3, 4] 4 0x\"0102030405\" 0x\"0102030405\" 0x\"010203\"\n"
    );

    fs::write(&path, "1 :+ 2\n").expect("write invalid list concatenation source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run invalid list concatenation source");
    fs::remove_file(path).expect("remove invalid list concatenation source");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug: semantic error:")
    );
}

#[test]
fn collection_updates_preserve_local_and_closure_aliases() {
    let path = fixture_path("collection-aliases");
    fs::write(
        &path,
        "enum UserKind { User { name, active = true } }\n\
         val list = [1, 2]\n\
         val bytes = 0x\"0203\"\n\
         val map = {stable: 1, replace: 2}\n\
         val user = UserKind.User { name: \"Slug\" }\n\
         val captureList = fn() { list }\n\
         val captureBytes = fn() { bytes }\n\
         val captureMap = fn() { map }\n\
         val captureUser = fn() { user }\n\
         val appended = list :+ 3\n\
         val prepended = 0 +: list\n\
         val changedBytes = 1 +: bytes :+ 4\n\
         val merged = map + {replace: 20, added: 3}\n\
         val removed = map - \"replace\"\n\
         val copied = map + {replace: 30, added: 4}\n\
         val changedUser = user + {active: false}\n\
         println(list, appended, prepended, bytes, changedBytes, map.replace, merged.replace, removed.replace, copied.replace, user.active, changedUser.active, captureList(), captureBytes(), captureMap().replace, captureUser().active)\n",
    )
    .expect("write collection alias source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run collection alias source");
    fs::remove_file(path).expect("remove collection alias source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "[1, 2] [1, 2, 3] [0, 1, 2] 0x\"0203\" 0x\"01020304\" 2 20 nil 30 true false [1, 2] 0x\"0203\" 2 true\n"
    );
}

#[test]
fn list_rest_views_preserve_aliases_through_closures_and_updates() {
    let path = fixture_path("list-rest-view-aliases");
    fs::write(
        &path,
        "val original = [1, 2, 3, 4]\n\
         val [head, ...tail] = original\n\
         val capture = fn() { tail }\n\
         val changed = tail :+ 5\n\
         val sliced = original[1:3]\n\
         println(head, tail, capture(), changed, sliced, tail == [2, 3, 4], tail[1])\n",
    )
    .expect("write list rest-view alias source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run list rest-view alias source");
    fs::remove_file(path).expect("remove list rest-view alias source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "1 [2, 3, 4] [2, 3, 4] [2, 3, 4, 5] [2, 3] true 3\n"
    );
}

#[test]
fn persistently_merges_removes_and_enumerates_maps() {
    let path = fixture_path("persistent-map-updates");
    fs::write(
        &path,
        "val original = {first: 1, second: 2}\n\
         val merged = original + {second: 20, third: 3}\n\
         val removed = merged - \"second\"\n\
         val repeated = merged + {second: 30}\n\
         println(original.second, merged.first, merged.second, merged.third, removed.second, repeated.second, merged == {third: 3, first: 1, second: 20}, len(keys(merged)), len(keys(removed)), len(original))\n",
    )
    .expect("write persistent map update source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run persistent map update source");
    fs::remove_file(path).expect("remove persistent map update source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "2 1 20 3 nil 30 true 3 2 2\n"
    );
}

#[test]
fn string_concatenation_never_changes_a_retained_string() {
    let path = fixture_path("string-append-aliasing");
    fs::write(
        &path,
        "val base = \"a\"\n\
         val build = fn(n:num, text:str, kept:str):[str, str] { if (n == 0) { [text, kept] } else { recur(n - 1, text + \"b\", text) } }\n\
         val [text, kept] = build(3, base, \"\")\n\
         val number = 1\n\
         println(base, text, kept, base + number + true, base)\n",
    )
    .expect("write string aliasing source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run string aliasing source");
    fs::remove_file(path).expect("remove string aliasing source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "a abbb abb a1true a\n"
    );
}

#[test]
fn number_bytes_and_boolean_literals_are_map_keys() {
    let path = fixture_path("literal-map-keys");
    fs::write(
        &path,
        "val reasons = {200: \"OK\", 404: \"Not Found\"}\n\
         val mixed = {-1: \"negative\", 1.5: \"float\", 0x\"00\": \"bytes\", true: \"yes\", false: \"no\"}\n\
         val named = {nil: 1, copy: 2}\n\
         val found = match ({201: \"Created\", true: \"t\"}) {\n\
           {201: reason, true: flag} => reason + flag\n\
           _ => \"none\"\n\
         }\n\
         println(reasons[404], mixed[-1], mixed[1.5], mixed[0x\"00\"], mixed[true], mixed[false], named.nil, found)\n\
         println({ -1 })\n",
    )
    .expect("write literal key source");
    let output = slug().arg(&path).output().expect("run literal key source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "Not Found negative float bytes yes no 1 Createdt\n-1\n"
    );

    fs::write(&path, "val m = {1: 1}\nmatch m { {1} => 1; _ => 0 }\n")
        .expect("write shorthand source");
    let output = slug().arg(&path).output().expect("run shorthand source");
    fs::remove_file(&path).expect("remove literal key source");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("a literal map pattern key needs a pattern"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn lists_structs_and_channels_are_map_keys() {
    let path = fixture_path("composite-map-keys");
    fs::write(
        &path,
        "val grid = {[[0, 0]]: \"origin\", [[1, 2]]: \"a\"}\n\
         enum PointKind { Point { x:num, y:num } }\n\
         enum OtherKind { Other { x:num, y:num } }\n\
         val points:map<any, str> = {[PointKind.Point {x: 1, y: 2}]: \"p\"}\n\
         val lookup = fn(key:any):str|nil { points[key] }\n\
         val [ready, _] = chan<num>(1)\n\
         val channels = {[ready]: \"ready\"}\n\
         val fill = fn(i:num, m:map):map { if (i == 100) { m } else { recur(i + 1, m + {[[i, \"x\"]]: i}) } }\n\
         val large = fill(0, {})\n\
         println(grid[[0, 0]], grid[[1.0, 2]], grid[[2, 1]], lookup(PointKind.Point {x: 1, y: 2}), lookup(OtherKind.Other {x: 1, y: 2}))\n\
         println(channels[ready], channels[chan<num>(1)[0]], large[[42, \"x\"]], len(large - [3, \"x\"]))\n",
    )
    .expect("write composite key source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run composite key source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "origin a nil p nil\nready nil 42 99\n"
    );

    for (source, message) in [
        (
            "{[[1, nil]]: 1}",
            "a list containing nil cannot be used as a map key",
        ),
        (
            "{[[1, [2, {}]]]: 1}",
            "a list containing map cannot be used as a map key",
        ),
        ("{[{}]: 1}", "map cannot be used as a map key"),
    ] {
        fs::write(&path, format!("println({source})\n")).expect("write invalid key source");
        let output = slug().arg(&path).output().expect("run invalid key source");
        assert_eq!(output.status.code(), Some(1), "{source}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(message),
            "{source}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    fs::remove_file(&path).expect("remove composite key source");
}

#[test]
fn standard_clutch_preserves_non_string_map_keys() {
    let path = fixture_path("standard-clutch-map-keys");
    fs::write(
        &path,
        "val values = {[1]: \"one\", [true]: \"yes\", name: \"Slug\", [0x\"01\"]: \"byte\"}\n\
         val updated = values + {[1.0]: \"one-point-zero\"}\n\
         val missingRemoved = updated - \"missing\"\n\
         println(updated[1], updated[1.0], updated[true], updated.name, updated[0x\"01\"], updated[\"missing\"], missingRemoved == updated, len(keys(updated)))\n",
    )
    .expect("write standard clutch source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run standard clutch source");
    fs::remove_file(path).expect("remove standard clutch source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "one-point-zero one-point-zero yes Slug byte nil true 4\n"
    );
}

#[test]
fn rejects_every_non_key_collection_value_from_source() {
    let path = fixture_path("invalid-map-key-categories");
    for (name, source, expected) in [
        ("nil", "{[nil]: 1}\n", "nil cannot be used as a map key"),
        (
            "list",
            "{[[nil]]: 1}\n",
            "a list containing nil cannot be used as a map key",
        ),
        ("map", "{[{}]: 1}\n", "map cannot be used as a map key"),
        (
            "struct",
            "enum UserKind { User { tags = {} } }\n{[UserKind.User {}]: 1}\n",
            "a struct containing map cannot be used as a map key",
        ),
    ] {
        fs::write(&path, source).expect("write invalid map-key source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run invalid map-key source");
        assert_eq!(output.status.code(), Some(1), "{name}");
        assert!(output.stdout.is_empty(), "{name}");
        assert!(
            String::from_utf8(output.stderr)
                .expect("stderr is UTF-8")
                .starts_with(&format!("slug: runtime error: {expected}")),
            "{name}"
        );
    }
    fs::remove_file(path).expect("remove invalid map-key source");
}

#[test]
fn persistently_copies_maps_with_string_key_updates() {
    let path = fixture_path("map-copy");
    fs::write(
        &path,
        "val opts = {timeout: 1000, retries: 2}\n\
         val next = opts + {timeout: 5000, retries: 3, mode: \"fast\"}\n\
         println(opts.timeout, opts.retries, opts.mode, next.timeout, next.retries, next.mode)\n",
    )
    .expect("write map copy source");
    let output = slug().arg(&path).output().expect("run map copy source");
    fs::remove_file(path).expect("remove map copy source");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        "1000 2 nil 5000 3 fast\n"
    );
}

#[test]
fn lists_maps_tasks_and_sources_are_covariant_and_sinks_contravariant() {
    let path = fixture_path("collection-variance");
    let run = |source: &str| {
        fs::write(&path, source).expect("write collection variance source");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run collection variance source");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    let (code, stdout, stderr) = run("val mixed:list<num|str> = [1, 2]\n\
         var record:map<str, any|nil> = {kind: \"text\"}\n\
         record = {kind: \"number\", value: 1}\n\
         val nested:list<list<num|nil>> = [[1], [2]]\n\
         val widen = fn(pending:task<num>) { val wider:task<num|str> = pending; wider }\n\
         val [taking, giving] = chan<num|str>(1)\n\
         val narrower:sink<num> = taking\n\
         val wider:source<num|str|nil> = giving\n\
         println(mixed, record, nested)\n");
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(
        stdout,
        "[1, 2] {\"kind\": \"number\", \"value\": 1} [[1], [2]]\n"
    );

    // A covered union member is dropped, so a mismatch names one map type.
    for (source, message) in [
        (
            "val numbers:list<num> = [1, \"a\"]\n",
            "expected list<num>, got list<num|str>",
        ),
        (
            "val [c, _] = chan<num>(1)\nval wide:sink<num|str> = c\n",
            "expected sink<num|str>, got sink<num>",
        ),
        (
            "val pick = fn(c) { if (c) { {a: 1} } else { {a: 1, b: nil} } }\nval n:num = pick(true)\n",
            "expected num, got map<str, num|nil>",
        ),
    ] {
        let (code, _, stderr) = run(source);
        assert_eq!(code, Some(1), "{source}");
        assert!(stderr.contains(message), "{source}: {stderr}");
    }

    // The more specific overload still wins, whichever is declared first.
    let (code, stdout, stderr) = run("val f = fn(xs:list<num|str>) { \"mixed\" }\n\
         val f = fn(xs:list<num>) { \"numbers\" }\n\
         println(f([1]), f([1, \"a\"]))\n");
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "numbers mixed\n");
    fs::remove_file(&path).expect("remove collection variance source");
}

#[test]
fn indexing_a_union_of_collections_yields_any_member_result() {
    let path = fixture_path("union-index");
    let run = |source: &str| {
        fs::write(&path, source).expect("write union index source");
        let output = slug().arg(&path).output().expect("run union index source");
        (
            output.status.code(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };

    let (code, stdout, stderr) = run(
        "val pick = fn(c:bool) { if (c) { {a: 1} } else { {a: \"x\", b: nil} } }\n\
         val list:list<num>|list<str> = [1, 2]\n\
         val text:str|list<str> = \"ab\"\n\
         println(pick(true).a, pick(false)[\"b\"], list[0], list[1:], text[0], text[1:])\n",
    );
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(stdout, "1 nil 1 [2] a b\n");

    for (source, message) in [
        (
            // A field both members list is of either's type for it.
            "val pick = fn(c:bool) { if (c) { {a: 1} } else { {a: \"x\"} } }\nval n:num = pick(true).a\n",
            "expected num, got num|str",
        ),
        (
            "val m:map<str, num>|nil = nil\nm.a\n",
            "operator `[]` does not accept map<str, num>|nil and str",
        ),
        (
            "val l:list<num>|list<str> = [1]\nl[\"a\"]\n",
            "operator `[]` does not accept list<num>|list<str> and str",
        ),
    ] {
        let (code, _, stderr) = run(source);
        assert_eq!(code, Some(1), "{source}");
        assert!(stderr.contains(message), "{source}: {stderr}");
    }
    fs::remove_file(&path).expect("remove union index source");
}

#[test]
fn std_list_helpers_accept_lists_containing_nil() {
    let path = fixture_path("std-lists-with-nil");
    fs::write(
        &path,
        "val {map, find} = import(\"slug.std\")\n\
         val flags = map([0, nil, \"2\"], fn(v) { v == nil })\n\
         val lengths = map([\"a\", \"bb\"], fn(s) { len(s) })\n\
         val found:num|nil = find([nil, 3, 4], fn(v) { v != nil && v > 3 })\n\
         println(flags, lengths, found)\n",
    )
    .expect("write std nil list source");
    let output = slug().arg(&path).output().expect("run std nil list source");
    fs::remove_file(path).expect("remove std nil list source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "[false, true, false] [1, 2] 4\n"
    );
}

#[test]
fn a_maps_own_keys_read_its_values() {
    let run = |source: &str| {
        let path = fixture_path("map-keys");
        fs::write(&path, source).expect("write map keys");
        let output = slug().arg(&path).output().expect("run map keys");
        fs::remove_file(&path).expect("remove map keys");
        (
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    // Over `keys(m)`, directly, through a `val`, or of a field's map, `m[k]`
    // is one of `m`'s values, not `nil`.
    let (stdout, stderr) = run("val {filter, reduce} = import(\"slug.std\")\n\
         val counts:map<str, num> = {a: 1, b: 2}\n\
         val total:num = reduce(keys(counts), 0, fn(sum, k) { sum + counts[k] })\n\
         val ks = keys(counts)\n\
         val go = fn(i:num, acc:num):num { if (i == len(ks)) { acc } else { recur(i + 1, acc + counts[ks[i]]) } }\n\
         type E = {holds: map<str, num>}\n\
         val held = fn(e:E):list<str> { filter(keys(e.holds), fn(k) { e.holds[k] > 1 }) }\n\
         println(total, go(0, 0), held({holds: {x: 1, y: 2}}))\n");
    assert_eq!(stdout, "3 3 [\"y\"]\n", "{stderr}");
    // Another map's keys are not this one's.
    let (_, stderr) = run("val {reduce} = import(\"slug.std\")\n\
         val a:map<str, num> = {x: 1}\n\
         val b:map<str, num> = {y: 2}\n\
         val total:num = reduce(keys(a), 0, fn(sum, k) { sum + b[k] })\n");
    assert!(stderr.contains("num|nil"), "{stderr}");
}
