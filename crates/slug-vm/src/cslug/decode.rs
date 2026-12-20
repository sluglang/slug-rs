//! Decoding an artifact: its envelope and graph, and each module's
//! program, validated before it is returned.

use super::reader::Reader;
use super::{Artifact, Error, HEADER_LENGTH, Header, ImportEdge, Limits, Module};
use crate::bytecode::CallArgumentsId;
use crate::{
    CallableIdentity, Capture, Entrypoint, EntrypointArguments, ForeignResourceSignature,
    ModuleDeclaration, ModuleTag, Program, SchemaField, SchemaFields, SourceSpan,
};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// Decodes a bounded closed program graph from version-1 `.cslug` bytes.
///
/// # Errors
///
/// Returns a checked error for malformed, incompatible, unsupported, or
/// executable-invalid artifacts. No partial graph is returned.
pub fn decode(bytes: &[u8], limits: Limits) -> Result<Artifact, Error> {
    let envelope = decode_envelope(bytes, limits)?;
    Ok(Artifact {
        root: envelope.root,
        modules: envelope
            .modules
            .into_iter()
            .map(|module| Module {
                key: module.key,
                name: module.name,
                program: module.program,
            })
            .collect(),
        imports: envelope.imports,
    })
}

#[derive(Debug)]
pub(crate) struct Envelope {
    pub(crate) root: usize,
    pub(crate) modules: Vec<ModuleRecord>,
    pub(crate) imports: Vec<ImportEdge>,
}

#[derive(Debug)]
pub(crate) struct ModuleRecord {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) program: Program,
}

/// Validates the `.cslug` header and closed-graph envelope without decoding
/// program records.
///
/// # Errors
///
/// Returns a checked error for malformed, noncanonical, oversized, or invalid
/// graph-envelope input.
pub fn validate_envelope(bytes: &[u8], limits: Limits) -> Result<(), Error> {
    let _ = decode_envelope(bytes, limits)?;
    Ok(())
}

pub(crate) fn decode_envelope(bytes: &[u8], limits: Limits) -> Result<Envelope, Error> {
    if bytes.len() > limits.artifact_bytes {
        return Err(Error::LimitExceeded {
            context: "artifact bytes",
        });
    }
    Header::decode(bytes)?;
    let mut reader = Reader::new(&bytes[HEADER_LENGTH..]);
    let graph = read_section(&mut reader, 1, limits.section_bytes, "graph section")?;
    let mut graph_reader = Reader::with_limits(graph, usize::MAX, limits.string_bytes);
    let root = graph_reader.usize("root module index")?;
    let module_count = graph_reader.usize("module count")?;
    let import_count = graph_reader.usize("import count")?;
    if module_count > limits.modules {
        return Err(Error::LimitExceeded {
            context: "module count",
        });
    }
    if import_count > limits.imports {
        return Err(Error::LimitExceeded {
            context: "import count",
        });
    }
    let mut imports = Vec::with_capacity(import_count);
    for _ in 0..import_count {
        imports.push(ImportEdge {
            importer: graph_reader.usize("importer module index")?,
            name: graph_reader.string("import name")?,
            target: graph_reader.usize("import target module index")?,
        });
    }
    graph_reader.finish("graph section")?;
    if module_count == 0 || root >= module_count {
        return Err(Error::InvalidReference("root module index".into()));
    }
    for edge in &imports {
        if edge.importer >= module_count || edge.target >= module_count {
            return Err(Error::InvalidReference("import module index".into()));
        }
    }
    for pair in imports.windows(2) {
        let previous = &pair[0];
        let current = &pair[1];
        if previous.importer == current.importer && previous.name == current.name {
            return Err(Error::InvalidReference("duplicate import edge".into()));
        }
        if (previous.importer, &previous.name, previous.target)
            >= (current.importer, &current.name, current.target)
        {
            return Err(Error::InvalidReference(
                "import edges are not strictly sorted".into(),
            ));
        }
    }
    let mut modules = Vec::with_capacity(module_count);
    for _ in 0..module_count {
        let payload = read_section(&mut reader, 2, limits.section_bytes, "module section")?;
        modules.push(decode_module(payload, limits)?);
    }
    let end = read_section(&mut reader, 0, 0, "end section")?;
    if !end.is_empty() {
        return Err(Error::InvalidStructure("end section is not empty".into()));
    }
    reader.finish("artifact")?;
    for pair in modules.windows(2) {
        if pair[0].key >= pair[1].key {
            return Err(Error::InvalidReference(
                "module keys are not strictly sorted".into(),
            ));
        }
    }
    Ok(Envelope {
        root,
        modules,
        imports,
    })
}

