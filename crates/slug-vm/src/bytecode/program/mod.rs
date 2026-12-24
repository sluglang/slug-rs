//! A program: its chunks, the metadata pools instructions refer to, and its
//! module records. This module builds and reads it; its children hold the
//! rest:
//!
//! - `packing`: instructions to and from the compact form chunks store.
//! - `verify`: the checks a program passes before the VM runs it.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem;

use crate::CallableIdentity;
use crate::platform::HashMap;

use super::chunk::{Chunk, CompiledChunk, PackedInstruction};
use super::liveness;
use super::metadata::{
    CallArgumentsId, Capture, CaptureListId, Constant, GlobalNameId, InterpolationId, ListSpreadId,
    MatchPattern, MatchPatternId, ModuleDeclaration, ParameterSignature, SchemaFields,
    SchemaFieldsId, SelectCase, SelectCasesId, SelectedCallId, SourceId, SourceSpan, SpanId,
    StructFieldsId,
};
use super::op::{CallArgumentKind, Op, ReadSource};

mod packing;
mod verify;

#[cfg(feature = "native-hooks")]
pub use verify::VerifiedChunk;
#[cfg(feature = "native-hooks")]
pub use verify::VerifiedInstruction;

/// All code available to a VM invocation.
/// What a simple pattern tests of a value: see
/// [`Program::native_simple_pattern`].
#[cfg(feature = "native-hooks")]
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub enum NativeSimpleTest {
    Always,
    Nil,
    Bool(bool),
    Int(i64),
    /// A string equal to the one in the pattern at this address.
    Str(usize),
    /// A value of one of these `check_kinds` bits.
    Kinds(u32),
}

