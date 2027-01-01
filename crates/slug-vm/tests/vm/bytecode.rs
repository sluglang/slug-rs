use super::*;

#[test]
fn retains_top_level_export_names_as_module_metadata() {
    let program = compile(
        "exports.slug",
        "export val answer = 42\nexport var {left, right} = {left: 1, right: 2}\nval hidden = 0\n",
    )
    .expect("compile exported module");
    assert_eq!(program.exports(), ["answer", "left", "right"]);
}

#[test]
fn retains_resource_and_enum_declaration_metadata_through_compilation() {
    let program = compile(
        "nominal-metadata.slug",
        "/**\n * An exported resource.\n */\n@native(\"sqlite3\")\nexport resource Database\n\n/**\n * A local resource.\n */\n@private\nresource Cache\n\n/**\n * An exported enum.\n */\n@stable\nexport enum OpenMode { Read, Write }\n\n/**\n * A local enum.\n */\n@internal(2)\nenum State { Idle, Busy }\n",
    )
    .expect("compile nominal declaration metadata");

    let declarations = program.declarations();
    assert_eq!(declarations.len(), 4);
    for (declaration, binding, exported, resource_type, documentation, tag) in [
        (
            &declarations[0],
            "Database",
            true,
            Some("Database"),
            "\n * An exported resource.\n ",
            "native",
        ),
        (
            &declarations[1],
            "Cache",
            false,
            Some("Cache"),
            "\n * A local resource.\n ",
            "private",
        ),
        (
            &declarations[2],
            "OpenMode",
            true,
            None,
            "\n * An exported enum.\n ",
            "stable",
        ),
        (
            &declarations[3],
            "State",
            false,
            None,
            "\n * A local enum.\n ",
            "internal",
        ),
    ] {
        assert_eq!(declaration.bindings, [binding]);
        assert_eq!(declaration.exported, exported);
        assert_eq!(declaration.resource_type.as_deref(), resource_type);
        assert_eq!(declaration.documentation.as_deref(), Some(documentation));
        assert_eq!(declaration.tags.len(), 1);
        assert_eq!(declaration.tags[0].name, tag);
        assert!(declaration.tags[0].arguments.is_empty());
    }
}

#[test]
fn executes_integer_arithmetic() {
    let mut main = Chunk::new("main", 0);
    let seven = main.constant(Value::Int(7));
    let six = main.constant(Value::Int(6));
    main.emit(Op::Constant(seven))
        .emit(Op::Constant(six))
        .emit(Op::Multiply)
        .emit(Op::Return);

    assert_eq!(
        Vm::new().run(&program_with_main(main), 0).unwrap(),
        Value::Int(42)
    );
}

#[test]
fn executes_checked_numeric_addition_bytecode() {
    let mut main = Chunk::new("main", 0);
    let seven = main.constant(Value::Int(7));
    let half = main.constant(Value::Float(0.5));
    main.emit(Op::Constant(seven))
        .emit(Op::Constant(half))
        .emit(Op::AddNum)
        .emit(Op::Return);

    let mut vm = Vm::new();
    assert_eq!(
        vm.run(&program_with_main(main), 0).unwrap(),
        Value::Float(7.5)
    );
}

#[test]
fn rejects_non_numeric_numeric_addition_bytecode() {
    let mut main = Chunk::new("main", 0);
    let text = main.constant(Value::string("Slug"));
    let number = main.constant(Value::Int(1));
    main.emit(Op::Constant(text))
        .emit(Op::Constant(number))
        .emit(Op::AddNum)
        .emit(Op::Return);

    let error = Vm::new().run(&program_with_main(main), 0).unwrap_err();
    assert_eq!(error.kind, RuntimeErrorKind::Type);
    assert_eq!(error.message, "expected numbers, got str and num");
}

#[test]
fn executes_checked_numeric_operator_bytecode() {
    for (operation, left, right, expected) in [
        (Op::SubtractNum, Value::Int(9), Value::Int(2), Value::Int(7)),
        (
            Op::MultiplyNum,
            Value::Int(7),
            Value::Int(6),
            Value::Int(42),
        ),
        (Op::DivideNum, Value::Int(8), Value::Int(2), Value::Int(4)),
        (Op::ModuloNum, Value::Int(8), Value::Int(3), Value::Int(2)),
        (
            Op::GreaterNum,
            Value::Float(3.0),
            Value::Int(2),
            Value::Bool(true),
        ),
        (
            Op::LessNum,
            Value::Int(2),
            Value::Float(3.0),
            Value::Bool(true),
        ),
    ] {
        let mut main = Chunk::new("main", 0);
        let left = main.constant(left);
        let right = main.constant(right);
        main.emit(Op::Constant(left))
            .emit(Op::Constant(right))
            .emit(operation)
            .emit(Op::Return);

        assert_eq!(
            Vm::new().run(&program_with_main(main), 0).unwrap(),
            expected
        );
    }
}

#[test]
fn numeric_operator_bytecode_preserves_checked_failures() {
    let mut main = Chunk::new("main", 0);
    let text = main.constant(Value::string("Slug"));
    let number = main.constant(Value::Int(1));
    main.emit(Op::Constant(text))
        .emit(Op::Constant(number))
        .emit(Op::MultiplyNum)
        .emit(Op::Return);

    let error = Vm::new().run(&program_with_main(main), 0).unwrap_err();
    assert_eq!(error.kind, RuntimeErrorKind::Type);
    assert_eq!(error.message, "expected numbers, got str and num");

    let mut main = Chunk::new("main", 0);
    let one = main.constant(Value::Int(1));
    let zero = main.constant(Value::Int(0));
    main.emit(Op::Constant(one))
        .emit(Op::Constant(zero))
        .emit(Op::DivideNum)
        .emit(Op::Return);

    let error = Vm::new().run(&program_with_main(main), 0).unwrap_err();
    assert_eq!(error.kind, RuntimeErrorKind::DivideByZero);
    assert_eq!(error.message, "division by zero");
}

#[test]
fn concatenates_strings_with_values_through_private_add_bytecode() {
    let mut main = Chunk::new("main", 0);
    let prefix = main.constant(Value::string("list of two + "));
    let data = main.constant(Value::map(vec![(
        Value::string("k"),
        Value::list(vec![Value::Int(1)]),
    )]));
    main.emit(Op::Constant(prefix))
        .emit(Op::Constant(data))
        .emit(Op::Add)
        .emit(Op::Return);

    assert_eq!(
        Vm::new().run(&program_with_main(main), 0).unwrap(),
        Value::string("list of two + {\"k\": [1]}")
    );
}

#[test]
fn persistently_merges_and_removes_maps_through_private_bytecode() {
    let mut main = Chunk::new("main", 0);
    let left = main.constant(Value::map(vec![
        (Value::string("first"), Value::Int(1)),
        (Value::string("second"), Value::Int(2)),
    ]));
    let right = main.constant(Value::map(vec![
        (Value::string("second"), Value::Int(20)),
        (Value::string("third"), Value::Int(3)),
    ]));
    let removed = main.constant(Value::string("second"));
    main.emit(Op::Constant(left))
        .emit(Op::Constant(right))
        .emit(Op::Add)
        .emit(Op::Constant(removed))
        .emit(Op::Subtract)
        .emit(Op::Return);

    assert_eq!(
        Vm::new().run(&program_with_main(main), 0).unwrap(),
        Value::map(vec![
            (Value::string("first"), Value::Int(1)),
            (Value::string("third"), Value::Int(3)),
        ])
    );
}

