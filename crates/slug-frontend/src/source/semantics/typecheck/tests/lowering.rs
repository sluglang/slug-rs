//! Lowering that depends on what the checker proved: numeric opcodes,
//! fused operations, and in-place updates.

use super::*;

#[test]
fn solved_parameter_facts_select_numeric_lowering_opcodes() {
    let program = compile_with_builtins(
        // A constant on the left keeps each operator a standalone
        // instruction; `value / 10` would fuse into `LocalConstantBinary`.
        "val divide = fn(value) { 10 / value }\nval before = fn(value) { 10 < value }",
    )
    .expect("numeric body constraints compile");
    let opcodes = (0..program.chunk_count())
        .flat_map(|index| {
            program
                .chunk(index)
                .expect("existing chunk")
                .code
                .iter()
                .map(|instruction| instruction.opcode)
        })
        .collect::<Vec<_>>();

    assert!(opcodes.contains(&slug_vm::PackedOpcode::DivideNum));
    assert!(opcodes.contains(&slug_vm::PackedOpcode::LessNum));
}

#[test]
fn local_constant_operations_fuse_unless_a_jump_lands_inside() {
    let opcodes = |source: &str| {
        let program = compile_with_builtins(source).expect("source compiles");
        without_entry_checks(
            program
                .chunk(0)
                .expect("function chunk")
                .code
                .iter()
                .map(|instruction| instruction.opcode)
                .collect::<Vec<_>>(),
        )
    };
    let fused = opcodes("val f = fn(x:num) { x - 1 }\nf(2)");
    assert!(fused.contains(&slug_vm::PackedOpcode::LocalConstantBinary));
    assert!(!fused.contains(&slug_vm::PackedOpcode::GetLocal));

    // The `else` branch's jump lands on `1`, so its `x` must stay a
    // separate instruction.
    let branched =
        opcodes("val f = fn(c:bool, x:num) { (if (c) { 0 } else { x }) - 1 }\nf(true, 2)");
    assert!(!branched.contains(&slug_vm::PackedOpcode::LocalConstantBinary));
}

#[test]
fn discarded_statement_values_push_nothing() {
    use slug_vm::PackedOpcode::{Jump, Nil, Pop};
    let opcodes = |source: &str| {
        let program = compile_with_builtins(source).expect("source compiles");
        without_entry_checks(
            program
                .chunk(0)
                .expect("function chunk")
                .code
                .iter()
                .map(|instruction| instruction.opcode)
                .collect::<Vec<_>>(),
        )
    };
    // A declaration's `nil` is not pushed only to be popped, and a plain
    // name binds without a pattern match.
    let declared = opcodes("val f = fn(x:num) {\n    val y = x + 1\n    y\n}\nf(2)");
    assert_eq!(
        declared,
        [
            slug_vm::PackedOpcode::LocalConstantBinary,
            slug_vm::PackedOpcode::SetLocal,
            slug_vm::PackedOpcode::GetLocal,
            slug_vm::PackedOpcode::Return,
        ]
    );

    // A statement `if` without `else` pops its branch's value and has
    // no `nil` branch to jump over.
    let guarded = opcodes("val f = fn(x:bool) {\n    if (x) { x }\n    2\n}\nf(true)");
    assert!(!guarded.contains(&Nil));
    assert!(!guarded.contains(&Jump));
    assert_eq!(guarded.iter().filter(|opcode| **opcode == Pop).count(), 1);

    // The `then` branch jumps to the `Pop` with its own value, so the
    // `nil` of the declaration ending the `else` branch stays.
    let branched =
        opcodes("val f = fn(c:bool) {\n    if (c) { 1 } else { val z = c }\n    2\n}\nf(true)");
    assert!(branched.contains(&Nil));
    assert!(branched.contains(&Pop));
}

#[test]
fn match_cases_test_their_subject_in_place() {
    use slug_vm::PackedOpcode::{Duplicate, JumpIfFalsePop, MatchCase, TryMatch};
    let program = compile_with_builtins(
        "val f = fn(x:num|list<num>) match {\n    1 => 10\n    [a, b] => a + b\n    _ => 0\n}\nf([1, 2])",
    )
    .expect("source compiles");
    let opcodes = without_entry_checks(
        program
            .chunk(0)
            .expect("function chunk")
            .code
            .iter()
            .map(|instruction| instruction.opcode)
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        opcodes
            .iter()
            .filter(|opcode| **opcode == MatchCase)
            .count(),
        3
    );
    for opcode in [Duplicate, TryMatch, JumpIfFalsePop] {
        assert!(!opcodes.contains(&opcode), "{opcodes:?}");
    }
}

