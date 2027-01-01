//! Encoding an artifact: its envelope, each module's program, and the
//! primitives records are written with.

use super::{Artifact, Error, encode_header};
use crate::bytecode::CompiledChunk;
use crate::{
    CallArgumentKind, Capture, Constant, EntrypointArguments, ForeignResourceSignature,
    MatchMapKey, MatchPattern, MatchRest, MatchType, Program, SelectCase, Value,
};
use alloc::string::String;
use alloc::vec::Vec;

/// Encodes a closed program graph in canonical version-1 `.cslug` form.
///
/// # Errors
///
/// Returns a checked error when graph references are invalid, a program cannot
/// be represented by version 1, or its executable invariants do not hold.
pub fn encode(artifact: &Artifact) -> Result<Vec<u8>, Error> {
    let mut order = (0..artifact.modules.len()).collect::<Vec<_>>();
    order.sort_unstable_by(|left, right| {
        artifact.modules[*left]
            .key
            .cmp(&artifact.modules[*right].key)
    });
    if artifact.modules.is_empty() || artifact.root >= artifact.modules.len() {
        return Err(Error::InvalidReference("root module index".into()));
    }
    for pair in order.windows(2) {
        if artifact.modules[pair[0]].key == artifact.modules[pair[1]].key {
            return Err(Error::InvalidReference("duplicate module key".into()));
        }
    }
    let mut remap = vec![0; order.len()];
    for (encoded, original) in order.iter().copied().enumerate() {
        remap[original] = encoded;
    }
    let mut imports = artifact.imports.clone();
    for edge in &mut imports {
        if edge.importer >= remap.len() || edge.target >= remap.len() {
            return Err(Error::InvalidReference("import module index".into()));
        }
        edge.importer = remap[edge.importer];
        edge.target = remap[edge.target];
    }
    imports.sort_unstable_by(|left, right| {
        (left.importer, &left.name, left.target).cmp(&(right.importer, &right.name, right.target))
    });
    for pair in imports.windows(2) {
        if pair[0].importer == pair[1].importer && pair[0].name == pair[1].name {
            return Err(Error::InvalidReference("duplicate import edge".into()));
        }
    }

    let mut output = Vec::new();
    encode_header(&mut output);
    let mut graph = Vec::new();
    uleb(remap[artifact.root], &mut graph);
    uleb(order.len(), &mut graph);
    uleb(imports.len(), &mut graph);
    for edge in &imports {
        uleb(edge.importer, &mut graph);
        string(&edge.name, &mut graph);
        uleb(edge.target, &mut graph);
    }
    section(1, &graph, &mut output);
    for index in order {
        let module = &artifact.modules[index];
        let program = encode_scalar_program(&module.program)?;
        let entry = module.program.find_chunk("main").ok_or_else(|| {
            Error::InvalidExecutable("program is missing main entry chunk".into())
        })?;
        module
            .program
            .validate(entry)
            .map_err(Error::InvalidExecutable)?;
        let mut payload = Vec::new();
        string(&module.key, &mut payload);
        string(&module.name, &mut payload);
        uleb(program.len(), &mut payload);
        payload.extend(program);
        section(2, &payload, &mut output);
    }
    section(0, &[], &mut output);
    Ok(output)
}