#[test]
fn persistently_copies_maps_through_private_bytecode() {
    let mut main = Chunk::new("main", 0);
    let original = main.constant(Value::map(vec![
        (Value::string("timeout"), Value::Int(1_000)),
        (Value::string("retries"), Value::Int(2)),
    ]));
    let timeout = main.constant(Value::Int(5_000));
    let mode = main.constant(Value::string("fast"));
    let mut program = Program::new();
    main.emit(Op::Constant(original))
        .emit(Op::Constant(timeout))
        .emit(Op::Constant(mode))
        .emit(Op::StructCopy(
            program.push_struct_fields(vec!["timeout".into(), "mode".into()]),
        ))
        .emit(Op::Return);

    assert_eq!(
        Vm::new().run(&program_with(program, main), 0).unwrap(),
        Value::map(vec![
            (Value::string("timeout"), Value::Int(5_000)),
            (Value::string("retries"), Value::Int(2)),
            (Value::string("mode"), Value::string("fast")),
        ])
    );
}

#[test]
fn repeats_strings_through_private_multiply_bytecode() {
    let mut main = Chunk::new("main", 0);
    let dash = main.constant(Value::string("-"));
    let two = main.constant(Value::Int(2));
    main.emit(Op::Constant(dash))
        .emit(Op::Constant(two))
        .emit(Op::Multiply)
        .emit(Op::Return);

    assert_eq!(
        Vm::new().run(&program_with_main(main), 0).unwrap(),
        Value::string("--")
    );
}

#[test]
fn overloaded_operator_bytecode_retains_checked_mixed_failures() {
    for (operation, left, right) in [
        (
            Op::Add,
            Value::Int(1),
            Value::Bytes(slug_vm::Shared::new(vec![1])),
        ),
        (Op::Subtract, Value::Int(1), Value::string("one")),
        (Op::Multiply, Value::string("one"), Value::string("two")),
    ] {
        let mut main = Chunk::new("main", 0);
        let left = main.constant(left);
        let right = main.constant(right);
        main.emit(Op::Constant(left))
            .emit(Op::Constant(right))
            .emit(operation)
            .emit(Op::Return);

        let error = Vm::new()
            .run(&program_with_main(main), 0)
            .expect_err("mixed overloaded operands fail through checked runtime errors");
        assert_eq!(error.kind, RuntimeErrorKind::Type);
    }
}

#[test]
fn pipes_values_through_private_call_bytecode() {
    fn add(call: &mut NativeCall<'_>) -> NativeStatus {
        let left = match call.argument(0).and_then(slug_vm::NativeValueRef::as_i64) {
            Ok(value) => value,
            Err(error) => return call.raise(error),
        };
        let right = match call.argument(1).and_then(slug_vm::NativeValueRef::as_i64) {
            Ok(value) => value,
            Err(error) => return call.raise(error),
        };
        call.return_value(NativeOwnedValue::integer(left + right))
    }

    let mut main = Chunk::new("main", 0);
    let two = main.constant(Value::Int(2));
    let three = main.constant(Value::Int(3));
    let mut program = Program::new();
    main.emit(Op::Constant(two))
        .emit(Op::GetGlobal(program.intern_global_name("add".into())))
        .emit(Op::Constant(three))
        .emit(Op::PipelineCall(
            program.push_call_arguments(vec![CallArgumentKind::Positional]),
        ))
        .emit(Op::Return);
    let mut vm = Vm::new();
    let module = NativeModule::new("test.math", ()).unwrap();
    vm.define_native(module.function("add", NativeArity::Exact(2), add).unwrap())
        .unwrap();

    assert_eq!(
        vm.run(&program_with(program, main), 0).unwrap(),
        Value::Int(5)
    );
}

#[test]
fn matches_structs_through_private_pattern_bytecode() {
    let mut main = Chunk::new("main", 0);
    let name = main.constant(Value::string("Slug"));
    let mut program = Program::new();
    main.emit(Op::StructSchema(program.push_schema_fields(SchemaFields {
        case: None,
        fields: vec![SchemaField {
            name: "name".into(),
            has_default: false,
            check: None,
        }],
    })))
    .emit(Op::DefineGlobal(program.intern_global_name("User".into())))
    .emit(Op::GetGlobal(program.intern_global_name("User".into())))
    .emit(Op::Constant(name))
    .emit(Op::Struct(program.push_struct_fields(vec!["name".into()])))
    .emit(Op::GetGlobal(program.intern_global_name("User".into())))
    .emit(Op::TryMatch {
        pattern: program.push_match_pattern(slug_vm::MatchPattern::Constrained {
            pattern: Box::new(slug_vm::MatchPattern::Map {
                entries: vec![(
                    (slug_vm::MatchMapKey::String("name".into())),
                    slug_vm::MatchPattern::Binding,
                )],
                rest: slug_vm::MatchRest::None,
                exact: false,
            }),
            constraint: slug_vm::MatchType::Struct(Some(0)),
        }),
        bindings: 1,
        operands: 1,
    })
    .emit(Op::Return);

    assert_eq!(
        Vm::new().run(&program_with(program, main), 0).unwrap(),
        Value::Bool(true)
    );
}

#[test]
fn matches_schema_values_through_private_pattern_bytecode() {
    let mut main = Chunk::new("main", 0);
    let mut program = Program::new();
    main.emit(Op::StructSchema(program.push_schema_fields(SchemaFields {
        case: None,
        fields: vec![],
    })))
    .emit(Op::TryMatch {
        pattern: program.push_match_pattern(slug_vm::MatchPattern::Constrained {
            pattern: Box::new(slug_vm::MatchPattern::Wildcard),
            constraint: slug_vm::MatchType::Schema,
        }),
        bindings: 0,
        operands: 0,
    })
    .emit(Op::Return);

    assert_eq!(
        Vm::new().run(&program_with(program, main), 0).unwrap(),
        Value::Bool(true)
    );
}

#[test]
fn executes_checked_bitwise_and_shift_bytecode() {
    let mut main = Chunk::new("main", 0);
    let left = main.constant(Value::Int(6));
    let right = main.constant(Value::Int(3));
    main.emit(Op::Constant(left))
        .emit(Op::Constant(right))
        .emit(Op::BitAnd)
        .emit(Op::Return);
    assert_eq!(
        Vm::new().run(&program_with_main(main), 0).unwrap(),
        Value::Int(2)
    );

    let mut invalid = Chunk::new("invalid", 0);
    let one = invalid.constant(Value::Int(1));
    let count = invalid.constant(Value::Int(64));
    invalid
        .emit(Op::Constant(one))
        .emit(Op::Constant(count))
        .emit(Op::ShiftLeft)
        .emit(Op::Return);
    let error = Vm::new()
        .run(&program_with_main(invalid), 0)
        .expect_err("out-of-range shifts must remain checked");
    assert_eq!(error.kind, RuntimeErrorKind::Type);
    assert_eq!(error.message, "shift count is out of range");
}