pub(super) fn decode_module(bytes: &[u8], limits: Limits) -> Result<ModuleRecord, Error> {
    let mut reader = Reader::with_limits(bytes, usize::MAX, limits.string_bytes);
    let key = reader.string("module key")?;
    let name = reader.string("module name")?;
    let program_length = reader.usize("program length")?;
    if program_length > limits.section_bytes {
        return Err(Error::LimitExceeded {
            context: "program length",
        });
    }
    let mut program = decode_scalar_program(
        reader.bytes(program_length, "program record")?,
        limits.chunks_per_module,
        limits.entries_per_table,
        limits.string_bytes,
    )?;
    reader.finish("module section")?;
    program.set_module_name(name.clone());
    program.set_module_key(key.clone());
    Ok(ModuleRecord { key, name, program })
}

#[allow(clippy::too_many_lines)]
pub(super) fn decode_scalar_program(
    bytes: &[u8],
    max_chunks: usize,
    max_entries: usize,
    max_string_bytes: usize,
) -> Result<Program, Error> {
    let mut reader = Reader::with_limits(bytes, max_entries, max_string_bytes);
    let bindings = reader.strings("bindings")?;
    let exports = reader.strings("exports")?;
    let count = reader.count("declaration count")?;
    let mut pending = Vec::with_capacity(count);
    for _ in 0..count {
        pending.push(decode_declaration(&mut reader)?);
    }
    let identities = reader
        .strings("callable identities")?
        .into_iter()
        .map(CallableIdentity::new)
        .collect::<Vec<_>>();
    let declarations = pending
        .into_iter()
        .map(|declaration| declaration.finish(&identities))
        .collect::<Result<Vec<_>, _>>()?;
    let entrypoint = match reader.byte("entrypoint")? {
        0 => None,
        1 => {
            let arguments = match reader.byte("entrypoint arguments")? {
                0 => EntrypointArguments::None,
                1 => EntrypointArguments::List,
                2 => EntrypointArguments::Map,
                _ => return Err(Error::InvalidStructure("entrypoint arguments".into())),
            };
            let callable_identity = reader.usize("entrypoint callable identity")?;
            if callable_identity >= identities.len() {
                return Err(Error::InvalidReference(
                    "entrypoint callable identity".into(),
                ));
            }
            Some(Entrypoint::new(arguments, callable_identity))
        }
        _ => return Err(Error::InvalidStructure("entrypoint presence".into())),
    };
    let sources = reader
        .strings("source paths")?
        .into_iter()
        .map(Arc::from)
        .collect::<Vec<Arc<str>>>();
    let span_count = reader.count("source span count")?;
    let mut spans = Vec::with_capacity(span_count);
    for _ in 0..span_count {
        let source = reader.usize("source span path")?;
        let path = sources
            .get(source)
            .cloned()
            .ok_or_else(|| Error::InvalidReference("source span path".into()))?;
        spans.push(SourceSpan {
            path,
            line: reader.u32("source span line")?,
            column: reader.u32("source span column")?,
        });
    }
    let global_names = reader.strings("global names")?;
    let capture_list_count = reader.count("capture list count")?;
    let mut capture_lists = Vec::with_capacity(capture_list_count);
    for _ in 0..capture_list_count {
        let capture_count = reader.count("capture count")?;
        let mut captures = Vec::with_capacity(capture_count);
        for _ in 0..capture_count {
            captures.push(match reader.byte("capture kind")? {
                0 => Capture::Local(reader.usize("capture local slot")?),
                1 => Capture::Capture(reader.usize("capture enclosing slot")?),
                _ => return Err(Error::InvalidStructure("capture kind".into())),
            });
        }
        capture_lists.push(captures);
    }
    let schema_field_list_count = reader.count("schema field list count")?;
    let mut schema_fields = Vec::with_capacity(schema_field_list_count);
    for _ in 0..schema_field_list_count {
        let case = match reader.byte("schema case")? {
            0 => None,
            1 => Some(reader.string("schema case name")?),
            _ => return Err(Error::InvalidStructure("schema case".into())),
        };
        let count = reader.count("schema field count")?;
        let mut fields = Vec::with_capacity(count);
        for _ in 0..count {
            let name = reader.string("schema field name")?;
            let has_default = reader.bool("schema field default")?;
            let check = match reader.byte("schema field check")? {
                0 => None,
                1 => Some((
                    u32::try_from(reader.usize("schema field kinds")?)
                        .map_err(|_| Error::InvalidStructure("schema field kinds".into()))?,
                    reader.string("schema field type")?,
                )),
                _ => return Err(Error::InvalidStructure("schema field check".into())),
            };
            fields.push(SchemaField {
                name,
                has_default,
                check,
            });
        }
        schema_fields.push(SchemaFields { case, fields });
    }
    let struct_fields = reader.strings_lists("struct field lists")?;
    let match_pattern_count = reader.count("match pattern count")?;
    let mut match_patterns = Vec::with_capacity(match_pattern_count);
    for _ in 0..match_pattern_count {
        match_patterns.push(reader.match_pattern(0)?);
    }
    let interpolations = reader.strings_lists("interpolation lists")?;
    let list_spreads = reader.bool_lists("list spread lists")?;
    let call_arguments = reader.call_argument_lists()?;
    let selected_call_count = reader.count("selected call count")?;
    let mut selected_calls = Vec::with_capacity(selected_call_count);
    for _ in 0..selected_call_count {
        let arguments = reader.usize("selected call arguments")?;
        if arguments >= call_arguments.len() {
            return Err(Error::InvalidReference("selected call arguments".into()));
        }
        selected_calls.push((
            CallArgumentsId::new(
                u32::try_from(arguments)
                    .map_err(|_| Error::InvalidReference("selected call arguments".into()))?,
            ),
            reader.usize("selected call identity")?,
        ));
    }
    let select_cases = reader.select_case_lists()?;
    let chunk_count = reader.count("chunk count")?;
    if chunk_count > max_chunks {
        return Err(Error::LimitExceeded {
            context: "chunk count",
        });
    }
    let mut chunks = Vec::with_capacity(chunk_count);
    for _ in 0..chunk_count {
        chunks.push(reader.chunk()?);
    }
    reader.finish("scalar program record")?;
    let mut program = Program::from_cslug_scalar_metadata(
        bindings,
        exports,
        declarations,
        entrypoint,
        identities,
        sources,
        spans,
        global_names,
        capture_lists,
        schema_fields,
        struct_fields,
        match_patterns,
        interpolations,
        list_spreads,
        call_arguments,
        selected_calls,
        select_cases,
    );
    program.set_cslug_chunks(chunks);
    let entry = program
        .find_chunk("main")
        .ok_or_else(|| Error::InvalidExecutable("program is missing main entry chunk".into()))?;
    program.validate(entry).map_err(Error::InvalidExecutable)?;
    program.mark_cslug_local_reads();
    Ok(program)
}

