//! Lowering a checked module to bytecode. `Compiler` holds what the
//! semantic analysis recorded and the program being built; this module
//! compiles the module as a whole and dispatches each expression, giving the
//! larger kinds to a `compile_<kind>` method in a child module:
//!
//! - `module`: the entrypoint, tags, struct schemas, and exported declarations.
//! - `declarations`: `val` and `var`, assignments, and enums.
//! - `functions`: function literals, tail position, and scoped `defer`s.
//! - `calls`: calls, pipeline calls, and callable identities.
//! - `operators`: binary operations, comparisons, indexes, and slices.
//! - `branches`: `if` and the jumps a condition branches by.
//! - `control`: `defer` and `onerror`, nurseries, spawns, and `select`.
//! - `patterns`: `match` cases and destructuring patterns.
//! - `checks`: runtime checks at typed boundaries.

use crate::fxhash::{HashMap, HashSet};
use std::collections::BTreeMap;

use slug_vm::{
    CallableIdentity, Chunk, ForeignResourceSignature, ModuleDeclaration, ModuleTag, Op, Program,
    ProgramBuilder, SourceSpan, Value,
};

use super::ast::{Binary, CallArgument, Expr, ExprKind, ListElement, Pattern, Prefix, StringPart};
use super::environment::{BoundaryCheck, CheckPlace, InterfaceImport, SemanticAnalysis};
use super::state::{Binding, State};
use super::{SourceEdit, SourceError, SourceErrorCode, SourceRange};

mod branches;
mod calls;
mod checks;
mod control;
mod declarations;
mod functions;
mod module;
mod operators;
mod patterns;

use branches::IfForm;
use calls::foreign_arity;
use functions::{contains_scoped_defer, hoist_functions};
use patterns::pattern_bindings;

pub(super) struct Compiler {
    path: String,
    expressions: std::rc::Rc<Vec<Expr>>,
    chunks: Vec<Chunk>,
    /// The name a `val` gives the function literal about to be compiled,
    /// taken by it so a nested function does not share it.
    function_name: Option<String>,
    /// The names chunks have taken: a program names each only once.
    chunk_names: HashSet<String>,
    globals: HashMap<String, bool>,
    /// What each imported module exports, for an error about an unknown name.
    import_exports: BTreeMap<String, Vec<String>>,
    callable_globals: HashSet<String>,
    /// The functions this module declares at its top level, which calls
    /// read by name after their arguments (`CallGlobal`).
    module_functions: HashSet<String>,
    /// Whether a builtin's name that the module does not bind still means
    /// the builtin when the code runs.
    fixed_builtins: bool,
    declarations: Vec<ModuleDeclaration>,
    selected_calls: HashMap<SourceSpan, CallableIdentity>,
    proven_calls: HashSet<SourceSpan>,
    uncheckable_parameters: HashMap<SourceSpan, HashMap<usize, crate::source::semantic::Type>>,
    unchecked_calls: HashSet<SourceSpan>,
    interface_imports: HashMap<SourceSpan, InterfaceImport>,
    function_identities: HashMap<SourceSpan, CallableIdentity>,
    foreign_identities: HashMap<SourceSpan, CallableIdentity>,
    foreign_resource_signatures: HashMap<SourceSpan, ForeignResourceSignature>,
    match_constraints: HashMap<SourceSpan, Vec<Option<super::semantic::Type>>>,
    pattern_constraints: HashMap<SourceSpan, super::semantic::Type>,
    expression_types: HashMap<SourceSpan, super::semantic::Type>,
    /// The runtime checks the checker recorded, by the site that makes them.
    boundary_checks: HashMap<SourceSpan, Vec<BoundaryCheck>>,
    callable_identities: Vec<CallableIdentity>,
    guard_comparisons: bool,
    /// The names the runtime provides to every module, when they are known
    /// at compile time. A name that is neither these nor declared is then
    /// an error; otherwise it is looked up when it runs.
    implicit_globals: Option<HashSet<String>>,
    /// The name the module is imported by, which its enum values carry.
    module_name: Option<String>,
    /// The names `{*}` declarations define, when they are known.
    selected_globals: Option<HashSet<String>>,
    /// The bytes of each asset the module names, read before analysis.
    assets: super::assets::Assets,
}