/// What a parameter's pattern tests: see
/// [`Program::native_parameter_items`].
#[cfg(feature = "native-hooks")]
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeParameterItem {
    /// `_`: anything, binding nothing.
    Ignore,
    /// A name: anything, bound.
    Bind,
    /// `[]`: a list with no elements.
    EmptyList,
    /// `[head, ...tail]`: a list with an element, binding it and the rest.
    HeadTail,
}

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
    schema_fields: Vec<SchemaFields>,
    struct_fields: Vec<Vec<String>>,
    /// The shape of the maps `Record` makes of each field list, which
    /// has one when its names are distinct and few enough.
    field_shapes: Vec<Option<crate::sync::Code<crate::collections::Shape>>>,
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
        schema_fields: Vec<SchemaFields>,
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
            field_shapes: struct_fields
                .iter()
                .map(|names| crate::collections::Shape::of_names(names))
                .collect(),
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
        // The keys of a record's shape too, so that a read of a field by
        // its constant finds the key by pointer.
        self.field_shapes = self
            .struct_fields
            .iter()
            .map(|names| {
                let keys = names
                    .iter()
                    .map(|name| match shared.get(name.as_str()) {
                        Some(crate::Value::Str(text)) => text.clone(),
                        _ => crate::collections::Str::from(name.as_str()),
                    })
                    .collect::<Vec<_>>();
                let distinct = names
                    .iter()
                    .enumerate()
                    .all(|(index, name)| !names[..index].contains(name));
                distinct
                    .then(|| crate::collections::Shape::new(keys))
                    .flatten()
            })
            .collect();
    }

    pub(crate) fn contains_non_finite_number(&self) -> bool {
        self.chunks.iter().any(|chunk| {
            chunk.constants.iter().any(|constant| match constant {
                Constant::Value(value) => value.contains_non_finite_number(),
                Constant::Function(_) => false,
            })
        })
    }

    pub(crate) fn cslug_chunks(&self) -> &[CompiledChunk] {
        &self.chunks
    }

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
        &[SchemaFields],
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
            + self.schema_fields.capacity() * mem::size_of::<SchemaFields>()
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

    pub(crate) fn schema_fields(&self, id: SchemaFieldsId) -> Option<&SchemaFields> {
        self.schema_fields.get(id.index())
    }

    pub(crate) fn struct_fields(&self, id: StructFieldsId) -> Option<&[String]> {
        self.struct_fields.get(id.index()).map(Vec::as_slice)
    }
    /// The shape of the maps the field list `id` makes, if it has one.
    pub(crate) fn field_shape(
        &self,
        id: StructFieldsId,
    ) -> Option<&crate::sync::Code<crate::collections::Shape>> {
        self.field_shapes.get(id.index())?.as_ref()
    }

    /// What pattern `id` tests when native code can test it with no help
    /// from the runtime, and whether it binds the value: a literal of
    /// `nil`, a boolean, an integer, or a string; any value; or a value of
    /// one of some kinds, which no `Binding` module reference is.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_simple_pattern(&self, id: MatchPatternId) -> Option<(NativeSimpleTest, bool)> {
        use super::metadata::MatchType;
        use crate::value::check_kinds as kinds;
        let pattern = self.match_pattern(id)?;
        let (inner, constraint) = match pattern {
            MatchPattern::Constrained {
                pattern,
                constraint,
            } => (&**pattern, Some(constraint)),
            pattern => (pattern, None),
        };
        let binds = match inner {
            MatchPattern::Binding => true,
            MatchPattern::Wildcard => false,
            MatchPattern::Literal(_) if constraint.is_none() => false,
            _ => return None,
        };
        let test = match (inner, constraint) {
            (MatchPattern::Literal(crate::Value::Nil), None) => NativeSimpleTest::Nil,
            (MatchPattern::Literal(crate::Value::Bool(value)), None) => {
                NativeSimpleTest::Bool(*value)
            }
            (MatchPattern::Literal(crate::Value::Int(value)), None) => {
                NativeSimpleTest::Int(*value)
            }
            (MatchPattern::Literal(value @ crate::Value::Str(_)), None) => {
                NativeSimpleTest::Str(core::ptr::from_ref(value) as usize)
            }
            (_, None) => NativeSimpleTest::Always,
            (_, Some(constraint)) => NativeSimpleTest::Kinds(match constraint {
                MatchType::Nil => kinds::NIL,
                MatchType::Bool => kinds::BOOL,
                MatchType::Num => kinds::NUM,
                MatchType::Str => kinds::STR,
                MatchType::Bytes => kinds::BYTES,
                MatchType::List(None) => kinds::LIST,
                MatchType::Map(None) => kinds::MAP,
                _ => return None,
            }),
        };
        Some((test, binds))
    }

    /// What each parameter's pattern of parameter-list pattern `id` tests,
    /// when every one is of a kind native code tests with no help from the
    /// runtime: `None` otherwise.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_parameter_items(&self, id: MatchPatternId) -> Option<Vec<NativeParameterItem>> {
        use super::metadata::MatchRest;
        let MatchPattern::List { items, .. } = self.match_pattern(id)? else {
            return None;
        };
        items
            .iter()
            .map(|item| match item {
                MatchPattern::Wildcard => Some(NativeParameterItem::Ignore),
                MatchPattern::Binding => Some(NativeParameterItem::Bind),
                MatchPattern::List { items, rest } => match (items.as_slice(), rest) {
                    ([], MatchRest::None) => Some(NativeParameterItem::EmptyList),
                    ([MatchPattern::Binding], MatchRest::Binding) => {
                        Some(NativeParameterItem::HeadTail)
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }

    /// Whether global name `id` is `name`, for native code deciding where
    /// a call may be of a builtin.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_global_is(&self, id: GlobalNameId, name: &str) -> bool {
        self.global_name(id) == Some(name)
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
    /// Where constant `constant` of chunk `chunk` keeps its key value and
    /// its index hint, as addresses, for native code that reads by them.
    /// They stay valid as long as the program does.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_index_site(&self, chunk: usize, constant: usize) -> Option<(usize, usize)> {
        let chunk = self.chunk(chunk)?;
        let Some(Constant::Value(key)) = chunk.constants.get(constant) else {
            return None;
        };
        let hint = chunk.index_hints.get(constant)?;
        Some((
            core::ptr::from_ref(key) as usize,
            core::ptr::from_ref(hint) as usize,
        ))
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
            Op::StructSchema { case, fields } => Some(Op::StructSchemaPooled(
                self.push_schema_fields(SchemaFields {
                    case: case.take(),
                    fields: mem::take(fields),
                }),
            )),
            Op::Struct(fields) => {
                Some(Op::StructPooled(self.push_struct_fields(mem::take(fields))))
            }
            Op::Record(fields) => {
                Some(Op::RecordPooled(self.push_struct_fields(mem::take(fields))))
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

    fn push_schema_fields(&mut self, fields: SchemaFields) -> SchemaFieldsId {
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
        self.field_shapes
            .push(crate::collections::Shape::of_names(&fields));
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
