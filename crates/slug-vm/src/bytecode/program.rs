use alloc::{string::String, sync::Arc, vec::Vec};
use core::mem;

use crate::{CallableIdentity, platform::HashMap};

use super::{
    chunk::{Chunk, CompiledChunk, PackedInstruction, PackedOpcode},
    liveness::{self, MOVE_LOCAL_OPERAND},
    metadata::{
        CallArgumentsId, Capture, CaptureListId, Constant, GlobalNameId, InterpolationId,
        ListSpreadId, MatchMapKey, MatchPattern, MatchPatternId, MatchRest, MatchType,
        ModuleDeclaration, ParameterSignature, SchemaField, SchemaFieldsId, SelectCase,
        SelectCasesId, SelectedCallId, SourceId, SourceSpan, SpanId, StructFieldsId,
    },
    op::{BinaryOperator, CallArgumentKind, DeferMode, GlobalUpdate, Instruction, Op, ReadSource},
};

/// What verification tracks at an instruction: the operand-stack height and
/// lexical scope depth on entry.
#[derive(Clone, Copy)]
struct VerificationState {
    height: usize,
    scope_depth: usize,
}

/// A chunk as verification sees it; see [`Program::verified_chunk`].
#[cfg(feature = "native-hooks")]
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct VerifiedChunk {
    pub name: String,
    pub arity: usize,
    /// Local slots, parameters first.
    pub locals: usize,
    /// Operand-stack values below the chunk's own at its first instruction.
    pub initial_height: usize,
    /// Whether a call or `recur` with exactly `arity` positional arguments
    /// binds them straight into the parameters: no parameter is variadic.
    pub exact_positional: bool,
    /// Where a `recur` passing every parameter positionally re-enters, past
    /// the entry checks: the first instruction when `None`.
    pub recur_entry: Option<usize>,
    pub constants: Vec<Constant>,
    pub instructions: Vec<VerifiedInstruction>,
}

/// One instruction of a [`VerifiedChunk`].
#[cfg(feature = "native-hooks")]
#[doc(hidden)]
#[derive(Clone, Debug)]
pub struct VerifiedInstruction {
    pub op: Op,
    pub span: Option<SpanId>,
    /// Operand-stack height on entry: the lowest any path brings. `None`
    /// when no path reaches the instruction.
    pub height: Option<usize>,
    /// Values the instruction pops, and pushes on its fall-through path.
    pub pops: usize,
    pub pushes: usize,
    /// Where control goes next, each with the stack height it brings.
    pub successors: Vec<(usize, usize)>,
    /// The instruction is a `recur`, which restarts at instruction 0.
    pub recurs: bool,
}

/// All code available to a VM invocation.
#[derive(Clone, Debug, Default)]
pub struct Program {
    chunks: Vec<CompiledChunk>,
    names: HashMap<String, usize>,
    bindings: Vec<String>,
    declarations: Vec<ModuleDeclaration>,
    exports: Vec<String>,
    entrypoint: Option<Entrypoint>,
    module_name: String,
    module_key: Option<String>,
    callable_identities: Vec<CallableIdentity>,
    sources: Vec<Arc<str>>,
    source_ids: HashMap<Arc<str>, SourceId>,
    spans: Vec<SourceSpan>,
    span_ids: HashMap<SourceSpan, SpanId>,
    global_names: Vec<String>,
    capture_lists: Vec<Vec<Capture>>,
    schema_fields: Vec<Vec<SchemaField>>,
    struct_fields: Vec<Vec<String>>,
    match_patterns: Vec<MatchPattern>,
    interpolations: Vec<Vec<String>>,
    list_spreads: Vec<Vec<bool>>,
    call_arguments: Vec<Vec<CallArgumentKind>>,
    selected_calls: Vec<(CallArgumentsId, usize)>,
    select_cases: Vec<Vec<SelectCase>>,
}

/// Argument value supplied to a validated program entrypoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[doc(hidden)]
pub enum EntrypointArguments {
    None,
    List,
    Map,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[doc(hidden)]
pub struct Entrypoint {
    pub(crate) arguments: EntrypointArguments,
    pub(crate) callable_identity: usize,
}

impl Entrypoint {
    #[doc(hidden)]
    #[must_use]
    pub const fn new(arguments: EntrypointArguments, callable_identity: usize) -> Self {
        Self {
            arguments,
            callable_identity,
        }
    }

    #[allow(dead_code)] // Consumed by the in-progress `.cslug` encoder.
    pub(crate) const fn cslug_parts(self) -> (EntrypointArguments, usize) {
        (self.arguments, self.callable_identity)
    }
}

/// Layout measurements for private bytecode metadata.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BytecodeLayoutMetrics {
    pub program_inline_bytes: usize,
    pub instructions: usize,
    pub instruction_bytes: usize,
    pub instruction_size_bytes: usize,
    pub chunk_storage_bytes: usize,
    pub constant_pool_slots: usize,
    pub constant_pool_capacity_bytes: usize,
    pub descriptor_capacity_bytes: usize,
    pub metadata_pool_slots: usize,
    pub metadata_pool_capacity_bytes: usize,
    pub source_table_capacity_bytes: usize,
    pub largest_chunk_instructions: usize,
    pub largest_constant_pool: usize,
    pub largest_local_frame: usize,
    pub largest_metadata_pool: usize,
    pub span_table_entries: usize,
    pub inline_span_bytes: usize,
    pub compressed_span_map_bytes: usize,
}

impl Program {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Rebuilds the scalar metadata decoded from a `.cslug` program record.
    ///
    /// This is crate-internal codec plumbing, not a stable bytecode builder.
    #[allow(clippy::cast_possible_truncation, clippy::too_many_arguments)]
    pub(crate) fn from_cslug_scalar_metadata(
        bindings: Vec<String>,
        exports: Vec<String>,
        declarations: Vec<ModuleDeclaration>,
        entrypoint: Option<Entrypoint>,
        callable_identities: Vec<CallableIdentity>,
        sources: Vec<Arc<str>>,
        spans: Vec<SourceSpan>,
        global_names: Vec<String>,
        capture_lists: Vec<Vec<Capture>>,
        schema_fields: Vec<Vec<SchemaField>>,
        struct_fields: Vec<Vec<String>>,
        match_patterns: Vec<MatchPattern>,
        interpolations: Vec<Vec<String>>,
        list_spreads: Vec<Vec<bool>>,
        call_arguments: Vec<Vec<CallArgumentKind>>,
        selected_calls: Vec<(CallArgumentsId, usize)>,
        select_cases: Vec<Vec<SelectCase>>,
    ) -> Self {
        let source_ids = sources
            .iter()
            .enumerate()
            .map(|(index, source)| (source.clone(), SourceId(index as u32)))
            .collect();
        let span_ids = spans
            .iter()
            .cloned()
            .enumerate()
            .map(|(index, span)| (span, SpanId(index as u32)))
            .collect();
        Self {
            bindings,
            declarations,
            exports,
            entrypoint,
            callable_identities,
            sources,
            source_ids,
            spans,
            span_ids,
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
            ..Self::default()
        }
    }

    /// Installs chunks decoded from a `.cslug` program record. Their local
    /// reads are marked by [`Self::mark_cslug_local_reads`] once the program
    /// has been validated.
    pub(crate) fn set_cslug_chunks(&mut self, chunks: Vec<CompiledChunk>) {
        self.names = chunks
            .iter()
            .enumerate()
            .map(|(index, chunk)| (chunk.name.clone(), index))
            .collect();
        self.chunks = chunks;
    }

    /// Makes equal string constants share one allocation, across every chunk,
    /// so a map key built from one constant and a lookup by another usually
    /// compare by pointer.
    pub(crate) fn share_string_constants(&mut self) {
        let mut shared: HashMap<String, crate::Value> = HashMap::new();
        for chunk in &mut self.chunks {
            for constant in &mut chunk.constants {
                if let Constant::Value(value @ crate::Value::Str(_)) = constant {
                    let crate::Value::Str(text) = &*value else {
                        unreachable!()
                    };
                    if let Some(existing) = shared.get(text.as_ref()) {
                        *value = existing.clone();
                    } else {
                        shared.insert(String::from(text.as_ref()), value.clone());
                    }
                }
            }
        }
    }

    pub(crate) fn contains_non_finite_number(&self) -> bool {
        self.chunks.iter().any(|chunk| {
            chunk.constants.iter().any(|constant| match constant {
                Constant::Value(value) => value.contains_non_finite_number(),
                Constant::Function(_) => false,
            })
        })
    }

    #[allow(dead_code)] // Consumed by the in-progress `.cslug` encoder.
    pub(crate) fn cslug_chunks(&self) -> &[CompiledChunk] {
        &self.chunks
    }

    #[allow(dead_code)] // Consumed by the in-progress `.cslug` encoder.
    pub(crate) fn cslug_callable_identities(&self) -> &[CallableIdentity] {
        &self.callable_identities
    }

    #[allow(clippy::type_complexity)]
    pub(crate) fn cslug_metadata(
        &self,
    ) -> (
        &[Arc<str>],
        &[SourceSpan],
        &[String],
        &[Vec<Capture>],
        &[Vec<SchemaField>],
        &[Vec<String>],
        &[MatchPattern],
        &[Vec<String>],
        &[Vec<bool>],
        &[Vec<CallArgumentKind>],
        &[(CallArgumentsId, usize)],
        &[Vec<SelectCase>],
    ) {
        (
            &self.sources,
            &self.spans,
            &self.global_names,
            &self.capture_lists,
            &self.schema_fields,
            &self.struct_fields,
            &self.match_patterns,
            &self.interpolations,
            &self.list_spreads,
            &self.call_arguments,
            &self.selected_calls,
            &self.select_cases,
        )
    }

    pub fn add_chunk(&mut self, mut chunk: Chunk) -> usize {
        let invalid_instructions = chunk
            .code
            .iter()
            .enumerate()
            .filter_map(|(index, instruction)| {
                Self::builder_limit_error(&instruction.op).map(|error| (index, error))
            })
            .collect();
        let span_remap = chunk
            .spans
            .drain(..)
            .map(|span| self.intern_span(span))
            .collect::<Vec<_>>();
        for instruction in &mut chunk.code {
            if let Some(span) = instruction.span {
                instruction.span = span_remap.get(span.index()).copied().or(Some(span));
            }
            self.pool_instruction_metadata(&mut instruction.op);
        }
        let mut code: Vec<_> = chunk.code.iter().map(Self::pack_instruction).collect();
        liveness::mark_last_local_reads(&mut code, chunk.locals, &self.capture_lists);
        let compiled = CompiledChunk {
            name: chunk.name.clone(),
            arity: chunk.arity,
            parameters: chunk.parameters.clone(),
            binds_full_positional_calls: !chunk
                .parameters
                .iter()
                .any(|parameter| parameter.variadic),
            plain_defaults: super::chunk::plain_defaults(
                &code,
                &chunk.constants,
                chunk.arity,
                !chunk.parameters.iter().any(|parameter| parameter.variadic),
            ),
            callable_identity: chunk.callable_identity,
            locals: chunk.locals,
            recur_entry: chunk.recur_entry.unwrap_or(0),
            constants: chunk.constants.clone(),
            index_hints: super::chunk::index_hints(chunk.constants.len()),
            #[cfg(feature = "native-hooks")]
            native: crate::tiering::NativeSlot::new(),
            code,
            invalid_instructions,
            captures: chunk.captures.clone(),
        };
        let index = self.chunks.len();
        self.names.insert(compiled.name.clone(), index);
        self.chunks.push(compiled);
        index
    }

