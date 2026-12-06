//! Lowering a checked module to bytecode. `Compiler` holds what the
//! semantic analysis recorded and the program being built; this module
//! compiles the module as a whole and dispatches each expression, and its
//! children compile the larger kinds:
//!
//! - `module`: the entrypoint, tags, struct schemas, and exported declarations.
//! - `functions`: function literals, tail position, and scoped `defer`s.
//! - `calls`: pipeline calls and callable identities.
//! - `branches`: `if` and the jumps a condition branches by.
//! - `patterns`: `match` cases and destructuring patterns.
//! - `checks`: runtime checks at typed boundaries.

use std::collections::{HashMap, HashSet};

use slug_vm::{
    CallArgumentKind, CallableIdentity, Chunk, EnumValue, ForeignResourceSignature,
    ModuleDeclaration, ModuleTag, Op, ParameterSignature, Program, ProgramBuilder, SelectCase,
    SourceSpan, Value,
};

use super::ast::{
    Binary, CallArgument, Expr, ExprKind, ListElement, Parameter, Pattern, Prefix, SelectCaseKind,
    StringPart,
};
use super::environment::{BoundaryCheck, CheckPlace, SemanticAnalysis};
use super::state::{Binding, State};
use super::{SourceEdit, SourceError, SourceErrorCode, SourceRange};

mod branches;
mod calls;
mod checks;
mod functions;
mod module;
mod patterns;

use branches::{IfForm, runs_no_code};
use calls::foreign_arity;
use functions::{contains_scoped_defer, hoist_functions, plain_parameters};
use patterns::pattern_bindings;