pub(super) fn encode_scalar_program(program: &Program) -> Result<Vec<u8>, Error> {
    let mut output = Vec::new();
    strings(program.bindings(), &mut output);
    strings(program.exports(), &mut output);
    uleb(program.declarations().len(), &mut output);
    for declaration in program.declarations() {
        strings(&declaration.bindings, &mut output);
        output.push(match (declaration.mutable, declaration.task) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => 2,
        });
        boolean(declaration.exported, &mut output);
        boolean(declaration.foreign, &mut output);
        if declaration.foreign {
            let (minimum, maximum) = declaration.foreign_arity.ok_or_else(|| {
                Error::InvalidExecutable("foreign declaration is missing arity".into())
            })?;
            uleb(minimum, &mut output);
            match maximum {
                None => output.push(0),
                Some(maximum) => {
                    output.push(1);
                    uleb(maximum, &mut output);
                }
            }
            let identity = declaration
                .foreign_callable_identity
                .as_ref()
                .ok_or_else(|| {
                    Error::InvalidExecutable(
                        "foreign declaration is missing callable identity".into(),
                    )
                })?;
            let index = program
                .cslug_callable_identities()
                .iter()
                .position(|candidate| candidate == identity)
                .ok_or_else(|| Error::InvalidReference("foreign callable identity".into()))?;
            uleb(index, &mut output);
        }
        optional_string(declaration.resource_type.as_deref(), &mut output);
        match &declaration.foreign_resource_signature {
            None => output.push(0),
            Some(signature) => {
                output.push(1);
                encode_resource_signature(signature, &mut output)?;
            }
        }
        optional_string(declaration.documentation.as_deref(), &mut output);
        uleb(declaration.tags.len(), &mut output);
        for tag in &declaration.tags {
            string(&tag.name, &mut output);
        }
    }
    uleb(program.cslug_callable_identities().len(), &mut output);
    for identity in program.cslug_callable_identities() {
        string(identity.cslug_text(), &mut output);
    }
    match program.entrypoint() {
        None => output.push(0),
        Some(entrypoint) => {
            output.push(1);
            let (arguments, identity) = entrypoint.cslug_parts();
            output.push(match arguments {
                EntrypointArguments::None => 0,
                EntrypointArguments::List => 1,
                EntrypointArguments::Map => 2,
            });
            uleb(identity, &mut output);
        }
    }
    encode_program_metadata(program, &mut output)?;
    uleb(program.cslug_chunks().len(), &mut output);
    for chunk in program.cslug_chunks() {
        encode_chunk(chunk, &mut output)?;
    }
    Ok(output)
}

pub(super) fn encode_resource_signature(
    signature: &ForeignResourceSignature,
    output: &mut Vec<u8>,
) -> Result<(), Error> {
    uleb(signature.cslug_parameter_count(), output);
    for identity in signature.cslug_parameter_identities() {
        encode_resource_identity(identity, output);
    }
    encode_resource_identity(signature.cslug_result_identity(), output);
    match signature.result_check() {
        None => output.push(0),
        Some((crate::bytecode::ForeignResultCheck::Kinds(kinds), expected)) => {
            output.push(1);
            uleb(*kinds as usize, output);
            string(expected, output);
        }
        Some((crate::bytecode::ForeignResultCheck::Deep(constraint), expected)) => {
            output.push(2);
            encode_match_type(constraint, 0, output)?;
            string(expected, output);
        }
    }
    let sends = signature.send_types();
    uleb(sends.len(), output);
    for accepts in sends {
        match accepts {
            None => output.push(0),
            Some(accepts) => {
                output.push(1);
                encode_match_type(accepts, 0, output)?;
            }
        }
    }
    Ok(())
}

pub(super) fn encode_resource_identity(
    identity: Option<(Option<&str>, &str)>,
    output: &mut Vec<u8>,
) {
    match identity {
        None => output.push(0),
        Some((module, name)) => {
            output.push(1);
            optional_string(module, output);
            string(name, output);
        }
    }
}

#[allow(clippy::too_many_lines)]
pub(super) fn encode_program_metadata(
    program: &Program,
    output: &mut Vec<u8>,
) -> Result<(), Error> {
    let (
        sources,
        spans,
        global_names,
        capture_lists,
        schema_fields,
        struct_fields,
        patterns,
        interpolations,
        list_spreads,
        call_arguments,
        selected_calls,
        select_cases,
    ) = program.cslug_metadata();
    uleb(sources.len(), output);
    for source in sources {
        string(source, output);
    }
    uleb(spans.len(), output);
    for span in spans {
        let source = sources
            .iter()
            .position(|path| path == &span.path)
            .ok_or_else(|| Error::InvalidReference("source span path".into()))?;
        uleb(source, output);
        output.extend(span.line.to_le_bytes());
        output.extend(span.column.to_le_bytes());
    }
    strings(global_names, output);
    uleb(capture_lists.len(), output);
    for captures in capture_lists {
        uleb(captures.len(), output);
        for capture in captures {
            match capture {
                Capture::Local(slot) => {
                    output.push(0);
                    uleb(*slot, output);
                }
                Capture::Capture(slot) => {
                    output.push(1);
                    uleb(*slot, output);
                }
            }
        }
    }
    uleb(schema_fields.len(), output);
    for schema in schema_fields {
        optional_string(schema.case.as_deref(), output);
        uleb(schema.fields.len(), output);
        for field in &schema.fields {
            string(&field.name, output);
            boolean(field.has_default, output);
            match &field.check {
                None => output.push(0),
                Some((kinds, expected)) => {
                    output.push(1);
                    uleb(*kinds as usize, output);
                    string(expected, output);
                }
            }
        }
    }
    string_lists(struct_fields, output);
    uleb(patterns.len(), output);
    for pattern in patterns {
        encode_match_pattern(pattern, 0, output)?;
    }
    string_lists(interpolations, output);
    bool_lists(list_spreads, output);
    encode_call_argument_lists(call_arguments, output);
    uleb(selected_calls.len(), output);
    for (arguments, identity) in selected_calls {
        uleb(arguments.index(), output);
        uleb(*identity, output);
    }
    uleb(select_cases.len(), output);
    for cases in select_cases {
        uleb(cases.len(), output);
        for case in cases {
            let (tag, handler) = match case {
                SelectCase::Receive { has_handler } => (0, has_handler),
                SelectCase::Send { has_handler } => (1, has_handler),
                SelectCase::After { has_handler } => (2, has_handler),
                SelectCase::Await { has_handler } => (3, has_handler),
                SelectCase::Default { has_handler } => (4, has_handler),
            };
            boolean(*handler, output);
            output.push(tag);
        }
    }
    Ok(())
}