#[test]
fn parameter_matches_read_parameters_in_place() {
    use slug_vm::PackedOpcode::{List, MatchCase, MatchLocals};
    let opcodes = |source: &str| {
        let program = compile_with_builtins(source).expect("source compiles");
        without_entry_checks(
            program
                .chunk(0)
                .expect("function chunk")
                .code
                .iter()
                .map(|instruction| instruction.opcode)
                .collect::<Vec<_>>(),
        )
    };
    let summed = opcodes(
        "val f = fn(xs:list<num>, n:num) match {\n    [[], _] => n\n    [[h, ...t], ...] => recur(t, n + h)\n}\nf([1], 0)",
    );
    assert_eq!(
        summed
            .iter()
            .filter(|opcode| **opcode == MatchLocals)
            .count(),
        2
    );
    for opcode in [List, MatchCase] {
        assert!(!summed.contains(&opcode), "{summed:?}");
    }

    // Binding the rest of the parameters needs the list itself.
    let rest = opcodes(
        "val f = fn(a:num, b:num) match {\n    [1, x] => x\n    [x, ...more] => x + len(more)\n}\nf(1, 2)",
    );
    assert!(rest.contains(&List), "{rest:?}");
    assert!(!rest.contains(&MatchLocals), "{rest:?}");
}

#[test]
fn conditions_branch_without_computing_a_value() {
    use slug_vm::PackedOpcode::{JumpIfFalse, Not, Pop};
    let opcodes = |source: &str| {
        let program = compile_with_builtins(source).expect("source compiles");
        without_entry_checks(
            program
                .chunk(0)
                .expect("function chunk")
                .code
                .iter()
                .map(|instruction| instruction.opcode)
                .collect::<Vec<_>>(),
        )
    };
    // A match pops its subject, so only the `if`s are free of `Pop`.
    for (source, absent) in [
        (
            "val f = fn(a:bool, b:bool) { if (a && !b) { 1 } else { 2 } }\nf(true, false)",
            &[Not, JumpIfFalse, Pop][..],
        ),
        (
            "val f = fn(a:num, b:num) { if (a != b || !a) { 1 } else { 2 } }\nf(1, 2)",
            &[Not, JumpIfFalse, Pop],
        ),
        (
            "val f = fn(a:num, b:num) { if (a >= b) { 1 } else { 2 } }\nf(1, 2)",
            &[Not, JumpIfFalse, Pop],
        ),
        (
            "val f = fn(a:num, b:num) match {\n    [x, y] if x <= y && !a => 1\n    _ => 2\n}\nf(1, 2)",
            &[Not, JumpIfFalse],
        ),
    ] {
        let opcodes = opcodes(source);
        for opcode in absent {
            assert!(!opcodes.contains(opcode), "{source}: {opcodes:?}");
        }
    }
}

#[test]
fn constant_right_operands_fuse_with_their_operator() {
    use slug_vm::PackedOpcode::{
        BitAnd, Constant, ConstantBinary, Equal, LocalConstantBinary, ShiftRight,
    };
    let opcodes = |source: &str| {
        let program = compile_with_builtins(source).expect("source compiles");
        without_entry_checks(
            program
                .chunk(0)
                .expect("function chunk")
                .code
                .iter()
                .map(|instruction| instruction.opcode)
                .collect::<Vec<_>>(),
        )
    };
    let indexed = opcodes("val f = fn(xs:list<num>, i:num) { xs[i] == 10 }\nf([10], 0)");
    assert!(indexed.contains(&ConstantBinary), "{indexed:?}");
    assert!(
        !indexed.contains(&Constant) && !indexed.contains(&Equal),
        "{indexed:?}"
    );
    // A local left operand keeps the fusion that skips the stack.
    let local = opcodes("val f = fn(n:num) { n - 1 }\nf(1)");
    assert!(local.contains(&LocalConstantBinary), "{local:?}");
    assert!(!local.contains(&ConstantBinary), "{local:?}");
    // Bitwise operators fuse in both forms.
    let masked = opcodes("val f = fn(xs:list<num>, n:num) { (xs[0] & 255) + (n >> 4) }\nf([1], 2)");
    assert!(
        masked.contains(&ConstantBinary) && masked.contains(&LocalConstantBinary),
        "{masked:?}"
    );
    assert!(
        !masked.contains(&BitAnd) && !masked.contains(&ShiftRight),
        "{masked:?}"
    );
}