pub(super) struct Compiler {
    path: String,
    expressions: Vec<Expr>,
    chunks: Vec<Chunk>,
    globals: HashMap<String, bool>,
    callable_globals: HashSet<String>,
    /// The functions this module declares at its top level, which calls
    /// read by name after their arguments (`CallGlobal`).
    module_functions: HashSet<String>,
    declarations: Vec<ModuleDeclaration>,
    selected_calls: HashMap<SourceSpan, CallableIdentity>,
    proven_calls: HashSet<SourceSpan>,
    trusted_closures: HashSet<SourceSpan>,
    trusted_references: HashMap<SourceSpan, usize>,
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
const VM_BUILTINS: [&str; 6] = ["cfg", "int", "stacktrace", "describe", "as", "Error"];

pub(super) struct CompiledProgram {
    pub(super) program: Program,
    pub(super) globals: HashMap<String, bool>,
    pub(super) callable_globals: HashSet<String>,
}

impl Compiler {
    pub(super) fn new(path: &str, expressions: Vec<Expr>, analysis: &SemanticAnalysis) -> Self {
        Self::with_globals(path, expressions, analysis, HashMap::new(), HashSet::new())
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
            expressions,
            chunks: Vec::new(),
            globals,
            callable_globals,
            module_functions,
            declarations: Vec::new(),
            selected_calls: analysis.selected_calls.clone(),
            proven_calls: analysis.proven_calls.clone(),
            trusted_closures: analysis.trusted_closures.clone(),
            trusted_references: analysis.trusted_references.clone(),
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
            assets: super::assets::Assets::new(),
        }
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
        let message = match suggestions.as_slice() {
            [] => format!("unknown name `{name}`"),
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
        for expression in &self.expressions {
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
        let expressions = self.expressions.clone();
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
        let mut seen_exports = HashSet::new();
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
            if let ExprKind::Name(name) = &expression.kind
                && let Some(arity) = self.trusted_references.get(&expression.span).copied()
            {
                return self.trusted_reference(state, expression, name, arity);
            }
            self.expression_inner(state, expression)
                .map_err(|error| error.claimed_by(expression))?;
            if let ExprKind::Call { callee, .. } = &expression.kind {
                // A call of a conversion, as `(f as fn<num, num>)(1)`, has
                // the conversion's span, so each emits only its own checks.
                let conversion = matches!(&callee.kind,
                    ExprKind::TypeApply { callee, .. }
                        if matches!(&callee.kind, ExprKind::Name(name) if name == "as"));
                self.emit_checks(state, &expression.span, |place| {
                    if conversion {
                        matches!(place, CheckPlace::Conversion)
                    } else {
                        matches!(place, CheckPlace::CallResult | CheckPlace::Configuration)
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
                        content.lines().all(
                            |line| line.trim().is_empty() || line.trim_start().starts_with('*')
                        )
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
                ExprKind::Declare {
                    mutable,
                    exported,
                    pattern,
                    documentation,
                    tags,
                    value,
                    ..
                } => {
                    if *exported {
                        debug_assert!(state.is_root());
                    }
                    if let Some(documentation) = documentation {
                        debug_assert!(documentation.lines().all(
                            |line| line.trim().is_empty() || line.trim_start().starts_with('*')
                        ));
                    }
                    let declaration = if state.is_module_scope() {
                        Some(self.module_declaration_index(expression))
                    } else {
                        None
                    };
                    let callable_name = matches!(&value.kind, ExprKind::Function { .. })
                        .then(|| match pattern {
                            Pattern::Binding(name) => Some(name),
                            _ => None,
                        })
                        .flatten();
                    let existing_callable = callable_name.and_then(|name| {
                        if state.is_root() {
                            self.callable_globals
                                .contains(name)
                                .then_some(Binding::Global { mutable: false })
                        } else {
                            state.current_callable(name)
                        }
                    });
                    self.tags(state, tags, declaration, &expression.span)?;
                    let declaration_span = expression.span.clone();
                    // A local function is bound before its body is compiled, so
                    // the body can call it by name; captures are live, so the
                    // slot holds the function by the time the body runs. Module
                    // functions already resolve by name when called.
                    let own_slot = callable_name
                        .filter(|_| existing_callable.is_none() && !state.is_root())
                        .map(|name| {
                            state
                                .claim_hoisted(name)
                                .unwrap_or_else(|| state.declare(name.clone(), *mutable, true))
                        });
                    self.expression(state, value)?;
                    self.emit_checks(state, &declaration_span, |place| {
                        matches!(place, CheckPlace::Binding(_))
                    })?;
                    if let Some(slot) = own_slot {
                        state.emit(Op::SetLocal(slot), &expression.span);
                    } else if let Some(binding) = existing_callable {
                        match binding {
                            Binding::Global { .. } => state.emit(
                                Op::GetGlobal(callable_name.expect("callable name").clone()),
                                &expression.span,
                            ),
                            Binding::Local { slot, .. } => {
                                state.emit(Op::GetLocal(slot), &expression.span);
                            }
                            Binding::Capture { .. } => {
                                unreachable!("current scope cannot contain a capture")
                            }
                            Binding::Inherited { .. } => {
                                unreachable!("current scope cannot contain an inherited binding")
                            }
                        }
                        state.emit(Op::CombineOverloads, &expression.span);
                        match binding {
                            Binding::Global { .. } => state.emit(
                                Op::SetGlobal(callable_name.expect("callable name").clone()),
                                &expression.span,
                            ),
                            Binding::Local { slot, .. } => {
                                state.emit(Op::SetLocal(slot), &expression.span);
                            }
                            Binding::Capture { .. } => {
                                unreachable!("current scope cannot contain a capture")
                            }
                            Binding::Inherited { .. } => {
                                unreachable!("current scope cannot contain an inherited binding")
                            }
                        }
                    } else {
                        self.bind_pattern(
                            state,
                            pattern,
                            *mutable,
                            callable_name.is_some(),
                            &expression.span,
                        )?;
                        if state.is_root()
                            && let Some(name) = callable_name
                        {
                            self.callable_globals.insert(name.clone());
                        } else if state.is_root()
                            && let Pattern::Binding(name) = pattern
                        {
                            self.callable_globals.remove(name);
                        }
                    }
                    state.emit(Op::Nil, &expression.span);
                }
                ExprKind::Foreign { tags, .. } | ExprKind::Resource { tags, .. } => {
                    let declaration = self.module_declaration_index(expression);
                    self.tags(state, tags, Some(declaration), &expression.span)?;
                    state.emit(Op::Nil, &expression.span);
                }
                ExprKind::Assign { name, value } => {
                    let binding = state
                        .lookup(name)
                        .or_else(|| {
                            self.globals
                                .get(name)
                                .map(|mutable| Binding::Global { mutable: *mutable })
                        })
                        .ok_or_else(|| {
                            SourceError::semantic(
                                SourceErrorCode::UnknownName,
                                format!("unknown name `{name}`"),
                                expression.span.clone(),
                            )
                            .with_extent(expression)
                        })?;
                    let mutable = match binding {
                        Binding::Global { mutable }
                        | Binding::Local { mutable, .. }
                        | Binding::Capture { mutable, .. }
                        | Binding::Inherited { mutable } => mutable,
                    };
                    if !mutable {
                        return Err(SourceError::semantic(
                            SourceErrorCode::ImmutableAssignment,
                            format!("cannot assign to immutable binding `{name}`"),
                            expression.span.clone(),
                        )
                        .with_extent(expression));
                    }
                    self.expression(state, value)?;
                    self.emit_checks(state, &expression.span, |place| {
                        matches!(place, CheckPlace::Assignment(_))
                    })?;
                    // A module-level binding or a captured `var` updated by
                    // `+`, `-`, `:+`, or `copy` assigns in the operator, so
                    // the collection can change in place.
                    let fused = match binding {
                        Binding::Global { .. } => state.fuse_global_update(name),
                        Binding::Capture { slot, .. } => state.fuse_capture_update(slot),
                        _ => false,
                    };
                    if !fused {
                        // Stores consume their operand, while assignment expressions evaluate to it.
                        state.emit(Op::Duplicate, &expression.span);
                        match binding {
                            Binding::Global { .. } => {
                                state.emit(Op::SetGlobal(name.clone()), &expression.span);
                            }
                            Binding::Local { slot, .. } => {
                                state.emit(Op::SetLocal(slot), &expression.span);
                            }
                            Binding::Capture { slot, .. } => {
                                state.emit(Op::SetCapture(slot), &expression.span);
                            }
                            Binding::Inherited { .. } => {
                                unreachable!("inherited bindings are captured lazily")
                            }
                        }
                    }
                }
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
                ExprKind::Defer {
                    value,
                    mode,
                    error_name,
                } => {
                    let deferred = Expr::new(
                        ExprKind::Function {
                            type_parameters: Vec::new(),
                            type_bounds: Vec::new(),
                            parameters: error_name
                                .iter()
                                .cloned()
                                .map(|name| Parameter {
                                    name,
                                    discard: false,
                                    tags: Vec::new(),
                                    annotation: None,
                                    default: None,
                                    variadic: false,
                                })
                                .collect(),
                            return_annotation: None,
                            body: value.clone(),
                        },
                        expression.span.clone(),
                        expression.end,
                    );
                    self.expression(state, &deferred)?;
                    state.emit(Op::Defer { mode: *mode }, &expression.span);
                    state.emit(Op::Nil, &expression.span);
                }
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
                ExprKind::Spawn { body, fork } => {
                    let function = Expr::new(
                        ExprKind::Function {
                            type_parameters: Vec::new(),
                            type_bounds: Vec::new(),
                            parameters: Vec::new(),
                            return_annotation: None,
                            body: body.clone(),
                        },
                        expression.span.clone(),
                        expression.end,
                    );
                    self.expression(state, &function)?;
                    state.emit(if *fork { Op::Fork } else { Op::Spawn }, &expression.span);
                }
                ExprKind::Select(cases) => {
                    for case in cases {
                        match &case.kind {
                            SelectCaseKind::Receive(value) | SelectCaseKind::Await(value) => {
                                self.expression(state, value)?;
                            }
                            SelectCaseKind::Send { channel, value } => {
                                self.expression(state, channel)?;
                                self.expression(state, value)?;
                            }
                            SelectCaseKind::After(value) => self.expression(state, value)?,
                            SelectCaseKind::Default => {}
                        }
                        if let Some(handler) = &case.handler {
                            self.expression(state, handler)?;
                        }
                    }
                    state.emit(
                        Op::Select(
                            cases
                                .iter()
                                .map(|case| match &case.kind {
                                    SelectCaseKind::Receive(_) => SelectCase::Receive {
                                        has_handler: case.handler.is_some(),
                                    },
                                    SelectCaseKind::Send { .. } => SelectCase::Send {
                                        has_handler: case.handler.is_some(),
                                    },
                                    SelectCaseKind::After(_) => SelectCase::After {
                                        has_handler: case.handler.is_some(),
                                    },
                                    SelectCaseKind::Await(_) => SelectCase::Await {
                                        has_handler: case.handler.is_some(),
                                    },
                                    SelectCaseKind::Default => SelectCase::Default {
                                        has_handler: case.handler.is_some(),
                                    },
                                })
                                .collect(),
                        ),
                        &expression.span,
                    );
                    state.emit(Op::SelectApply, &expression.span);
                }
                ExprKind::Nursery { limit, body } => {
                    if let Some(limit) = limit {
                        self.expression(state, limit)?;
                    }
                    let function = if matches!(body.kind, ExprKind::Function { .. }) {
                        body.as_ref().clone()
                    } else {
                        Expr::new(
                            ExprKind::Function {
                                type_parameters: Vec::new(),
                                type_bounds: Vec::new(),
                                parameters: Vec::new(),
                                return_annotation: None,
                                body: body.clone(),
                            },
                            expression.span.clone(),
                            expression.end,
                        )
                    };
                    self.expression(state, &function)?;
                    state.emit(
                        Op::Nursery {
                            has_limit: limit.is_some(),
                        },
                        &expression.span,
                    );
                }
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
                ExprKind::Binary {
                    left,
                    operator,
                    right,
                } => {
                    if !matches!(operator, Binary::Pipeline) {
                        self.expression(state, left)?;
                    }
                    match operator {
                        Binary::Pipeline => {
                            if let ExprKind::Match {
                                subject: None,
                                cases,
                            } = &right.kind
                            {
                                self.compile_match(state, left, cases, false)?;
                            } else if matches!(&right.kind, ExprKind::Match { .. }) {
                                return Err(SourceError::semantic(
                                    SourceErrorCode::InvalidMatch,
                                    "pipeline match must omit its subject",
                                    right.span.clone(),
                                )
                                .with_extent(right));
                            } else {
                                self.expression(state, left)?;
                                self.compile_pipeline_call(state, right)?;
                                self.emit_checks(state, &right.span, |place| {
                                    matches!(
                                        place,
                                        CheckPlace::CallResult | CheckPlace::Configuration
                                    )
                                })?;
                            }
                        }
                        Binary::And => {
                            let end = state.jump_if_false(&expression.span);
                            state.emit(Op::Pop, &expression.span);
                            self.expression(state, right)?;
                            state.patch(end);
                        }
                        Binary::Coalesce => {
                            state.emit(Op::Duplicate, &expression.span);
                            state.emit(Op::Nil, &expression.span);
                            state.emit(Op::Equal, &expression.span);
                            let end = state.jump_if_false_pop(&expression.span);
                            state.emit(Op::Pop, &expression.span);
                            self.expression(state, right)?;
                            state.patch(end);
                        }
                        Binary::Or => {
                            let right_hand_side = state.jump_if_false(&expression.span);
                            let end = state.jump(&expression.span);
                            state.patch(right_hand_side);
                            state.emit(Op::Pop, &expression.span);
                            self.expression(state, right)?;
                            state.patch(end);
                        }
                        Binary::NotEqual => {
                            self.expression(state, right)?;
                            state.emit(Op::Equal, &expression.span);
                            state.emit(Op::Not, &expression.span);
                        }
                        Binary::GreaterEqual => {
                            self.expression(state, right)?;
                            state.emit(self.less_op(left, right), &expression.span);
                            state.emit(Op::Not, &expression.span);
                        }
                        Binary::LessEqual => {
                            self.expression(state, right)?;
                            state.emit(self.greater_op(left, right), &expression.span);
                            state.emit(Op::Not, &expression.span);
                        }
                        // `value + {field: v, ...}` sets those fields, as a
                        // struct's copy does, without building the map: the
                        // copy adds the literal as `+` would to anything that
                        // is neither a struct nor a map.
                        Binary::Add if right.field_merge_names().is_some() => {
                            let ExprKind::Map(entries) = &right.kind else {
                                unreachable!("a field merge is a map literal");
                            };
                            let names = right.field_merge_names().expect("checked above");
                            let mut seen = HashSet::new();
                            for ((key, replacement), name) in entries.iter().zip(&names) {
                                if !seen.insert(name.as_str()) {
                                    return Err(SourceError::semantic(
                                        SourceErrorCode::RepeatedMapKey,
                                        format!("map literal repeats key `{name}`"),
                                        key.span.clone(),
                                    )
                                    .with_extent(key));
                                }
                                self.expression(state, replacement)?;
                                self.emit_checks(state, &expression.span, |place| {
                                    matches!(place, CheckPlace::Field(field) if field == name)
                                })?;
                            }
                            state.emit(Op::StructCopy(names), &expression.span);
                        }
                        Binary::Add => {
                            self.expression(state, right)?;
                            state.emit(
                                if self.numeric_operands(left, right) {
                                    Op::AddNum
                                } else {
                                    Op::Add
                                },
                                &expression.span,
                            );
                        }
                        Binary::Subtract => {
                            self.expression(state, right)?;
                            state.emit(
                                if self.numeric_operands(left, right) {
                                    Op::SubtractNum
                                } else {
                                    Op::Subtract
                                },
                                &expression.span,
                            );
                        }
                        Binary::Multiply => {
                            self.expression(state, right)?;
                            state.emit(
                                if self.numeric_operands(left, right) {
                                    Op::MultiplyNum
                                } else {
                                    Op::Multiply
                                },
                                &expression.span,
                            );
                        }
                        Binary::Divide => {
                            self.expression(state, right)?;
                            state.emit(
                                if self.numeric_operands(left, right) {
                                    Op::DivideNum
                                } else {
                                    Op::Divide
                                },
                                &expression.span,
                            );
                        }
                        Binary::Modulo => {
                            self.expression(state, right)?;
                            state.emit(
                                if self.numeric_operands(left, right) {
                                    Op::ModuloNum
                                } else {
                                    Op::Modulo
                                },
                                &expression.span,
                            );
                        }
                        Binary::BitAnd => {
                            self.expression(state, right)?;
                            state.emit(Op::BitAnd, &expression.span);
                        }
                        Binary::BitOr => {
                            self.expression(state, right)?;
                            state.emit(Op::BitOr, &expression.span);
                        }
                        Binary::BitXor => {
                            self.expression(state, right)?;
                            state.emit(Op::BitXor, &expression.span);
                        }
                        Binary::ShiftLeft => {
                            self.expression(state, right)?;
                            state.emit(Op::ShiftLeft, &expression.span);
                        }
                        Binary::ShiftRight => {
                            self.expression(state, right)?;
                            state.emit(Op::ShiftRight, &expression.span);
                        }
                        Binary::Append => {
                            self.expression(state, right)?;
                            state.emit(Op::ListAppend, &expression.span);
                        }
                        Binary::Prepend => {
                            self.expression(state, right)?;
                            state.emit(Op::ListPrepend, &expression.span);
                        }
                        Binary::Equal => {
                            self.expression(state, right)?;
                            state.emit(Op::Equal, &expression.span);
                        }
                        Binary::Greater => {
                            self.expression(state, right)?;
                            state.emit(self.greater_op(left, right), &expression.span);
                        }
                        Binary::Less => {
                            self.expression(state, right)?;
                            state.emit(self.less_op(left, right), &expression.span);
                        }
                    }
                }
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
                ExprKind::Call { callee, arguments } => {
                    let import = matches!(&callee.kind, ExprKind::Name(name) if name == "import");
                    if import {
                        reject_builtin_import(arguments)?;
                    }
                    let positional = arguments
                        .iter()
                        .all(|argument| matches!(argument, CallArgument::Positional(_)));
                    if !import {
                        self.expression(state, callee)?;
                    }
                    // A module function can be read after the arguments when
                    // they cannot run code that would rebind it. Natives keep
                    // `CallPositional`, which calls them without a detour.
                    let global = (positional
                        && matches!(&callee.kind, ExprKind::Name(name) if self.module_functions.contains(name))
                        && !self.selected_calls.contains_key(&expression.span)
                        && arguments.iter().all(|argument| {
                            matches!(argument, CallArgument::Positional(argument) if runs_no_code(argument))
                        }))
                    .then(|| state.take_trailing_global())
                    .flatten();
                    let proven = self.proven_calls.contains(&expression.span);
                    let mut kinds = Vec::with_capacity(arguments.len());
                    for (index, argument) in arguments.iter().enumerate() {
                        let argument = match argument {
                            CallArgument::Positional(argument) => {
                                kinds.push(CallArgumentKind::Positional);
                                // A proven call enters past the entry checks:
                                // what the checker cannot prove of this
                                // argument is checked here instead.
                                if proven {
                                    self.expression(state, argument)?;
                                    self.emit_checks(state, &expression.span, |place| {
                                        matches!(place, CheckPlace::Parameter { index: checked, .. } if *checked == index)
                                    })?;
                                    continue;
                                }
                                argument
                            }
                            CallArgument::Named { name, value } => {
                                kinds.push(CallArgumentKind::Named(name.clone()));
                                value
                            }
                            CallArgument::Spread(argument) => {
                                kinds.push(CallArgumentKind::Spread);
                                argument
                            }
                        };
                        self.expression(state, argument)?;
                    }
                    let op = if import {
                        Op::Import(kinds)
                    } else if let Some(name) = global {
                        Op::CallGlobal {
                            name,
                            count: arguments.len(),
                            proven,
                        }
                    } else if let Some(identity) = self.selected_identity(&expression.span) {
                        Op::CallSelected { kinds, identity }
                    } else if positional && proven {
                        Op::CallPositionalProven(arguments.len())
                    } else if positional {
                        Op::CallPositional(arguments.len())
                    } else {
                        Op::CallSpread(kinds)
                    };
                    state.emit(op, &expression.span);
                }
                ExprKind::TypeApply { callee, .. } => self.expression(state, callee)?,
                ExprKind::TypeAlias { .. } => {
                    state.emit(Op::Nil, &expression.span);
                }
                ExprKind::Enum {
                    name,
                    cases,
                    payloads,
                    tags,
                    ..
                } => {
                    let declaration = self.module_declaration_index(expression);
                    self.tags(state, tags, Some(declaration), &expression.span)?;
                    for case in cases {
                        let key = state.constant(Value::string(case.clone()));
                        state.emit(Op::Constant(key), &expression.span);
                        // A payload case is a schema, which constructs its
                        // values as a struct's does.
                        if let Some((_, fields)) =
                            payloads.iter().find(|(payload, _)| payload == case)
                        {
                            self.struct_schema(state, fields, expression)?;
                            continue;
                        }
                        let value = state.constant(Value::Enum(slug_vm::Shared::new(EnumValue {
                            module: self
                                .module_name
                                .as_ref()
                                .unwrap_or(&self.path)
                                .clone()
                                .into(),
                            name: name.clone().into(),
                            case: case.clone().into(),
                        })));
                        state.emit(Op::Constant(value), &expression.span);
                    }
                    state.emit(Op::Map(cases.len()), &expression.span);
                    state.emit(Op::DefineGlobal(name.clone()), &expression.span);
                    state.emit(Op::GetGlobal(name.clone()), &expression.span);
                }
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
                    let mut constant_keys = HashSet::new();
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
                ExprKind::StructSchema(fields, _) => {
                    self.struct_schema(state, fields, expression)?;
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
                ExprKind::Index { collection, index } => {
                    self.expression(state, collection)?;
                    // A name's value is indexed where it is, without a
                    // reference of its own (see `slug_vm`'s `vm::reads`). With
                    // a computed key the name is read after the key, so only
                    // a key that cannot assign it is fused.
                    let source = if matches!(collection.kind, ExprKind::Name(_))
                        && (matches!(index.kind, ExprKind::Value(_)) || inert_key(index))
                    {
                        state.take_trailing_read()
                    } else {
                        None
                    };
                    match (&index.kind, source) {
                        (ExprKind::Value(key), Some(source)) => {
                            let constant = state.constant(key.clone());
                            state
                                .emit(Op::ReadIndexConstant { source, constant }, &expression.span);
                        }
                        (ExprKind::Value(key), None) => {
                            let constant = state.constant(key.clone());
                            state.emit(Op::GetIndexConstant(constant), &expression.span);
                        }
                        (_, Some(source)) => {
                            self.expression(state, index)?;
                            state.emit(Op::ReadIndex { source }, &expression.span);
                        }
                        (_, None) => {
                            self.expression(state, index)?;
                            state.emit(Op::GetIndex, &expression.span);
                        }
                    }
                }
                ExprKind::Slice {
                    collection,
                    start,
                    end,
                    step,
                } => {
                    self.expression(state, collection)?;
                    if let Some(start) = start {
                        self.expression(state, start)?;
                    }
                    if let Some(end) = end {
                        self.expression(state, end)?;
                    }
                    if let Some(step) = step {
                        self.expression(state, step)?;
                    }
                    state.emit(
                        Op::GetSlice {
                            has_start: start.is_some(),
                            has_end: end.is_some(),
                            has_step: step.is_some(),
                        },
                        &expression.span,
                    );
                }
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
                ExprKind::Function {
                    parameters, body, ..
                } => {
                    for parameter in parameters {
                        self.tags(state, &parameter.tags, None, &expression.span)?;
                    }
                    let names = plain_parameters(parameters, &expression.span)?;
                    let (mut chunk, captures) =
                        self.function(&names, parameters, body, state, &expression.span)?;
                    if let Some(identity) = self.function_identity(&expression.span) {
                        chunk.callable_identity = Some(identity);
                    }
                    chunk.parameters = parameters
                        .iter()
                        .enumerate()
                        .map(|(index, parameter)| ParameterSignature {
                            name: parameter.name.clone(),
                            has_default: parameter.default.is_some(),
                            variadic: parameter.variadic,
                            kinds: self.parameter_kinds(&expression.span, index),
                        })
                        .collect();
                    let index = self.chunks.len();
                    chunk.name = format!("<fn #{index}>");
                    self.chunks.push(chunk);
                    state.emit(
                        Op::MakeClosure {
                            chunk: index,
                            captures,
                        },
                        &expression.span,
                    );
                }
            }
            Ok(())
        })
    }

    fn greater_op(&self, left: &Expr, right: &Expr) -> Op {
        if self.guard_comparisons {
            Op::GuardGreater
        } else if self.numeric_operands(left, right) {
            Op::GreaterNum
        } else {
            Op::Greater
        }
    }

    fn less_op(&self, left: &Expr, right: &Expr) -> Op {
        if self.guard_comparisons {
            Op::GuardLess
        } else if self.numeric_operands(left, right) {
            Op::LessNum
        } else {
            Op::Less
        }
    }

    fn numeric_operands(&self, left: &Expr, right: &Expr) -> bool {
        matches!(
            (
                self.expression_types.get(&left.span),
                self.expression_types.get(&right.span),
            ),
            (
                Some(super::semantic::Type::Num),
                Some(super::semantic::Type::Num),
            )
        )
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
