//! Record types, schemas, and structs: fields, merges, and nominal identity.

use super::*;

#[test]
fn record_types_check_maps_and_structs_by_their_fields() {
    let path = fixture_path("record-types");
    fs::write(
        &path,
        "type Named = {name: str}\n\
         type Player = {\n\
           name: str\n\
           hp: num\n\
           guild: str|nil\n\
         }\n\
         type Box<T> = {value: T}\n\
         type Tree = {value: num, children: list<Tree>}\n\
         enum PetKind { Pet { name: str, legs: num = 4 } }\n\
         val greet = fn(who:Named):str { \"hi \" + who.name }\n\
         val heal = fn(p:Player):num { p.hp + 1 }\n\
         val guild = fn(p:{guild: str|nil}):str { if (p.guild != nil) { p.guild } else { \"none\" } }\n\
         val unbox = fn<T>(box:Box<T>):T { box.value }\n\
         val p = {name: \"bo\", hp: 2, guild: nil}\n\
         val t:Tree = {value: 1, children: [{value: 2, children: []}]}\n\
         val counts:map<str, num> = {a: 1, b: 2}\n\
         val healed = p + {hp: 9}\n\
         val {name, hp} = p + {hp: 5}\n\
         val quoted:{\"first name\": str} = {\"first name\": \"x\"}\n\
         val kind = fn(v) match {\n\
           r: {name: str} => r.name\n\
           r: {weight: num} => \"weighs ${r.weight}\"\n\
           _ => \"?\"\n\
         }\n\
         val main = fn() {\n\
           println(greet({name: \"ann\", extra: 1}), greet(PetKind.Pet { name: \"rex\" }), heal(p), heal(healed))\n\
           println(guild(p), guild({guild: \"g\"}), guild({}), unbox({value: \"s\"}) + \"!\")\n\
           println(t.children[0].value, counts, name, hp, quoted)\n\
           println(kind({name: \"a\"}), kind(PetKind.Pet { name: \"p\" }), kind({weight: 3}), kind({name: 1}), kind(3))\n\
         }\n",
    )
    .expect("write record types");
    let output = slug().arg(&path).output().expect("run record types");
    assert_eq!(
        String::from_utf8(output.stdout.clone()).unwrap(),
        "hi ann hi rex 3 10\n\
         none g none s!\n\
         2 {\"a\": 1, \"b\": 2} bo 5 {\"first name\": \"x\"}\n\
         a p weighs 3 ? ?\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Record match constraints survive a compiled artifact.
    let artifact = path.with_extension("cslug");
    let compile = slug()
        .args([
            "compile",
            path.to_str().unwrap(),
            artifact.to_str().unwrap(),
        ])
        .output()
        .expect("compile record types");
    assert!(compile.status.success(), "{compile:?}");
    let run = slug()
        .args(["run", artifact.to_str().unwrap()])
        .output()
        .expect("run record types artifact");
    assert_eq!(
        String::from_utf8(run.stdout).unwrap(),
        String::from_utf8(output.stdout).unwrap()
    );
    fs::remove_file(&artifact).expect("remove record types artifact");

    fs::remove_file(&path).expect("remove record type source");
}

#[test]
fn record_type_mismatches_name_the_field() {
    let path = fixture_path("record-type-errors");
    let prelude = "enum PetKind { Pet { name: str } }\n\
                   val greet = fn(who:{name: str}):str { who.name }\n";
    for (source, message) in [
        (
            "greet({nam: \"ann\"})",
            "expected {name: str}, got {| nam: str |}: field `name` is missing",
        ),
        (
            "greet({name: 3})",
            "expected {name: str}, got {| name: num |}: field `name` is num, but must be str",
        ),
        (
            "val m:map<str, str> = {name: \"a\"}\ngreet(m)",
            "field `name` may be missing, which reads `nil`, but must be str",
        ),
        (
            "val f = fn(p:{name: num}) { p }\nf(PetKind.Pet { name: \"x\" })",
            "got PetKind.Pet: field `name` is str, but must be num",
        ),
        (
            "enum RockKind { Rock { weight: num } }\ngreet(RockKind.Rock { weight: 1 })",
            "the struct has no field `name`",
        ),
        (
            "val f = fn(p:{name: str}):num { p.name }",
            "expected num, got str",
        ),
        (
            "val p = {hp: 1}\nval q = p + {hp: \"x\"}\nval f = fn(r:{hp: num}) { r }\nf(q)",
            "field `hp` is str, but must be num",
        ),
        (
            "val f = fn(p:{hp: str}) { val {hp} = p\nhp - 1 }",
            "expected num, got str",
        ),
        ("type Bad = {}", "a record type needs at least one field"),
        ("type Bad = {a: num, a: str}", "duplicate record field `a`"),
        ("type Bad = {| |}", "a record type needs at least one field"),
        (
            "type Bad = {| a: num, a: str |}",
            "duplicate record field `a`",
        ),
        ("type Bad = {| a: num", "expected |} in closed record type"),
        (
            "type Bad = {| a: num }",
            "expected |} in closed record type",
        ),
        (
            "val k = fn(v:PetKind.Pet):str match { r: {name: num} => \"n\"; _ => \"p\" }",
            "match case cannot match remaining type PetKind.Pet",
        ),
        (
            "val k = fn(v:PetKind.Pet):str match { r: {name: str} => r.name; _ => \"p\" }",
            "match case is unreachable",
        ),
    ] {
        fs::write(&path, format!("{prelude}{source}\n")).expect("write record type error");
        let output = slug().arg(&path).output().expect("run record type error");
        assert_eq!(output.status.code(), Some(1), "{source}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(message), "{source}: {stderr}");
    }
    fs::remove_file(&path).expect("remove record type source");
}

#[test]
fn matches_and_destructures_structs_by_schema_identity() {
    let path = fixture_path("struct-patterns");
    fs::write(
        &path,
        "enum UserKind { User { name:str, active = true } }\nenum OtherUserKind { OtherUser { name:str, active = true } }\nval user = UserKind.User { name: \"Slug\" }\nval describe = fn(value:any) match {\n  {name, active: true}: UserKind.User => name\n  _ => \"other\"\n}\nval missing = fn(value:any) match {\n  {missing}: UserKind.User => \"matched\"\n  _ => \"other\"\n}\nprintln(describe(user), describe(OtherUserKind.OtherUser { name: \"Slug\" }), missing(user), user.name)\n",
    )
    .expect("write struct pattern source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run struct pattern source");
    fs::remove_file(&path).expect("remove struct pattern source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "Slug other other Slug\n"
    );

    fs::write(
        &path,
        "enum UserKind { User { name } }\nmatch UserKind.User { name: \"Slug\" } { {name, name}: UserKind.User => name }\n",
    )
    .expect("write duplicate struct pattern source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run duplicate struct pattern source");
    fs::remove_file(&path).expect("remove duplicate struct pattern source");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug: parse error: duplicate map pattern key `name`")
    );

    fs::write(
        &path,
        "val NotSchema = 1\nmatch (nil) { _: struct<NotSchema> => true }\n",
    )
    .expect("write invalid struct pattern schema source");
    let output = slug()
        .arg(&path)
        .output()
        .expect("run invalid struct pattern schema source");
    fs::remove_file(path).expect("remove invalid struct pattern schema source");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .starts_with("slug:")
    );
}