/// Runs `left operator right` as a standalone instruction, fused with a
/// constant right operand, and fused with a local left operand.
fn binary_forms(
    left: &Value,
    right: &Value,
    operator: slug_vm::BinaryOperator,
    op: &Op,
) -> [Result<Value, slug_vm::RuntimeError>; 3] {
    let run = |emit: &dyn Fn(&mut Chunk, usize, usize)| {
        let mut main = Chunk::new("main", 0);
        main.locals = 1;
        let left = main.constant(left.clone());
        let right = main.constant(right.clone());
        emit(&mut main, left, right);
        main.emit(Op::Return);
        Vm::new().run(&program_with_main(main), 0)
    };
    [
        run(&|main, left, right| {
            main.emit(Op::Constant(left))
                .emit(Op::Constant(right))
                .emit(op.clone());
        }),
        run(&|main, left, right| {
            main.emit(Op::Constant(left)).emit(Op::ConstantBinary {
                constant: right,
                operator,
            });
        }),
        run(&|main, left, right| {
            main.emit(Op::Constant(left))
                .emit(Op::SetLocal(0))
                .emit(Op::LocalConstantBinary {
                    slot: 0,
                    constant: right,
                    operator,
                });
        }),
    ]
}

#[test]
fn reports_checked_integer_overflow() {
    use slug_vm::BinaryOperator as B;
    for (left, right, operator, op) in [
        (i64::MAX, 1, B::Add, Op::Add),
        (i64::MAX, 1, B::AddNum, Op::AddNum),
        (i64::MIN, 1, B::Subtract, Op::Subtract),
        (i64::MIN, 1, B::SubtractNum, Op::SubtractNum),
        (i64::MAX, 2, B::Multiply, Op::Multiply),
        (i64::MIN, -1, B::MultiplyNum, Op::MultiplyNum),
    ] {
        for result in binary_forms(&Value::Int(left), &Value::Int(right), operator, &op) {
            let error = result.expect_err("integer overflow must remain checked");
            assert_eq!(error.kind, RuntimeErrorKind::Type);
            assert_eq!(error.message, "integer overflow");
        }
    }
}

#[test]
fn numeric_operators_keep_their_semantics_in_every_form() {
    use slug_vm::BinaryOperator as B;
    for (operator, op) in [(B::Multiply, Op::Multiply), (B::AddNum, Op::AddNum)] {
        for result in binary_forms(&Value::Float(1e308), &Value::Float(1e308), operator, &op) {
            let error = result.expect_err("non-finite results must remain checked");
            assert_eq!(
                error.message,
                "numeric operation produced a non-finite number"
            );
        }
    }
    for (left, right, operator, op, expected) in [
        (
            Value::Int(2),
            Value::Float(2.0),
            B::Equal,
            Op::Equal,
            Value::Bool(true),
        ),
        (
            Value::Float(2.5),
            Value::Int(2),
            B::Greater,
            Op::Greater,
            Value::Bool(true),
        ),
        (
            Value::Int(3),
            Value::Float(0.5),
            B::Add,
            Op::Add,
            Value::Float(3.5),
        ),
        (
            Value::Int(7),
            Value::Int(-3),
            B::Less,
            Op::Less,
            Value::Bool(false),
        ),
        (
            Value::Float(1.5),
            Value::Float(1.5),
            B::Equal,
            Op::Equal,
            Value::Bool(true),
        ),
        (
            Value::Int(6),
            Value::Int(3),
            B::BitXor,
            Op::BitXor,
            Value::Int(5),
        ),
    ] {
        for result in binary_forms(&left, &right, operator, &op) {
            assert_eq!(result.expect("numeric operation succeeds"), expected);
        }
    }
}

#[test]
fn takes_the_remainder_of_the_most_negative_integer() {
    // `i64::MIN / -1` overflows, but its remainder is 0.
    for op in [Op::Modulo, Op::ModuloNum] {
        let mut main = Chunk::new("main", 0);
        let left = main.constant(Value::Int(i64::MIN));
        let right = main.constant(Value::Int(-1));
        main.emit(Op::Constant(left))
            .emit(Op::Constant(right))
            .emit(op)
            .emit(Op::Return);
        assert_eq!(
            Vm::new().run(&program_with_main(main), 0).unwrap(),
            Value::Int(0)
        );
    }
}

#[test]
fn appends_values_through_private_list_bytecode() {
    let mut main = Chunk::new("main", 0);
    let one = main.constant(Value::Int(1));
    let two = main.constant(Value::Int(2));
    main.emit(Op::Constant(one))
        .emit(Op::List(1))
        .emit(Op::Constant(two))
        .emit(Op::ListAppend)
        .emit(Op::Return);
    assert_eq!(
        Vm::new().run(&program_with_main(main), 0).unwrap(),
        Value::list(vec![Value::Int(1), Value::Int(2)])
    );

    let mut main = Chunk::new("main", 0);
    let one = main.constant(Value::Int(1));
    let two = main.constant(Value::Int(2));
    main.emit(Op::Constant(one))
        .emit(Op::Constant(two))
        .emit(Op::List(1))
        .emit(Op::ListPrepend)
        .emit(Op::Return);
    assert_eq!(
        Vm::new().run(&program_with_main(main), 0).unwrap(),
        Value::list(vec![Value::Int(1), Value::Int(2)])
    );
}

#[test]
fn concatenates_lists_through_private_add_bytecode() {
    let mut main = Chunk::new("main", 0);
    let one = main.constant(Value::Int(1));
    let two = main.constant(Value::Int(2));
    main.emit(Op::Constant(one))
        .emit(Op::List(1))
        .emit(Op::Constant(two))
        .emit(Op::List(1))
        .emit(Op::Add)
        .emit(Op::Return);

    assert_eq!(
        Vm::new().run(&program_with_main(main), 0).unwrap(),
        Value::list(vec![Value::Int(1), Value::Int(2)])
    );
}

#[test]
fn turns_destructuring_match_failure_into_a_source_located_runtime_error() {
    let mut main = Chunk::new("main", 0);
    main.emit_at(
        Op::MatchFailure { unmatched: false },
        SourceSpan::new("destructure.slug", 4, 7),
    );
    let error = Vm::new()
        .run(&program_with_main(main), 0)
        .expect_err("match failure must be checked");

    assert_eq!(error.kind, RuntimeErrorKind::Match);
    assert_eq!(error.message, "destructuring pattern did not match");
    assert_eq!(error.span, Some(SourceSpan::new("destructure.slug", 4, 7)));
}

#[test]
fn preserves_the_value_and_location_of_a_thrown_error() {
    let mut main = Chunk::new("main", 0);
    let value = main.constant(Value::list(vec![Value::Int(42)]));
    main.emit_at(Op::Constant(value), SourceSpan::new("throw.slug", 3, 7))
        .emit_at(Op::Throw, SourceSpan::new("throw.slug", 3, 1));

    let error = Vm::new()
        .run(&program_with_main(main), 0)
        .expect_err("throw must be a checked runtime error");

    assert_eq!(error.kind, RuntimeErrorKind::Thrown);
    assert_eq!(
        error.thrown.as_deref(),
        Some(&Value::list(vec![Value::Int(42)]))
    );
    assert_eq!(error.span, Some(SourceSpan::new("throw.slug", 3, 1)));
    assert_eq!(error.message, "uncaught throw: [42]");
}

