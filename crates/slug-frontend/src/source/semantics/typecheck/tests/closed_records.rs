//! Closed record types, `{| ... |}`: a map of exactly its listed keys.

use super::*;

fn refuses(source: &str, message: &str) {
    let error = compile_with_builtins(source).expect_err(source);
    assert!(
        error.message.contains(message),
        "{source}: {}",
        error.message
    );
}

#[test]
fn a_map_literal_is_met_by_a_closed_type_of_its_keys() {
    compiles(concat!(
        "type Dep = {| name: str, version: str |}\n",
        "val dep:Dep = {name: \"slug\", version: \"1\"}\n",
        // An omitted key reads `nil`, so a field that takes `nil` may be left out.
        "type Row = {| id: num, note: str|nil |}\n",
        "val row:Row = {id: 1}\n",
    ));
    refuses(
        "type Dep = {| name: str |}\nval dep:Dep = {name: \"a\", extra: 1}\n",
        "expected {| name: str |}, got {| extra: num, name: str |}",
    );
    refuses(
        "type Dep = {| name: str, version: str |}\nval dep:Dep = {name: \"a\"}\n",
        "expected {| name: str, version: str |}",
    );
}

#[test]
fn an_open_record_is_not_a_closed_one() {
    // An open value may hold other keys.
    refuses(
        concat!(
            "type Dep = {| name: str |}\n",
            "val open:{name: str} = {name: \"a\"}\n",
            "val dep:Dep = open\n",
        ),
        "expected {| name: str |}, got {name: str}",
    );
}

#[test]
fn a_closed_type_is_an_open_one_of_its_fields() {
    compiles(concat!(
        "type Dep = {| name: str, version: str |}\n",
        "val dep:Dep = {name: \"a\", version: \"1\"}\n",
        "val named:{name: str} = dep\n",
        "val greet = fn(who:{name: str}):str { who.name }\n",
        "val text:str = greet(dep)\n",
    ));
}

#[test]
fn a_closed_type_is_met_by_a_closed_type_that_lists_no_other_key() {
    compiles(concat!(
        "type Narrow = {| name: str |}\n",
        "type Wide = {| name: str, note: str|nil |}\n",
        "val narrow:Narrow = {name: \"a\"}\n",
        "val wide:Wide = narrow\n",
    ));
    // The other lists a key this one does not, and cannot read `nil` there.
    refuses(
        concat!(
            "type Narrow = {| name: str |}\n",
            "type Wide = {| name: str, version: str |}\n",
            "val narrow:Narrow = {name: \"a\"}\n",
            "val wide:Wide = narrow\n",
        ),
        "expected {| name: str, version: str |}, got {| name: str |}",
    );
    // It lists a key the other does not.
    refuses(
        concat!(
            "type Narrow = {| name: str |}\n",
            "type Wide = {| name: str, version: str |}\n",
            "val wide:Wide = {name: \"a\", version: \"1\"}\n",
            "val narrow:Narrow = wide\n",
        ),
        "expected {| name: str |}, got {| name: str, version: str |}",
    );
}

#[test]
fn a_closed_type_of_one_value_type_is_a_map_of_it() {
    // The keys are known, so nothing in it can be other than that type; this
    // is what makes a closed record of `Json` fields `Json`.
    compiles(concat!(
        "type Dep = {| name: str, version: str |}\n",
        "val dep:Dep = {name: \"a\", version: \"1\"}\n",
        "val keyed:map<str, str> = dep\n",
        "type Mixed = {| name: str, count: num |}\n",
        "val mixed:Mixed = {name: \"a\", count: 1}\n",
        "val either:map<str, str|num> = mixed\n",
    ));
    // An open record may hold a key of another type.
    refuses(
        concat!(
            "type Dep = {name: str}\n",
            "val dep:Dep = {name: \"a\"}\n",
            "val keyed:map<str, str> = dep\n",
        ),
        "expected map<str, str>, got {name: str}",
    );
}

#[test]
fn a_closed_type_keeps_its_declared_field_types() {
    // A literal's field types are widened where it is inferred; a declared
    // type's are not, so a tag stays a tag.
    compiles(concat!(
        "type Event = {| kind: \"ok\"|\"err\", code: num |}\n",
        "val event:Event = {kind: \"ok\", code: 1}\n",
        "var latest:Event = event\n",
        "latest = {kind: \"err\", code: 2}\n",
        "val kind:\"ok\"|\"err\" = latest.kind\n",
    ));
    refuses(
        concat!(
            "type Event = {| kind: \"ok\"|\"err\" |}\n",
            "var latest:Event = {kind: \"ok\"}\n",
            "latest = {kind: \"other\"}\n",
        ),
        "expected {| kind: \"err\"|\"ok\" |}",
    );
}