pub(super) fn string_lists(values: &[Vec<String>], output: &mut Vec<u8>) {
    uleb(values.len(), output);
    for value in values {
        strings(value, output);
    }
}

pub(super) fn bool_lists(values: &[Vec<bool>], output: &mut Vec<u8>) {
    uleb(values.len(), output);
    for value in values {
        uleb(value.len(), output);
        for item in value {
            boolean(*item, output);
        }
    }
}

pub(super) fn encode_call_argument_lists(values: &[Vec<CallArgumentKind>], output: &mut Vec<u8>) {
    uleb(values.len(), output);
    for arguments in values {
        uleb(arguments.len(), output);
        for argument in arguments {
            match argument {
                CallArgumentKind::Positional => output.push(0),
                CallArgumentKind::Spread => output.push(1),
                CallArgumentKind::Named(name) => {
                    output.push(2);
                    string(name, output);
                }
            }
        }
    }
}

pub(super) fn encode_match_pattern(
    pattern: &MatchPattern,
    depth: usize,
    output: &mut Vec<u8>,
) -> Result<(), Error> {
    if depth >= 128 {
        return Err(Error::LimitExceeded {
            context: "match pattern depth",
        });
    }
    match pattern {
        MatchPattern::Literal(value) => {
            output.push(0);
            encode_value(value, output)?;
        }
        MatchPattern::Enum(value) => {
            output.push(1);
            uleb(*value, output);
        }
        MatchPattern::Wildcard => output.push(2),
        MatchPattern::Binding => output.push(3),
        MatchPattern::Pinned(value) => {
            output.push(4);
            uleb(*value, output);
        }
        MatchPattern::At(value) => {
            output.push(5);
            encode_match_pattern(value, depth + 1, output)?;
        }
        MatchPattern::Alternatives(values) => {
            output.push(6);
            uleb(values.len(), output);
            for value in values {
                encode_match_pattern(value, depth + 1, output)?;
            }
        }
        MatchPattern::List { items, rest } => {
            output.push(7);
            uleb(items.len(), output);
            for item in items {
                encode_match_pattern(item, depth + 1, output)?;
            }
            encode_match_rest(*rest, output);
        }
        MatchPattern::Map {
            entries,
            rest,
            exact,
        } => {
            output.push(8);
            uleb(entries.len(), output);
            for (key, value) in entries {
                match key {
                    MatchMapKey::String(key) => {
                        output.push(0);
                        string(key, output);
                    }
                    MatchMapKey::Operand(key) => {
                        output.push(1);
                        uleb(*key, output);
                    }
                }
                encode_match_pattern(value, depth + 1, output)?;
            }
            encode_match_rest(*rest, output);
            boolean(*exact, output);
        }
        MatchPattern::Constrained {
            pattern,
            constraint,
        } => {
            output.push(9);
            encode_match_pattern(pattern, depth + 1, output)?;
            encode_match_type(constraint, depth + 1, output)?;
        }
        MatchPattern::Bytes { layout, fields } => {
            output.push(10);
            uleb(layout.len(), output);
            output.extend(layout);
            uleb(fields.len(), output);
            for field in fields {
                encode_match_pattern(field, depth + 1, output)?;
            }
        }
    }
    Ok(())
}

