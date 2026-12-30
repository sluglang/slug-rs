//! Generic calls, bounds, and the choice between overloads.

use super::*;

#[test]
fn a_value_of_any_type_is_not_given_back_as_a_type_parameter() {
    // Nothing at run time can check it is a `T`, which is erased.
    for body in [
        "val f = fn<T>(value:any|nil):T { value }\n",
        "val f = fn<T>(value:num):T { value }\n",
    ] {
        assert!(compile_with_builtins(body).is_err(), "{body}");
    }
}

#[test]
fn a_bounded_type_parameter_keeps_the_callers_record_type() {
    compiles(concat!(
        "val shift = fn<T:{x: num}>(p:T):T { p + {x: p.x + 1} }\n",
        "type Place = {name: str, x: num}\n",
        "val home:Place = {name: \"home\", x: 1}\n",
        "val name:str = shift(home).name\n",
        // A literal's field types are widened: `T` is `{x: num, y: num}`.
        "val moved = shift({x: 1, y: 2})\n",
        "val x:num = moved.x\n",
    ));
}

#[test]
fn a_type_argument_must_meet_its_bound_exactly() {
    let bound = "does not meet T's bound {x: num}";
    refuses(
        concat!(
            "val shift = fn<T:{x: num}>(p:T):T { p + {x: p.x + 1} }\n",
            "val r = shift({y: 1})\n"
        ),
        bound,
    );
    // A bound field is invariant: an `x` of `0` would not stay one.
    refuses(
        concat!(
            "val shift = fn<T:{x: num}>(p:T):T { p + {x: p.x + 1} }\n",
            "val z:{x: 0} = {x: 0}\nval r = shift(z)\n"
        ),
        bound,
    );
    refuses(
        concat!(
            "val shift = fn<T:{x: num}>(p:T):T { p + {x: p.x + 1} }\n",
            "val s:{x: str} = {x: \"a\"}\nval r = shift(s)\n"
        ),
        bound,
    );
}

#[test]
fn a_bounded_value_has_only_its_bounds_fields() {
    refuses(
        "val f = fn<T:{x: num}>(p:T):num { p.y }\n",
        "known only by its bound",
    );
    refuses(
        "val f = fn<T:{x: num}>(p:T):T { p + {y: 1} }\n",
        "whose bound {x: num} does not list it",
    );
    refuses(
        "val f = fn<T:{x: num}>(p:T):T { p + {x: \"s\"} }\n",
        "but its bound gives it num",
    );
    // A `T` serves where its bound does.
    compiles("val g = fn(q:{x: num}):num { q.x }\nval f = fn<T:{x: num}>(p:T):num { g(p) }\n");
}

#[test]
fn a_bound_is_a_record_type_of_no_type_parameter() {
    refuses("val f = fn<T:num>(p:T):T { p }\n", "must be a record type");
    refuses("val f = fn<T, U:{x: T}>(p:U):U { p }\n", "T");
}

#[test]
fn a_generic_mismatch_names_the_type_parameter_nothing_determined() {
    refuses(
        "val first = fn<T>(xs:list<T>):T|nil { xs[0] }\nval v:any|nil = [1]\nfirst(v)\n",
        "expected list<T>, got any|nil; a value of any type is narrowed first: match it by \
         its type, or convert it with `as`, as `value as list<num>`",
    );
}

#[test]
fn a_generic_call_that_leaves_its_result_open_is_where_the_type_is_lost() {
    let open = "nothing in this call of `chan` determines its type parameter `T`";
    refuses("val c = chan(1)\n", open);
    // Not the binding the result reaches, nor a callee given it.
    refuses(
        "val first = fn<T>(c:[sink<T>, source<T>]):T|nil { nil }\nval v = first(chan(1))\nval n:num|nil = v\n",
        open,
    );
    compiles("val c = chan<num>(1)\nval d:[sink<str>, source<str>] = chan(1)\n");
}