#[test]
fn a_record_merge_sets_listed_fields_of_a_map_or_a_struct() {
    let run = |source: &str| {
        let path = fixture_path("record-merge");
        fs::write(&path, source).expect("write record merge");
        let output = slug().arg(&path).output().expect("run record merge");
        fs::remove_file(&path).expect("remove record merge");
        (
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    // A map and a struct of the record type are each updated, keeping it.
    let (stdout, stderr) = run("type E = {n: num, name: str}\n\
         val bump = fn(e:E):E { e + {n: e.n + 1} }\n\
         enum PKind { P { n: num, name: str, extra: bool } }\n\
         println(bump({n: 1, name: \"map\"}), bump(PKind.P { n: 1, name: \"struct\", extra: true }))\n");
    assert_eq!(
        stdout,
        "{\"n\": 2, \"name\": \"map\"} PKind.P {\"n\": 2, \"name\": \"struct\", \"extra\": true}\n",
        "{stderr}"
    );
    // A key the type does not list could be a field a struct lacks.
    let (_, stderr) = run("type E = {n: num}\nval f = fn(e:E) { e + {other: 1} }\n");
    assert!(
        stderr.contains(
            "which has no field `other`; a record merge sets only the fields its type lists"
        ),
        "{stderr}"
    );
    // A struct's merge is checked against its schema, as `copy` is.
    let (_, stderr) = run(
        "enum PKind { P { n: num } }\nval dyn = fn(x:any|nil):any|nil { x }\nprintln((dyn(PKind.P { n: 1 }) as PKind.P) + {n: \"s\"})\n",
    );
    assert!(stderr.contains("expected num, got str"), "{stderr}");
}

#[test]
fn a_struct_merge_sets_fields_as_a_copy_does() {
    let run = |source: &str| {
        let path = fixture_path("struct-merge");
        fs::write(&path, source).expect("write struct merge");
        let output = slug().arg(&path).output().expect("run struct merge");
        fs::remove_file(&path).expect("remove struct merge");
        (
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let schema = "enum PKind { P { n: num, name: str } }\nval p = PKind.P { n: 1, name: \"a\" }\n";

    // A value the checker knows is a struct keeps its schema.
    let (stdout, stderr) = run(&format!(
        "{schema}val f = fn(p:PKind.P):PKind.P {{ p + {{name: \"b\"}} }}\n\
         println(f(p), f(p) == PKind.P {{ n: 1, name: \"b\" }})\n"
    ));
    assert_eq!(
        stdout, "PKind.P {\"n\": 1, \"name\": \"b\"} true\n",
        "{stderr}"
    );

    // Its fields are checked as a copy checks them.
    for (merge, message) in [
        ("p + {zz: 2}", "struct has no field `zz`"),
        ("p + {n: \"s\"}", "expected num, got str"),
        ("p + {n: 2, n: 3}", "map literal repeats key `n`"),
    ] {
        let (_, stderr) = run(&format!("{schema}println({merge})\n"));
        assert!(stderr.contains(message), "{merge}: {stderr}");
    }

    // Keys known only when it runs are strings, checked by the copy.
    let (stdout, stderr) = run(&format!(
        "{schema}val k = \"n\"\nval m:map<str, num> = {{n: 9}}\n\
         println(p + {{[k]: 5}}, p + m)\n"
    ));
    assert_eq!(
        stdout, "PKind.P {\"n\": 5, \"name\": \"a\"} PKind.P {\"n\": 9, \"name\": \"a\"}\n",
        "{stderr}"
    );
    let (_, stderr) = run(&format!(
        "{schema}val f = fn(p:PKind.P, m:map<num, num>) {{ p + m }}\n"
    ));
    assert!(
        stderr.contains("named by the map's keys, which are num, not str"),
        "{stderr}"
    );
}

#[test]
fn a_closed_record_is_json_and_an_open_one_is_not() {
    let path =
        std::env::temp_dir().join(format!("slug-cli-closed-json-{}.slug", std::process::id()));
    for (source, message) in [
        (
            "type Dep = {name: str, version: str}\nval dep:Dep = {name: \"a\", version: \"1\"}\nval value:json.Json = dep",
            Some("expected Json, got {name: str, version: str}"),
        ),
        (
            "type Dep = {| name: str, version: str |}\nval dep:Dep = {name: \"a\", version: \"1\"}\nval value:json.Json = dep\nprintln(json.stringify(value))",
            None,
        ),
    ] {
        fs::write(
            &path,
            format!("val json = import(\"slug.fmt.json\")\n{source}\n"),
        )
        .expect("write closed json");
        let output = slug().arg(&path).output().expect("run closed json");
        let stderr = String::from_utf8_lossy(&output.stderr);
        if let Some(message) = message {
            assert_eq!(output.status.code(), Some(1), "{source}: {stderr}");
            assert!(stderr.contains(message), "{source}: {stderr}");
        } else {
            assert!(output.status.success(), "{source}: {stderr}");
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                "{\"name\":\"a\",\"version\":\"1\"}\n"
            );
        }
    }
    let _ = fs::remove_file(&path);
}