pub(super) fn encode_match_rest(rest: MatchRest, output: &mut Vec<u8>) {
    output.push(match rest {
        MatchRest::None => 0,
        MatchRest::Discard => 1,
        MatchRest::Binding => 2,
    });
}

pub(super) fn encode_match_type(
    value: &MatchType,
    depth: usize,
    output: &mut Vec<u8>,
) -> Result<(), Error> {
    if depth >= 128 {
        return Err(Error::LimitExceeded {
            context: "match type depth",
        });
    }
    match value {
        MatchType::Any => output.push(0),
        MatchType::Nil => output.push(1),
        MatchType::Bool => output.push(2),
        MatchType::Num => output.push(3),
        MatchType::Str => output.push(4),
        MatchType::Bytes => output.push(5),
        MatchType::Resource { module, name } => {
            output.push(6);
            string(module, output);
            string(name, output);
        }
        MatchType::Enum { module, name } => {
            output.push(7);
            string(module, output);
            string(name, output);
        }
        MatchType::List(item) => {
            output.push(8);
            match item {
                None => output.push(0),
                Some(item) => {
                    output.push(1);
                    encode_match_type(item, depth + 1, output)?;
                }
            }
        }
        MatchType::Map(items) => {
            output.push(9);
            match items {
                None => output.push(0),
                Some((key, value)) => {
                    output.push(1);
                    encode_match_type(key, depth + 1, output)?;
                    encode_match_type(value, depth + 1, output)?;
                }
            }
        }
        MatchType::Function => output.push(10),
        MatchType::Task => output.push(11),
        MatchType::Sink => output.push(12),
        MatchType::Source => output.push(24),
        MatchType::Schema => output.push(13),
        MatchType::Struct(value) => {
            output.push(14);
            optional_usize(*value, output);
        }
        MatchType::Union(values) => {
            output.push(15);
            uleb(values.len(), output);
            for value in values {
                encode_match_type(value, depth + 1, output)?;
            }
        }
        MatchType::Record(fields) => encode_record_match(16, fields, depth, output)?,
        MatchType::ExactRecord(fields) => encode_record_match(26, fields, depth, output)?,
        MatchType::Tuple(elements) => {
            output.push(17);
            uleb(elements.len(), output);
            for element in elements {
                encode_match_type(element, depth + 1, output)?;
            }
        }
        MatchType::Recursive(body) => {
            output.push(18);
            encode_match_type(body, depth + 1, output)?;
        }
        MatchType::Recur(index) => {
            output.push(19);
            uleb(*index, output);
        }
        MatchType::Text(text) => {
            output.push(22);
            string(text, output);
        }
        MatchType::Number(value) => {
            output.push(23);
            uleb_u64((value.unsigned_abs() << 1) - u64::from(*value < 0), output);
        }
        MatchType::EntersUnchecked => output.push(25),
        MatchType::DeclaredStruct {
            path,
            line,
            column,
            case,
        } => encode_declared_struct(path, *line, *column, case.as_deref(), output),
        MatchType::Fields(base, fields) => {
            output.push(20);
            encode_match_type(base, depth + 1, output)?;
            encode_match_fields(fields, depth, output)?;
        }
    }
    Ok(())
}

/// A record's or a struct's fields, each its name and type.
/// A record match type's `tag`, then its fields.
fn encode_record_match(
    tag: u8,
    fields: &[(String, MatchType)],
    depth: usize,
    output: &mut Vec<u8>,
) -> Result<(), Error> {
    output.push(tag);
    encode_match_fields(fields, depth, output)
}

pub(super) fn encode_match_fields(
    fields: &[(String, MatchType)],
    depth: usize,
    output: &mut Vec<u8>,
) -> Result<(), Error> {
    uleb(fields.len(), output);
    for (name, value) in fields {
        string(name, output);
        encode_match_type(value, depth + 1, output)?;
    }
    Ok(())
}