    fn builder_limit_error(op: &Op) -> Option<String> {
        match op {
            Op::Call(count) if count.checked_add(1).is_none() => {
                Some("call argument count is too large".into())
            }
            Op::TryMatch {
                bindings, operands, ..
            } if operands.checked_add(1).is_none() || bindings.checked_add(1).is_none() => {
                Some("match stack count is too large".into())
            }
            Op::MatchCase { operands, .. } | Op::MatchLocals { operands, .. }
                if operands.checked_add(1).is_none() =>
            {
                Some("match stack count is too large".into())
            }
            _ => None,
        }
    }

    #[must_use]
    #[doc(hidden)]
    pub fn chunk(&self, index: usize) -> Option<&CompiledChunk> {
        self.chunks.get(index)
    }

    #[must_use]
    pub fn find_chunk(&self, name: &str) -> Option<usize> {
        self.names.get(name).copied()
    }

    #[must_use]
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// Number of interned source paths used by private bytecode metadata.
    #[must_use]
    pub fn source_count(&self) -> usize {
        self.sources.len()
    }

    /// Number of interned source spans used by private bytecode metadata.
    #[must_use]
    pub fn span_count(&self) -> usize {
        self.spans.len()
    }

    /// Returns deterministic layout measurements for private bytecode metadata.
    #[must_use]
    pub fn layout_metrics(&self) -> BytecodeLayoutMetrics {
        let instructions = self.chunks.iter().map(|chunk| chunk.code.len()).sum();
        let (chunk_storage_bytes, constant_pool_slots, constant_pool_capacity_bytes) =
            self.chunk_layout_metrics();
        let (metadata_pool_slots, metadata_pool_capacity_bytes) = self.metadata_pool_metrics();
        let largest_metadata_pool = self.largest_metadata_pool();
        let span_runs = self.span_runs();
        let source_table_capacity_bytes = self.source_table_capacity_bytes();
        let descriptor_capacity_bytes = Self::descriptor_capacity_bytes();
        let (largest_chunk_instructions, largest_constant_pool, largest_local_frame) =
            self.largest_chunk_metrics();
        BytecodeLayoutMetrics {
            program_inline_bytes: mem::size_of::<Self>(),
            instructions,
            instruction_bytes: instructions * mem::size_of::<PackedInstruction>(),
            instruction_size_bytes: mem::size_of::<PackedInstruction>(),
            chunk_storage_bytes,
            constant_pool_slots,
            constant_pool_capacity_bytes,
            descriptor_capacity_bytes,
            metadata_pool_slots,
            metadata_pool_capacity_bytes,
            source_table_capacity_bytes,
            largest_chunk_instructions,
            largest_constant_pool,
            largest_local_frame,
            largest_metadata_pool,
            span_table_entries: self.spans.len(),
            inline_span_bytes: instructions * mem::size_of::<Option<SpanId>>(),
            compressed_span_map_bytes: span_runs * (mem::size_of::<u32>() * 2),
        }
    }

    fn chunk_layout_metrics(&self) -> (usize, usize, usize) {
        self.chunks.iter().fold((0, 0, 0), |totals, chunk| {
            (
                totals.0
                    + chunk.code.capacity() * mem::size_of::<PackedInstruction>()
                    + chunk.constants.capacity() * mem::size_of::<Constant>()
                    + chunk.parameters.capacity() * mem::size_of::<ParameterSignature>()
                    + chunk.name.capacity(),
                totals.1 + chunk.constants.len(),
                totals.2 + chunk.constants.capacity() * mem::size_of::<Constant>(),
            )
        })
    }

    const fn descriptor_capacity_bytes() -> usize {
        0
    }

    fn metadata_pool_metrics(&self) -> (usize, usize) {
        let slots = self.callable_identities.len()
            + self.global_names.len()
            + self.capture_lists.len()
            + self.schema_fields.len()
            + self.struct_fields.len()
            + self.match_patterns.len()
            + self.interpolations.len()
            + self.list_spreads.len()
            + self.call_arguments.len()
            + self.selected_calls.len()
            + self.select_cases.len();
        let capacity_bytes = self.callable_identities.capacity()
            * mem::size_of::<CallableIdentity>()
            + self.global_names.capacity() * mem::size_of::<String>()
            + self.capture_lists.capacity() * mem::size_of::<Vec<Capture>>()
            + self.schema_fields.capacity() * mem::size_of::<Vec<SchemaField>>()
            + self.struct_fields.capacity() * mem::size_of::<Vec<String>>()
            + self.match_patterns.capacity() * mem::size_of::<MatchPattern>()
            + self.interpolations.capacity() * mem::size_of::<Vec<String>>()
            + self.list_spreads.capacity() * mem::size_of::<Vec<bool>>()
            + self.call_arguments.capacity() * mem::size_of::<Vec<CallArgumentKind>>()
            + self.selected_calls.capacity() * mem::size_of::<(CallArgumentsId, usize)>()
            + self.select_cases.capacity() * mem::size_of::<Vec<SelectCase>>();
        (slots, capacity_bytes)
    }

    fn source_table_capacity_bytes(&self) -> usize {
        self.sources.capacity() * mem::size_of::<Arc<str>>()
            + self.spans.capacity() * mem::size_of::<SourceSpan>()
    }

    fn largest_chunk_metrics(&self) -> (usize, usize, usize) {
        self.chunks.iter().fold((0, 0, 0), |largest, chunk| {
            (
                largest.0.max(chunk.code.len()),
                largest.1.max(chunk.constants.len()),
                largest.2.max(chunk.locals),
            )
        })
    }

    fn largest_metadata_pool(&self) -> usize {
        [
            self.callable_identities.len(),
            self.global_names.len(),
            self.capture_lists.len(),
            self.schema_fields.len(),
            self.struct_fields.len(),
            self.match_patterns.len(),
            self.interpolations.len(),
            self.list_spreads.len(),
            self.call_arguments.len(),
            self.selected_calls.len(),
            self.select_cases.len(),
        ]
        .into_iter()
        .max()
        .unwrap_or_default()
    }

    fn span_runs(&self) -> usize {
        self.chunks
            .iter()
            .map(|chunk| {
                let mut runs = 0usize;
                let mut previous = None;
                for instruction in &chunk.code {
                    if instruction.span != previous {
                        runs += 1;
                        previous = instruction.span;
                    }
                }
                runs
            })
            .sum()
    }

    fn intern_span(&mut self, span: SourceSpan) -> SpanId {
        let source = self.intern_source(span.path);
        let span = SourceSpan {
            path: self.sources[source.index()].clone(),
            line: span.line,
            column: span.column,
        };
        if let Some(id) = self.span_ids.get(&span) {
            return *id;
        }
        let id = SpanId(
            u32::try_from(self.spans.len()).expect("private program has too many source spans"),
        );
        self.spans.push(span.clone());
        self.span_ids.insert(span, id);
        id
    }

    fn intern_source(&mut self, path: Arc<str>) -> SourceId {
        if let Some(id) = self.source_ids.get(&path) {
            return *id;
        }
        let id = SourceId(
            u32::try_from(self.sources.len()).expect("private program has too many source paths"),
        );
        self.sources.push(path.clone());
        self.source_ids.insert(path, id);
        id
    }

    pub(crate) fn span(&self, id: SpanId) -> Option<&SourceSpan> {
        self.spans.get(id.index())
    }

    pub(crate) fn global_name_count(&self) -> usize {
        self.global_names.len()
    }

    pub(crate) fn global_name(&self, id: GlobalNameId) -> Option<&str> {
        self.global_names.get(id.index()).map(String::as_str)
    }