pub(super) struct PendingDeclaration {
    pub(super) declaration: ModuleDeclaration,
    pub(super) foreign_identity: Option<usize>,
}

impl PendingDeclaration {
    pub(super) fn finish(
        mut self,
        identities: &[CallableIdentity],
    ) -> Result<ModuleDeclaration, Error> {
        if let Some(index) = self.foreign_identity {
            self.declaration.foreign_callable_identity = Some(
                identities
                    .get(index)
                    .cloned()
                    .ok_or_else(|| Error::InvalidReference("foreign callable identity".into()))?,
            );
        }
        Ok(self.declaration)
    }
}

pub(super) fn decode_declaration(reader: &mut Reader<'_>) -> Result<PendingDeclaration, Error> {
    let bindings = reader.strings("declaration bindings")?;
    let (mutable, task) = match reader.byte("declaration mutable")? {
        0 => (false, false),
        1 => (true, false),
        2 => (true, true),
        _ => {
            return Err(Error::InvalidStructure(
                "invalid declaration mutability".into(),
            ));
        }
    };
    let exported = reader.bool("declaration exported")?;
    let foreign = reader.bool("declaration foreign")?;
    let (foreign_arity, foreign_identity) = if foreign {
        let minimum = reader.usize("foreign minimum arity")?;
        let maximum = match reader.byte("foreign maximum arity")? {
            0 => None,
            1 => Some(reader.usize("foreign maximum arity")?),
            _ => return Err(Error::InvalidStructure("foreign maximum arity".into())),
        };
        if maximum.is_some_and(|maximum| maximum < minimum) {
            return Err(Error::InvalidStructure("foreign arity range".into()));
        }
        (
            Some((minimum, maximum)),
            Some(reader.usize("foreign callable identity")?),
        )
    } else {
        (None, None)
    };
    let resource_type = reader.optional_string("resource type")?;
    let foreign_resource_signature = match reader.byte("foreign resource signature")? {
        0 => None,
        1 => Some(decode_resource_signature(reader)?),
        _ => return Err(Error::InvalidStructure("foreign resource signature".into())),
    };
    let documentation = reader.optional_string("declaration documentation")?;
    let tag_count = reader.count("declaration tag count")?;
    let mut tags = Vec::with_capacity(tag_count);
    for _ in 0..tag_count {
        // Tag expressions execute during module initialization. Persist only
        // their static name; argument values begin empty in a fresh VM.
        tags.push(ModuleTag {
            name: reader.string("declaration tag name")?,
            arguments: Vec::new(),
        });
    }
    Ok(PendingDeclaration {
        declaration: ModuleDeclaration {
            bindings,
            mutable,
            task,
            exported,
            foreign,
            foreign_arity,
            resource_type,
            foreign_callable_identity: None,
            foreign_resource_signature,
            documentation,
            tags,
        },
        foreign_identity,
    })
}