#[test]
fn deferred_handler_rethrows_replace_the_error_and_preserve_its_cause() {
    let program = compile(
        "defer-rethrow.slug",
        "val fail = fn() {\n\
           defer onerror(err) { throw \"replacement\" }\n\
           throw \"original\"\n\
         }\n\
         fail()\n",
    )
    .expect("compile deferred rethrow source");

    let error = Vm::new()
        .run_named(&program, "main")
        .expect_err("replacement error must remain checked");

    assert_eq!(error.thrown.as_deref(), Some(&Value::string("replacement")));
    let cause = error
        .cause
        .expect("replacement error retains the active error");
    assert_eq!(cause.thrown.as_deref(), Some(&Value::string("original")));
    assert!(error.frames.iter().all(|frame| frame.function != "<fn>"));
}

#[test]
fn reuses_a_frame_for_tail_recursion() {
    let mut countdown = Chunk::new("countdown", 1);
    let zero = countdown.constant(Value::Int(0));
    let one = countdown.constant(Value::Int(1));
    let mut program = Program::new();
    countdown
        .emit(Op::GetLocal(0))
        .emit(Op::Constant(zero))
        .emit(Op::Equal)
        .emit(Op::JumpIfFalse(7))
        .emit(Op::Pop)
        .emit(Op::GetLocal(0))
        .emit(Op::Return)
        .emit(Op::Pop)
        .emit(Op::GetLocal(0))
        .emit(Op::Constant(one))
        .emit(Op::Subtract)
        .emit(Op::Recur(
            program.push_call_arguments(vec![CallArgumentKind::Positional]),
        ));

    let mut main = Chunk::new("main", 0);
    let iterations = main.constant(Value::Int(100_000));
    main.emit(Op::MakeClosure {
        chunk: 0,
        captures: program.push_capture_list(vec![]),
    })
    .emit(Op::Constant(iterations))
    .emit(Op::Call(1))
    .emit(Op::Return);

    program.add_chunk(countdown);
    program.add_chunk(main);
    assert_eq!(
        Vm::new().run_named(&program, "main").unwrap(),
        Value::Int(0)
    );
}

#[test]
fn recur_preserves_cells_captured_by_an_earlier_iteration() {
    let program = compile(
        "recur-capture.slug",
        "val retain = fn(n:num, saved:fn():any|nil):any|nil {\n\
           val current = n\n\
           if (n == 0) { saved() } else { recur(n - 1, fn() { current }) }\n\
         }\n\
         retain(1, fn() { nil })\n",
    )
    .expect("compile recur capture source");

    assert_eq!(
        Vm::new().run_named(&program, "main").unwrap(),
        Value::Int(1)
    );
}

#[test]
fn matches_list_patterns_and_exposes_bindings() {
    let mut main = Chunk::new("main", 0);
    let values = main.constant(Value::list(vec![
        Value::Int(1),
        Value::Int(2),
        Value::Int(3),
    ]));
    let mut program = Program::new();
    main.emit(Op::Constant(values))
        .emit(Op::Duplicate)
        .emit(Op::TryMatch {
            pattern: program.push_match_pattern(slug_vm::MatchPattern::List {
                items: vec![slug_vm::MatchPattern::Binding],
                rest: MatchRest::Binding,
            }),
            bindings: 2,
            operands: 0,
        })
        .emit(Op::JumpIfFalse(12))
        .emit(Op::Pop)
        .emit(Op::DefineGlobal(program.intern_global_name("tail".into())))
        .emit(Op::DefineGlobal(program.intern_global_name("head".into())))
        .emit(Op::Pop)
        .emit(Op::GetGlobal(program.intern_global_name("head".into())))
        .emit(Op::GetGlobal(program.intern_global_name("tail".into())))
        .emit(Op::List(2))
        .emit(Op::Return)
        .emit(Op::Pop)
        .emit(Op::Pop)
        .emit(Op::Pop)
        .emit(Op::Pop)
        .emit(Op::Nil)
        .emit(Op::Return);

    let mut vm = Vm::new();
    assert_eq!(
        vm.run(&program_with(program, main), 0).unwrap(),
        Value::list(vec![
            Value::Int(1),
            Value::list(vec![Value::Int(2), Value::Int(3)]),
        ])
    );
    #[cfg(feature = "metrics")]
    assert_eq!(vm.metrics().list_views_created, 1);
}

#[test]
fn at_patterns_bind_whole_values_before_nested_bindings() {
    let whole = Value::list(vec![Value::Int(1), Value::Int(2), Value::Int(3)]);
    let mut main = Chunk::new("main", 0);
    let values = main.constant(whole.clone());
    let mut program = Program::new();
    main.emit(Op::Constant(values))
        .emit(Op::Duplicate)
        .emit(Op::TryMatch {
            pattern: program.push_match_pattern(slug_vm::MatchPattern::At(Box::new(
                slug_vm::MatchPattern::List {
                    items: vec![slug_vm::MatchPattern::Binding],
                    rest: MatchRest::Binding,
                },
            ))),
            bindings: 3,
            operands: 0,
        })
        .emit(Op::JumpIfFalse(14))
        .emit(Op::Pop)
        .emit(Op::DefineGlobal(program.intern_global_name("tail".into())))
        .emit(Op::DefineGlobal(program.intern_global_name("head".into())))
        .emit(Op::DefineGlobal(program.intern_global_name("whole".into())))
        .emit(Op::Pop)
        .emit(Op::GetGlobal(program.intern_global_name("whole".into())))
        .emit(Op::GetGlobal(program.intern_global_name("head".into())))
        .emit(Op::GetGlobal(program.intern_global_name("tail".into())))
        .emit(Op::List(3))
        .emit(Op::Return)
        .emit(Op::Pop)
        .emit(Op::Pop)
        .emit(Op::Pop)
        .emit(Op::Pop)
        .emit(Op::Pop)
        .emit(Op::Nil)
        .emit(Op::Return);

    assert_eq!(
        Vm::new().run(&program_with(program, main), 0).unwrap(),
        Value::list(vec![
            whole,
            Value::Int(1),
            Value::list(vec![Value::Int(2), Value::Int(3)]),
        ])
    );
}

