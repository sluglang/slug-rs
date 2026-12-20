//! Type aliases: transparent, generic, recursive, and imported.

use super::*;

#[test]
fn transparent_type_aliases_preserve_underlying_types() {
    let path = fixture_path("transparent-aliases");
    fs::write(
        &path,
        "type Path = str;\n\
         type Paths = list<Path>;\n\
         type MaybePath = Path|nil;\n\
         val echo = fn(value:Path):str { value }\n\
         val classify = fn(value) match { _:Path => \"path\"; _ => \"other\" }\n\
         enum SKind { S { name:str } }\n\
         type User = SKind.S;\n\
         val paths:Paths = [\"Slug\"]\n\
         val user:User = SKind.S {name: \"Nominal\"}\n\
         val missing:MaybePath = nil\n\
         println(echo(paths[0]), classify(paths[0]), user.name, missing == nil)\n",
    )
    .expect("write alias source");
    let output = slug().arg(&path).output().expect("run alias source");
    fs::remove_file(&path).expect("remove alias source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "Slug path Nominal true\n"
    );
}

#[test]
fn type_aliases_reject_cycles_and_type_arguments_to_a_plain_alias() {
    let path = fixture_path("type-alias-errors");
    fs::write(&path, "type First = Second\ntype Second = First\n").expect("write cyclic aliases");
    let output = slug().arg(&path).output().expect("run cyclic aliases");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("recursive type alias: First -> Second -> First"),
        "{stderr}"
    );

    fs::write(&path, "type Path = str\nval path:Path<str> = \"Slug\"\n")
        .expect("write generic alias use");
    let output = slug().arg(&path).output().expect("run generic alias use");
    fs::remove_file(&path).expect("remove alias source");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("type alias `Path` cannot accept type arguments")
    );
}

#[test]
fn generic_type_aliases_fill_in_their_parameters_at_each_use() {
    let path = fixture_path("generic-type-aliases");
    fs::write(
        &path,
        "type Optional<T> = T|nil\n\
         type Pair<T, U> = [T, U]\n\
         type Twin<T> = Pair<T, T>\n\
         type Table<V> = map<str, list<Optional<V>>>\n\
         val first = fn(pair:Pair<num, str>):num { pair[0] }\n\
         val label = fn(name:Optional<str>):str { name ?? \"anon\" }\n\
         val twins:Twin<num> = [1, 2]\n\
         val table:Table<num> = {a: [1, nil]}\n\
         val keep = fn<T>(value:Optional<T>, fallback:T):T { value ?? fallback }\n\
         val classify = fn(v) match { n: Optional<num> => \"optional\"; _ => \"other\" }\n\
         val main = fn() {\n\
           println(first([1, \"a\"]), label(nil), label(\"Ada\"), twins, table, keep(nil, 3))\n\
           println(classify(nil), classify(\"a\"))\n\
         }\n",
    )
    .expect("write generic aliases");
    let output = slug().arg(&path).output().expect("run generic aliases");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "1 anon Ada [1, 2] {\"a\": [1, nil]} 3\noptional other\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    for (source, message) in [
        ("val x:Optional<num> = \"a\"", "expected num|nil, got str"),
        (
            "val x:Optional = 1",
            "type alias `Optional` needs 1 type argument(s)",
        ),
        (
            "val x:Pair<num> = [1]",
            "type alias `Pair` takes 2 type argument(s), got 1",
        ),
        ("val x:Nope<num> = 1", "unknown type constructor `Nope`"),
        ("type Bad<T, T> = T", "duplicate type parameter `T`"),
        (
            "type Loop<T> = Loop<T>|nil",
            "recursive type alias: Loop -> Loop",
        ),
    ] {
        fs::write(
            &path,
            format!("type Optional<T> = T|nil\ntype Pair<T, U> = [T, U]\n{source}\n"),
        )
        .expect("write alias error");
        let output = slug().arg(&path).output().expect("run alias error");
        assert_eq!(output.status.code(), Some(1), "{source}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(message), "{source}: {stderr}");
    }
    fs::remove_file(&path).expect("remove alias source");
}

#[test]
fn recursive_type_aliases_are_contractive_and_regular() {
    let path = fixture_path("recursive-type-aliases");
    fs::write(
        &path,
        "type Json = nil|bool|num|str|list<Json>|map<str, Json>\n\
         type Tree<T> = [T, list<Tree<T>>]\n\
         type Even = list<Odd>|nil\n\
         type Odd = map<str, Even>\n\
         type Box<T> = list<T>\n\
         type Boxes = Box<Boxes>|nil\n\
         val doc:Json = {name: \"slug\", tags: [\"a\"], nested: {deep: [1, {x: nil}]}}\n\
         val tree:Tree<num> = [1, [[2, []], [3, [[4, []]]]]]\n\
         val even:Even = [{a: [{b: nil}]}]\n\
         val boxes:Boxes = [[nil]]\n\
         val count = fn(node:Tree<num>):num {\n\
           val go = fn(children:list<Tree<num>>, i:num, total:num):num {\n\
             if (i == len(children)) { total } else { recur(children, i + 1, total + count(children[i])) }\n\
           }\n\
           go(node[1], 0, 1)\n\
         }\n\
         val name = match doc { fields: map => fields[\"name\"]; _ => nil }\n\
         val main = fn() { println(count(tree), name, even, boxes) }\n",
    )
    .expect("write recursive aliases");
    let output = slug().arg(&path).output().expect("run recursive aliases");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "4 slug [{\"a\": [{\"b\": nil}]}] [[nil]]\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    for (source, message) in [
        (
            "type Loop = Loop|nil",
            "recursive type alias: Loop -> Loop; a reference back",
        ),
        (
            "type A = B\ntype B = A",
            "recursive type alias: A -> B -> A",
        ),
        (
            "type Opt<T> = T|nil\ntype L = Opt<L>",
            "recursive type alias: L -> Opt -> L",
        ),
        (
            "type Nest<T> = list<Nest<list<T>>>",
            "recursive type alias `Nest` must refer to itself with the same type arguments",
        ),
        (
            "type Json = nil|num|list<Json>\nval bad:Json = [1, \"x\"]",
            "expected Json, got list<num|str>",
        ),
        (
            "type Json = nil|num|list<Json>\nval f = fn(v) match { j: Json => 1; _ => 2 }",
            "match type constraint is not runtime-checkable",
        ),
    ] {
        fs::write(&path, format!("{source}\n")).expect("write recursive alias error");
        let output = slug()
            .arg(&path)
            .output()
            .expect("run recursive alias error");
        assert_eq!(output.status.code(), Some(1), "{source}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(message), "{source}: {stderr}");
    }
    fs::remove_file(&path).expect("remove recursive alias source");
}
