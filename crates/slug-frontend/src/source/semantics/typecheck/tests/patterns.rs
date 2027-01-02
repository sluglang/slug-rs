//! Patterns, match coverage, and narrowing.

use super::*;

#[test]
fn a_union_of_records_or_tuples_narrows_by_its_tag() {
    const TYPES: &str = "type Potion = {kind: \"potion\", type: num}\n\
        type Gold = {kind: \"gold\", amount: num}\n\
        type Item = Potion|Gold\n\
        type Act = [\"buy\", num]|[\"sell\", str]\n";
    let compiles = |body: &str| compile_with_builtins(&format!("{TYPES}{body}"));
    // Each is a `num` where narrowed, which a `str` result rejects; a
    // narrowed member's fields are its own.
    for body in [
        "val f = fn(i:Item):str { if (i.kind == \"potion\") { i.type } else { \"\" } }\n",
        "val f = fn(i:Item):str { if (i.kind != \"potion\") { i.amount } else { \"\" } }\n",
        "val f = fn(i:Item):str { match i.kind { \"potion\" => \"\"\n _ => i.amount } }\n",
        "val f = fn(i:Item):str { match i { {kind: \"potion\", type: t} => t\n _ => \"\" } }\n",
        "val f = fn(a:Act):str { if (a[0] == \"buy\") { a[1] } else { \"\" } }\n",
        "val f = fn(a:Act):str { match a { [\"buy\", n] => n\n _ => \"\" } }\n",
    ] {
        let error = compiles(body).expect_err(body);
        assert!(
            error.message.contains("got num"),
            "{body}: {}",
            error.message
        );
    }
    // A match over every tag is exhaustive; one that misses a tag is not,
    // and a tag no member has is unreachable.
    compiles(
        "val f = fn(i:Item):num { match i.kind { \"potion\" => i.type\n \"gold\" => i.amount } }\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
    let missing = compiles("val f = fn(i:Item):num { match i.kind { \"potion\" => 1 } }\n")
        .expect_err("gold is not covered");
    assert!(
        missing.message.contains("missing \"gold\""),
        "{}",
        missing.message
    );
    let unreachable = compiles(
        "val f = fn(i:Item):num { match i.kind { \"potion\" => 1\n \"gold\" => 2\n \"food\" => 3 } }\n",
    )
    .expect_err("food is no tag");
    assert!(
        unreachable.message.contains("unreachable"),
        "{}",
        unreachable.message
    );
    // A `str` is matched as before.
    compiles("val f = fn(s:str):num { match s { \"a\" => 1\n _ => 2 } }\n")
        .unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn a_match_over_a_tagged_union_is_exhaustive_by_its_patterns() {
    const TYPES: &str = "type Item = {kind: \"potion\", type: num}|{kind: \"gold\", amount: num}\n\
        type Act = [\"buy\", num]|[\"sell\", str]\n";
    let compiles = |body: &str| compile_with_builtins(&format!("{TYPES}{body}"));
    for body in [
        "val f = fn(a:Act):num { match a { [\"buy\", n] => n\n [\"sell\", s] => len(s) } }\n",
        "val f = fn(i:Item):num { match i { {kind: \"potion\", type: t} => t\n {kind: \"gold\", amount} => amount } }\n",
        // A pattern with another constraint covers nothing alone.
        "val f = fn(i:Item):num { match i { {kind: \"potion\", type: 0} => 0\n _ => 1 } }\n",
    ] {
        compiles(body).unwrap_or_else(|error| panic!("{body}: {}", error.message));
    }
    for (body, message) in [
        (
            "val f = fn(a:Act):num { match a { [\"buy\", n] => n } }\n",
            "missing [\"sell\", str]",
        ),
        (
            "val f = fn(i:Item):num { match i { {kind: \"potion\", type: t} => t } }\n",
            "missing {amount: num, kind: \"gold\"}",
        ),
        (
            "val f = fn(i:Item):num { match i { {kind: \"potion\", type: t} => t\n {kind: \"gold\", amount} => amount\n _ => 9 } }\n",
            "unreachable",
        ),
    ] {
        let error = compiles(body).expect_err(body);
        assert!(error.message.contains(message), "{body}: {}", error.message);
    }
}

#[test]
fn list_and_tuple_patterns_establish_coverage() {
    let unreachable = "earlier cases match every value it does";
    // `[]` and `[h, ...t]` cover a list, so a case after them cannot match.
    refuses(
        "val f = fn(xs:list<num>):num { match xs { [] => 0; [h, ...t] => h; [_, ...] => 1 } }\n",
        unreachable,
    );
    // Bindings of each element cover a tuple.
    refuses(
        "val f = fn(p:[num, str]):num { match p { [n, _] => n; [_, _] => 0 } }\n",
        unreachable,
    );
    // Literal cases of each value cover a tuple of booleans.
    refuses(
        concat!(
            "val f = fn(p:[bool, bool]):num { match p { [true, true] => 1; ",
            "[true, false] => 2; [false, _] => 3; [_, _] => 4 } }\n",
        ),
        unreachable,
    );
    // Map patterns covering each field cover a record type.
    refuses(
        "val f = fn(p:{x: bool}):num { match p { {x: true} => 1; {x: false} => 2; _ => 3 } }\n",
        unreachable,
    );
    // Cases that leave values uncovered leave a later case reachable.
    compiles(
        "val f = fn(p:[bool, bool]):num { match p { [true, true] => 1; [false, _] => 3; _ => 4 } }\n",
    );
    compiles("val f = fn(xs:list<num>):num { match xs { [] => 0; [h] => h; _ => 2 } }\n");
    // A value of any type may be of each type a case names.
    compiles(
        "val f = fn(v:any|nil):num { match v { nil => 0; s:str => 1; b:bool => 2; _ => 3 } }\n",
    );
    // A map pattern never covers a map, whose keys may be absent.
    compiles("val f = fn(m:map<str, num>):num { match m { {a: a} => a; _ => 0 } }\n");
    // A type parameter's lists are covered as any list is.
    refuses(
        "val f = fn<T>(xs:list<T>):num { match xs { [] => 0; [h, ...t] => 1; _ => 2 } }\n",
        unreachable,
    );
}

#[test]
fn every_match_must_be_exhaustive() {
    let gap = "non-exhaustive match: no case matches some values of";
    // Of a list, a map, a record, or a value of any type, as of a `str`.
    refuses(
        "val f = fn(xs:list<num>):num { match xs { [a, b] => a } }\n",
        gap,
    );
    refuses(
        "val f = fn(m:map<str, num>):num { match m { {a: a} => a } }\n",
        gap,
    );
    refuses(
        "val f = fn(p:{x: num}):num { match p { {x: 0} => 0 } }\n",
        gap,
    );
    refuses(
        "val f = fn(v:any|nil):num { match v { {type: t:str} => 1 } }\n",
        gap,
    );
    // `_ => nil` says the rest gives `nil`.
    compiles("val f = fn(v:any|nil) { match v { {type: t:str} => t; _ => nil } }\n");
    compiles("val f = fn(xs:list<num>):num { match xs { [] => 0; [h, ...t] => h } }\n");
    // A list literal subject is as long as it is written.
    compiles("val n = match [1, 3] { [h, 2] => h; [l, r] => l + r }\n");
    compiles("val e = fn() match { [] => \"empty\" }\n");
    // A subjectless match takes the type of the value piped to it.
    compiles("val first = [1, 2] /> match { [h, ...] => h; [] => 0 }\n");
    refuses("val first = [1, 2] /> match { [h, ...] => h }\n", gap);
}

#[test]
fn a_non_exhaustive_match_suggests_a_last_case_giving_nil() {
    let error = compile_with_builtins("val f = fn(xs:list<num>) { match xs { [a] => a } }\n")
        .expect_err("not exhaustive");
    assert!(
        error.suggestions().iter().any(|suggestion| suggestion
            .edits
            .iter()
            .any(|edit| edit.text == "; _ => nil")),
        "{error:?}"
    );
}

#[test]
fn empty_and_rest_only_map_patterns_cover_as_they_match() {
    // `{...}` matches every map; `{}` only an empty one.
    compiles(
        "val f = fn(m:map<str, num>):str { match m { {} => \"empty\"; {...} => \"some\" } }\n",
    );
    refuses(
        "val f = fn(m:map<str, num>):str { match m { {} => \"empty\" } }\n",
        "non-exhaustive match",
    );
    compiles("val f = fn(r:{a: num}):str { match r { {} => \"empty\"; {a} => \"a\" } }\n");
}

#[test]
fn coverage_of_many_columns_takes_no_exponential_time() {
    // Without the default matrix, checking a wildcard over 24 booleans
    // tries each of their 2^24 combinations.
    let parameters = (0..24)
        .map(|index| format!("p{index}:bool"))
        .collect::<Vec<_>>()
        .join(", ");
    compiles(&format!(
        "val f = fn({parameters}):num match {{ [true, ...] => 1; [_, true, ...] => 2; _ => 3 }}\n"
    ));
}

#[test]
fn structural_coverage_makes_a_closed_match_exhaustive() {
    // A tagged tuple union covered by list patterns of each tag.
    compiles(concat!(
        "type Act = [\"buy\", num]|[\"sell\", str]\n",
        "val f = fn(a:Act):num { match a { [\"buy\", n] => n; [\"sell\", _] => 0 } }\n",
    ));
}

#[test]
fn a_value_of_any_type_says_how_to_narrow_it() {
    refuses(
        "val v:any|nil = 1\nval n:num = v\n",
        "expected num, got any|nil; a value of any type is narrowed first",
    );
}

#[test]
fn an_argument_of_any_type_is_narrowed_first() {
    // As a binding is, so a parameter is a guarantee, not a check.
    refuses(
        "val f = fn(n:num):num { n }\nval v:any|nil = 1\nf(v)\n",
        "expected num, got any|nil; a value of any type is narrowed first",
    );
    // A type argument inferred from one is `any`, as is what it gives.
    refuses(
        "val id = fn<T>(x:T):T { x }\nval v:any = 1\nval n:num = id(v)\n",
        "expected num, got any; a value of any type is narrowed first",
    );
}

#[test]
fn a_bare_kind_case_binds_the_subjects_own_type() {
    // `l` is the subject's `list<V>`, not a list of anything, even
    // through a recursive type.
    refuses(
        "type V = nil|num|list<V>\n\
         val f = fn(v:V):bool {\n\
         match v {\n\
         l:list => l\n\
         _ => false\n\
         }\n\
         }\n",
        "list<V>",
    );
}

#[test]
fn a_bare_kind_case_leaves_the_other_members() {
    compile_with_builtins(
        "val f = fn(v:list<num>|{name: str}):str {\n\
         match v {\n\
         l:list => \"list\"\n\
         r => r.name\n\
         }\n\
         }\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn a_record_pattern_binds_its_fields_types() {
    let error = compile_with_builtins(
        "val f = fn(v:num|{kind: \"a\", xs: list<str>}|{kind: \"b\"}):bool {\n\
         match v {\n\
         {kind: \"a\", xs: xs} => xs\n\
         _ => false\n\
         }\n\
         }\n",
    )
    .expect_err("xs is a list<str>");
    assert!(error.message.contains("list<str>"), "{}", error.message);
}

#[test]
fn only_std_filter_narrows_by_its_predicate() {
    // A function of `filter`'s type may give what its predicate fails, as
    // this one does, so a local `filter` narrows nothing.
    let error = compile_with_builtins(
        "val filter = fn<T>(xs:list<T>, keep:fn(T):bool):list<T> { xs }\n\
         val events:list<{kind: \"war\"}|{kind: \"rose\"}> = [{kind: \"rose\"}]\n\
         val wars:list<{kind: \"war\"}> = filter(events, fn(a) { a.kind == \"war\" })\n",
    )
    .expect_err("a local filter does not narrow");
    assert!(
        error.message.contains("expected list<{kind: \"war\"}>"),
        "{}",
        error.message
    );
}

#[test]
fn a_typed_binding_inside_a_pattern_binds_its_type() {
    let compiles = |body: &str| compile_with_builtins(body);
    compiles(
        "val f = fn(r:[bool, str|nil]):str { match r {\n [true, c: str] => c\n _ => \"\"\n} }\n\
         val g = fn(m:map<str, any|nil>):num { match m {\n {n: n: num} => n + 1\n _ => 0\n} }\n\
         val [first: num, second] = [5, \"x\"]\n\
         val n:num = first\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
    let error = compiles(
        "val f = fn(r:[bool, str|nil]):num { match r {\n [true, c: str] => c\n _ => 0\n} }\n",
    )
    .expect_err("c is a str");
    assert!(error.message.contains("got num|str"), "{}", error.message);
}

#[test]
fn a_whole_number_is_a_literal_type_that_tags_a_union() {
    const REPLY: &str = "type Reply = [0, str]|[1]|[2, num, str]\n";
    let compiles = |body: &str| compile_with_builtins(body);
    compiles(&format!(
        "{REPLY}val read = fn(r:Reply):str {{ match r {{\n [0, line] => line\n [1] => \"end\"\n [2, errno, msg] => msg + errno\n}} }}\n\
         val tag = fn(r:Reply):str {{ match r[0] {{\n 0 => \"a\"\n 1 => \"b\"\n 2 => \"c\"\n}} }}\n\
         val code:0|1 = 1\n"
    ))
    .unwrap_or_else(|error| panic!("{}", error.message));
    for (body, message) in [
        (
            "val read = fn(r:Reply):str { match r {\n [0, line] => line\n} }\n",
            "missing",
        ),
        ("val c:0 = 1\n", "expected 0, got num"),
    ] {
        let error = compiles(&format!("{REPLY}{body}")).expect_err(body);
        assert!(error.message.contains(message), "{body}: {}", error.message);
    }
}

#[test]
fn a_matchs_last_tag_case_narrows_to_the_one_member_left() {
    // The earlier cases leave one member, which is not a union.
    let source = "type D = {kind: \"deed\", deed: \"slew\", what: str}|{kind: \"deed\", deed: \"weakened\", against: num}\n\
         val f = fn(e:D):str {\n\
           match e.deed {\n\
             \"slew\" => e.what\n\
             \"weakened\" => { val x:bool = e.against\n \"\" }\n\
           }\n\
         }\n";
    let error = compile_with_builtins(source).expect_err("against is a num");
    assert!(
        error.message.contains("expected bool, got num"),
        "{}",
        error.message
    );
}

#[test]
fn a_match_on_a_recursive_union_whose_members_share_fields_ends() {
    // Two members with the same recursive fields, as a syntax tree's nodes
    // have, met each other's fields over and over while a case's pattern was
    // matched to them: the intersection of the recursive type with itself
    // was unfolded for ever, and the checker overflowed its stack.
    for kinds in [
        "{kind: \"num\", value: num}|{kind: \"x\", a: Node, b: Node}|{kind: \"y\", a: Node, b: Node}",
        "{| kind: \"num\", value: num |}|{| kind: \"x\", a: Node, b: Node |}|{| kind: \"y\", a: Node, b: Node |}",
    ] {
        let source = format!(
            "type Node = {kinds}\n\
             val size = fn(node:Node):num {{\n\
               match node {{\n\
                 {{kind: \"num\"}} => 1\n\
                 {{kind: \"x\", a, b}} => size(a) + size(b)\n\
                 {{kind: \"y\", a, b}} => size(a) + size(b) + 1\n\
               }}\n\
             }}\n"
        );
        compiles(&source);
    }
}

#[test]
fn a_value_that_can_only_be_nil_stays_nil_where_it_is_tested_to_be_something() {
    // The branch a test rules out is still checked, with the value as `nil`.
    for body in [
        "val x = nil\nval y = if (x == nil) { \"s\" } else { x }\nval out:num = y\n",
        "val x = nil\nval y = if (x != nil) { x } else { \"s\" }\nval out:num = y\n",
        "val f = fn(x:nil):num { if (x != nil) { x - 1 } else { 0 } }\n",
        "val f = fn(r:{a: nil}):num { if (r.a != nil) { r.a } else { 0 } }\n",
    ] {
        compile_with_builtins(body).expect_err(body);
    }
}

#[test]
fn a_name_bound_against_a_union_is_of_what_any_member_it_matches_gives() {
    const TYPES: &str = "type Act = [\"n\", num]|[\"s\", str]\n";
    let compiles = |body: &str| compile_with_builtins(&format!("{TYPES}{body}"));
    // Each binds what may be a `str`, where a `num` is needed.
    for body in [
        "val f = fn(a:Act):num { val [_, v] = a\n v - 1 }\n",
        "val f = fn(a:Act):num { match a { [_, v] => v - 1 } }\n",
        "val f = fn(a:[num, num]|[str, str]):num { val [_, ...r] = a\n r[0] - 1 }\n",
        "val f = fn(a:[num]|[str, str]):num { match a { [v, ..._] => v - 1 } }\n",
        "val f = fn(a:list<num>|list<str>):num { match a { [v, ..._] => v - 1\n _ => 0 } }\n",
        "val f = fn(r:{v: num}|{v: str}):num { val {v} = r\n v - 1 }\n",
        "val f = fn(m:map<str, num>|map<str, str>):num { match m { {k} => k - 1\n _ => 0 } }\n",
        "val f = fn(m:map<str, str>):num { val {k} = m\n k - 1 }\n",
        // A field a record does not list may hold any value.
        "val f = fn(r:{a: num}):num { match r { {b} => b - 1\n _ => 0 } }\n",
        "val f = fn(r:{a: num}):num { val {b} = r\n b - 1 }\n",
        // As may an item of a value of a type parameter.
        "val f = fn<T>(x:T):num { match x { [v, ..._] => v - 1\n _ => 0 } }\n",
        "val f = fn<T:{a: str}>(x:T):num { val {a} = x\n a - 1 }\n",
        "val f = fn(m:map<str, str>):map<str, num> { val {k, ...r} = m\n r }\n",
        "val f = fn(m:map<str, str>, key:str):num { val {[key]: v} = m\n v - 1 }\n",
        // A recursive member of a union gives its values too.
        "type Node = {v: num, next: Node|nil}\n\
         val f = fn(x:Node|map<str, num>):map<str, num>|nil { match x { {v, ...r} => r\n _ => nil } }\n",
    ] {
        compiles(body).expect_err(body);
    }
    // A tag narrows the union, and members that agree give their type.
    for body in [
        "val f = fn(a:Act):num { match a { [\"n\", v] => v - 1\n [\"s\", _] => 0 } }\n",
        "val f = fn(a:[num, num]|[num, num, num]):num { match a { [x, y, ..._] => x - y } }\n",
        "val f = fn(a:list<num>|nil):num { match a { [v, ..._] => v - 1\n _ => 0 } }\n",
        "val f = fn(r:{a: num, b: str}|{a: num}):num { val {a} = r\n a - 1 }\n",
        "val f = fn(r:{a: num}|nil):num { match r { {a} => a - 1\n _ => 0 } }\n",
        "val f = fn<T:{a: num}>(x:T):num { val {a} = x\n a - 1 }\n",
        "type Node = {v: num, next: Node|nil}\n\
         val f = fn(x:Node|{v: num}):num { match x { {v} => v + 1 } }\n",
        "val g = fn(m:map<str|num, num>):num { 1 }\n\
         val f = fn(m:map<str|num, num>):num { match m { {k, ...r} => g(r)\n _ => 0 } }\n",
    ] {
        compiles(body).unwrap_or_else(|error| panic!("{body}: {}", error.message));
    }
}

#[test]
fn a_bytes_template_field_of_any_type_is_narrowed_first() {
    let error = compile_with_builtins("val f = fn(v:any|nil):bytes { 0x\"${v:u8}\" }\n")
        .expect_err("an `any` field");
    assert!(
        error.message.contains("must be narrowed first"),
        "{}",
        error.message
    );
    compile_with_builtins(
        "val f = fn(v:any|nil):bytes|nil { match v { n: num => 0x\"${n:u8}\"\n _ => nil } }\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
}