#[test]
fn match_alternatives_rollback_before_retrying() {
    let mut main = Chunk::new("main", 0);
    let value = main.constant(Value::list(vec![Value::Int(1)]));
    let mut program = Program::new();
    main.emit(Op::Constant(value))
        .emit(Op::Duplicate)
        .emit(Op::TryMatch {
            pattern: program.push_match_pattern(slug_vm::MatchPattern::Alternatives(vec![
                slug_vm::MatchPattern::At(Box::new(slug_vm::MatchPattern::List {
                    items: vec![slug_vm::MatchPattern::Literal(Value::Int(2))],
                    rest: MatchRest::None,
                })),
                slug_vm::MatchPattern::List {
                    items: vec![slug_vm::MatchPattern::Binding],
                    rest: MatchRest::None,
                },
            ])),
            bindings: 1,
            operands: 0,
        })
        .emit(Op::JumpIfFalse(10))
        .emit(Op::Pop)
        .emit(Op::DefineGlobal(program.intern_global_name("value".into())))
        .emit(Op::Pop)
        .emit(Op::GetGlobal(program.intern_global_name("value".into())))
        .emit(Op::Return)
        .emit(Op::Pop)
        .emit(Op::Pop)
        .emit(Op::Pop)
        .emit(Op::Nil)
        .emit(Op::Return);

    assert_eq!(
        Vm::new().run(&program_with(program, main), 0).unwrap(),
        Value::Int(1)
    );
}

#[test]
fn pinned_patterns_compare_dynamic_operands() {
    let mut main = Chunk::new("main", 0);
    let subject = main.constant(Value::Int(3));
    let expected = main.constant(Value::Int(3));
    let mut program = Program::new();
    main.emit(Op::Constant(subject))
        .emit(Op::Duplicate)
        .emit(Op::Constant(expected))
        .emit(Op::TryMatch {
            pattern: program.push_match_pattern(slug_vm::MatchPattern::Pinned(0)),
            bindings: 0,
            operands: 1,
        })
        .emit(Op::Return);

    assert_eq!(
        Vm::new().run(&program_with(program, main), 0).unwrap(),
        Value::Bool(true)
    );
}

#[test]
fn computed_map_pattern_keys_use_dynamic_operands() {
    let mut main = Chunk::new("main", 0);
    let value = main.constant(Value::map(vec![
        (Value::Int(7), Value::string("seven")),
        (Value::string("extra"), Value::Bool(true)),
    ]));
    let key = main.constant(Value::Int(7));
    let mut program = Program::new();
    main.emit(Op::Constant(value))
        .emit(Op::Duplicate)
        .emit(Op::Constant(key))
        .emit(Op::TryMatch {
            pattern: program.push_match_pattern(slug_vm::MatchPattern::Map {
                entries: vec![(MatchMapKey::Operand(0), slug_vm::MatchPattern::Binding)],
                rest: MatchRest::None,
                exact: false,
            }),
            bindings: 1,
            operands: 1,
        })
        .emit(Op::Return);

    assert_eq!(
        Vm::new().run(&program_with(program, main), 0).unwrap(),
        Value::Bool(true)
    );
}

#[test]
fn rejects_unhashable_computed_map_pattern_keys() {
    let mut main = Chunk::new("main", 0);
    let value = main.constant(Value::map(Vec::new()));
    let key = main.constant(Value::map(Vec::new()));
    let mut program = Program::new();
    main.emit(Op::Constant(value))
        .emit(Op::Duplicate)
        .emit(Op::Constant(key))
        .emit(Op::TryMatch {
            pattern: program.push_match_pattern(slug_vm::MatchPattern::Map {
                entries: vec![(MatchMapKey::Operand(0), slug_vm::MatchPattern::Wildcard)],
                rest: MatchRest::None,
                exact: false,
            }),
            bindings: 0,
            operands: 1,
        })
        .emit(Op::Return);

    let error = Vm::new().run(&program_with(program, main), 0).unwrap_err();
    assert_eq!(error.kind, RuntimeErrorKind::Type);
    assert_eq!(error.message, "map cannot be used as a map key");
}

#[test]
fn rejects_missing_dynamic_pattern_operands() {
    let mut main = Chunk::new("main", 0);
    let subject = main.constant(Value::Int(3));
    let mut program = Program::new();
    main.emit(Op::Constant(subject))
        .emit(Op::Duplicate)
        .emit(Op::TryMatch {
            pattern: program.push_match_pattern(slug_vm::MatchPattern::Pinned(0)),
            bindings: 0,
            operands: 0,
        })
        .emit(Op::Return);

    let error = Vm::new().run(&program_with(program, main), 0).unwrap_err();
    assert_eq!(error.kind, RuntimeErrorKind::InvalidBytecode);
    assert_eq!(error.message, "match pattern operand 0 does not exist");
}

#[test]
fn matches_map_patterns_and_exposes_string_key_bindings() {
    let mut main = Chunk::new("main", 0);
    let value = main.constant(Value::map(vec![
        (Value::string("name"), Value::string("Slug")),
        (Value::string("extra"), Value::Bool(true)),
    ]));
    let mut program = Program::new();
    main.emit(Op::Constant(value))
        .emit(Op::Duplicate)
        .emit(Op::TryMatch {
            pattern: program.push_match_pattern(slug_vm::MatchPattern::Map {
                entries: vec![(
                    MatchMapKey::String("name".into()),
                    slug_vm::MatchPattern::Binding,
                )],
                rest: MatchRest::None,
                exact: false,
            }),
            bindings: 1,
            operands: 0,
        })
        .emit(Op::JumpIfFalse(9))
        .emit(Op::Pop)
        .emit(Op::DefineGlobal(program.intern_global_name("name".into())))
        .emit(Op::Pop)
        .emit(Op::GetGlobal(program.intern_global_name("name".into())))
        .emit(Op::Return)
        .emit(Op::Pop)
        .emit(Op::Pop)
        .emit(Op::Pop)
        .emit(Op::Nil)
        .emit(Op::Return);

    assert_eq!(
        Vm::new().run(&program_with(program, main), 0).unwrap(),
        Value::string("Slug")
    );
}

#[test]
fn captures_unmatched_map_entries_in_a_rest_binding() {
    let mut main = Chunk::new("main", 0);
    let value = main.constant(Value::map(vec![
        (Value::string("name"), Value::string("Slug")),
        (Value::string("active"), Value::Bool(true)),
    ]));
    let mut program = Program::new();
    main.emit(Op::Constant(value))
        .emit(Op::Duplicate)
        .emit(Op::TryMatch {
            pattern: program.push_match_pattern(slug_vm::MatchPattern::Map {
                entries: vec![(
                    MatchMapKey::String("name".into()),
                    slug_vm::MatchPattern::Binding,
                )],
                rest: MatchRest::Binding,
                exact: false,
            }),
            bindings: 2,
            operands: 0,
        })
        .emit(Op::JumpIfFalse(10))
        .emit(Op::Pop)
        .emit(Op::DefineGlobal(program.intern_global_name("rest".into())))
        .emit(Op::DefineGlobal(program.intern_global_name("name".into())))
        .emit(Op::Pop)
        .emit(Op::GetGlobal(program.intern_global_name("rest".into())))
        .emit(Op::Return)
        .emit(Op::Pop)
        .emit(Op::Pop)
        .emit(Op::Pop)
        .emit(Op::Pop)
        .emit(Op::Nil)
        .emit(Op::Return);

    assert_eq!(
        Vm::new().run(&program_with(program, main), 0).unwrap(),
        Value::map(vec![(Value::string("active"), Value::Bool(true),)])
    );
}