/// Rejects `import("slug.builtin")`: the builtins' contract is not a module,
/// and its names are already in every module.
fn reject_builtin_import(arguments: &[CallArgument]) -> Result<(), SourceError> {
    for argument in arguments {
        if let CallArgument::Positional(
            argument @ Expr {
                kind: ExprKind::Value(Value::Str(name)),
                ..
            },
        ) = argument
            && name.as_ref() == slug_loader::BUILTIN_CONTRACT
        {
            return Err(SourceError::semantic(
                SourceErrorCode::InvalidImport,
                slug_loader::BUILTIN_IMPORT_HINT,
                argument.span.clone(),
            )
            .with_extent(argument));
        }
    }
    Ok(())
}

/// The VM's own builtins, which it installs in every module's globals.
const VM_BUILTINS: [&str; 7] = [
    "cfg",
    "int",
    "stacktrace",
    "describe",
    "as",
    "Error",
    slug_vm::INTERFACE_IMPORT,
];

pub(super) struct CompiledProgram {
    pub(super) program: Program,
    pub(super) globals: HashMap<String, bool>,
    pub(super) callable_globals: HashSet<String>,
}

impl Compiler {
    pub(super) fn new(path: &str, expressions: Vec<Expr>, analysis: &SemanticAnalysis) -> Self {
        Self::with_globals(
            path,
            expressions,
            analysis,
            HashMap::default(),
            HashSet::default(),
        )
    }

    pub(super) fn with_globals(
        path: &str,
        expressions: Vec<Expr>,
        analysis: &SemanticAnalysis,
        globals: HashMap<String, bool>,
        callable_globals: HashSet<String>,
    ) -> Self {
        let module_functions = expressions
            .iter()
            .filter_map(|expression| match &expression.kind {
                ExprKind::Declare {
                    pattern: Pattern::Binding(name),
                    value,
                    ..
                } if matches!(value.kind, ExprKind::Function { .. }) => Some(name.clone()),
                _ => None,
            })
            .collect();
        Self {
            path: path.into(),
            expressions: std::rc::Rc::new(expressions),
            chunks: Vec::new(),
            function_name: None,
            chunk_names: HashSet::default(),
            globals,
            callable_globals,
            module_functions,
            fixed_builtins: true,
            declarations: Vec::new(),
            selected_calls: analysis.selected_calls.clone(),
            proven_calls: analysis.proven_calls.clone(),
            uncheckable_parameters: analysis.uncheckable_parameters.clone(),
            unchecked_calls: analysis.unchecked_calls.clone(),
            interface_imports: analysis.interface_imports.clone(),
            function_identities: analysis.function_identities.clone(),
            foreign_identities: analysis.foreign_identities.clone(),
            foreign_resource_signatures: analysis.foreign_resource_signatures.clone(),
            match_constraints: analysis.match_constraints.clone(),
            pattern_constraints: analysis.pattern_constraints.clone(),
            expression_types: analysis.expression_types.clone(),
            boundary_checks: analysis.boundary_checks.clone(),
            callable_identities: Vec::new(),
            guard_comparisons: false,
            implicit_globals: None,
            module_name: None,
            selected_globals: analysis.selected_globals.clone(),
            import_exports: analysis.import_exports.clone(),
            assets: super::assets::Assets::default(),
        }
    }

    /// For interactive input, where a later form may define a builtin's
    /// name over one that earlier code already calls.
    pub(super) fn with_rebindable_builtins(mut self) -> Self {
        self.fixed_builtins = false;
        self
    }

    pub(super) fn with_assets(mut self, assets: super::assets::Assets) -> Self {
        self.assets = assets;
        self
    }

    /// Makes a name that is neither declared nor one of `names`, the
    /// exports of the implicit `slug.builtin` module, nor a VM builtin an
    /// error at compile time.
    pub(super) fn with_module_name(mut self, name: &str) -> Self {
        self.module_name = Some(name.into());
        self
    }