    /// A `MakeClosure`'s capture list, for the native tier's lift.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn captures(&self, id: CaptureListId) -> Option<&[Capture]> {
        self.capture_list(id)
    }

    pub(crate) fn capture_list(&self, id: CaptureListId) -> Option<&[Capture]> {
        self.capture_lists.get(id.index()).map(Vec::as_slice)
    }

    pub(crate) fn schema_fields(&self, id: SchemaFieldsId) -> Option<&[SchemaField]> {
        self.schema_fields.get(id.index()).map(Vec::as_slice)
    }

    pub(crate) fn struct_fields(&self, id: StructFieldsId) -> Option<&[String]> {
        self.struct_fields.get(id.index()).map(Vec::as_slice)
    }

    pub(crate) fn match_pattern(&self, id: MatchPatternId) -> Option<&MatchPattern> {
        self.match_patterns.get(id.index())
    }

    pub(crate) fn interpolation(&self, id: InterpolationId) -> Option<&[String]> {
        self.interpolations.get(id.index()).map(Vec::as_slice)
    }
    pub(crate) fn list_spread(&self, id: ListSpreadId) -> Option<&[bool]> {
        self.list_spreads.get(id.index()).map(Vec::as_slice)
    }
    pub(crate) fn call_arguments(&self, id: CallArgumentsId) -> Option<&[CallArgumentKind]> {
        self.call_arguments.get(id.index()).map(Vec::as_slice)
    }

    /// The kinds of a pooled call's arguments, for the native tier.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_call_arguments(&self, id: CallArgumentsId) -> Option<&[CallArgumentKind]> {
        self.call_arguments(id)
    }
    pub(crate) fn selected_call(&self, id: SelectedCallId) -> Option<(CallArgumentsId, usize)> {
        self.selected_calls.get(id.index()).copied()
    }
    pub(crate) fn select_cases(&self, id: SelectCasesId) -> Option<&[SelectCase]> {
        self.select_cases.get(id.index()).map(Vec::as_slice)
    }

    #[allow(clippy::too_many_lines)]
    fn pool_instruction_metadata(&mut self, op: &mut Op) {
        if let Op::ReadIndex { source } | Op::ReadIndexConstant { source, .. } = op
            && let ReadSource::Global(name) = source
        {
            *source = ReadSource::GlobalPooled(self.intern_global_name(mem::take(name)));
            return;
        }
        let pooled = match op {
            Op::GetGlobal(name) => Some(Op::GetGlobalPooled(
                self.intern_global_name(mem::take(name)),
            )),
            Op::DefineGlobal(name) => Some(Op::DefineGlobalPooled(
                self.intern_global_name(mem::take(name)),
            )),
            Op::SetGlobal(name) => Some(Op::SetGlobalPooled(
                self.intern_global_name(mem::take(name)),
            )),
            Op::CallGlobal {
                name,
                count,
                proven,
            } => Some(Op::CallGlobalPooled {
                name: self.intern_global_name(mem::take(name)),
                count: *count,
                proven: *proven,
            }),
            Op::MakeClosure { chunk, captures } => Some(Op::MakeClosurePooled {
                chunk: *chunk,
                captures: self.push_capture_list(mem::take(captures)),
            }),
            Op::StructSchema(fields) => Some(Op::StructSchemaPooled(
                self.push_schema_fields(mem::take(fields)),
            )),
            Op::Struct(fields) => {
                Some(Op::StructPooled(self.push_struct_fields(mem::take(fields))))
            }
            Op::StructCopy(fields) => Some(Op::StructCopyPooled(
                self.push_struct_fields(mem::take(fields)),
            )),
            Op::UpdateGlobal { name, operator } => Some(Op::UpdateGlobalPooled {
                name: self.intern_global_name(mem::take(name)),
                operator: *operator,
            }),
            Op::CopyGlobal { name, fields } => Some(Op::CopyGlobalPooled {
                name: self.intern_global_name(mem::take(name)),
                fields: self.push_struct_fields(mem::take(fields)),
            }),
            Op::CopyGlobalUpdate {
                name,
                fields,
                operator,
            } => Some(Op::CopyGlobalUpdatePooled {
                name: self.intern_global_name(mem::take(name)),
                fields: self.push_struct_fields(mem::take(fields)),
                operator: *operator,
            }),
            Op::TryMatch {
                pattern,
                bindings,
                operands,
            } => Some(Op::TryMatchPooled {
                pattern: self.push_match_pattern(mem::replace(pattern, MatchPattern::Wildcard)),
                bindings: *bindings,
                operands: *operands,
            }),
            Op::MatchCase {
                pattern,
                operands,
                target,
            } => Some(Op::MatchCasePooled {
                pattern: self.push_match_pattern(mem::replace(pattern, MatchPattern::Wildcard)),
                operands: *operands,
                target: *target,
            }),
            Op::MatchLocals {
                pattern,
                operands,
                target,
            } => Some(Op::MatchLocalsPooled {
                pattern: self.push_match_pattern(mem::replace(pattern, MatchPattern::Wildcard)),
                operands: *operands,
                target: *target,
            }),
            Op::Interpolate(parts) => Some(Op::InterpolatePooled(
                self.push_interpolation(mem::take(parts)),
            )),
            Op::ListSpread(spreads) => Some(Op::ListSpreadPooled(
                self.push_list_spread(mem::take(spreads)),
            )),
            Op::CallSpread(kinds) => Some(Op::CallSpreadPooled(
                self.push_call_arguments(mem::take(kinds)),
            )),
            Op::PipelineCall(kinds) => Some(Op::PipelineCallPooled(
                self.push_call_arguments(mem::take(kinds)),
            )),
            Op::Import(kinds) => Some(Op::ImportPooled(self.push_call_arguments(mem::take(kinds)))),
            Op::Recur(kinds) => Some(Op::RecurPooled(self.push_call_arguments(mem::take(kinds)))),
            Op::CallSelected { kinds, identity } => Some(Op::CallSelectedPooled(
                self.push_selected_call(mem::take(kinds), *identity),
            )),
            Op::PipelineCallSelected { kinds, identity } => Some(Op::PipelineCallSelectedPooled(
                self.push_selected_call(mem::take(kinds), *identity),
            )),
            Op::Select(cases) => Some(Op::SelectPooled(self.push_select_cases(mem::take(cases)))),
            _ => None,
        };
        if let Some(pooled) = pooled {
            *op = pooled;
        }
    }

    fn intern_global_name(&mut self, name: String) -> GlobalNameId {
        if let Some(index) = self
            .global_names
            .iter()
            .position(|existing| existing == &name)
        {
            return GlobalNameId(u32::try_from(index).expect("private program has too many names"));
        }
        let id = GlobalNameId(
            u32::try_from(self.global_names.len()).expect("private program has too many names"),
        );
        self.global_names.push(name);
        id
    }

    fn push_capture_list(&mut self, captures: Vec<Capture>) -> CaptureListId {
        let id = CaptureListId(
            u32::try_from(self.capture_lists.len())
                .expect("private program has too many capture lists"),
        );
        self.capture_lists.push(captures);
        id
    }

    fn push_schema_fields(&mut self, fields: Vec<SchemaField>) -> SchemaFieldsId {
        let id = SchemaFieldsId(
            u32::try_from(self.schema_fields.len())
                .expect("private program has too many schema field lists"),
        );
        self.schema_fields.push(fields);
        id
    }

    fn push_struct_fields(&mut self, fields: Vec<String>) -> StructFieldsId {
        let id = StructFieldsId(
            u32::try_from(self.struct_fields.len())
                .expect("private program has too many struct field lists"),
        );
        self.struct_fields.push(fields);
        id
    }

    fn push_match_pattern(&mut self, pattern: MatchPattern) -> MatchPatternId {
        let id = MatchPatternId(
            u32::try_from(self.match_patterns.len())
                .expect("private program has too many match patterns"),
        );
        self.match_patterns.push(pattern);
        id
    }

    fn push_interpolation(&mut self, values: Vec<String>) -> InterpolationId {
        let id = InterpolationId(
            u32::try_from(self.interpolations.len()).expect("too many interpolations"),
        );
        self.interpolations.push(values);
        id
    }

    fn push_list_spread(&mut self, values: Vec<bool>) -> ListSpreadId {
        let id =
            ListSpreadId(u32::try_from(self.list_spreads.len()).expect("too many list spreads"));
        self.list_spreads.push(values);
        id
    }

    fn push_call_arguments(&mut self, values: Vec<CallArgumentKind>) -> CallArgumentsId {
        let id = CallArgumentsId(
            u32::try_from(self.call_arguments.len()).expect("too many call descriptors"),
        );
        self.call_arguments.push(values);
        id
    }

    fn push_selected_call(
        &mut self,
        values: Vec<CallArgumentKind>,
        identity: usize,
    ) -> SelectedCallId {
        let kinds = self.push_call_arguments(values);
        let id = SelectedCallId(
            u32::try_from(self.selected_calls.len()).expect("too many selected calls"),
        );
        self.selected_calls.push((kinds, identity));
        id
    }

    fn push_select_cases(&mut self, values: Vec<SelectCase>) -> SelectCasesId {
        let id =
            SelectCasesId(u32::try_from(self.select_cases.len()).expect("too many select cases"));
        self.select_cases.push(values);
        id
    }

    #[allow(clippy::too_many_lines)]
    fn pack_instruction(instruction: &Instruction) -> PackedInstruction {
        // Builder programs are intentionally malformed-testable; validation
        // still observes the builder form during this transition.
        let operand = |value: usize| u32::try_from(value).unwrap_or(u32::MAX);
        let (opcode, a, b, c) = match &instruction.op {
            Op::Constant(v) => (PackedOpcode::Constant, operand(*v), 0, 0),
            Op::InterpolatePooled(v) => (PackedOpcode::Interpolate, v.0, 0, 0),
            Op::Nil => (PackedOpcode::Nil, 0, 0, 0),
            Op::True => (PackedOpcode::True, 0, 0, 0),
            Op::False => (PackedOpcode::False, 0, 0, 0),
            Op::Pop => (PackedOpcode::Pop, 0, 0, 0),
            Op::Duplicate => (PackedOpcode::Duplicate, 0, 0, 0),
            Op::GetLocal(v) => (PackedOpcode::GetLocal, operand(*v), 0, 0),
            Op::SetLocal(v) => (PackedOpcode::SetLocal, operand(*v), 0, 0),
            Op::GetCapture(v) => (PackedOpcode::GetCapture, operand(*v), 0, 0),
            Op::SetCapture(v) => (PackedOpcode::SetCapture, operand(*v), 0, 0),
            Op::UpdateCapture { slot, operator } => (
                PackedOpcode::UpdateCapture,
                operand(*slot),
                operator.code(),
                0,
            ),
            Op::GetGlobalPooled(v) => (PackedOpcode::GetGlobal, v.0, 0, 0),
            Op::NotImplemented => (PackedOpcode::NotImplemented, 0, 0, 0),
            Op::DefineGlobalPooled(v) => (PackedOpcode::DefineGlobal, v.0, 0, 0),
            Op::CombineOverloads => (PackedOpcode::CombineOverloads, 0, 0, 0),
            Op::DefineMapGlobals => (PackedOpcode::DefineMapGlobals, 0, 0, 0),
            Op::RecordModuleTag {
                declaration,
                tag,
                arguments,
            } => (
                PackedOpcode::RecordModuleTag,
                operand(*declaration),
                operand(*tag),
                operand(*arguments),
            ),
            Op::SetGlobalPooled(v) => (PackedOpcode::SetGlobal, v.0, 0, 0),
            Op::MakeClosurePooled { chunk, captures } => {
                (PackedOpcode::MakeClosure, operand(*chunk), captures.0, 0)
            }
            Op::List(v) => (PackedOpcode::List, operand(*v), 0, 0),
            Op::ListSpreadPooled(v) => (PackedOpcode::ListSpread, v.0, 0, 0),
            Op::Map(v) => (PackedOpcode::Map, operand(*v), 0, 0),
            Op::StructSchemaPooled(v) => (PackedOpcode::StructSchema, v.0, 0, 0),
            Op::StructPooled(v) => (PackedOpcode::Struct, v.0, 0, 0),
            Op::StructCopyPooled(v) => (PackedOpcode::StructCopy, v.0, 0, 0),
            Op::UpdateGlobalPooled { name, operator } => {
                (PackedOpcode::UpdateGlobal, name.0, operator.code(), 0)
            }
            Op::CopyGlobalPooled { name, fields } => {
                (PackedOpcode::CopyGlobal, name.0, fields.0, 0)
            }
            Op::CopyGlobalUpdatePooled {
                name,
                fields,
                operator,
            } => (
                PackedOpcode::CopyGlobalUpdate,
                name.0,
                fields.0,
                operator.code(),
            ),
            Op::GetIndex => (PackedOpcode::GetIndex, 0, 0, 0),
            Op::GetIndexConstant(v) => (PackedOpcode::GetIndexConstant, operand(*v), 0, 0),
            Op::ReadIndex { source } => {
                let (kind, a) = source.packed().expect("installed read sources are pooled");
                (PackedOpcode::ReadIndex, a, kind, 0)
            }
            Op::ReadIndexConstant { source, constant } => {
                let (kind, a) = source.packed().expect("installed read sources are pooled");
                (PackedOpcode::ReadIndexConstant, a, kind, operand(*constant))
            }
            Op::GetSlice {
                has_start,
                has_end,
                has_step,
            } => (
                PackedOpcode::GetSlice,
                u32::from(*has_start),
                u32::from(*has_end),
                u32::from(*has_step),
            ),
            Op::Add => (PackedOpcode::Add, 0, 0, 0),
            Op::AddNum => (PackedOpcode::AddNum, 0, 0, 0),
            Op::Subtract => (PackedOpcode::Subtract, 0, 0, 0),
            Op::SubtractNum => (PackedOpcode::SubtractNum, 0, 0, 0),
            Op::Multiply => (PackedOpcode::Multiply, 0, 0, 0),
            Op::MultiplyNum => (PackedOpcode::MultiplyNum, 0, 0, 0),
            Op::Divide => (PackedOpcode::Divide, 0, 0, 0),
            Op::DivideNum => (PackedOpcode::DivideNum, 0, 0, 0),
            Op::Modulo => (PackedOpcode::Modulo, 0, 0, 0),
            Op::ModuloNum => (PackedOpcode::ModuloNum, 0, 0, 0),
            Op::BitAnd => (PackedOpcode::BitAnd, 0, 0, 0),
            Op::BitOr => (PackedOpcode::BitOr, 0, 0, 0),
            Op::BitXor => (PackedOpcode::BitXor, 0, 0, 0),
            Op::ShiftLeft => (PackedOpcode::ShiftLeft, 0, 0, 0),
            Op::ShiftRight => (PackedOpcode::ShiftRight, 0, 0, 0),
            Op::ListAppend => (PackedOpcode::ListAppend, 0, 0, 0),
            Op::ListPrepend => (PackedOpcode::ListPrepend, 0, 0, 0),
            Op::Negate => (PackedOpcode::Negate, 0, 0, 0),
            Op::Not => (PackedOpcode::Not, 0, 0, 0),
            Op::BitNot => (PackedOpcode::BitNot, 0, 0, 0),
            Op::Equal => (PackedOpcode::Equal, 0, 0, 0),
            Op::Greater => (PackedOpcode::Greater, 0, 0, 0),
            Op::GreaterNum => (PackedOpcode::GreaterNum, 0, 0, 0),
            Op::Less => (PackedOpcode::Less, 0, 0, 0),
            Op::LessNum => (PackedOpcode::LessNum, 0, 0, 0),
            Op::GuardGreater => (PackedOpcode::GuardGreater, 0, 0, 0),
            Op::GuardLess => (PackedOpcode::GuardLess, 0, 0, 0),
            Op::Jump(v) => (PackedOpcode::Jump, operand(*v), 0, 0),
            Op::JumpIfFalse(v) => (PackedOpcode::JumpIfFalse, operand(*v), 0, 0),
            Op::JumpIfFalsePop(v) => (PackedOpcode::JumpIfFalsePop, operand(*v), 0, 0),
            Op::LocalConstantBinary {
                slot,
                constant,
                operator,
            } => (
                PackedOpcode::LocalConstantBinary,
                operand(*slot),
                operand(*constant),
                operator.code(),
            ),
            Op::ConstantBinary { constant, operator } => (
                PackedOpcode::ConstantBinary,
                0,
                operand(*constant),
                operator.code(),
            ),
            Op::JumpIfProvided { slot, target } => (
                PackedOpcode::JumpIfProvided,
                operand(*slot),
                operand(*target),
                0,
            ),
            Op::Call(v) => (PackedOpcode::Call, operand(*v), 0, 0),
            Op::CallPositional(v) => (PackedOpcode::CallPositional, operand(*v), 0, 0),
            // `b` marks a proven call, which older artifacts never have.
            Op::CallPositionalProven(v) => (PackedOpcode::CallPositional, operand(*v), 1, 0),
            Op::CallGlobalPooled {
                name,
                count,
                proven,
            } => (
                PackedOpcode::CallGlobal,
                name.0,
                operand(*count),
                u32::from(*proven),
            ),
            Op::CallSpreadPooled(v) => (PackedOpcode::CallSpread, v.0, 0, 0),
            Op::CallSelectedPooled(v) => (PackedOpcode::CallSelected, v.0, 0, 0),
            Op::PipelineCallPooled(v) => (PackedOpcode::PipelineCall, v.0, 0, 0),
            Op::PipelineCallSelectedPooled(v) => (PackedOpcode::PipelineCallSelected, v.0, 0, 0),
            Op::ImportPooled(v) => (PackedOpcode::Import, v.0, 0, 0),
            Op::Spawn => (PackedOpcode::Spawn, 0, 0, 0),
            Op::Fork => (PackedOpcode::Fork, 0, 0, 0),
            Op::Nursery { has_limit } => (PackedOpcode::Nursery, u32::from(*has_limit), 0, 0),
            Op::SelectPooled(v) => (PackedOpcode::Select, v.0, 0, 0),
            Op::SelectApply => (PackedOpcode::SelectApply, 0, 0, 0),
            Op::TryMatchPooled {
                pattern,
                bindings,
                operands,
            } => (
                PackedOpcode::TryMatch,
                pattern.0,
                operand(*bindings),
                operand(*operands),
            ),
            Op::MatchCasePooled {
                pattern,
                operands,
                target,
            } => (
                PackedOpcode::MatchCase,
                pattern.0,
                operand(*target),
                operand(*operands),
            ),
            Op::MatchLocalsPooled {
                pattern,
                operands,
                target,
            } => (
                PackedOpcode::MatchLocals,
                pattern.0,
                operand(*target),
                operand(*operands),
            ),
            Op::MatchFailure { unmatched } => {
                (PackedOpcode::MatchFailure, u32::from(*unmatched), 0, 0)
            }
            Op::CheckFailed(message) => (PackedOpcode::CheckFailed, operand(*message), 0, 0),
            Op::CheckKinds { kinds, message } => {
                (PackedOpcode::CheckKinds, *kinds, operand(*message), 0)
            }
            Op::Throw => (PackedOpcode::Throw, 0, 0, 0),
            Op::EnterScope => (PackedOpcode::EnterScope, 0, 0, 0),
            Op::LeaveScope => (PackedOpcode::LeaveScope, 0, 0, 0),
            Op::Defer { mode } => (
                PackedOpcode::Defer,
                match mode {
                    DeferMode::Always => 0,
                    DeferMode::Success => 1,
                    DeferMode::Error => 2,
                },
                0,
                0,
            ),
            Op::RecurPooled(v) => (PackedOpcode::Recur, v.0, 0, 0),
            Op::RecurPositional(v) => (PackedOpcode::RecurPositional, operand(*v), 0, 0),
            Op::Return => (PackedOpcode::Return, 0, 0, 0),
            _ => unreachable!("all installed metadata must be pooled"),
        };
        PackedInstruction {
            opcode,
            a,
            b,
            c,
            span: instruction.span,
        }
    }

    #[allow(clippy::too_many_lines)]
    fn unpack_instruction(instruction: &PackedInstruction) -> Result<Instruction, String> {
        let n = |value: u32| value as usize;
        let missing = |name: &str| Err(format!("packed instruction references missing {name}"));
        let op = match instruction.opcode {
            PackedOpcode::Constant => Op::Constant(n(instruction.a)),
            PackedOpcode::Interpolate => Op::InterpolatePooled(InterpolationId(instruction.a)),
            PackedOpcode::Nil => Op::Nil,
            PackedOpcode::True => Op::True,
            PackedOpcode::False => Op::False,
            PackedOpcode::Pop => Op::Pop,
            PackedOpcode::Duplicate => Op::Duplicate,
            PackedOpcode::GetLocal => Op::GetLocal(n(instruction.a)),
            PackedOpcode::SetLocal => Op::SetLocal(n(instruction.a)),
            PackedOpcode::GetCapture => Op::GetCapture(n(instruction.a)),
            PackedOpcode::SetCapture => Op::SetCapture(n(instruction.a)),
            PackedOpcode::UpdateCapture => Op::UpdateCapture {
                slot: n(instruction.a),
                operator: GlobalUpdate::from_code(instruction.b).ok_or_else(|| {
                    String::from("packed instruction references missing update operator")
                })?,
            },
            PackedOpcode::GetGlobal => Op::GetGlobalPooled(GlobalNameId(instruction.a)),
            PackedOpcode::NotImplemented => Op::NotImplemented,
            PackedOpcode::DefineGlobal => Op::DefineGlobalPooled(GlobalNameId(instruction.a)),
            PackedOpcode::CombineOverloads => Op::CombineOverloads,
            PackedOpcode::DefineMapGlobals => Op::DefineMapGlobals,
            PackedOpcode::RecordModuleTag => Op::RecordModuleTag {
                declaration: n(instruction.a),
                tag: n(instruction.b),
                arguments: n(instruction.c),
            },
            PackedOpcode::SetGlobal => Op::SetGlobalPooled(GlobalNameId(instruction.a)),
            PackedOpcode::MakeClosure => Op::MakeClosurePooled {
                chunk: n(instruction.a),
                captures: CaptureListId(instruction.b),
            },
            PackedOpcode::List => Op::List(n(instruction.a)),
            PackedOpcode::ListSpread => Op::ListSpreadPooled(ListSpreadId(instruction.a)),
            PackedOpcode::Map => Op::Map(n(instruction.a)),
            PackedOpcode::StructSchema => Op::StructSchemaPooled(SchemaFieldsId(instruction.a)),
            PackedOpcode::Struct => Op::StructPooled(StructFieldsId(instruction.a)),
            PackedOpcode::StructCopy => Op::StructCopyPooled(StructFieldsId(instruction.a)),
            PackedOpcode::UpdateGlobal => Op::UpdateGlobalPooled {
                name: GlobalNameId(instruction.a),
                operator: GlobalUpdate::from_code(instruction.b).ok_or_else(|| {
                    String::from("packed instruction references missing update operator")
                })?,
            },
            PackedOpcode::CopyGlobal => Op::CopyGlobalPooled {
                name: GlobalNameId(instruction.a),
                fields: StructFieldsId(instruction.b),
            },
            PackedOpcode::CopyGlobalUpdate => Op::CopyGlobalUpdatePooled {
                name: GlobalNameId(instruction.a),
                fields: StructFieldsId(instruction.b),
                operator: GlobalUpdate::from_code(instruction.c).ok_or_else(|| {
                    String::from("packed instruction references missing update operator")
                })?,
            },
            PackedOpcode::GetIndex => Op::GetIndex,
            PackedOpcode::GetIndexConstant => Op::GetIndexConstant(n(instruction.a)),
            PackedOpcode::ReadIndex => Op::ReadIndex {
                source: ReadSource::from_packed(instruction.b & !MOVE_LOCAL_OPERAND, instruction.a)
                    .ok_or_else(|| {
                        String::from("packed instruction references missing read source")
                    })?,
            },
            PackedOpcode::ReadIndexConstant => Op::ReadIndexConstant {
                source: ReadSource::from_packed(instruction.b & !MOVE_LOCAL_OPERAND, instruction.a)
                    .ok_or_else(|| {
                        String::from("packed instruction references missing read source")
                    })?,
                constant: n(instruction.c),
            },
            PackedOpcode::GetSlice => Op::GetSlice {
                has_start: instruction.a != 0,
                has_end: instruction.b != 0,
                has_step: instruction.c != 0,
            },
            PackedOpcode::Add => Op::Add,
            PackedOpcode::AddNum => Op::AddNum,
            PackedOpcode::Subtract => Op::Subtract,
            PackedOpcode::SubtractNum => Op::SubtractNum,
            PackedOpcode::Multiply => Op::Multiply,
            PackedOpcode::MultiplyNum => Op::MultiplyNum,
            PackedOpcode::Divide => Op::Divide,
            PackedOpcode::DivideNum => Op::DivideNum,
            PackedOpcode::Modulo => Op::Modulo,
            PackedOpcode::ModuloNum => Op::ModuloNum,
            PackedOpcode::BitAnd => Op::BitAnd,
            PackedOpcode::BitOr => Op::BitOr,
            PackedOpcode::BitXor => Op::BitXor,
            PackedOpcode::ShiftLeft => Op::ShiftLeft,
            PackedOpcode::ShiftRight => Op::ShiftRight,
            PackedOpcode::ListAppend => Op::ListAppend,
            PackedOpcode::ListPrepend => Op::ListPrepend,
            PackedOpcode::Negate => Op::Negate,
            PackedOpcode::Not => Op::Not,
            PackedOpcode::BitNot => Op::BitNot,
            PackedOpcode::Equal => Op::Equal,
            PackedOpcode::Greater => Op::Greater,
            PackedOpcode::GreaterNum => Op::GreaterNum,
            PackedOpcode::Less => Op::Less,
            PackedOpcode::LessNum => Op::LessNum,
            PackedOpcode::GuardGreater => Op::GuardGreater,
            PackedOpcode::GuardLess => Op::GuardLess,
            PackedOpcode::Jump => Op::Jump(n(instruction.a)),
            PackedOpcode::JumpIfFalse => Op::JumpIfFalse(n(instruction.a)),
            PackedOpcode::JumpIfFalsePop => Op::JumpIfFalsePop(n(instruction.a)),
            PackedOpcode::LocalConstantBinary => Op::LocalConstantBinary {
                slot: n(instruction.a),
                constant: n(instruction.b),
                operator: BinaryOperator::from_code(instruction.c & !MOVE_LOCAL_OPERAND)
                    .ok_or_else(|| {
                        String::from("packed instruction references missing binary operator")
                    })?,
            },
            PackedOpcode::ConstantBinary => Op::ConstantBinary {
                constant: n(instruction.b),
                operator: BinaryOperator::from_code(instruction.c).ok_or_else(|| {
                    String::from("packed instruction references missing binary operator")
                })?,
            },
            PackedOpcode::JumpIfProvided => Op::JumpIfProvided {
                slot: n(instruction.a),
                target: n(instruction.b),
            },
            PackedOpcode::Call => Op::Call(n(instruction.a)),
            PackedOpcode::CallPositional if instruction.b != 0 => {
                Op::CallPositionalProven(n(instruction.a))
            }
            PackedOpcode::CallPositional => Op::CallPositional(n(instruction.a)),
            PackedOpcode::CallGlobal => Op::CallGlobalPooled {
                name: GlobalNameId(instruction.a),
                count: n(instruction.b),
                proven: instruction.c != 0,
            },
            PackedOpcode::CallSpread => Op::CallSpreadPooled(CallArgumentsId(instruction.a)),
            PackedOpcode::CallSelected => Op::CallSelectedPooled(SelectedCallId(instruction.a)),
            PackedOpcode::PipelineCall => Op::PipelineCallPooled(CallArgumentsId(instruction.a)),
            PackedOpcode::PipelineCallSelected => {
                Op::PipelineCallSelectedPooled(SelectedCallId(instruction.a))
            }
            PackedOpcode::Import => Op::ImportPooled(CallArgumentsId(instruction.a)),
            PackedOpcode::Spawn => Op::Spawn,
            PackedOpcode::Fork => Op::Fork,
            PackedOpcode::Nursery => Op::Nursery {
                has_limit: instruction.a != 0,
            },
            PackedOpcode::Select => Op::SelectPooled(SelectCasesId(instruction.a)),
            PackedOpcode::SelectApply => Op::SelectApply,
            PackedOpcode::TryMatch => Op::TryMatchPooled {
                pattern: MatchPatternId(instruction.a),
                bindings: n(instruction.b),
                operands: n(instruction.c),
            },
            PackedOpcode::MatchCase => Op::MatchCasePooled {
                pattern: MatchPatternId(instruction.a),
                target: n(instruction.b),
                operands: n(instruction.c),
            },
            PackedOpcode::MatchLocals => Op::MatchLocalsPooled {
                pattern: MatchPatternId(instruction.a),
                target: n(instruction.b),
                operands: n(instruction.c),
            },
            PackedOpcode::MatchFailure => Op::MatchFailure {
                unmatched: instruction.a != 0,
            },
            PackedOpcode::CheckFailed => Op::CheckFailed(n(instruction.a)),
            PackedOpcode::CheckKinds => Op::CheckKinds {
                kinds: instruction.a,
                message: n(instruction.b),
            },
            PackedOpcode::Throw => Op::Throw,
            PackedOpcode::EnterScope => Op::EnterScope,
            PackedOpcode::LeaveScope => Op::LeaveScope,
            PackedOpcode::Defer => Op::Defer {
                mode: match instruction.a {
                    0 => DeferMode::Always,
                    1 => DeferMode::Success,
                    2 => DeferMode::Error,
                    _ => return missing("defer mode"),
                },
            },
            PackedOpcode::Recur => Op::RecurPooled(CallArgumentsId(instruction.a)),
            PackedOpcode::RecurPositional => Op::RecurPositional(n(instruction.a)),
            PackedOpcode::Return => Op::Return,
        };
        Ok(Instruction {
            op,
            span: instruction.span,
        })
    }

    fn unpack_chunk(chunk: &CompiledChunk) -> Result<Chunk, String> {
        Ok(Chunk {
            name: chunk.name.clone(),
            arity: chunk.arity,
            parameters: chunk.parameters.clone(),
            callable_identity: chunk.callable_identity,
            locals: chunk.locals,
            constants: chunk.constants.clone(),
            code: chunk
                .code
                .iter()
                .map(Self::unpack_instruction)
                .collect::<Result<_, _>>()?,
            captures: chunk.captures.clone(),
            recur_entry: (chunk.recur_entry != 0).then_some(chunk.recur_entry),
            spans: Vec::new(),
            span_ids: HashMap::new(),
        })
    }

    /// Names declared for export by a compiled source module.
    #[must_use]
    pub fn exports(&self) -> &[String] {
        &self.exports
    }

    /// Statically knowable top-level bindings in a source module.
    #[must_use]
    pub fn bindings(&self) -> &[String] {
        &self.bindings
    }

    /// Distinct global names this program reads, defines, or assigns. A name
    /// absent from [`Program::bindings`] is supplied by the host at runtime.
    #[must_use]
    pub fn global_references(&self) -> &[String] {
        &self.global_names
    }

    #[must_use]
    pub fn declarations(&self) -> &[ModuleDeclaration] {
        &self.declarations
    }

    /// Whether this program declares a validated local top-level `main`.
    #[must_use]
    pub fn has_entrypoint(&self) -> bool {
        self.entrypoint.is_some()
    }

    /// Fully-qualified module name used for module-relative host services.
    #[must_use]
    pub fn module_name(&self) -> &str {
        &self.module_name
    }

    pub(crate) fn module_key(&self) -> Option<&str> {
        self.module_key.as_deref()
    }

    pub(crate) fn set_bindings(&mut self, bindings: Vec<String>) {
        self.bindings = bindings;
    }

    pub(crate) fn set_declarations(&mut self, declarations: Vec<ModuleDeclaration>) {
        self.declarations = declarations;
    }

    pub(crate) fn set_exports(&mut self, exports: Vec<String>) {
        self.exports = exports;
    }

    pub(crate) fn entrypoint(&self) -> Option<Entrypoint> {
        self.entrypoint
    }

    pub(crate) fn set_entrypoint(&mut self, entrypoint: Option<Entrypoint>) {
        self.entrypoint = entrypoint;
    }

    pub(crate) fn callable_identity(&self, index: usize) -> Option<&CallableIdentity> {
        self.callable_identities.get(index)
    }

    pub(crate) fn set_callable_identities(&mut self, identities: Vec<CallableIdentity>) {
        self.callable_identities = identities;
    }

    /// Sets the module name used by module-relative host services.
    pub fn set_module_name(&mut self, module_name: impl Into<String>) {
        self.module_name = module_name.into();
    }

    #[doc(hidden)]
    pub fn set_module_key(&mut self, module_key: impl Into<String>) {
        self.module_key = Some(module_key.into());
    }

    /// Marks each decoded chunk's last local reads. The analysis trusts
    /// verified bytecode: slots in range and jumps forward.
    pub(crate) fn mark_cslug_local_reads(&mut self) {
        for chunk in &mut self.chunks {
            liveness::mark_last_local_reads(&mut chunk.code, chunk.locals, &self.capture_lists);
        }
    }

    pub(crate) fn validate(&self, entry: usize) -> Result<(), String> {
        if self.names.len() != self.chunks.len() {
            return Err("program contains duplicate function chunk names".into());
        }
        if let Some(entrypoint) = self.entrypoint
            && self
                .callable_identity(entrypoint.callable_identity)
                .is_none()
        {
            return Err("program entrypoint references missing callable identity".into());
        }
        for (chunk_index, compiled) in self.chunks.iter().enumerate() {
            if compiled
                .callable_identity
                .is_some_and(|identity| self.callable_identity(identity).is_none())
            {
                return Err(format!(
                    "function `{}` references missing callable identity",
                    compiled.name
                ));
            }
            if let Some(error) = compiled.invalid_instructions.values().next() {
                return Err(error.clone());
            }
            if let Some(span) = compiled.code.iter().find_map(|instruction| {
                instruction
                    .span
                    .filter(|span| span.index() >= self.spans.len())
            }) {
                return Err(format!(
                    "function `{}` references missing source span {}",
                    compiled.name,
                    span.index()
                ));
            }
            let chunk = Self::unpack_chunk(compiled)?;
            if chunk.locals < chunk.arity {
                return Err(format!(
                    "function `{}` has {} local slots for {} parameters",
                    chunk.name, chunk.locals, chunk.arity
                ));
            }
            if !chunk.parameters.is_empty() && chunk.parameters.len() != chunk.arity {
                return Err(format!(
                    "function `{}` has {} parameter metadata entries for {} parameters",
                    chunk.name,
                    chunk.parameters.len(),
                    chunk.arity
                ));
            }
            for constant in &chunk.constants {
                if let Constant::Function(target) = constant
                    && self.chunk(*target).is_none()
                {
                    return Err(format!(
                        "function `{}` references missing function chunk {target}",
                        chunk.name
                    ));
                }
            }
            for (instruction_index, instruction) in chunk.code.iter().enumerate() {
                if let Some(span) = instruction.span
                    && self.span(span).is_none()
                {
                    return Err(format!(
                        "function `{}` instruction {instruction_index} references missing source span {}",
                        chunk.name,
                        span.index()
                    ));
                }
                self.validate_op(chunk_index, instruction_index, &chunk, &instruction.op)?;
            }
            let initial_stack = if chunk_index == entry {
                0
            } else {
                chunk
                    .arity
                    .checked_add(1)
                    .ok_or_else(|| format!("function `{}` has too many parameters", chunk.name))?
            };
            self.validate_stack(&chunk, initial_stack)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn validate_op(
        &self,
        _chunk_index: usize,
        instruction_index: usize,
        chunk: &Chunk,
        op: &Op,
    ) -> Result<(), String> {
        let location = || format!("function `{}` instruction {instruction_index}", chunk.name);
        match op {
            Op::Call(count) if count.checked_add(1).is_none() => {
                Err("call argument count is too large".into())
            }
            Op::Map(count) if count.checked_mul(2).is_none() => {
                Err(format!("{} has too many map operands", location()))
            }
            Op::Select(cases)
                if cases
                    .iter()
                    .try_fold(0usize, |count, case| {
                        count.checked_add(match case {
                            SelectCase::Receive { has_handler }
                            | SelectCase::After { has_handler }
                            | SelectCase::Await { has_handler } => 1 + usize::from(*has_handler),
                            SelectCase::Send { has_handler } => 2 + usize::from(*has_handler),
                            SelectCase::Default { has_handler } => usize::from(*has_handler),
                        })
                    })
                    .is_none() =>
            {
                Err(format!("{} has too many select operands", location()))
            }
            Op::Constant(index) if chunk.constants.get(*index).is_none() => Err(format!(
                "{} references missing constant {index}",
                location()
            )),
            Op::CheckFailed(index) | Op::CheckKinds { message: index, .. }
                if !matches!(
                    chunk.constants.get(*index),
                    Some(Constant::Value(crate::Value::Str(_)))
                ) =>
            {
                Err(format!(
                    "{} references missing check message constant {index}",
                    location()
                ))
            }
            Op::GetIndexConstant(index)
                if !matches!(chunk.constants.get(*index), Some(Constant::Value(_))) =>
            {
                Err(format!(
                    "{} references missing index constant {index}",
                    location()
                ))
            }
            Op::LocalConstantBinary { constant, .. }
            | Op::ConstantBinary { constant, .. }
            | Op::ReadIndexConstant { constant, .. }
                if !matches!(chunk.constants.get(*constant), Some(Constant::Value(_))) =>
            {
                Err(format!(
                    "{} references missing operand constant {constant}",
                    location()
                ))
            }
            Op::GetLocal(slot)
            | Op::SetLocal(slot)
            | Op::JumpIfProvided { slot, .. }
            | Op::LocalConstantBinary { slot, .. }
            | Op::ReadIndex {
                source: ReadSource::Local(slot),
            }
            | Op::ReadIndexConstant {
                source: ReadSource::Local(slot),
                ..
            } if *slot >= chunk.locals => {
                Err(format!("{} references missing local {slot}", location()))
            }
            Op::Jump(target)
            | Op::JumpIfFalse(target)
            | Op::JumpIfFalsePop(target)
            | Op::JumpIfProvided { target, .. }
            | Op::MatchCase { target, .. }
            | Op::MatchCasePooled { target, .. }
            | Op::MatchLocals { target, .. }
            | Op::MatchLocalsPooled { target, .. }
                if *target >= chunk.code.len() =>
            {
                Err(format!(
                    "{} jumps to missing instruction {target}",
                    location()
                ))
            }
            // The compiler emits only forward jumps; loops restart through
            // `recur`. Verification and last-read analysis rely on it to
            // settle in one pass.
            Op::Jump(target)
            | Op::JumpIfFalse(target)
            | Op::JumpIfFalsePop(target)
            | Op::JumpIfProvided { target, .. }
            | Op::MatchCase { target, .. }
            | Op::MatchCasePooled { target, .. }
            | Op::MatchLocals { target, .. }
            | Op::MatchLocalsPooled { target, .. }
                if *target <= instruction_index =>
            {
                Err(format!(
                    "{} jumps backward to instruction {target}",
                    location()
                ))
            }
            Op::MakeClosure {
                chunk: target,
                captures,
            } if self.chunk(*target).is_none() => Err(format!(
                "{} references missing function chunk {target}",
                location()
            )),
            Op::MakeClosure { captures, .. }
                if captures.iter().any(
                    |capture| matches!(capture, Capture::Local(slot) if *slot >= chunk.locals),
                ) =>
            {
                Err(format!("{} captures a missing local", location()))
            }
            Op::GetGlobalPooled(id)
            | Op::DefineGlobalPooled(id)
            | Op::SetGlobalPooled(id)
            | Op::CallGlobalPooled { name: id, .. }
            | Op::UpdateGlobalPooled { name: id, .. }
            | Op::CopyGlobalPooled { name: id, .. }
            | Op::CopyGlobalUpdatePooled { name: id, .. }
            | Op::ReadIndex {
                source: ReadSource::GlobalPooled(id),
            }
            | Op::ReadIndexConstant {
                source: ReadSource::GlobalPooled(id),
                ..
            } if self.global_name(*id).is_none() => Err(format!(
                "{} references missing global name metadata",
                location()
            )),
            Op::MakeClosurePooled {
                chunk: target,
                captures,
            } if self.chunk(*target).is_none() => Err(format!(
                "{} references missing function chunk {target}",
                location()
            )),
            Op::MakeClosurePooled { captures, .. } if self.capture_list(*captures).is_none() => {
                Err(format!(
                    "{} references missing capture metadata",
                    location()
                ))
            }
            Op::MakeClosurePooled { captures, .. }
                if self.capture_list(*captures).is_some_and(|captures| {
                    captures.iter().any(
                        |capture| matches!(capture, Capture::Local(slot) if *slot >= chunk.locals),
                    )
                }) =>
            {
                Err(format!("{} captures a missing local", location()))
            }
            Op::StructSchemaPooled(id) if self.schema_fields(*id).is_none() => Err(format!(
                "{} references missing schema field metadata",
                location()
            )),
            Op::StructPooled(id)
            | Op::StructCopyPooled(id)
            | Op::CopyGlobalPooled { fields: id, .. }
            | Op::CopyGlobalUpdatePooled { fields: id, .. }
                if self.struct_fields(*id).is_none() =>
            {
                Err(format!(
                    "{} references missing struct field metadata",
                    location()
                ))
            }
            Op::CopyGlobalUpdatePooled { fields: id, .. }
                if self.struct_fields(*id).is_some_and(<[String]>::is_empty) =>
            {
                Err(format!("{} updates no copied field", location()))
            }
            Op::InterpolatePooled(id) if self.interpolation(*id).is_none() => Err(format!(
                "{} references missing interpolation metadata",
                location()
            )),
            Op::ListSpreadPooled(id) if self.list_spread(*id).is_none() => Err(format!(
                "{} references missing list spread metadata",
                location()
            )),
            Op::CallSpreadPooled(id)
            | Op::PipelineCallPooled(id)
            | Op::ImportPooled(id)
            | Op::RecurPooled(id)
                if self.call_arguments(*id).is_none() =>
            {
                Err(format!("{} references missing call metadata", location()))
            }
            Op::CallSelectedPooled(id) | Op::PipelineCallSelectedPooled(id) => {
                let (kinds, identity) = self.selected_call(*id).ok_or_else(|| {
                    format!("{} references missing selected call metadata", location())
                })?;
                if self.call_arguments(kinds).is_none() {
                    return Err(format!("{} references missing call metadata", location()));
                }
                if self.callable_identity(identity).is_none() {
                    return Err("selected callable identity does not exist".into());
                }
                Ok(())
            }
            Op::SelectPooled(id) if self.select_cases(*id).is_none() => {
                Err(format!("{} references missing select metadata", location()))
            }
            Op::CallSelected { identity, .. } | Op::PipelineCallSelected { identity, .. }
                if self.callable_identity(*identity).is_none() =>
            {
                Err("selected callable identity does not exist".into())
            }
            Op::RecordModuleTag {
                declaration, tag, ..
            } if self
                .declarations
                .get(*declaration)
                .is_none_or(|declaration| declaration.tags.get(*tag).is_none()) =>
            {
                Err(format!(
                    "{} references missing module tag metadata",
                    location()
                ))
            }
            Op::Select(cases) if cases.is_empty() => {
                Err(format!("{} has no select cases", location()))
            }
            Op::SelectPooled(id)
                if self.select_cases(*id).is_some_and(<[SelectCase]>::is_empty) =>
            {
                Err(format!("{} has no select cases", location()))
            }
            Op::TryMatch {
                pattern,
                bindings,
                operands,
            } => {
                if operands.checked_add(1).is_none() || bindings.checked_add(1).is_none() {
                    return Err("match stack count is too large".into());
                }
                Self::validate_pattern(pattern, *operands)?;
                if Self::pattern_bindings(pattern) != Some(*bindings) {
                    return Err("match pattern binding count is invalid".into());
                }
                Ok(())
            }
            Op::TryMatchPooled {
                pattern,
                bindings,
                operands,
            } => {
                if operands.checked_add(1).is_none() || bindings.checked_add(1).is_none() {
                    return Err("match stack count is too large".into());
                }
                let pattern = self.match_pattern(*pattern).ok_or_else(|| {
                    format!("{} references missing match pattern metadata", location())
                })?;
                Self::validate_pattern(pattern, *operands)?;
                if Self::pattern_bindings(pattern) != Some(*bindings) {
                    return Err("match pattern binding count is invalid".into());
                }
                Ok(())
            }
            Op::MatchLocals {
                pattern, operands, ..
            } => Self::validate_local_list_pattern(pattern, *operands, chunk.locals),
            Op::MatchLocalsPooled {
                pattern, operands, ..
            } => {
                let pattern = self.match_pattern(*pattern).ok_or_else(|| {
                    format!("{} references missing match pattern metadata", location())
                })?;
                Self::validate_local_list_pattern(pattern, *operands, chunk.locals)
            }
            Op::MatchCase {
                pattern, operands, ..
            } => {
                if operands.checked_add(1).is_none() {
                    return Err("match stack count is too large".into());
                }
                Self::validate_pattern(pattern, *operands)?;
                Self::pattern_bindings(pattern)
                    .and_then(|bindings| bindings.checked_add(1))
                    .map(|_| ())
                    .ok_or_else(|| "match pattern binding count is invalid".into())
            }
            Op::MatchCasePooled {
                pattern, operands, ..
            } => {
                if operands.checked_add(1).is_none() {
                    return Err("match stack count is too large".into());
                }
                let pattern = self.match_pattern(*pattern).ok_or_else(|| {
                    format!("{} references missing match pattern metadata", location())
                })?;
                Self::validate_pattern(pattern, *operands)?;
                Self::pattern_bindings(pattern)
                    .and_then(|bindings| bindings.checked_add(1))
                    .map(|_| ())
                    .ok_or_else(|| "match pattern binding count is invalid".into())
            }
            Op::GetGlobal(_)
            | Op::DefineGlobal(_)
            | Op::SetGlobal(_)
            | Op::CallGlobal { .. }
            | Op::MakeClosure { .. }
            | Op::StructSchema(_)
            | Op::Struct(_)
            | Op::StructCopy(_)
            | Op::UpdateGlobal { .. }
            | Op::CopyGlobal { .. }
            | Op::CopyGlobalUpdate { .. }
            | Op::ReadIndex {
                source: ReadSource::Global(_),
            }
            | Op::ReadIndexConstant {
                source: ReadSource::Global(_),
                ..
            } => Err(format!("{} retains unpooled opcode metadata", location())),
            _ => Ok(()),
        }
    }

    /// A `MatchLocals` pattern is a list whose items each read a local.
    fn validate_local_list_pattern(
        pattern: &MatchPattern,
        operands: usize,
        locals: usize,
    ) -> Result<(), String> {
        let MatchPattern::List { items, .. } = pattern else {
            return Err("local match pattern is not a list".into());
        };
        if items.len() > locals {
            return Err("local match pattern reads a missing local".into());
        }
        Self::validate_pattern(pattern, operands)?;
        Self::pattern_bindings(pattern)
            .map(|_| ())
            .ok_or_else(|| "match pattern binding count is invalid".into())
    }

    fn validate_pattern(pattern: &MatchPattern, operands: usize) -> Result<(), String> {
        let operand = |index: usize| {
            (index < operands)
                .then_some(())
                .ok_or_else(|| format!("match pattern operand {index} does not exist"))
        };
        match pattern {
            MatchPattern::Literal(_) | MatchPattern::Wildcard | MatchPattern::Binding => Ok(()),
            MatchPattern::Enum(index) | MatchPattern::Pinned(index) => operand(*index),
            MatchPattern::At(pattern) => Self::validate_pattern(pattern, operands),
            MatchPattern::Alternatives(patterns) => patterns
                .iter()
                .try_for_each(|pattern| Self::validate_pattern(pattern, operands)),
            MatchPattern::List { items, .. } => items
                .iter()
                .try_for_each(|pattern| Self::validate_pattern(pattern, operands)),
            MatchPattern::Map { entries, .. } => entries.iter().try_for_each(|(key, pattern)| {
                if let MatchMapKey::Operand(index) = key {
                    operand(*index)?;
                }
                Self::validate_pattern(pattern, operands)
            }),
            MatchPattern::Constrained {
                pattern,
                constraint,
            } => {
                Self::validate_pattern(pattern, operands)?;
                Self::validate_match_type(constraint, operands)
            }
        }
    }

    fn validate_match_type(kind: &MatchType, operands: usize) -> Result<(), String> {
        Self::validate_match_type_in(kind, operands, 0)
    }

    /// Validates `kind` inside `recursive` enclosing recursive types.
    fn validate_match_type_in(
        kind: &MatchType,
        operands: usize,
        recursive: usize,
    ) -> Result<(), String> {
        let each = |kinds: &mut dyn Iterator<Item = &MatchType>, recursive| {
            for kind in kinds {
                Self::validate_match_type_in(kind, operands, recursive)?;
            }
            Ok(())
        };
        match kind {
            MatchType::List(Some(element)) => {
                Self::validate_match_type_in(element, operands, recursive)
            }
            MatchType::Map(Some((key, value))) => {
                Self::validate_match_type_in(key, operands, recursive)?;
                Self::validate_match_type_in(value, operands, recursive)
            }
            MatchType::Struct(Some(index)) => (*index < operands)
                .then_some(())
                .ok_or_else(|| format!("match pattern operand {index} does not exist")),
            MatchType::Union(members) | MatchType::Tuple(members) => {
                each(&mut members.iter(), recursive)
            }
            MatchType::Record(fields) => {
                each(&mut fields.iter().map(|(_, field)| field), recursive)
            }
            MatchType::Recursive(body) => {
                Self::validate_match_type_in(body, operands, recursive + 1)
            }
            MatchType::Recur(index) => (*index < recursive)
                .then_some(())
                .ok_or_else(|| format!("match recursion {index} has no enclosing type")),
            MatchType::Fields(base, fields) => {
                Self::validate_match_type_in(base, operands, recursive)?;
                each(&mut fields.iter().map(|(_, field)| field), recursive)
            }
            _ => Ok(()),
        }
    }

    fn pattern_bindings(pattern: &MatchPattern) -> Option<usize> {
        match pattern {
            MatchPattern::Literal(_)
            | MatchPattern::Enum(_)
            | MatchPattern::Wildcard
            | MatchPattern::Pinned(_) => Some(0),
            MatchPattern::Binding => Some(1),
            MatchPattern::At(pattern) => Self::pattern_bindings(pattern)?.checked_add(1),
            MatchPattern::Alternatives(patterns) => {
                let mut counts = patterns.iter().map(Self::pattern_bindings);
                let count = counts.next()??;
                counts.all(|next| next == Some(count)).then_some(count)
            }
            MatchPattern::List { items, rest } => items.iter().try_fold(
                usize::from(*rest == MatchRest::Binding),
                |count, pattern| count.checked_add(Self::pattern_bindings(pattern)?),
            ),
            MatchPattern::Map { entries, rest, .. } => entries.iter().try_fold(
                usize::from(*rest == MatchRest::Binding),
                |count, (_, pattern)| count.checked_add(Self::pattern_bindings(pattern)?),
            ),
            MatchPattern::Constrained { pattern, .. } => Self::pattern_bindings(pattern),
        }
    }

    /// Checks every reachable instruction's operand-stack height and scope
    /// depth. Jumps go forward (checked by `validate_op`), so one pass in
    /// instruction order sees every predecessor first, and only `recur`
    /// returns to instruction 0, with the entry state. Where paths join, the
    /// lowest height is kept. Each instruction keeps two integers, so memory
    /// is linear in the chunk's length.
    /// The instructions `op` continues at, with their stack heights, or
    /// `None` for a `recur` restart.
    fn successors(
        op: &Op,
        height: usize,
        remaining: usize,
        next: Option<(usize, usize)>,
    ) -> Option<Vec<(usize, usize)>> {
        Some(match op {
            Op::Return
            | Op::Throw
            | Op::MatchFailure { .. }
            | Op::CheckFailed(_)
            | Op::NotImplemented => Vec::new(),
            Op::Recur(_) | Op::RecurPooled(_) | Op::RecurPositional(_) => return None,
            Op::Jump(target) => vec![(*target, height)],
            Op::JumpIfFalse(target)
            | Op::JumpIfFalsePop(target)
            | Op::JumpIfProvided { target, .. } => [Some((*target, height)), next]
                .into_iter()
                .flatten()
                .collect(),
            // A failed match jumps with only the matched value left.
            Op::MatchCase { target, .. } | Op::MatchCasePooled { target, .. } => {
                [Some((*target, remaining + 1)), next]
                    .into_iter()
                    .flatten()
                    .collect()
            }
            // `MatchLocals` has no subject, so a failure leaves nothing.
            Op::MatchLocals { target, .. } | Op::MatchLocalsPooled { target, .. } => {
                [Some((*target, remaining)), next]
                    .into_iter()
                    .flatten()
                    .collect()
            }
            _ => next.into_iter().collect(),
        })
    }

    fn validate_stack(&self, chunk: &Chunk, initial_stack: usize) -> Result<(), String> {
        let states = self.stack_states(chunk, initial_stack)?;
        // A `recur` re-enters there with the stack as at the first
        // instruction and the frame's own scope.
        if let Some(entry) = chunk.recur_entry
            && !states.get(entry).is_some_and(|state| {
                state.is_some_and(|state| state.height == initial_stack && state.scope_depth == 0)
            })
        {
            return Err(format!(
                "function `{}` re-enters at instruction {entry}, which is not its entry state",
                chunk.name
            ));
        }
        Ok(())
    }

    /// Each instruction's verified state on entry, or `None` for an
    /// instruction no path reaches.
    fn stack_states(
        &self,
        chunk: &Chunk,
        initial_stack: usize,
    ) -> Result<Vec<Option<VerificationState>>, String> {
        if chunk.code.is_empty() {
            return Err(format!(
                "function `{}` falls through without Return",
                chunk.name
            ));
        }
        let entry = VerificationState {
            height: initial_stack,
            scope_depth: 0,
        };
        let mut states = vec![None; chunk.code.len()];
        states[0] = Some(entry);
        for (index, instruction) in chunk.code.iter().enumerate() {
            let Some(state) = states[index] else {
                continue;
            };
            let (pops, pushes) = self.stack_effect(&instruction.op);
            let Some(remaining) = state.height.checked_sub(pops) else {
                return Err(format!(
                    "function `{}` instruction {index} requires {pops} stack values, has {}",
                    chunk.name, state.height
                ));
            };
            let height = remaining.checked_add(pushes).ok_or_else(|| {
                format!(
                    "function `{}` instruction {index} has too many stack values",
                    chunk.name
                )
            })?;
            let scope_depth = match instruction.op {
                Op::EnterScope => state.scope_depth.checked_add(1).ok_or_else(|| {
                    format!(
                        "function `{}` instruction {index} has too many scopes",
                        chunk.name
                    )
                })?,
                Op::LeaveScope => state.scope_depth.checked_sub(1).ok_or_else(|| {
                    format!(
                        "function `{}` instruction {index} leaves no active scope",
                        chunk.name
                    )
                })?,
                _ => state.scope_depth,
            };
            let next = (index + 1 < chunk.code.len()).then_some((index + 1, height));
            // `recur` restarts at instruction 0 with the entry state, which
            // that instruction already has.
            let Some(successors) = Self::successors(&instruction.op, height, remaining, next)
            else {
                continue;
            };
            if successors.is_empty()
                && !matches!(
                    instruction.op,
                    Op::Return
                        | Op::Throw
                        | Op::MatchFailure { .. }
                        | Op::CheckFailed(_)
                        | Op::NotImplemented
                )
            {
                return Err(format!(
                    "function `{}` instruction {index} falls through without Return",
                    chunk.name
                ));
            }
            for (successor, height) in successors {
                match &mut states[successor] {
                    Some(existing) => {
                        if existing.scope_depth != scope_depth {
                            return Err(format!(
                                "function `{}` instruction {successor} has inconsistent scope depth",
                                chunk.name
                            ));
                        }
                        existing.height = existing.height.min(height);
                    }
                    slot @ None => {
                        *slot = Some(VerificationState {
                            height,
                            scope_depth,
                        });
                    }
                }
            }
        }
        Ok(states)
    }

    /// Chunk `index` as verification sees it, for the native tier's lift:
    /// each instruction unpacked, with its operand-stack height on entry and
    /// the stack effect and successors verification gives it. Every chunk
    /// starts with `arity + 1` values below its own, as verification assumes
    /// of a function; the module body has none, which only means its
    /// heights here are one higher than its own verification's.
    ///
    /// # Errors
    ///
    /// Returns a message when the chunk is missing or does not verify.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    pub fn verified_chunk(&self, index: usize) -> Result<VerifiedChunk, String> {
        let compiled = self
            .chunk(index)
            .ok_or_else(|| format!("missing function chunk {index}"))?;
        let chunk = Self::unpack_chunk(compiled)?;
        let initial_height = chunk
            .arity
            .checked_add(1)
            .ok_or_else(|| format!("function `{}` has too many parameters", chunk.name))?;
        let states = self.stack_states(&chunk, initial_height)?;
        let instructions = chunk
            .code
            .into_iter()
            .zip(states)
            .enumerate()
            .map(|(index, (instruction, state))| {
                let (pops, pushes) = self.stack_effect(&instruction.op);
                let (height, successors) = match state {
                    Some(state) => {
                        let remaining = state.height - pops;
                        let next = (index + 1 < compiled.code.len())
                            .then_some((index + 1, remaining + pushes));
                        let successors =
                            Self::successors(&instruction.op, remaining + pushes, remaining, next);
                        (Some(state.height), successors)
                    }
                    None => (None, Some(Vec::new())),
                };
                VerifiedInstruction {
                    op: instruction.op,
                    span: instruction.span,
                    height,
                    pops,
                    pushes,
                    recurs: successors.is_none(),
                    successors: successors.unwrap_or_default(),
                }
            })
            .collect();
        Ok(VerifiedChunk {
            name: chunk.name,
            arity: chunk.arity,
            locals: chunk.locals,
            initial_height,
            exact_positional: compiled.binds_full_positional_calls,
            recur_entry: chunk.recur_entry,
            constants: chunk.constants,
            instructions,
        })
    }

    #[allow(clippy::too_many_lines)]
    fn stack_effect(&self, op: &Op) -> (usize, usize) {
        match op {
            Op::Constant(_)
            | Op::Nil
            | Op::True
            | Op::False
            | Op::GetLocal(_)
            | Op::LocalConstantBinary { .. }
            | Op::GetCapture(_)
            | Op::GetGlobal(_)
            | Op::GetGlobalPooled(_)
            | Op::ReadIndexConstant { .. }
            | Op::MakeClosure { .. }
            | Op::MakeClosurePooled { .. } => (0, 1),
            Op::Interpolate(parts) => (parts.len().saturating_sub(1), 1),
            Op::InterpolatePooled(id) => (
                self.interpolation(*id)
                    .expect("validated interpolation metadata")
                    .len()
                    .saturating_sub(1),
                1,
            ),
            Op::Pop
            | Op::SetLocal(_)
            | Op::SetCapture(_)
            | Op::DefineGlobal(_)
            | Op::DefineGlobalPooled(_)
            | Op::SetGlobal(_)
            | Op::SetGlobalPooled(_)
            | Op::DefineMapGlobals
            | Op::Defer { .. }
            | Op::JumpIfFalsePop(_)
            | Op::Throw
            | Op::Return => (1, 0),
            Op::Duplicate => (1, 2),
            Op::RecordModuleTag { arguments, .. } => (*arguments, 0),
            Op::List(count) | Op::CallGlobal { count, .. } | Op::CallGlobalPooled { count, .. } => {
                (*count, 1)
            }
            Op::ListSpread(spreads) => (spreads.len(), 1),
            Op::ListSpreadPooled(id) => (
                self.list_spread(*id)
                    .expect("validated list spread metadata")
                    .len(),
                1,
            ),
            Op::Map(count) => (count.saturating_mul(2), 1),
            Op::StructSchema(fields) => {
                (fields.iter().filter(|field| field.has_default).count(), 1)
            }
            Op::StructSchemaPooled(id) => (
                self.schema_fields(*id)
                    .expect("validated schema field metadata")
                    .iter()
                    .filter(|field| field.has_default)
                    .count(),
                1,
            ),
            Op::Struct(fields) | Op::StructCopy(fields) | Op::CopyGlobal { fields, .. } => {
                (fields.len() + 1, 1)
            }
            Op::StructPooled(id)
            | Op::StructCopyPooled(id)
            | Op::CopyGlobalPooled { fields: id, .. } => (
                self.struct_fields(*id)
                    .expect("validated struct field metadata")
                    .len()
                    + 1,
                1,
            ),
            // The base, every replacement but the last, and the last's two
            // operands.
            Op::CopyGlobalUpdate { fields, .. } => (fields.len() + 2, 1),
            Op::CopyGlobalUpdatePooled { fields: id, .. } => (
                self.struct_fields(*id)
                    .expect("validated struct field metadata")
                    .len()
                    + 2,
                1,
            ),
            Op::CombineOverloads
            | Op::GetIndex
            | Op::UpdateGlobal { .. }
            | Op::UpdateGlobalPooled { .. }
            | Op::UpdateCapture { .. }
            | Op::Add
            | Op::AddNum
            | Op::Subtract
            | Op::SubtractNum
            | Op::Multiply
            | Op::MultiplyNum
            | Op::Divide
            | Op::DivideNum
            | Op::Modulo
            | Op::ModuloNum
            | Op::BitAnd
            | Op::BitOr
            | Op::BitXor
            | Op::ShiftLeft
            | Op::ShiftRight
            | Op::ListAppend
            | Op::ListPrepend
            | Op::Equal
            | Op::Greater
            | Op::GreaterNum
            | Op::Less
            | Op::LessNum
            | Op::GuardGreater
            | Op::GuardLess => (2, 1),
            Op::GetSlice {
                has_start,
                has_end,
                has_step,
            } => (
                1 + usize::from(*has_start) + usize::from(*has_end) + usize::from(*has_step),
                1,
            ),
            Op::Negate
            | Op::Not
            | Op::BitNot
            | Op::Spawn
            | Op::Fork
            | Op::SelectApply
            | Op::GetIndexConstant(_)
            | Op::ReadIndex { .. }
            | Op::ConstantBinary { .. } => (1, 1),
            Op::Jump(_)
            | Op::JumpIfFalse(_)
            | Op::JumpIfProvided { .. }
            | Op::EnterScope
            | Op::LeaveScope
            | Op::MatchFailure { .. }
            | Op::CheckFailed(_)
            | Op::CheckKinds { .. }
            | Op::NotImplemented => (0, 0),
            Op::Call(count) | Op::CallPositional(count) | Op::CallPositionalProven(count) => {
                (count.checked_add(1).unwrap_or(0), 1)
            }
            Op::CallSpread(kinds) | Op::CallSelected { kinds, .. } => (kinds.len() + 1, 1),
            Op::CallSpreadPooled(id) => (
                self.call_arguments(*id)
                    .expect("validated call metadata")
                    .len()
                    + 1,
                1,
            ),
            Op::CallSelectedPooled(id) => (
                self.call_arguments(
                    self.selected_call(*id)
                        .expect("validated selected call metadata")
                        .0,
                )
                .expect("validated call metadata")
                .len()
                    + 1,
                1,
            ),
            Op::PipelineCall(kinds) | Op::PipelineCallSelected { kinds, .. } => {
                (kinds.len() + 2, 1)
            }
            Op::PipelineCallPooled(id) => (
                self.call_arguments(*id)
                    .expect("validated call metadata")
                    .len()
                    + 2,
                1,
            ),
            Op::PipelineCallSelectedPooled(id) => (
                self.call_arguments(
                    self.selected_call(*id)
                        .expect("validated selected call metadata")
                        .0,
                )
                .expect("validated call metadata")
                .len()
                    + 2,
                1,
            ),
            Op::Import(kinds) => (kinds.len(), 1),
            Op::ImportPooled(id) => (
                self.call_arguments(*id)
                    .expect("validated call metadata")
                    .len(),
                1,
            ),
            Op::Nursery { has_limit } => (1 + usize::from(*has_limit), 1),
            Op::Select(cases) => (
                cases
                    .iter()
                    .map(|case| match case {
                        SelectCase::Receive { has_handler }
                        | SelectCase::After { has_handler }
                        | SelectCase::Await { has_handler } => 1 + usize::from(*has_handler),
                        SelectCase::Send { has_handler } => 2 + usize::from(*has_handler),
                        SelectCase::Default { has_handler } => usize::from(*has_handler),
                    })
                    .sum(),
                1,
            ),
            Op::SelectPooled(id) => (
                self.select_cases(*id)
                    .expect("validated select metadata")
                    .iter()
                    .map(|case| match case {
                        SelectCase::Receive { has_handler }
                        | SelectCase::After { has_handler }
                        | SelectCase::Await { has_handler } => 1 + usize::from(*has_handler),
                        SelectCase::Send { has_handler } => 2 + usize::from(*has_handler),
                        SelectCase::Default { has_handler } => usize::from(*has_handler),
                    })
                    .sum(),
                1,
            ),
            Op::TryMatch {
                bindings, operands, ..
            }
            | Op::TryMatchPooled {
                bindings, operands, ..
            } => (operands + 1, bindings + 1),
            // The value under the operands stays; the effect is the success
            // path's, and `validate_stack` gives the failure jump its own.
            Op::MatchCase {
                pattern, operands, ..
            } => (
                operands + 1,
                Self::pattern_bindings(pattern).expect("validated match pattern") + 1,
            ),
            Op::MatchLocals {
                pattern, operands, ..
            } => (
                *operands,
                Self::pattern_bindings(pattern).expect("validated match pattern"),
            ),
            Op::MatchLocalsPooled {
                pattern, operands, ..
            } => (
                *operands,
                Self::pattern_bindings(
                    self.match_pattern(*pattern)
                        .expect("validated match pattern metadata"),
                )
                .expect("validated match pattern"),
            ),
            Op::MatchCasePooled {
                pattern, operands, ..
            } => (
                operands + 1,
                Self::pattern_bindings(
                    self.match_pattern(*pattern)
                        .expect("validated match pattern metadata"),
                )
                .expect("validated match pattern")
                    + 1,
            ),
            Op::Recur(kinds) => (kinds.len(), 0),
            Op::RecurPooled(id) => (
                self.call_arguments(*id)
                    .expect("validated call metadata")
                    .len(),
                0,
            ),
            Op::RecurPositional(count) => (*count, 0),
        }
    }
}

