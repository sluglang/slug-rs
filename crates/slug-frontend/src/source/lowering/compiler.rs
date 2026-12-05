use std::collections::{HashMap, HashSet};

use slug_vm::{
    CallArgumentKind, CallableIdentity, Capture, Chunk, Entrypoint, EntrypointArguments, EnumValue,
    ForeignResourceSignature, MatchMapKey, MatchPattern, MatchRest, MatchType, ModuleDeclaration,
    ModuleTag, Op, ParameterSignature, Program, ProgramBuilder, SchemaField, SelectCase,
    SourceSpan, Value,
};

use super::{
    SourceEdit, SourceError, SourceErrorCode, SourcePosition, SourceRange,
    ast::{
        Binary, CallArgument, CasePattern, Expr, ExprKind, ForeignSignature, ListElement,
        MapPatternKey, MatchCase, Parameter, Pattern, Prefix, RestPattern, SelectCaseKind,
        StringPart, Tag, TypeAnnotation,
    },
    environment::{BoundaryCheck, CheckPlace, SemanticAnalysis},
    state::{Binding, State},
};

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

    fn entrypoint(&mut self) -> Result<Option<Entrypoint>, SourceError> {
        let candidates = self
            .expressions
            .iter()
            .filter_map(|expression| {
                entrypoint_candidate(expression).map(|(arguments, span)| (arguments, span.clone()))
            })
            .collect::<Vec<_>>();
        let mut entrypoint = None;
        for (arguments, span) in candidates {
            if entrypoint.is_some() {
                return Err(SourceError::semantic(
                    SourceErrorCode::InvalidEntrypoint,
                    "program has more than one eligible `main` entrypoint",
                    span,
                ));
            }
            let identity = self
                .function_identities
                .get(&span)
                .cloned()
                .ok_or_else(|| {
                    SourceError::semantic(
                        SourceErrorCode::InvalidEntrypoint,
                        "cannot identify program entrypoint",
                        span.clone(),
                    )
                })?;
            entrypoint = Some(Entrypoint::new(
                arguments,
                self.intern_callable_identity(identity),
            ));
        }
        Ok(entrypoint)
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

    /// Compiles an `if`. The branch that runs when control falls through the
    /// condition comes first: the `then` branch, unless the condition is
    /// negated (`!c`, `a != b`, `a >= b`, `a <= b`), when branching on the
    /// condition without its negation reaches `then` by the jump instead.
    fn compile_if(
        &mut self,
        state: &mut State,
        span: &SourceSpan,
        condition: &Expr,
        then_branch: &Expr,
        else_branch: Option<&Expr>,
        form: IfForm,
    ) -> Result<(), SourceError> {
        super::stack::grow(|| {
            let arm = |this: &mut Self, state: &mut State, arm: Option<&Expr>| match (arm, form) {
                (Some(arm), IfForm::Tail) => this.tail_expression(state, arm),
                (Some(arm), IfForm::Value) => this.expression(state, arm),
                (Some(arm), IfForm::Statement) => {
                    this.expression(state, arm)?;
                    state.emit(Op::Pop, span);
                    Ok(())
                }
                (None, IfForm::Statement) => Ok(()),
                (None, _) => {
                    state.emit(Op::Nil, span);
                    Ok(())
                }
            };
            // A statement without `else` has nothing to jump over, so it
            // keeps `then` first and needs no jump past the other branch.
            let swap = negated_condition(condition) && form != IfForm::Statement;
            let jumps = self.branch(state, condition, swap)?;
            let (first, second) = if swap {
                (else_branch, Some(then_branch))
            } else {
                (Some(then_branch), else_branch)
            };
            arm(self, state, first)?;
            if second.is_none() && form == IfForm::Statement {
                for jump in jumps {
                    state.patch(jump);
                }
                return Ok(());
            }
            let end = state.jump(span);
            for jump in jumps {
                state.patch(jump);
            }
            arm(self, state, second)?;
            state.patch(end);
            Ok(())
        })
    }

    /// Compiles `condition` to jumps instead of a value. The returned jumps
    /// are taken when its truthiness equals `when`; otherwise control falls
    /// through. `&&`, `||`, and `!` become control flow, and a negated
    /// comparison branches on the comparison itself.
    fn branch(
        &mut self,
        state: &mut State,
        condition: &Expr,
        when: bool,
    ) -> Result<Vec<usize>, SourceError> {
        super::stack::grow(|| {
            match &condition.kind {
                ExprKind::Prefix { operators, value }
                    if operators
                        .iter()
                        .all(|(operator, _)| matches!(operator, Prefix::Not)) =>
                {
                    return self.branch(state, value, when ^ (operators.len() % 2 == 1));
                }
                ExprKind::Binary {
                    left,
                    operator: operator @ (Binary::And | Binary::Or),
                    right,
                } => {
                    // `&&` is decided by a falsy operand, `||` by a truthy one.
                    let deciding = matches!(operator, Binary::Or);
                    let short_circuit = self.branch(state, left, deciding)?;
                    if when == deciding {
                        let mut jumps = short_circuit;
                        jumps.extend(self.branch(state, right, when)?);
                        return Ok(jumps);
                    }
                    let jumps = self.branch(state, right, when)?;
                    for jump in short_circuit {
                        state.patch(jump);
                    }
                    return Ok(jumps);
                }
                ExprKind::Binary {
                    left,
                    operator:
                        operator @ (Binary::NotEqual | Binary::GreaterEqual | Binary::LessEqual),
                    right,
                } => {
                    self.expression(state, left)?;
                    self.expression(state, right)?;
                    let comparison = match operator {
                        Binary::NotEqual => Op::Equal,
                        Binary::GreaterEqual => self.less_op(left, right),
                        _ => self.greater_op(left, right),
                    };
                    state.emit(comparison, &condition.span);
                    return Ok(primitive_branch(state, !when, &condition.span));
                }
                _ => {}
            }
            self.expression(state, condition)?;
            Ok(primitive_branch(state, when, &condition.span))
        })
        .map_err(|error: SourceError| error.claimed_by(condition))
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

    /// A named function given to a parametric function, as a literal that
    /// calls it by name past its checks, `fn(a, b) { insert(a, b) }`: the
    /// function passes it only values its other arguments and results prove,
    /// as it would a literal of its own.
    fn trusted_reference(
        &mut self,
        state: &mut State,
        expression: &Expr,
        name: &str,
        arity: usize,
    ) -> Result<(), SourceError> {
        let span = expression.span.clone();
        let names = (0..arity)
            .map(|index| format!(" {name} {index}"))
            .collect::<Vec<_>>();
        let at = |kind: ExprKind| Expr::new(kind, span.clone(), expression.end);
        let call = at(ExprKind::Call {
            callee: Box::new(at(ExprKind::Name(name.to_string()))),
            arguments: names
                .iter()
                .map(|parameter| CallArgument::Positional(at(ExprKind::Name(parameter.clone()))))
                .collect(),
        });
        let literal = at(ExprKind::Function {
            type_parameters: Vec::new(),
            type_bounds: Vec::new(),
            parameters: names
                .into_iter()
                .map(|parameter| Parameter {
                    name: parameter,
                    discard: false,
                    tags: Vec::new(),
                    annotation: None,
                    default: None,
                    variadic: false,
                })
                .collect(),
            return_annotation: None,
            body: Box::new(call),
        });
        self.trusted_closures.insert(span.clone());
        self.proven_calls.insert(span.clone());
        // The literal and its call share the name's place, which the
        // reference is compiled once for.
        self.trusted_references.remove(&span);
        let result = self.expression_inner(state, &literal);
        self.trusted_references.insert(span, arity);
        result
    }

    /// Emits the runtime checks the checker recorded at `site` whose places
    /// `wanted` selects, of the value on the stack, which stays there.
    fn emit_checks(
        &mut self,
        state: &mut State,
        site: &SourceSpan,
        wanted: impl Fn(&CheckPlace) -> bool,
    ) -> Result<(), SourceError> {
        let Some(checks) = self.boundary_checks.get(site) else {
            return Ok(());
        };
        let checks = checks
            .iter()
            .filter(|check| wanted(&check.place))
            .cloned()
            .collect::<Vec<_>>();
        for check in checks {
            self.emit_check(state, &check, site)?;
        }
        Ok(())
    }

    /// The kinds the entry check of parameter `index` of the function at
    /// `site` accepts, when it has one, by which a dynamic call to an
    /// overload set chooses a member.
    fn parameter_kinds(&self, site: &SourceSpan, index: usize) -> Option<u32> {
        let check = self.boundary_checks.get(site)?.iter().find(|check| {
            matches!(check.place, CheckPlace::Parameter { index: checked, .. } if checked == index)
        })?;
        let mut operands = Vec::new();
        lower_check_type(&check.runtime, &mut operands, &mut |_| false)
            .and_then(|constraint| shallow_check_kinds(&constraint))
    }

    /// The kinds the field `name` of the schema at `site` accepts, and its
    /// annotated type, when the checker recorded a check of it: the schema
    /// checks each value given the field by kind, as a construction may not
    /// know the schema.
    fn schema_field_check(&self, site: &SourceSpan, name: &str) -> Option<(u32, String)> {
        let check = self
            .boundary_checks
            .get(site)?
            .iter()
            .find(|check| matches!(&check.place, CheckPlace::Field(field) if field == name))?;
        let mut operands = Vec::new();
        let kinds = lower_check_type(&check.runtime, &mut operands, &mut |_| false)
            .and_then(|constraint| shallow_check_kinds(&constraint))?;
        Some((kinds, check.expected.to_string()))
    }

    /// `signature`, with its result checked by kind when the checker
    /// recorded a check of the result of the `foreign` declaration at
    /// `site`. Host code gives its result, which is checked when it returns;
    /// as only its kind is checked, `list<str>` is checked to be a list.
    fn check_foreign_result(
        &self,
        signature: ForeignResourceSignature,
        site: &SourceSpan,
    ) -> ForeignResourceSignature {
        let check = self.boundary_checks.get(site).and_then(|checks| {
            checks
                .iter()
                .find(|check| matches!(check.place, CheckPlace::ForeignResult))
        });
        let Some(check) = check else {
            return signature;
        };
        let mut operands = Vec::new();
        let kinds = lower_check_type(&check.runtime, &mut operands, &mut |_| false)
            .and_then(|constraint| shallow_check_kinds(&constraint));
        match kinds {
            Some(kinds) => signature.with_result_kinds(kinds, check.expected.to_string()),
            None => signature,
        }
    }

    /// Emits one check of the value on the stack: a match against
    /// `_: expected`, leaving the value, whose failure is a runtime error
    /// naming the place.
    fn emit_check(
        &mut self,
        state: &mut State,
        check: &BoundaryCheck,
        site: &SourceSpan,
    ) -> Result<(), SourceError> {
        let mut operands = Vec::new();
        // A schema the check cannot name from here, as one private to
        // another module, is checked only to be some struct's.
        let mut reachable = |name: &str| {
            let first = name.split('.').next().unwrap_or(name);
            state.lookup(first).is_some()
                || self.globals.contains_key(first)
                || self.is_builtin(first)
        };
        let Some(constraint) = lower_check_type(&check.runtime, &mut operands, &mut reachable)
        else {
            return Ok(());
        };
        let message = format!("{}\0{}", check.expected, check_place_text(&check.place));
        // A first-order type's check tests only the value's kind, in place.
        if let Some(kinds) = check_kinds(&constraint) {
            let message = state.constant(Value::string(message));
            state.emit(Op::CheckKinds { kinds, message }, site);
            return Ok(());
        }
        for operand in &operands {
            self.emit_pattern_operand(state, operand, site)?;
        }
        let failed = state.match_case(
            MatchPattern::Constrained {
                pattern: Box::new(MatchPattern::Wildcard),
                constraint,
            },
            operands.len(),
            site,
        );
        let end = state.jump(site);
        state.patch(failed);
        let message = state.constant(Value::string(message));
        state.emit(Op::CheckFailed(message), site);
        state.patch(end);
        Ok(())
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
    fn tags(
        &mut self,
        state: &mut State,
        tags: &[Tag],
        declaration: Option<usize>,
        span: &SourceSpan,
    ) -> Result<(), SourceError> {
        super::stack::grow(|| {
            for (tag_index, tag) in tags.iter().enumerate() {
                debug_assert!(
                    !tag.name.is_empty(),
                    "the parser only constructs named tags"
                );
                for argument in &tag.arguments {
                    self.expression(state, argument)?;
                }
                if let Some(declaration) = declaration {
                    state.emit(
                        Op::RecordModuleTag {
                            declaration,
                            tag: tag_index,
                            arguments: tag.arguments.len(),
                        },
                        span,
                    );
                } else {
                    for argument in &tag.arguments {
                        state.emit(Op::Pop, &argument.span);
                    }
                }
            }
            Ok(())
        })
    }

    /// A schema of `fields`, with each default evaluated now.
    fn struct_schema(
        &mut self,
        state: &mut State,
        fields: &[super::ast::StructSchemaField],
        expression: &Expr,
    ) -> Result<(), SourceError> {
        let mut seen = HashSet::new();
        for field in fields {
            if !seen.insert(field.name.as_str()) {
                return Err(SourceError::semantic(
                    SourceErrorCode::DuplicateName,
                    format!("duplicate struct field '{}'", field.name),
                    expression.span.clone(),
                )
                .with_extent(expression));
            }
            if let Some(default) = &field.default {
                self.expression(state, default)?;
            }
        }
        state.emit(
            Op::StructSchema(
                fields
                    .iter()
                    .map(|field| SchemaField {
                        name: field.name.clone(),
                        has_default: field.default.is_some(),
                        check: self.schema_field_check(&expression.span, &field.name),
                    })
                    .collect(),
            ),
            &expression.span,
        );
        Ok(())
    }

    fn module_declaration_index(&self, expression: &Expr) -> usize {
        self.expressions
            .iter()
            .filter(|candidate| {
                matches!(
                    candidate.kind,
                    ExprKind::Declare { .. }
                        | ExprKind::Foreign { .. }
                        | ExprKind::Resource { .. }
                        | ExprKind::Enum { .. }
                )
            })
            .position(|candidate| candidate.span == expression.span)
            .expect("compiled declaration was recorded")
    }
    fn compile_match(
        &mut self,
        state: &mut State,
        subject: &Expr,
        cases: &[MatchCase],
        tail: bool,
    ) -> Result<(), SourceError> {
        super::stack::grow(|| {
            let lowered = cases
                .iter()
                .map(|case| {
                    let constraints = self.match_constraints.get(&case.span).ok_or_else(|| {
                        SourceError::semantic(
                            SourceErrorCode::Internal,
                            "missing resolved match constraints",
                            case.span.clone(),
                        )
                        .with_end(case.end)
                    })?;
                    lower_case_patterns(
                        &case.patterns,
                        constraints,
                        &self.pattern_constraints,
                        &case.span,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?;
            // A match on a list of the first locals, such as a function's
            // `match` body on its parameters, reads them where they are
            // instead of building the list.
            let locals = local_list_subject(state, subject).is_some_and(|count| {
                lowered
                    .iter()
                    .all(|(pattern, ..)| local_list_pattern(pattern, count).is_some())
            });
            if !locals {
                self.expression(state, subject)?;
            }
            let mut ends = Vec::new();
            for (case, (pattern, names, operands)) in cases.iter().zip(lowered) {
                for operand in &operands {
                    self.emit_pattern_operand(state, operand, &case.span)?;
                }
                let next = if locals {
                    let pattern = local_list_pattern(&pattern, usize::MAX)
                        .expect("pattern was checked")
                        .clone();
                    state.match_locals(pattern, operands.len(), &case.span)
                } else {
                    state.match_case(pattern, operands.len(), &case.span)
                };
                state.enter_scope();
                let slots = names
                    .into_iter()
                    .map(|name| state.declare(name, false, false))
                    .collect::<Vec<_>>();
                for slot in slots.iter().rev() {
                    state.emit(Op::SetLocal(*slot), &case.span);
                }
                let guard_next = if let Some(guard) = &case.guard {
                    Some(self.guard_branch(state, guard)?)
                } else {
                    None
                };
                if !locals {
                    state.emit(Op::Pop, &case.span);
                }
                if tail {
                    self.tail_expression(state, &case.value)?;
                } else {
                    self.expression(state, &case.value)?;
                }
                state.leave_scope();
                ends.push(state.jump(&case.span));
                state.patch(next);
                for jump in guard_next.into_iter().flatten() {
                    state.patch(jump);
                }
            }
            // Every match covers its subject's values, which the checker
            // proves; one that does not match throws, as a destructuring does.
            if !locals {
                state.emit(Op::Pop, &subject.span);
            }
            state.emit(Op::MatchFailure { unmatched: true }, &subject.span);
            for end in ends {
                state.patch(end);
            }
            Ok(())
        })
    }

    /// Compiles a match guard to the jumps it takes when it fails.
    fn guard_branch(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<Vec<usize>, SourceError> {
        super::stack::grow(|| {
            let previous = std::mem::replace(&mut self.guard_comparisons, true);
            let result = self.branch(state, expression, false);
            self.guard_comparisons = previous;
            result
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

    fn compile_pipeline_call(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<(), SourceError> {
        super::stack::grow(|| {
            if let ExprKind::Call { callee, arguments } = &expression.kind {
                self.expression(state, callee)?;
                let mut kinds = Vec::with_capacity(arguments.len());
                for argument in arguments {
                    let argument = match argument {
                        CallArgument::Positional(argument) => {
                            kinds.push(CallArgumentKind::Positional);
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
                let op = if let Some(identity) = self.selected_identity(&expression.span) {
                    Op::PipelineCallSelected { kinds, identity }
                } else {
                    Op::PipelineCall(kinds)
                };
                state.emit(op, &expression.span);
            } else {
                self.expression(state, expression)?;
                let op = self.selected_identity(&expression.span).map_or_else(
                    || Op::PipelineCall(Vec::new()),
                    |identity| Op::PipelineCallSelected {
                        kinds: Vec::new(),
                        identity,
                    },
                );
                state.emit(op, &expression.span);
            }
            Ok(())
        })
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

    fn selected_identity(&mut self, span: &SourceSpan) -> Option<usize> {
        let identity = self.selected_calls.get(span)?.clone();
        Some(self.intern_callable_identity(identity))
    }

    fn function_identity(&mut self, span: &SourceSpan) -> Option<usize> {
        let identity = self.function_identities.get(span)?.clone();
        Some(self.intern_callable_identity(identity))
    }

    fn intern_callable_identity(&mut self, identity: CallableIdentity) -> usize {
        if let Some(index) = self
            .callable_identities
            .iter()
            .position(|existing| existing == &identity)
        {
            return index;
        }
        let index = self.callable_identities.len();
        self.callable_identities.push(identity);
        index
    }
    fn emit_pattern_operand(
        &mut self,
        state: &mut State,
        operand: &PatternOperand,
        span: &SourceSpan,
    ) -> Result<(), SourceError> {
        let name = match operand {
            PatternOperand::Pinned(name) | PatternOperand::StructSchema(name) => name,
            PatternOperand::Computed(expression) => return self.expression(state, expression),
        };
        let binding = state
            .lookup(name)
            .or_else(|| {
                self.globals
                    .get(name)
                    .map(|mutable| Binding::Global { mutable: *mutable })
            })
            .or_else(|| {
                self.is_builtin(name)
                    .then_some(Binding::Global { mutable: false })
            })
            .ok_or_else(|| {
                SourceError::semantic(
                    SourceErrorCode::UnknownName,
                    format!("unknown pinned binding `{name}`"),
                    span.clone(),
                )
            })?;
        match binding {
            Binding::Global { .. } => state.emit(Op::GetGlobal(name.into()), span),
            Binding::Local { slot, .. } => state.emit(Op::GetLocal(slot), span),
            Binding::Capture { slot, .. } => state.emit(Op::GetCapture(slot), span),
            Binding::Inherited { .. } => unreachable!("inherited bindings are captured lazily"),
        }
        Ok(())
    }
    fn bind_pattern(
        &mut self,
        state: &mut State,
        pattern: &Pattern,
        mutable: bool,
        callable: bool,
        span: &SourceSpan,
    ) -> Result<(), SourceError> {
        super::stack::grow(|| {
            if matches!(pattern, Pattern::MapAll) {
                if !state.is_root() {
                    return Err(SourceError::semantic(
                        SourceErrorCode::TopLevelOnly,
                        "{*} declarations are only valid at top level",
                        span.clone(),
                    ));
                }
                state.emit(Op::DefineMapGlobals, span);
                return Ok(());
            }
            let names = pattern_bindings(pattern, span)?;
            // A plain local name always matches, so it binds the value
            // directly; `SetLocal` resolves a module binding as the match
            // would. A top-level name keeps the match, because
            // `DefineGlobal` stores a binding unresolved.
            if let Pattern::Binding(name) = pattern
                && !state.is_root()
            {
                let slot = state.declare(name.clone(), mutable, callable);
                state.emit(Op::SetLocal(slot), span);
                return Ok(());
            }
            let mut operands = Vec::new();
            let pattern = lower_pattern(pattern, &self.pattern_constraints, &mut operands)?;
            for operand in &operands {
                self.emit_pattern_operand(state, operand, span)?;
            }
            state.emit(
                Op::TryMatch {
                    pattern,
                    bindings: names.len(),
                    operands: operands.len(),
                },
                span,
            );
            let failed = state.jump_if_false_pop(span);
            let bindings = names
                .into_iter()
                .map(|name| {
                    let binding = if state.is_root() {
                        Binding::Global { mutable }
                    } else {
                        Binding::Local {
                            slot: state.declare(name.clone(), mutable, callable),
                            mutable,
                        }
                    };
                    (name, binding)
                })
                .collect::<Vec<_>>();
            for (name, binding) in bindings.iter().rev() {
                match binding {
                    Binding::Global { .. } => state.emit(Op::DefineGlobal(name.clone()), span),
                    Binding::Local { slot, .. } => state.emit(Op::SetLocal(*slot), span),
                    Binding::Capture { .. } => unreachable!("new bindings cannot be captures"),
                    Binding::Inherited { .. } => unreachable!("new bindings cannot be inherited"),
                }
            }
            let end = state.jump(span);
            state.patch(failed);
            for _ in &bindings {
                state.emit(Op::Pop, span);
            }
            state.emit(Op::MatchFailure { unmatched: false }, span);
            state.patch(end);
            Ok(())
        })
    }
    #[allow(clippy::too_many_lines)]
    fn tail_expression(&mut self, state: &mut State, expression: &Expr) -> Result<(), SourceError> {
        super::stack::grow(|| {
            match &expression.kind {
                ExprKind::Recur(arguments) => {
                    if !state.allows_return() {
                        return Err(SourceError::semantic(
                            SourceErrorCode::InvalidControlFlow,
                            "recur is only valid inside a function",
                            expression.span.clone(),
                        )
                        .with_extent(expression));
                    }
                    let positional = arguments
                        .iter()
                        .all(|argument| matches!(argument, CallArgument::Positional(_)));
                    let mut kinds = (!positional).then(|| Vec::with_capacity(arguments.len()));
                    for (index, argument) in arguments.iter().enumerate() {
                        let argument = match argument {
                            CallArgument::Positional(argument) => {
                                if let Some(kinds) = &mut kinds {
                                    kinds.push(CallArgumentKind::Positional);
                                }
                                argument
                            }
                            CallArgument::Named { name, value } => {
                                kinds
                                    .as_mut()
                                    .expect("non-positional recur needs argument metadata")
                                    .push(CallArgumentKind::Named(name.clone()));
                                value
                            }
                            CallArgument::Spread(argument) => {
                                kinds
                                    .as_mut()
                                    .expect("non-positional recur needs argument metadata")
                                    .push(CallArgumentKind::Spread);
                                argument
                            }
                        };
                        self.expression(state, argument)?;
                        // A full positional `recur` re-enters past the entry
                        // checks: what the checker cannot prove is checked
                        // here instead.
                        if positional {
                            self.emit_checks(state, &expression.span, |place| {
                                matches!(place, CheckPlace::Parameter { index: checked, .. } if *checked == index)
                            })?;
                        }
                    }
                    state.emit(
                        if positional {
                            Op::RecurPositional(arguments.len())
                        } else {
                            Op::Recur(kinds.expect("non-positional recur collected metadata"))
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
                        if index + 1 == values.len() {
                            self.tail_expression(state, value)?;
                        } else {
                            self.statement(state, value)?;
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
                    IfForm::Tail,
                )?,
                ExprKind::Match { subject, cases } => {
                    let subject = subject.as_deref().ok_or_else(|| {
                        SourceError::semantic(
                            SourceErrorCode::InvalidMatch,
                            "match requires a subject or pipeline input",
                            expression.span.clone(),
                        )
                        .with_extent(expression)
                    })?;
                    self.compile_match(state, subject, cases, true)?;
                }
                _ => self.expression(state, expression)?,
            }
            Ok(())
        })
    }
    fn function(
        &mut self,
        parameters: &[String],
        parameter_metadata: &[Parameter],
        body: &Expr,
        parent: &mut State,
        span: &SourceSpan,
    ) -> Result<(Chunk, Vec<Capture>), SourceError> {
        super::stack::grow(|| {
            let mut state = State::function(parameters, parent.visible());
            state.inherit_later(parent);
            for (slot, parameter) in parameter_metadata.iter().enumerate() {
                if let Some(default) = &parameter.default {
                    let end = state.jump_if_provided(slot, &default.span);
                    self.expression(&mut state, default)?;
                    state.emit(Op::SetLocal(slot), &default.span);
                    state.patch(end);
                }
            }
            // Each parameter is checked on entry, after its default: any
            // caller may call the function. A full positional `recur`
            // re-enters past these checks, its arguments checked where it
            // is; any other `recur` restarts at the first instruction.
            let mut checked = false;
            // A function literal given to a parametric function is passed
            // only values its parameters' types describe, and checks none.
            let trusted = self.trusted_closures.contains(span);
            for slot in 0..parameter_metadata.len() {
                if !trusted
                    && self.boundary_checks.get(span).is_some_and(|checks| {
                        checks.iter().any(|check| {
                        matches!(check.place, CheckPlace::Parameter { index, .. } if index == slot)
                    })
                    })
                {
                    state.emit(Op::GetLocal(slot), span);
                    self.emit_checks(&mut state, span, |place| {
                        matches!(place, CheckPlace::Parameter { index, .. } if *index == slot)
                    })?;
                    state.emit(Op::Pop, span);
                    checked = true;
                }
            }
            // Where a `recur` passing every argument re-enters, past the
            // defaults, which it does not need, and the entry checks, which
            // its own checks replace.
            let recur_entry = checked.then(|| state.chunk_len());
            self.tail_function_body(&mut state, body)?;
            self.emit_checks(&mut state, span, |place| {
                matches!(place, CheckPlace::Result)
            })?;
            state.emit(Op::Return, &body.span);
            let captures = parent.resolve_child_captures(state.captures());
            let mut chunk = state.finish("<fn>", parameters.len());
            chunk.recur_entry = recur_entry;
            Ok((chunk, captures))
        })
    }

    fn tail_function_body(&mut self, state: &mut State, body: &Expr) -> Result<(), SourceError> {
        super::stack::grow(|| {
            let ExprKind::Block(values) = &body.kind else {
                return self.tail_expression(state, body);
            };
            hoist_functions(state, values);
            for (index, value) in values.iter().enumerate() {
                if index + 1 == values.len() {
                    self.tail_expression(state, value)?;
                } else {
                    self.statement(state, value)?;
                }
            }
            if values.is_empty() {
                state.emit(Op::Nil, &body.span);
            }
            Ok(())
        })
    }
}

/// How an `if`'s branches are compiled: for their value, in tail position,
/// or as a statement whose value is discarded.
#[derive(Clone, Copy, PartialEq, Eq)]
enum IfForm {
    Value,
    Tail,
    Statement,
}

/// Whether `condition` is a negation that branching can absorb: `!c`, or a
/// comparison compiled as the opposite comparison and `Not`.
fn negated_condition(condition: &Expr) -> bool {
    match &condition.kind {
        ExprKind::Prefix { operators, .. } => {
            operators
                .iter()
                .all(|(operator, _)| matches!(operator, Prefix::Not))
                && operators.len() % 2 == 1
        }
        ExprKind::Binary { operator, .. } => matches!(
            operator,
            Binary::NotEqual | Binary::GreaterEqual | Binary::LessEqual
        ),
        _ => false,
    }
}

/// Whether evaluating `expression` can run no user code: it reads names and
/// literals and applies built-in operators, so it cannot rebind a module
/// name.
fn runs_no_code(expression: &Expr) -> bool {
    match &expression.kind {
        ExprKind::Value(_) | ExprKind::Name(_) | ExprKind::Interpolate(_) => true,
        ExprKind::Prefix { value, .. } => runs_no_code(value),
        ExprKind::Binary {
            left,
            operator,
            right,
        } => !matches!(operator, Binary::Pipeline) && runs_no_code(left) && runs_no_code(right),
        ExprKind::Index { collection, index } => runs_no_code(collection) && runs_no_code(index),
        ExprKind::List(values) => values.iter().all(|value| match value {
            ListElement::Value(value) | ListElement::Spread(value) => runs_no_code(value),
        }),
        _ => false,
    }
}

/// Branches on the value on the stack, jumping when its truthiness equals
/// `when`. A jump on a truthy value is a `JumpIfFalsePop` over a `Jump`.
fn primitive_branch(state: &mut State, when: bool, span: &SourceSpan) -> Vec<usize> {
    let skip = state.jump_if_false_pop(span);
    if !when {
        return vec![skip];
    }
    let jump = state.jump(span);
    state.patch(skip);
    vec![jump]
}

/// Declares the slot of each function a block declares by name, so the
/// block's functions can call one another whatever their order. Only
/// functions are hoisted: a function body runs after the block has declared
/// it, while other values could be read before they exist.
fn hoist_functions(state: &mut State, values: &[Expr]) {
    if state.is_root() {
        return;
    }
    for value in values {
        if let ExprKind::Declare {
            pattern: Pattern::Binding(name),
            value: declared,
            mutable,
            ..
        } = &value.kind
        {
            if matches!(declared.kind, ExprKind::Function { .. }) {
                state.hoist(name, *mutable);
            } else {
                state.declare_later(name);
            }
        }
    }
}

fn plain_parameters(
    parameters: &[Parameter],
    span: &SourceSpan,
) -> Result<Vec<String>, SourceError> {
    let mut names = HashSet::new();
    let mut plain = Vec::with_capacity(parameters.len());
    for parameter in parameters {
        if !parameter.discard && !names.insert(&parameter.name) {
            return Err(SourceError::semantic(
                SourceErrorCode::DuplicateName,
                format!("duplicate parameter '{}'", parameter.name),
                span.clone(),
            ));
        }
        plain.push(parameter.name.clone());
    }
    Ok(plain)
}

#[derive(Clone, Debug)]
enum PatternOperand {
    Pinned(String),
    Computed(Expr),
    StructSchema(String),
}

/// `pattern` as the VM matches it; `constraints` are the types of the typed
/// bindings inside it, by their colons' spans.
fn lower_pattern(
    pattern: &Pattern,
    constraints: &HashMap<SourceSpan, super::semantic::Type>,
    operands: &mut Vec<PatternOperand>,
) -> Result<MatchPattern, SourceError> {
    super::stack::grow(|| {
        Ok(match pattern {
            Pattern::Literal(value) => MatchPattern::Literal(value.clone()),
            Pattern::Wildcard => MatchPattern::Wildcard,
            Pattern::Binding(_) => MatchPattern::Binding,
            Pattern::Pinned(name) => {
                let index = operands.len();
                operands.push(PatternOperand::Pinned(name.clone()));
                MatchPattern::Pinned(index)
            }
            Pattern::At { pattern, .. } => {
                MatchPattern::At(Box::new(lower_pattern(pattern, constraints, operands)?))
            }
            Pattern::Typed { pattern, span, .. } => {
                let Some(constraint) = constraints.get(span) else {
                    return Err(SourceError::semantic(
                        SourceErrorCode::Internal,
                        "missing resolved pattern type",
                        span.as_ref().clone(),
                    ));
                };
                MatchPattern::Constrained {
                    pattern: Box::new(lower_pattern(pattern, constraints, operands)?),
                    constraint: lower_match_type(constraint, operands)?,
                }
            }
            Pattern::List { items, rest } => MatchPattern::List {
                items: items
                    .iter()
                    .map(|pattern| lower_pattern(pattern, constraints, operands))
                    .collect::<Result<_, _>>()?,
                rest: lower_rest_pattern(rest.as_ref()),
            },
            Pattern::Map {
                entries,
                rest,
                exact,
            } => MatchPattern::Map {
                entries: entries
                    .iter()
                    .map(|(key, pattern)| {
                        let key = match key {
                            MapPatternKey::String(key) => MatchMapKey::String(key.clone()),
                            MapPatternKey::Computed(expression) => {
                                let index = operands.len();
                                operands.push(PatternOperand::Computed(expression.clone()));
                                MatchMapKey::Operand(index)
                            }
                        };
                        Ok((key, lower_pattern(pattern, constraints, operands)?))
                    })
                    .collect::<Result<_, SourceError>>()?,
                rest: lower_rest_pattern(rest.as_ref()),
                exact: *exact,
            },
            Pattern::MapAll => unreachable!("{{*}} declarations do not lower to match bytecode"),
            Pattern::EnumCase { path, case } => {
                let mut value = Expr::new(
                    ExprKind::Name(path.split('.').next().expect("enum path has a name").into()),
                    SourceSpan::new("<internal>", 1, 1),
                    SourcePosition { line: 1, column: 1 },
                );
                for member in path
                    .split('.')
                    .skip(1)
                    .chain(std::iter::once(case.as_str()))
                {
                    value = Expr::new(
                        ExprKind::Index {
                            collection: Box::new(value),
                            index: Box::new(Expr::new(
                                ExprKind::Value(Value::string(member)),
                                SourceSpan::new("<internal>", 1, 1),
                                SourcePosition { line: 1, column: 1 },
                            )),
                        },
                        SourceSpan::new("<internal>", 1, 1),
                        SourcePosition { line: 1, column: 1 },
                    );
                }
                let index = operands.len();
                operands.push(PatternOperand::Computed(value));
                MatchPattern::Enum(index)
            }
        })
    })
}

/// The length of a list literal whose elements name locals `0, 1, ...` in
/// order, which `MatchLocals` can read in place.
fn local_list_subject(state: &State, subject: &Expr) -> Option<usize> {
    let ExprKind::List(elements) = &subject.kind else {
        return None;
    };
    elements
        .iter()
        .enumerate()
        .all(|(index, element)| {
            matches!(
                element,
                ListElement::Value(Expr { kind: ExprKind::Name(name), .. })
                    if matches!(state.lookup_local(name), Some(slot) if slot == index)
            )
        })
        .then_some(elements.len())
}

/// The list pattern a case applies to a `count`-element local list subject,
/// when it is one `MatchLocals` can test item by item: a list pattern of a
/// length that can match, without a rest binding, and constrained at most
/// to being a list. A `count` of `usize::MAX` skips the length check.
fn local_list_pattern(pattern: &MatchPattern, count: usize) -> Option<&MatchPattern> {
    match pattern {
        MatchPattern::Constrained {
            pattern,
            constraint,
        } if matches!(constraint, MatchType::Any | MatchType::List(None))
            || matches!(constraint, MatchType::List(Some(item)) if matches!(**item, MatchType::Any)) =>
        {
            local_list_pattern(pattern, count)
        }
        MatchPattern::List { items, rest } => match rest {
            MatchRest::None if count == usize::MAX || items.len() == count => Some(pattern),
            MatchRest::Discard if count == usize::MAX || items.len() <= count => Some(pattern),
            _ => None,
        },
        _ => None,
    }
}

fn lower_case_patterns(
    patterns: &[CasePattern],
    constraints: &[Option<super::semantic::Type>],
    nested: &HashMap<SourceSpan, super::semantic::Type>,
    span: &SourceSpan,
) -> Result<(MatchPattern, Vec<String>, Vec<PatternOperand>), SourceError> {
    if patterns.len() != constraints.len() {
        return Err(SourceError::semantic(
            SourceErrorCode::Internal,
            "missing resolved match constraint",
            span.clone(),
        ));
    }
    if patterns
        .iter()
        .any(|pattern| matches!(pattern.pattern, Pattern::MapAll))
    {
        return Err(SourceError::semantic(
            SourceErrorCode::TopLevelOnly,
            "{*} is only valid in a top-level declaration",
            span.clone(),
        ));
    }
    let mut operands = Vec::new();
    if let [pattern] = patterns {
        return Ok((
            lower_case_pattern(pattern, constraints[0].as_ref(), nested, &mut operands)?,
            pattern_bindings(&pattern.pattern, span)?,
            operands,
        ));
    }

    for pattern in patterns {
        if !pattern_bindings(&pattern.pattern, span)?.is_empty() {
            return Err(SourceError::semantic(
                SourceErrorCode::InvalidPattern,
                "match alternatives cannot introduce bindings",
                span.clone(),
            ));
        }
    }
    Ok((
        MatchPattern::Alternatives(
            patterns
                .iter()
                .zip(constraints)
                .map(|(pattern, constraint)| {
                    lower_case_pattern(pattern, constraint.as_ref(), nested, &mut operands)
                })
                .collect::<Result<Vec<_>, _>>()?,
        ),
        Vec::new(),
        operands,
    ))
}

fn lower_case_pattern(
    case_pattern: &CasePattern,
    constraint: Option<&super::semantic::Type>,
    nested: &HashMap<SourceSpan, super::semantic::Type>,
    operands: &mut Vec<PatternOperand>,
) -> Result<MatchPattern, SourceError> {
    let pattern = lower_pattern(&case_pattern.pattern, nested, operands)?;
    let Some(constraint) = constraint else {
        return Ok(pattern);
    };
    Ok(MatchPattern::Constrained {
        pattern: Box::new(pattern),
        constraint: lower_match_type(constraint, operands)?,
    })
}

/// The expression `a.b.c` reads, for a dotted `path`.
fn member_path(path: &str) -> Expr {
    let span = SourceSpan::new("<internal>", 1, 1);
    let end = SourcePosition { line: 1, column: 1 };
    let mut segments = path.split('.');
    let first = segments.next().unwrap_or(path);
    segments.fold(
        Expr::new(ExprKind::Name(first.to_owned()), span.clone(), end),
        |collection, segment| {
            Expr::new(
                ExprKind::Index {
                    collection: Box::new(collection),
                    index: Box::new(Expr::new(
                        ExprKind::Value(Value::string(segment)),
                        span.clone(),
                        end,
                    )),
                },
                span.clone(),
                end,
            )
        },
    )
}

/// What a check of a value against `value_type` tests, or `None` when it
/// tests nothing: `unknown`, a type parameter, whose check is erased, and a
/// type every value conforms to. A function, task, or channel type tests the
/// value's kind; a tuple, each position; a recursive type, by unfolding as
/// the value is walked; and a generic struct, its fields that use a type
/// parameter, with its type arguments.
fn lower_check_type(
    value_type: &super::semantic::Type,
    operands: &mut Vec<PatternOperand>,
    reachable: &mut dyn FnMut(&str) -> bool,
) -> Option<MatchType> {
    lower_check_type_in(value_type, operands, reachable, &mut Vec::new())
}

/// [`lower_check_type`] inside the recursive types `recursion` names,
/// innermost last.
fn lower_check_type_in(
    value_type: &super::semantic::Type,
    operands: &mut Vec<PatternOperand>,
    reachable: &mut dyn FnMut(&str) -> bool,
    recursion: &mut Vec<String>,
) -> Option<MatchType> {
    use super::semantic::Type;

    if value_type.accepts_every_value() {
        return None;
    }
    let anything = || MatchType::Union(vec![MatchType::Any, MatchType::Nil]);
    let part = |value_type: &Type,
                operands: &mut Vec<PatternOperand>,
                reachable: &mut dyn FnMut(&str) -> bool,
                recursion: &mut Vec<String>| {
        lower_check_type_in(value_type, operands, reachable, recursion)
    };
    match value_type {
        Type::Unknown | Type::Generic(_) | Type::AliasApplication(..) => None,
        // No value is of type `never`, so its check rejects every value.
        Type::Never => Some(MatchType::Union(Vec::new())),
        Type::Recursive { name, body } => {
            recursion.push(name.clone());
            let body = part(body, operands, reachable, recursion);
            recursion.pop();
            Some(MatchType::Recursive(Box::new(
                body.unwrap_or_else(anything),
            )))
        }
        Type::RecursionVar(name) => recursion
            .iter()
            .rev()
            .position(|enclosing| enclosing == name)
            .map(MatchType::Recur),
        Type::Function(_) => Some(MatchType::Function),
        Type::Task(_) => Some(MatchType::Task),
        Type::Channel(_) => Some(MatchType::Channel),
        Type::List(Some(element)) => Some(MatchType::List(
            part(element, operands, reachable, recursion).map(Box::new),
        )),
        Type::Map(Some((key, value))) => {
            let key = part(key, operands, reachable, recursion);
            let value = part(value, operands, reachable, recursion);
            Some(MatchType::Map((key.is_some() || value.is_some()).then(
                || {
                    (
                        Box::new(key.unwrap_or_else(anything)),
                        Box::new(value.unwrap_or_else(anything)),
                    )
                },
            )))
        }
        Type::Tuple(elements) => Some(MatchType::Tuple(
            elements
                .iter()
                .map(|element| {
                    part(element, operands, reachable, recursion).unwrap_or_else(anything)
                })
                .collect(),
        )),
        Type::Union(members) => members
            .iter()
            .map(|member| part(member, operands, reachable, recursion))
            .collect::<Option<Vec<_>>>()
            .map(MatchType::Union),
        Type::Record { fields, .. } => Some(MatchType::Record(
            fields
                .iter()
                .map(|(name, field)| {
                    (
                        name.clone(),
                        part(field, operands, reachable, recursion).unwrap_or_else(anything),
                    )
                })
                .collect(),
        )),
        Type::Struct(Some(identity), arguments) => {
            // A schema is identified by where it was declared, which the
            // runtime keeps with it; a payload case's, by its enum's member,
            // when the check can name it.
            let base = if let Some((path, line, column)) = identity
                .declaration_position()
                .filter(|_| identity.explicit_runtime_module() != Some("slug.builtin"))
            {
                MatchType::DeclaredStruct {
                    path: path.into(),
                    line,
                    column,
                }
            } else if reachable(&identity.name) {
                lower_match_type(&Type::Struct(Some(identity.clone()), Vec::new()), operands)
                    .ok()?
            } else {
                MatchType::Struct(None)
            };
            let fields = super::semantic::parameterized_fields(identity, arguments)
                .into_iter()
                .filter_map(|(name, field)| {
                    part(&field, operands, reachable, recursion).map(|field| (name, field))
                })
                .collect::<Vec<_>>();
            Some(if fields.is_empty() {
                base
            } else {
                MatchType::Fields(Box::new(base), fields)
            })
        }
        other => lower_match_type(other, operands).ok(),
    }
}

/// The kinds of value a check by `constraint` accepts, as `check_kinds`
/// bits, when that is all it tests: a first-order type that is not nominal,
/// a list or map whose contents it does not test, or a union of those.
fn check_kinds(constraint: &MatchType) -> Option<u32> {
    use slug_vm::check_kinds as k;
    let accepts_anything = |value: &MatchType| {
        matches!(value, MatchType::Union(members)
            if members.iter().any(|member| matches!(member, MatchType::Any))
                && members.iter().any(|member| matches!(member, MatchType::Nil)))
    };
    Some(match constraint {
        MatchType::Any => k::ANY,
        MatchType::Nil => k::NIL,
        MatchType::Bool => k::BOOL,
        MatchType::Num => k::NUM,
        MatchType::Str => k::STR,
        MatchType::Bytes => k::BYTES,
        MatchType::List(None) => k::LIST,
        MatchType::List(Some(element)) if accepts_anything(element) => k::LIST,
        MatchType::Map(None) => k::MAP,
        MatchType::Map(Some((key, value))) if accepts_anything(key) && accepts_anything(value) => {
            k::MAP
        }
        MatchType::Function => k::FUNCTION,
        MatchType::Task => k::TASK,
        MatchType::Channel => k::CHANNEL,
        MatchType::Schema => k::SCHEMA,
        MatchType::Struct(None) => k::STRUCT,
        MatchType::Union(members) => members
            .iter()
            .map(check_kinds)
            .try_fold(0, |kinds, member| Some(kinds | member?))?,
        _ => return None,
    })
}

/// The kinds of value whose outermost part `constraint` accepts, as
/// `check_kinds` bits: as `check_kinds`, except that a list, map, record,
/// struct, enum, or resource is any value of that kind.
fn shallow_check_kinds(constraint: &MatchType) -> Option<u32> {
    use slug_vm::check_kinds as k;
    Some(match constraint {
        MatchType::List(_) | MatchType::Tuple(_) => k::LIST,
        MatchType::Map(_) => k::MAP,
        MatchType::Record(_) => k::MAP | k::STRUCT,
        MatchType::Struct(_) => k::STRUCT,
        MatchType::Enum { .. } => k::ENUM,
        MatchType::Resource { .. } => k::RESOURCE,
        MatchType::Union(members) => members
            .iter()
            .map(shallow_check_kinds)
            .try_fold(0, |kinds, member| Some(kinds | member?))?,
        MatchType::Fields(base, _) => shallow_check_kinds(base)?,
        MatchType::Recursive(body) => shallow_check_kinds(body)?,
        other => check_kinds(other)?,
    })
}

/// The place a check guards, as its failure names it.
fn check_place_text(place: &CheckPlace) -> String {
    match place {
        CheckPlace::Binding(Some(name)) => format!("the value of `{name}`"),
        CheckPlace::Binding(None) => "the declared value".into(),
        CheckPlace::Assignment(name) => format!("the value assigned to `{name}`"),
        CheckPlace::Result => "the function's result".into(),
        CheckPlace::Parameter {
            name,
            inferred: false,
            ..
        } => format!("the argument `{name}`"),
        CheckPlace::Parameter { name, .. } => {
            format!("the argument `{name}`, whose type the function's body relies on")
        }
        CheckPlace::Field(name) => format!("the field `{name}`"),
        CheckPlace::CallResult => "the call's result".into(),
        CheckPlace::Conversion => "the converted value".into(),
        CheckPlace::Configuration => "the configured value".into(),
        CheckPlace::ForeignResult => "the foreign function's result".into(),
    }
}

fn lower_match_type(
    value_type: &super::semantic::Type,
    operands: &mut Vec<PatternOperand>,
) -> Result<MatchType, SourceError> {
    use super::semantic::Type;

    match value_type {
        Type::Any => Ok(MatchType::Any),
        Type::Nil => Ok(MatchType::Nil),
        Type::Bool => Ok(MatchType::Bool),
        Type::Num => Ok(MatchType::Num),
        Type::Str => Ok(MatchType::Str),
        Type::Text(text) => Ok(MatchType::Text(text.clone())),
        Type::Number(value) => Ok(MatchType::Number(*value)),
        Type::Bytes => Ok(MatchType::Bytes),
        Type::Resource(identity) => Ok(MatchType::Resource {
            module: identity.runtime_module().into(),
            name: identity.name.clone(),
        }),
        Type::Enum(identity, _) => Ok(MatchType::Enum {
            module: identity.runtime_module().into(),
            name: identity.name.clone(),
        }),
        Type::List(element) => element
            .as_deref()
            .map(|element| lower_match_type(element, operands).map(Box::new))
            .transpose()
            .map(MatchType::List),
        Type::Map(entries) => entries
            .as_ref()
            .map(|(key, value)| {
                Ok((
                    Box::new(lower_match_type(key, operands)?),
                    Box::new(lower_match_type(value, operands)?),
                ))
            })
            .transpose()
            .map(MatchType::Map),
        Type::Function(None) => Ok(MatchType::Function),
        Type::Task(None) => Ok(MatchType::Task),
        Type::Channel(None) => Ok(MatchType::Channel),
        Type::Schema => Ok(MatchType::Schema),
        Type::Struct(None, _) => Ok(MatchType::Struct(None)),
        Type::Struct(Some(identity), _) => {
            let index = operands.len();
            // A payload case's schema is a member of its enum, as `Result.Ok`
            // or `shapes.Result.Ok`, read when the match runs.
            operands.push(if identity.case_enum().is_some() {
                PatternOperand::Computed(member_path(&identity.name))
            } else {
                PatternOperand::StructSchema(identity.name.clone())
            });
            Ok(MatchType::Struct(Some(index)))
        }
        Type::Union(members) => members
            .iter()
            .map(|member| lower_match_type(member, operands))
            .collect::<Result<Vec<_>, _>>()
            .map(MatchType::Union),
        Type::Record { fields, .. } => fields
            .iter()
            .map(|(name, field)| Ok((name.clone(), lower_match_type(field, operands)?)))
            .collect::<Result<Vec<_>, SourceError>>()
            .map(MatchType::Record),
        Type::Never
        | Type::Unknown
        | Type::Function(Some(_))
        | Type::Task(Some(_))
        | Type::Channel(Some(_))
        | Type::Tuple(_)
        | Type::Generic(_)
        | Type::AliasApplication(..)
        | Type::Recursive { .. }
        | Type::RecursionVar(_) => Err(SourceError::semantic(
            SourceErrorCode::InvalidMatch,
            "match type constraint is not runtime-checkable",
            SourceSpan::new("<internal>", 1, 1),
        )),
    }
}

fn pattern_bindings(pattern: &Pattern, span: &SourceSpan) -> Result<Vec<String>, SourceError> {
    fn collect(pattern: &Pattern, names: &mut Vec<String>) {
        super::stack::grow(|| match pattern {
            Pattern::Binding(name) => names.push(name.clone()),
            Pattern::At { name, pattern } => {
                names.push(name.clone());
                collect(pattern, names);
            }
            Pattern::Typed { pattern, .. } => collect(pattern, names),
            Pattern::List { items, rest } => {
                for item in items {
                    collect(item, names);
                }
                if let Some(RestPattern::Binding(name)) = rest {
                    names.push(name.clone());
                }
            }
            Pattern::Map { entries, rest, .. } => {
                for (_, pattern) in entries {
                    collect(pattern, names);
                }
                if let Some(RestPattern::Binding(name)) = rest {
                    names.push(name.clone());
                }
            }
            Pattern::MapAll
            | Pattern::Literal(_)
            | Pattern::Wildcard
            | Pattern::Pinned(_)
            | Pattern::EnumCase { .. } => {}
        });
    }

    let mut names = Vec::new();
    collect(pattern, &mut names);
    let mut seen = HashSet::new();
    if let Some(name) = names.iter().find(|name| !seen.insert(name.as_str())) {
        return Err(SourceError::semantic(
            SourceErrorCode::DuplicateName,
            format!("duplicate match binding `{name}`"),
            span.clone(),
        ));
    }
    Ok(names)
}

fn lower_rest_pattern(rest: Option<&RestPattern>) -> MatchRest {
    match rest {
        None => MatchRest::None,
        Some(RestPattern::Discard) => MatchRest::Discard,
        Some(RestPattern::Binding(_)) => MatchRest::Binding,
    }
}

fn foreign_arity(signature: &ForeignSignature) -> (usize, Option<usize>) {
    let required = signature
        .parameters
        .iter()
        .filter(|parameter| !parameter.variadic && parameter.default.is_none())
        .count();
    let maximum = (!signature
        .parameters
        .iter()
        .any(|parameter| parameter.variadic))
    .then_some(signature.parameters.len());
    (required, maximum)
}

fn entrypoint_candidate(expression: &Expr) -> Option<(EntrypointArguments, &SourceSpan)> {
    let ExprKind::Declare { pattern, value, .. } = &expression.kind else {
        return None;
    };
    let Pattern::Binding(name) = pattern else {
        return None;
    };
    let ExprKind::Function {
        type_parameters,
        parameters,
        ..
    } = &value.kind
    else {
        return None;
    };
    if name != "main" || !type_parameters.is_empty() {
        return None;
    }
    let arguments = match parameters.as_slice() {
        [] => EntrypointArguments::None,
        [parameter]
            if parameter.default.is_none()
                && !parameter.variadic
                && (matches!(&parameter.annotation,
                    Some(TypeAnnotation::Name(name)) if name == "list")
                    || matches!(&parameter.annotation,
                        Some(TypeAnnotation::Apply { name, arguments })
                            if name == "list" && matches!(arguments.as_slice(), [TypeAnnotation::Name(element)] if element == "str"))) =>
        {
            EntrypointArguments::List
        }
        [parameter]
            if parameter.default.is_none()
                && !parameter.variadic
                && matches!(&parameter.annotation, Some(TypeAnnotation::Name(name)) if name == "map") =>
        {
            EntrypointArguments::Map
        }
        _ => return None,
    };
    Some((arguments, &value.span))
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

/// Whether `expression` registers a `defer` in the block that encloses it.
///
/// A block's runtime scope exists only to collect deferred work, and a
/// `defer` belongs to its innermost enclosing block, so a block without one
/// needs no `EnterScope`/`LeaveScope`. Nested blocks decide for themselves
/// and functions run in their own frames; every other expression is searched.
#[allow(clippy::too_many_lines, reason = "one arm per expression kind")]
fn contains_scoped_defer(expression: &Expr) -> bool {
    super::stack::grow(|| {
        let arguments = |arguments: &[CallArgument]| {
            arguments.iter().any(|argument| match argument {
                CallArgument::Positional(value)
                | CallArgument::Named { value, .. }
                | CallArgument::Spread(value) => contains_scoped_defer(value),
            })
        };
        match &expression.kind {
            ExprKind::Defer { .. } => true,
            // A nested block decides for itself; a function runs in its own frame.
            ExprKind::Block(_)
            | ExprKind::Function { .. }
            | ExprKind::Value(_)
            | ExprKind::Interpolate(_)
            | ExprKind::Documentation(_)
            | ExprKind::NotImplemented
            | ExprKind::Name(_)
            | ExprKind::Foreign { .. }
            | ExprKind::Resource { .. }
            | ExprKind::Enum { .. }
            | ExprKind::TypeAlias { .. } => false,
            ExprKind::Declare {
                pattern,
                tags,
                value,
                ..
            } => {
                pattern_contains_scoped_defer(pattern)
                    || tags
                        .iter()
                        .any(|tag| tag.arguments.iter().any(contains_scoped_defer))
                    || contains_scoped_defer(value)
            }
            ExprKind::Assign { value, .. }
            | ExprKind::Return { value }
            | ExprKind::Throw { value }
            | ExprKind::Spawn { body: value, .. }
            | ExprKind::Prefix { value, .. } => contains_scoped_defer(value),
            ExprKind::Recur(values) => arguments(values),
            ExprKind::Nursery { limit, body } => {
                limit.as_deref().is_some_and(contains_scoped_defer) || contains_scoped_defer(body)
            }
            ExprKind::Select(cases) => cases.iter().any(|case| {
                let operand = match &case.kind {
                    SelectCaseKind::Receive(value)
                    | SelectCaseKind::After(value)
                    | SelectCaseKind::Await(value) => contains_scoped_defer(value),
                    SelectCaseKind::Send { channel, value } => {
                        contains_scoped_defer(channel) || contains_scoped_defer(value)
                    }
                    SelectCaseKind::Default => false,
                };
                operand || case.handler.as_ref().is_some_and(contains_scoped_defer)
            }),
            ExprKind::Match { subject, cases } => {
                subject.as_deref().is_some_and(contains_scoped_defer)
                    || cases.iter().any(|case| {
                        case.patterns
                            .iter()
                            .any(|pattern| pattern_contains_scoped_defer(&pattern.pattern))
                            || case.guard.as_ref().is_some_and(contains_scoped_defer)
                            || contains_scoped_defer(&case.value)
                    })
            }
            ExprKind::Binary { left, right, .. } => {
                contains_scoped_defer(left) || contains_scoped_defer(right)
            }
            ExprKind::Call {
                callee,
                arguments: values,
            } => contains_scoped_defer(callee) || arguments(values),
            ExprKind::TypeApply { callee, .. } => contains_scoped_defer(callee),
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                contains_scoped_defer(condition)
                    || contains_scoped_defer(then_branch)
                    || else_branch.as_deref().is_some_and(contains_scoped_defer)
            }
            ExprKind::List(values) => values.iter().any(|value| match value {
                ListElement::Value(value) | ListElement::Spread(value) => {
                    contains_scoped_defer(value)
                }
            }),
            ExprKind::Map(entries) => entries
                .iter()
                .any(|(key, value)| contains_scoped_defer(key) || contains_scoped_defer(value)),
            ExprKind::StructSchema(fields, _) => fields
                .iter()
                .filter_map(|field| field.default.as_ref())
                .any(contains_scoped_defer),
            ExprKind::StructInit { schema, fields } => {
                contains_scoped_defer(schema)
                    || fields.iter().any(|(_, value)| contains_scoped_defer(value))
            }
            ExprKind::StructCopy { value, fields } => {
                contains_scoped_defer(value)
                    || fields
                        .iter()
                        .any(|(_, replacement)| contains_scoped_defer(replacement))
            }
            ExprKind::Index { collection, index } => {
                contains_scoped_defer(collection) || contains_scoped_defer(index)
            }
            ExprKind::Slice {
                collection,
                start,
                end,
                step,
            } => {
                contains_scoped_defer(collection)
                    || [start, end, step]
                        .into_iter()
                        .any(|bound| bound.as_deref().is_some_and(contains_scoped_defer))
            }
        }
    })
}

fn pattern_contains_scoped_defer(pattern: &Pattern) -> bool {
    super::stack::grow(|| match pattern {
        Pattern::Literal(_)
        | Pattern::Wildcard
        | Pattern::Binding(_)
        | Pattern::Pinned(_)
        | Pattern::MapAll
        | Pattern::EnumCase { .. } => false,
        Pattern::At { pattern, .. } | Pattern::Typed { pattern, .. } => {
            pattern_contains_scoped_defer(pattern)
        }
        Pattern::List { items, .. } => items.iter().any(pattern_contains_scoped_defer),
        Pattern::Map { entries, .. } => entries.iter().any(|(key, pattern)| {
            matches!(key, MapPatternKey::Computed(key) if contains_scoped_defer(key))
                || pattern_contains_scoped_defer(pattern)
        }),
    })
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