    pub(super) fn with_implicit_globals(mut self, names: impl IntoIterator<Item = String>) -> Self {
        self.implicit_globals = Some(
            names
                .into_iter()
                .chain(VM_BUILTINS.map(String::from))
                .collect(),
        );
        self
    }

    /// Whether `name` is a builtin every module's globals have: one the VM
    /// defines, or one the host's contract declares.
    fn is_builtin(&self, name: &str) -> bool {
        VM_BUILTINS.contains(&name)
            || self
                .implicit_globals
                .as_ref()
                .is_some_and(|names| names.contains(name))
    }

    /// Whether `name` is certainly not a global the runtime will have.
    fn is_unknown_global(&self, name: &str) -> bool {
        let (Some(implicit), Some(selected)) = (&self.implicit_globals, &self.selected_globals)
        else {
            return false;
        };
        !implicit.contains(name) && !selected.contains(name)
    }

    /// How to get `name` from the modules this one imports that export it,
    /// or `None` when none does.
    fn imported_name_hint(&self, name: &str) -> Option<String> {
        let hints = self
            .import_exports
            .iter()
            .filter(|(_, exports)| exports.iter().any(|export| export == name))
            .map(|(module, _)| match self.module_binding_name(module) {
                Some(binding) => format!("`{module}` exports it: `{binding}.{name}`"),
                None => format!(
                    "`{module}` exports it: add it to the import, as `val {{{name}}} = import(\"{module}\")`"
                ),
            })
            .collect::<Vec<_>>();
        (!hints.is_empty()).then(|| hints.join("; "))
    }

    /// The name a top-level declaration binds the whole of `module` to.
    fn module_binding_name(&self, module: &str) -> Option<&str> {
        self.expressions.iter().find_map(|expression| {
            let ExprKind::Declare {
                pattern: Pattern::Binding(binding),
                value,
                ..
            } = &expression.kind
            else {
                return None;
            };
            let ExprKind::Call { callee, arguments } = &value.kind else {
                return None;
            };
            let imports = matches!(&callee.kind, ExprKind::Name(callee) if callee == "import")
                && matches!(
                    arguments.as_slice(),
                    [CallArgument::Positional(Expr {
                        kind: ExprKind::Value(Value::Str(imported)),
                        ..
                    })] if imported.as_ref() == module
                );
            imports.then_some(binding.as_str())
        })
    }

