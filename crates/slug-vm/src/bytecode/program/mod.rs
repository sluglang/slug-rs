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
use super::op::{CallArgumentKind, Op};

mod packing;
mod verify;

#[cfg(feature = "native-hooks")]
pub use verify::VerifiedChunk;
#[cfg(feature = "native-hooks")]
pub use verify::VerifiedInstruction;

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
        Self {
            bindings,
            declarations,
            exports,
            entrypoint,
            callable_identities,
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

    /// Adds `chunk`. Each call indexes the spans the program already holds, so
    /// a program of many chunks is built through [`ProgramBuilder`], which
    /// keeps that index.
    pub fn add_chunk(&mut self, chunk: Chunk) -> usize {
        let mut interner = Interner::of(self);
        self.add_interned_chunk(&mut interner, chunk)
    }

    fn add_interned_chunk(&mut self, interner: &mut Interner, mut chunk: Chunk) -> usize {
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
            .map(|span| interner.span(self, span))
            .collect::<Vec<_>>();
        for instruction in &mut chunk.code {
            if let Some(span) = instruction.span {
                instruction.span = span_remap.get(span.index()).copied().or(Some(span));
            }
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

    /// The module-level name numbered `id`, for the native tier to know
    /// which calls may measure a length.
    #[doc(hidden)]
    #[must_use]
    pub fn module_name_of(&self, id: u32) -> Option<&str> {
        self.global_name(GlobalNameId::new(id))
    }

    /// The line and column of instruction `ip` of chunk `chunk`, for the
    /// native tier to say where what it refuses is written.
    #[doc(hidden)]
    #[must_use]
    pub fn instruction_position(&self, chunk: usize, ip: usize) -> Option<(u32, u32)> {
        let span = self.span(self.chunk(chunk)?.code.get(ip)?.span?)?;
        Some((span.line, span.column))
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

    /// The id of a global name, added if it is new.
    ///
    /// # Panics
    ///
    /// Panics if the pool would outgrow the ids instructions can hold.
    pub fn intern_global_name(&mut self, name: String) -> GlobalNameId {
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

    /// Adds metadata an instruction refers to, returning its id.
    ///
    /// # Panics
    ///
    /// Panics if the pool would outgrow the ids instructions can hold.
    pub fn push_capture_list(&mut self, captures: Vec<Capture>) -> CaptureListId {
        let id = CaptureListId(
            u32::try_from(self.capture_lists.len())
                .expect("private program has too many capture lists"),
        );
        self.capture_lists.push(captures);
        id
    }

    /// Adds metadata an instruction refers to, returning its id.
    ///
    /// # Panics
    ///
    /// Panics if the pool would outgrow the ids instructions can hold.
    pub fn push_schema_fields(&mut self, fields: SchemaFields) -> SchemaFieldsId {
        let id = SchemaFieldsId(
            u32::try_from(self.schema_fields.len())
                .expect("private program has too many schema field lists"),
        );
        self.schema_fields.push(fields);
        id
    }

    /// Adds metadata an instruction refers to, returning its id.
    ///
    /// # Panics
    ///
    /// Panics if the pool would outgrow the ids instructions can hold.
    pub fn push_struct_fields(&mut self, fields: Vec<String>) -> StructFieldsId {
        let id = StructFieldsId(
            u32::try_from(self.struct_fields.len())
                .expect("private program has too many struct field lists"),
        );
        self.struct_fields.push(fields);
        id
    }

    /// Adds metadata an instruction refers to, returning its id.
    ///
    /// # Panics
    ///
    /// Panics if the pool would outgrow the ids instructions can hold.
    pub fn push_match_pattern(&mut self, pattern: MatchPattern) -> MatchPatternId {
        let id = MatchPatternId(
            u32::try_from(self.match_patterns.len())
                .expect("private program has too many match patterns"),
        );
        self.match_patterns.push(pattern);
        id
    }

    /// Adds metadata an instruction refers to, returning its id.
    ///
    /// # Panics
    ///
    /// Panics if the pool would outgrow the ids instructions can hold.
    pub fn push_interpolation(&mut self, values: Vec<String>) -> InterpolationId {
        let id = InterpolationId(
            u32::try_from(self.interpolations.len()).expect("too many interpolations"),
        );
        self.interpolations.push(values);
        id
    }

    /// Adds metadata an instruction refers to, returning its id.
    ///
    /// # Panics
    ///
    /// Panics if the pool would outgrow the ids instructions can hold.
    pub fn push_list_spread(&mut self, values: Vec<bool>) -> ListSpreadId {
        let id =
            ListSpreadId(u32::try_from(self.list_spreads.len()).expect("too many list spreads"));
        self.list_spreads.push(values);
        id
    }

    /// Adds metadata an instruction refers to, returning its id.
    ///
    /// # Panics
    ///
    /// Panics if the pool would outgrow the ids instructions can hold.
    pub fn push_call_arguments(&mut self, values: Vec<CallArgumentKind>) -> CallArgumentsId {
        let id = CallArgumentsId(
            u32::try_from(self.call_arguments.len()).expect("too many call descriptors"),
        );
        self.call_arguments.push(values);
        id
    }

    /// Adds metadata an instruction refers to, returning its id.
    ///
    /// # Panics
    ///
    /// Panics if the pool would outgrow the ids instructions can hold.
    pub fn push_selected_call(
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

    /// Adds metadata an instruction refers to, returning its id.
    ///
    /// # Panics
    ///
    /// Panics if the pool would outgrow the ids instructions can hold.
    pub fn push_select_cases(&mut self, values: Vec<SelectCase>) -> SelectCasesId {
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
/// The builder is deliberately small: it interns the metadata that
/// instructions refer to by id while the compiler emits them, and collects
/// compiled chunks and module metadata into a checked [`Program`]. It is an unstable in-process
/// boundary, not a portable bytecode format or a stable embedding API.
#[doc(hidden)]
pub struct ProgramBuilder {
    program: Program,
    interner: Interner,
}

/// Where each source path and span already is in a program's tables. Only
/// adding chunks reads it, so a finished program does not carry it.
#[derive(Default)]
struct Interner {
    sources: HashMap<Arc<str>, SourceId>,
    spans: HashMap<SourceSpan, SpanId>,
}

impl Interner {
    #[allow(clippy::cast_possible_truncation)] // The tables were built with u32 ids.
    fn of(program: &Program) -> Self {
        Self {
            sources: program
                .sources
                .iter()
                .enumerate()
                .map(|(index, source)| (source.clone(), SourceId(index as u32)))
                .collect(),
            spans: program
                .spans
                .iter()
                .cloned()
                .enumerate()
                .map(|(index, span)| (span, SpanId(index as u32)))
                .collect(),
        }
    }

    fn span(&mut self, program: &mut Program, span: SourceSpan) -> SpanId {
        let source = self.source(program, span.path);
        let span = SourceSpan {
            path: program.sources[source.index()].clone(),
            line: span.line,
            column: span.column,
        };
        if let Some(id) = self.spans.get(&span) {
            return *id;
        }
        let id = SpanId(
            u32::try_from(program.spans.len()).expect("private program has too many source spans"),
        );
        program.spans.push(span.clone());
        self.spans.insert(span, id);
        id
    }

    fn source(&mut self, program: &mut Program, path: Arc<str>) -> SourceId {
        if let Some(id) = self.sources.get(&path) {
            return *id;
        }
        let id = SourceId(
            u32::try_from(program.sources.len())
                .expect("private program has too many source paths"),
        );
        program.sources.push(path.clone());
        self.sources.insert(path, id);
        id
    }
}

impl ProgramBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self {
            program: Program::new(),
            interner: Interner::default(),
        }
    }

    pub fn add_chunk(&mut self, chunk: Chunk) -> usize {
        self.program.add_interned_chunk(&mut self.interner, chunk)
    }

    /// As [`Program::intern_global_name`].
    ///
    /// # Panics
    ///
    /// As that function does.
    pub fn intern_global_name(&mut self, name: String) -> GlobalNameId {
        self.program.intern_global_name(name)
    }

    /// As [`Program::push_capture_list`].
    ///
    /// # Panics
    ///
    /// As that function does.
    pub fn push_capture_list(&mut self, captures: Vec<Capture>) -> CaptureListId {
        self.program.push_capture_list(captures)
    }

    /// As [`Program::push_schema_fields`].
    ///
    /// # Panics
    ///
    /// As that function does.
    pub fn push_schema_fields(&mut self, fields: SchemaFields) -> SchemaFieldsId {
        self.program.push_schema_fields(fields)
    }

    /// As [`Program::push_struct_fields`].
    ///
    /// # Panics
    ///
    /// As that function does.
    pub fn push_struct_fields(&mut self, fields: Vec<String>) -> StructFieldsId {
        self.program.push_struct_fields(fields)
    }

    /// As [`Program::push_match_pattern`].
    ///
    /// # Panics
    ///
    /// As that function does.
    pub fn push_match_pattern(&mut self, pattern: MatchPattern) -> MatchPatternId {
        self.program.push_match_pattern(pattern)
    }

    /// As [`Program::push_interpolation`].
    ///
    /// # Panics
    ///
    /// As that function does.
    pub fn push_interpolation(&mut self, values: Vec<String>) -> InterpolationId {
        self.program.push_interpolation(values)
    }

    /// As [`Program::push_list_spread`].
    ///
    /// # Panics
    ///
    /// As that function does.
    pub fn push_list_spread(&mut self, values: Vec<bool>) -> ListSpreadId {
        self.program.push_list_spread(values)
    }

    /// As [`Program::push_call_arguments`].
    ///
    /// # Panics
    ///
    /// As that function does.
    pub fn push_call_arguments(&mut self, values: Vec<CallArgumentKind>) -> CallArgumentsId {
        self.program.push_call_arguments(values)
    }

    /// As [`Program::push_selected_call`].
    ///
    /// # Panics
    ///
    /// As that function does.
    pub fn push_selected_call(
        &mut self,
        values: Vec<CallArgumentKind>,
        identity: usize,
    ) -> SelectedCallId {
        self.program.push_selected_call(values, identity)
    }

    /// As [`Program::push_select_cases`].
    ///
    /// # Panics
    ///
    /// As that function does.
    pub fn push_select_cases(&mut self, values: Vec<SelectCase>) -> SelectCasesId {
        self.program.push_select_cases(values)
    }

    /// The field names a struct instruction refers to.
    #[must_use]
    pub fn struct_fields(&self, id: StructFieldsId) -> Option<&[String]> {
        self.program.struct_fields(id)
    }

    /// As [`Program::global_name`].
    #[must_use]
    pub fn global_name(&self, id: GlobalNameId) -> Option<&str> {
        self.program.global_name(id)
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