#[test]
fn module_variable_updates_assign_in_the_operator() {
    use slug_vm::PackedOpcode::{
        Add, CopyGlobal, CopyGlobalUpdate, ListAppend, SetGlobal, StructCopy, Subtract,
        UpdateGlobal,
    };
    let opcodes = |source: &str| {
        let program = compile_with_builtins(source).expect("source compiles");
        without_entry_checks(
            program
                .chunk(0)
                .expect("function chunk")
                .code
                .iter()
                .map(|instruction| instruction.opcode)
                .collect::<Vec<_>>(),
        )
    };
    for (source, absent) in [
        (
            "var m:map<str, num> = {}\nval f = fn(k:str) { m = m + {[k]: 1} }\nf(\"a\")",
            Add,
        ),
        (
            "var m:map<str, num> = {a: 1}\nval f = fn(k:str) { m = m - k }\nf(\"a\")",
            Subtract,
        ),
        (
            "var l:list<num> = []\nval f = fn(v:num) { l = l :+ v }\nf(1)",
            ListAppend,
        ),
        (
            "var p = {hp: 1}\nval f = fn() { p = p + {hp: 2} }\nf()",
            StructCopy,
        ),
        (
            "var p = {hp: 1}\nval f = fn() { p = p + {hp: 2} }\nf()",
            StructCopy,
        ),
    ] {
        let opcodes = opcodes(source);
        assert!(
            opcodes.contains(&UpdateGlobal) || opcodes.contains(&CopyGlobal),
            "{source}: {opcodes:?}"
        );
        assert!(
            !opcodes.contains(&absent) && !opcodes.contains(&SetGlobal),
            "{source}: {opcodes:?}"
        );
    }
    // A copy whose last field updates the same field takes its operator in.
    let nested = opcodes(
        "var p:{hp: num, log: list<num>} = {hp: 1, log: []}\nval f = fn(m:num) { p = p + {hp: 2, log: p.log :+ m} }\nf(1)",
    );
    assert!(nested.contains(&CopyGlobalUpdate), "{nested:?}");
    assert!(
        !nested.contains(&ListAppend) && !nested.contains(&StructCopy),
        "{nested:?}"
    );
    // A jump past the operator would skip the assignment it now makes.
    let branched = opcodes(
        "var m:map<str, num> = {}\nval f = fn(c:bool) { m = if (c) { m + {a: 1} } else { m + {b: 2} } }\nf(true)",
    );
    assert!(branched.contains(&SetGlobal), "{branched:?}");
    // A local updates in place by moving its last read instead.
    let local = opcodes("val f = fn(xs:list<num>) { var l = xs\n l = l :+ 1\n l }\nf([])");
    assert!(!local.contains(&UpdateGlobal), "{local:?}");
}

#[test]
fn captured_variable_updates_assign_in_the_operator() {
    use slug_vm::PackedOpcode::{Add, ListAppend, SetCapture, Subtract, UpdateCapture};
    // Every chunk's opcodes: the closure's are among them.
    let opcodes = |source: &str| {
        let program = compile_with_builtins(source).expect("source compiles");
        (0..)
            .map_while(|index| program.chunk(index))
            .flat_map(|chunk| chunk.code.iter().map(|instruction| instruction.opcode))
            .collect::<Vec<_>>()
    };
    for (source, absent) in [
        (
            "val main = fn() { var m:map<str, num> = {}\n val f = fn(k:str) { m = m + {[k]: 1} }\n f(\"a\") }",
            Add,
        ),
        (
            "val main = fn() { var m:map<str, num> = {a: 1}\n val f = fn(k:str) { m = m - k }\n f(\"a\") }",
            Subtract,
        ),
        (
            "val main = fn() { var l:list<num> = []\n val f = fn(v:num) { l = l :+ v }\n f(1) }",
            ListAppend,
        ),
    ] {
        let opcodes = opcodes(source);
        assert!(opcodes.contains(&UpdateCapture), "{source}: {opcodes:?}");
        assert!(
            !opcodes.contains(&absent) && !opcodes.contains(&SetCapture),
            "{source}: {opcodes:?}"
        );
    }
    // A jump past the operator would skip the assignment it now makes.
    let branched = opcodes(
        "val main = fn() { var m:map<str, num> = {}\n val f = fn(c:bool) { m = if (c) { m + {a: 1} } else { m + {b: 2} } }\n f(true) }",
    );
    assert!(branched.contains(&SetCapture), "{branched:?}");
}