#[test]
fn exact_map_patterns_reject_extra_entries() {
    let mut main = Chunk::new("main", 0);
    let value = main.constant(Value::map(vec![
        (Value::string("name"), Value::string("Slug")),
        (Value::string("active"), Value::Bool(true)),
    ]));
    let mut program = Program::new();
    main.emit(Op::Constant(value))
        .emit(Op::TryMatch {
            pattern: program.push_match_pattern(slug_vm::MatchPattern::Map {
                entries: vec![(
                    MatchMapKey::String("name".into()),
                    slug_vm::MatchPattern::Binding,
                )],
                rest: MatchRest::None,
                exact: true,
            }),
            bindings: 1,
            operands: 0,
        })
        .emit(Op::Return);

    assert_eq!(
        Vm::new().run(&program_with(program, main), 0).unwrap(),
        Value::Bool(false)
    );
}

#[test]
fn preserves_integer_precision_and_rejects_oversized_calls() {
    let mut main = Chunk::new("main", 0);
    let lower = main.constant(Value::Int(9_007_199_254_740_992));
    let higher = main.constant(Value::Int(9_007_199_254_740_993));
    main.emit(Op::Constant(lower))
        .emit(Op::Constant(higher))
        .emit(Op::Less)
        .emit(Op::Constant(higher))
        .emit(Op::Constant(lower))
        .emit(Op::Subtract)
        .emit(Op::List(2))
        .emit(Op::Return);
    assert_eq!(
        Vm::new().run(&program_with_main(main), 0).unwrap(),
        Value::list(vec![Value::Bool(true), Value::Int(1)])
    );

    let mut invalid = Chunk::new("main", 0);
    invalid.emit(Op::Call(usize::MAX)).emit(Op::Return);
    let error = Vm::new()
        .run(&program_with_main(invalid), 0)
        .expect_err("oversized call must be rejected");
    assert_eq!(error.kind, RuntimeErrorKind::InvalidBytecode);
    assert_eq!(error.message, "call argument count is too large");
}

#[test]
fn rejects_non_list_spread_arguments_in_private_bytecode() {
    let mut main = Chunk::new("main", 0);
    let value = main.constant(Value::Int(1));
    let mut program = Program::new();
    main.emit(Op::Nil)
        .emit(Op::Constant(value))
        .emit(Op::CallSpread(
            program.push_call_arguments(vec![CallArgumentKind::Spread]),
        ))
        .emit(Op::Return);

    let error = Vm::new()
        .run(&program_with(program, main), 0)
        .expect_err("non-list call spread must be checked");
    assert_eq!(error.kind, RuntimeErrorKind::Type);
    assert_eq!(error.message, "call spread expects a list");
}

#[test]
fn rejects_missing_selected_callable_identity_in_private_bytecode() {
    let mut main = Chunk::new("main", 0);
    let mut program = Program::new();
    main.emit(Op::Nil)
        .emit(Op::CallSelected(program.push_selected_call(Vec::new(), 0)))
        .emit(Op::Return);

    let error = Vm::new()
        .run(&program_with(program, main), 0)
        .expect_err("missing selected identity must be rejected");
    assert_eq!(error.kind, RuntimeErrorKind::InvalidBytecode);
    assert_eq!(error.message, "selected callable identity does not exist");
}

fn selected_call_program(selected: usize) -> Program {
    let mut program = ProgramBuilder::new();
    let mut answer = Chunk::new("answer", 0);
    answer.callable_identity = Some(0);
    let value = answer.constant(Value::Int(42));
    answer.emit(Op::Constant(value)).emit(Op::Return);

    let mut main = Chunk::new("main", 0);
    main.emit(Op::MakeClosure {
        chunk: 0,
        captures: program.push_capture_list(Vec::new()),
    })
    .emit(Op::CallSelected(
        program.push_selected_call(Vec::new(), selected),
    ))
    .emit(Op::Return);

    program.add_chunk(answer);
    program.add_chunk(main);
    program.set_callable_identities(vec![
        CallableIdentity::new("answer()"),
        CallableIdentity::new("answer(x)"),
    ]);
    program.finish()
}

#[test]
fn calls_a_closure_whose_identity_matches_the_selected_one() {
    assert_eq!(
        Vm::new()
            .run_named(&selected_call_program(0), "main")
            .unwrap(),
        Value::Int(42)
    );
}

#[test]
fn rejects_a_selected_call_whose_live_callee_has_another_identity() {
    let error = Vm::new()
        .run_named(&selected_call_program(1), "main")
        .expect_err("a different live callable must be rejected");
    assert_eq!(error.kind, RuntimeErrorKind::InvalidCall);
    assert_eq!(
        error.message,
        "selected callable signature is no longer present in the live binding"
    );
}

#[test]
fn rejects_structurally_invalid_private_bytecode_before_execution() {
    let mut program = Program::new();
    let cases = [
        (Op::Constant(0), "references missing constant 0"),
        (Op::GetLocal(0), "references missing local 0"),
        (Op::Add, "requires 2 stack values, has 0"),
        (Op::Jump(2), "jumps to missing instruction 2"),
        (
            Op::MakeClosure {
                chunk: 1,
                captures: program.push_capture_list(Vec::new()),
            },
            "references missing function chunk 1",
        ),
        (
            Op::Select(program.push_select_cases(Vec::new())),
            "has no select cases",
        ),
        (
            Op::TryMatch {
                pattern: program.push_match_pattern(slug_vm::MatchPattern::Wildcard),
                bindings: 1,
                operands: 0,
            },
            "match pattern binding count is invalid",
        ),
        (
            Op::TryMatch {
                pattern: program.push_match_pattern(slug_vm::MatchPattern::Wildcard),
                bindings: 0,
                operands: usize::MAX,
            },
            "match stack count is too large",
        ),
        (
            Op::MatchCase {
                pattern: program.push_match_pattern(slug_vm::MatchPattern::Wildcard),
                operands: 0,
                target: 2,
            },
            "jumps to missing instruction 2",
        ),
        (
            Op::MatchCase {
                pattern: program.push_match_pattern(slug_vm::MatchPattern::Wildcard),
                operands: usize::MAX,
                target: 1,
            },
            "match stack count is too large",
        ),
        (
            Op::MatchLocals {
                pattern: program.push_match_pattern(slug_vm::MatchPattern::Wildcard),
                operands: 0,
                target: 1,
            },
            "local match pattern is not a list",
        ),
        (
            Op::MatchLocals {
                pattern: program.push_match_pattern(slug_vm::MatchPattern::List {
                    items: vec![slug_vm::MatchPattern::Wildcard],
                    rest: slug_vm::MatchRest::None,
                }),
                operands: 0,
                target: 1,
            },
            "local match pattern reads a missing local",
        ),
    ];
    for (op, expected) in cases {
        let mut main = Chunk::new("main", 0);
        main.emit(op).emit(Op::Return);
        let error = Vm::new()
            .run(&program_with(program.clone(), main), 0)
            .expect_err("structural defect must be rejected before execution");
        assert_eq!(error.kind, RuntimeErrorKind::InvalidBytecode);
        assert!(error.message.contains(expected), "{}", error.message);
    }
}

