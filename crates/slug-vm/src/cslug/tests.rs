use super::decode::{decode_envelope, decode_scalar_program};
use super::encode::encode_scalar_program;
use super::reader::Reader;
use super::{
    Artifact, Error, HEADER_LENGTH, Header, ImportEdge, Limits, Module, decode, encode,
    encode_header,
};
use crate::{
    CallableIdentity, Chunk, Entrypoint, EntrypointArguments, Op, PackedOpcode, Program, Value,
};

fn uleb(mut value: usize, output: &mut Vec<u8>) {
    loop {
        let mut byte = u8::try_from(value & 0x7f).expect("ULEB128 byte is bounded");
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

fn section(kind: u8, payload: &[u8], output: &mut Vec<u8>) {
    output.push(kind);
    uleb(payload.len(), output);
    output.extend(payload);
}

fn minimal_envelope() -> Vec<u8> {
    let mut encoded = Vec::new();
    encode_header(&mut encoded);
    section(1, &[0, 1, 0], &mut encoded);
    let mut module = Vec::new();
    uleb(4, &mut module);
    module.extend(b"root");
    uleb(0, &mut module);
    let program = empty_program();
    uleb(program.len(), &mut module);
    module.extend(program);
    section(2, &module, &mut encoded);
    section(0, &[], &mut encoded);
    encoded
}

fn string(value: &str, output: &mut Vec<u8>) {
    uleb(value.len(), output);
    output.extend(value.as_bytes());
}

fn empty_program() -> Vec<u8> {
    let mut program = vec![0; 17]; // Empty scalar metadata tables.
    main_chunk(&mut program);
    program
}

fn main_chunk(output: &mut Vec<u8>) {
    uleb(1, output); // chunks
    string("main", output);
    uleb(0, output); // arity
    uleb(0, output); // parameters
    output.push(0); // callable identity
    uleb(0, output); // locals
    uleb(0, output); // recur entry
    output.push(0); // no result signature
    uleb(0, output); // constants
    uleb(2, output); // instructions
    output.push(PackedOpcode::Nil as u8);
    output.extend([0, 0, 0, 0]); // unused operands, no span
    output.push(PackedOpcode::Return as u8);
    output.extend([0, 0, 0, 0]); // unused operands, no span
}

#[test]
fn encodes_and_decodes_the_current_header() {
    let mut encoded = Vec::new();
    encode_header(&mut encoded);

    assert_eq!(encoded.len(), HEADER_LENGTH);
    assert_eq!(encoded, b"CSLG\x02\0\x01\0\0\0\0\0");
    assert_eq!(Header::decode(&encoded), Ok(Header::current()));
}

#[test]
fn public_codec_canonicalizes_a_closed_graph() {
    let mut root = Program::new();
    let mut main = Chunk::new("main", 0);
    main.emit(Op::Nil).emit(Op::Return);
    root.add_chunk(main);
    let mut dependency = Program::new();
    let mut main = Chunk::new("main", 0);
    main.emit(Op::Nil).emit(Op::Return);
    dependency.add_chunk(main);
    let artifact = Artifact {
        root: 1,
        modules: vec![
            Module {
                key: "z.root".into(),
                name: "root".into(),
                program: root,
            },
            Module {
                key: "a.dependency".into(),
                name: "dependency".into(),
                program: dependency,
            },
        ],
        imports: vec![ImportEdge {
            importer: 0,
            name: "dependency".into(),
            target: 1,
        }],
    };

    let bytes = encode(&artifact).expect("encodes closed graph");
    assert_eq!(bytes, encode(&artifact).expect("encoding is deterministic"));
    let decoded = decode(&bytes, Limits::default()).expect("decodes closed graph");
    assert_eq!(decoded.root, 0);
    assert_eq!(decoded.modules[0].key, "a.dependency");
    assert_eq!(decoded.modules[1].key, "z.root");
    assert_eq!(decoded.imports[0].importer, 1);
    assert_eq!(decoded.imports[0].target, 0);
}

#[test]
fn encodes_packed_chunks_with_source_literal_constants() {
    let mut program = Program::new();
    program.set_bindings(vec!["value".into()]);
    program.set_exports(vec!["value".into()]);
    program.set_callable_identities(vec![CallableIdentity::new("root::main")]);
    program.set_entrypoint(Some(Entrypoint::new(EntrypointArguments::List, 0)));
    let mut main = Chunk::new("main", 0);
    main.constant(Value::Int(-3));
    main.emit(Op::Constant(0)).emit(Op::Return);
    program.add_chunk(main);

    let encoded = encode_scalar_program(&program).expect("encodes source literals");
    assert_eq!(
        encoded,
        encode_scalar_program(&program).expect("encoding is deterministic")
    );

    let decoded = decode_scalar_program(&encoded, 1, 16, 16).expect("encoded program decodes");
    let chunk = decoded.chunk(0).expect("main chunk");
    assert_eq!(decoded.bindings(), ["value"]);
    assert_eq!(decoded.exports(), ["value"]);
    assert!(decoded.has_entrypoint());
    assert_eq!(chunk.constants.len(), 1);
    assert_eq!(chunk.code.len(), 2);
}

#[test]
fn rejects_every_header_mismatch_as_a_checked_error() {
    assert_eq!(
        Header::decode(b"CSL"),
        Err(Error::Truncated { context: "header" })
    );

    let mut wrong_magic = Header::current().encode();
    wrong_magic[0] = b'X';
    assert_eq!(
        Header::decode(&wrong_magic),
        Err(Error::BadHeader("expected CSLG magic".into()))
    );

    let mut wrong_format = Header::current().encode();
    // Version 1 chunks lack a result signature.
    wrong_format[4] = 1;
    assert_eq!(
        Header::decode(&wrong_format),
        Err(Error::UnsupportedFormatVersion(1))
    );

    let mut wrong_vm = Header::current().encode();
    wrong_vm[6] = 2;
    assert_eq!(
        Header::decode(&wrong_vm),
        Err(Error::UnsupportedVmCompatibility(2))
    );

    let mut flags = Header::current().encode();
    flags[8] = 1;
    assert_eq!(Header::decode(&flags), Err(Error::UnsupportedFlags(1)));
}

#[test]
fn decoder_handles_deterministic_truncations_and_byte_mutations() {
    let artifact = minimal_envelope();
    for length in 0..artifact.len() {
        let truncated = &artifact[..length];
        assert!(std::panic::catch_unwind(|| decode(truncated, Limits::default())).is_ok());
    }
    for index in 0..artifact.len() {
        for replacement in u8::MIN..=u8::MAX {
            let mut mutated = artifact.clone();
            mutated[index] = replacement;
            assert!(
                std::panic::catch_unwind(|| decode(&mutated, Limits::default())).is_ok(),
                "decoder panicked after mutating byte {index} to {replacement}"
            );
        }
    }
}

#[test]
fn decoder_handles_bounded_generated_byte_streams_without_panicking() {
    let limits = Limits {
        artifact_bytes: 2_048,
        section_bytes: 1_024,
        modules: 16,
        imports: 64,
        string_bytes: 256,
        chunks_per_module: 64,
        entries_per_table: 256,
    };
    let mut state = 0x6a09_e667_f3bc_c909_u64;

    for case in 0..1_024 {
        let mut bytes = Vec::new();
        if case % 2 == 0 {
            bytes.extend(Header::current().encode());
        }
        let length =
            usize::try_from(next_fuzz_word(&mut state) % 2_037).expect("bounded generated length");
        for _ in 0..length {
            bytes.push(u8::try_from(next_fuzz_word(&mut state) >> 56).expect("upper byte"));
        }
        assert!(
            std::panic::catch_unwind(|| decode(&bytes, limits)).is_ok(),
            "decoder panicked for generated byte stream {case}",
        );
    }
}

fn next_fuzz_word(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *state
}

#[test]
fn validates_the_bounded_closed_graph_envelope() {
    let artifact = minimal_envelope();
    let envelope = decode_envelope(&artifact, Limits::default()).expect("valid envelope");

    assert_eq!(envelope.root, 0);
    assert_eq!(envelope.modules[0].key, "root");
    assert_eq!(envelope.modules[0].name, "");
    assert_eq!(envelope.modules[0].program.module_key(), Some("root"));
    assert_eq!(envelope.modules[0].program.module_name(), "");
    assert!(envelope.modules[0].program.bindings().is_empty());
    assert!(envelope.imports.is_empty());
}

#[test]
fn rejects_noncanonical_or_unordered_envelope_data() {
    let mut noncanonical = minimal_envelope();
    noncanonical[HEADER_LENGTH + 1] = 0x83;
    noncanonical.insert(HEADER_LENGTH + 2, 0);
    assert!(matches!(
        decode_envelope(&noncanonical, Limits::default()),
        Err(Error::NonCanonicalInteger {
            context: "graph section"
        })
    ));

    let mut wrong_order = Vec::new();
    encode_header(&mut wrong_order);
    section(2, &[], &mut wrong_order);
    assert!(matches!(
        decode_envelope(&wrong_order, Limits::default()),
        Err(Error::InvalidStructure(_))
    ));
}

#[test]
fn rejects_duplicate_import_edges() {
    let mut artifact = Vec::new();
    encode_header(&mut artifact);
    let mut graph = vec![0, 1, 2]; // root, modules, imports
    for _ in 0..2 {
        graph.push(0); // importer
        string("dep", &mut graph);
        graph.push(0); // target
    }
    section(1, &graph, &mut artifact);
    let mut module = Vec::new();
    string("root", &mut module);
    string("", &mut module);
    uleb(18, &mut module);
    module.extend([0; 18]);
    section(2, &module, &mut artifact);
    section(0, &[], &mut artifact);

    assert!(matches!(
        decode_envelope(&artifact, Limits::default()),
        Err(Error::InvalidReference(message)) if message == "duplicate import edge"
    ));
}

#[test]
fn decodes_declaration_tag_names_without_live_arguments() {
    let mut record = Vec::new();
    uleb(0, &mut record); // bindings
    uleb(0, &mut record); // exports
    uleb(1, &mut record); // declarations
    uleb(0, &mut record); // declaration bindings
    record.extend([0, 0, 0]); // mutable, exported, foreign
    record.push(0); // resource type
    record.push(0); // foreign resource signature
    record.push(0); // documentation
    uleb(1, &mut record); // tags
    string("audit", &mut record);
    uleb(0, &mut record); // callable identities
    record.push(0); // no entrypoint
    uleb(0, &mut record); // source paths
    uleb(0, &mut record); // source spans
    uleb(0, &mut record); // global names
    uleb(0, &mut record); // capture lists
    uleb(0, &mut record); // schema field lists
    uleb(0, &mut record); // struct field lists
    uleb(1, &mut record); // match patterns
    record.push(9); // constrained pattern
    record.push(3); // binding
    record.push(4); // string constraint
    uleb(0, &mut record); // interpolation lists
    uleb(0, &mut record); // list spread lists
    uleb(0, &mut record); // call argument lists
    uleb(0, &mut record); // selected calls
    uleb(0, &mut record); // select case lists
    main_chunk(&mut record);

    let mut artifact = Vec::new();
    encode_header(&mut artifact);
    section(1, &[0, 1, 0], &mut artifact);
    let mut module = Vec::new();
    string("root", &mut module);
    string("", &mut module);
    uleb(record.len(), &mut module);
    module.extend(record);
    section(2, &module, &mut artifact);
    section(0, &[], &mut artifact);

    let envelope = decode_envelope(&artifact, Limits::default()).expect("valid artifact");
    let tags = &envelope.modules[0].program.declarations()[0].tags;
    assert_eq!(tags[0].name, "audit");
    assert!(tags[0].arguments.is_empty());
}

#[test]
fn decodes_source_paths_and_spans() {
    let mut record = vec![0, 0, 0, 0, 0];
    uleb(1, &mut record); // source paths
    string("main.slug", &mut record);
    uleb(1, &mut record); // source spans
    uleb(0, &mut record); // source index
    record.extend(4u32.to_le_bytes());
    record.extend(8u32.to_le_bytes());
    uleb(1, &mut record); // global names
    string("value", &mut record);
    uleb(1, &mut record); // capture lists
    uleb(2, &mut record); // captures
    record.push(0); // local
    uleb(3, &mut record);
    record.push(1); // enclosing capture
    uleb(1, &mut record);
    uleb(1, &mut record); // schema field lists
    uleb(1, &mut record); // schema fields
    string("field", &mut record);
    record.push(1); // default
    record.push(0); // no check
    uleb(1, &mut record); // struct field lists
    uleb(1, &mut record); // struct fields
    string("field", &mut record);
    uleb(0, &mut record); // match patterns
    uleb(0, &mut record); // interpolation lists
    uleb(0, &mut record); // list spread lists
    uleb(0, &mut record); // call argument lists
    uleb(0, &mut record); // selected calls
    uleb(0, &mut record); // select case lists
    main_chunk(&mut record);

    let mut artifact = Vec::new();
    encode_header(&mut artifact);
    section(1, &[0, 1, 0], &mut artifact);
    let mut module = Vec::new();
    string("root", &mut module);
    string("", &mut module);
    uleb(record.len(), &mut module);
    module.extend(record);
    section(2, &module, &mut artifact);
    section(0, &[], &mut artifact);

    let envelope = decode_envelope(&artifact, Limits::default()).expect("valid artifact");
    let program = &envelope.modules[0].program;
    assert_eq!(program.source_count(), 1);
    assert_eq!(program.span_count(), 1);
    assert_eq!(program.layout_metrics().metadata_pool_slots, 4);
}

#[test]
fn round_trips_all_populated_scalar_metadata_tables() {
    let mut record = vec![0, 0, 0, 0, 0];
    uleb(1, &mut record);
    string("main.slug", &mut record);
    uleb(1, &mut record);
    uleb(0, &mut record);
    record.extend(4u32.to_le_bytes());
    record.extend(8u32.to_le_bytes());
    uleb(1, &mut record);
    string("value", &mut record);
    uleb(1, &mut record);
    uleb(2, &mut record);
    record.push(0);
    uleb(3, &mut record);
    record.push(1);
    uleb(1, &mut record);
    uleb(1, &mut record);
    uleb(1, &mut record);
    string("field", &mut record);
    record.push(1);
    // The field's check: `check_kinds::STR`, of type `str`.
    record.push(1);
    uleb(8, &mut record);
    string("str", &mut record);
    uleb(1, &mut record);
    uleb(1, &mut record);
    string("field", &mut record);
    uleb(1, &mut record);
    record.extend([9, 3, 4]);
    uleb(1, &mut record);
    uleb(1, &mut record);
    string("part", &mut record);
    uleb(1, &mut record);
    uleb(2, &mut record);
    record.extend([1, 0]);
    uleb(1, &mut record);
    uleb(2, &mut record);
    record.push(0);
    record.push(2);
    string("named", &mut record);
    uleb(1, &mut record);
    uleb(0, &mut record);
    uleb(0, &mut record);
    uleb(1, &mut record);
    uleb(1, &mut record);
    record.extend([1, 1]);
    main_chunk(&mut record);

    let mut bytes = Vec::new();
    encode_header(&mut bytes);
    section(1, &[0, 1, 0], &mut bytes);
    let mut module = Vec::new();
    string("root", &mut module);
    string("", &mut module);
    uleb(record.len(), &mut module);
    module.extend(record);
    section(2, &module, &mut bytes);
    section(0, &[], &mut bytes);

    let decoded = decode(&bytes, Limits::default()).expect("decodes populated metadata");
    let encoded = encode(&decoded).expect("encodes populated metadata");
    assert_eq!(
        encoded,
        encode(&decoded).expect("encoding is deterministic")
    );
    decode(&encoded, Limits::default()).expect("round-trip program validates");
}

#[test]
fn decodes_packed_chunks_and_source_constants() {
    let mut record = vec![0; 17]; // Empty scalar metadata tables.
    uleb(2, &mut record); // chunks
    string("<fn #0>", &mut record);
    uleb(0, &mut record); // arity
    uleb(0, &mut record); // parameters
    record.push(0); // callable identity
    uleb(0, &mut record); // locals
    uleb(0, &mut record); // recur entry
    record.push(0); // no result signature
    uleb(1, &mut record); // constants
    record.push(0); // source literal constant
    record.push(3); // integer value
    uleb(42, &mut record); // ZigZag 21
    uleb(2, &mut record); // instructions
    record.push(PackedOpcode::Constant as u8);
    record.extend([0, 0, 0, 0]); // constant index, unused operands, no span
    record.push(PackedOpcode::Return as u8);
    record.extend([0, 0, 0, 0]); // unused operands, no span
    string("main", &mut record);
    uleb(0, &mut record); // arity
    uleb(0, &mut record); // parameters
    record.push(0); // callable identity
    uleb(0, &mut record); // locals
    uleb(0, &mut record); // recur entry
    record.push(0); // no result signature
    uleb(0, &mut record); // constants
    uleb(2, &mut record); // instructions
    record.push(PackedOpcode::Nil as u8);
    record.extend([0, 0, 0, 0]); // unused operands, no span
    record.push(PackedOpcode::Return as u8);
    record.extend([0, 0, 0, 0]); // unused operands, no span

    let mut artifact = Vec::new();
    encode_header(&mut artifact);
    section(1, &[0, 1, 0], &mut artifact);
    let mut module = Vec::new();
    string("root", &mut module);
    string("", &mut module);
    uleb(record.len(), &mut module);
    module.extend(record);
    section(2, &module, &mut artifact);
    section(0, &[], &mut artifact);

    let envelope = decode_envelope(&artifact, Limits::default()).expect("valid artifact");
    let program = &envelope.modules[0].program;
    let chunk = program.chunk(0).expect("function chunk");
    assert_eq!(chunk.name, "<fn #0>");
    assert_eq!(chunk.constants.len(), 1);
    assert_eq!(chunk.code.len(), 2);
    assert_eq!(program.find_chunk("main"), Some(1));
}

#[test]
fn enforces_the_chunk_limit_before_allocating_program_chunks() {
    let mut record = vec![0; 17]; // Empty scalar metadata tables.
    uleb(1, &mut record); // chunks
    string("main", &mut record);
    uleb(0, &mut record); // arity
    uleb(0, &mut record); // parameters
    record.push(0); // callable identity
    uleb(0, &mut record); // locals
    uleb(0, &mut record); // recur entry
    record.push(0); // no result signature
    uleb(0, &mut record); // constants
    uleb(0, &mut record); // instructions

    let mut artifact = Vec::new();
    encode_header(&mut artifact);
    section(1, &[0, 1, 0], &mut artifact);
    let mut module = Vec::new();
    string("root", &mut module);
    string("", &mut module);
    uleb(record.len(), &mut module);
    module.extend(record);
    section(2, &module, &mut artifact);
    section(0, &[], &mut artifact);

    let limits = Limits {
        chunks_per_module: 0,
        ..Limits::default()
    };
    assert!(matches!(
        decode_envelope(&artifact, limits),
        Err(Error::LimitExceeded {
            context: "chunk count"
        })
    ));
}

/// An artifact whose only chunk is `main`, with `arity` and `locals` as
/// given and `code` as `(opcode, a)` instructions.
fn main_artifact(arity: usize, locals: usize, code: &[(PackedOpcode, usize)]) -> Vec<u8> {
    let mut record = vec![0; 17]; // Empty scalar metadata tables.
    uleb(1, &mut record); // chunks
    string("main", &mut record);
    uleb(arity, &mut record);
    uleb(0, &mut record); // parameters
    record.push(0); // callable identity
    uleb(locals, &mut record);
    uleb(0, &mut record); // recur entry
    record.push(0); // no result signature
    uleb(0, &mut record); // constants
    uleb(code.len(), &mut record);
    for (opcode, a) in code {
        record.push(*opcode as u8);
        uleb(*a, &mut record);
        record.extend([0, 0, 0]); // unused operands, no span
    }
    let mut artifact = Vec::new();
    encode_header(&mut artifact);
    section(1, &[0, 1, 0], &mut artifact);
    let mut module = Vec::new();
    string("root", &mut module);
    string("", &mut module);
    uleb(record.len(), &mut module);
    module.extend(record);
    section(2, &module, &mut artifact);
    section(0, &[], &mut artifact);
    artifact
}

#[test]
fn bounds_arity_and_local_count_before_installing_a_chunk() {
    let code = [(PackedOpcode::Nil, 0), (PackedOpcode::Return, 0)];
    assert!(matches!(
        decode_envelope(&main_artifact(0, usize::MAX, &code), Limits::default()),
        Err(Error::LimitExceeded {
            context: "chunk local count"
        })
    ));
    assert!(matches!(
        decode_envelope(&main_artifact(usize::MAX, 0, &code), Limits::default()),
        Err(Error::LimitExceeded {
            context: "chunk arity"
        })
    ));
    decode_envelope(&main_artifact(0, 1_048_576, &code), Limits::default())
        .expect("a local count at the entry limit decodes");
}

#[test]
fn rejects_backward_and_self_jumps() {
    for (code, target) in [
        (vec![(PackedOpcode::Jump, 0)], 0),
        (
            vec![
                (PackedOpcode::Nil, 0),
                (PackedOpcode::Pop, 0),
                (PackedOpcode::Jump, 1),
            ],
            1,
        ),
    ] {
        let Err(Error::InvalidExecutable(message)) =
            decode_envelope(&main_artifact(0, 0, &code), Limits::default())
        else {
            panic!("a jump to {target} must not verify");
        };
        assert!(
            message.contains(&format!("jumps backward to instruction {target}")),
            "{message}"
        );
    }
}

#[test]
fn enforces_the_table_entry_limit_before_allocating_metadata() {
    let mut artifact = Vec::new();
    encode_header(&mut artifact);
    section(1, &[0, 1, 0], &mut artifact);
    let mut module = Vec::new();
    string("root", &mut module);
    string("", &mut module);
    module.extend([1, 1]); // program length and one binding entry
    section(2, &module, &mut artifact);
    section(0, &[], &mut artifact);

    let limits = Limits {
        entries_per_table: 0,
        ..Limits::default()
    };
    assert!(matches!(
        decode_envelope(&artifact, limits),
        Err(Error::LimitExceeded {
            context: "bindings"
        })
    ));
}

#[test]
fn enforces_host_string_limits_inside_program_records() {
    let mut artifact = Vec::new();
    encode_header(&mut artifact);
    section(1, &[0, 1, 0], &mut artifact);
    let mut module = Vec::new();
    string("root", &mut module);
    string("", &mut module);
    module.extend([2, 1, 5]); // program length, binding count, binding length
    section(2, &module, &mut artifact);
    section(0, &[], &mut artifact);

    let limits = Limits {
        string_bytes: 4,
        ..Limits::default()
    };
    assert!(matches!(
        decode_envelope(&artifact, limits),
        Err(Error::LimitExceeded {
            context: "bindings"
        })
    ));
}

#[test]
fn rejects_invalid_control_flow_before_returning_a_program() {
    let mut record = vec![0; 17]; // Empty scalar metadata tables.
    uleb(1, &mut record); // chunks
    string("main", &mut record);
    uleb(0, &mut record); // arity
    uleb(0, &mut record); // parameters
    record.push(0); // callable identity
    uleb(0, &mut record); // locals
    uleb(0, &mut record); // recur entry
    record.push(0); // no result signature
    uleb(0, &mut record); // constants
    uleb(1, &mut record); // instructions
    record.push(PackedOpcode::Jump as u8);
    record.extend([1, 0, 0, 0]); // missing target, unused operands, no span

    let mut artifact = Vec::new();
    encode_header(&mut artifact);
    section(1, &[0, 1, 0], &mut artifact);
    let mut module = Vec::new();
    string("root", &mut module);
    string("", &mut module);
    uleb(record.len(), &mut module);
    module.extend(record);
    section(2, &module, &mut artifact);
    section(0, &[], &mut artifact);

    assert!(matches!(
        decode_envelope(&artifact, Limits::default()),
        Err(Error::InvalidExecutable(message)) if message.contains("jumps to missing instruction")
    ));
}

#[test]
fn rejects_missing_chunk_callable_identities() {
    let mut record = vec![0; 17]; // Empty scalar metadata tables.
    uleb(1, &mut record); // chunks
    string("main", &mut record);
    uleb(0, &mut record); // arity
    uleb(0, &mut record); // parameters
    record.push(1); // callable identity present
    uleb(0, &mut record); // missing callable identity
    uleb(0, &mut record); // locals
    uleb(0, &mut record); // recur entry
    record.push(0); // no result signature
    uleb(0, &mut record); // constants
    uleb(0, &mut record); // instructions

    let mut artifact = Vec::new();
    encode_header(&mut artifact);
    section(1, &[0, 1, 0], &mut artifact);
    let mut module = Vec::new();
    string("root", &mut module);
    string("", &mut module);
    uleb(record.len(), &mut module);
    module.extend(record);
    section(2, &module, &mut artifact);
    section(0, &[], &mut artifact);

    assert!(matches!(
        decode_envelope(&artifact, Limits::default()),
        Err(Error::InvalidExecutable(message)) if message.contains("missing callable identity")
    ));
}

#[test]
fn rejects_missing_instruction_source_spans() {
    let mut record = vec![0; 17]; // Empty scalar metadata tables.
    uleb(1, &mut record); // chunks
    string("main", &mut record);
    uleb(0, &mut record); // arity
    uleb(0, &mut record); // parameters
    record.push(0); // callable identity
    uleb(0, &mut record); // locals
    uleb(0, &mut record); // recur entry
    record.push(0); // no result signature
    uleb(0, &mut record); // constants
    uleb(2, &mut record); // instructions
    record.push(PackedOpcode::Nil as u8);
    record.extend([0, 0, 0, 1]); // unused operands, missing span index zero
    record.push(PackedOpcode::Return as u8);
    record.extend([0, 0, 0, 0]); // unused operands, no span

    let mut artifact = Vec::new();
    encode_header(&mut artifact);
    section(1, &[0, 1, 0], &mut artifact);
    let mut module = Vec::new();
    string("root", &mut module);
    string("", &mut module);
    uleb(record.len(), &mut module);
    module.extend(record);
    section(2, &module, &mut artifact);
    section(0, &[], &mut artifact);

    assert!(matches!(
        decode_envelope(&artifact, Limits::default()),
        Err(Error::InvalidExecutable(message)) if message.contains("missing source span")
    ));
}

#[test]
fn rejects_programs_without_a_main_entry_chunk() {
    let mut record = vec![0; 17]; // Empty scalar metadata tables.
    uleb(1, &mut record); // chunks
    string("<fn #0>", &mut record);
    uleb(0, &mut record); // arity
    uleb(0, &mut record); // parameters
    record.push(0); // callable identity
    uleb(0, &mut record); // locals
    uleb(0, &mut record); // recur entry
    record.push(0); // no result signature
    uleb(0, &mut record); // constants
    uleb(2, &mut record); // instructions
    record.push(PackedOpcode::Nil as u8);
    record.extend([0, 0, 0, 0]); // unused operands, no span
    record.push(PackedOpcode::Return as u8);
    record.extend([0, 0, 0, 0]); // unused operands, no span

    let mut artifact = Vec::new();
    encode_header(&mut artifact);
    section(1, &[0, 1, 0], &mut artifact);
    let mut module = Vec::new();
    string("root", &mut module);
    string("", &mut module);
    uleb(record.len(), &mut module);
    module.extend(record);
    section(2, &module, &mut artifact);
    section(0, &[], &mut artifact);

    assert!(matches!(
        decode_envelope(&artifact, Limits::default()),
        Err(Error::InvalidExecutable(message)) if message == "program is missing main entry chunk"
    ));
}

#[test]
fn decodes_only_finite_source_literal_values() {
    let mut integer = vec![3];
    uleb(5, &mut integer); // ZigZag -3
    assert_eq!(
        Reader::new(&integer).value("value").unwrap(),
        Value::Int(-3)
    );

    let mut non_finite = vec![4];
    non_finite.extend(f64::NAN.to_le_bytes());
    assert!(matches!(
        Reader::new(&non_finite).value("value"),
        Err(Error::UnsupportedValue(_))
    ));
}

#[test]
fn reports_invalid_utf8_with_its_own_error_category() {
    assert_eq!(
        Reader::new(&[1, 0xff]).string("module key"),
        Err(Error::InvalidUtf8 {
            context: "module key"
        })
    );
}