#[test]
fn module_function_calls_read_their_callee_after_the_arguments() {
    use slug_vm::PackedOpcode::{CallGlobal, CallPositional, GetGlobal};
    let counts = |source: &str| {
        let program = compile_with_builtins(source).expect("source compiles");
        let opcodes = (0..program.chunk_count())
            .flat_map(|index| {
                program
                    .chunk(index)
                    .expect("chunk")
                    .code
                    .iter()
                    .map(|instruction| instruction.opcode)
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        [CallGlobal, GetGlobal, CallPositional]
            .map(|opcode| opcodes.iter().filter(|found| **found == opcode).count())
    };
    // Arguments that run no code: one `CallGlobal`, no callee load.
    assert_eq!(
        counts(
            "val g = fn(x:num, y:list<str>):num { x }\nval f = fn(n:num, s:list<str>) { g(n - 1, [s[0], \"{s}\"]) }"
        ),
        [1, 0, 0]
    );
    // A call argument could rebind `g`, so the outer call reads it first.
    assert_eq!(
        counts("val g = fn(x:num):num { x }\nval f = fn(n:num) { g(g(n)) }"),
        [1, 1, 1]
    );
    // A native and a local function keep `CallPositional`.
    assert_eq!(
        counts("val f = fn(s:str) {\n    val h = fn(x:num):num { x }\n    h(len(s))\n}"),
        [0, 1, 2]
    );
}

#[test]
fn constant_index_keys_lower_to_one_instruction() {
    use slug_vm::PackedOpcode::{GetIndex, GetIndexConstant, ReadIndex, ReadIndexConstant};
    let opcodes = |source: &str| {
        let program = compile_with_builtins(source).expect("indexing compiles");
        (0..program.chunk_count())
            .flat_map(|index| {
                program
                    .chunk(index)
                    .expect("existing chunk")
                    .code
                    .iter()
                    .map(|instruction| instruction.opcode)
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };

    // A name's member is read in place.
    let member = opcodes("val record = {\"name\": 1}\nrecord.name\n");
    assert!(member.contains(&ReadIndexConstant), "{member:?}");
    assert!(!member.contains(&GetIndexConstant) && !member.contains(&GetIndex));
    // So is a local's or a capture's.
    let local = opcodes("val f = fn(r:{a: num, b: num}) { val g = fn() { r.a }\n r.b + g() }\n");
    assert_eq!(
        local.iter().filter(|op| **op == ReadIndexConstant).count(),
        2,
        "{local:?}"
    );
    // Another value's member keeps `GetIndexConstant`.
    let computed = opcodes("val f = fn() { {\"a\": 1} }\nf().a\n");
    assert!(computed.contains(&GetIndexConstant), "{computed:?}");
    assert!(!computed.contains(&ReadIndexConstant));

    // A computed key that cannot assign the name fuses too.
    let dynamic = opcodes("val values = [1, 2]\nval at = fn(index:num) { values[index + 1] }\n");
    assert!(dynamic.contains(&ReadIndex), "{dynamic:?}");
    assert!(!dynamic.contains(&GetIndex) && !dynamic.contains(&GetIndexConstant));
    // A key that calls something reads the name first, as written.
    let called =
        opcodes("var values = [1, 2]\nval k = fn() { 0 }\nval at = fn() { values[k()] }\n");
    assert!(called.contains(&GetIndex), "{called:?}");
    assert!(!called.contains(&ReadIndex));
}