#[allow(dead_code)]
pub(super) fn encode_chunk(chunk: &CompiledChunk, output: &mut Vec<u8>) -> Result<(), Error> {
    let (
        name,
        arity,
        parameters,
        callable_identity,
        locals,
        recur_entry,
        constants,
        code,
        captures,
    ) = chunk.cslug_parts();
    string(name, output);
    uleb(arity, output);
    uleb(parameters.len(), output);
    for parameter in parameters {
        string(&parameter.name, output);
        boolean(parameter.has_default, output);
        boolean(parameter.variadic, output);
        match parameter.kinds {
            None => output.push(0),
            Some(kinds) => {
                output.push(1);
                uleb(kinds as usize, output);
            }
        }
        match &parameter.uncheckable {
            None => output.push(0),
            Some(value_type) => {
                output.push(1);
                string(value_type, output);
            }
        }
    }
    optional_usize(callable_identity, output);
    uleb(locals, output);
    uleb(recur_entry, output);
    uleb(constants.len(), output);
    for constant in constants {
        match constant {
            Constant::Value(value) => {
                output.push(0);
                encode_value(value, output)?;
            }
            Constant::Function(index) => {
                output.push(1);
                uleb(*index, output);
            }
        }
    }
    uleb(code.len(), output);
    for instruction in code {
        let (opcode, a, b, c, span) = instruction.cslug_parts();
        output.push(opcode as u8);
        uleb(a as usize, output);
        uleb(b as usize, output);
        uleb(c as usize, output);
        uleb(span.map_or(0, |span| span.index() + 1), output);
    }
    // Capture details are not recorded yet: a decoded chunk's captures are
    // unknown, which forks treat as capturing no `var` (see
    // docs/planning/fork-tasks.md, phase 5).
    let _ = captures;
    Ok(())
}

pub(super) fn encode_value(value: &Value, output: &mut Vec<u8>) -> Result<(), Error> {
    match value {
        Value::Nil => output.push(0),
        Value::Bool(false) => output.push(1),
        Value::Bool(true) => output.push(2),
        Value::Int(value) => {
            output.push(3);
            let encoded = (value.unsigned_abs() << 1) - u64::from(*value < 0);
            uleb_u64(encoded, output);
        }
        Value::Float(value) if value.is_finite() => {
            output.push(4);
            output.extend(value.to_le_bytes());
        }
        Value::Str(value) => {
            output.push(5);
            string(value, output);
        }
        Value::Bytes(value) => {
            output.push(6);
            uleb(value.len(), output);
            output.extend(value.iter());
        }
        // An enum value is immutable and is identified by its module, enum,
        // and case, so it is a constant like a literal.
        Value::Enum(value) => {
            output.push(7);
            string(&value.module, output);
            string(&value.name, output);
            string(&value.case, output);
        }
        Value::Float(_) => return Err(Error::UnsupportedValue("non-finite number".into())),
        _ => return Err(Error::UnsupportedValue("non-source literal value".into())),
    }
    Ok(())
}

pub(super) fn boolean(value: bool, output: &mut Vec<u8>) {
    output.push(u8::from(value));
}

pub(super) fn optional_usize(value: Option<usize>, output: &mut Vec<u8>) {
    match value {
        Some(value) => {
            output.push(1);
            uleb(value, output);
        }
        None => output.push(0),
    }
}

pub(super) fn optional_string(value: Option<&str>, output: &mut Vec<u8>) {
    match value {
        Some(value) => {
            output.push(1);
            string(value, output);
        }
        None => output.push(0),
    }
}

pub(super) fn string(value: &str, output: &mut Vec<u8>) {
    uleb(value.len(), output);
    output.extend(value.as_bytes());
}

pub(super) fn strings(values: &[String], output: &mut Vec<u8>) {
    uleb(values.len(), output);
    for value in values {
        string(value, output);
    }
}

pub(super) fn uleb(value: usize, output: &mut Vec<u8>) {
    uleb_u64(value as u64, output);
}

pub(super) fn uleb_u64(mut value: u64, output: &mut Vec<u8>) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        output.push(byte);
        if value == 0 {
            return;
        }
    }
}

pub(super) fn section(kind: u8, payload: &[u8], output: &mut Vec<u8>) {
    output.push(kind);
    uleb(payload.len(), output);
    output.extend(payload);
}

fn encode_declared_struct(
    path: &str,
    line: u32,
    column: u32,
    case: Option<&str>,
    output: &mut Vec<u8>,
) {
    output.push(21);
    string(path, output);
    uleb(line as usize, output);
    uleb(column as usize, output);
    optional_string(case, output);
}