/// Matches `subject` against `[a, b]`: a match returns `b`, the top binding,
/// and a failure returns what the failure edge leaves, the subject alone.
fn match_case_program(subject: Value) -> Program {
    let mut main = Chunk::new("main", 0);
    let subject = main.constant(subject);
    let mut program = Program::new();
    main.emit(Op::Constant(subject))
        .emit(Op::MatchCase {
            pattern: program.push_match_pattern(slug_vm::MatchPattern::List {
                items: vec![
                    slug_vm::MatchPattern::Binding,
                    slug_vm::MatchPattern::Binding,
                ],
                rest: slug_vm::MatchRest::None,
            }),
            operands: 0,
            target: 3,
        })
        .emit(Op::Return)
        .emit(Op::Return);
    program_with(program, main)
}

/// Matches locals `[7, second]` against `[a, 8]`: a match returns `a`, and
/// a failure jumps past it with nothing pushed.
fn match_locals_program(second: i64) -> Program {
    let mut main = Chunk::new("main", 0);
    main.locals = 2;
    let first = main.constant(Value::Int(7));
    let second = main.constant(Value::Int(second));
    let missed = main.constant(Value::Str("missed".into()));
    let mut program = Program::new();
    main.emit(Op::Constant(first))
        .emit(Op::SetLocal(0))
        .emit(Op::Constant(second))
        .emit(Op::SetLocal(1))
        .emit(Op::MatchLocals {
            pattern: program.push_match_pattern(slug_vm::MatchPattern::List {
                items: vec![
                    slug_vm::MatchPattern::Binding,
                    slug_vm::MatchPattern::Literal(Value::Int(8)),
                ],
                rest: slug_vm::MatchRest::None,
            }),
            operands: 0,
            target: 6,
        })
        .emit(Op::Return)
        .emit(Op::Constant(missed))
        .emit(Op::Return);
    program_with(program, main)
}

#[test]
fn match_locals_tests_each_local_without_a_subject() {
    assert_eq!(
        Vm::new().run(&match_locals_program(8), 0).unwrap(),
        Value::Int(7)
    );
    assert_eq!(
        Vm::new().run(&match_locals_program(9), 0).unwrap(),
        Value::Str("missed".into())
    );
}

#[test]
fn match_case_pushes_bindings_on_success_and_nothing_on_failure() {
    let pair = Value::list(vec![Value::Int(7), Value::Int(8)]);
    assert_eq!(
        Vm::new().run(&match_case_program(pair), 0).unwrap(),
        Value::Int(8)
    );
    let single = Value::list(vec![Value::Int(1)]);
    assert_eq!(
        Vm::new()
            .run(&match_case_program(single.clone()), 0)
            .unwrap(),
        single
    );
}

#[test]
fn verifies_a_failed_match_case_jump_with_only_its_subject() {
    let mut main = Chunk::new("main", 0);
    let mut program = Program::new();
    main.emit(Op::Nil)
        .emit(Op::MatchCase {
            pattern: program.push_match_pattern(slug_vm::MatchPattern::List {
                items: vec![slug_vm::MatchPattern::Binding],
                rest: slug_vm::MatchRest::None,
            }),
            operands: 0,
            target: 3,
        })
        .emit(Op::Return)
        .emit(Op::Pop)
        .emit(Op::Pop)
        .emit(Op::Return);

    let error = Vm::new()
        .run(&program_with(program, main), 0)
        .expect_err("the failure edge carries no bindings");
    assert_eq!(error.kind, RuntimeErrorKind::InvalidBytecode);
    assert!(
        error
            .message
            .contains("instruction 4 requires 1 stack values, has 0"),
        "{}",
        error.message
    );
}

#[test]
fn rejects_a_constant_binary_without_its_constant_or_operand() {
    let mut missing = Chunk::new("main", 0);
    missing
        .emit(Op::Nil)
        .emit(Op::ConstantBinary {
            constant: 0,
            operator: slug_vm::BinaryOperator::Add,
        })
        .emit(Op::Return);
    let error = Vm::new()
        .run(&program_with_main(missing), 0)
        .expect_err("the operand constant does not exist");
    assert!(
        error
            .message
            .contains("references missing operand constant"),
        "{}",
        error.message
    );

    let mut empty = Chunk::new("main", 0);
    let one = empty.constant(Value::Int(1));
    empty
        .emit(Op::ConstantBinary {
            constant: one,
            operator: slug_vm::BinaryOperator::Add,
        })
        .emit(Op::Return);
    let error = Vm::new()
        .run(&program_with_main(empty), 0)
        .expect_err("the operator has no left operand");
    assert!(
        error
            .message
            .contains("instruction 0 requires 1 stack values, has 0"),
        "{}",
        error.message
    );
}

#[test]
fn verifies_a_global_call_against_its_arguments_alone() {
    let mut main = Chunk::new("main", 0);
    let mut program = Program::new();
    main.emit(Op::Nil)
        .emit(Op::CallGlobal {
            name: program.intern_global_name("f".into()),
            count: 2,
            proven: false,
        })
        .emit(Op::Return);

    let error = Vm::new()
        .run(&program_with(program, main), 0)
        .expect_err("the call has one of its two arguments");
    assert_eq!(error.kind, RuntimeErrorKind::InvalidBytecode);
    assert!(
        error
            .message
            .contains("instruction 1 requires 2 stack values, has 1"),
        "{}",
        error.message
    );
}

#[test]
fn rejects_stack_underflow_after_try_match_before_execution() {
    let mut main = Chunk::new("main", 0);
    let mut program = Program::new();
    main.emit(Op::Nil)
        .emit(Op::TryMatch {
            pattern: program.push_match_pattern(slug_vm::MatchPattern::Wildcard),
            bindings: 0,
            operands: 0,
        })
        .emit(Op::Pop)
        .emit(Op::Pop)
        .emit(Op::Return);

    let error = Vm::new()
        .run(&program_with(program, main), 0)
        .expect_err("match stack underflow must be rejected before execution");
    assert_eq!(error.kind, RuntimeErrorKind::InvalidBytecode);
    assert!(
        error
            .message
            .contains("instruction 3 requires 1 stack values, has 0"),
        "{}",
        error.message
    );
}

#[test]
fn rejects_reachable_fallthrough_and_unmatched_scopes_before_execution() {
    let cases = [
        (Chunk::new("main", 0), "falls through without Return"),
        (
            {
                let mut chunk = Chunk::new("main", 0);
                chunk.emit(Op::Nil);
                chunk
            },
            "instruction 0 falls through without Return",
        ),
        (
            {
                let mut chunk = Chunk::new("main", 0);
                chunk.emit(Op::LeaveScope).emit(Op::Nil).emit(Op::Return);
                chunk
            },
            "leaves no active scope",
        ),
    ];
    for (main, expected) in cases {
        let error = Vm::new()
            .run(&program_with_main(main), 0)
            .expect_err("structural defect must be rejected before execution");
        assert_eq!(error.kind, RuntimeErrorKind::InvalidBytecode);
        assert!(error.message.contains(expected), "{}", error.message);
    }
}