#[test]
fn as_refuses_a_promise_about_later_and_keeps_its_bare_kind() {
    let refused = [
        (
            "val v:any|nil = 1\nval f = v as fn(num):num\n",
            "a function type",
        ),
        ("val v:any|nil = 1\nval t = v as task<num>\n", "a task type"),
        ("val v:any|nil = 1\nval s = v as sink<num>\n", "a sink type"),
        (
            "val v:any|nil = 1\nval s = v as source<num>\n",
            "a source type",
        ),
        // Inside another type too.
        (
            "val v:any|nil = 1\nval r = v as {run: fn():num, name: str}\n",
            "a function type",
        ),
        (
            "val v:any|nil = 1\nval r = v as list<task<str>>\n",
            "a task type",
        ),
    ];
    for (body, kind) in refused {
        let error = compile_with_builtins(body).expect_err(body);
        assert_eq!(error.code, SourceErrorCode::UncheckableConversion, "{body}");
        assert!(error.message.contains(kind), "{body}: {}", error.message);
    }
    // A check sees the bare kind, and every task and source is one of
    // `any|nil`; a call through a bare `fn` gives `any|nil`.
    compile_with_builtins(
        "val v:any|nil = fn(x:num) { x }\n\
         val f = v as fn\n\
         val r:any|nil = f(1)\n\
         val g:any|nil = (v as fn)(2)\n\
         val t = v as task\n\
         val s = v as source<any|nil>\n\
         val k = v as sink\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn a_bare_kind_does_not_serve_where_its_promise_is_expected() {
    for (body, expected, why) in [
        (
            "val v:any|nil = 1\nval f = v as fn\nval g:fn(num):num = f\n",
            "expected fn(num):num, got fn",
            "no check at run time can find out",
        ),
        (
            "val v:any|nil = 1\nval f = v as fn\nval r:{run: fn():num} = {run: f}\n",
            "field `run` is fn, but must be fn():num",
            "no check at run time can find out",
        ),
        // A bare `task` is one of `any|nil`.
        (
            "val v:any|nil = 1\nval t = v as task\nval u:task<num> = t\n",
            "expected task<num>, got task<any|nil>",
            "to this type it cannot be",
        ),
    ] {
        let error = compile_with_builtins(body).expect_err(body);
        assert_eq!(error.code, SourceErrorCode::TypeMismatch, "{body}");
        assert!(
            error.message.contains(expected),
            "{body}: {}",
            error.message
        );
        assert!(error.message.contains(why), "{body}: {}", error.message);
    }
    // A bare `task` serves where a task of any value is expected.
    compile_with_builtins("val v:any|nil = 1\nval t = v as task\nval u:task<any|nil> = t\n")
        .unwrap_or_else(|error| panic!("{}", error.message));
}

#[test]
fn a_foreign_result_is_a_type_its_check_can_establish() {
    for (body, kind) in [
        ("foreign f = fn():fn():num\n", "a function type"),
        ("foreign f = fn():source<str>\n", "a source type"),
        ("foreign f = fn():[sink<str>, source<str>]\n", "a sink type"),
        ("foreign f = fn<T>(x:T):T\n", "a type parameter"),
    ] {
        let error = compile_with_builtins(body).expect_err(body);
        assert_eq!(error.code, SourceErrorCode::UncheckableConversion, "{body}");
        assert!(
            error.message.contains("the result of `foreign f`") && error.message.contains(kind),
            "{body}: {}",
            error.message
        );
    }
    // Bare kinds are checked; generic parameters pass proven values out,
    // and a sink of a concrete type has what host code sends checked.
    compile_with_builtins(
        "foreign f = fn():[sink, source]\nforeign g = fn<T>(x:T, c:sink<str>):fn\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
    // A sink of a type parameter fixes no type to check those sends against.
    let error = compile_with_builtins("foreign g = fn<T>(c:sink<T>, x:T):nil\n")
        .expect_err("a generic sink");
    assert_eq!(error.code, SourceErrorCode::UncheckableConversion);
    assert!(
        error
            .message
            .contains("what host code sends into `c` of `foreign g`"),
        "{}",
        error.message
    );
}

#[test]
fn as_refuses_a_type_that_holds_a_type_parameter() {
    for (body, target) in [
        ("val one = fn<T>(data:any|nil):T { data as T }\n", "`T`"),
        (
            "val rowsOf = fn<T>(data:any|nil):list<T> { data as list<T> }\n",
            "`list<T>`",
        ),
        (
            "val keyed = fn<K, V>(data:any|nil):map<K, V> { data as map<K, V> }\n",
            "`map<K, V>`",
        ),
    ] {
        let error = compile_with_builtins(body).expect_err(body);
        assert_eq!(error.code, SourceErrorCode::UncheckableConversion, "{body}");
        assert!(
            error
                .message
                .contains(&format!("`as` cannot convert to {target}")),
            "{body}: {}",
            error.message
        );
    }
}

#[test]
fn an_inner_function_names_its_enclosing_functions_type_parameters() {
    let compiles = |body: &str| compile_with_builtins(body);
    compiles(
        "val first = fn<T>(xs:list<T>):T|nil {\n\
           val go = fn(i:num, ys:list<T>):T|nil { if (i < len(ys)) { ys[i] } else { nil } }\n\
           go(0, xs)\n\
         }\n\
         val n:num|nil = first([1, 2])\n",
    )
    .unwrap_or_else(|error| panic!("{}", error.message));
    // There `T` is the enclosing function's, fixed: not one to infer.
    let error = compiles("val f = fn<T>(x:T):T {\n val g = fn(y:T):T { y }\n g(1)\n}\n")
        .expect_err("1 is not a T");
    assert!(
        error.message.contains("expected T, got num"),
        "{}",
        error.message
    );
}

#[test]
fn a_generic_call_takes_a_recursive_type() {
    // Solving `V` to a recursive type once looked for functions in it by
    // unfolding it without end.
    recorded_checks(
        "type T = num|map<str, T>\n\
         val g = fn<V>(m:V):V { m }\n\
         val f = fn(m:T) { g(m) }\n",
    );
}

#[test]
fn a_generic_result_is_proven_where_the_function_gives_it() {
    // No check at run time can see a type parameter, so a function giving a
    // value the checker cannot prove at one is refused, not checked by
    // its callers.
    let error = compile_with_builtins(
        "val dynamic = fn(x) { x }\nval launder = fn<T>(x:T):T { dynamic(x) }\n",
    )
    .expect_err("an unproven generic result");
    assert_eq!(error.code, SourceErrorCode::TypeMismatch);
    assert!(
        error
            .message
            .contains("cannot prove is of the type parameter"),
        "{}",
        error.message
    );
    // A generic call checks no result: a function value it is given is
    // proven of its type, so whatever it gives back at a type parameter is.
    let checks = recorded_checks(
        "val apply = fn<T, U>(x:T, f:fn(T):U):U { f(x) }\n\
         val viaValue = fn(g:fn(num):str):str { apply(1, g) }\n\
         val identity = fn<T>(x:T):T { x }\n\
         val m:num = identity(1)\n",
    );
    let parameter = |name: &str, index| CheckPlace::Parameter {
        name: name.into(),
        index,
        inferred: false,
    };
    assert_eq!(
        checks,
        vec![
            (1, parameter("f", 1), "fn(T0):T1".into()),
            (2, parameter("g", 0), "fn(num):str".into()),
        ]
    );
}

#[test]
fn narrower_parameter_types_are_more_specific() {
    let narrow = candidate(vec![Type::Str]);
    let broad = candidate(vec![Type::universal()]);
    assert!(more_specific(&narrow, &broad));
    assert!(!more_specific(&broad, &narrow));
}

#[test]
fn incomparable_parameter_types_do_not_break_ties_by_order() {
    let string = candidate(vec![Type::Str]);
    let number = candidate(vec![Type::Num]);
    assert!(!more_specific(&string, &number));
    assert!(!more_specific(&number, &string));
}

#[test]
fn lower_generic_arity_breaks_equivalent_instantiation_ties() {
    let concrete = candidate(vec![Type::Str]);
    let mut generic = candidate(vec![Type::Str]);
    generic.generic_arity = 1;
    assert!(more_specific(&concrete, &generic));
    assert!(!more_specific(&generic, &concrete));
}

#[test]
fn generic_list_element_inference_preserves_known_result_types() {
    let signature = CallableSignature {
        generic_arity: 1,
        generic_base: 0,
        type_parameter_names: Vec::new(),
        parameters: vec![CallableParameter {
            label: Some("values".into()),
            value_type: Type::List(Some(Box::new(Type::Generic(0)))),
            has_default: false,
            variadic: false,
            inferred: false,
        }],
        result: Type::union([Type::Generic(0), Type::Nil]),
        result_unproven: false,
        bounds: Vec::new(),
    };
    let database = Type::Resource(ResourceIdentity::declared("db.slug", "Database"));
    let status = Type::Enum(
        crate::source::semantic::EnumIdentity::declared("status.slug", "Status"),
        Vec::new(),
    );
    let user = Type::Struct(
        Some(crate::source::semantic::SchemaIdentity::declared(
            "user.slug",
            "User",
        )),
        Vec::new(),
    );

    for element in [Type::Str, database, status, user] {
        let actual = Type::List(Some(Box::new(element.clone())));
        let mut substitutions = HashMap::new();
        infer(
            &signature.parameters[0].value_type,
            &actual,
            &mut substitutions,
            &SourceSpan::new("test", 1, 1),
        )
        .expect("infer list element type");
        assert_eq!(
            substitute(&signature.result, &substitutions),
            Type::union([element, Type::Nil])
        );
    }
}

#[test]
fn generic_inference_descends_through_structured_container_positions() {
    let span = SourceSpan::new("test", 1, 1);
    let cases = [
        (
            Type::List(Some(Box::new(Type::Generic(0)))),
            Type::List(Some(Box::new(Type::Str))),
        ),
        (
            Type::Map(Some((
                Box::new(Type::Generic(0)),
                Box::new(Type::Generic(1)),
            ))),
            Type::Map(Some((Box::new(Type::Str), Box::new(Type::Num)))),
        ),
        (
            Type::Sink(Some(Box::new(Type::Generic(0)))),
            Type::Sink(Some(Box::new(Type::Str))),
        ),
        (
            Type::Source(Some(Box::new(Type::Generic(0)))),
            Type::Source(Some(Box::new(Type::Str))),
        ),
        (
            Type::Task(Some(Box::new(Type::Generic(0)))),
            Type::Task(Some(Box::new(Type::Num))),
        ),
        (
            Type::Function(Some(vec![Type::Generic(0), Type::Generic(1)])),
            Type::Function(Some(vec![Type::Str, Type::Num])),
        ),
        (
            Type::Tuple(vec![Type::Generic(0), Type::Generic(1)]),
            Type::Tuple(vec![Type::Str, Type::Num]),
        ),
        (
            Type::union([Type::Generic(0), Type::Bool]),
            Type::union([Type::Str, Type::Bool]),
        ),
    ];

    for (expected, actual) in cases {
        let mut substitutions = HashMap::new();
        infer(&expected, &actual, &mut substitutions, &span)
            .expect("infer through structured generic position");
        assert_ne!(substitute(&expected, &substitutions), expected);
    }
}

#[test]
fn repeated_generic_parameters_require_one_exact_non_nil_type() {
    let span = SourceSpan::new("test", 1, 1);
    for (expected, actuals) in [
        (
            vec![Type::Generic(0), Type::Generic(0)],
            vec![Type::Str, Type::Str],
        ),
        (
            vec![
                Type::List(Some(Box::new(Type::Generic(0)))),
                Type::Generic(0),
            ],
            vec![Type::List(Some(Box::new(Type::Str))), Type::Str],
        ),
    ] {
        let mut substitutions = HashMap::new();
        for (expected, actual) in expected.iter().zip(&actuals) {
            infer(expected, actual, &mut substitutions, &span)
                .expect("matching occurrences infer the same type");
        }
        assert_eq!(substitutions.get(&0), Some(&Type::Str));
    }

    let mut substitutions = HashMap::new();
    infer(&Type::Generic(0), &Type::Str, &mut substitutions, &span)
        .expect("first occurrence infers string");
    let error = infer(&Type::Generic(0), &Type::Num, &mut substitutions, &span)
        .expect_err("incompatible occurrence is rejected instead of widened");
    assert!(error.to_string().starts_with("expected str, got num"));
}

#[test]
fn nullable_generic_positions_extract_the_non_nil_type() {
    let span = SourceSpan::new("test", 1, 1);
    for (expected, actual) in [
        (
            Type::union([Type::Generic(0), Type::Nil]),
            Type::union([Type::Str, Type::Nil]),
        ),
        (
            Type::List(Some(Box::new(Type::union([Type::Generic(0), Type::Nil])))),
            Type::List(Some(Box::new(Type::union([Type::Str, Type::Nil])))),
        ),
    ] {
        let mut substitutions = HashMap::new();
        infer(&expected, &actual, &mut substitutions, &span)
            .expect("nullable position infers its non-nil component");
        assert_eq!(substitutions.get(&0), Some(&Type::Str));
    }

    // A bare parameter takes the whole type, `nil` included.
    let mut substitutions = HashMap::new();
    infer(
        &Type::Generic(0),
        &Type::union([Type::Str, Type::Nil]),
        &mut substitutions,
        &span,
    )
    .expect("a bare parameter may be nilable");
    assert_eq!(
        substitutions.get(&0),
        Some(&Type::union([Type::Str, Type::Nil]))
    );
}

#[test]
fn independent_generic_parameters_do_not_contaminate_each_other() {
    let span = SourceSpan::new("test", 1, 1);
    let expected = Type::Map(Some((
        Box::new(Type::Generic(0)),
        Box::new(Type::Generic(1)),
    )));
    let actual = Type::Map(Some((Box::new(Type::Str), Box::new(Type::Num))));
    let mut substitutions = HashMap::new();
    infer(&expected, &actual, &mut substitutions, &span)
        .expect("independent map key and value generics infer");
    assert_eq!(substitutions.get(&0), Some(&Type::Str));
    assert_eq!(substitutions.get(&1), Some(&Type::Num));
}

#[test]
fn explicit_generic_arguments_match_inferred_substitutions() {
    let signature = CallableSignature {
        generic_arity: 1,
        generic_base: 0,
        type_parameter_names: Vec::new(),
        parameters: vec![CallableParameter {
            label: Some("values".into()),
            value_type: Type::List(Some(Box::new(Type::Generic(0)))),
            has_default: false,
            variadic: false,
            inferred: false,
        }],
        result: Type::union([Type::Generic(0), Type::Nil]),
        result_unproven: false,
        bounds: Vec::new(),
    };
    let actual = Type::List(Some(Box::new(Type::Str)));
    let mut inferred = HashMap::new();
    infer(
        &signature.parameters[0].value_type,
        &actual,
        &mut inferred,
        &SourceSpan::new("test", 1, 1),
    )
    .expect("infer explicit-equivalent substitution");
    let explicit = HashMap::from([(0, Type::Str)]);
    assert_eq!(
        substitute(&signature.result, &inferred),
        substitute(&signature.result, &explicit)
    );
}

#[test]
fn known_list_spreads_infer_a_sole_variadic_generic_parameter() {
    let parameter = CallableParameter {
        label: Some("values".into()),
        value_type: Type::Generic(0),
        has_default: false,
        variadic: true,
        inferred: false,
    };
    let actual = Type::List(Some(Box::new(Type::Str)));
    let parameters = [parameter];
    let actuals = [actual];
    let bound = bind_arguments(&parameters, &[ArgumentShape::Spread], &actuals)
        .expect("known spread binds");
    let mut substitutions = HashMap::new();
    infer(
        &bound.values[0].1.value_type,
        bound.values[0].2,
        &mut substitutions,
        &SourceSpan::new("test", 1, 1),
    )
    .expect("spread element infers generic");
    assert_eq!(substitutions.get(&0), Some(&Type::Str));
}

#[test]
fn nullable_generic_lists_preserve_invariant_nominal_elements() {
    let file = Type::Resource(ResourceIdentity::declared("files.slug", "File"));
    let socket = Type::Resource(ResourceIdentity::declared("sockets.slug", "Socket"));
    let expected = Type::List(Some(Box::new(Type::union([Type::Generic(0), Type::Nil]))));
    let file_list = Type::List(Some(Box::new(Type::union([file.clone(), Type::Nil]))));
    let socket_list = Type::List(Some(Box::new(Type::union([socket, Type::Nil]))));
    let span = SourceSpan::new("test", 1, 1);
    let mut substitutions = HashMap::new();
    infer(&expected, &file_list, &mut substitutions, &span)
        .expect("nullable file list infers File");
    assert_eq!(substitutions.get(&0), Some(&file));
    assert!(infer(&expected, &socket_list, &mut substitutions, &span).is_err());
}

#[test]
fn named_generic_arguments_contribute_without_defaulted_parameters() {
    let parameters = [
        CallableParameter {
            label: Some("value".into()),
            value_type: Type::Generic(0),
            has_default: false,
            variadic: false,
            inferred: false,
        },
        CallableParameter {
            label: Some("fallback".into()),
            value_type: Type::Generic(0),
            has_default: true,
            variadic: false,
            inferred: false,
        },
    ];
    let actuals = [Type::Str];
    let bound = bind_arguments(&parameters, &[ArgumentShape::Named("value")], &actuals)
        .expect("named required argument binds with omitted default");
    let mut substitutions = HashMap::new();
    infer(
        &bound.values[0].1.value_type,
        bound.values[0].2,
        &mut substitutions,
        &SourceSpan::new("test", 1, 1),
    )
    .expect("named argument infers generic");
    assert_eq!(substitutions.get(&0), Some(&Type::Str));
}

#[test]
fn unresolved_generic_substitutions_remain_unknown_not_any() {
    let mut substitutions = HashMap::new();
    infer(
        &Type::Generic(0),
        &Type::Unknown,
        &mut substitutions,
        &SourceSpan::new("test", 1, 1),
    )
    .expect("dynamic evidence does not resolve a generic");
    assert!(substitutions.is_empty());
    assert_eq!(substitute(&Type::Generic(0), &substitutions), Type::Unknown);
}

#[test]
fn generic_mismatch_diagnostics_include_the_inferred_type() {
    let signature = CallableSignature {
        generic_arity: 1,
        generic_base: 0,
        type_parameter_names: Vec::new(),
        parameters: vec![
            CallableParameter {
                label: None,
                value_type: Type::Generic(0),
                has_default: false,
                variadic: false,
                inferred: false,
            },
            CallableParameter {
                label: None,
                value_type: Type::Generic(0),
                has_default: false,
                variadic: false,
                inferred: false,
            },
        ],
        result: Type::Generic(0),
        result_unproven: false,
        bounds: Vec::new(),
    };
    let result = instantiate_candidate(
        &signature,
        &[ArgumentShape::Positional, ArgumentShape::Positional],
        &[Type::Str, Type::Num],
        None,
        &[],
        &SourceSpan::new("test", 1, 1),
        &Environment::new(),
        true,
        None,
    );
    let Err(error) = result else {
        panic!("incompatible generic arguments must fail");
    };
    assert!(error.message.contains("generic T0 was inferred as str"));
}

#[test]
fn a_record_literal_and_an_open_record_type_print_apart() {
    // The starting value is a record written as a value; the callback's
    // annotated result is an open record type the value does not meet. The
    // first prints as `{| |}`.
    let source = concat!(
        "val fold = fn<A, T>(xs:list<T>, init:A, step:fn(A, T):A):A { init }\n",
        "type Chain = {ok: bool, last: num}\n",
        "val r = fold([1, 2], {ok: true}, fn(acc:Chain, o:num):Chain { acc })\n",
    );
    let error = compile_with_builtins(source).expect_err("the kinds differ");
    assert!(
        error
            .message
            .contains("expected {| ok: bool |}, got {last: num, ok: bool}"),
        "{}",
        error.message
    );
}

#[test]
fn a_declared_function_fits_a_function_type_through_its_signature() {
    compiles(concat!(
        "val ident = fn<T>(x:T):T { x }\n",
        "val inc = fn(x:num, step:num = 1):num { x + step }\n",
        "val sum = fn(...xs:num):num { len(xs) }\n",
        "val make = fn<T>():list<T> { [] }\n",
        // An annotated declaration: instantiated, a default left out, a
        // rest parameter binding what is left, a type parameter only the
        // result determines.
        "val h:fn(num):num = ident\n",
        "val k:fn(num):num = inc\n",
        "val s:fn(num, num):num = sum\n",
        "val m:fn():list<num> = make\n",
        "val n:list<num> = m()\n",
        // An argument, a record field, a list element, a union member, and
        // a result.
        "val apply = fn(f:fn(num):num):num { f(1) }\n",
        "val a:num = apply(ident)\n",
        "val r:{f: fn(num):num} = {f: inc}\n",
        "val fs:list<fn(num):num> = [ident, inc]\n",
        "val maybe:(fn(num):num)|nil = ident\n",
        "val get = fn():fn(num):num { ident }\n",
        // A module member through a record.
        "val lib = {ident: ident}\n",
        "val b:num = apply(lib.ident)\n",
    ));
}

#[test]
fn a_declared_function_fits_only_types_its_calls_would_be_well_typed_at() {
    // A parameter conforms to its own, so parameters stay contravariant.
    refuses(
        "val f = fn<T>(x:T, y:num):T { x }\nval g:fn(str, num|str):str = f\n",
        "expected fn(str, num|str):str",
    );
    // The result conforms to the one wanted.
    refuses(
        "val ident = fn<T>(x:T):T { x }\nval h:fn(num):str = ident\n",
        "expected fn(num):str",
    );
    // A parameter without a default cannot be left out.
    refuses(
        "val add = fn(x:num, y:num):num { x + y }\nval k:fn(num):num = add\n",
        "expected fn(num):num",
    );
    // Too many parameters for the function.
    refuses(
        "val one = fn(x:num):num { x }\nval k:fn(num, num):num = one\n",
        "expected fn(num, num):num",
    );
}

#[test]
fn a_fitted_declaration_is_called_as_its_annotation_says() {
    refuses(
        concat!(
            "val inc = fn(x:num, step:num = 1):num { x + step }\n",
            "val k:fn(num):num = inc\n",
            "val n = k(3, 4)\n",
        ),
        "`k` is a fn(num):num, which takes 1 argument, but this call gives 2",
    );
}

#[test]
fn a_function_value_held_in_a_parameter_is_not_generic() {
    refuses(
        "val use = fn<T>(f:fn(T):T, x:T):T {\n  val g:fn(num):num = f\n  x\n}\n",
        "expected fn(num):num",
    );
}

#[test]
fn a_call_through_a_function_value_gives_exactly_its_types_parameters() {
    // Even where the result is discarded, which needs no type.
    refuses(
        "val t = fn(f:fn(num):nil) {\n  f(1, 2)\n  nil\n}\n",
        "`f` is a fn(num):nil, which takes 1 argument, but this call gives 2",
    );
    refuses(
        "val t = fn(f:fn(num):num):num { f() }\n",
        "which takes 1 argument, but this call gives 0",
    );
    refuses(
        "val t = fn(f:fn(num):num):num { f(x = 3) }\n",
        "`f` is a fn(num):num, whose parameters have no names: give its arguments positionally",
    );
    refuses(
        "val make = fn():fn(num):num { fn(x:num):num { x } }\nval n = make()(1, 2)\n",
        "this function value is a fn(num):num, which takes 1 argument, but this call gives 2",
    );
}

#[test]
fn a_generic_literal_names_the_type_parameters_of_the_function_around_it() {
    compiles(concat!(
        "val outer = fn<A>(a:A):A {\n",
        "    val inner = fn<B>(b:B):A { a }\n",
        "    val x:A = inner(1)\n",
        "    inner(\"s\")\n",
        "}\n",
        "val pair = fn<A>(a:A):[A, str] {\n",
        "    val tag = fn<B>(b:B, x:A):[A, B] { [x, b] }\n",
        "    val t = tag(\"k\", a)\n",
        "    [t[0], t[1]]\n",
        "}\n",
    ));
    // Three deep: each keeps its own index.
    compiles(concat!(
        "val f = fn<A>(a:A):A {\n",
        "    val g = fn<B>(b:B):A {\n",
        "        val h = fn<C>(c:C):[A, B, C] { [a, b, c] }\n",
        "        val r = h(true)\n",
        "        a\n",
        "    }\n",
        "    g(1)\n",
        "}\n",
    ));
}

#[test]
fn an_enclosing_type_parameter_is_not_the_inner_one() {
    // The inner `B` is not the outer `A`, whichever way it is used.
    refuses(
        "val f = fn<A>(a:A):A {\n    val g = fn<B>(b:B):A { b }\n    a\n}\n",
        "expected A, got B",
    );
    refuses(
        "val f = fn<A>(a:A):A {\n    val g = fn<B>(b:B, x:A):B { b }\n    g(1, 2)\n    a\n}\n",
        "expected A, got num",
    );
    // An inner parameter of the same name shadows the outer one.
    compiles(concat!(
        "val f = fn<T>(t:T):T {\n",
        "    val id = fn<T>(u:T):T { u }\n",
        "    val s:str = id(\"a\")\n",
        "    t\n",
        "}\n",
    ));
    refuses(
        "val f = fn<T>(t:T):T {\n    val id = fn<T>(u:T):T { u }\n    val n:num = id(\"a\")\n    t\n}\n",
        "expected num, got str",
    );
}

#[test]
fn an_enclosing_bound_holds_in_a_generic_literal_inside() {
    compiles(concat!(
        "val f = fn<A:{x: num}>(a:A):num {\n",
        "    val g = fn<B>(b:B):num { a.x }\n",
        "    g(true)\n",
        "}\n",
    ));
}

#[test]
fn a_call_takes_a_function_only_if_its_parameters_take_what_it_is_given() {
    let show = "val show = fn(n:num):nil { println(n) }\n";
    let g = "val g = fn(use:fn(num|nil):nil):nil { use(nil) }\n";
    for call in [
        "g(show)\n",
        "g(use = show)\n",
        "val lib = {g: g}\nlib.g(show)\n",
        "show /> g\n",
    ] {
        refuses(&format!("{show}{g}{call}"), "expected num, got num|nil");
    }
    // A function that takes more than it is given serves.
    compiles(concat!(
        "val g = fn(use:fn(num):nil):nil { use(1) }\n",
        "val wide = fn(n:num|str):nil { println(n) }\n",
        "g(wide)\n",
    ));
}

#[test]
fn an_argument_conforms_to_its_parameter_after_a_later_one_widens_it() {
    refuses(
        concat!(
            "val f = fn<T>(use:fn(T):nil, x:T):nil { use(x) }\n",
            "val show = fn(n:num):nil { println(n) }\n",
            "f(show, nil)\n",
        ),
        "expected fn(num|nil):nil, got fn(num):nil",
    );
    refuses(
        concat!(
            "val f = fn<T>(s:sink<T>, x:T):nil { println(x) }\n",
            "val h = fn(s:sink<num>):nil { f(s, nil) }\n",
        ),
        "expected sink<num|nil>, got sink<num>",
    );
    // A value may still be widened by a later `nil`.
    compiles(concat!(
        "val or = fn<T>(a:T, b:T):T { a }\n",
        "val x:num|nil = or(1, nil)\n",
    ));
}

#[test]
fn a_map_literals_type_argument_gives_way_to_a_declared_record_type() {
    let run =
        "val run = fn<S>(load:fn():S, update:fn(S):S|nil, draw:fn(S):nil):nil { draw(load()) }\n";
    let state = concat!(
        "type State = {n:num}\n",
        "val load = fn() { {n: 0} }\n",
        "val update = fn(s:State):State|nil { s + {n: s.n + 1} }\n",
    );
    compiles(&format!(
        "{run}{state}run(load, update, fn(s) {{ println(s.n) }})\n"
    ));
    // A closed record type is not met by the wider one, wherever it is.
    let closed = "val draw = fn(s:{| n:num |}):nil { println(s.n) }\n";
    refuses(
        &format!("{run}{state}{closed}run(load, update, draw)\n"),
        "expected {| n: num |}, got {n: num}",
    );
    refuses(
        &format!(
            "val run = fn<S>(load:fn():S, draw:fn(S):nil, update:fn(S):S|nil):nil {{ draw(load()) }}\n{state}{closed}run(load, draw, update)\n"
        ),
        "expected fn({n: num}):nil",
    );
    // Two literals are not joined, and a literal must meet the type.
    refuses(
        "val f = fn<T>(a:T, b:T):T { a }\nf({n: 0}, {n: \"x\"})\n",
        "generic T was inferred as",
    );
    refuses(
        &format!(
            "{run}type State = {{n:num, m:num}}\nval load = fn() {{ {{n: 0}} }}\nval update = fn(s:State):State|nil {{ s }}\nrun(load, update, fn(s) {{ println(s.n) }})\n"
        ),
        "generic S was inferred as",
    );
}

#[test]
fn a_parameter_of_any_value_is_not_met_by_a_narrower_function() {
    for wanted in ["any", "any|nil"] {
        refuses(
            &format!(
                "val g = fn(use:fn({wanted}):nil):nil {{ use(\"a\") }}\nval show = fn(n:num):nil {{ println(n) }}\ng(show)\n"
            ),
            "expected num",
        );
    }
}

#[test]
fn a_function_taking_more_serves_where_its_parameter_is_built_from_a_known_type_argument() {
    for (parameter, built, value) in [
        ("list<num|nil>", "list<T>", "[x]"),
        ("map<str, num|nil>", "map<str, T>", "{a: x}"),
        ("{v: num|nil}", "{v: T}", "{v: x}"),
    ] {
        compiles(&format!(
            "val call = fn<T>(x:T, use:fn({built}):nil):nil {{ use({value}) }}\nval show = fn(v:{parameter}):nil {{ println(v) }}\ncall(1, show)\n"
        ));
    }
    // One that takes less is still refused.
    refuses(
        concat!(
            "val call = fn<T>(x:T, use:fn(list<T>):nil):nil { use([x]) }\n",
            "val show = fn(xs:list<num>):nil { println(xs) }\n",
            "val y:num|nil = 1\n",
            "val f = fn(y:num|nil):nil { call(y, show) }\n",
        ),
        "expected list<num>, got list<num|nil>",
    );
}

#[test]
fn a_record_written_out_gives_way_to_a_callbacks_declared_result() {
    let pick = "val pick = fn<A>(start:A, f:fn(A):A):A { f(start) }\ntype Target = {d:num}\n";
    // The parameters have no annotation, so they take the declared result.
    compiles(&format!(
        "{pick}val t = pick({{d: 1}}, fn(best):Target {{ best }})\nprintln(t.d)\n"
    ));
    compiles(concat!(
        "val fold = fn<T, A>(xs:list<T>, start:A, f:fn(A, T):A):A { f(start, xs[0]) }\n",
        "type Target = {d:num, line:num}\n",
        "val find = fn(limit:num):Target {\n",
        "    fold([1], {d: limit, line: -1}, fn(best, i):Target { {d: i, line: best.line} })\n",
        "}\n",
        "println(find(3))\n",
    ));
    // A literal that does not meet the declared type is still refused.
    refuses(
        &format!("{pick}pick({{d: \"one\"}}, fn(best):Target {{ best }})\n"),
        "field `d` is str, but must be num",
    );
}