    /// The error for a name that nothing declares, suggesting the names in
    /// scope that it most likely misspells.
    fn unknown_name(&self, name: &str, expression: &Expr, state: &State) -> SourceError {
        let mut candidates = state.visible().into_keys().collect::<HashSet<_>>();
        candidates.extend(self.globals.keys().cloned());
        candidates.extend(self.implicit_globals.iter().flatten().cloned());
        candidates.extend(self.selected_globals.iter().flatten().cloned());
        let mut candidates = candidates.into_iter().collect::<Vec<_>>();
        candidates.sort();
        let suggestions =
            slug_loader::suggest_module_names(name, candidates.iter().map(String::as_str));
        // A name an imported module exports is not a misspelling of one in
        // scope.
        let imported = self.imported_name_hint(name);
        let suggestions = if imported.is_some() {
            Vec::new()
        } else {
            suggestions
        };
        let message = match suggestions.as_slice() {
            [] => imported.map_or_else(
                || format!("unknown name `{name}`"),
                |hint| format!("unknown name `{name}`; {hint}"),
            ),
            [suggestion] => format!("unknown name `{name}`; did you mean `{suggestion}`?"),
            suggestions => format!(
                "unknown name `{name}`; did you mean one of {}?",
                suggestions
                    .iter()
                    .map(|suggestion| format!("`{suggestion}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        let range = SourceRange {
            start: expression.extent_start(),
            end: expression.end,
        };
        suggestions.into_iter().fold(
            SourceError::semantic(
                SourceErrorCode::UnknownName,
                message,
                expression.span.clone(),
            )
            .with_extent(expression),
            |error, suggestion| {
                error.with_suggestion(
                    format!("replace with `{suggestion}`"),
                    SourceEdit {
                        range,
                        text: suggestion,
                    },
                )
            },
        )
    }
    #[allow(clippy::too_many_lines)]
    pub(super) fn compile(mut self) -> Result<CompiledProgram, SourceError> {
        let mut exports = Vec::new();
        let mut bindings = Vec::new();
        let mut foreign_callable_identities = Vec::new();
        let entrypoint = self.entrypoint()?;
        for expression in self.expressions.iter() {
            if let ExprKind::Declare {
                mutable,
                task,
                exported,
                pattern,
                ..
            } = &expression.kind
            {
                let names = pattern_bindings(pattern, &expression.span)?;
                self.declarations.push(ModuleDeclaration {
                    bindings: names.clone(),
                    mutable: *mutable,
                    task: *task,
                    exported: *exported,
                    foreign: false,
                    foreign_arity: None,
                    resource_type: None,
                    foreign_callable_identity: None,
                    foreign_resource_signature: None,
                    documentation: match &expression.kind {
                        ExprKind::Declare { documentation, .. } => documentation.clone(),
                        _ => unreachable!("declaration pattern was matched"),
                    },
                    tags: match &expression.kind {
                        ExprKind::Declare { tags, .. } => tags
                            .iter()
                            .map(|tag| ModuleTag {
                                name: tag.name.clone(),
                                arguments: Vec::new(),
                            })
                            .collect(),
                        _ => unreachable!("declaration pattern was matched"),
                    },
                });
                if *exported {
                    exports.extend(names.iter().cloned());
                }
                for name in names {
                    bindings.push(name.clone());
                    self.globals.insert(name, *mutable);
                }
            }
            if let ExprKind::Foreign {
                exported,
                name,
                documentation,
                tags,
                signature,
            } = &expression.kind
            {
                let foreign_callable_identity =
                    self.foreign_identities.get(&expression.span).cloned();
                if let Some(identity) = &foreign_callable_identity {
                    foreign_callable_identities.push(identity.clone());
                }
                let foreign_resource_signature = self
                    .foreign_resource_signatures
                    .get(&expression.span)
                    .cloned()
                    .map(|signature| self.check_foreign_result(signature, &expression.span));
                self.declarations.push(ModuleDeclaration {
                    bindings: vec![name.clone()],
                    mutable: false,
                    task: false,
                    exported: *exported,
                    foreign: true,
                    foreign_arity: Some(foreign_arity(signature)),
                    resource_type: None,
                    foreign_callable_identity,
                    foreign_resource_signature,
                    documentation: documentation.clone(),
                    tags: tags
                        .iter()
                        .map(|tag| ModuleTag {
                            name: tag.name.clone(),
                            arguments: Vec::new(),
                        })
                        .collect(),
                });
                if *exported {
                    exports.push(name.clone());
                }
                bindings.push(name.clone());
                self.globals.insert(name.clone(), false);
                self.callable_globals.insert(name.clone());
            }
            if let ExprKind::Resource {
                exported,
                name,
                documentation,
                tags,
            } = &expression.kind
            {
                self.declarations.push(ModuleDeclaration {
                    bindings: vec![name.clone()],
                    mutable: false,
                    task: false,
                    exported: *exported,
                    foreign: false,
                    foreign_arity: None,
                    resource_type: Some(name.clone()),
                    foreign_callable_identity: None,
                    foreign_resource_signature: None,
                    documentation: documentation.clone(),
                    tags: tags
                        .iter()
                        .map(|tag| ModuleTag {
                            name: tag.name.clone(),
                            arguments: Vec::new(),
                        })
                        .collect(),
                });
            }
            if let ExprKind::Enum {
                exported,
                name,
                documentation,
                tags,
                ..
            } = &expression.kind
            {
                self.declarations.push(ModuleDeclaration {
                    bindings: vec![name.clone()],
                    mutable: false,
                    task: false,
                    exported: *exported,
                    foreign: false,
                    foreign_arity: None,
                    resource_type: None,
                    foreign_callable_identity: None,
                    foreign_resource_signature: None,
                    documentation: documentation.clone(),
                    tags: tags
                        .iter()
                        .map(|tag| ModuleTag {
                            name: tag.name.clone(),
                            arguments: Vec::new(),
                        })
                        .collect(),
                });
                if *exported {
                    exports.push(name.clone());
                }
                bindings.push(name.clone());
                self.globals.insert(name.clone(), false);
            }
        }
        bindings.sort();
        bindings.dedup();
        let expressions = std::rc::Rc::clone(&self.expressions);
        let mut state = State::root();
        for (index, expression) in expressions.iter().enumerate() {
            if index + 1 < expressions.len() {
                self.statement(&mut state, expression)?;
            } else {
                self.expression(&mut state, expression)?;
            }
        }
        if expressions.is_empty() {
            state.emit(Op::Nil, &SourceSpan::new(self.path.clone(), 1, 1));
        }
        state.emit(Op::Return, &SourceSpan::new(self.path.clone(), 1, 1));
        self.chunks.push(state.finish("main", 0));
        for identity in foreign_callable_identities {
            self.intern_callable_identity(identity);
        }
        let mut program = ProgramBuilder::new();
        for chunk in self.chunks {
            program.add_chunk(chunk);
        }
        program.set_bindings(bindings);
        program.set_declarations(self.declarations);
        let mut seen_exports = HashSet::default();
        exports.retain(|name| seen_exports.insert(name.clone()));
        program.set_exports(exports);
        program.set_entrypoint(entrypoint);
        program.set_callable_identities(self.callable_identities);
        Ok(CompiledProgram {
            program: program.finish(),
            globals: self.globals,
            callable_globals: self.callable_globals,
        })
    }

    /// Compiles a block statement, whose value is discarded. An `if`
    /// without `else` skips the `nil` its false branch would push only to
    /// be popped.
    fn statement(&mut self, state: &mut State, expression: &Expr) -> Result<(), SourceError> {
        let ExprKind::If {
            condition,
            then_branch,
            else_branch: None,
        } = &expression.kind
        else {
            self.expression(state, expression)?;
            state.emit(Op::Pop, &expression.span);
            return Ok(());
        };
        self.compile_if(
            state,
            &expression.span,
            condition,
            then_branch,
            None,
            IfForm::Statement,
        )
        .map_err(|error: SourceError| error.claimed_by(expression))
    }

    fn expression(&mut self, state: &mut State, expression: &Expr) -> Result<(), SourceError> {
        super::stack::grow(|| {
            self.expression_inner(state, expression)
                .map_err(|error| error.claimed_by(expression))?;
            if let ExprKind::Call { callee, .. } = &expression.kind {
                // A call of a conversion, as `(f as fn)(1)`, has
                // the conversion's span, so each emits only its own checks.
                let conversion = matches!(&callee.kind,
                    ExprKind::TypeApply { callee, .. }
                        if matches!(&callee.kind, ExprKind::Name(name) if name == "as"));
                self.emit_checks(state, &expression.span, |place| {
                    if conversion {
                        matches!(place, CheckPlace::Conversion)
                    } else {
                        matches!(place, CheckPlace::Configuration)
                    }
                })?;
            }
            Ok(())
        })
    }

    #[allow(clippy::too_many_lines)]
    fn expression_inner(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<(), SourceError> {
        super::stack::grow(|| {
            match &expression.kind {
                ExprKind::Value(value) => {
                    let constant = state.constant(value.clone());
                    state.emit(Op::Constant(constant), &expression.span);
                }
                ExprKind::Interpolate(parts) => {
                    let mut text = vec![String::new()];
                    for part in parts {
                        match part {
                            StringPart::Text(value) => text
                                .last_mut()
                                .expect("interpolation has text")
                                .push_str(value),
                            StringPart::Name(name) => {
                                self.expression(
                                    state,
                                    &Expr::new(
                                        ExprKind::Name(name.clone()),
                                        expression.span.clone(),
                                        expression.end,
                                    ),
                                )?;
                                text.push(String::new());
                            }
                            StringPart::Expr(_) => {
                                unreachable!("the parser binds each `${{...}}` to a name")
                            }
                        }
                    }
                    state.emit(Op::Interpolate(text), &expression.span);
                }
                ExprKind::Documentation(content) => {
                    debug_assert!(
                        !content.contains('\n')
                            || content
                                .lines()
                                .all(|line| line.trim().is_empty()
                                    || line.trim_start().starts_with('*'))
                    );
                    state.emit(Op::Nil, &expression.span);
                }
                ExprKind::NotImplemented => state.emit(Op::NotImplemented, &expression.span),
                ExprKind::Name(name) if state.before_declaration(name) => {
                    return Err(SourceError::semantic(
                        SourceErrorCode::UnknownName,
                        format!("`{name}` is used before its declaration"),
                        expression.span.clone(),
                    )
                    .with_extent(expression));
                }
                ExprKind::Name(name) => match state.lookup(name).or_else(|| {
                    self.globals
                        .get(name)
                        .map(|mutable| Binding::Global { mutable: *mutable })
                }) {
                    None if state.declared_later(name) => {
                        return Err(SourceError::semantic(
                        SourceErrorCode::UnknownName,
                        format!(
                            "`{name}` is declared later in this block; only a function declared with `fn` can be used before its declaration"
                        ),
                        expression.span.clone(),
                    )
                    .with_extent(expression));
                    }
                    None if self.is_unknown_global(name) => {
                        return Err(self.unknown_name(name, expression, state));
                    }
                    Some(Binding::Global { .. }) | None => {
                        state.emit(Op::GetGlobal(name.clone()), &expression.span);
                    }
                    Some(Binding::Local { slot, .. }) => {
                        state.emit(Op::GetLocal(slot), &expression.span);
                    }
                    Some(Binding::Capture { slot, .. }) => {
                        state.emit(Op::GetCapture(slot), &expression.span);
                    }
                    Some(Binding::Inherited { .. }) => {
                        unreachable!("inherited bindings are captured lazily")
                    }
                },
                ExprKind::Declare { .. } => self.compile_declaration(state, expression)?,
                ExprKind::Foreign { tags, .. } | ExprKind::Resource { tags, .. } => {
                    let declaration = self.module_declaration_index(expression);
                    self.tags(state, tags, Some(declaration), &expression.span)?;
                    state.emit(Op::Nil, &expression.span);
                }
                ExprKind::Assign { .. } => self.compile_assignment(state, expression)?,
                ExprKind::Return { value } => {
                    if !state.allows_return() {
                        return Err(SourceError::semantic(
                            SourceErrorCode::InvalidControlFlow,
                            "return is only valid inside a function",
                            expression.span.clone(),
                        )
                        .with_extent(expression));
                    }
                    self.tail_expression(state, value)?;
                    self.emit_checks(state, &expression.span, |place| {
                        matches!(place, CheckPlace::Result)
                    })?;
                    state.emit(Op::Return, &expression.span);
                }
                ExprKind::Throw { value } => {
                    self.expression(state, value)?;
                    state.emit(Op::Throw, &expression.span);
                }
                ExprKind::Defer { .. } => self.compile_defer(state, expression)?,
                ExprKind::Recur(_) => {
                    if !state.allows_return() {
                        return Err(SourceError::semantic(
                            SourceErrorCode::InvalidControlFlow,
                            "recur is only valid inside a function",
                            expression.span.clone(),
                        )
                        .with_extent(expression));
                    }
                    return Err(SourceError::semantic(
                        SourceErrorCode::InvalidControlFlow,
                        "recur is only valid in tail position",
                        expression.span.clone(),
                    )
                    .with_extent(expression));
                }
                ExprKind::Spawn { .. } => self.compile_spawn(state, expression)?,
                ExprKind::Select { .. } => self.compile_select(state, expression)?,
                ExprKind::Nursery { .. } => self.compile_nursery(state, expression)?,
                ExprKind::Match { subject, cases } => {
                    let subject = subject.as_deref().ok_or_else(|| {
                        SourceError::semantic(
                            SourceErrorCode::InvalidMatch,
                            "match requires a subject or pipeline input",
                            expression.span.clone(),
                        )
                        .with_extent(expression)
                    })?;
                    self.compile_match(state, subject, cases, false)?;
                }
                ExprKind::Binary { .. } => self.compile_binary(state, expression)?,
                ExprKind::Prefix { operators, value } => {
                    self.expression(state, value)?;
                    for (operator, span) in operators.iter().rev() {
                        state.emit(
                            match operator {
                                Prefix::Negate => Op::Negate,
                                Prefix::Not => Op::Not,
                                Prefix::BitNot => Op::BitNot,
                            },
                            span,
                        );
                    }
                }
                ExprKind::Call { callee, arguments } if super::assets::is_asset(callee) => {
                    let bytes = super::assets::literal_name(arguments)
                        .and_then(|name| self.assets.get(name))
                        .ok_or_else(|| {
                            SourceError::semantic(
                                SourceErrorCode::Internal,
                                "asset was not read before compilation",
                                expression.span.clone(),
                            )
                        })?;
                    let constant = state.constant(bytes.clone());
                    state.emit(Op::Constant(constant), &expression.span);
                }
                ExprKind::Call { .. } => self.compile_call(state, expression)?,
                ExprKind::TypeApply { callee, .. } => self.expression(state, callee)?,
                ExprKind::TypeAlias { .. } => {
                    state.emit(Op::Nil, &expression.span);
                }
                ExprKind::Enum { .. } => self.compile_enum(state, expression)?,
                ExprKind::List(values) => {
                    let mut spreads = Vec::with_capacity(values.len());
                    for value in values {
                        let value = match value {
                            ListElement::Value(value) => {
                                spreads.push(false);
                                value
                            }
                            ListElement::Spread(value) => {
                                spreads.push(true);
                                value
                            }
                        };
                        self.expression(state, value)?;
                    }
                    if spreads.iter().any(|spread| *spread) {
                        state.emit(Op::ListSpread(spreads), &expression.span);
                    } else {
                        state.emit(Op::List(values.len()), &expression.span);
                    }
                }
                ExprKind::Map(entries) => {
                    // A literal of constant string keys, which every map it
                    // makes shares one shape of, says its keys once.
                    let names: Option<Vec<String>> = entries
                        .iter()
                        .map(|(key, _)| match &key.kind {
                            ExprKind::Value(Value::Str(name)) => Some(name.to_string()),
                            _ => None,
                        })
                        .collect();
                    if let Some(names) = names
                        && !names.is_empty()
                        && names.len() <= slug_vm::SHAPE_LIMIT
                        && names
                            .iter()
                            .enumerate()
                            .all(|(index, name)| !names[..index].contains(name))
                    {
                        for (_, value) in entries {
                            self.expression(state, value)?;
                        }
                        state.emit(Op::Record(names), &expression.span);
                    } else {
                        let mut constant_keys = HashSet::default();
                        for (key, value) in entries {
                            if let ExprKind::Value(constant) = &key.kind
                                && let Some(canonical) = ConstantMapKey::new(constant)
                                && !constant_keys.insert(canonical)
                            {
                                return Err(SourceError::semantic(
                                    SourceErrorCode::RepeatedMapKey,
                                    format!("map literal repeats key `{constant}`"),
                                    key.span.clone(),
                                )
                                .with_extent(key));
                            }
                            self.expression(state, key)?;
                            self.expression(state, value)?;
                        }
                        state.emit(Op::Map(entries.len()), &expression.span);
                    }
                }
                ExprKind::StructInit { schema, fields } => {
                    self.expression(state, schema)?;
                    for (name, value) in fields {
                        self.expression(state, value)?;
                        self.emit_checks(
                            state,
                            &expression.span,
                            |place| matches!(place, CheckPlace::Field(field) if field == name),
                        )?;
                    }
                    state.emit(
                        Op::Struct(fields.iter().map(|(name, _)| name.clone()).collect()),
                        &expression.span,
                    );
                }
                ExprKind::StructCopy { value, fields } => {
                    self.expression(state, value)?;
                    for (name, replacement) in fields {
                        self.expression(state, replacement)?;
                        self.emit_checks(
                            state,
                            &expression.span,
                            |place| matches!(place, CheckPlace::Field(field) if field == name),
                        )?;
                    }
                    state.emit(
                        Op::StructCopy(fields.iter().map(|(name, _)| name.clone()).collect()),
                        &expression.span,
                    );
                }
                ExprKind::Index { .. } => self.compile_index(state, expression)?,
                ExprKind::Slice { .. } => self.compile_slice(state, expression)?,
                ExprKind::Block(values) => {
                    state.enter_scope();
                    hoist_functions(state, values);
                    let runtime_scope = values.iter().any(contains_scoped_defer);
                    if runtime_scope {
                        state.emit(Op::EnterScope, &expression.span);
                    }
                    for (index, value) in values.iter().enumerate() {
                        if index + 1 < values.len() {
                            self.statement(state, value)?;
                        } else {
                            self.expression(state, value)?;
                        }
                    }
                    if values.is_empty() {
                        state.emit(Op::Nil, &expression.span);
                    }
                    if runtime_scope {
                        state.emit(Op::LeaveScope, &expression.span);
                    }
                    state.leave_scope();
                }
                ExprKind::If {
                    condition,
                    then_branch,
                    else_branch,
                } => self.compile_if(
                    state,
                    &expression.span,
                    condition,
                    then_branch,
                    else_branch.as_deref(),
                    IfForm::Value,
                )?,
                ExprKind::Function { .. } => self.compile_function_literal(state, expression)?,
            }
            Ok(())
        })
    }
}

/// A constant map-literal key in canonical form, so that keys Slug considers
/// equal, such as `1` and `1.0` or `0` and `-0.0`, compare equal here too.
#[derive(Eq, Hash, PartialEq)]
enum ConstantMapKey<'a> {
    Bool(bool),
    Int(i64),
    Float(u64),
    Str(&'a str),
    Bytes(&'a [u8]),
}

impl<'a> ConstantMapKey<'a> {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::float_cmp,
        reason = "the range and integral-value checks make this conversion exact"
    )]
    fn new(value: &'a Value) -> Option<Self> {
        match value {
            Value::Bool(value) => Some(Self::Bool(*value)),
            Value::Int(value) => Some(Self::Int(*value)),
            Value::Float(value)
                if value.is_finite()
                    && *value >= i64::MIN as f64
                    && *value < -(i64::MIN as f64)
                    && (*value as i64) as f64 == *value =>
            {
                Some(Self::Int(*value as i64))
            }
            Value::Float(value) => Some(Self::Float(value.to_bits())),
            Value::Str(value) => Some(Self::Str(value)),
            Value::Bytes(value) => Some(Self::Bytes(value)),
            _ => None,
        }
    }
}

/// Whether evaluating `key` can assign no name: names, literals, indexes,
/// and operators of those, none of which calls anything. An index read
/// fuses its collection's read after such a key.
fn inert_key(key: &Expr) -> bool {
    match &key.kind {
        ExprKind::Name(_) | ExprKind::Value(_) => true,
        ExprKind::Index { collection, index } => inert_key(collection) && inert_key(index),
        ExprKind::Prefix { value, .. } => inert_key(value),
        ExprKind::Binary {
            left,
            operator,
            right,
        } => !matches!(operator, Binary::Pipeline) && inert_key(left) && inert_key(right),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::VM_BUILTINS;
    use slug_vm::Builtin;

    #[test]
    fn every_builtin_a_program_can_call_is_found_by_name() {
        let unfound = VM_BUILTINS
            .into_iter()
            .filter(|name| Builtin::named(name).is_none())
            .collect::<Vec<_>>();
        assert_eq!(unfound, ["as", slug_vm::INTERFACE_IMPORT]);
    }
}