/// Experimental bytecode assembly surface used by the source frontend.
///
/// The builder is deliberately small: it transfers compiler-produced chunks
/// and module metadata into a checked [`Program`]. It is an unstable in-process
/// boundary, not a portable bytecode format or a stable embedding API.
#[doc(hidden)]
pub struct ProgramBuilder {
    program: Program,
}

impl ProgramBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self {
            program: Program::new(),
        }
    }

    pub fn add_chunk(&mut self, chunk: Chunk) -> usize {
        self.program.add_chunk(chunk)
    }

    pub fn set_bindings(&mut self, bindings: Vec<String>) {
        self.program.set_bindings(bindings);
    }

    pub fn set_declarations(&mut self, declarations: Vec<ModuleDeclaration>) {
        self.program.set_declarations(declarations);
    }

    pub fn set_exports(&mut self, exports: Vec<String>) {
        self.program.set_exports(exports);
    }

    pub fn set_entrypoint(&mut self, entrypoint: Option<Entrypoint>) {
        self.program.set_entrypoint(entrypoint);
    }

    pub fn set_callable_identities(&mut self, identities: Vec<CallableIdentity>) {
        self.program.set_callable_identities(identities);
    }

    #[must_use]
    pub fn finish(self) -> Program {
        self.program
    }
}

impl Default for ProgramBuilder {
    fn default() -> Self {
        Self::new()
    }
}