pub(super) fn decode_resource_signature(
    reader: &mut Reader<'_>,
) -> Result<ForeignResourceSignature, Error> {
    let count = reader.count("foreign resource parameter count")?;
    let mut parameters = Vec::with_capacity(count);
    for _ in 0..count {
        parameters.push(decode_resource_identity(reader)?);
    }
    let result = decode_resource_identity(reader)?;
    let signature = ForeignResourceSignature::new(parameters, result);
    let mut signature = match reader.byte("foreign result kinds")? {
        0 => signature,
        1 => {
            let kinds = u32::try_from(reader.usize("foreign result kinds")?)
                .map_err(|_| Error::InvalidStructure("foreign result kinds".into()))?;
            let expected = reader.string("foreign result type")?;
            signature.with_result_kinds(kinds, expected)
        }
        2 => {
            let constraint = reader.match_type(0)?;
            let expected = reader.string("foreign result type")?;
            signature.with_result_type(constraint, expected)
        }
        _ => return Err(Error::InvalidStructure("foreign result kinds".into())),
    };
    let sends = reader.count("foreign send types")?;
    for index in 0..sends {
        match reader.byte("foreign send type")? {
            0 => {}
            1 => signature = signature.with_send_type(index, reader.match_type(0)?),
            _ => return Err(Error::InvalidStructure("foreign send type".into())),
        }
    }
    Ok(signature)
}

pub(super) fn decode_resource_identity(
    reader: &mut Reader<'_>,
) -> Result<Option<(Option<String>, String)>, Error> {
    match reader.byte("foreign resource identity")? {
        0 => Ok(None),
        1 => Ok(Some((
            reader.optional_string("foreign resource module")?,
            reader.string("foreign resource name")?,
        ))),
        _ => Err(Error::InvalidStructure("foreign resource identity".into())),
    }
}

pub(super) fn read_section<'a>(
    reader: &mut Reader<'a>,
    expected_kind: u8,
    max_payload: usize,
    context: &'static str,
) -> Result<&'a [u8], Error> {
    let kind = reader.byte(context)?;
    if kind != expected_kind {
        return Err(Error::InvalidStructure(format!("expected {context}")));
    }
    let length = reader.usize(context)?;
    if length > max_payload {
        return Err(Error::LimitExceeded { context });
    }
    reader.bytes(length, context)
}