#[test]
fn rejects_scope_depth_mismatches_at_control_flow_joins() {
    let mut main = Chunk::new("main", 0);
    main.emit(Op::EnterScope)
        .emit(Op::Nil)
        .emit(Op::JumpIfFalse(5))
        .emit(Op::LeaveScope)
        .emit(Op::Jump(5))
        .emit(Op::Nil)
        .emit(Op::Return);

    let error = Vm::new()
        .run(&program_with_main(main), 0)
        .expect_err("scope-depth mismatch must be rejected before execution");
    assert_eq!(error.kind, RuntimeErrorKind::InvalidBytecode);
    assert!(error.message.contains("inconsistent scope depth"));
}

#[test]
fn malformed_bytecode_does_not_mutate_globals_before_rejection() {
    let mut main = Chunk::new("main", 0);
    let mut program = Program::new();
    main.emit(Op::Nil).emit(Op::DefineGlobal(
        program.intern_global_name("changed".into()),
    ));

    let mut vm = Vm::new();
    let error = vm
        .run(&program_with(program, main), 0)
        .expect_err("fallthrough must be rejected before dispatch");
    assert_eq!(error.kind, RuntimeErrorKind::InvalidBytecode);
    assert_eq!(vm.global("changed"), None);
    assert!(vm.global("cfg").is_some());
}

#[test]
fn generated_malformed_private_bytecode_returns_checked_errors() {
    let mut program = Program::new();
    let templates = [
        Op::Pop,
        Op::Add,
        Op::GetLocal(0),
        Op::LeaveScope,
        Op::Call(usize::MAX),
        Op::Map(usize::MAX),
        Op::Jump(usize::MAX),
        Op::MakeClosure {
            chunk: usize::MAX,
            captures: program.push_capture_list(Vec::new()),
        },
        Op::Select(program.push_select_cases(Vec::new())),
        Op::MakeClosure {
            chunk: 0,
            captures: CaptureListId::new(u32::MAX),
        },
        Op::TryMatch {
            pattern: program.push_match_pattern(slug_vm::MatchPattern::Wildcard),
            bindings: 0,
            operands: 0,
        },
        Op::TryMatch {
            pattern: program.push_match_pattern(slug_vm::MatchPattern::Wildcard),
            bindings: 0,
            operands: usize::MAX,
        },
    ];
    let mut state = 0x5EED_u64;
    for _ in 0..64 {
        let mut main = Chunk::new("main", 0);
        for _ in 0..4 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let template_count = u64::try_from(templates.len()).expect("template count fits u64");
            let index = usize::try_from(state % template_count).expect("index fits usize");
            main.emit(templates[index].clone());
        }
        main.emit(Op::Return);

        let result = catch_unwind(AssertUnwindSafe(|| {
            Vm::new().run(&program_with(program.clone(), main), 0)
        }));
        let result = result.expect("malformed private bytecode must not panic");
        assert!(result.is_err());
    }
}

#[test]
fn orders_strings_by_utf8_bytes_and_rejects_mixed_operands() {
    let compare = |left: &str, op: Op, right: Value| {
        let mut main = Chunk::new("main", 0);
        let left = main.constant(Value::string(left));
        let right = main.constant(right);
        main.emit(Op::Constant(left))
            .emit(Op::Constant(right))
            .emit(op)
            .emit(Op::Return);
        Vm::new().run(&program_with_main(main), 0)
    };
    for (left, op, right, expected) in [
        ("apple", Op::Less, "banana", true),
        ("b", Op::Greater, "a", true),
        ("Z", Op::Less, "a", true),
        ("ab", Op::Less, "abc", true),
        ("é", Op::Greater, "z", true),
        ("same", Op::Less, "same", false),
        ("b", Op::GuardLess, "a", false),
        ("a", Op::GuardGreater, "", true),
    ] {
        assert_eq!(
            compare(left, op.clone(), Value::string(right)).unwrap(),
            Value::Bool(expected),
            "{left:?} {op:?} {right:?}"
        );
    }

    let error = compare("Slug", Op::Less, Value::Int(1)).unwrap_err();
    assert_eq!(error.kind, RuntimeErrorKind::Type);
    assert_eq!(
        error.message,
        "expected two numbers or two strings, got str and num"
    );
    assert_eq!(
        compare("Slug", Op::GuardLess, Value::Int(1)).unwrap(),
        Value::Bool(false)
    );
}

fn pack_program(layout: Value, count: usize, values: &[Value]) -> Program {
    let mut main = Chunk::new("main", 0);
    let layout = main.constant(layout);
    for value in values {
        let value = main.constant(value.clone());
        main.emit(Op::Constant(value));
    }
    main.emit(Op::Pack { layout, count }).emit(Op::Return);
    program_with_main(main)
}

#[test]
fn packs_values_into_the_layout_of_a_bytes_template() {
    let mut layout = PackLayout::default();
    layout.literal(&[0xaa; 130]);
    assert!(layout.field("u16le"));
    assert!(layout.field("i8"));
    assert!(!layout.field("u64le"));
    assert_eq!(layout.fields(), 2);
    let program = pack_program(
        Value::Bytes(layout.into_bytes().into()),
        2,
        &[Value::Int(0x1234), Value::Int(-1)],
    );
    let mut expected = vec![0xaa; 130];
    expected.extend([0x34, 0x12, 0xff]);

    assert_eq!(
        Vm::new().run(&program, 0).unwrap(),
        Value::Bytes(expected.into())
    );
}

#[test]
fn rejects_a_pack_instruction_without_a_layout_for_its_values() {
    let bytes = |layout: &[u8]| Value::Bytes(layout.to_vec().into());
    for (layout, count) in [
        // One field, not two.
        (bytes(&[0x81]), 2),
        // A five-byte field, which no type names.
        (bytes(&[0x85]), 1),
        // A literal run cut short, and an empty one.
        (bytes(&[3, 0xaa]), 0),
        (bytes(&[0]), 0),
        (Value::Int(0x81), 1),
    ] {
        let values = vec![Value::Int(1); count];
        let error = Vm::new()
            .run(&pack_program(layout.clone(), count, &values), 0)
            .unwrap_err();
        assert_eq!(error.kind, RuntimeErrorKind::InvalidBytecode, "{layout}");
    }
}

fn match_program(pattern: slug_vm::MatchPattern, subject: Value) -> Program {
    let mut program = Program::new();
    let pattern = program.push_match_pattern(pattern);
    let mut main = Chunk::new("main", 0);
    let subject = main.constant(subject);
    main.emit(Op::Constant(subject))
        .emit(Op::TryMatch {
            pattern,
            bindings: 0,
            operands: 0,
        })
        .emit(Op::Return);
    program_with(program, main)
}

#[test]
fn rejects_a_bytes_pattern_without_a_layout_for_its_fields() {
    for (layout, fields) in [
        // One field, no pattern.
        (vec![0x81], 0),
        // A `bytes` field that is not last.
        (vec![0x80, 0x81], 2),
        // A type no name has.
        (vec![0x85], 1),
    ] {
        let pattern = slug_vm::MatchPattern::Bytes {
            layout: layout.clone(),
            fields: vec![slug_vm::MatchPattern::Wildcard; fields],
        };
        let error = Vm::new()
            .run(&match_program(pattern, Value::Nil), 0)
            .unwrap_err();
        assert_eq!(error.kind, RuntimeErrorKind::InvalidBytecode, "{layout:?}");
    }
}
