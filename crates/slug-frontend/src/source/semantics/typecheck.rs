use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use slug_vm::{CallableIdentity, DeferMode, SourceSpan, Value, ValueKind};

use super::{
    SourceEdit, SourceError, SourceErrorCode, SourceRange,
    ast::{
        Binary, CallArgument, CasePattern, Expr, ExprKind, ListElement, MapPatternKey, MatchCase,
        Parameter, Pattern, Prefix, SelectCaseKind, Tag, TypeAnnotation,
    },
    environment::{
        CallableParameter, CallableSignature, CheckPlace, Environment, ImportSnapshots, KeyPath,
        ModuleSnapshot, NilStartSite, Selection, SemanticAnalysis, SemanticBinding,
        SessionSnapshot, function_value_type,
    },
    semantic::{
        AlternativeType, AlternativeVariable, InferredAlternative, ResourceIdentity,
        SchemaIdentity, Type, resolve_annotation, resolve_resource_references,
        resolve_static_annotation, substitute,
    },
};

mod coverage;
mod type_relations;

use type_relations::{
    is_dynamic_operation_type, is_map_key_type, type_intersection, type_subtract,
};

pub(super) fn analyze_with_imports(
    expressions: &[Expr],
    imports: ImportSnapshots,
    module_name: Option<&str>,
) -> Result<SemanticAnalysis, SourceError> {
    super::semantic::clear_type_caches();
    for expression in expressions {
        validate_expression(expression, &[])?;
    }
    analyze_expressions(
        expressions,
        imports,
        &SessionSnapshot::default(),
        module_name,
        false,
    )
}

/// A module's interface, for a module in an import cycle with the one being
/// checked: its types, schemas, and foreign functions, and its other
/// exports as their annotations give them, its functions by their
/// signatures, without checking any body. An export with no annotation is
/// of unknown type. `imports` need hold only its top-level imports.
pub(super) fn interface_with_imports(
    expressions: &[Expr],
    imports: ImportSnapshots,
    module_name: Option<&str>,
) -> Result<ModuleSnapshot, SourceError> {
    super::semantic::clear_type_caches();
    for expression in expressions {
        validate_expression(expression, &[])?;
    }
    analyze_expressions(
        expressions,
        imports,
        &SessionSnapshot::default(),
        module_name,
        true,
    )
    .map(|analysis| analysis.snapshot)
}

/// The modules a module's top-level declarations import, as
/// `val sqlite = import("slug.db.sqlite")`: what its interface can name.
pub(super) fn top_level_import_names(expressions: &[Expr]) -> Vec<String> {
    expressions
        .iter()
        .filter_map(|expression| match &expression.kind {
            ExprKind::Declare { value, .. } => match &value.kind {
                ExprKind::Call { callee, arguments }
                    if matches!(&callee.kind, ExprKind::Name(name) if name == "import") =>
                {
                    Some(arguments.iter().filter_map(|argument| match argument {
                        CallArgument::Positional(Expr {
                            kind: ExprKind::Value(Value::Str(name)),
                            ..
                        }) => Some(name.to_string()),
                        _ => None,
                    }))
                }
                _ => None,
            },
            _ => None,
        })
        .flatten()
        .collect()
}

pub(super) fn analyze_with_imports_and_session(
    expressions: &[Expr],
    imports: ImportSnapshots,
    session: &SessionSnapshot,
) -> Result<SemanticAnalysis, SourceError> {
    super::semantic::clear_type_caches();
    for expression in expressions {
        validate_expression(expression, &[])?;
    }
    analyze_expressions(expressions, imports, session, None, false)
}

pub(super) fn static_import_names(expressions: &[Expr]) -> Vec<String> {
    import_scan(expressions).names
}

/// Literal module names passed to `import`, and the calls that pass anything
/// else. A dynamic call can reach modules the literal names do not list.
#[derive(Debug, Default)]
pub(crate) struct ImportScan {
    pub(crate) names: Vec<String>,
    pub(crate) dynamic: Vec<SourceSpan>,
}

pub(super) fn import_scan(expressions: &[Expr]) -> ImportScan {
    let mut scan = ImportScan::default();
    for expression in expressions {
        collect_imports(expression, &mut scan);
    }
    scan.names.sort();
    scan.names.dedup();
    scan
}

/// Whether evaluating an expression can leave control at the following source
/// expression. This is deliberately independent from the expression's value
/// type: a `return value` contributes `value` to function-result checking but
/// cannot fall through to its enclosing block.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Continuation {
    FallsThrough,
    Terminates,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CheckedExpression {
    value_type: Type,
    continuation: Continuation,
}

/// Requirements gathered for one function's unannotated parameters.
///
/// This state is intentionally scoped to the declaration currently being
/// checked. In particular, a nested function gets its own state rather than
/// contributing evidence to an enclosing parameter.
#[derive(Debug)]
struct ParameterConstraints {
    /// What the path being collected requires of each parameter; once the
    /// body is collected, what every path that finishes requires.
    requirements: HashMap<String, ParameterRequirement>,
    /// Whether the path being collected still runs: `return` and `throw`
    /// end it.
    reachable: bool,
    /// The requirements of each path that left through `return`.
    exits: Vec<HashMap<String, ParameterRequirement>>,
    /// The requirements the operator collection found, which known-call
    /// propagation reads but does not change.
    facts: HashMap<String, Type>,
    plus_operands: Vec<PlusOperands>,
    subtract_operands: Vec<PlusOperands>,
    multiply_operands: Vec<PlusOperands>,
    nil_partitions: Vec<NilGuardPartition>,
    /// Whether the body leaves through `return`, so its result is not only
    /// its final expression.
    returns: bool,
}

#[derive(Clone, Debug)]
struct ParameterRequirement {
    value_type: Type,
    span: SourceSpan,
}

/// Where one path of a branch ended.
struct ConstraintPath {
    requirements: HashMap<String, ParameterRequirement>,
    reachable: bool,
}

#[derive(Debug)]
struct PlusOperands {
    left: String,
    right: String,
    span: SourceSpan,
}

/// A direct nil guard whose two branch bodies must be inferred as separate
/// correlated relations before their disjoint input domains can be joined.
#[derive(Debug)]
#[allow(dead_code)] // Consumed by the following guarded-relation inference stage.
struct NilGuardPartition {
    parameter: String,
    nil_branch: Expr,
    non_nil_branch: Expr,
}

impl ParameterConstraints {
    fn for_parameters(parameters: &[Parameter]) -> Self {
        Self {
            requirements: parameters
                .iter()
                .filter(|parameter| {
                    !parameter.discard && !parameter.variadic && parameter.annotation.is_none()
                })
                .map(|parameter| {
                    (
                        parameter.name.clone(),
                        ParameterRequirement {
                            value_type: Type::Unknown,
                            span: SourceSpan::new("<parameter>", 0, 0),
                        },
                    )
                })
                .collect(),
            reachable: true,
            exits: Vec::new(),
            facts: HashMap::new(),
            plus_operands: Vec::new(),
            subtract_operands: Vec::new(),
            multiply_operands: Vec::new(),
            nil_partitions: Vec::new(),
            returns: false,
        }
    }

    /// Collects one path of a branch from the current point, and returns
    /// where it ended, leaving the current point as it was.
    fn path(
        &mut self,
        collect: impl FnOnce(&mut Self) -> Result<(), SourceError>,
    ) -> Result<ConstraintPath, SourceError> {
        let requirements = self.requirements.clone();
        let reachable = self.reachable;
        collect(self)?;
        Ok(ConstraintPath {
            requirements: std::mem::replace(&mut self.requirements, requirements),
            reachable: std::mem::replace(&mut self.reachable, reachable),
        })
    }

    /// The current point as a path that takes no branch.
    fn untaken(&self) -> ConstraintPath {
        ConstraintPath {
            requirements: self.requirements.clone(),
            reachable: self.reachable,
        }
    }

    /// Continues from the paths of a branch that still run. A body may take
    /// any of them, so a parameter keeps a requirement only when every one
    /// has it; with none still running, neither does the current path.
    fn join(&mut self, paths: Vec<ConstraintPath>) {
        let running = paths
            .into_iter()
            .filter(|path| path.reachable)
            .map(|path| path.requirements);
        match joined_requirements(running) {
            Some(requirements) => {
                self.requirements = requirements;
                self.reachable = true;
            }
            None => self.reachable = false,
        }
    }

    /// Ends the body: its requirements become those every path that
    /// finishes, by its end or through `return`, has. A path that throws
    /// does not finish, so it adds none.
    fn finish(&mut self) {
        let mut paths = std::mem::take(&mut self.exits);
        if self.reachable {
            paths.push(self.requirements.clone());
        }
        if let Some(requirements) = joined_requirements(paths.into_iter()) {
            self.requirements = requirements;
        }
        self.reachable = true;
    }

    /// Starts known-call propagation, which collects its own paths and reads
    /// the requirements found so far as fixed facts.
    fn start_known_calls(&mut self) -> HashMap<String, ParameterRequirement> {
        self.facts = self
            .requirements
            .iter()
            .map(|(name, requirement)| (name.clone(), requirement.value_type.clone()))
            .collect();
        let unconstrained = self
            .requirements
            .iter()
            .map(|(name, requirement)| {
                (
                    name.clone(),
                    ParameterRequirement {
                        value_type: Type::Unknown,
                        span: requirement.span.clone(),
                    },
                )
            })
            .collect();
        std::mem::replace(&mut self.requirements, unconstrained)
    }

    /// Combines the operator requirements with known-call propagation's:
    /// each holds on every path that finishes, so both do.
    fn combine(
        &mut self,
        operators: HashMap<String, ParameterRequirement>,
    ) -> Result<(), SourceError> {
        let calls = std::mem::replace(&mut self.requirements, operators);
        for (name, requirement) in calls {
            if !matches!(requirement.value_type, Type::Unknown) {
                self.require_name(&name, requirement.value_type, &requirement.span, None)?;
            }
        }
        Ok(())
    }

    /// Records a requirement at the operand occurrence. If later inference
    /// domains introduce incompatible requirements, the later occurrence is
    /// the diagnostic span: it is where the function first becomes
    /// contradictory.
    fn require(&mut self, expression: &Expr, value_type: Type) -> Result<(), SourceError> {
        let ExprKind::Name(name) = &expression.kind else {
            return Ok(());
        };
        self.require_name(name, value_type, &expression.span, Some(expression))
    }

    fn require_name(
        &mut self,
        name: &str,
        value_type: Type,
        span: &SourceSpan,
        expression: Option<&Expr>,
    ) -> Result<(), SourceError> {
        let Some(requirement) = self.requirements.get_mut(name) else {
            return Ok(());
        };
        if matches!(requirement.value_type, Type::Unknown) {
            requirement.value_type = value_type;
            requirement.span = span.clone();
            return Ok(());
        }
        // Both requirements must hold, so when one type is assignable to the
        // other the narrower one is their intersection. Passing a `num`
        // parameter on to an unconstrained (`any|nil`) parameter adds nothing.
        if requirement.value_type.is_assignable_to(&value_type) {
            return Ok(());
        }
        if value_type.is_assignable_to(&requirement.value_type) {
            requirement.value_type = value_type;
            requirement.span = span.clone();
            return Ok(());
        }
        let error = SourceError::semantic(
            SourceErrorCode::TypeMismatch,
            format!(
                "parameter `{name}` has incompatible body requirements: {} and {}",
                requirement.value_type, value_type
            ),
            span.clone(),
        );
        Err(match expression {
            Some(expression) => error.with_extent(expression),
            None => error,
        })
    }

    /// Narrows requirements the body has by what its nested functions
    /// require of the same parameters, as in `defer tcp.close(c)` followed
    /// by a function that calls `tcp.read(c)`. A nested function may never
    /// run, so it only narrows a requirement and never adds one; its body is
    /// checked against the parameter's type, so a requirement it does not
    /// meet would be an error there anyway. `shadowed` holds the names
    /// enclosing nested functions bind.
    fn narrow_from_nested_functions(
        &mut self,
        expression: &Expr,
        environment: &Environment,
        shadowed: &HashSet<String>,
    ) -> Result<(), SourceError> {
        super::stack::grow(|| {
            let mut result = Ok(());
            expression.for_each_child(|child| {
                if result.is_err() {
                    return;
                }
                result = match &child.kind {
                    ExprKind::Function {
                        parameters, body, ..
                    } => {
                        let mut shadowed = shadowed.clone();
                        shadowed.extend(parameters.iter().map(|parameter| parameter.name.clone()));
                        self.narrow_from_nested_function(body, environment, &shadowed)
                            .and_then(|()| {
                                self.narrow_from_nested_functions(body, environment, &shadowed)
                            })
                    }
                    _ => self.narrow_from_nested_functions(child, environment, shadowed),
                };
            });
            result
        })
    }

    fn narrow_from_nested_function(
        &mut self,
        body: &Expr,
        environment: &Environment,
        shadowed: &HashSet<String>,
    ) -> Result<(), SourceError> {
        let mut nested = Self::for_parameters(&[]);
        nested.requirements = self
            .requirements
            .iter()
            .filter(|(name, requirement)| {
                !shadowed.contains(*name) && !matches!(requirement.value_type, Type::Unknown)
            })
            .map(|(name, requirement)| {
                (
                    name.clone(),
                    ParameterRequirement {
                        value_type: Type::Unknown,
                        span: requirement.span.clone(),
                    },
                )
            })
            .collect();
        if nested.requirements.is_empty() {
            return Ok(());
        }
        nested.collect(body)?;
        nested.collect_known_calls(body, environment)?;
        nested.finish();
        for (name, requirement) in nested.requirements {
            let narrower = self.requirements.get(&name).is_some_and(|outer| {
                requirement.value_type.is_assignable_to(&outer.value_type)
                    && !outer.value_type.is_assignable_to(&requirement.value_type)
            });
            if narrower && !matches!(requirement.value_type, Type::Unknown) {
                self.require_name(&name, requirement.value_type, &requirement.span, None)?;
            }
        }
        Ok(())
    }

    fn include_nil_partition(&mut self, name: &str) {
        let Some(requirement) = self.requirements.get_mut(name) else {
            return;
        };
        if !matches!(requirement.value_type, Type::Unknown) {
            requirement.value_type = Type::union([requirement.value_type.clone(), Type::Nil]);
        }
    }

    #[allow(clippy::too_many_lines)]
    fn collect(&mut self, expression: &Expr) -> Result<(), SourceError> {
        super::stack::grow(|| {
            match &expression.kind {
                ExprKind::Binary {
                    left,
                    operator: Binary::Add,
                    right,
                } => {
                    self.collect_plus_operands(left, right, &expression.span);
                    self.collect(left)?;
                    self.collect(right)
                }
                ExprKind::Binary {
                    left,
                    operator: Binary::Subtract,
                    right,
                } => {
                    self.collect_subtract_operands(left, right, &expression.span);
                    self.collect(left)?;
                    self.collect(right)
                }
                ExprKind::Binary {
                    left,
                    operator: Binary::Multiply,
                    right,
                } => {
                    self.collect_multiply_operands(left, right, &expression.span);
                    self.collect(left)?;
                    self.collect(right)
                }
                ExprKind::Binary {
                    left,
                    operator: Binary::Divide | Binary::Modulo,
                    right,
                } => {
                    self.require(left, Type::Num)?;
                    self.require(right, Type::Num)?;
                    self.collect(left)?;
                    self.collect(right)
                }
                ExprKind::Binary {
                    left,
                    operator:
                        Binary::Greater | Binary::GreaterEqual | Binary::Less | Binary::LessEqual,
                    right,
                } => {
                    // Ordering accepts two numbers or two strings, so only a
                    // literal on the other side decides which one a parameter is.
                    if let Some(family) = literal_family(right) {
                        self.require(left, family)?;
                    }
                    if let Some(family) = literal_family(left) {
                        self.require(right, family)?;
                    }
                    self.collect(left)?;
                    self.collect(right)
                }
                ExprKind::Prefix { operators, value } => {
                    if operators
                        .iter()
                        .any(|(operator, _)| matches!(operator, Prefix::Negate))
                    {
                        self.require(value, Type::Num)?;
                    }
                    self.collect(value)
                }
                ExprKind::Binary {
                    left,
                    operator: operator @ (Binary::And | Binary::Or | Binary::Coalesce),
                    right,
                } => {
                    self.collect(left)?;
                    let mut skipped = self.untaken();
                    let mut evaluated = self.path(|constraints| constraints.collect(right))?;
                    assume_short_circuit(*operator, left, &mut skipped, &mut evaluated);
                    self.join(vec![skipped, evaluated]);
                    Ok(())
                }
                ExprKind::Binary { left, right, .. } => {
                    self.collect(left)?;
                    self.collect(right)
                }
                ExprKind::Declare {
                    pattern,
                    tags,
                    value,
                    ..
                } => {
                    self.collect_pattern(pattern)?;
                    self.collect_tags(tags)?;
                    self.collect(value)
                }
                ExprKind::Return { value } => {
                    self.returns = true;
                    self.collect(value)?;
                    if self.reachable {
                        self.exits.push(self.requirements.clone());
                    }
                    self.reachable = false;
                    Ok(())
                }
                ExprKind::Throw { value } => {
                    self.collect(value)?;
                    self.reachable = false;
                    Ok(())
                }
                ExprKind::Assign { value, .. }
                | ExprKind::Defer { value, .. }
                | ExprKind::Spawn { body: value, .. }
                | ExprKind::TypeApply { callee: value, .. } => self.collect(value),
                ExprKind::Recur(arguments) => self.collect_arguments(arguments),
                ExprKind::Nursery { limit, body } => {
                    if let Some(limit) = limit {
                        self.collect(limit)?;
                    }
                    self.collect(body)
                }
                ExprKind::Select(cases) => {
                    for case in cases {
                        match &case.kind {
                            SelectCaseKind::Receive(value)
                            | SelectCaseKind::After(value)
                            | SelectCaseKind::Await(value) => self.collect(value)?,
                            SelectCaseKind::Send { channel, value } => {
                                self.collect(channel)?;
                                self.collect(value)?;
                            }
                            SelectCaseKind::Default => {}
                        }
                    }
                    let mut paths = Vec::new();
                    for case in cases {
                        paths.push(self.path(|constraints| {
                            case.handler
                                .as_ref()
                                .map_or(Ok(()), |handler| constraints.collect(handler))
                        })?);
                    }
                    self.join(paths);
                    Ok(())
                }
                ExprKind::Match { subject, cases } => {
                    if let Some(subject) = subject {
                        self.collect(subject)?;
                    }
                    let mut paths = Vec::new();
                    for case in cases {
                        let mut path = self.path(|constraints| {
                            for pattern in &case.patterns {
                                constraints.collect_pattern(&pattern.pattern)?;
                            }
                            if let Some(guard) = &case.guard {
                                constraints.collect(guard)?;
                            }
                            constraints.collect(&case.value)
                        })?;
                        assume_match_case(&mut path, case);
                        paths.push(path);
                    }
                    self.join(paths);
                    Ok(())
                }
                ExprKind::Call { callee, arguments } => {
                    self.collect(callee)?;
                    self.collect_arguments(arguments)
                }
                ExprKind::Block(values) => {
                    for value in values {
                        self.collect(value)?;
                    }
                    Ok(())
                }
                ExprKind::If {
                    condition,
                    then_branch,
                    else_branch,
                } => {
                    self.collect_nil_guard_partition(
                        condition,
                        then_branch,
                        else_branch.as_deref(),
                    );
                    self.collect(condition)?;
                    let mut then = self.path(|constraints| constraints.collect(then_branch))?;
                    let mut otherwise = self.path(|constraints| {
                        else_branch
                            .as_deref()
                            .map_or(Ok(()), |else_branch| constraints.collect(else_branch))
                    })?;
                    cover_nil_path(condition, &mut then, &mut otherwise);
                    assume(&mut then, condition, true);
                    assume(&mut otherwise, condition, false);
                    self.join(vec![then, otherwise]);
                    Ok(())
                }
                ExprKind::List(values) => {
                    for value in values {
                        self.collect(match value {
                            ListElement::Value(value) | ListElement::Spread(value) => value,
                        })?;
                    }
                    Ok(())
                }
                ExprKind::Map(entries) => {
                    for (key, value) in entries {
                        self.collect(key)?;
                        self.collect(value)?;
                    }
                    Ok(())
                }
                ExprKind::StructSchema(fields, _) => {
                    for field in fields {
                        if let Some(default) = &field.default {
                            self.collect(default)?;
                        }
                    }
                    Ok(())
                }
                ExprKind::StructInit { schema, fields } => {
                    self.collect(schema)?;
                    for (_, value) in fields {
                        self.collect(value)?;
                    }
                    Ok(())
                }
                ExprKind::StructCopy { value, fields } => {
                    self.collect(value)?;
                    for (_, replacement) in fields {
                        self.collect(replacement)?;
                    }
                    Ok(())
                }
                ExprKind::Index { collection, index } => {
                    self.collect(collection)?;
                    self.collect(index)
                }
                ExprKind::Slice {
                    collection,
                    start,
                    end,
                    step,
                } => {
                    self.collect(collection)?;
                    for bound in [start, end, step].into_iter().flatten() {
                        self.collect(bound)?;
                    }
                    Ok(())
                }
                ExprKind::Function { .. }
                | ExprKind::Foreign { .. }
                | ExprKind::Resource { .. }
                | ExprKind::Enum { .. }
                | ExprKind::TypeAlias { .. }
                | ExprKind::Value(_)
                | ExprKind::Interpolate(_)
                | ExprKind::Documentation(_)
                | ExprKind::NotImplemented
                | ExprKind::Name(_) => Ok(()),
            }
        })
    }

    fn collect_nil_guard_partition(
        &mut self,
        condition: &Expr,
        then_branch: &Expr,
        else_branch: Option<&Expr>,
    ) {
        let Some(else_branch) = else_branch else {
            return;
        };
        let ExprKind::Binary {
            left,
            operator,
            right,
        } = &condition.kind
        else {
            return;
        };
        let ((ExprKind::Name(parameter), ExprKind::Value(Value::Nil))
        | (ExprKind::Value(Value::Nil), ExprKind::Name(parameter))) = (&left.kind, &right.kind)
        else {
            return;
        };
        if !self.requirements.contains_key(parameter) {
            return;
        }
        let (nil_branch, non_nil_branch) = if matches!(operator, Binary::Equal) {
            (then_branch.clone(), else_branch.clone())
        } else if matches!(operator, Binary::NotEqual) {
            (else_branch.clone(), then_branch.clone())
        } else {
            return;
        };
        self.nil_partitions.push(NilGuardPartition {
            parameter: parameter.clone(),
            nil_branch,
            non_nil_branch,
        });
    }

    fn collect_plus_operands(&mut self, left: &Expr, right: &Expr, span: &SourceSpan) {
        let (ExprKind::Name(left), ExprKind::Name(right)) = (&left.kind, &right.kind) else {
            return;
        };
        if self.requirements.contains_key(left) && self.requirements.contains_key(right) {
            self.plus_operands.push(PlusOperands {
                left: left.clone(),
                right: right.clone(),
                span: span.clone(),
            });
        }
    }

    fn collect_subtract_operands(&mut self, left: &Expr, right: &Expr, span: &SourceSpan) {
        let (ExprKind::Name(left), ExprKind::Name(right)) = (&left.kind, &right.kind) else {
            return;
        };
        if self.requirements.contains_key(left) && self.requirements.contains_key(right) {
            self.subtract_operands.push(PlusOperands {
                left: left.clone(),
                right: right.clone(),
                span: span.clone(),
            });
        }
    }

    fn collect_multiply_operands(&mut self, left: &Expr, right: &Expr, span: &SourceSpan) {
        let (ExprKind::Name(left), ExprKind::Name(right)) = (&left.kind, &right.kind) else {
            return;
        };
        if self.requirements.contains_key(left) && self.requirements.contains_key(right) {
            self.multiply_operands.push(PlusOperands {
                left: left.clone(),
                right: right.clone(),
                span: span.clone(),
            });
        }
    }

    fn collect_tags(&mut self, tags: &[Tag]) -> Result<(), SourceError> {
        super::stack::grow(|| {
            for tag in tags {
                for argument in &tag.arguments {
                    self.collect(argument)?;
                }
            }
            Ok(())
        })
    }

    fn collect_arguments(&mut self, arguments: &[CallArgument]) -> Result<(), SourceError> {
        super::stack::grow(|| {
            for argument in arguments {
                self.collect(match argument {
                    CallArgument::Positional(value)
                    | CallArgument::Named { value, .. }
                    | CallArgument::Spread(value) => value,
                })?;
            }
            Ok(())
        })
    }

    /// Adds facts from calls whose callee metadata is already available in the
    /// lexical environment. The ordinary collector deliberately remains
    /// environment-free so its operator facts cannot accidentally depend on
    /// declaration order.
    #[allow(clippy::too_many_lines)]
    fn collect_known_calls(
        &mut self,
        expression: &Expr,
        environment: &Environment,
    ) -> Result<(), SourceError> {
        super::stack::grow(|| match &expression.kind {
            ExprKind::Call { callee, arguments } => {
                if let Some(binding) = expression_binding(callee, environment)
                    && let [signature] = binding.callables.as_slice()
                    && signature.generic_arity == 0
                {
                    let shapes = arguments
                        .iter()
                        .map(|argument| match argument {
                            CallArgument::Positional(_) => ArgumentShape::Positional,
                            CallArgument::Named { name, .. } => ArgumentShape::Named(name),
                            CallArgument::Spread(_) => ArgumentShape::Spread,
                        })
                        .collect::<Vec<_>>();
                    let actuals = arguments
                        .iter()
                        .map(|argument| match argument {
                            CallArgument::Positional(argument)
                            | CallArgument::Named {
                                value: argument, ..
                            }
                            | CallArgument::Spread(argument) => self.body_fact_type(argument),
                        })
                        .collect::<Vec<_>>();
                    if let Some(bound) = bind_arguments(&signature.parameters, &shapes, &actuals) {
                        let selected = signature
                            .inferred_alternatives
                            .is_empty()
                            .then(|| {
                                signature
                                    .parameters
                                    .iter()
                                    .map(|parameter| parameter.value_type.clone())
                                    .collect::<Vec<_>>()
                            })
                            .or_else(|| {
                                (bound.values.len() == signature.parameters.len())
                                    .then(|| {
                                        let mut alternative_actuals =
                                            vec![Type::Unknown; signature.parameters.len()];
                                        for (index, _, actual) in &bound.values {
                                            alternative_actuals[*index] = (*actual).clone();
                                        }
                                        let alternatives = signature
                                            .inferred_alternatives
                                            .iter()
                                            .filter_map(|alternative| {
                                                alternative.instantiate(&alternative_actuals)
                                            })
                                            .collect::<Vec<_>>();
                                        (alternatives.len() == 1).then(|| {
                                            alternatives
                                                .into_iter()
                                                .next()
                                                .expect("one alternative")
                                                .0
                                        })
                                    })
                                    .flatten()
                            });
                        if let Some(selected) = selected {
                            for ((index, _, _), argument) in bound.values.iter().zip(arguments) {
                                let argument = match argument {
                                    CallArgument::Positional(argument)
                                    | CallArgument::Named {
                                        value: argument, ..
                                    } => argument,
                                    CallArgument::Spread(_) => continue,
                                };
                                // A builtin's parameter open to several kinds
                                // of value, as `len`'s `str|bytes|list|map`,
                                // says nothing about which one the body has.
                                if binding.implicit && spans_families(&selected[*index]) {
                                    continue;
                                }
                                self.require(argument, selected[*index].clone())?;
                            }
                        }
                    }
                }
                self.collect_known_calls(callee, environment)?;
                self.collect_known_call_arguments(arguments, environment)
            }
            ExprKind::Declare { value, tags, .. } => {
                self.collect_known_calls(value, environment)?;
                for tag in tags {
                    for argument in &tag.arguments {
                        self.collect_known_calls(argument, environment)?;
                    }
                }
                Ok(())
            }
            ExprKind::Return { value } => {
                self.collect_known_calls(value, environment)?;
                if self.reachable {
                    self.exits.push(self.requirements.clone());
                }
                self.reachable = false;
                Ok(())
            }
            ExprKind::Throw { value } => {
                self.collect_known_calls(value, environment)?;
                self.reachable = false;
                Ok(())
            }
            ExprKind::Assign { value, .. }
            | ExprKind::Defer { value, .. }
            | ExprKind::Spawn { body: value, .. }
            | ExprKind::Prefix { value, .. }
            | ExprKind::TypeApply { callee: value, .. } => {
                self.collect_known_calls(value, environment)
            }
            ExprKind::Recur(arguments) => self.collect_known_call_arguments(arguments, environment),
            ExprKind::Nursery { limit, body } => {
                if let Some(limit) = limit {
                    self.collect_known_calls(limit, environment)?;
                }
                self.collect_known_calls(body, environment)
            }
            ExprKind::Select(cases) => {
                for case in cases {
                    match &case.kind {
                        SelectCaseKind::Receive(value)
                        | SelectCaseKind::After(value)
                        | SelectCaseKind::Await(value) => {
                            self.collect_known_calls(value, environment)?;
                        }
                        SelectCaseKind::Send { channel, value } => {
                            self.collect_known_calls(channel, environment)?;
                            self.collect_known_calls(value, environment)?;
                        }
                        SelectCaseKind::Default => {}
                    }
                }
                let mut paths = Vec::new();
                for case in cases {
                    paths.push(self.path(|constraints| {
                        case.handler.as_ref().map_or(Ok(()), |handler| {
                            constraints.collect_known_calls(handler, environment)
                        })
                    })?);
                }
                self.join(paths);
                Ok(())
            }
            ExprKind::Match { subject, cases } => {
                if let Some(subject) = subject {
                    self.collect_known_calls(subject, environment)?;
                }
                let mut paths = Vec::new();
                for case in cases {
                    let mut path = self.path(|constraints| {
                        if let Some(guard) = &case.guard {
                            constraints.collect_known_calls(guard, environment)?;
                        }
                        constraints.collect_known_calls(&case.value, environment)
                    })?;
                    assume_match_case(&mut path, case);
                    paths.push(path);
                }
                self.join(paths);
                Ok(())
            }
            ExprKind::Binary {
                left,
                operator: operator @ (Binary::And | Binary::Or | Binary::Coalesce),
                right,
            } => {
                self.collect_known_calls(left, environment)?;
                let mut skipped = self.untaken();
                let mut evaluated =
                    self.path(|constraints| constraints.collect_known_calls(right, environment))?;
                assume_short_circuit(*operator, left, &mut skipped, &mut evaluated);
                self.join(vec![skipped, evaluated]);
                Ok(())
            }
            ExprKind::Binary { left, right, .. } => {
                self.collect_known_calls(left, environment)?;
                self.collect_known_calls(right, environment)
            }
            ExprKind::Block(values) => {
                for value in values {
                    self.collect_known_calls(value, environment)?;
                }
                Ok(())
            }
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.collect_known_calls(condition, environment)?;
                let mut then = self.path(|constraints| {
                    constraints.collect_known_calls(then_branch, environment)
                })?;
                let mut otherwise = self.path(|constraints| {
                    else_branch.as_deref().map_or(Ok(()), |else_branch| {
                        constraints.collect_known_calls(else_branch, environment)
                    })
                })?;
                cover_nil_path(condition, &mut then, &mut otherwise);
                assume(&mut then, condition, true);
                assume(&mut otherwise, condition, false);
                self.join(vec![then, otherwise]);
                Ok(())
            }
            ExprKind::List(values) => {
                for value in values {
                    self.collect_known_calls(
                        match value {
                            ListElement::Value(value) | ListElement::Spread(value) => value,
                        },
                        environment,
                    )?;
                }
                Ok(())
            }
            ExprKind::Map(entries) => {
                for (key, value) in entries {
                    self.collect_known_calls(key, environment)?;
                    self.collect_known_calls(value, environment)?;
                }
                Ok(())
            }
            ExprKind::StructInit { schema, fields } => {
                self.collect_known_calls(schema, environment)?;
                for (_, value) in fields {
                    self.collect_known_calls(value, environment)?;
                }
                Ok(())
            }
            ExprKind::StructCopy { value, fields } => {
                self.collect_known_calls(value, environment)?;
                for (_, replacement) in fields {
                    self.collect_known_calls(replacement, environment)?;
                }
                Ok(())
            }
            ExprKind::Index { collection, index } => {
                self.collect_known_calls(collection, environment)?;
                self.collect_known_calls(index, environment)
            }
            ExprKind::Slice {
                collection,
                start,
                end,
                step,
            } => {
                self.collect_known_calls(collection, environment)?;
                for bound in [start, end, step].into_iter().flatten() {
                    self.collect_known_calls(bound, environment)?;
                }
                Ok(())
            }
            ExprKind::Function { .. }
            | ExprKind::Foreign { .. }
            | ExprKind::StructSchema(..)
            | ExprKind::Resource { .. }
            | ExprKind::Enum { .. }
            | ExprKind::TypeAlias { .. }
            | ExprKind::Value(_)
            | ExprKind::Interpolate(_)
            | ExprKind::Documentation(_)
            | ExprKind::NotImplemented
            | ExprKind::Name(_) => Ok(()),
        })
    }

    /// Returns only a fact collected independently from known-call
    /// propagation. In particular, an inferred alternative cannot select
    /// itself by first constraining one of this function's parameters.
    fn body_fact_type(&self, expression: &Expr) -> Type {
        let ExprKind::Name(name) = &expression.kind else {
            return Type::Unknown;
        };
        self.facts.get(name).cloned().unwrap_or(Type::Unknown)
    }

    fn collect_known_call_arguments(
        &mut self,
        arguments: &[CallArgument],
        environment: &Environment,
    ) -> Result<(), SourceError> {
        super::stack::grow(|| {
            for argument in arguments {
                self.collect_known_calls(
                    match argument {
                        CallArgument::Positional(value)
                        | CallArgument::Named { value, .. }
                        | CallArgument::Spread(value) => value,
                    },
                    environment,
                )?;
            }
            Ok(())
        })
    }

    fn collect_nil_partitions(&mut self, expression: &Expr) {
        super::stack::grow(|| match &expression.kind {
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                if let ExprKind::Binary {
                    left,
                    operator: Binary::Equal | Binary::NotEqual,
                    right,
                } = &condition.kind
                    && let (ExprKind::Name(name), ExprKind::Value(Value::Nil)) =
                        (&left.kind, &right.kind)
                {
                    self.include_nil_partition(name);
                }
                self.collect_nil_partitions(condition);
                self.collect_nil_partitions(then_branch);
                if let Some(else_branch) = else_branch {
                    self.collect_nil_partitions(else_branch);
                }
            }
            ExprKind::Block(values) => {
                for value in values {
                    self.collect_nil_partitions(value);
                }
            }
            ExprKind::Declare { value, .. }
            | ExprKind::Assign { value, .. }
            | ExprKind::Return { value }
            | ExprKind::Throw { value }
            | ExprKind::Defer { value, .. }
            | ExprKind::Spawn { body: value, .. }
            | ExprKind::Prefix { value, .. }
            | ExprKind::TypeApply { callee: value, .. } => self.collect_nil_partitions(value),
            ExprKind::Call { callee, arguments } => {
                self.collect_nil_partitions(callee);
                for argument in arguments {
                    self.collect_nil_partitions(match argument {
                        CallArgument::Positional(value)
                        | CallArgument::Named { value, .. }
                        | CallArgument::Spread(value) => value,
                    });
                }
            }
            ExprKind::Binary { left, right, .. } => {
                self.collect_nil_partitions(left);
                self.collect_nil_partitions(right);
            }
            ExprKind::List(values) => {
                for value in values {
                    self.collect_nil_partitions(match value {
                        ListElement::Value(value) | ListElement::Spread(value) => value,
                    });
                }
            }
            ExprKind::Map(entries) => {
                for (key, value) in entries {
                    self.collect_nil_partitions(key);
                    self.collect_nil_partitions(value);
                }
            }
            ExprKind::Function { .. }
            | ExprKind::Foreign { .. }
            | ExprKind::Recur(_)
            | ExprKind::Nursery { .. }
            | ExprKind::Select(_)
            | ExprKind::Match { .. }
            | ExprKind::StructSchema(..)
            | ExprKind::StructInit { .. }
            | ExprKind::StructCopy { .. }
            | ExprKind::Index { .. }
            | ExprKind::Slice { .. }
            | ExprKind::Resource { .. }
            | ExprKind::Enum { .. }
            | ExprKind::TypeAlias { .. }
            | ExprKind::Value(_)
            | ExprKind::Interpolate(_)
            | ExprKind::Documentation(_)
            | ExprKind::NotImplemented
            | ExprKind::Name(_) => {}
        });
    }

    fn collect_pattern(&mut self, pattern: &Pattern) -> Result<(), SourceError> {
        super::stack::grow(|| match pattern {
            Pattern::At { pattern, .. } | Pattern::Typed { pattern, .. } => {
                self.collect_pattern(pattern)
            }
            Pattern::List { items, .. } => {
                for item in items {
                    self.collect_pattern(item)?;
                }
                Ok(())
            }
            Pattern::Map { entries, .. } => {
                for (key, value) in entries {
                    if let MapPatternKey::Computed(key) = key {
                        self.collect(key)?;
                    }
                    self.collect_pattern(value)?;
                }
                Ok(())
            }
            Pattern::Literal(_)
            | Pattern::Wildcard
            | Pattern::Binding(_)
            | Pattern::Pinned(_)
            | Pattern::MapAll
            | Pattern::EnumCase { .. } => Ok(()),
        })
    }
}

fn parameter_constraints(
    parameters: &[Parameter],
    body: &Expr,
    environment: &Environment,
) -> Result<ParameterConstraints, SourceError> {
    // A default runs whenever its argument is omitted, so a call that omits
    // it has the default's requirements on every path.
    let mut constraints = ParameterConstraints::for_parameters(parameters);
    for parameter in parameters {
        if let Some(default) = &parameter.default {
            constraints.collect(default)?;
        }
    }
    constraints.collect(body)?;
    constraints.finish();
    let operators = constraints.start_known_calls();
    for parameter in parameters {
        if let Some(default) = &parameter.default {
            constraints.collect_known_calls(default, environment)?;
        }
    }
    constraints.collect_known_calls(body, environment)?;
    constraints.finish();
    constraints.combine(operators)?;
    constraints.narrow_from_nested_functions(body, environment, &HashSet::new())?;
    constraints.collect_nil_partitions(body);
    Ok(constraints)
}

/// For a condition comparing a parameter with `nil`, gives the path it takes
/// when the parameter is `nil` the other path's requirement of it, if it has
/// none of its own: that path holds only `nil`, which the nil partition adds
/// to the requirement.
fn cover_nil_path(condition: &Expr, then: &mut ConstraintPath, otherwise: &mut ConstraintPath) {
    let ExprKind::Binary {
        left,
        operator,
        right,
    } = &condition.kind
    else {
        return;
    };
    let ((ExprKind::Name(parameter), ExprKind::Value(Value::Nil))
    | (ExprKind::Value(Value::Nil), ExprKind::Name(parameter))) = (&left.kind, &right.kind)
    else {
        return;
    };
    let (nil_path, other) = match operator {
        Binary::Equal => (then, otherwise),
        Binary::NotEqual => (otherwise, then),
        _ => return,
    };
    let Some(required) = other.requirements.get(parameter).cloned() else {
        return;
    };
    if let Some(requirement) = nil_path.requirements.get_mut(parameter)
        && matches!(requirement.value_type, Type::Unknown)
    {
        *requirement = required;
    }
}

/// Gives each parameter that `condition` evaluating to `holds` shows to equal
/// a literal that literal's type on `path`, if it has no requirement there:
/// on that path it is that type, so a requirement of it holds.
fn assume(path: &mut ConstraintPath, condition: &Expr, holds: bool) {
    let mut facts = Vec::new();
    literal_equalities(condition, holds, &mut facts);
    for (name, value_type) in facts {
        if let Some(requirement) = path.requirements.get_mut(name)
            && matches!(requirement.value_type, Type::Unknown)
        {
            requirement.value_type = value_type;
        }
    }
}

/// `&&` skips its right operand when the left one is false, and `||` when it
/// is true.
fn assume_short_circuit(
    operator: Binary,
    left: &Expr,
    skipped: &mut ConstraintPath,
    evaluated: &mut ConstraintPath,
) {
    let skips_when = match operator {
        Binary::And => false,
        Binary::Or => true,
        _ => return,
    };
    assume(skipped, left, skips_when);
    assume(evaluated, left, !skips_when);
}

/// A case's guard shows what its equalities do on the case's path.
fn assume_match_case(path: &mut ConstraintPath, case: &MatchCase) {
    if let Some(guard) = &case.guard {
        assume(path, guard, true);
    }
}

/// The parameters `condition` evaluating to `holds` shows to equal a
/// literal, with the literal's type.
fn literal_equalities<'a>(condition: &'a Expr, holds: bool, facts: &mut Vec<(&'a str, Type)>) {
    super::stack::grow(|| {
        let ExprKind::Binary {
            left,
            operator,
            right,
        } = &condition.kind
        else {
            return;
        };
        match (operator, holds) {
            (Binary::And, true) | (Binary::Or, false) => {
                literal_equalities(left, holds, facts);
                literal_equalities(right, holds, facts);
            }
            (Binary::Equal, true) | (Binary::NotEqual, false) => match (&left.kind, &right.kind) {
                (ExprKind::Name(name), _) => {
                    facts.extend(literal_family(right).map(|family| (name.as_str(), family)));
                }
                (_, ExprKind::Name(name)) => {
                    facts.extend(literal_family(left).map(|family| (name.as_str(), family)));
                }
                _ => {}
            },
            _ => {}
        }
    });
}

/// The requirements every path has: a parameter keeps one only when each
/// path requires the same type. `None` when there is no path.
fn joined_requirements(
    mut paths: impl Iterator<Item = HashMap<String, ParameterRequirement>>,
) -> Option<HashMap<String, ParameterRequirement>> {
    let mut joined = paths.next()?;
    for path in paths {
        for (name, requirement) in &mut joined {
            if path.get(name).map(|other| &other.value_type) != Some(&requirement.value_type) {
                requirement.value_type = Type::Unknown;
            }
        }
    }
    Some(joined)
}

fn solved_parameter_types(constraints: &ParameterConstraints) -> HashMap<String, Type> {
    constraints
        .requirements
        .iter()
        .filter(|(_, requirement)| !matches!(requirement.value_type, Type::Unknown))
        .map(|(name, requirement)| (name.clone(), requirement.value_type.clone()))
        .collect()
}

/// A private inference budget prevents control-flow composition from creating
/// an unbounded number of correlated callable schemes.
const MAX_INFERRED_ALTERNATIVES: usize = 16;

fn canonical_inferred_alternatives(
    mut alternatives: Vec<InferredAlternative>,
) -> Option<Vec<InferredAlternative>> {
    alternatives.sort_by_key(ToString::to_string);
    alternatives.dedup();
    (alternatives.len() <= MAX_INFERRED_ALTERNATIVES).then_some(alternatives)
}

/// Derives the function's correlated schemes from its first direct `+`, `-`,
/// or `*` of two parameters, narrowed by the operations composed with it. A
/// scheme's result is that operation's result, which the composed operations
/// share for every family that survives, so the schemes describe the function
/// only when every value it can return is one of those operations on the same
/// operands; otherwise the function keeps the result its body is checked to
/// produce.
fn inferred_overload_alternatives(
    parameters: &[Parameter],
    body: &Expr,
    constraints: &ParameterConstraints,
) -> Result<Vec<InferredAlternative>, SourceError> {
    let (operators, operands) = if let Some(operands) = constraints.plus_operands.first() {
        let mut operators = vec![Binary::Add];
        if !constraints.subtract_operands.is_empty() {
            operators.push(Binary::Subtract);
        }
        if !constraints.multiply_operands.is_empty() {
            operators.push(Binary::Multiply);
        }
        (operators, operands)
    } else if let Some(operands) = constraints.subtract_operands.first() {
        (vec![Binary::Subtract], operands)
    } else if let Some(operands) = constraints.multiply_operands.first() {
        (vec![Binary::Multiply], operands)
    } else {
        return Ok(Vec::new());
    };
    let alternatives = operation_alternatives(parameters, constraints)?;
    let results_are_operation =
        !constraints.returns && results_are_operation(body, &operators, operands, parameters);
    Ok(if results_are_operation {
        alternatives
    } else {
        Vec::new()
    })
}

/// Whether every value `expression` can produce as a function result is
/// `left operator right` over the collected operands, for one of `operators`. A `recur` produces the
/// function's own result, and the nil branch of a guard on an operand is
/// covered by its own scheme when that scheme can be derived.
fn results_are_operation(
    expression: &Expr,
    operators: &[Binary],
    operands: &PlusOperands,
    parameters: &[Parameter],
) -> bool {
    super::stack::grow(|| {
        let recurse =
            |expression| results_are_operation(expression, operators, operands, parameters);
        match &expression.kind {
            ExprKind::Binary {
                left,
                operator: actual,
                right,
            } if operators.iter().any(|operator| {
                std::mem::discriminant(actual) == std::mem::discriminant(operator)
            }) =>
            {
                matches!(
                    (&left.kind, &right.kind),
                    (ExprKind::Name(left), ExprKind::Name(right))
                        if *left == operands.left && *right == operands.right
                )
            }
            ExprKind::Recur(_) => true,
            ExprKind::Block(values) => values.last().is_some_and(recurse),
            ExprKind::If {
                condition,
                then_branch,
                else_branch: Some(else_branch),
            } => {
                let covered_nil_branch = matches!(operators.first(), Some(Binary::Add))
                    .then(|| operand_nil_branch(condition, then_branch, else_branch, operands))
                    .flatten()
                    .filter(|branch| alternative_branch_result(branch, parameters).is_some());
                match covered_nil_branch {
                    Some(branch) if std::ptr::eq(branch, then_branch.as_ref()) => {
                        recurse(else_branch)
                    }
                    Some(_) => recurse(then_branch),
                    None => recurse(then_branch) && recurse(else_branch),
                }
            }
            _ => false,
        }
    })
}

/// The branch taken when an operand is nil, for a condition comparing that
/// operand with `nil`.
fn operand_nil_branch<'a>(
    condition: &Expr,
    then_branch: &'a Expr,
    else_branch: &'a Expr,
    operands: &PlusOperands,
) -> Option<&'a Expr> {
    let ExprKind::Binary {
        left,
        operator,
        right,
    } = &condition.kind
    else {
        return None;
    };
    let ((ExprKind::Name(parameter), ExprKind::Value(Value::Nil))
    | (ExprKind::Value(Value::Nil), ExprKind::Name(parameter))) = (&left.kind, &right.kind)
    else {
        return None;
    };
    if *parameter != operands.left && *parameter != operands.right {
        return None;
    }
    match operator {
        Binary::Equal => Some(then_branch),
        Binary::NotEqual => Some(else_branch),
        _ => None,
    }
}

fn operation_alternatives(
    parameters: &[Parameter],
    constraints: &ParameterConstraints,
) -> Result<Vec<InferredAlternative>, SourceError> {
    if !constraints.plus_operands.is_empty() {
        let Some(alternatives) =
            canonical_inferred_alternatives(inferred_plus_alternatives(parameters, constraints)?)
        else {
            return Ok(Vec::new());
        };
        let alternatives = compose_inferred_alternatives(
            alternatives,
            parameters,
            constraints,
            !constraints.subtract_operands.is_empty(),
            !constraints.multiply_operands.is_empty(),
        )?;
        return Ok(add_simple_nil_guard_alternatives(
            alternatives,
            parameters,
            constraints,
        ));
    }
    if !constraints.subtract_operands.is_empty() {
        return Ok(
            canonical_inferred_alternatives(inferred_subtract_alternatives(
                parameters,
                constraints,
            )?)
            .unwrap_or_default(),
        );
    }
    Ok(
        canonical_inferred_alternatives(inferred_multiply_alternatives(parameters, constraints)?)
            .unwrap_or_default(),
    )
}

fn add_simple_nil_guard_alternatives(
    mut alternatives: Vec<InferredAlternative>,
    parameters: &[Parameter],
    constraints: &ParameterConstraints,
) -> Vec<InferredAlternative> {
    for partition in &constraints.nil_partitions {
        let Some(result) = alternative_branch_result(&partition.nil_branch, parameters) else {
            continue;
        };
        let inputs = parameters
            .iter()
            .enumerate()
            .map(|(index, parameter)| {
                if parameter.name == partition.parameter {
                    AlternativeType::concrete(Type::Nil)
                } else {
                    AlternativeType::variable(AlternativeVariable::new(index))
                }
            })
            .collect();
        alternatives.push(InferredAlternative::new(inputs, result));
        let Some(canonical) = canonical_inferred_alternatives(alternatives) else {
            return Vec::new();
        };
        alternatives = canonical;
    }
    alternatives
}

fn alternative_branch_result(
    expression: &Expr,
    parameters: &[Parameter],
) -> Option<AlternativeType> {
    super::stack::grow(|| match &expression.kind {
        ExprKind::Value(value) => Some(AlternativeType::concrete(value_type(value))),
        ExprKind::Name(name) => parameters
            .iter()
            .position(|parameter| parameter.name == *name)
            .map(|index| AlternativeType::variable(AlternativeVariable::new(index))),
        ExprKind::Block(values) if values.len() == 1 => {
            alternative_branch_result(&values[0], parameters)
        }
        _ => None,
    })
}

fn compose_inferred_alternatives(
    mut alternatives: Vec<InferredAlternative>,
    parameters: &[Parameter],
    constraints: &ParameterConstraints,
    include_subtract: bool,
    include_multiply: bool,
) -> Result<Vec<InferredAlternative>, SourceError> {
    let mut requirements = Vec::new();
    if include_subtract {
        requirements.push(inferred_subtract_alternatives(parameters, constraints)?);
    }
    if include_multiply {
        requirements.push(inferred_multiply_alternatives(parameters, constraints)?);
    }
    for required in requirements {
        alternatives.retain(|candidate| {
            let (actuals, _) = candidate.substitute(&HashMap::new());
            required.iter().any(|alternative| {
                alternative.accepts_constraints(&actuals.iter().map(Some).collect::<Vec<_>>())
            })
        });
        let Some(canonical) = canonical_inferred_alternatives(alternatives) else {
            return Ok(Vec::new());
        };
        alternatives = canonical;
    }
    Ok(alternatives)
}

/// Derives the finite `+` schemes for a direct pair of unannotated parameters.
///
/// The schemes are created from the body, then narrowed only with other
/// body-derived singleton facts. They remain private here; callable metadata
/// publishes them in the following implementation stage.
fn inferred_plus_alternatives(
    parameters: &[Parameter],
    constraints: &ParameterConstraints,
) -> Result<Vec<InferredAlternative>, SourceError> {
    let Some(first) = constraints.plus_operands.first() else {
        return Ok(Vec::new());
    };
    let mut alternatives = plus_alternatives();
    for operands in &constraints.plus_operands {
        let left = constraints.requirements[&operands.left].value_type.clone();
        let right = constraints.requirements[&operands.right].value_type.clone();
        let compatible = plus_alternatives()
            .into_iter()
            .filter(|alternative| {
                alternative.accepts_constraints(&[
                    (!matches!(left, Type::Unknown)).then_some(&left),
                    (!matches!(right, Type::Unknown)).then_some(&right),
                ])
            })
            .collect::<Vec<_>>();
        if compatible.is_empty() {
            return Err(SourceError::semantic(
                SourceErrorCode::NoMatchingOverload,
                "no inferred `+` alternative satisfies the function body requirements",
                operands.span.clone(),
            ));
        }
        if operands.left == first.left && operands.right == first.right {
            alternatives.retain(|alternative| compatible.contains(alternative));
        }
    }
    let left_index = parameters
        .iter()
        .position(|parameter| parameter.name == first.left)
        .expect("collected plus operand is a function parameter");
    let right_index = parameters
        .iter()
        .position(|parameter| parameter.name == first.right)
        .expect("collected plus operand is a function parameter");
    Ok(alternatives
        .into_iter()
        .map(|alternative| {
            InferredAlternative::new(
                parameters
                    .iter()
                    .enumerate()
                    .map(|(index, _)| {
                        if index == left_index {
                            alternative.parameter_types()[0].clone()
                        } else if index == right_index {
                            alternative.parameter_types()[1].clone()
                        } else {
                            AlternativeType::concrete(Type::universal())
                        }
                    })
                    .collect(),
                alternative.result_type().clone(),
            )
        })
        .collect())
}

fn plus_alternatives() -> Vec<InferredAlternative> {
    let variable = |index| AlternativeType::variable(AlternativeVariable::new(index));
    vec![
        InferredAlternative::new(
            vec![
                AlternativeType::concrete(Type::Num),
                AlternativeType::concrete(Type::Num),
            ],
            AlternativeType::concrete(Type::Num),
        ),
        InferredAlternative::new(
            vec![AlternativeType::concrete(Type::Str), variable(0)],
            AlternativeType::concrete(Type::Str),
        ),
        InferredAlternative::new(
            vec![
                AlternativeType::list(variable(0)),
                AlternativeType::list(variable(1)),
            ],
            AlternativeType::list(AlternativeType::union([variable(0), variable(1)])),
        ),
        InferredAlternative::new(
            vec![
                AlternativeType::concrete(Type::Bytes),
                AlternativeType::concrete(Type::Bytes),
            ],
            AlternativeType::concrete(Type::Bytes),
        ),
        InferredAlternative::new(
            vec![
                AlternativeType::map(variable(0), variable(1)),
                AlternativeType::map(variable(2), variable(3)),
            ],
            AlternativeType::map(
                AlternativeType::union([variable(0), variable(2)]),
                AlternativeType::union([variable(1), variable(3)]),
            ),
        ),
    ]
}

fn inferred_subtract_alternatives(
    parameters: &[Parameter],
    constraints: &ParameterConstraints,
) -> Result<Vec<InferredAlternative>, SourceError> {
    let Some(first) = constraints.subtract_operands.first() else {
        return Ok(Vec::new());
    };
    let mut alternatives = subtract_alternatives();
    for operands in &constraints.subtract_operands {
        let left = constraints.requirements[&operands.left].value_type.clone();
        let right = constraints.requirements[&operands.right].value_type.clone();
        let compatible = subtract_alternatives()
            .into_iter()
            .filter(|alternative| {
                alternative.accepts_constraints(&[
                    (!matches!(left, Type::Unknown)).then_some(&left),
                    (!matches!(right, Type::Unknown)).then_some(&right),
                ])
            })
            .collect::<Vec<_>>();
        if compatible.is_empty() {
            return Err(SourceError::semantic(
                SourceErrorCode::NoMatchingOverload,
                "no inferred `-` alternative satisfies the function body requirements",
                operands.span.clone(),
            ));
        }
        if operands.left == first.left && operands.right == first.right {
            alternatives.retain(|alternative| compatible.contains(alternative));
        }
    }
    let left_index = parameters
        .iter()
        .position(|parameter| parameter.name == first.left)
        .expect("collected subtract operand is a function parameter");
    let right_index = parameters
        .iter()
        .position(|parameter| parameter.name == first.right)
        .expect("collected subtract operand is a function parameter");
    Ok(alternatives
        .into_iter()
        .map(|alternative| {
            InferredAlternative::new(
                parameters
                    .iter()
                    .enumerate()
                    .map(|(index, _)| {
                        if index == left_index {
                            alternative.parameter_types()[0].clone()
                        } else if index == right_index {
                            alternative.parameter_types()[1].clone()
                        } else {
                            AlternativeType::concrete(Type::universal())
                        }
                    })
                    .collect(),
                alternative.result_type().clone(),
            )
        })
        .collect())
}

fn subtract_alternatives() -> Vec<InferredAlternative> {
    let variable = |index| AlternativeType::variable(AlternativeVariable::new(index));
    vec![
        InferredAlternative::new(
            vec![
                AlternativeType::concrete(Type::Num),
                AlternativeType::concrete(Type::Num),
            ],
            AlternativeType::concrete(Type::Num),
        ),
        InferredAlternative::new(
            vec![
                AlternativeType::map(variable(0), variable(1)),
                AlternativeType::hashable_map_key(),
            ],
            AlternativeType::map(variable(0), variable(1)),
        ),
    ]
}

fn inferred_multiply_alternatives(
    parameters: &[Parameter],
    constraints: &ParameterConstraints,
) -> Result<Vec<InferredAlternative>, SourceError> {
    let Some(first) = constraints.multiply_operands.first() else {
        return Ok(Vec::new());
    };
    let mut alternatives = multiply_alternatives();
    for operands in &constraints.multiply_operands {
        let left = constraints.requirements[&operands.left].value_type.clone();
        let right = constraints.requirements[&operands.right].value_type.clone();
        let compatible = multiply_alternatives()
            .into_iter()
            .filter(|alternative| {
                alternative.accepts_constraints(&[
                    (!matches!(left, Type::Unknown)).then_some(&left),
                    (!matches!(right, Type::Unknown)).then_some(&right),
                ])
            })
            .collect::<Vec<_>>();
        if compatible.is_empty() {
            return Err(SourceError::semantic(
                SourceErrorCode::NoMatchingOverload,
                "no inferred `*` alternative satisfies the function body requirements",
                operands.span.clone(),
            ));
        }
        if operands.left == first.left && operands.right == first.right {
            alternatives.retain(|alternative| compatible.contains(alternative));
        }
    }
    let left_index = parameters
        .iter()
        .position(|parameter| parameter.name == first.left)
        .expect("collected multiply operand is a function parameter");
    let right_index = parameters
        .iter()
        .position(|parameter| parameter.name == first.right)
        .expect("collected multiply operand is a function parameter");
    Ok(alternatives
        .into_iter()
        .map(|alternative| {
            InferredAlternative::new(
                parameters
                    .iter()
                    .enumerate()
                    .map(|(index, _)| {
                        if index == left_index {
                            alternative.parameter_types()[0].clone()
                        } else if index == right_index {
                            alternative.parameter_types()[1].clone()
                        } else {
                            AlternativeType::concrete(Type::universal())
                        }
                    })
                    .collect(),
                alternative.result_type().clone(),
            )
        })
        .collect())
}

fn multiply_alternatives() -> Vec<InferredAlternative> {
    vec![
        InferredAlternative::new(
            vec![
                AlternativeType::concrete(Type::Num),
                AlternativeType::concrete(Type::Num),
            ],
            AlternativeType::concrete(Type::Num),
        ),
        InferredAlternative::new(
            vec![
                AlternativeType::concrete(Type::Str),
                AlternativeType::concrete(Type::Num),
            ],
            AlternativeType::concrete(Type::Str),
        ),
    ]
}

impl CheckedExpression {
    fn falls_through(value_type: Type) -> Self {
        Self {
            value_type,
            continuation: Continuation::FallsThrough,
        }
    }

    fn terminates(value_type: Type) -> Self {
        Self {
            value_type,
            continuation: Continuation::Terminates,
        }
    }
}

#[allow(clippy::too_many_lines)]
fn collect_imports(expression: &Expr, scan: &mut ImportScan) {
    super::stack::grow(|| {
        if let ExprKind::Call { callee, arguments } = &expression.kind
            && matches!(&callee.kind, ExprKind::Name(name) if name == "import")
        {
            let mut dynamic = false;
            for argument in arguments {
                if let CallArgument::Positional(Expr {
                    kind: ExprKind::Value(Value::Str(name)),
                    ..
                }) = argument
                {
                    scan.names.push(name.to_string());
                } else {
                    dynamic = true;
                }
            }
            if dynamic {
                scan.dynamic.push(expression.span.clone());
            }
        }
        expression.for_each_child(|child| collect_imports(child, scan));
    });
}

fn analyze_expressions(
    expressions: &[Expr],
    imports: ImportSnapshots,
    session: &SessionSnapshot,
    module_name: Option<&str>,
    interface: bool,
) -> Result<SemanticAnalysis, SourceError> {
    // A module's own resource and enum types carry the name it is imported
    // by, as its native resources and enum values do at runtime, so its
    // matches on them agree with an importer's.
    let in_module = |mut identity: super::semantic::NominalIdentity| {
        if let Some(name) = module_name {
            identity.set_runtime_module(name.into());
        }
        identity
    };
    let mut environment = Environment::with_imports_and_session(imports, session);
    if let Some(builtins) = environment.import_snapshot("slug.builtin") {
        for name in ["chan", "close", "Error", "print", "println", "len", "keys"] {
            environment.install_implicit_export(&builtins, name);
        }
    }
    declare_vm_builtins(&mut environment);
    let mut exports = HashMap::new();
    let mut types = HashMap::new();
    let mut resource_names = HashSet::new();
    let mut enum_names = HashSet::new();
    for expression in expressions {
        if let ExprKind::Resource { exported, name, .. } = &expression.kind {
            if !resource_names.insert(name.clone()) {
                return Err(SourceError::semantic(
                    SourceErrorCode::DuplicateName,
                    format!("duplicate resource type `{name}`"),
                    expression.span.clone(),
                )
                .with_extent(expression));
            }
            let identity = in_module(ResourceIdentity::declared(
                expression.span.path.as_ref(),
                name.clone(),
            ));
            environment.declare_type(
                name.clone(),
                super::environment::TypeMember::Resource(identity),
            );
            let _ = exported;
        }
    }
    for expression in expressions {
        if let ExprKind::Enum { name, .. } = &expression.kind {
            if !enum_names.insert(name.clone()) || resource_names.contains(name) {
                return Err(SourceError::semantic(
                    SourceErrorCode::DuplicateName,
                    format!("duplicate type `{name}`"),
                    expression.span.clone(),
                )
                .with_extent(expression));
            }
            declare_enum(&mut environment, expression, module_name);
        }
    }
    bind_imports(expressions, &mut environment);
    predeclare_schemas(expressions, &mut environment);
    resolve_type_aliases(expressions, &mut environment, &resource_names, &enum_names)?;
    declare_enum_payloads(expressions, &mut environment)?;
    for expression in expressions {
        let name = match &expression.kind {
            ExprKind::Declare {
                pattern: Pattern::Binding(name),
                ..
            }
            | ExprKind::Foreign { name, .. } => Some(name),
            _ => None,
        };
        if let Some(name) = name
            && (enum_names.contains(name) || resource_names.contains(name))
        {
            return Err(SourceError::semantic(
                SourceErrorCode::DuplicateName,
                format!("enum type `{name}` conflicts with a value declaration"),
                expression.span.clone(),
            )
            .with_extent(expression));
        }
    }
    if !interface {
        infer_nil_starts(expressions, &environment, &[], false);
    }
    // A module's functions may call one another whatever their order, and
    // read its annotated values and `var`s declared after them.
    predeclare_functions_over(expressions, &mut environment, interface);
    predeclare_annotated(expressions, &mut environment);
    if interface {
        return interface_snapshot(expressions, environment);
    }
    // Function bodies are checked on demand: after every value, so a body
    // sees the module's values whatever their order, and before anything
    // that names them, so a call before a declaration has its result.
    let mut order = ModuleOrder::new(expressions, &|name| names_builtin(&environment, name));
    for index in order.values_then_functions() {
        order.check(index, expressions, &mut |expression| {
            let _ = check_expression_with_flow(expression, &mut environment, &[])?;
            record_exports(expression, &environment, &mut exports, &mut types);
            Ok(())
        })?;
    }
    mark_runtime_schemas(&mut exports, module_name);
    let schemas = exported_schemas(&exports, &types, &environment);
    Ok(environment.analysis(ModuleSnapshot {
        exports,
        types,
        schemas,
    }))
}

/// The interface of a module whose types and signatures `environment`
/// declares: its declarations of types, schemas, and foreign functions are
/// checked, as they run no code, and every other export is as it was
/// predeclared, by its annotations.
fn interface_snapshot(
    expressions: &[Expr],
    mut environment: Environment,
) -> Result<SemanticAnalysis, SourceError> {
    let mut exports = HashMap::new();
    let mut types = HashMap::new();
    for expression in expressions {
        let declares_type = match &expression.kind {
            ExprKind::Declare { value, .. } => matches!(value.kind, ExprKind::StructSchema(..)),
            ExprKind::Foreign { .. }
            | ExprKind::Enum { .. }
            | ExprKind::Resource { .. }
            | ExprKind::TypeAlias { .. } => true,
            _ => false,
        };
        if declares_type {
            check_expression(expression, &mut environment, &[])?;
        }
        record_exports(expression, &environment, &mut exports, &mut types);
    }
    for binding in exports.values_mut() {
        binding.implicit = false;
        if binding.function_kind == super::environment::FunctionKind::Predeclared {
            binding.function_kind = super::environment::FunctionKind::Ordinary;
        }
    }
    let schemas = exported_schemas(&exports, &types, &environment);
    Ok(environment.analysis(ModuleSnapshot {
        exports,
        types,
        schemas,
    }))
}

/// Whether `name` names an implicit builtin in `environment`, rather than a
/// function the module predeclared.
fn names_builtin(environment: &Environment, name: &str) -> bool {
    environment.lookup_in_scope(name).is_some_and(|binding| {
        binding.implicit && binding.function_kind != super::environment::FunctionKind::Predeclared
    })
}

/// Marks the schemas the builtin contract exports, as `Error`, as the
/// runtime's: the runtime defines them, not the contract's declarations, so
/// a check finds one by name rather than where the contract declares it.
fn mark_runtime_schemas(exports: &mut HashMap<String, SemanticBinding>, module_name: Option<&str>) {
    if module_name != Some("slug.builtin") {
        return;
    }
    for binding in exports.values_mut() {
        if let Some(identity) = &mut binding.schema_identity {
            identity.set_runtime_module("slug.builtin".into());
        }
    }
}

/// The order a module's top-level expressions are checked in: its values in
/// source order, then its functions, each function first when something
/// checked names it, and the functions it names before it. A function whose
/// check is under way when it is named again, as in mutual recursion, is
/// seen as predeclared.
struct ModuleOrder {
    /// The declarations of each function the module declares, by name; an
    /// overload set has several.
    functions: HashMap<String, Vec<usize>>,
    /// The module functions each expression names, by index.
    names: Vec<Vec<String>>,
    is_function: Vec<bool>,
    state: Vec<CheckState>,
    /// The indexes of functions that shadow an implicit builtin, which an
    /// expression before them names: it names the builtin, as it runs.
    shadowing: HashSet<usize>,
}

#[derive(Clone, Copy, PartialEq)]
enum CheckState {
    Waiting,
    Checking,
    Checked,
}

impl ModuleOrder {
    /// `builtin` says whether a name is an implicit builtin's before its
    /// declaration: naming one there names the builtin, as it runs, so it
    /// does not check the module's function of that name first.
    fn new(expressions: &[Expr], builtin: &dyn Fn(&str) -> bool) -> Self {
        let mut functions: HashMap<String, Vec<usize>> = HashMap::new();
        let is_function = expressions
            .iter()
            .enumerate()
            .map(|(index, expression)| match &expression.kind {
                ExprKind::Declare {
                    pattern: Pattern::Binding(name),
                    value,
                    mutable: false,
                    ..
                } if matches!(value.kind, ExprKind::Function { .. }) => {
                    functions.entry(name.clone()).or_default().push(index);
                    true
                }
                _ => false,
            })
            .collect();
        let names = expressions
            .iter()
            .map(|expression| {
                let mut found = Vec::new();
                named_functions(expression, &functions, &[], &mut found);
                found
            })
            .collect();
        let shadowing = functions
            .iter()
            .filter(|(name, _)| builtin(name))
            .flat_map(|(_, indexes)| indexes.iter().copied())
            .collect();
        Self {
            functions,
            names,
            is_function,
            state: vec![CheckState::Waiting; expressions.len()],
            shadowing,
        }
    }

    /// The expressions' indexes, values first, in source order.
    fn values_then_functions(&self) -> Vec<usize> {
        let (functions, values): (Vec<usize>, Vec<usize>) =
            (0..self.is_function.len()).partition(|index| self.is_function[*index]);
        values.into_iter().chain(functions).collect()
    }

    /// Checks the expression at `index`, after the functions it names, with
    /// `check`, unless it has been or is being checked.
    fn check(
        &mut self,
        index: usize,
        expressions: &[Expr],
        check: &mut dyn FnMut(&Expr) -> Result<(), SourceError>,
    ) -> Result<(), SourceError> {
        if self.state[index] != CheckState::Waiting {
            return Ok(());
        }
        self.state[index] = CheckState::Checking;
        let named = self.names[index]
            .iter()
            .flat_map(|name| self.functions.get(name).cloned().unwrap_or_default())
            .filter(|other| *other != index)
            .filter(|other| !(self.shadowing.contains(other) && *other > index))
            .collect::<Vec<_>>();
        for other in named {
            self.check(other, expressions, check)?;
        }
        check(&expressions[index])?;
        self.state[index] = CheckState::Checked;
        Ok(())
    }
}

/// The names of `functions` that `expression` mentions anywhere in it,
/// each once, but where a parameter or a local declaration of the same name
/// in a function around it is meant: a local declaration counts for the
/// whole function it is in.
fn named_functions(
    expression: &Expr,
    functions: &HashMap<String, Vec<usize>>,
    bound: &[String],
    found: &mut Vec<String>,
) {
    super::stack::grow(|| {
        if let ExprKind::Function {
            parameters, body, ..
        } = &expression.kind
        {
            let mut inner = bound.to_vec();
            inner.extend(parameters.iter().map(|parameter| parameter.name.clone()));
            local_names(body, &mut inner);
            for parameter in parameters {
                if let Some(default) = &parameter.default {
                    named_functions(default, functions, &inner, found);
                }
            }
            return named_functions(body, functions, &inner, found);
        }
        if let ExprKind::Name(name) = &expression.kind
            && functions.contains_key(name)
            && !bound.contains(name)
            && !found.contains(name)
        {
            found.push(name.clone());
        }
        expression.for_each_child(|child| named_functions(child, functions, bound, found));
    });
}

/// The names `expression` declares, outside the functions nested in it.
fn local_names(expression: &Expr, names: &mut Vec<String>) {
    super::stack::grow(|| {
        match &expression.kind {
            ExprKind::Function { .. } => return,
            ExprKind::Declare { pattern, .. } => {
                let mut declared = Vec::new();
                pattern_binding_names(pattern, &mut declared);
                names.extend(declared.into_iter().cloned());
            }
            _ => {}
        }
        expression.for_each_child(|child| local_names(child, names));
    });
}

/// The schemas that exported values and type aliases name, so importers can
/// check fields of a struct whose schema the module keeps private.
fn exported_schemas(
    exports: &HashMap<String, SemanticBinding>,
    types: &HashMap<String, super::environment::TypeMember>,
    environment: &Environment,
) -> Vec<SemanticBinding> {
    fn collect(value_type: &Type, identities: &mut Vec<super::semantic::SchemaIdentity>) {
        match value_type {
            Type::Struct(Some(identity), arguments) => {
                if !identities.contains(identity) {
                    identities.push(identity.clone());
                }
                for argument in arguments {
                    collect(argument, identities);
                }
            }
            Type::List(Some(element))
            | Type::Task(Some(element))
            | Type::Channel(Some(element)) => {
                collect(element, identities);
            }
            Type::Map(Some((key, value))) => {
                collect(key, identities);
                collect(value, identities);
            }
            Type::Function(Some(values)) | Type::Tuple(values) | Type::Union(values) => {
                for value in values {
                    collect(value, identities);
                }
            }
            Type::Record { fields, .. } => {
                for (_, value) in fields.iter() {
                    collect(value, identities);
                }
            }
            _ => {}
        }
    }
    let mut identities = Vec::new();
    for binding in exports.values() {
        collect(&binding.value_type, &mut identities);
        for signature in &binding.callables {
            collect(&signature.result, &mut identities);
            for parameter in &signature.parameters {
                collect(&parameter.value_type, &mut identities);
            }
        }
    }
    for member in types.values() {
        match member {
            super::environment::TypeMember::Alias(value_type)
            | super::environment::TypeMember::GenericAlias {
                body: value_type, ..
            } => collect(value_type, &mut identities),
            _ => {}
        }
    }
    identities
        .iter()
        .filter_map(|identity| environment.schema_by_identity(identity))
        .collect()
}

fn resolve_type_aliases(
    expressions: &[Expr],
    environment: &mut Environment,
    resource_names: &HashSet<String>,
    enum_names: &HashSet<String>,
) -> Result<(), SourceError> {
    let mut aliases = HashMap::new();
    for expression in expressions {
        let ExprKind::TypeAlias {
            name,
            parameters,
            annotation,
            ..
        } = &expression.kind
        else {
            continue;
        };
        if aliases
            .insert(
                name.clone(),
                (annotation, parameters.as_slice(), expression.span.clone()),
            )
            .is_some()
        {
            return Err(SourceError::semantic(
                SourceErrorCode::DuplicateName,
                format!("duplicate type `{name}`"),
                expression.span.clone(),
            )
            .with_extent(expression));
        }
    }
    for (name, (_, _, span)) in &aliases {
        if resource_names.contains(name) || enum_names.contains(name) {
            return Err(SourceError::semantic(
                SourceErrorCode::DuplicateName,
                format!("duplicate type `{name}`"),
                span.clone(),
            ));
        }
    }
    for expression in expressions {
        let ExprKind::TypeAlias { name, .. } = &expression.kind else {
            continue;
        };
        resolve_type_alias(name, &aliases, environment)?;
    }
    Ok(())
}

/// Each alias declared in a module: its annotation, its type parameters, and
/// where it is declared.
type AliasDeclarations<'a> = HashMap<String, (&'a TypeAnnotation, &'a [String], SourceSpan)>;

/// Declares alias `name`, expanding the module's aliases in its body. A
/// generic alias's parameters resolve to `Type::Generic`, which each use
/// fills in.
fn resolve_type_alias(
    name: &str,
    aliases: &AliasDeclarations<'_>,
    environment: &mut Environment,
) -> Result<(), SourceError> {
    let (_, parameters, span) = &aliases[name];
    let own = (0..parameters.len()).map(Type::Generic).collect::<Vec<_>>();
    let expanded = expand_alias(name, &own, aliases, environment, &mut Vec::new(), false)?;
    // Schema bindings are value declarations, so `struct<S>` keeps its
    // unresolved schema reference until the alias is used after `S` exists.
    // Resource and enum identities, by contrast, belong to the type namespace
    // and are available while aliases are collected.
    let value_type = resolve_resource_references(expanded, span, environment)?;
    let member = if parameters.is_empty() {
        super::environment::TypeMember::Alias(value_type)
    } else {
        super::environment::TypeMember::GenericAlias {
            parameters: parameters.len(),
            body: value_type,
        }
    };
    environment.declare_type(name.into(), member);
    Ok(())
}

/// An alias on the path of aliases being expanded: the arguments it was
/// given, and whether its body refers back to it.
struct AliasExpansion {
    name: String,
    arguments: Vec<Type>,
    recursive: bool,
    /// Whether the reference that began this expansion was inside a type
    /// that guards recursion, so a cycle through it is contractive.
    entered_guarded: bool,
}

/// Alias `name` of this module with `arguments`, its body expanded. A
/// reference back to an alias on `path` is its recursion variable, and the
/// alias it names becomes a recursive type.
fn expand_alias(
    name: &str,
    arguments: &[Type],
    aliases: &AliasDeclarations<'_>,
    environment: &Environment,
    path: &mut Vec<AliasExpansion>,
    entered_guarded: bool,
) -> Result<Type, SourceError> {
    super::stack::grow(|| {
        let (annotation, parameters, span) = &aliases[name];
        if arguments.len() != parameters.len() {
            let message = if parameters.is_empty() {
                format!("type alias `{name}` cannot accept type arguments")
            } else if arguments.is_empty() {
                format!(
                    "type alias `{name}` needs {} type argument(s)",
                    parameters.len()
                )
            } else {
                format!(
                    "type alias `{name}` takes {} type argument(s), got {}",
                    parameters.len(),
                    arguments.len()
                )
            };
            return Err(SourceError::semantic(
                SourceErrorCode::InvalidTypeArguments,
                message,
                span.clone(),
            ));
        }
        let body = resolve_annotation(annotation, parameters, span)?;
        let substitutions = arguments.iter().cloned().enumerate().collect();
        let body = super::semantic::substitute(&body, &substitutions);
        path.push(AliasExpansion {
            name: name.into(),
            arguments: arguments.to_vec(),
            recursive: false,
            entered_guarded,
        });
        let expanded = expand_alias_body(body, aliases, environment, path, false, span);
        let expansion = path.pop().expect("this alias's expansion was pushed");
        let expanded = expanded?;
        Ok(if expansion.recursive {
            Type::Recursive {
                name: name.into(),
                body: std::rc::Rc::new(expanded),
            }
        } else {
            expanded
        })
    })
}

/// `value` with the module's aliases in it expanded. `guarded` says whether
/// it lies inside a type constructor, where a reference back to an alias on
/// the path may be.
fn expand_alias_body(
    value: Type,
    aliases: &AliasDeclarations<'_>,
    environment: &Environment,
    path: &mut Vec<AliasExpansion>,
    guarded: bool,
    span: &SourceSpan,
) -> Result<Type, SourceError> {
    super::stack::grow(|| {
        let inside = |value: Type, path: &mut Vec<AliasExpansion>| {
            expand_alias_body(value, aliases, environment, path, true, span)
        };
        let inside_all = |values: Vec<Type>, path: &mut Vec<AliasExpansion>| {
            values
                .into_iter()
                .map(|value| inside(value, path))
                .collect::<Result<Vec<_>, _>>()
        };
        Ok(match value {
            Type::Resource(identity)
                if identity.is_unresolved() && aliases.contains_key(&identity.name) =>
            {
                alias_reference(
                    &identity.name,
                    &[],
                    aliases,
                    environment,
                    path,
                    guarded,
                    span,
                )?
            }
            Type::AliasApplication(name, arguments) if aliases.contains_key(&name) => {
                alias_reference(&name, &arguments, aliases, environment, path, guarded, span)?
            }
            // An imported generic alias, expanded here so that where its
            // parameters appear decides whether a reference in an argument
            // is inside a constructor.
            Type::AliasApplication(name, arguments) => match environment.type_member(&name) {
                Some(super::environment::TypeMember::GenericAlias { parameters, body })
                    if *parameters == arguments.len() =>
                {
                    let substitutions = arguments.into_iter().enumerate().collect();
                    expand_alias_body(
                        super::semantic::substitute(body, &substitutions),
                        aliases,
                        environment,
                        path,
                        guarded,
                        span,
                    )?
                }
                _ => Type::AliasApplication(name, arguments),
            },
            Type::List(element) => Type::List(
                element
                    .map(|element| inside(*element, path).map(Box::new))
                    .transpose()?,
            ),
            Type::Map(entries) => Type::Map(
                entries
                    .map(|(key, value)| {
                        Ok::<_, SourceError>((
                            Box::new(inside(*key, path)?),
                            Box::new(inside(*value, path)?),
                        ))
                    })
                    .transpose()?,
            ),
            Type::Function(signature) => Type::Function(
                signature
                    .map(|types| {
                        types
                            .into_iter()
                            .map(|value| inside(value, path))
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .transpose()?,
            ),
            Type::Task(result) => Type::Task(
                result
                    .map(|result| inside(*result, path).map(Box::new))
                    .transpose()?,
            ),
            Type::Channel(value) => Type::Channel(
                value
                    .map(|value| inside(*value, path).map(Box::new))
                    .transpose()?,
            ),
            Type::Tuple(elements) => Type::Tuple(inside_all(elements, path)?),
            Type::Record { fields, map } => Type::record(
                std::rc::Rc::unwrap_or_clone(fields)
                    .into_iter()
                    .map(|(name, value)| Ok::<_, SourceError>((name, inside(value, path)?)))
                    .collect::<Result<Vec<_>, _>>()?,
                map,
            ),
            Type::Struct(identity, arguments) => {
                Type::Struct(identity, inside_all(arguments, path)?)
            }
            Type::Union(members) => Type::union(
                members
                    .into_iter()
                    .map(|member| {
                        expand_alias_body(member, aliases, environment, path, guarded, span)
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            other => other,
        })
    })
}

/// A use of the module's alias `name` with `arguments` inside an alias body:
/// a recursion variable when `name` is being expanded already, which must be
/// contractive and regular, and otherwise its expansion.
fn alias_reference(
    name: &str,
    arguments: &[Type],
    aliases: &AliasDeclarations<'_>,
    environment: &Environment,
    path: &mut Vec<AliasExpansion>,
    guarded: bool,
    span: &SourceSpan,
) -> Result<Type, SourceError> {
    let Some(index) = path.iter().position(|expansion| expansion.name == name) else {
        return expand_alias(name, arguments, aliases, environment, path, guarded);
    };
    // The cycle back to `name` is contractive when any reference on it is
    // guarded: `type Stmt = Block|...` with `type Block = {body: list<Stmt>}`
    // passes through a list, though `Stmt` names `Block` directly.
    if !guarded
        && !path[index + 1..]
            .iter()
            .any(|expansion| expansion.entered_guarded)
    {
        let mut chain = path[index..]
            .iter()
            .map(|expansion| expansion.name.clone())
            .collect::<Vec<_>>();
        chain.push(name.into());
        return Err(SourceError::semantic(
            SourceErrorCode::RecursiveTypeAlias,
            format!(
                "recursive type alias: {}; a reference back to an alias must be inside \
                 `list`, `map`, `task`, `chan`, a tuple, or a function type",
                chain.join(" -> ")
            ),
            span.clone(),
        ));
    }
    if path[index].arguments != arguments {
        return Err(SourceError::semantic(
            SourceErrorCode::RecursiveTypeAlias,
            format!(
                "recursive type alias `{name}` must refer to itself with the same type \
                 arguments it was given"
            ),
            span.clone(),
        ));
    }
    path[index].recursive = true;
    Ok(Type::RecursionVar(name.into()))
}

fn function_type(
    type_parameters: &[String],
    parameters: &[Parameter],
    result: Option<&TypeAnnotation>,
    span: &SourceSpan,
    environment: &Environment,
    inferred_parameters: Option<&HashMap<String, Type>>,
) -> Result<CallableSignature, SourceError> {
    Ok(CallableSignature {
        generic_arity: type_parameters.len(),
        type_parameter_names: type_parameters.to_vec(),
        parameters: parameters
            .iter()
            .map(|parameter| {
                Ok(CallableParameter {
                    label: (!parameter.discard).then(|| parameter.name.clone()),
                    value_type: parameter
                        .annotation
                        .as_ref()
                        .map(|annotation| {
                            resolve_static_annotation(
                                annotation,
                                type_parameters,
                                span,
                                environment,
                            )
                        })
                        .transpose()?
                        .or_else(|| {
                            (!parameter.discard && !parameter.variadic)
                                .then(|| {
                                    inferred_parameters
                                        .and_then(|parameters| parameters.get(&parameter.name))
                                        .cloned()
                                })
                                .flatten()
                        })
                        .unwrap_or_else(Type::universal),
                    has_default: parameter.default.is_some(),
                    variadic: parameter.variadic,
                    inferred: parameter.annotation.is_none()
                        && inferred_parameters
                            .is_some_and(|parameters| parameters.contains_key(&parameter.name)),
                })
            })
            .collect::<Result<Vec<_>, SourceError>>()?,
        result: result
            .map(|annotation| {
                resolve_static_annotation(annotation, type_parameters, span, environment)
            })
            .transpose()?
            .unwrap_or(Type::Unknown),
        inferred_alternatives: Vec::new(),
        result_unproven: None,
        parametric: false,
        bounds: Vec::new(),
    })
}

/// A function's type parameters' bounds, `T:{x: num}`, resolved: each a
/// record type, written out or named by an alias, that mentions none of the
/// function's type parameters.
fn resolve_type_bounds(
    bounds: &[Option<TypeAnnotation>],
    span: &SourceSpan,
    environment: &Environment,
) -> Result<Vec<Option<Type>>, SourceError> {
    bounds
        .iter()
        .map(|bound| {
            bound
                .as_ref()
                .map(|annotation| {
                    let bound = resolve_static_annotation(annotation, &[], span, environment)?;
                    if matches!(bound.unfolded(), Type::Record { map: false, .. }) {
                        Ok(bound)
                    } else {
                        Err(SourceError::semantic(
                            SourceErrorCode::TypeMismatch,
                            format!("a type parameter's bound must be a record type, not {bound}"),
                            span.clone(),
                        ))
                    }
                })
                .transpose()
        })
        .collect()
}

/// The type parameters a function literal's annotations name: its own, or,
/// when it declares none, those of the function it is written in, whose
/// parameters are fixed types inside that function's body.
fn scoped_type_parameters<'a>(own: &'a [String], enclosing: &'a [String]) -> &'a [String] {
    if own.is_empty() { enclosing } else { own }
}

fn callable_signature(
    expression: &Expr,
    span: &SourceSpan,
    environment: &Environment,
    enclosing: &[String],
) -> Result<Option<CallableSignature>, SourceError> {
    let ExprKind::Function {
        type_parameters: own,
        type_bounds,
        parameters,
        return_annotation,
        body,
    } = &expression.kind
    else {
        return Ok(None);
    };
    let type_parameters = scoped_type_parameters(own, enclosing);
    let constraints = parameter_constraints(parameters, body, environment)?;
    let inferred_alternatives = inferred_overload_alternatives(parameters, body, &constraints)?;
    let mut inferred_parameters = solved_parameter_types(&constraints);
    let expected = apply_expected_parameters(
        parameters,
        &mut inferred_parameters,
        &expression.span,
        environment,
    );
    let mut signature = function_type(
        type_parameters,
        parameters,
        return_annotation.as_ref(),
        span,
        environment,
        Some(&inferred_parameters),
    )?;
    // The enclosing function's parameters are fixed here, not its own.
    signature.generic_arity = own.len();
    signature.bounds = resolve_type_bounds(type_bounds, span, environment)?;
    if !expected {
        signature.inferred_alternatives = inferred_alternatives;
    }
    Ok(Some(signature))
}

/// Gives each unannotated parameter of the function literal at `span` the
/// type expected of it, where it is an argument or an annotated binding's
/// value, over what its body implies. Whether any was given.
fn apply_expected_parameters(
    parameters: &[Parameter],
    inferred: &mut HashMap<String, Type>,
    span: &SourceSpan,
    environment: &Environment,
) -> bool {
    let Some(expected) = environment.expected_parameters(span) else {
        return false;
    };
    let mut applied = false;
    for (parameter, expected) in parameters.iter().zip(expected) {
        if parameter.annotation.is_none()
            && !parameter.discard
            && !parameter.variadic
            && !is_dynamic_operation_type(&expected)
        {
            inferred.insert(parameter.name.clone(), expected);
            applied = true;
        }
    }
    applied
}

fn check_function_body(
    span: &SourceSpan,
    parameters: &[Parameter],
    signature: &CallableSignature,
    return_annotation: Option<&TypeAnnotation>,
    body: &Expr,
    environment: &Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    // Diagnostics in the body name its type parameters as written, and its
    // own parameters' bounds say what their values have.
    super::semantic::with_type_parameter_names(type_parameters, || {
        super::semantic::with_type_parameter_bounds(
            signature.generic_arity > 0,
            &signature.bounds,
            || {
                check_function_body_in_scope(
                    span,
                    parameters,
                    signature,
                    return_annotation,
                    body,
                    environment,
                    type_parameters,
                )
            },
        )
    })
}

/// `value_type`, a parameter's, as its entry check tests it: a type
/// parameter is erased, but a bounded one is checked as its bound.
fn with_bounds_checked(value_type: &Type, bounds: &[Option<Type>]) -> Type {
    let bounds = bounds
        .iter()
        .enumerate()
        .filter_map(|(index, bound)| bound.clone().map(|bound| (index, bound)))
        .collect::<HashMap<_, _>>();
    if bounds.is_empty() {
        value_type.clone()
    } else {
        super::semantic::substitute(value_type, &bounds)
    }
}

fn check_function_body_in_scope(
    span: &SourceSpan,
    parameters: &[Parameter],
    signature: &CallableSignature,
    return_annotation: Option<&TypeAnnotation>,
    body: &Expr,
    environment: &Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    super::stack::grow(|| {
        let mut scoped = environment.clone();
        scoped.forget_mutable_facts();
        scoped.enter_scope();
        // A body that is a `match` without a subject matches the arguments,
        // a tuple of the parameters' types as the body sees them.
        let mut arguments = Vec::new();
        let mut parameter_checks = vec![None; parameters.len()];
        for (index, (parameter, signature_parameter)) in
            parameters.iter().zip(&signature.parameters).enumerate()
        {
            let parameter_type = &signature_parameter.value_type;
            if parameter.discard {
                arguments.push(Type::Unknown);
            }
            if !parameter.discard {
                // An unannotated parameter whose body supplies no type accepts
                // `any|nil`, but inside the body that is the checker's uncertainty,
                // not a declared type: it stays dynamic, so a result derived from
                // it, such as an accumulator returned by a recursive helper, does
                // not fail a caller's annotation.
                let inferred_nothing =
                    parameter.annotation.is_none() && *parameter_type == Type::universal();
                let element_type = if inferred_nothing {
                    Type::Unknown
                } else {
                    parameter_type.clone()
                };
                let binding_type = if parameter.variadic {
                    Type::List(Some(Box::new(element_type)))
                } else {
                    element_type
                };
                arguments.push(binding_type.clone());
                // The body relies on the type it sees a parameter with, so the
                // function checks its argument on entry: any caller may call
                // it. A type from a body-derived overload alternative is one
                // of several, which the body is checked against in turn.
                if parameter.annotation.is_some() || signature.inferred_alternatives.is_empty() {
                    let checked = with_bounds_checked(&binding_type, &signature.bounds);
                    scoped.record_boundary_check(
                        span,
                        &Type::Unknown,
                        &checked,
                        CheckPlace::Parameter {
                            name: parameter.name.clone(),
                            index,
                            inferred: parameter.annotation.is_none(),
                        },
                    );
                    parameter_checks[index] = Some((
                        parameter.name.clone(),
                        checked,
                        parameter.annotation.is_none(),
                    ));
                }
                let mut binding = SemanticBinding::value(binding_type);
                binding.key_of = environment.key_parameter(span, index).map(Rc::new);
                scoped.declare(parameter.name.clone(), binding);
            }
            if let Some(default) = &parameter.default {
                let actual = check_expression(default, &mut scoped, type_parameters)?;
                require(parameter_type, &actual, &default.span)?;
            }
        }
        let expected = return_annotation
            .map(|annotation| {
                resolve_static_annotation(annotation, type_parameters, &body.span, environment)
            })
            .transpose()?;
        scoped.enter_function(expected.clone(), parameter_checks);
        // What the result is expected to be reaches the calls and literals
        // that make it before they are checked.
        if let Some(wanted) = expected
            .clone()
            .or_else(|| environment.expected_literal_result(span))
        {
            expect_down(result_expression(body), &wanted, &scoped);
        }
        // A generic function's calls through its function-typed parameters
        // are watched: passing them only what they take, and never letting
        // them escape, makes it parametric.
        let through = watched_parameters(parameters, signature, type_parameters);
        scoped.watch_function_parameters(
            through
                .iter()
                .map(|(name, _, types)| (name.clone(), types.clone()))
                .collect(),
        );
        if let ExprKind::Match { subject: None, .. } = &body.kind {
            scoped.record_implicit_subject(body.span.clone(), Type::Tuple(arguments));
        }
        let completed = check_expression_with_flow(body, &mut scoped, type_parameters)?.value_type;
        if let Some(expected) = &expected {
            check_declared_result(span, body, expected, &completed, &scoped)?;
        }
        // A literal given where its result is known, as `map(ks, fn(k) {
        // [k, rows] })` for a `list<[str, list<str>]>`, gives it.
        let completed = match (&expected, environment.expected_literal_result(span)) {
            (None, Some(wanted)) => {
                as_expected_tuple(&wanted, result_expression(body), completed, &scoped)
            }
            _ => completed,
        };
        if scoped.result_unproven() {
            scoped.record_unproven_result(span.clone());
        }
        if !type_parameters.is_empty() {
            record_parametricity(&scoped, span, body, &through);
        }
        // The function produces its body's value or any `return`'s, which were
        // each checked against `expected` where they occur.
        Ok(Type::union(
            std::iter::once(completed).chain(scoped.returned_types()),
        ))
    })
}

/// Offers to end a body declared to produce `nil` with `nil`. It is a fix
/// when the body's value comes only from assignments, which a reader may not
/// expect to have a value, and otherwise a suggestion, since the declared
/// result may be what is wrong.
fn end_with_nil(error: SourceError, result: &Expr) -> SourceError {
    let edit = SourceEdit {
        range: SourceRange {
            start: result.end,
            end: result.end,
        },
        text: "; nil".into(),
    };
    if produces_only_assigned_values(result) {
        error.with_fix(
            "end the body with `nil`: an assignment's value is the value assigned",
            edit,
        )
    } else {
        error.with_suggestion("end the body with `nil` to produce nothing", edit)
    }
}

/// Whether an expression's value can only be an assignment's value or `nil`.
fn produces_only_assigned_values(expression: &Expr) -> bool {
    super::stack::grow(|| match &expression.kind {
        ExprKind::Assign { .. } | ExprKind::Value(Value::Nil) => true,
        ExprKind::Block(values) => values.last().is_none_or(produces_only_assigned_values),
        ExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            produces_only_assigned_values(then_branch)
                && else_branch
                    .as_deref()
                    .is_none_or(produces_only_assigned_values)
        }
        ExprKind::Match { cases, .. } => cases
            .iter()
            .all(|case| produces_only_assigned_values(&case.value)),
        _ => false,
    })
}

/// The expression whose value a body produces: the last expression of each
/// nested block.
fn result_expression(mut body: &Expr) -> &Expr {
    while let ExprKind::Block(values) = &body.kind
        && let Some(last) = values.last()
    {
        body = last;
    }
    body
}

fn record_exports(
    expression: &Expr,
    environment: &Environment,
    exports: &mut HashMap<String, SemanticBinding>,
    types: &mut HashMap<String, super::environment::TypeMember>,
) {
    match &expression.kind {
        ExprKind::Declare {
            exported: true,
            pattern,
            ..
        } => {
            let mut names = Vec::new();
            pattern_binding_names(pattern, &mut names);
            for name in names {
                if let Some(binding) = environment.lookup(name) {
                    exports.insert(name.clone(), binding.clone());
                }
            }
        }
        ExprKind::Foreign {
            exported: true,
            name,
            ..
        } => {
            if let Some(binding) = environment.lookup(name) {
                exports.insert(name.clone(), binding.clone());
            }
        }
        ExprKind::Resource {
            exported: true,
            name,
            ..
        } => {
            if let Some(identity) = environment.resource_type(name) {
                types.insert(
                    name.clone(),
                    super::environment::TypeMember::Resource(identity),
                );
            }
        }
        ExprKind::Enum {
            exported: true,
            name,
            cases,
            type_parameters,
            payloads,
            ..
        } => {
            if let Some(binding) = environment.lookup(name) {
                exports.insert(name.clone(), binding.clone());
            }
            if let Some(super::environment::TypeMember::Enum { identity, .. }) =
                environment.type_member(name)
            {
                types.insert(
                    name.clone(),
                    super::environment::TypeMember::Enum {
                        identity: identity.clone(),
                        cases: cases.clone(),
                        arity: type_parameters.len(),
                        payloads: payloads.iter().map(|(case, _)| case.clone()).collect(),
                    },
                );
            }
        }
        ExprKind::TypeAlias {
            exported: true,
            name,
            ..
        } => {
            // An alias's `struct<S>` stays unresolved until a use resolves
            // it, but an importer has no binding `S`, so the export carries
            // the schema identity resolved here.
            let member = match environment.type_member(name) {
                Some(super::environment::TypeMember::Alias(value_type)) => {
                    super::semantic::resolve_schema_references(
                        value_type.clone(),
                        &expression.span,
                        environment,
                    )
                    .ok()
                    .map(super::environment::TypeMember::Alias)
                }
                Some(super::environment::TypeMember::GenericAlias { parameters, body }) => {
                    super::semantic::resolve_schema_references(
                        body.clone(),
                        &expression.span,
                        environment,
                    )
                    .ok()
                    .map(|body| super::environment::TypeMember::GenericAlias {
                        parameters: *parameters,
                        body,
                    })
                }
                member => member.cloned(),
            };
            if let Some(member) = member {
                types.insert(name.clone(), member);
            }
        }
        _ => {}
    }
}

fn pattern_binding_names<'a>(pattern: &'a Pattern, names: &mut Vec<&'a String>) {
    super::stack::grow(|| match pattern {
        Pattern::Binding(name) | Pattern::At { name, .. } => names.push(name),
        Pattern::Typed { pattern, .. } => pattern_binding_names(pattern, names),
        Pattern::List { items, .. } => {
            for item in items {
                pattern_binding_names(item, names);
            }
        }
        Pattern::Map { entries, .. } => {
            for (_, value) in entries {
                pattern_binding_names(value, names);
            }
        }
        Pattern::Literal(_)
        | Pattern::Wildcard
        | Pattern::Pinned(_)
        | Pattern::MapAll
        | Pattern::EnumCase { .. } => {}
    });
}

fn check_expression(
    expression: &Expr,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    super::stack::grow(|| {
        // A recursive type shows its structure, so that what inspects an
        // expression's type sees a list or a union rather than the alias.
        let value_type = check_expression_inner(expression, environment, type_parameters)
            .map_err(|error| error.claimed_by(expression))?
            .unfolded();
        environment.record_expression_type(expression.span.clone(), value_type.clone());
        Ok(value_type)
    })
}

#[allow(clippy::too_many_lines)]
fn check_expression_inner(
    expression: &Expr,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    super::stack::grow(|| {
        match &expression.kind {
            ExprKind::Declare {
                pattern,
                annotation,
                value,
                mutable,
                ..
            } => {
                // An annotated function literal takes its parameters' types
                // from the annotation, and an annotated call its result's;
                // a wrong annotation is reported below.
                if let Some(annotation) = annotation
                    && let Ok(expected) = resolve_static_annotation(
                        annotation,
                        type_parameters,
                        &expression.span,
                        environment,
                    )
                {
                    expect_down(value, &expected, environment);
                }
                let callable = if let Pattern::Binding(name) = pattern {
                    callable_signature(value, &expression.span, environment, type_parameters)?
                        .map(|signature| (name.clone(), signature))
                } else {
                    None
                };
                if let Some((name, signature)) = &callable {
                    environment.declare_callable(
                        name.clone(),
                        signature.clone(),
                        &expression.span,
                    )?;
                }
                let actual = check_expression(value, environment, type_parameters)?;
                if let Some((name, signature)) = &callable
                    && let Type::Function(Some(types)) = &actual
                    && let Some(result) = types.first()
                {
                    environment.update_callable_result(
                        name,
                        &signature.identity(),
                        result.clone(),
                        environment.has_unproven_result(&value.span),
                        environment.is_parametric(&value.span),
                    );
                }
                let declared = annotation
                    .as_ref()
                    .map(|annotation| {
                        resolve_static_annotation(
                            annotation,
                            type_parameters,
                            &expression.span,
                            environment,
                        )
                    })
                    .transpose()?;
                if let Some(expected) = &declared {
                    let actual = as_expected_tuple(expected, value, actual.clone(), environment);
                    require(expected, &actual, &expression.span)
                        .map_err(|error| explain_nil_start(error, value, environment))?;
                    environment.record_boundary_check(
                        &expression.span,
                        &actual,
                        expected,
                        CheckPlace::Binding(match pattern {
                            Pattern::Binding(name) => Some(name.clone()),
                            _ => None,
                        }),
                    );
                }
                if callable.is_none() {
                    let mut binding = value_binding(value, &actual, environment, type_parameters)?;
                    if matches!(value.kind, ExprKind::StructSchema(..))
                        && let Pattern::Binding(name) = pattern
                        && let Some(identity) = &mut binding.schema_identity
                    {
                        identity.name.clone_from(name);
                    }
                    // A record type annotation says what each field holds,
                    // which the map literal it was declared from need not:
                    // `var d:D = {m: {}}` holds `D`'s field types, not the
                    // empty literal's.
                    if declared
                        .as_ref()
                        .is_some_and(|declared| matches!(declared.unfolded(), Type::Record { .. }))
                        && matches!(value.kind, ExprKind::Map(_))
                    {
                        binding.members.clear();
                    }
                    if let Some(declared) = declared {
                        binding.value_type = declared;
                    }
                    // A `val` read from a `var` holds its value, not its
                    // place: nothing assigns it.
                    if !*mutable {
                        binding.declared = None;
                        binding.nil_start = None;
                    }
                    if !*mutable && matches!(pattern, Pattern::Binding(_)) {
                        binding.keys_of = keys_source(value, environment).map(Rc::new);
                        // An element of a list of a map's keys is one of them.
                        if let ExprKind::Index { collection, .. } = &value.kind {
                            binding.key_of = keys_source(collection, environment).map(Rc::new);
                        }
                    }
                    // A destructuring declaration's typed bindings name
                    // types, resolved before it binds.
                    check_pattern(pattern, environment, type_parameters)?;
                    // A module's type that is not also a value, as a type
                    // alias, has nothing to destructure when it runs.
                    if binding.module_binding
                        && let Pattern::Map { entries, .. } = pattern
                        && let Some(name) = entries.iter().find_map(|(key, _)| match key {
                            MapPatternKey::String(name)
                                if binding.type_members.contains_key(name)
                                    && !binding.members.contains_key(name) =>
                            {
                                Some(name)
                            }
                            _ => None,
                        })
                    {
                        return Err(SourceError::semantic(
                            SourceErrorCode::UnknownName,
                            format!(
                                "`{name}` is a type of the module, not a value, so it cannot be \
                                 destructured; name it through the module, as `module.{name}`"
                            ),
                            expression.span.clone(),
                        ));
                    }
                    bind_semantic_pattern(pattern, &binding, environment);
                    if *mutable {
                        let declared_here = annotation.is_some();
                        let mut names = Vec::new();
                        pattern_binding_names(pattern, &mut names);
                        for name in names {
                            environment.declare_mutable(name, &expression.span, declared_here);
                        }
                    }
                }
                Ok(actual)
            }
            ExprKind::Foreign {
                name, signature, ..
            } => {
                let mut callable = function_type(
                    &signature.type_parameters,
                    &signature.parameters,
                    signature.return_annotation.as_ref(),
                    &expression.span,
                    environment,
                    None,
                )?;
                // Its result is checked when the host function returns.
                callable.result_unproven = Some(false);
                environment.record_foreign(
                    expression.span.clone(),
                    callable.identity(),
                    super::environment::foreign_resource_signature(&callable),
                );
                let value_type = function_value_type(&callable);
                environment.record_boundary_check(
                    &expression.span,
                    &Type::Unknown,
                    &callable.result,
                    CheckPlace::ForeignResult,
                );
                environment.declare_callable(name.clone(), callable, &expression.span)?;
                if let Some(binding) = environment.lookup_mut(name) {
                    binding.function_kind = super::environment::FunctionKind::Foreign;
                }
                for parameter in &signature.parameters {
                    if let Some(default) = &parameter.default {
                        let actual =
                            check_expression(default, environment, &signature.type_parameters)?;
                        if let Some(annotation) = &parameter.annotation {
                            let expected = resolve_static_annotation(
                                annotation,
                                &signature.type_parameters,
                                &default.span,
                                environment,
                            )?;
                            require(&expected, &actual, &default.span)?;
                        }
                    }
                }
                Ok(value_type)
            }
            ExprKind::Function {
                type_parameters: own_type_parameters,
                type_bounds: own_type_bounds,
                parameters,
                return_annotation,
                body,
            } => {
                let function_type_parameters =
                    scoped_type_parameters(own_type_parameters, type_parameters);
                let constraints = parameter_constraints(parameters, body, environment)?;
                let inferred_alternatives =
                    inferred_overload_alternatives(parameters, body, &constraints)?;
                let mut inferred_parameters = solved_parameter_types(&constraints);
                let expected = apply_expected_parameters(
                    parameters,
                    &mut inferred_parameters,
                    &expression.span,
                    environment,
                );
                let mut signature = function_type(
                    function_type_parameters,
                    parameters,
                    return_annotation.as_ref(),
                    &expression.span,
                    environment,
                    Some(&inferred_parameters),
                )?;
                // The enclosing function's parameters are fixed here, not
                // its own.
                signature.generic_arity = own_type_parameters.len();
                signature.bounds =
                    resolve_type_bounds(own_type_bounds, &expression.span, environment)?;
                if !expected {
                    signature.inferred_alternatives = inferred_alternatives;
                }
                environment.record_function(expression.span.clone(), signature.identity());
                let actual = check_function_body(
                    &expression.span,
                    parameters,
                    &signature,
                    return_annotation.as_ref(),
                    body,
                    environment,
                    function_type_parameters,
                )?;
                signature.result = return_annotation
                    .as_ref()
                    .map(|annotation| {
                        resolve_static_annotation(
                            annotation,
                            function_type_parameters,
                            &body.span,
                            environment,
                        )
                    })
                    .transpose()?
                    .unwrap_or(actual);
                Ok(function_value_type(&signature))
            }
            ExprKind::Call { callee, arguments } => check_call(
                callee,
                arguments,
                expression,
                environment,
                type_parameters,
                None,
            ),
            ExprKind::TypeApply { callee, .. } => {
                check_expression(callee, environment, type_parameters)
            }
            ExprKind::StructSchema(fields, own) => {
                let field_parameters = schema_type_parameters(own, type_parameters);
                for field in fields {
                    // The schema checks what each annotated field is given,
                    // wherever it is constructed or copied: a construction
                    // may not know the schema.
                    if let Some(annotation) = &field.annotation
                        && let Ok(expected) = resolve_static_annotation(
                            annotation,
                            field_parameters,
                            &expression.span,
                            environment,
                        )
                    {
                        environment.record_boundary_check(
                            &expression.span,
                            &Type::Unknown,
                            &expected,
                            CheckPlace::Field(field.name.clone()),
                        );
                    }
                    if let Some(default) = &field.default {
                        let actual = check_expression(default, environment, type_parameters)?;
                        if let Some(annotation) = &field.annotation {
                            let expected = resolve_static_annotation(
                                annotation,
                                field_parameters,
                                &default.span,
                                environment,
                            )?;
                            require(&expected, &actual, &default.span)?;
                        }
                    }
                }
                Ok(Type::Schema)
            }
            ExprKind::Value(value) => Ok(value_type(value)),
            ExprKind::List(values) => {
                let mut elements = Vec::new();
                let mut lost_precision = false;
                // Whether every element's position is known: no spread of a list
                // whose length is not.
                let mut positional = true;
                for value in values {
                    match value {
                        ListElement::Value(value) => {
                            elements.push(check_expression(value, environment, type_parameters)?);
                        }
                        ListElement::Spread(value) => {
                            match check_expression(value, environment, type_parameters)? {
                                Type::Tuple(spread) => elements.extend(spread),
                                Type::List(Some(element)) => {
                                    positional = false;
                                    elements.push(*element);
                                }
                                _ => lost_precision = true,
                            }
                        }
                    }
                }
                // A literal whose elements differ in type is a tuple, so each
                // keeps its own: `[parts, headers][1]` is the map. One whose
                // elements share a type is a list of it.
                let mut distinct = elements.clone();
                distinct.sort_by_key(ToString::to_string);
                distinct.dedup();
                if positional && !lost_precision && distinct.len() > 1 {
                    return Ok(Type::Tuple(elements));
                }
                Ok(Type::List(
                    (!elements.is_empty() && !lost_precision)
                        .then(|| Box::new(Type::union(elements))),
                ))
            }
            ExprKind::Map(entries) => {
                let mut keys = Vec::new();
                let mut values = Vec::new();
                for (key, value) in entries {
                    keys.push(check_expression(key, environment, type_parameters)?);
                    values.push(check_expression(value, environment, type_parameters)?);
                }
                // A literal whose keys are all distinct string constants
                // has a record type, which says what each key holds.
                let mut names = std::collections::HashSet::new();
                let fields = entries
                    .iter()
                    .zip(&values)
                    .map(|((key, _), value)| match &key.kind {
                        ExprKind::Value(Value::Str(name)) if names.insert(name.to_string()) => {
                            Some((name.to_string(), value.clone()))
                        }
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>();
                if let Some(fields) = fields.filter(|fields| !fields.is_empty()) {
                    return Ok(Type::record(fields, true));
                }
                Ok(Type::Map((!entries.is_empty()).then(|| {
                    (Box::new(Type::union(keys)), Box::new(Type::union(values)))
                })))
            }
            ExprKind::Block(values) => {
                infer_nil_starts(values, environment, type_parameters, true);
                let mut scoped = environment.clone();
                scoped.enter_scope();
                predeclare_functions(values, &mut scoped);
                let mut result = Type::Nil;
                for value in values {
                    result = check_expression(value, &mut scoped, type_parameters)?;
                }
                environment.merge_compatible_types(&scoped, &scoped);
                Ok(result)
            }
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                check_expression(condition, environment, type_parameters)?;
                let (then_facts, else_facts) = condition_facts(condition, environment);
                let mut then_environment = environment.clone();
                apply_flow_facts(&mut then_environment, then_facts);
                let left = check_expression(then_branch, &mut then_environment, type_parameters)?;
                let mut else_environment = environment.clone();
                apply_flow_facts(&mut else_environment, else_facts);
                let right = else_branch
                    .as_ref()
                    .map(|branch| check_expression(branch, &mut else_environment, type_parameters))
                    .transpose()?
                    .unwrap_or(Type::Nil);
                environment.merge_compatible_types(&then_environment, &else_environment);
                Ok(join_branches(vec![left, right]))
            }
            ExprKind::Binary {
                left,
                operator,
                right,
            } => {
                let left_type = check_expression(left, environment, type_parameters)?;
                if matches!(operator, Binary::Pipeline) {
                    return match &right.kind {
                        ExprKind::Call { callee, arguments } => check_call(
                            callee,
                            arguments,
                            right,
                            environment,
                            type_parameters,
                            Some(left_type),
                        ),
                        ExprKind::Name(_) | ExprKind::TypeApply { .. } | ExprKind::Index { .. } => {
                            check_call(
                                right,
                                &[],
                                right,
                                environment,
                                type_parameters,
                                Some(left_type),
                            )
                        }
                        // A subjectless `match` matches the value piped to it.
                        ExprKind::Match { subject: None, .. } => {
                            environment.record_implicit_subject(right.span.clone(), left_type);
                            check_expression(right, environment, type_parameters)
                        }
                        _ => check_expression(right, environment, type_parameters),
                    };
                }
                if matches!(operator, Binary::And | Binary::Or) {
                    let mut right_environment = environment.clone();
                    let (then_facts, else_facts) = condition_facts(left, environment);
                    apply_flow_facts(
                        &mut right_environment,
                        if matches!(operator, Binary::And) {
                            then_facts
                        } else {
                            else_facts
                        },
                    );
                    let right = check_expression(right, &mut right_environment, type_parameters)?;
                    return Ok(Type::union([left_type, right]));
                }
                // `value + {field: v, ...}` on a struct or record sets its
                // fields, checked as a struct's copy checks them.
                if matches!(operator, Binary::Add)
                    && is_field_merge_target(&left_type)
                    && right.field_merge_names().is_some()
                    && let ExprKind::Map(entries) = &right.kind
                {
                    let names = right.field_merge_names().unwrap_or_default();
                    let fields = names
                        .iter()
                        .zip(entries)
                        .map(|(name, (key, value))| (name.as_str(), key, value))
                        .collect::<Vec<_>>();
                    return check_field_update(
                        expression,
                        left_type.unfolded(),
                        &fields,
                        true,
                        environment,
                        type_parameters,
                    );
                }
                let right_type = check_expression(right, environment, type_parameters)?;
                // A list literal appended to a list of tuples is the tuple
                // its elements make, as `pairs :+ [x, y]`; a map literal
                // added to a map of tuples has them as its values.
                let (left_type, right_type) = match operator {
                    Binary::Append => {
                        let right_type = match left_type.as_list() {
                            Type::List(Some(element)) => {
                                as_expected_tuple(&element, right, right_type, environment)
                            }
                            _ => right_type,
                        };
                        (left_type, right_type)
                    }
                    Binary::Prepend => {
                        let left_type = match right_type.as_list() {
                            Type::List(Some(element)) => {
                                as_expected_tuple(&element, left, left_type, environment)
                            }
                            _ => left_type,
                        };
                        (left_type, right_type)
                    }
                    // An empty literal after `??` is an empty one of the
                    // kind before it, as `xs ?? []` for a `list<T>|nil`.
                    Binary::Coalesce => {
                        let right_type = match type_subtract(&left_type, &Type::Nil) {
                            Some(present @ Type::List(Some(_))) if matches!(&right.kind, ExprKind::List(items) if items.is_empty()) => {
                                present
                            }
                            Some(present @ Type::Map(Some(_))) if matches!(&right.kind, ExprKind::Map(entries) if entries.is_empty()) => {
                                present
                            }
                            _ => right_type,
                        };
                        (left_type, right_type)
                    }
                    // And a map literal added to a map of tuples.
                    Binary::Add if matches!(left_type, Type::Map(Some(_))) => {
                        let right_type =
                            as_expected_tuple(&left_type, right, right_type, environment);
                        (left_type, right_type)
                    }
                    _ => (left_type, right_type),
                };
                binary_result(*operator, &left_type, &right_type, &expression.span)
            }
            ExprKind::Prefix { operators, value } => {
                let mut result = check_expression(value, environment, type_parameters)?;
                for (operator, span) in operators.iter().rev() {
                    result = prefix_result(*operator, &result, span)?;
                }
                Ok(result)
            }
            ExprKind::Name(name) => Ok(environment
                .lookup(name)
                .map_or(Type::Unknown, |binding| binding.value_type.clone())),
            ExprKind::Assign { name, value } => {
                let actual = check_expression(value, environment, type_parameters)?;
                // A list literal is the tuple the variable's type asks for,
                // as in its declaration: `target = [x, y]` for a
                // `target:[num, num]|nil`.
                let actual = match environment.lookup(name).map(|binding| {
                    binding
                        .declared
                        .as_ref()
                        .unwrap_or(&binding.value_type)
                        .clone()
                }) {
                    Some(expected) => as_expected_tuple(&expected, value, actual, environment),
                    None => actual,
                };
                if environment.in_trial() {
                    environment.log_assignment(name, &value.span, &actual);
                }
                if let Some(binding) = environment
                    .lookup(name)
                    .filter(|binding| !(environment.in_trial() && binding.nil_start.is_some()))
                {
                    let expected = binding.declared.as_ref().unwrap_or(&binding.value_type);
                    environment.record_boundary_check(
                        &expression.span,
                        &actual,
                        expected,
                        CheckPlace::Assignment(name.clone()),
                    );
                    require(expected, &actual, &value.span).map_err(|error| {
                        let error = error.with_extent(value);
                        if binding
                            .nil_start
                            .as_ref()
                            .is_some_and(|start| !start.assignments.is_empty())
                        {
                            explain_nil_start_assignment(error, name, binding, &actual)
                        } else {
                            let error = explain_nil_start(error, value, environment);
                            if binding.nil_start.is_none() {
                                explain_possible_nil(error, name, value, expected, &actual)
                            } else {
                                error
                            }
                        }
                    })?;
                }
                if let Some(binding) = environment.lookup_mut(name) {
                    binding.callables.clear();
                    // A value not proven to be of the declared type is checked
                    // as it is assigned, and so is of it from then on.
                    let checked = binding
                        .declared
                        .as_ref()
                        .filter(|declared| !actual.is_proven_assignable_to(declared))
                        .cloned();
                    if let Some(declared) = checked {
                        binding.value_type = declared;
                    } else if !matches!(actual, Type::Unknown) {
                        binding.value_type = actual.clone();
                    }
                }
                Ok(actual)
            }
            ExprKind::Return { value } => {
                let actual = check_expression(value, environment, type_parameters)?;
                if let Some(expected) = environment.expected_return() {
                    let actual = as_expected_tuple(&expected, value, actual.clone(), environment);
                    require(&expected, &actual, &value.span).map_err(|error| {
                        explain_nil_start(error.with_extent(value), value, environment)
                    })?;
                    environment.record_boundary_check(
                        &expression.span,
                        &actual,
                        &expected,
                        CheckPlace::Result,
                    );
                    note_generic_result(environment, &actual, &expected);
                }
                environment.record_return(actual);
                // It leaves the function, so where it is written it gives
                // nothing, as `throw` does; the function's result has it.
                Ok(Type::Never)
            }
            ExprKind::Throw { value } => {
                check_expression(value, environment, type_parameters)?;
                Ok(Type::Never)
            }
            ExprKind::Defer {
                value,
                mode,
                error_name,
            } => {
                // What an `onerror` handler catches may be anything thrown,
                // so its binding is of any type, narrowed where it is used.
                let handled = if let Some(name) = error_name {
                    let mut scoped = environment.clone();
                    scoped.enter_scope();
                    // Until strict typing is the only typing, it is unknown.
                    let caught = if super::semantic::strict_typing() {
                        Type::universal()
                    } else {
                        Type::Unknown
                    };
                    scoped.declare(name.clone(), SemanticBinding::value(caught));
                    scoped.enter_handler(name);
                    let handled = check_expression(value, &mut scoped, type_parameters)?;
                    environment.merge_compatible_types(&scoped, &scoped);
                    handled
                } else {
                    check_expression(value, environment, type_parameters)?
                };
                // An error handler that completes normally recovers, and its
                // value becomes the enclosing function's result.
                if matches!(mode, DeferMode::Error) {
                    if let Some(expected) = environment.expected_return() {
                        require(&expected, &handled, &value.span)
                            .map_err(|error| error.with_extent(value))?;
                        environment.record_boundary_check(
                            &expression.span,
                            &handled,
                            &expected,
                            CheckPlace::Result,
                        );
                        note_generic_result(environment, &handled, &expected);
                    }
                    environment.record_return(handled);
                }
                Ok(Type::Nil)
            }
            ExprKind::Spawn { body: value, fork } => {
                let result = check_expression(value, environment, type_parameters)?;
                if *fork && certainly_unsendable(&result) {
                    return Err(SourceError::semantic(
                        SourceErrorCode::UnsendableValue,
                        format!(
                            "this fork's result is a {result}, which is not sendable: a task handle or native resource stays with the task that made it; return the values it produces instead"
                        ),
                        expression.span.clone(),
                    )
                    .with_extent(expression));
                }
                Ok(Type::Task(Some(Box::new(result.widen_unknown()))))
            }
            ExprKind::Nursery { limit, body } => {
                if let Some(limit) = limit {
                    check_expression(limit, environment, type_parameters)?;
                }
                check_expression(body, environment, type_parameters)
            }
            ExprKind::Recur(arguments) => {
                // A `recur` re-enters past the entry checks, so it checks
                // each argument the checker cannot prove passes its own.
                for (index, argument) in arguments.iter().enumerate() {
                    let actual = check_argument(argument, environment, type_parameters)?;
                    if let CallArgument::Positional(_) = argument
                        && let Some((name, expected, inferred)) = environment.parameter_check(index)
                    {
                        environment.record_boundary_check(
                            &expression.span,
                            &actual,
                            &expected,
                            CheckPlace::Parameter {
                                name,
                                index,
                                inferred,
                            },
                        );
                    }
                }
                Ok(Type::Never)
            }
            ExprKind::Select(cases) => {
                let mut results = Vec::new();
                for case in cases {
                    // The value the case selects with: what a receive takes,
                    // or `nil` once the channel is closed; a task's result;
                    // and `nil` for a send, a timer, or the default.
                    let selected = match &case.kind {
                        SelectCaseKind::Receive(value) => {
                            match check_expression(value, environment, type_parameters)?.unfolded()
                            {
                                Type::Channel(Some(element)) => {
                                    Type::union([element.as_ref().clone(), Type::Nil])
                                }
                                _ => Type::Unknown,
                            }
                        }
                        SelectCaseKind::Await(value) => {
                            match check_expression(value, environment, type_parameters)?.unfolded()
                            {
                                Type::Task(Some(result)) => result.as_ref().clone(),
                                _ => Type::Unknown,
                            }
                        }
                        SelectCaseKind::After(value) => {
                            check_expression(value, environment, type_parameters)?;
                            Type::Nil
                        }
                        SelectCaseKind::Send { channel, value } => {
                            check_expression(channel, environment, type_parameters)?;
                            check_expression(value, environment, type_parameters)?;
                            Type::Nil
                        }
                        SelectCaseKind::Default => Type::Nil,
                    };
                    results.push(match &case.handler {
                        None => selected,
                        Some(handler) => {
                            // A function literal handler takes the selected
                            // value as its parameter.
                            if matches!(handler.kind, ExprKind::Function { .. }) {
                                environment.expect_parameters(handler.span.clone(), vec![selected]);
                            }
                            let handler = check_expression(handler, environment, type_parameters)?;
                            callable_result_type(&handler)
                        }
                    });
                }
                Ok(Type::union(results))
            }
            ExprKind::Match { subject, cases } => {
                let subject_type = subject
                    .as_ref()
                    .map(|subject| check_expression(subject, environment, type_parameters))
                    .transpose()?
                    .or_else(|| environment.implicit_subject(&expression.span))
                    .unwrap_or_else(Type::universal);
                let mut enum_remaining = enum_cases(&subject_type, environment);
                let coverage_enabled =
                    enum_remaining.is_some() || is_closed_coverage_type(&subject_type);
                let mut remaining = coverage_enabled.then_some(subject_type.clone());
                if enum_remaining.is_some() {
                    remaining = None;
                }
                let mut results = Vec::new();
                let mut surviving_subject_types = Vec::new();
                // The patterns of the unguarded cases so far, with the types
                // their cases constrain them to, for structural coverage.
                let mut covering: Vec<coverage::CaseRow> = Vec::new();
                // The type a value can still have on reaching each case, after
                // every earlier unguarded case that matches it whole.
                let mut unmatched = Some(subject_type.clone());
                // For a match over a tag, as `match item.kind`, the binding
                // whose tag it is and the members it may still be.
                let mut tagged = match subject.as_deref().map(|subject| &subject.kind) {
                    Some(ExprKind::Index { collection, index }) => match &collection.kind {
                        ExprKind::Name(name) => environment
                            .lookup(name)
                            .filter(|binding| binding.declared.is_none())
                            .filter(|binding| {
                                matches!(binding.value_type.unfolded(), Type::Union(_))
                            })
                            .map(|binding| {
                                (
                                    name.clone(),
                                    index.as_ref().clone(),
                                    binding.value_type.clone(),
                                )
                            }),
                        _ => None,
                    },
                    _ => None,
                };
                for case in cases {
                    let reaching_type = unmatched.clone().unwrap_or_else(|| subject_type.clone());
                    let mut scoped = environment.clone();
                    scoped.enter_scope();
                    let mut constraints = Vec::new();
                    let mut irrefutable_constraints = Vec::new();
                    for pattern in &case.patterns {
                        let constraint =
                            check_case_pattern(pattern, &mut scoped, type_parameters, &case.span)?
                                .map(|constraint| {
                                    with_subject_arguments(&constraint, &reaching_type)
                                });
                        constraints.push(constraint.clone());
                        if is_irrefutable_pattern(&pattern.pattern) {
                            irrefutable_constraints.push(constraint.clone());
                        } else if let Pattern::Literal(value) = &pattern.pattern
                            && value.kind() == ValueKind::Nil
                        {
                            // `nil` is the only value of its type, so its
                            // literal covers the type whole.
                            irrefutable_constraints.push(Some(Type::Nil));
                        } else if let Some(covered) =
                            pattern_covers(&pattern.pattern, &reaching_type)
                        {
                            // A pattern of a union's tag and bindings covers
                            // the members it may match.
                            irrefutable_constraints.push(Some(covered));
                        } else if let Pattern::Literal(value) = &pattern.pattern
                            && let Some(literal) = literal_type(value)
                            && lists_literal(&reaching_type, &literal)
                        {
                            // So does a string or number of a literal type
                            // the subject lists.
                            irrefutable_constraints.push(Some(literal));
                        }
                        // A kind with nothing said of its contents, as
                        // `l:list`, binds what of the subject is of that kind,
                        // as a `list<Value>` of a `Value`.
                        let bound = match constraint.as_ref() {
                            Some(
                                kind @ (Type::List(None)
                                | Type::Map(None)
                                | Type::Function(None)
                                | Type::Task(None)
                                | Type::Channel(None)),
                            ) => strict_kind(
                                type_intersection(&reaching_type, kind)
                                    .unwrap_or_else(|| kind.clone()),
                            ),
                            Some(constraint) => constraint.clone(),
                            None => reaching_type.clone(),
                        };
                        bind_case_pattern(&pattern.pattern, &bound, &mut scoped);
                    }
                    if case.guard.is_none() {
                        unmatched = case.patterns.iter().zip(&constraints).fold(
                            unmatched,
                            |unmatched, (pattern, constraint)| {
                                let unmatched = unmatched?;
                                match (&pattern.pattern, constraint) {
                                    (pattern, None) if is_irrefutable_pattern(pattern) => None,
                                    (pattern, Some(constraint))
                                        if is_irrefutable_pattern(pattern) =>
                                    {
                                        type_subtract(&unmatched, constraint)
                                    }
                                    (Pattern::Literal(value), _)
                                        if value.kind() == ValueKind::Nil =>
                                    {
                                        type_subtract(&unmatched, &Type::Nil)
                                    }
                                    (pattern, _)
                                        if pattern_covers(pattern, &unmatched).is_some() =>
                                    {
                                        type_subtract(
                                            &unmatched,
                                            &pattern_covers(pattern, &unmatched).expect("checked"),
                                        )
                                    }
                                    (Pattern::Literal(value), _)
                                        if literal_type(value).is_some_and(|literal| {
                                            lists_literal(&unmatched, &literal)
                                        }) =>
                                    {
                                        type_subtract(
                                            &unmatched,
                                            &literal_type(value).expect("checked"),
                                        )
                                    }
                                    _ => Some(unmatched),
                                }
                            },
                        );
                    }
                    // A case of string or number literals narrows the tag's
                    // binding to the members whose tag it may be; any other
                    // case, to those no earlier case matched.
                    if let Some((name, index, remaining_members)) = &mut tagged {
                        let texts = case
                            .patterns
                            .iter()
                            .map(|pattern| match &pattern.pattern {
                                Pattern::Literal(value) => literal_type(value),
                                _ => None,
                            })
                            .collect::<Option<Vec<_>>>();
                        let narrowed = match &texts {
                            Some(texts) => tag_split(remaining_members, index, texts),
                            None => Some((remaining_members.clone(), remaining_members.clone())),
                        };
                        if let Some((matched, rest)) = narrowed {
                            apply_flow_facts(
                                &mut scoped,
                                vec![FlowFact::Binding(name.clone(), matched)],
                            );
                            if case.guard.is_none() && texts.is_some() {
                                *remaining_members = rest;
                            }
                        }
                    }
                    let mut case_subject_type = None;
                    if let Some(Expr {
                        kind: ExprKind::Name(name),
                        ..
                    }) = subject.as_deref()
                    {
                        let narrowed = case
                            .patterns
                            .iter()
                            .zip(&constraints)
                            .filter_map(|(pattern, constraint)| {
                                constraint.clone().or_else(|| match &pattern.pattern {
                                    Pattern::Literal(value) => Some(value_type(value)),
                                    Pattern::Wildcard
                                    | Pattern::Binding(_)
                                    | Pattern::At { .. }
                                    | Pattern::Typed { .. }
                                    | Pattern::List { .. }
                                    | Pattern::Map { .. }
                                    | Pattern::Pinned(_)
                                    | Pattern::MapAll
                                    | Pattern::EnumCase { .. } => None,
                                })
                            })
                            .collect::<Vec<_>>();
                        if !narrowed.is_empty() {
                            let narrowed = Type::union(narrowed);
                            apply_flow_facts(
                                &mut scoped,
                                vec![FlowFact::Binding(name.clone(), narrowed.clone())],
                            );
                            case_subject_type = Some(narrowed);
                        } else if reaching_type != subject_type
                            && case
                                .patterns
                                .iter()
                                .any(|pattern| is_irrefutable_pattern(&pattern.pattern))
                        {
                            apply_flow_facts(
                                &mut scoped,
                                vec![FlowFact::Binding(name.clone(), reaching_type.clone())],
                            );
                            case_subject_type = Some(reaching_type.clone());
                        }
                    }
                    environment.record_match_constraints(
                        case.span.clone(),
                        constraints
                            .iter()
                            .map(|constraint| {
                                constraint
                                    .as_ref()
                                    .map(|constraint| runtime_constraint(constraint, environment))
                            })
                            .collect(),
                    );
                    if let Some(remaining_cases) = &mut enum_remaining {
                        if remaining_cases.is_empty() {
                            return Err(SourceError::semantic(
                                SourceErrorCode::UnreachableMatchCase,
                                "match case is unreachable",
                                case.span.clone(),
                            )
                            .unreachable_case(case));
                        }
                        let mut covered = Vec::new();
                        // Payload cases a refutable pattern may match, but
                        // does not cover, as `{value: 0}: Result.Ok`.
                        let mut reachable = Vec::new();
                        for (pattern, constraint) in case.patterns.iter().zip(&constraints) {
                            let payload_schema = constraint
                                .as_ref()
                                .filter(|constraint| {
                                    matches!(constraint, Type::Struct(Some(schema), _) if schema.case_enum().is_some())
                                })
                                .and_then(|constraint| known_struct_schema(constraint, environment));
                            match &pattern.pattern {
                                Pattern::EnumCase {
                                    path,
                                    case: case_name,
                                } => covered.push(enum_case(
                                    path,
                                    case_name,
                                    environment,
                                    &case.span,
                                )?),
                                pattern if payload_schema.is_some() => {
                                    let cases = enum_cases_for_constraint(
                                        constraint.as_ref(),
                                        &subject_type,
                                        environment,
                                    );
                                    if payload_schema
                                        .as_ref()
                                        .is_some_and(|schema| covers_struct(pattern, schema))
                                    {
                                        covered.extend(cases);
                                    } else {
                                        reachable.extend(cases);
                                    }
                                }
                                pattern if is_irrefutable_pattern(pattern) => {
                                    covered.extend(enum_cases_for_constraint(
                                        constraint.as_ref(),
                                        &subject_type,
                                        environment,
                                    ));
                                }
                                _ => {}
                            }
                        }
                        covered.sort_by(|left, right| left.1.cmp(&right.1));
                        covered.dedup();
                        let matching = covered
                            .iter()
                            .filter(|candidate| remaining_cases.contains(candidate))
                            .cloned()
                            .collect::<Vec<_>>();
                        if matching.is_empty()
                            && !reachable
                                .iter()
                                .any(|candidate| remaining_cases.contains(candidate))
                        {
                            return Err(SourceError::semantic(
                                SourceErrorCode::UnreachableMatchCase,
                                "match case cannot match remaining enum cases",
                                case.span.clone(),
                            )
                            .unreachable_case(case));
                        }
                        if case.guard.is_none() {
                            remaining_cases.retain(|candidate| !matching.contains(candidate));
                        }
                    }
                    if enum_remaining.is_none() && coverage_enabled && remaining.is_none() {
                        return Err(SourceError::semantic(
                            SourceErrorCode::UnreachableMatchCase,
                            "match case is unreachable",
                            case.span.clone(),
                        )
                        .unreachable_case(case));
                    }
                    if let Some(current) = &remaining {
                        if constraints.iter().all(Option::is_some)
                            && constraints.iter().all(|constraint| {
                                type_intersection(
                                    current,
                                    constraint.as_ref().expect("checked above"),
                                )
                                .is_none()
                            })
                        {
                            return Err(SourceError::semantic(
                                SourceErrorCode::UnreachableMatchCase,
                                format!("match case cannot match remaining type {current}"),
                                case.span.clone(),
                            )
                            .unreachable_case(case));
                        }
                        if case.guard.is_none() && !irrefutable_constraints.is_empty() {
                            let coverage = if irrefutable_constraints.iter().any(Option::is_none) {
                                current.clone()
                            } else {
                                Type::union(irrefutable_constraints.into_iter().flatten())
                            };
                            if type_intersection(current, &coverage).is_none() {
                                return Err(SourceError::semantic(
                                    SourceErrorCode::UnreachableMatchCase,
                                    "match case is unreachable",
                                    case.span.clone(),
                                )
                                .unreachable_case(case));
                            }
                            remaining = type_subtract(current, &coverage);
                        }
                    }
                    // A case whose every pattern earlier cases already
                    // cover, as a `[_, ...]` after `[]` and `[h, ...t]`.
                    let rows = case
                        .patterns
                        .iter()
                        .zip(&constraints)
                        .map(|(pattern, constraint)| coverage::CaseRow {
                            constraint: constraint.clone(),
                            pattern: &pattern.pattern,
                        })
                        .collect::<Vec<_>>();
                    if !covering.is_empty()
                        && rows.iter().all(|row| {
                            !coverage::reachable(&subject_type, &covering, row, environment)
                        })
                    {
                        return Err(SourceError::semantic(
                            SourceErrorCode::UnreachableMatchCase,
                            "match case is unreachable: earlier cases match every value it does",
                            case.span.clone(),
                        )
                        .unreachable_case(case));
                    }
                    if case.guard.is_none() {
                        covering.extend(rows);
                    }
                    if let Some(guard) = &case.guard {
                        check_expression(guard, &mut scoped, type_parameters)?;
                        {
                            let (facts, _) = condition_facts(guard, &scoped);
                            apply_flow_facts(&mut scoped, facts);
                        }
                    }
                    let checked =
                        check_expression_with_flow(&case.value, &mut scoped, type_parameters)?;
                    // A case that falls through leaves the subject with the type
                    // it narrowed it to, or, narrowing nothing, the type that
                    // reached it.
                    if checked.continuation == Continuation::FallsThrough && case.guard.is_none() {
                        surviving_subject_types.push(case_subject_type.unwrap_or(reaching_type));
                    }
                    results.push(checked.value_type);
                }
                // Every match covers every value of its subject
                // (docs/decisions/2026-12-04-exhaustive-matches.md): by the
                // types its cases take whole, or by their structure.
                let covered_by_type = if coverage_enabled {
                    remaining.is_none()
                } else {
                    unmatched
                        .as_ref()
                        .is_none_or(|rest| matches!(rest, Type::Never))
                };
                // A subject of unknown type, or with unknown parts, as the
                // arguments of a function whose parameters have no types, is
                // gradual code, checked once it has types; under strict
                // typing every subject has them.
                let unchecked = subject_type.contains_part(&|part| matches!(part, Type::Unknown));
                if !covered_by_type
                    && !unchecked
                    && !coverage::exhaustive(
                        &literal_subject(subject.as_deref(), environment)
                            .unwrap_or_else(|| subject_type.clone()),
                        &covering,
                        environment,
                    )
                {
                    // In an `onerror` handler, a match over what it caught
                    // rethrows what it does not handle, rather than
                    // recovering from it with `nil`.
                    let rethrown = environment
                        .caught()
                        .filter(|caught| subject_root(subject.as_deref()) == Some(*caught));
                    let rest = match rethrown {
                        Some(caught) => format!(
                            "`_ => throw {caught}` to rethrow the errors this handler does not \
                             handle"
                        ),
                        None => "`_ => nil` to give `nil` for the rest".into(),
                    };
                    let message = match remaining.filter(|_| coverage_enabled) {
                        Some(remaining) => format!("non-exhaustive match; missing {remaining}"),
                        None => format!(
                            "non-exhaustive match: no case matches some values of {}; add cases \
                             for them, or {rest}",
                            subject_type.widen_literals()
                        ),
                    };
                    return Err(non_exhaustive(message, expression, cases, rethrown));
                }
                if let Some(remaining) = enum_remaining
                    && !remaining.is_empty()
                {
                    let missing = remaining
                        .iter()
                        .map(|(identity, case)| format!("{}.{}", identity.name, case))
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(SourceError::semantic(
                        SourceErrorCode::NonExhaustiveMatch,
                        format!("non-exhaustive match; missing {missing}"),
                        expression.span.clone(),
                    )
                    .with_extent(expression));
                }
                if let Some(Expr {
                    kind: ExprKind::Name(name),
                    ..
                }) = subject.as_deref()
                    && !surviving_subject_types.is_empty()
                {
                    apply_flow_facts(
                        environment,
                        vec![FlowFact::Binding(
                            name.clone(),
                            Type::union(surviving_subject_types),
                        )],
                    );
                }
                Ok(
                    if results
                        .iter()
                        .all(|value_type| matches!(value_type, Type::Never))
                    {
                        Type::Never
                    } else {
                        join_branches(results)
                    },
                )
            }
            ExprKind::StructInit { schema, fields } => {
                let schema_type = check_expression(schema, environment, type_parameters)?;
                require_operation_operand(&Type::Schema, &schema_type, &expression.span)?;
                let schema_binding = expression_binding(schema, environment)
                    .filter(|binding| binding.value_type == Type::Schema);
                let mut provided = std::collections::HashSet::new();
                // A generic schema's type arguments are inferred from the
                // fields given.
                let generic = schema_binding
                    .as_ref()
                    .is_some_and(|schema| schema.schema_arity > 0);
                let mut substitutions = HashMap::new();
                for (name, value) in fields {
                    if !provided.insert(name) {
                        return Err(SourceError::semantic(
                            SourceErrorCode::DuplicateName,
                            format!("duplicate struct field `{name}`"),
                            value.span.clone(),
                        )
                        .with_extent(value));
                    }
                    let actual = check_expression(value, environment, type_parameters)?;
                    if let Some(schema) = &schema_binding {
                        let expected = schema.members.get(name).ok_or_else(|| {
                            SourceError::semantic(
                                SourceErrorCode::UnknownMember,
                                format!("struct schema has no field `{name}`"),
                                value.span.clone(),
                            )
                            .with_extent(value)
                        })?;
                        if generic {
                            infer(
                                &expected.value_type,
                                &actual,
                                &mut substitutions,
                                &value.span,
                            )
                        } else {
                            require(&expected.value_type, &actual, &value.span)
                        }
                        .map_err(|error| explain_nil_start(error, value, environment))?;
                        environment.record_boundary_check(
                            &expression.span,
                            &actual,
                            &expected.value_type,
                            CheckPlace::Field(name.clone()),
                        );
                    }
                }
                if let Some(schema) = &schema_binding
                    && let Some(name) = schema
                        .required_fields
                        .iter()
                        .find(|name| !provided.contains(*name))
                {
                    return Err(SourceError::semantic(
                        SourceErrorCode::MissingField,
                        format!("missing required struct field `{name}`"),
                        expression.span.clone(),
                    )
                    .with_extent(expression));
                }
                // A schema reached through a module, as in `shapes.Point {...}`,
                // has its identity on the member's binding.
                let arguments = schema_binding.as_ref().map_or_else(Vec::new, |schema| {
                    (0..schema.schema_arity)
                        .map(|index| substitutions.get(&index).cloned().unwrap_or(Type::Unknown))
                        .collect()
                });
                Ok(schema_binding
                    .and_then(|binding| binding.schema_identity)
                    .or_else(|| known_schema_identity(schema, environment))
                    .map_or(Type::Struct(None, Vec::new()), |identity| {
                        Type::Struct(Some(identity), arguments)
                    }))
            }
            ExprKind::StructCopy { value, fields } => {
                let result = check_expression(value, environment, type_parameters)?;
                let fields = fields
                    .iter()
                    .map(|(name, replacement)| (name.as_str(), replacement, replacement))
                    .collect::<Vec<_>>();
                check_field_update(
                    expression,
                    result,
                    &fields,
                    false,
                    environment,
                    type_parameters,
                )
            }
            ExprKind::Index { collection, index } => {
                let collection_expression = collection;
                // A statically imported module's exports are known, so one
                // it does not have is an error here, not `nil` when it runs.
                if let ExprKind::Name(module) = &collection_expression.kind
                    && let ExprKind::Value(Value::Str(member)) = &index.kind
                    && let Some(binding) = environment.lookup(module)
                    && binding.module_binding
                    && !binding.members.contains_key(member.as_ref())
                {
                    return Err(SourceError::semantic(
                        SourceErrorCode::UnknownName,
                        format!("module `{module}` has no export `{member}`"),
                        expression.span.clone(),
                    )
                    .with_extent(expression));
                }
                let collection = check_expression(collection, environment, type_parameters)?;
                let index_type = check_expression(index, environment, type_parameters)?;
                // A bounded type parameter's value has the fields its bound
                // lists, and only those are known of it.
                if let Type::Generic(parameter) = &collection
                    && let Some(bound) = super::semantic::type_parameter_bound(*parameter)
                {
                    return match &index.kind {
                        ExprKind::Value(Value::Str(name))
                            if let Some(field) = bound.unfolded().record_field(name) =>
                        {
                            Ok(field.clone())
                        }
                        _ => Err(SourceError::semantic(
                            SourceErrorCode::UnknownMember,
                            format!(
                                "{collection} is known only by its bound {bound}, which lists no such field"
                            ),
                            expression.span.clone(),
                        )
                        .with_extent(expression)),
                    };
                }
                if let Type::Tuple(elements) = &collection
                    && let Some(element) = constant_index(index, elements.len())
                {
                    return Ok(elements[element].clone());
                }
                // So does one into a union of tuples, each long enough: one
                // of their elements there, as a tag `r[0]`.
                if let Type::Union(members) = collection.unfolded()
                    && let Some(elements) = members
                        .iter()
                        .map(|member| match member.unfolded() {
                            Type::Tuple(elements) => {
                                constant_index(index, elements.len()).map(|at| elements[at].clone())
                            }
                            _ => None,
                        })
                        .collect::<Option<Vec<_>>>()
                {
                    return Ok(Type::union(elements));
                }
                let result = index_result(&collection, &index_type, &expression.span)?;
                // One of a map's own keys reads one of its values.
                if let Some(path) = stable_path(collection_expression, environment)
                    && is_key_of(index, &path, environment)
                    && let Type::Map(Some((_, value))) = collection.as_map()
                {
                    return Ok(*value);
                }
                if let Some(schema) = known_struct_schema(&collection, environment)
                    && let ExprKind::Value(Value::Str(name)) = &index.kind
                    && !schema.members.contains_key(name.as_ref())
                {
                    return Err(SourceError::semantic(
                        SourceErrorCode::UnknownMember,
                        format!("struct has no field `{name}`"),
                        expression.span.clone(),
                    )
                    .with_extent(expression));
                }
                if let (ExprKind::Name(name), ExprKind::Value(Value::Str(key))) =
                    (&collection_expression.kind, &index.kind)
                    && let Some(narrowed) = environment
                        .lookup(name)
                        .and_then(|binding| binding.member_facts.get(key.as_ref()))
                {
                    return Ok(narrowed.clone());
                }
                if let ExprKind::Value(Value::Str(name)) = &index.kind
                    && let Some(field) = collection.record_field(name)
                {
                    return Ok(field.clone());
                }
                // A field every member of a union lists is of any of their
                // types for it, as a tag is: a record's or a struct's field,
                // or a string-keyed map's value or `nil`.
                if let ExprKind::Value(Value::Str(name)) = &index.kind
                    && let Type::Union(members) = collection.unfolded()
                    && let Some(fields) = members
                        .iter()
                        .map(|member| match member.unfolded() {
                            Type::Struct(Some(identity), arguments) => {
                                super::semantic::schema_fields(&identity, &arguments)?
                                    .get(name.as_ref())
                                    .cloned()
                            }
                            Type::Map(Some((key, value))) if Type::Str.is_assignable_to(&key) => {
                                Some(Type::union([*value, Type::Nil]))
                            }
                            other => other.record_field(name).cloned(),
                        })
                        .collect::<Option<Vec<_>>>()
                {
                    return Ok(Type::union(fields));
                }
                Ok(expression_binding(expression, environment)
                    .map(|binding| binding.value_type)
                    .or_else(|| known_struct_field_type(&collection, &expression.kind, environment))
                    .unwrap_or(result))
            }
            ExprKind::Slice {
                collection,
                start,
                end,
                step,
            } => {
                let collection = check_expression(collection, environment, type_parameters)?;
                for bound in [start, end, step].into_iter().flatten() {
                    let bound = check_expression(bound, environment, type_parameters)?;
                    require_operation_operand(&Type::Num, &bound, &expression.span)?;
                }
                slice_result(&collection, &expression.span)
            }
            ExprKind::Interpolate(_) => Ok(Type::Str),
            ExprKind::Resource { .. }
            | ExprKind::Enum { .. }
            | ExprKind::TypeAlias { .. }
            | ExprKind::Documentation(_) => Ok(Type::Nil),
            // `???` throws when it runs, as `throw` does, so it gives no
            // value: it stands for code of any type.
            ExprKind::NotImplemented => Ok(Type::Never),
        }
    })
}

/// Check an expression while retaining its source-level continuation outcome.
///
/// The existing type checker remains the authority for an expression's value
/// type. Flow-sensitive constructs progressively use this result to decide
/// which environments can reach their continuation.
/// Declares, as dynamic, each function a block declares by name, as the
/// compiler hoists them, so an earlier function's call to a later one is not
/// checked against an outer binding of that name. Each declaration then
/// replaces its entry with the function's signature.
fn predeclare_functions(values: &[Expr], environment: &mut Environment) {
    predeclare_functions_over(values, environment, false);
}

/// [`predeclare_functions`], and with `over_builtins`, over an implicit
/// builtin of the same name, as a module's interface declares its own
/// `close`. Elsewhere code before the declaration still names the builtin,
/// as `val original = println` before `val println = ...` does.
fn predeclare_functions_over(values: &[Expr], environment: &mut Environment, over_builtins: bool) {
    predeclare_schemas(values, environment);
    for value in values {
        if let ExprKind::Declare {
            pattern: Pattern::Binding(name),
            value: declared,
            ..
        } = &value.kind
            && let ExprKind::Function {
                type_parameters,
                type_bounds,
                parameters,
                return_annotation,
                ..
            } = &declared.kind
            && environment
                .lookup_in_scope(name)
                .is_none_or(|binding| over_builtins && binding.implicit)
        {
            // A function with a declared result is called, before its
            // declaration, as its annotations say: its declaration replaces
            // this, as a declaration replaces an implicit builtin.
            let annotated = return_annotation
                .as_ref()
                .and_then(|annotation| {
                    function_type(
                        type_parameters,
                        parameters,
                        Some(annotation),
                        &declared.span,
                        environment,
                        None,
                    )
                    .ok()
                    .and_then(|mut signature| {
                        signature.bounds =
                            resolve_type_bounds(type_bounds, &declared.span, environment).ok()?;
                        Some(signature)
                    })
                })
                .map(|signature| {
                    let mut binding = SemanticBinding::callable(signature);
                    binding.implicit = true;
                    if parameters
                        .iter()
                        .all(|parameter| parameter.annotation.is_some())
                    {
                        binding.function_kind = super::environment::FunctionKind::Predeclared;
                    }
                    binding
                });
            environment.declare(
                name.clone(),
                annotated.unwrap_or_else(|| SemanticBinding::value(Type::Unknown)),
            );
        }
    }
}

/// Declares each schema a block or module declares by name, by the identity
/// its declaration gives it, before any field annotation or type alias is
/// resolved, so a schema's fields may name it, or a schema declared after
/// it, as `val Pair = struct { left:Tree, right:Tree }` with `type Tree =
/// struct<Leaf>|struct<Pair>`. Its declaration replaces this.
fn predeclare_schemas(values: &[Expr], environment: &mut Environment) {
    for value in values {
        if let ExprKind::Declare {
            pattern: Pattern::Binding(name),
            value: declared,
            ..
        } = &value.kind
            && let ExprKind::StructSchema(_, own) = &declared.kind
            && environment.lookup_in_scope(name).is_none()
        {
            let span = &declared.span;
            let mut binding = SemanticBinding::value(Type::Schema);
            binding.schema_arity = own.len();
            binding.schema_identity = Some(SchemaIdentity::declared(
                format!("{}:{}:{}", span.path, span.line, span.column),
                "<schema>",
            ));
            binding.implicit = true;
            environment.declare(name.clone(), binding);
        }
    }
}

/// Binds a module's imports before its type aliases resolve, so an alias may
/// name an imported module's type, as `{c: region.Counts}`.
fn bind_imports(expressions: &[Expr], environment: &mut Environment) {
    for expression in expressions {
        if let ExprKind::Declare {
            pattern: Pattern::Binding(name),
            value,
            ..
        } = &expression.kind
            && let ExprKind::Call { callee, arguments } = &value.kind
            && matches!(&callee.kind, ExprKind::Name(callee) if callee == "import")
            && let Some(binding) = expression_binding(value, environment)
                .or_else(|| unavailable_import(callee, arguments))
        {
            environment.declare(name.clone(), binding);
        }
    }
}

/// The binding of `import(module)` when `module` has no snapshot, as one
/// that cannot be loaded or does not compile: it has no types, and naming
/// one through it says which module it is and why.
fn unavailable_import(callee: &Expr, arguments: &[CallArgument]) -> Option<SemanticBinding> {
    if !matches!(&callee.kind, ExprKind::Name(callee) if callee == "import") {
        return None;
    }
    let [
        CallArgument::Positional(Expr {
            kind: ExprKind::Value(Value::Str(module)),
            ..
        }),
    ] = arguments
    else {
        return None;
    };
    let mut binding = SemanticBinding::value(Type::Unknown);
    binding.unavailable_module = Some(module.to_string());
    Some(binding)
}

/// Declares each of a module's annotated values and `var`s, but functions,
/// with its annotated type, so a function declared before it reads it as
/// that, as `companyIn` reads the cache `companies`: every value it holds is
/// checked to be one. Its declaration replaces this.
fn predeclare_annotated(values: &[Expr], environment: &mut Environment) {
    for value in values {
        if let ExprKind::Declare {
            mutable,
            pattern: Pattern::Binding(name),
            annotation: Some(annotation),
            value: declared,
            ..
        } = &value.kind
            && !matches!(declared.kind, ExprKind::Function { .. })
            && environment.lookup_in_scope(name).is_none()
            && let Ok(annotated) =
                resolve_static_annotation(annotation, &[], &value.span, environment)
        {
            let mut binding = SemanticBinding::value(annotated.clone());
            binding.implicit = true;
            if *mutable {
                binding.declared = Some(annotated);
            }
            environment.declare(name.clone(), binding);
        }
    }
}

/// Infers the type of each `var` these statements start with `nil` from a
/// trial check of them, which logs every assignment to it, including in
/// nested functions and in later code: its declared type is `nil` with the
/// type of the first one written, which later assignments must then conform
/// to. A trial that fails because of such a `var`, or that finds no
/// assignment or a first one of unknown type, leaves the `var` `any|nil`. Within a trial every such `var` is
/// dynamic and no further trial runs, so nested blocks are checked a bounded
/// number of extra times.
fn infer_nil_starts(
    values: &[Expr],
    environment: &Environment,
    type_parameters: &[String],
    scoped: bool,
) {
    super::stack::grow(|| {
        if environment.in_trial() {
            return;
        }
        let sites = values
            .iter()
            .filter_map(|value| match &value.kind {
                ExprKind::Declare {
                    mutable: true,
                    pattern: Pattern::Binding(name),
                    annotation: None,
                    value: initial,
                    ..
                } if matches!(initial.kind, ExprKind::Value(Value::Nil)) => {
                    Some((value.span.clone(), name.clone()))
                }
                _ => None,
            })
            .collect::<Vec<NilStartSite>>();
        if sites.is_empty() {
            return;
        }
        // Each round seeds every `var` with the first assignment's type the last
        // one found, so an accumulator such as `count = count + 1` is typed once
        // `count` is. The first round is final when every first assignment's
        // type is known, since none then came from a dynamic `var`; a later one
        // when it finds exactly the types it was seeded with. A trial checks no
        // assignment to these vars, so a later assignment of another type is
        // reported by the real check rather than ending the trial.
        let mut seed = HashMap::new();
        for round in 0..MAX_NIL_START_ROUNDS {
            let mut trial = environment.trial(seed.clone());
            if scoped {
                trial.enter_scope();
                predeclare_functions(values, &mut trial);
            }
            // An error in the first round, in which these vars are dynamic, is
            // not theirs, so the assignments checked before it still count.
            let mut failed = false;
            for value in values {
                match check_expression_with_flow(value, &mut trial, type_parameters) {
                    Ok(checked) if checked.continuation == Continuation::Terminates => break,
                    Ok(_) => {}
                    Err(_) if round == 0 => {
                        failed = true;
                        break;
                    }
                    Err(_) => return,
                }
            }
            let mut assignments = trial.trial_assignments();
            let mut next = HashMap::new();
            let mut settled = true;
            for site in &sites {
                let mut found = assignments.remove(site).unwrap_or_default();
                found.truncate(1);
                let known = found
                    .iter()
                    .filter(|(_, value_type)| value_type.clone().widen_unknown() == *value_type)
                    .cloned()
                    .collect::<Vec<_>>();
                let seeded = seed.get(site).map(|types: &Rc<Vec<(SourceSpan, Type)>>| {
                    Type::union(types.iter().map(|(_, value_type)| value_type.clone()))
                });
                let complete = !found.is_empty() && known.len() == found.len();
                let union = Type::union(known.iter().map(|(_, value_type)| value_type.clone()));
                settled &= known.is_empty()
                    || if round == 0 {
                        complete
                    } else {
                        seeded.as_ref() == Some(&union)
                    };
                if !known.is_empty() {
                    next.insert(site.clone(), (complete, known));
                }
            }
            if settled || failed {
                for (site, (complete, known)) in next {
                    if complete {
                        environment.infer_nil_start(site, known);
                    }
                }
                return;
            }
            seed = next
                .into_iter()
                .map(|(site, (_, known))| (site, Rc::new(known)))
                .collect();
        }
    });
}

/// Trial rounds before a `nil`-started `var` whose assignments keep changing
/// its type is left `any|nil`.
const MAX_NIL_START_ROUNDS: usize = 3;

fn check_expression_with_flow(
    expression: &Expr,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<CheckedExpression, SourceError> {
    super::stack::grow(|| {
        if let ExprKind::Block(values) = &expression.kind {
            infer_nil_starts(values, environment, type_parameters, true);
            let mut scoped = environment.clone();
            scoped.enter_scope();
            predeclare_functions(values, &mut scoped);
            let mut result = Type::Nil;
            for value in values {
                let checked = check_expression_with_flow(value, &mut scoped, type_parameters)?;
                result = checked.value_type;
                if checked.continuation == Continuation::Terminates {
                    environment.merge_compatible_types(&scoped, &scoped);
                    return Ok(CheckedExpression::terminates(result));
                }
            }
            environment.merge_compatible_types(&scoped, &scoped);
            return Ok(CheckedExpression::falls_through(result));
        }
        if let ExprKind::If {
            condition,
            then_branch,
            else_branch,
        } = &expression.kind
        {
            check_expression(condition, environment, type_parameters)?;
            let (then_facts, else_facts) = condition_facts(condition, environment);
            let mut then_environment = environment.clone();
            apply_flow_facts(&mut then_environment, then_facts);
            let left =
                check_expression_with_flow(then_branch, &mut then_environment, type_parameters)?;
            let mut else_environment = environment.clone();
            apply_flow_facts(&mut else_environment, else_facts);
            let right = else_branch
                .as_ref()
                .map(|branch| {
                    check_expression_with_flow(branch, &mut else_environment, type_parameters)
                })
                .transpose()?
                .unwrap_or_else(|| CheckedExpression::falls_through(Type::Nil));

            return match (left.continuation, right.continuation) {
                (Continuation::FallsThrough, Continuation::Terminates) => {
                    environment.merge_reachable_types(Some(&then_environment), None);
                    Ok(CheckedExpression::falls_through(left.value_type))
                }
                (Continuation::Terminates, Continuation::FallsThrough) => {
                    environment.merge_reachable_types(None, Some(&else_environment));
                    Ok(CheckedExpression::falls_through(right.value_type))
                }
                (Continuation::FallsThrough, Continuation::FallsThrough) => {
                    environment
                        .merge_reachable_types(Some(&then_environment), Some(&else_environment));
                    Ok(CheckedExpression::falls_through(Type::union([
                        left.value_type,
                        right.value_type,
                    ])))
                }
                (Continuation::Terminates, Continuation::Terminates) => {
                    debug_assert!(!environment.merge_reachable_types(None, None));
                    Ok(CheckedExpression::terminates(Type::union([
                        left.value_type,
                        right.value_type,
                    ])))
                }
            };
        }
        let value_type = check_expression(expression, environment, type_parameters)?;
        Ok(match &expression.kind {
            ExprKind::Return { .. } | ExprKind::Throw { .. } | ExprKind::Recur(_) => {
                CheckedExpression::terminates(value_type)
            }
            // Whatever never completes, as a call to a function that only
            // throws, ends its block as `throw` does, so what it rules out
            // stays ruled out after it.
            _ if matches!(value_type, Type::Never) => CheckedExpression::terminates(value_type),
            _ => CheckedExpression::falls_through(value_type),
        })
    })
}

fn callable_result_type(value_type: &Type) -> Type {
    match value_type {
        Type::Function(Some(signature)) => signature.first().cloned().unwrap_or(Type::Unknown),
        _ => Type::Unknown,
    }
}

fn binary_result(
    operator: Binary,
    left: &Type,
    right: &Type,
    span: &SourceSpan,
) -> Result<Type, SourceError> {
    if matches!(left, Type::Never) || matches!(right, Type::Never) {
        return Ok(Type::Never);
    }
    if matches!(operator, Binary::Coalesce) {
        return Ok(coalesce_result(left, right));
    }
    // A string literal type takes part in operations as the `str` it is.
    let (left, right) = (&left.widen_text(), &right.widen_text());
    match operator {
        Binary::Or | Binary::And | Binary::Equal | Binary::NotEqual => Ok(Type::Bool),
        Binary::Coalesce => Ok(coalesce_result(left, right)),
        Binary::Greater | Binary::GreaterEqual | Binary::Less | Binary::LessEqual => {
            ordering_operands(operator, left, right, span)?;
            Ok(Type::Bool)
        }
        Binary::BitOr | Binary::BitXor | Binary::BitAnd => bitwise_result(left, right, span),
        Binary::Subtract => subtract_result(left, right, span),
        Binary::ShiftLeft | Binary::ShiftRight | Binary::Divide | Binary::Modulo => {
            numeric_operands(left, right, span)?;
            Ok(Type::Num)
        }
        // A tuple takes part in list operations as the list it also is.
        Binary::Append => list_append_result(&left.as_list(), right, span),
        Binary::Prepend => list_append_result(&right.as_list(), left, span),
        Binary::Add => add_result(&left.as_list(), &right.as_list(), span),
        Binary::Multiply => multiply_result(left, right, span),
        Binary::Pipeline => Ok(right.clone()),
    }
}

/// `left ?? right` is `left` without `nil`, or `right` when `left` is `nil`.
/// When `left` can never be `nil`, `right` is never evaluated.
fn coalesce_result(left: &Type, right: &Type) -> Type {
    match type_subtract(left, &Type::Nil) {
        None => right.clone(),
        Some(present) if present == *left && !matches!(left, Type::Unknown) => present,
        Some(present) => Type::union([present, right.clone()]),
    }
}

fn bitwise_result(left: &Type, right: &Type, span: &SourceSpan) -> Result<Type, SourceError> {
    if is_dynamic_operation_type(left) || is_dynamic_operation_type(right) {
        return Ok(Type::Unknown);
    }
    match (left, right) {
        (Type::Num, Type::Num) => Ok(Type::Num),
        (Type::Bytes, Type::Bytes | Type::Num) | (Type::Num, Type::Bytes) => Ok(Type::Bytes),
        _ => invalid_operation("bitwise operator", left, right, span),
    }
}

fn prefix_result(operator: Prefix, value: &Type, span: &SourceSpan) -> Result<Type, SourceError> {
    let value = &value.widen_text();
    if matches!(value, Type::Never) {
        return Ok(Type::Never);
    }
    match operator {
        Prefix::Not => Ok(Type::Bool),
        Prefix::Negate => {
            require_operation_operand(&Type::Num, value, span)?;
            Ok(Type::Num)
        }
        Prefix::BitNot => bit_not_result(value, span),
    }
}

fn bit_not_result(value: &Type, span: &SourceSpan) -> Result<Type, SourceError> {
    if is_dynamic_operation_type(value) {
        return Ok(Type::Unknown);
    }
    match value {
        Type::Num => Ok(Type::Num),
        Type::Bytes => Ok(Type::Bytes),
        _ => Err(SourceError::semantic(
            SourceErrorCode::TypeMismatch,
            format!("operator `~` does not accept {value}"),
            span.clone(),
        )),
    }
}

/// Ordering compares two numbers or two strings.
/// The operand family of a number or string literal, including a negated
/// number.
fn literal_family(expression: &Expr) -> Option<Type> {
    super::stack::grow(|| match &expression.kind {
        ExprKind::Value(Value::Int(_) | Value::Float(_)) => Some(Type::Num),
        ExprKind::Value(Value::Str(_)) | ExprKind::Interpolate(_) => Some(Type::Str),
        ExprKind::Prefix { operators, value }
            if operators
                .iter()
                .all(|(operator, _)| matches!(operator, Prefix::Negate)) =>
        {
            literal_family(value).filter(|family| *family == Type::Num)
        }
        _ => None,
    })
}

/// Ordering compares two numbers or two strings.
fn ordering_operands(
    operator: Binary,
    left: &Type,
    right: &Type,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    if is_dynamic_operation_type(left) || is_dynamic_operation_type(right) {
        return Ok(());
    }
    let both = |family: &Type| left.is_assignable_to(family) && right.is_assignable_to(family);
    if both(&Type::Num) || both(&Type::Str) {
        return Ok(());
    }
    let symbol = match operator {
        Binary::Greater => ">",
        Binary::GreaterEqual => ">=",
        Binary::Less => "<",
        _ => "<=",
    };
    invalid_operation(symbol, left, right, span).map(|_| ())
}

fn numeric_operands(left: &Type, right: &Type, span: &SourceSpan) -> Result<(), SourceError> {
    require_operation_operand(&Type::Num, left, span)?;
    require_operation_operand(&Type::Num, right, span)
}

fn add_result(left: &Type, right: &Type, span: &SourceSpan) -> Result<Type, SourceError> {
    if matches!(left, Type::Str) {
        return Ok(Type::Str);
    }
    if let Some(merged) = record_merge(left, right, span)? {
        return Ok(merged);
    }
    // A struct or record merged with a map whose keys are known only when
    // it runs, as `p + {[k]: v}` or `p + changes`: each key must be a
    // string, and the copy checks that it names a field of the right type.
    if is_field_merge_target(left) {
        if is_dynamic_operation_type(right) {
            return Ok(left.clone());
        }
        return match right.as_map() {
            Type::Map(None) => Ok(left.clone()),
            Type::Map(Some((key, _)))
                if is_dynamic_operation_type(&key)
                    || type_intersection(&key, &Type::Str).is_some() =>
            {
                Ok(left.clone())
            }
            Type::Map(Some((key, _))) => Err(SourceError::semantic(
                SourceErrorCode::TypeMismatch,
                format!(
                    "`+` sets fields of {left} named by the map's keys, which are {key}, \
                     not str"
                ),
                span.clone(),
            )),
            _ => invalid_operation("+", left, right, span),
        };
    }
    // A union of map literals, as `if (located) { {from: 1} } else { {} }`,
    // merges with another literal member by member.
    if let Type::Union(members) = left
        && matches!(right, Type::Record { map: true, .. })
        && members
            .iter()
            .all(|member| matches!(member, Type::Record { map: true, .. }))
    {
        let merged = members
            .iter()
            .map(|member| add_result(member, right, span))
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(Type::union(merged));
    }
    // Merging two map literals gives the right one's value at a shared key.
    if let (
        Type::Record {
            fields: left_fields,
            map: true,
        },
        Type::Record {
            fields: right_fields,
            map: true,
        },
    ) = (left, right)
    {
        let mut fields = left_fields
            .iter()
            .filter(|(name, _)| right.record_field(name).is_none())
            .cloned()
            .collect::<Vec<_>>();
        fields.extend(right_fields.iter().cloned());
        return Ok(Type::record(fields, true));
    }
    if matches!(left, Type::Record { map: true, .. })
        || matches!(right, Type::Record { map: true, .. })
    {
        return add_result(&left.as_map(), &right.as_map(), span)
            .or_else(|_| invalid_operation("+", left, right, span));
    }
    if is_dynamic_operation_type(left) || is_dynamic_operation_type(right) {
        return Ok(Type::Unknown);
    }
    match (left, right) {
        (Type::Num, Type::Num) => Ok(Type::Num),
        (Type::Bytes, Type::Bytes) => Ok(Type::Bytes),
        (Type::Map(left), Type::Map(right)) => Ok(Type::Map(match (left, right) {
            (Some((left_key, left_value)), Some((right_key, right_value))) => Some((
                Box::new(Type::union([
                    left_key.as_ref().clone(),
                    right_key.as_ref().clone(),
                ])),
                Box::new(Type::union([
                    left_value.as_ref().clone(),
                    right_value.as_ref().clone(),
                ])),
            )),
            _ => None,
        })),
        (Type::List(left), Type::List(right)) => Ok(Type::List(match (left, right) {
            (Some(left), Some(right)) => Some(Box::new(Type::union([
                left.as_ref().clone(),
                right.as_ref().clone(),
            ]))),
            _ => None,
        })),
        _ => invalid_operation("+", left, right, span),
    }
}

/// Whether `value + {field: v, ...}` sets fields of a value of this type, as
/// a struct's copy does, rather than merging maps.
fn is_field_merge_target(value_type: &Type) -> bool {
    matches!(
        value_type.unfolded(),
        Type::Struct(..) | Type::Record { map: false, .. }
    )
}

/// The type of `value` with `fields` replaced, each `(name, key, value)`,
/// the key being where a problem with the name is reported, at `site`,
/// recording the runtime checks of a struct's fields there.
///
/// `merge` is `value + {...}`, which sets only fields the type lists: an
/// unknown field of a record type is an error, as the value may be a struct
/// without it. A copy instead adds the field to a record type.
fn check_field_update(
    site: &Expr,
    result: Type,
    fields: &[(&str, &Expr, &Expr)],
    merge: bool,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    let schema = known_struct_schema(&result, environment);
    let mut replaced = HashSet::new();
    let mut map_replacements = Vec::new();
    let mut record_fields = Vec::new();
    for &(name, key, replacement) in fields {
        if !replaced.insert(name.to_owned()) {
            return Err(if merge {
                SourceError::semantic(
                    SourceErrorCode::RepeatedMapKey,
                    format!("map literal repeats key `{name}`"),
                    key.span.clone(),
                )
                .with_extent(key)
            } else {
                SourceError::semantic(
                    SourceErrorCode::DuplicateName,
                    format!("duplicate struct field `{name}`"),
                    replacement.span.clone(),
                )
                .with_extent(replacement)
            });
        }
        if merge
            && schema.is_none()
            && matches!(result, Type::Record { .. })
            && result.record_field(name).is_none()
        {
            return Err(SourceError::semantic(
                SourceErrorCode::TypeMismatch,
                format!(
                    "`+` sets fields of {result}, which has no field `{name}`; a record merge \
                     sets only the fields its type lists"
                ),
                key.span.clone(),
            )
            .with_extent(key));
        }
        let actual = check_expression(replacement, environment, type_parameters)?;
        // A list literal for a tuple field is that tuple.
        let wanted = result.record_field(name).cloned().or_else(|| {
            schema
                .as_ref()
                .and_then(|schema| schema.members.get(name))
                .map(|member| member.value_type.clone())
        });
        let actual = match wanted {
            Some(wanted) => as_expected_tuple(&wanted, replacement, actual, environment),
            None => actual,
        };
        map_replacements.push(actual.clone());
        record_fields.push((name.to_owned(), actual.clone()));
        if let Some(schema) = &schema {
            let expected = schema.members.get(name).ok_or_else(|| {
                SourceError::semantic(
                    SourceErrorCode::UnknownMember,
                    format!("struct has no field `{name}`"),
                    key.span.clone(),
                )
                .with_extent(key)
            })?;
            require(&expected.value_type, &actual, &replacement.span)
                .map_err(|error| explain_nil_start(error, replacement, environment))?;
            environment.record_boundary_check(
                &site.span,
                &actual,
                &expected.value_type,
                CheckPlace::Field(name.to_owned()),
            );
        }
    }
    // A record's copy has the replaced fields' new types.
    if let Type::Record { fields, map } = &result {
        let kept = fields
            .iter()
            .filter(|(name, _)| !replaced.contains(name))
            .cloned();
        return Ok(Type::record(kept.chain(record_fields).collect(), *map));
    }
    if let Type::Map(Some((key, value))) = &result {
        Ok(Type::Map(Some((
            Box::new(Type::union([key.as_ref().clone(), Type::Str])),
            Box::new(Type::union(
                std::iter::once(value.as_ref().clone()).chain(map_replacements),
            )),
        ))))
    } else {
        Ok(result)
    }
}

/// `record + {k: v, ...}`, for a record type, which may describe a map or a
/// struct: it sets fields, as `copy` does, so each key must be one the type
/// lists, and the result is the record type with each set field of its new
/// value's type. `None` when `left` is no record type or `right` no literal
/// of constant keys.
fn record_merge(left: &Type, right: &Type, span: &SourceSpan) -> Result<Option<Type>, SourceError> {
    // A bounded type parameter's value stays one when the merge sets fields
    // its bound lists to values of their types: its fields are exactly
    // those types.
    if let Type::Generic(index) = left
        && let Some(bound) = super::semantic::type_parameter_bound(*index)
        && let Type::Record {
            fields: set,
            map: true,
        } = right
    {
        for (name, value) in set.iter() {
            let Some(field) = bound.unfolded().record_field(name).cloned() else {
                return Err(SourceError::semantic(
                    SourceErrorCode::TypeMismatch,
                    format!(
                        "`+` sets field `{name}` of {left}, whose bound {bound} does not list it; \
                         a merge sets only the fields its bound lists"
                    ),
                    span.clone(),
                ));
            };
            if !value.is_assignable_to(&field) {
                return Err(SourceError::semantic(
                    SourceErrorCode::TypeMismatch,
                    format!(
                        "`+` sets field `{name}` of {left} to {value}, but its bound gives it {field}"
                    ),
                    span.clone(),
                ));
            }
        }
        return Ok(Some(left.clone()));
    }
    // A union of record types merges into each member, as `event + {leader:
    // l}` for an event of any kind that lists `leader`.
    if let Type::Union(members) = left.unfolded()
        && matches!(right, Type::Record { map: true, .. })
        && members
            .iter()
            .all(|member| matches!(member.unfolded(), Type::Record { map: false, .. }))
    {
        let merged = members
            .iter()
            .map(|member| {
                record_merge(member, right, span)
                    .map(|merged| merged.unwrap_or_else(|| member.clone()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(Some(Type::union(merged)));
    }
    let record = left.unfolded();
    let (
        Type::Record { fields, map: false },
        Type::Record {
            fields: set,
            map: true,
        },
    ) = (&record, right)
    else {
        return Ok(None);
    };
    if let Some((name, _)) = set
        .iter()
        .find(|(name, _)| record.record_field(name).is_none())
    {
        return Err(SourceError::semantic(
            SourceErrorCode::TypeMismatch,
            format!(
                "`+` sets fields of {left}, which has no field `{name}`; a record merge sets \
                 only the fields its type lists"
            ),
            span.clone(),
        ));
    }
    let merged = fields
        .iter()
        .map(|(name, value)| {
            let value = right.record_field(name).unwrap_or(value).clone();
            (name.clone(), value)
        })
        .collect();
    Ok(Some(Type::record(merged, false)))
}

fn subtract_result(left: &Type, right: &Type, span: &SourceSpan) -> Result<Type, SourceError> {
    if matches!(left, Type::Record { map: true, .. }) {
        return subtract_result(&left.as_map(), right, span)
            .or_else(|_| invalid_operation("-", left, right, span));
    }
    if matches!(left, Type::Map(_)) {
        // A key of the map's own key type, as a type parameter `K` for a
        // `map<K, V>`, removes as any key does.
        let own_key = matches!(left, Type::Map(Some((key, _))) if right.is_assignable_to(key));
        if is_dynamic_operation_type(right) || is_map_key_type(right) || own_key {
            return Ok(left.clone());
        }
        return invalid_operation("-", left, right, span);
    }
    numeric_operands(left, right, span)?;
    Ok(Type::Num)
}

fn multiply_result(left: &Type, right: &Type, span: &SourceSpan) -> Result<Type, SourceError> {
    if is_dynamic_operation_type(left) || is_dynamic_operation_type(right) {
        return Ok(Type::Unknown);
    }
    match (left, right) {
        (Type::Num, Type::Num) => Ok(Type::Num),
        (Type::Str, Type::Num) => Ok(Type::Str),
        _ => invalid_operation("*", left, right, span),
    }
}

fn list_append_result(list: &Type, value: &Type, span: &SourceSpan) -> Result<Type, SourceError> {
    if matches!(list, Type::Bytes) {
        if is_dynamic_operation_type(value) || matches!(value, Type::Num | Type::Bytes) {
            return Ok(Type::Bytes);
        }
        return invalid_operation(":+", list, value, span);
    }
    // A value the list's elements already accept, as any value for a
    // `list<any|nil>`, keeps its element type; another dynamic one leaves
    // the result a list of unknown elements, checked where it is used.
    let accepted = matches!(list, Type::List(Some(element)) if value.is_assignable_to(element));
    if is_dynamic_operation_type(list) || (is_dynamic_operation_type(value) && !accepted) {
        return Ok(Type::List(None));
    }
    match list {
        Type::List(element) => {
            Ok(Type::List(element.as_ref().map(|element| {
                Box::new(Type::union([element.as_ref().clone(), value.clone()]))
            })))
        }
        other => invalid_operation(":+", other, value, span),
    }
}

/// The literal type of `value`, a string or a whole number, as a case or a
/// comparison tests it; `None` for any other value.
fn literal_type(value: &Value) -> Option<Type> {
    match value {
        Value::Str(text) => Some(Type::Text(text.to_string())),
        Value::Int(number) => Some(Type::Number(*number)),
        _ => None,
    }
}

/// The literal type `literal` in `expected`, itself or a member of it.
fn expected_literal(expected: &Type, literal: &Type) -> Option<Type> {
    let is = |member: &Type| member == literal;
    match expected.unfolded() {
        literal if is(&literal) => Some(literal),
        Type::Union(members) => members.into_iter().find(|member| is(member)),
        _ => None,
    }
}

/// Records what `expected` says of the parts of `value` that take an expected
/// type, before `value` is checked: a call's result, a pipeline's call, a
/// function literal's parameters and result, and, through the fields,
/// elements, and branches of literals, `if`s, `match`es, and blocks, theirs.
fn expect_down(value: &Expr, expected: &Type, environment: &Environment) {
    // A union of kinds, as `str|list`, constrains a call's result rather than
    // saying what to infer it as.
    let precise = !matches!(expected.unfolded(), Type::Union(members)
        if members.iter().filter(|member| !matches!(member, Type::Nil)).count() > 1
            && !members.iter().all(|member| matches!(member.unfolded(), Type::Record { .. } | Type::Tuple(_) | Type::Text(_) | Type::Number(_) | Type::Nil)));
    super::stack::grow(|| match &value.kind {
        ExprKind::Call { .. } if precise => {
            environment.expect_result(value.span.clone(), expected.clone());
        }
        ExprKind::Binary {
            operator: Binary::Pipeline,
            right,
            ..
        } if precise => environment.expect_result(right.span.clone(), expected.clone()),
        ExprKind::Function { .. } => {
            if let Type::Function(Some(types)) = expected.unfolded()
                && let Some((result, parameters)) = types.split_first()
            {
                environment.expect_parameters(value.span.clone(), parameters.to_vec());
                if first_generic_parameter(result).is_none() {
                    environment.expect_literal_result(value.span.clone(), result.clone());
                }
            }
        }
        ExprKind::Map(entries) => {
            let expected = expected.unfolded();
            for (key, entry) in entries {
                let wanted = match (&expected, &key.kind) {
                    (Type::Record { .. }, ExprKind::Value(Value::Str(name))) => {
                        expected.record_field(name).cloned()
                    }
                    (Type::Map(Some((_, value))), _) => Some(value.as_ref().clone()),
                    _ => None,
                };
                if let Some(wanted) = wanted {
                    expect_down(entry, &wanted, environment);
                }
            }
        }
        ExprKind::List(items) => {
            let expected = expected.unfolded();
            for (index, item) in items.iter().enumerate() {
                let ListElement::Value(item) = item else {
                    continue;
                };
                let wanted = match &expected {
                    Type::List(Some(element)) => Some(element.as_ref().clone()),
                    Type::Tuple(elements) => elements.get(index).cloned(),
                    _ => None,
                };
                if let Some(wanted) = wanted {
                    expect_down(item, &wanted, environment);
                }
            }
        }
        ExprKind::Block(values) => {
            if let Some(last) = values.last() {
                expect_down(last, expected, environment);
            }
        }
        ExprKind::If {
            then_branch,
            else_branch,
            ..
        } => {
            expect_down(then_branch, expected, environment);
            if let Some(else_branch) = else_branch {
                expect_down(else_branch, expected, environment);
            }
        }
        ExprKind::Match { cases, .. } => {
            for case in cases {
                expect_down(&case.value, expected, environment);
            }
        }
        _ => {}
    });
}

/// An empty literal where a list or map is expected, as that type: it has
/// no elements to be otherwise, so `[]` is a `list<str>` where one is wanted.
fn as_expected_empty(expected: &Type, value: &Expr) -> Option<Type> {
    let empty_list = matches!(&value.kind, ExprKind::List(items) if items.is_empty());
    let empty_map = matches!(&value.kind, ExprKind::Map(entries) if entries.is_empty());
    if !empty_list && !empty_map {
        return None;
    }
    let fits = |member: &Type| match member.unfolded() {
        Type::List(_) => empty_list,
        Type::Map(_) => empty_map,
        _ => false,
    };
    let members = match expected.unfolded() {
        Type::Union(members) => members,
        other => vec![other],
    };
    members
        .iter()
        .find(|member| fits(member))
        .map(Type::unfolded)
}

/// A map literal's values where a map is expected, refined to the type it
/// wants, as `{[k]: [x, y]}` for a `map<str, [num, num]>`; so are those of
/// one of constant keys, whose record type lists them.
fn as_expected_map_values(
    expected: &Type,
    value: &Expr,
    actual: &Type,
    environment: &Environment,
) -> Option<Type> {
    if let (Type::Map(Some((_, wanted))), ExprKind::Map(entries)) = (expected, &value.kind)
        && !actual.is_proven_assignable_to(expected)
    {
        let values = entries
            .iter()
            .map(|(_, entry)| {
                environment
                    .recorded_expression_type(&entry.span)
                    .map(|actual| as_expected_tuple(wanted, entry, actual, environment))
            })
            .collect::<Option<Vec<_>>>();
        let refined = match (actual, values) {
            (Type::Map(Some((key, _))), Some(values)) => Some(Type::Map(Some((
                key.clone(),
                Box::new(Type::union(values)),
            )))),
            (Type::Record { .. }, Some(values)) => entries
                .iter()
                .zip(values)
                .map(|((key, _), value)| match &key.kind {
                    ExprKind::Value(Value::Str(name)) => Some((name.to_string(), value)),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
                .map(|fields| Type::record(fields, true)),
            _ => None,
        };
        return refined.filter(|refined| refined.is_proven_assignable_to(expected));
    }
    // A record literal where a record type is expected: each field's value
    // as the field's type wants, as `{m: {}}` for `{m: map<str, num>}`.
    if let (Type::Record { fields: wanted, .. }, ExprKind::Map(entries), Type::Record { .. }) =
        (expected.unfolded(), &value.kind, actual)
        && !actual.is_proven_assignable_to(expected)
    {
        let fields = entries
            .iter()
            .map(|(key, entry)| {
                let ExprKind::Value(Value::Str(name)) = &key.kind else {
                    return None;
                };
                let actual = environment.recorded_expression_type(&entry.span)?;
                let refined = match wanted
                    .iter()
                    .find(|(field, _)| field.as_str() == name.as_ref())
                {
                    Some((_, field)) => as_expected_tuple(field, entry, actual, environment),
                    None => actual,
                };
                Some((name.to_string(), refined))
            })
            .collect::<Option<Vec<_>>>()?;
        return Some(Type::record(fields, true))
            .filter(|refined| refined.is_proven_assignable_to(expected));
    }
    None
}

/// `actual`, the type of `value`, as the tuple `expected` asks for when
/// `value` is a list literal of that many elements, each with its own type:
/// `[lo, hi]` is a `[num, num]` where one is expected, though alone it is a
/// `list<num>`.
fn as_expected_tuple(
    expected: &Type,
    value: &Expr,
    actual: Type,
    environment: &Environment,
) -> Type {
    // A string or whole-number literal where a literal type of it is
    // expected is that type, as `"potion"` for `{kind: "potion"}`'s field.
    if let ExprKind::Value(value) = &value.kind
        && let Some(literal) = literal_type(value)
        && let Some(literal) = expected_literal(expected, &literal)
    {
        return literal;
    }
    // A list or map literal where a union of tuples or records is expected is
    // the first member it refines to, as `["sell", "a"]` for `["buy",
    // num]|["sell", str]`.
    if let Type::Union(members) = expected.unfolded()
        && matches!(value.kind, ExprKind::List(_) | ExprKind::Map(_))
        && !actual.is_proven_assignable_to(expected)
    {
        for member in members
            .iter()
            .filter(|member| matches!(member.unfolded(), Type::Tuple(_) | Type::Record { .. }))
        {
            let refined = as_expected_tuple(member, value, actual.clone(), environment);
            if refined.is_proven_assignable_to(member) {
                return refined;
            }
        }
    }
    if let Some(refined) = as_expected_empty(expected, value)
        .or_else(|| as_expected_map_values(expected, value, &actual, environment))
    {
        return refined;
    }
    let ExprKind::List(items) = &value.kind else {
        // A conditional whose branches end in list literals is the tuples
        // they make, where they make what is expected.
        return match &value.kind {
            ExprKind::If { .. } | ExprKind::Block(_) | ExprKind::Match { .. }
                if !actual.is_proven_assignable_to(expected) =>
            {
                tuple_tails(expected, value, environment)
                    .filter(|tails| tails.is_proven_assignable_to(expected))
                    .unwrap_or(actual)
            }
            _ => actual,
        };
    };
    // A list literal where a list is expected has elements of the type it
    // wants, as `[[1, 2]]` for a `list<[num, num]>`.
    if let Type::List(Some(element)) = expected
        && !actual.is_proven_assignable_to(expected)
    {
        return items
            .iter()
            .map(|item| match item {
                ListElement::Value(value) => environment
                    .recorded_expression_type(&value.span)
                    .map(|actual| as_expected_tuple(element, value, actual, environment)),
                ListElement::Spread(_) => None,
            })
            .collect::<Option<Vec<_>>>()
            .map(|elements| Type::List(Some(Box::new(Type::union(elements)))))
            .filter(|refined| refined.is_proven_assignable_to(expected))
            .unwrap_or(actual);
    }
    let wants = |length: usize| match expected {
        Type::Tuple(elements) => elements.len() == length,
        Type::Union(members) => members
            .iter()
            .any(|member| matches!(member, Type::Tuple(elements) if elements.len() == length)),
        _ => false,
    };
    // Refined where the literal is not proven to be what is expected, as a
    // list holding an empty list, which is a list of any element type.
    if actual.is_proven_assignable_to(expected) || !wants(items.len()) {
        return actual;
    }
    // The tuple of that length expected, whose element an empty list or map
    // literal takes: it has no elements, so it is one of any element type.
    let wanted = match expected {
        Type::Tuple(elements) => Some(elements.as_slice()),
        Type::Union(members) => members.iter().find_map(|member| match member {
            Type::Tuple(elements) if elements.len() == items.len() => Some(elements.as_slice()),
            _ => None,
        }),
        _ => None,
    };
    let elements = items
        .iter()
        .enumerate()
        .map(|(index, item)| match item {
            ListElement::Value(element) => {
                let empty = matches!(&element.kind, ExprKind::List(values) if values.is_empty())
                    || matches!(&element.kind, ExprKind::Map(entries) if entries.is_empty());
                match wanted.and_then(|wanted| wanted.get(index)) {
                    Some(wanted)
                        if empty && matches!(wanted.unfolded(), Type::List(_) | Type::Map(_)) =>
                    {
                        Some(wanted.clone())
                    }
                    // An element is what its position wants of it, as a
                    // literal its literal type.
                    Some(wanted) => environment
                        .recorded_expression_type(&element.span)
                        .map(|actual| as_expected_tuple(wanted, element, actual, environment)),
                    None => environment.recorded_expression_type(&element.span),
                }
            }
            ListElement::Spread(_) => None,
        })
        .collect::<Option<Vec<_>>>();
    elements.map_or(actual, Type::Tuple)
}

/// The type of `value` where `expected` wants a tuple, when it ends in list
/// literals: each branch of an `if` or a `match` and the last value of a
/// block, a list literal of the length a tuple wants becoming that tuple,
/// and one that does not complete adding nothing. `None` when a branch ends
/// otherwise.
fn tuple_tails(expected: &Type, value: &Expr, environment: &Environment) -> Option<Type> {
    // A conditional that ends a body is checked where flow facts are kept,
    // and has no recorded type of its own; its branches do.
    let recorded = environment.recorded_expression_type(&value.span);
    if recorded == Some(Type::Never) {
        return Some(Type::Never);
    }
    match &value.kind {
        // A record literal, a string literal, and a list literal each take
        // what is expected of them.
        ExprKind::List(_) | ExprKind::Map(_) | ExprKind::Value(Value::Str(_)) => {
            Some(as_expected_tuple(expected, value, recorded?, environment))
        }
        ExprKind::Block(values) => tuple_tails(expected, values.last()?, environment),
        ExprKind::If {
            then_branch,
            else_branch,
            ..
        } => Some(Type::union([
            tuple_tails(expected, then_branch, environment)?,
            tuple_tails(expected, else_branch.as_deref()?, environment)?,
        ])),
        ExprKind::Match { cases, .. } => cases
            .iter()
            .map(|case| tuple_tails(expected, &case.value, environment))
            .collect::<Option<Vec<_>>>()
            .map(Type::union),
        // Any other branch is what it was found to be.
        _ => recorded,
    }
}

/// The position a constant integer index, possibly negative, names in a
/// collection of `length` elements, when it is in range.
fn constant_index(index: &Expr, length: usize) -> Option<usize> {
    let value = match &index.kind {
        ExprKind::Value(Value::Int(value)) => *value,
        ExprKind::Prefix { operators, value } if operators.len() == 1 => {
            match (&operators[0].0, &value.kind) {
                (super::ast::Prefix::Negate, ExprKind::Value(Value::Int(value))) => {
                    value.checked_neg()?
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    let length = i64::try_from(length).ok()?;
    let position = if value < 0 { length + value } else { value };
    (0..length)
        .contains(&position)
        .then(|| usize::try_from(position).ok())
        .flatten()
}

fn index_result(collection: &Type, index: &Type, span: &SourceSpan) -> Result<Type, SourceError> {
    let (collection, index) = (&collection.widen_text(), &index.widen_text());
    // A map whose keys may be of any type, read by such a key, gives one of
    // its values or `nil`, as `m[k]` of a `map<any, str>` by a `k:any`.
    if let Type::Map(Some((key, value))) = collection
        && !matches!(index, Type::Unknown)
        && index.is_assignable_to(key)
    {
        return Ok(Type::union([value.as_ref().clone(), Type::Nil]));
    }
    if is_dynamic_operation_type(collection) || is_dynamic_operation_type(index) {
        return Ok(Type::Unknown);
    }
    match collection {
        Type::List(element) => {
            require_operation_operand(&Type::Num, index, span)?;
            Ok(element.as_deref().cloned().unwrap_or(Type::Unknown))
        }
        Type::Bytes => {
            require_operation_operand(&Type::Num, index, span)?;
            Ok(Type::Num)
        }
        Type::Str => {
            require_operation_operand(&Type::Num, index, span)?;
            Ok(Type::Str)
        }
        Type::Map(entries) => match entries {
            Some((key, value)) => {
                require_operation_operand(key, index, span)?;
                Ok(Type::union([value.as_ref().clone(), Type::Nil]))
            }
            None => Ok(Type::Unknown),
        },
        Type::Struct(..) => {
            require_operation_operand(&Type::Str, index, span)?;
            Ok(Type::Unknown)
        }
        // A map literal's other keys read `nil`; an open record's other
        // fields may hold anything.
        Type::Record { map: true, .. } => index_result(&collection.as_map(), index, span),
        Type::Record { map: false, .. } => Ok(Type::Unknown),
        // A constant index into a tuple reads its element; the caller handles
        // that, so any other index reads one of the elements.
        Type::Tuple(_) => index_result(&collection.as_list(), index, span),
        // A recursive type is indexed as its body.
        Type::Recursive { .. } => index_result(&collection.unfolded(), index, span),
        // A value of a union type is one of its members, so indexing it
        // yields any of their results, when every member can be indexed.
        Type::Union(members) => members
            .iter()
            .map(|member| index_result(member, index, span))
            .collect::<Result<Vec<_>, _>>()
            .map(Type::union)
            .or_else(|_| invalid_operation("[]", collection, index, span)),
        other => invalid_operation("[]", other, index, span),
    }
}

fn slice_result(collection: &Type, span: &SourceSpan) -> Result<Type, SourceError> {
    let collection = &collection.widen_text();
    if is_dynamic_operation_type(collection) {
        return Ok(Type::Unknown);
    }
    match collection {
        Type::List(element) => Ok(Type::List(element.clone())),
        Type::Tuple(_) => slice_result(&collection.as_list(), span),
        Type::Bytes => Ok(Type::Bytes),
        Type::Str => Ok(Type::Str),
        Type::Union(members)
            if members
                .iter()
                .all(|member| slice_result(member, span).is_ok()) =>
        {
            Ok(Type::union(
                members
                    .iter()
                    .filter_map(|member| slice_result(member, span).ok()),
            ))
        }
        other => Err(SourceError::semantic(
            SourceErrorCode::TypeMismatch,
            format!("expected list, got {other}"),
            span.clone(),
        )
        .with_expected_actual("list".into(), other.to_string())),
    }
}

fn require_operation_operand(
    expected: &Type,
    actual: &Type,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    if is_dynamic_operation_type(actual) || actual.is_assignable_to(expected) {
        return Ok(());
    }
    require(expected, actual, span)
}

fn invalid_operation(
    operator: &str,
    left: &Type,
    right: &Type,
    span: &SourceSpan,
) -> Result<Type, SourceError> {
    Err(SourceError::semantic(
        SourceErrorCode::TypeMismatch,
        format!("operator `{operator}` does not accept {left} and {right}"),
        span.clone(),
    ))
}

fn is_closed_coverage_type(value_type: &Type) -> bool {
    match value_type {
        Type::Nil
        | Type::Bool
        | Type::Num
        | Type::Str
        | Type::Text(_)
        | Type::Number(_)
        | Type::Bytes
        | Type::Resource(_)
        | Type::Enum(..)
        | Type::Schema
        | Type::Struct(Some(_), _)
        | Type::Function(None)
        | Type::Task(None)
        | Type::Channel(None) => true,
        // A union of records or tuples tagged by literals, as an item's
        // kinds, is closed: its members are what a match covers.
        Type::Union(members) => members
            .iter()
            .all(|member| is_closed_coverage_type(member) || is_tagged(member)),
        Type::Never
        | Type::Unknown
        | Type::Any
        | Type::List(_)
        | Type::Map(_)
        | Type::Function(Some(_))
        | Type::Task(Some(_))
        | Type::Channel(Some(_))
        | Type::Struct(None, _)
        | Type::Tuple(_)
        | Type::Generic(_)
        | Type::AliasApplication(..)
        | Type::Record { .. }
        | Type::Recursive { .. }
        | Type::RecursionVar(_) => false,
    }
}

type EnumCase = (super::semantic::EnumIdentity, String);

fn enum_cases(value_type: &Type, environment: &Environment) -> Option<Vec<EnumCase>> {
    match value_type {
        Type::Enum(identity, _) => environment.enum_cases(identity).map(|cases| {
            cases
                .into_iter()
                .map(|case| (identity.clone(), case))
                .collect()
        }),
        Type::Union(members) => members
            .iter()
            .map(|member| enum_cases(member, environment))
            .collect::<Option<Vec<_>>>()
            .map(|groups| groups.into_iter().flatten().collect()),
        _ => None,
    }
}

fn enum_case(
    path: &str,
    case: &str,
    environment: &Environment,
    span: &SourceSpan,
) -> Result<EnumCase, SourceError> {
    let Some(super::environment::TypeMember::Enum {
        identity, cases, ..
    }) = environment.type_member(path)
    else {
        return Err(SourceError::semantic(
            SourceErrorCode::UnknownType,
            format!("unknown enum `{path}`"),
            span.clone(),
        ));
    };
    if !cases.iter().any(|candidate| candidate == case) {
        return Err(SourceError::semantic(
            SourceErrorCode::UnknownMember,
            format!("enum `{path}` has no case `{case}`"),
            span.clone(),
        ));
    }
    Ok((identity.clone(), case.into()))
}

fn enum_cases_for_constraint(
    constraint: Option<&Type>,
    subject: &Type,
    environment: &Environment,
) -> Vec<EnumCase> {
    match constraint {
        None => enum_cases(subject, environment).unwrap_or_default(),
        Some(Type::Enum(identity, _)) => environment
            .enum_cases(identity)
            .unwrap_or_default()
            .into_iter()
            .map(|case| (identity.clone(), case))
            .collect(),
        // A payload case's constraint, as `{value}: Result.Ok`, is that case.
        Some(Type::Struct(Some(schema), _)) => schema
            .case_enum()
            .and_then(|identity| {
                let (_, case) = schema.name.rsplit_once('.')?;
                Some(vec![(identity, case.to_owned())])
            })
            .unwrap_or_default(),
        Some(Type::Union(members)) => members
            .iter()
            .flat_map(|member| enum_cases_for_constraint(Some(member), subject, environment))
            .collect(),
        Some(_) => Vec::new(),
    }
}

/// `constraint` as the runtime checks it: an enum with payload cases is its
/// fieldless values or a struct of one of its cases' schemas. The union is
/// built as is, since normalizing it would fold the cases back into the enum.
fn runtime_constraint(constraint: &Type, environment: &Environment) -> Type {
    match constraint {
        Type::Enum(identity, _) => {
            let payloads = environment.enum_payloads(identity);
            if payloads.is_empty() {
                return constraint.clone();
            }
            Type::Union(
                std::iter::once(Type::Enum(identity.clone(), Vec::new()))
                    .chain(
                        payloads
                            .iter()
                            .map(|case| Type::Struct(Some(identity.enum_case(case)), Vec::new())),
                    )
                    .collect(),
            )
        }
        Type::Union(members) => Type::Union(
            members
                .iter()
                .map(|member| runtime_constraint(member, environment))
                .collect(),
        ),
        Type::List(Some(element)) => {
            Type::List(Some(Box::new(runtime_constraint(element, environment))))
        }
        Type::Map(Some((key, value))) => Type::Map(Some((
            Box::new(runtime_constraint(key, environment)),
            Box::new(runtime_constraint(value, environment)),
        ))),
        Type::Record { fields, map } => Type::Record {
            fields: fields
                .iter()
                .map(|(name, field)| (name.clone(), runtime_constraint(field, environment)))
                .collect::<Vec<_>>()
                .into(),
            map: *map,
        },
        other => other.clone(),
    }
}

/// `constraint` with the type arguments the subject gives an enum payload
/// case it names, which a constraint cannot write: `{value}: Result.Ok` on a
/// `Result<num, str>` binds `value` as a `num`.
fn with_subject_arguments(constraint: &Type, subject: &Type) -> Type {
    fn arguments_for(parent: &super::semantic::EnumIdentity, subject: &Type) -> Option<Vec<Type>> {
        match subject {
            Type::Enum(identity, arguments) if identity == parent && !arguments.is_empty() => {
                Some(arguments.clone())
            }
            Type::Struct(Some(schema), arguments)
                if schema.case_enum().as_ref() == Some(parent) && !arguments.is_empty() =>
            {
                Some(arguments.clone())
            }
            Type::Union(members) => members
                .iter()
                .find_map(|member| arguments_for(parent, member)),
            _ => None,
        }
    }
    match constraint {
        Type::Struct(Some(schema), arguments) if arguments.is_empty() => schema
            .case_enum()
            .and_then(|parent| arguments_for(&parent, subject))
            .map_or_else(
                || constraint.clone(),
                |arguments| Type::Struct(Some(schema.clone()), arguments),
            ),
        Type::Union(members) => Type::union(
            members
                .iter()
                .map(|member| with_subject_arguments(member, subject)),
        ),
        other => other.clone(),
    }
}

/// Whether `value_type` is a union of more than one kind of non-nil value,
/// as `str|list`: `str|nil` and `list<num>|list<str>` are not.
fn spans_families(value_type: &Type) -> bool {
    let Type::Union(members) = value_type else {
        return false;
    };
    let mut families = members
        .iter()
        .filter(|member| **member != Type::Nil)
        .map(std::mem::discriminant)
        .collect::<Vec<_>>();
    families.dedup();
    families.len() > 1
}

/// Whether `pattern` matches every struct of `schema`: a struct has each of
/// its schema's fields, so a map pattern of them, each irrefutable, does.
fn covers_struct(pattern: &Pattern, schema: &SemanticBinding) -> bool {
    match pattern {
        Pattern::At { pattern, .. } => covers_struct(pattern, schema),
        Pattern::Map {
            entries,
            rest,
            exact,
        } => {
            entries.iter().all(|(key, pattern)| {
                matches!(key, MapPatternKey::String(name) if schema.members.contains_key(name))
                    && is_irrefutable_pattern(pattern)
            }) && (!*exact || rest.is_some() || entries.len() == schema.members.len())
        }
        pattern => is_irrefutable_pattern(pattern),
    }
}

/// Whether `value_type` is a record or tuple with a field or element of a
/// string literal type, a tag.
fn is_tagged(value_type: &Type) -> bool {
    match value_type.unfolded() {
        Type::Record { fields, .. } => fields
            .iter()
            .any(|(_, field)| matches!(field, Type::Text(_) | Type::Number(_))),
        Type::Tuple(elements) => elements
            .iter()
            .any(|element| matches!(element, Type::Text(_) | Type::Number(_))),
        _ => false,
    }
}

/// The members of `value_type` a list or map pattern covers whole: those it
/// may match, when its parts other than string literals are bindings or
/// wildcards, which match any value.
fn pattern_covers(pattern: &Pattern, value_type: &Type) -> Option<Type> {
    let parts_irrefutable = match pattern {
        // A rest, discarded or bound, takes whatever is left.
        Pattern::List { items, .. } => items.iter().all(|item| {
            is_irrefutable_pattern(item)
                || matches!(item, Pattern::Literal(value) if literal_type(value).is_some())
        }),
        Pattern::Map { entries, .. } => entries.iter().all(|(_, value)| {
            is_irrefutable_pattern(value)
                || matches!(value, Pattern::Literal(literal) if literal_type(literal).is_some())
        }),
        _ => false,
    };
    if !parts_irrefutable {
        return None;
    }
    let members = match value_type.unfolded() {
        Type::Union(members) => members,
        other => vec![other],
    };
    let covered = members
        .into_iter()
        .filter(|member| is_tagged(member) && pattern_may_match(pattern, member))
        .collect::<Vec<_>>();
    (!covered.is_empty()).then(|| Type::union(covered))
}

fn is_irrefutable_pattern(pattern: &Pattern) -> bool {
    super::stack::grow(|| match pattern {
        Pattern::Wildcard | Pattern::Binding(_) => true,
        Pattern::At { pattern, .. } => is_irrefutable_pattern(pattern),
        // A typed binding's type may reject a value.
        Pattern::Typed { .. }
        | Pattern::List { .. }
        | Pattern::Map { .. }
        | Pattern::Literal(_)
        | Pattern::Pinned(_)
        | Pattern::MapAll
        | Pattern::EnumCase { .. } => false,
    })
}

/// Narrowed types known on one control-flow path: a binding's own, or that of
/// a string-keyed member of an immutable binding. Facts retain their actual
/// `Type` values, including nominal identities, so match constraints can share
/// this representation with direct conditions.
type FlowFacts = Vec<FlowFact>;

#[derive(Clone, Debug)]
enum FlowFact {
    Binding(String, Type),
    /// The member `key` of the binding `name`, as `name.key` or `name["key"]`.
    Member(String, String, Type),
}

/// The facts a condition establishes when it holds and when it does not.
/// Both sides of a holding `&&` hold, and neither side of a failing `||`
/// does; `!` swaps them.
/// What a test of the tag of `name`, an immutable binding of a union of
/// record or tuple types, at `index`, a field name or a constant position,
/// against one of `texts` leaves it: the members whose tag may be one of
/// them, and the members whose tag may be something else. `None` when the
/// test narrows nothing.
fn tag_narrowing(
    name: &str,
    index: &Expr,
    texts: &[Type],
    environment: &Environment,
) -> Option<(Type, Type)> {
    let binding = environment.lookup(name)?;
    if binding.declared.is_some() {
        return None;
    }
    tag_split(&binding.value_type, index, texts)
}

/// Whether `value_type` lists the literal type `literal`, itself or as a
/// member of a union.
fn lists_literal(value_type: &Type, literal: &Type) -> bool {
    let is = |member: &Type| member == literal;
    match value_type.unfolded() {
        Type::Union(members) => members.iter().any(is),
        other => is(&other),
    }
}

/// `value_type`, a union of record or tuple types, split by its tag at
/// `index` against `texts`, as `tag_narrowing` does.
fn tag_split(value_type: &Type, index: &Expr, texts: &[Type]) -> Option<(Type, Type)> {
    // One record or tuple is a union of one, as the last member a match's
    // earlier cases leave.
    let (members, single) = match value_type.unfolded() {
        Type::Union(members) => (members, false),
        member @ (Type::Record { .. } | Type::Tuple(_)) => (vec![member], true),
        _ => return None,
    };
    let tag_of = |member: &Type| -> Option<Type> {
        match (member.unfolded(), &index.kind) {
            (Type::Record { .. }, ExprKind::Value(Value::Str(field))) => {
                member.unfolded().record_field(field).cloned()
            }
            (Type::Tuple(elements), ExprKind::Value(Value::Int(position))) => {
                usize::try_from(*position)
                    .ok()
                    .and_then(|at| elements.get(at).cloned())
            }
            _ => None,
        }
    };
    let mut matched = Vec::new();
    let mut rest = Vec::new();
    for member in &members {
        if let Some(tag) = tag_of(member) {
            {
                let accepts = texts.iter().any(|literal| literal.is_assignable_to(&tag));
                // Only a tag of exactly the tested texts is ruled out of the
                // rest; `str` may be any of them or another.
                let only_these = match &tag {
                    literal @ (Type::Text(_) | Type::Number(_)) => texts.contains(literal),
                    Type::Union(values) => values.iter().all(|value| {
                        matches!(value, Type::Text(_) | Type::Number(_)) && texts.contains(value)
                    }),
                    _ => false,
                };
                if accepts {
                    matched.push(member.clone());
                }
                if !only_these {
                    rest.push(member.clone());
                }
            }
        } else {
            // A member without the tag could be anything there.
            matched.push(member.clone());
            rest.push(member.clone());
        }
    }
    if single && matched.is_empty() {
        return None;
    }
    (matched.len() < members.len() || rest.len() < members.len())
        .then(|| (Type::union(matched), Type::union(rest)))
}

/// The facts a tag tested against a literal gives, as `item.kind ==
/// "potion"`, which narrows a union of records or tuples to the members it
/// may be; `None` for any other test.
fn tag_facts(
    left: &Expr,
    operator: Binary,
    right: &Expr,
    environment: &Environment,
) -> Option<(FlowFacts, FlowFacts)> {
    let (tested, literal) = match (&left.kind, &right.kind) {
        (_, ExprKind::Value(value)) if literal_type(value).is_some() => {
            (left, literal_type(value)?)
        }
        (ExprKind::Value(value), _) if literal_type(value).is_some() => {
            (right, literal_type(value)?)
        }
        _ => return None,
    };
    let ExprKind::Index { collection, index } = &tested.kind else {
        return None;
    };
    let ExprKind::Name(name) = &collection.kind else {
        return None;
    };
    let (matched, rest) = tag_narrowing(name, index, &[literal], environment)?;
    let matched = vec![FlowFact::Binding(name.clone(), matched)];
    let rest = vec![FlowFact::Binding(name.clone(), rest)];
    Some(if matches!(operator, Binary::Equal) {
        (matched, rest)
    } else {
        (rest, matched)
    })
}

fn condition_facts(expression: &Expr, environment: &Environment) -> (FlowFacts, FlowFacts) {
    super::stack::grow(|| {
        match &expression.kind {
            ExprKind::Binary {
                left,
                operator: operator @ (Binary::And | Binary::Or),
                right,
            } => {
                let and = matches!(operator, Binary::And);
                let (left_then, left_else) = condition_facts(left, environment);
                let left_known = if and { left_then } else { left_else };
                // The right side is evaluated only on that path, so it sees the
                // left side's facts.
                let mut narrowed = environment.clone();
                apply_flow_facts(&mut narrowed, left_known.clone());
                let (right_then, right_else) = condition_facts(right, &narrowed);
                let right_known = if and { right_then } else { right_else };
                let known = left_known.into_iter().chain(right_known).collect();
                return if and {
                    (known, Vec::new())
                } else {
                    (Vec::new(), known)
                };
            }
            ExprKind::Prefix { operators, value }
                if operators
                    .iter()
                    .all(|(operator, _)| matches!(operator, super::ast::Prefix::Not)) =>
            {
                let (then_facts, else_facts) = condition_facts(value, environment);
                return if operators.len() % 2 == 0 {
                    (then_facts, else_facts)
                } else {
                    (else_facts, then_facts)
                };
            }
            _ => {}
        }
        let ExprKind::Binary {
            left,
            operator,
            right,
        } = &expression.kind
        else {
            return (Vec::new(), Vec::new());
        };
        if !matches!(operator, Binary::Equal | Binary::NotEqual) {
            return (Vec::new(), Vec::new());
        }
        if let Some(facts) = tag_facts(left, *operator, right, environment) {
            return facts;
        }
        let tested = match (&left.kind, &right.kind) {
            (_, ExprKind::Value(Value::Nil)) => left,
            (ExprKind::Value(Value::Nil), _) => right,
            _ => return (Vec::new(), Vec::new()),
        };
        let fact = |value_type: Type| match &tested.kind {
            ExprKind::Name(name) => Some(FlowFact::Binding(name.clone(), value_type)),
            ExprKind::Index { collection, index } => match (&collection.kind, &index.kind) {
                (ExprKind::Name(name), ExprKind::Value(Value::Str(key))) => {
                    Some(FlowFact::Member(name.clone(), key.to_string(), value_type))
                }
                _ => None,
            },
            _ => None,
        };
        let current = match &tested.kind {
            ExprKind::Name(name) => environment
                .lookup(name)
                .map(|binding| binding.value_type.clone()),
            // Only an immutable binding's member keeps its value, so only its
            // members are narrowed; the condition's check recorded the type.
            ExprKind::Index { collection, .. } => match &collection.kind {
                ExprKind::Name(name)
                    if environment
                        .lookup(name)
                        .is_some_and(|binding| binding.declared.is_none()) =>
                {
                    environment.recorded_expression_type(&tested.span)
                }
                _ => None,
            },
            _ => None,
        };
        let Some(current) = current else {
            return (Vec::new(), Vec::new());
        };
        let non_nil = fact(current.without_nil()).into_iter().collect();
        let nil = fact(Type::Nil).into_iter().collect();
        if matches!(operator, Binary::NotEqual) {
            (non_nil, nil)
        } else {
            (nil, non_nil)
        }
    })
}

fn apply_flow_facts(environment: &mut Environment, facts: FlowFacts) {
    for fact in facts {
        match fact {
            FlowFact::Binding(name, value_type) => {
                if let Some(binding) = environment.lookup_mut(&name) {
                    binding.value_type = value_type;
                }
            }
            FlowFact::Member(name, key, value_type) => {
                if let Some(binding) = environment.lookup_mut(&name) {
                    binding.member_facts.insert(key, value_type);
                }
            }
        }
    }
}

fn expression_binding(expression: &Expr, environment: &Environment) -> Option<SemanticBinding> {
    super::stack::grow(|| match &expression.kind {
        ExprKind::Name(name) => environment.lookup(name).cloned(),
        ExprKind::TypeApply { callee, .. } => expression_binding(callee, environment),
        ExprKind::Index { collection, index } => {
            let collection = expression_binding(collection, environment)?;
            let ExprKind::Value(Value::Str(name)) = &index.kind else {
                return None;
            };
            // A member that says nothing of its value, as a map literal's
            // key does, leaves the read to the collection's type.
            collection
                .members
                .get(name.as_ref())
                .filter(|member| {
                    !matches!(member.value_type, Type::Unknown)
                        || !member.callables.is_empty()
                        || !member.members.is_empty()
                        || member.schema_identity.is_some()
                })
                .cloned()
        }
        ExprKind::Call { callee, arguments } if matches!(&callee.kind, ExprKind::Name(name) if name == "import") => {
            imported_modules(arguments, environment)
        }
        _ => None,
    })
}

/// The binding an unannotated declaration gives its value. It keeps the
/// value's type, including any part the checker could not infer, which stays
/// dynamic as it is where the value is used directly: naming a value never
/// changes its type.
fn value_binding(
    expression: &Expr,
    value_type: &Type,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<SemanticBinding, SourceError> {
    super::stack::grow(|| {
        if let ExprKind::StructSchema(fields, own) = &expression.kind {
            return schema_binding(fields, own, environment, type_parameters, &expression.span);
        }
        if let Some(binding) = expression_binding(expression, environment) {
            return Ok(binding);
        }
        // An import keeps naming its module when it has no types, as
        // `bind_imports` declared it, so a type named through it in a
        // function body says why, as one in an alias does.
        if let ExprKind::Call { callee, arguments } = &expression.kind
            && let Some(binding) = unavailable_import(callee, arguments)
        {
            return Ok(binding);
        }
        if let ExprKind::Map(entries) = &expression.kind {
            let mut binding = SemanticBinding::value(value_type.clone());
            for (key, value) in entries {
                if let ExprKind::Value(Value::Str(name)) = &key.kind {
                    binding.members.insert(
                        name.to_string(),
                        static_map_member_binding(value, environment, type_parameters)?,
                    );
                }
            }
            return Ok(binding);
        }
        if let Some(schema) = known_struct_schema(value_type, environment) {
            let mut binding = SemanticBinding::value(value_type.clone());
            binding.members = schema.members;
            return Ok(binding);
        }
        Ok(SemanticBinding::value(value_type.clone()))
    })
}

fn static_map_member_binding(
    expression: &Expr,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<SemanticBinding, SourceError> {
    super::stack::grow(|| {
        if let Some(binding) = expression_binding(expression, environment) {
            return Ok(binding);
        }
        match &expression.kind {
            ExprKind::Value(value) => Ok(SemanticBinding::value(value_type(value))),
            ExprKind::Map(_) => {
                value_binding(expression, &Type::Map(None), environment, type_parameters)
            }
            _ => Ok(SemanticBinding::value(Type::Unknown)),
        }
    })
}

/// Declares the VM's own builtins with a fixed result. `cfg` gives a
/// configured value as it is when it does not convert to its fallback's type,
/// so it stays dynamic. `describe` gives a module's declarations in the shape
/// the VM builds them.
fn declare_vm_builtins(environment: &mut Environment) {
    let parameter =
        |label: &str, value_type: Type, has_default: bool| super::environment::CallableParameter {
            label: Some(label.into()),
            value_type,
            has_default,
            variadic: false,
            inferred: false,
        };
    let tag = Type::record(
        vec![
            (
                "arguments".into(),
                Type::List(Some(Box::new(Type::universal()))),
            ),
            ("name".into(), Type::Str),
        ],
        false,
    );
    let declaration = Type::record(
        vec![
            ("documentation".into(), Type::union([Type::Str, Type::Nil])),
            ("exported".into(), Type::Bool),
            ("mutable".into(), Type::Bool),
            ("name".into(), Type::Str),
            ("tags".into(), Type::List(Some(Box::new(tag)))),
            ("task".into(), Type::Bool),
            ("value".into(), Type::universal()),
        ],
        false,
    );
    for (name, parameters, result) in [
        ("int", vec![parameter("value", Type::Num, false)], Type::Num),
        (
            "stacktrace",
            vec![parameter("error", Type::universal(), false)],
            Type::Str,
        ),
        (
            "describe",
            vec![
                parameter("module", Type::Str, false),
                parameter("unexported", Type::Bool, true),
            ],
            Type::List(Some(Box::new(declaration))),
        ),
    ] {
        if environment.lookup(name).is_none() {
            let mut binding = SemanticBinding::callable(CallableSignature {
                generic_arity: 0,
                type_parameter_names: Vec::new(),
                parameters,
                result,
                inferred_alternatives: Vec::new(),
                result_unproven: Some(false),
                parametric: false,
                bounds: Vec::new(),
            });
            binding.implicit = true;
            environment.declare(name.into(), binding);
        }
    }
    // `value as Type`, which the parser makes `as<Type>(value)`: its result
    // is unproven, so each call checks it against the type, or, where the
    // type names its function's type parameters, its caller does.
    if environment.lookup("as").is_none() {
        let mut binding = SemanticBinding::callable(CallableSignature {
            generic_arity: 1,
            type_parameter_names: vec!["T".into()],
            parameters: vec![parameter("value", Type::universal(), false)],
            result: Type::Generic(0),
            inferred_alternatives: Vec::new(),
            result_unproven: Some(true),
            parametric: false,
            bounds: Vec::new(),
        });
        binding.implicit = true;
        environment.declare("as".into(), binding);
    }
    // `cfg(key, fallback)` gives a configured value of its fallback's type,
    // as configuration converts strings to it: its result is unproven, so
    // each call checks it, and a configured value of another type throws
    // there rather than flowing on.
    if environment.lookup("cfg").is_none() {
        let mut binding = SemanticBinding::callable(CallableSignature {
            generic_arity: 1,
            type_parameter_names: vec!["T".into()],
            parameters: vec![
                parameter("key", Type::Str, false),
                parameter("fallback", Type::Generic(0), false),
            ],
            result: Type::Generic(0),
            inferred_alternatives: Vec::new(),
            result_unproven: Some(true),
            parametric: false,
            bounds: Vec::new(),
        });
        binding.implicit = true;
        environment.declare("cfg".into(), binding);
    }
}

/// Declares the enum type `name` and its binding, whose members are its
/// fieldless cases; [`declare_enum_payloads`] adds its payload cases.
fn declare_enum(environment: &mut Environment, expression: &Expr, module_name: Option<&str>) {
    let ExprKind::Enum {
        name,
        cases,
        type_parameters,
        payloads,
        ..
    } = &expression.kind
    else {
        return;
    };
    let mut identity =
        super::semantic::EnumIdentity::declared(expression.span.path.as_ref(), name.clone());
    if let Some(module) = module_name {
        identity.set_runtime_module(module.into());
    }
    let mut binding = SemanticBinding::value(Type::Map(None));
    for case in cases {
        binding.members.insert(
            case.clone(),
            SemanticBinding::value(Type::Enum(identity.clone(), Vec::new())),
        );
    }
    environment.declare_type(
        name.clone(),
        super::environment::TypeMember::Enum {
            identity,
            cases: cases.clone(),
            arity: type_parameters.len(),
            payloads: payloads.iter().map(|(case, _)| case.clone()).collect(),
        },
    );
    environment.declare(name.clone(), binding);
}

/// Makes each enum payload case a schema member of its enum's binding, as
/// `Result.Ok`, with fields typed once aliases are resolved. Its identity is
/// the enum's, qualified by the case, so its structs are the enum's values.
fn declare_enum_payloads(
    expressions: &[Expr],
    environment: &mut Environment,
) -> Result<(), SourceError> {
    for expression in expressions {
        let ExprKind::Enum {
            name,
            type_parameters,
            payloads,
            ..
        } = &expression.kind
        else {
            continue;
        };
        let Some(super::environment::TypeMember::Enum { identity, .. }) =
            environment.type_member(name).cloned()
        else {
            continue;
        };
        for (case, fields) in payloads {
            let mut schema =
                schema_binding(fields, type_parameters, environment, &[], &expression.span)?;
            // A generic enum's fieldless schema still takes its parameters.
            schema.schema_arity = type_parameters.len();
            schema.schema_identity = Some(identity.enum_case(case));
            register_schema(&schema);
            if let Some(binding) = environment.lookup_mut(name) {
                binding.members.insert(case.clone(), schema);
            }
        }
    }
    Ok(())
}

/// The type parameters a schema's field annotations may name: a generic
/// schema's own, or else those of the code around it.
fn schema_type_parameters<'a>(own: &'a [String], outer: &'a [String]) -> &'a [String] {
    if own.is_empty() { outer } else { own }
}

fn schema_binding(
    fields: &[super::ast::StructSchemaField],
    own_parameters: &[String],
    environment: &mut Environment,
    type_parameters: &[String],
    span: &SourceSpan,
) -> Result<SemanticBinding, SourceError> {
    let field_parameters = schema_type_parameters(own_parameters, type_parameters);
    let mut binding = SemanticBinding::value(Type::Schema);
    binding.schema_arity = own_parameters.len();
    binding.schema_identity = Some(SchemaIdentity::declared(
        format!("{}:{}:{}", span.path, span.line, span.column),
        "<schema>",
    ));
    for field in fields {
        let value_type = if let Some(annotation) = &field.annotation {
            resolve_static_annotation(
                annotation,
                field_parameters,
                &field.default.as_ref().map_or_else(
                    || SourceSpan::new("<schema>", 1, 1),
                    |default| default.span.clone(),
                ),
                environment,
            )?
        } else if let Some(default) = &field.default {
            // Construction and copying can replace a default, so like a
            // `var` initializer, a `nil` default means no value yet.
            match check_expression(default, environment, type_parameters)?.widen_unknown() {
                Type::Nil => Type::universal(),
                default_type => default_type,
            }
        } else {
            Type::Unknown
        };
        if field.default.is_none() {
            binding.required_fields.insert(field.name.clone());
        }
        binding
            .members
            .insert(field.name.clone(), SemanticBinding::value(value_type));
    }
    register_schema(&binding);
    Ok(binding)
}

/// Records the field types of `binding`'s schema, and of the schemas it
/// carries as a module, for comparing their structs with record types.
pub(super) fn register_schema(binding: &SemanticBinding) {
    if let Some(identity) = &binding.schema_identity {
        super::semantic::register_schema_fields(
            identity,
            binding.schema_arity,
            binding
                .members
                .iter()
                .map(|(name, field)| (name.clone(), field.value_type.clone()))
                .collect(),
        );
    }
    // A module carries its schemas, and an enum its payload cases' schemas.
    for member in binding.members.values().chain(&binding.schemas) {
        if member.module_binding || member.schema_identity.is_some() || !member.members.is_empty() {
            register_schema(member);
        }
    }
}

/// The schema of a struct of `value_type`, with a generic schema's field
/// types given its type arguments, unknown where it has none.
fn known_struct_schema(value_type: &Type, environment: &Environment) -> Option<SemanticBinding> {
    let Type::Struct(Some(identity), arguments) = value_type else {
        return None;
    };
    let mut schema = environment.schema_by_identity(identity)?;
    if schema.schema_arity > 0 {
        let substitutions = arguments.iter().cloned().enumerate().collect();
        for field in schema.members.values_mut() {
            field.value_type = super::semantic::substitute(&field.value_type, &substitutions);
        }
    }
    Some(schema)
}

fn known_struct_field_type(
    collection_type: &Type,
    expression: &ExprKind,
    environment: &Environment,
) -> Option<Type> {
    let ExprKind::Index { index, .. } = expression else {
        return None;
    };
    let ExprKind::Value(Value::Str(name)) = &index.kind else {
        return None;
    };
    known_struct_schema(collection_type, environment)
        .and_then(|schema| schema.members.get(name.as_ref()).cloned())
        .map(|field| field.value_type)
}

fn imported_modules(
    arguments: &[CallArgument],
    environment: &Environment,
) -> Option<SemanticBinding> {
    let mut result: HashMap<String, SemanticBinding> = HashMap::new();
    let mut type_members = HashMap::new();
    let mut schemas = Vec::new();
    for argument in arguments {
        let CallArgument::Positional(Expr {
            kind: ExprKind::Value(Value::Str(module_name)),
            ..
        }) = argument
        else {
            return None;
        };
        let snapshot = environment.import(module_name.as_ref())?;
        for (name, incoming) in &snapshot.exports {
            let mut incoming = incoming.clone();
            incoming.set_resource_runtime_module(module_name.as_ref());
            if module_name.as_ref() == "slug.std" {
                incoming.selection = match name.as_str() {
                    "filter" => Some(Selection::Every),
                    "find" => Some(Selection::First),
                    _ => None,
                };
            }
            let Some(existing) = result.get_mut(name) else {
                result.insert(name.clone(), incoming);
                continue;
            };
            if existing.callables.is_empty() || incoming.callables.is_empty() {
                continue;
            }
            for signature in &incoming.callables {
                if !existing
                    .callables
                    .iter()
                    .any(|existing| existing.has_same_input(signature))
                {
                    existing.callables.push(signature.clone());
                }
            }
        }
        for (name, member) in &snapshot.types {
            type_members
                .entry(name.clone())
                .or_insert_with(|| member.with_resource_runtime_module(module_name.as_ref()));
        }
        schemas.extend(snapshot.schemas.iter().cloned());
    }
    let module = SemanticBinding::module(result, type_members, schemas);
    register_schema(&module);
    Some(module)
}

fn bind_semantic_pattern(
    pattern: &Pattern,
    binding: &SemanticBinding,
    environment: &mut Environment,
) {
    super::stack::grow(|| match pattern {
        Pattern::Binding(name) => environment.declare(name.clone(), binding.clone()),
        Pattern::At { name, pattern } => {
            environment.declare(name.clone(), binding.clone());
            bind_semantic_pattern(pattern, binding, environment);
        }
        Pattern::Map { entries, .. } => {
            let schema = known_struct_schema(&binding.value_type, environment);
            for (key, pattern) in entries {
                let MapPatternKey::String(key) = key else {
                    continue;
                };
                // Naming a module's type, as `val {Result} = import(...)`,
                // brings the type as well as its value.
                if let (Some(member), Pattern::Binding(name)) =
                    (binding.type_members.get(key), pattern)
                {
                    environment.declare_type(name.clone(), member.clone());
                }
                if let Some(member) = binding
                    .members
                    .get(key)
                    .cloned()
                    .or_else(|| {
                        schema
                            .as_ref()
                            .and_then(|schema| schema.members.get(key))
                            .cloned()
                    })
                    .or_else(|| {
                        binding
                            .value_type
                            .record_field(key)
                            .cloned()
                            .map(SemanticBinding::value)
                    })
                {
                    bind_semantic_pattern(pattern, &member, environment);
                }
            }
        }
        Pattern::MapAll => {
            let members = if binding.members.is_empty() {
                known_struct_schema(&binding.value_type, environment)
                    .map(|schema| schema.members)
                    .unwrap_or_default()
            } else {
                binding.members.clone()
            };
            environment.record_selection((!members.is_empty()).then(|| members.keys()));
            for (name, member) in members {
                environment.declare(name, member);
            }
            for (name, member) in &binding.type_members {
                environment.declare_type(name.clone(), member.clone());
            }
        }
        // A destructured list binds its items as a match case does: a
        // tuple's in order, a list's by its element type.
        Pattern::List { .. } | Pattern::Typed { .. } => {
            bind_case_pattern(pattern, &binding.value_type, environment);
        }
        Pattern::Literal(_) | Pattern::Wildcard | Pattern::Pinned(_) | Pattern::EnumCase { .. } => {
        }
    });
}

fn check_pattern(
    pattern: &Pattern,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<(), SourceError> {
    super::stack::grow(|| match pattern {
        Pattern::At { pattern, .. } => check_pattern(pattern, environment, type_parameters),
        Pattern::Typed {
            pattern,
            annotation,
            span,
        } => {
            let constraint = kind_test(resolve_static_annotation(
                annotation,
                type_parameters,
                span,
                environment,
            )?);
            if !constraint.is_reifiable_match_constraint() {
                return Err(unreifiable_constraint(&constraint, span));
            }
            environment.record_pattern_constraint(span.as_ref().clone(), constraint);
            check_pattern(pattern, environment, type_parameters)
        }
        Pattern::List { items, .. } => {
            for item in items {
                check_pattern(item, environment, type_parameters)?;
            }
            Ok(())
        }
        Pattern::Map { entries, .. } => {
            for (key, value) in entries {
                if let MapPatternKey::Computed(key) = key {
                    check_expression(key, environment, type_parameters)?;
                }
                check_pattern(value, environment, type_parameters)?;
            }
            Ok(())
        }
        Pattern::Literal(_)
        | Pattern::Wildcard
        | Pattern::Binding(_)
        | Pattern::Pinned(_)
        | Pattern::MapAll
        | Pattern::EnumCase { .. } => Ok(()),
    })
}

fn check_case_pattern(
    pattern: &CasePattern,
    environment: &mut Environment,
    type_parameters: &[String],
    span: &SourceSpan,
) -> Result<Option<Type>, SourceError> {
    super::stack::grow(|| {
        let constraint = if let Some(constraint) = &pattern.constraint {
            let constraint = kind_test(resolve_static_annotation(
                constraint,
                type_parameters,
                span,
                environment,
            )?);
            if !constraint.is_reifiable_match_constraint() {
                return Err(unreifiable_constraint(&constraint, span));
            }
            Some(constraint)
        } else {
            None
        };
        check_pattern(&pattern.pattern, environment, type_parameters)?;
        Ok(constraint)
    })
}

/// A match constraint as a test of its value's kind where it names a bare
/// collection: under strict typing `list` resolves to `list<any|nil>` as an
/// annotation, but as a constraint it tests that the value is a list, and
/// the case binds what of the subject is one.
/// Whether, under strict typing, what a list or map pattern matches of a
/// value of `value_type` holds values of any type: as it does of an
/// `any|nil`, such as what an `onerror` handler catches.
fn matched_from_any(value_type: &Type) -> bool {
    super::semantic::strict_typing() && value_type.contains_part(&|part| matches!(part, Type::Any))
}

/// What branches of these types give together. Under strict typing a bare
/// kind beside the same kind of known contents, as an empty literal's `list`
/// beside a `list<str>`, is of the other's type, which an empty one is too:
/// a union keeps whichever sorts first, and that may be the bare kind.
fn join_branches(mut results: Vec<Type>) -> Type {
    if super::semantic::strict_typing() {
        let typed = |bare: &Type| {
            results.iter().any(|other| {
                matches!(
                    (bare, other),
                    (Type::List(None), Type::List(Some(_))) | (Type::Map(None), Type::Map(Some(_)))
                )
            })
        };
        let bare = results.iter().map(typed).collect::<Vec<_>>();
        let mut flags = bare.into_iter();
        results.retain(|_| !flags.next().unwrap_or(false));
    }
    Type::union(results)
}

/// A list literal subject's type as the tuple it is, of its items' types, as
/// for a function's `match` body, which matches the list of its arguments:
/// its length is known, though a list literal's type does not say so.
fn literal_subject(subject: Option<&Expr>, environment: &Environment) -> Option<Type> {
    let ExprKind::List(elements) = &subject?.kind else {
        return None;
    };
    elements
        .iter()
        .map(|element| match element {
            ListElement::Value(Expr {
                kind: ExprKind::Name(name),
                ..
            }) => environment
                .lookup(name)
                .map(|binding| binding.value_type.clone()),
            ListElement::Value(item) => environment.recorded_expression_type(&item.span),
            ListElement::Spread(_) => None,
        })
        .collect::<Option<Vec<_>>>()
        .map(Type::Tuple)
}

/// A non-exhaustive match's error, suggesting a last case for the rest: in
/// an `onerror` handler matching what it caught, `rethrown`, one that
/// rethrows it, and elsewhere one that gives `nil`, what the match gave
/// before every match had to be exhaustive. It is a suggestion, not a fix,
/// as the rest may want a case of its own.
fn non_exhaustive(
    message: String,
    expression: &Expr,
    cases: &[MatchCase],
    rethrown: Option<&str>,
) -> SourceError {
    let error = SourceError::semantic(
        SourceErrorCode::NonExhaustiveMatch,
        message,
        expression.span.clone(),
    )
    .with_extent(expression);
    let Some(last) = cases.last() else {
        return error;
    };
    let (advice, text) = match rethrown {
        Some(caught) => (
            format!(
                "add `_ => throw {caught}` as the last case to rethrow the errors this handler \
                 does not handle"
            ),
            format!("; _ => throw {caught}"),
        ),
        None => (
            "add `_ => nil` as the last case to give `nil` for the rest".into(),
            "; _ => nil".into(),
        ),
    };
    error.with_suggestion(
        advice,
        SourceEdit {
            range: SourceRange {
                start: last.end,
                end: last.end,
            },
            text,
        },
    )
}

/// The name a match subject reads from: `err` for `err`, `err.type`, or
/// `err[0]`.
fn subject_root(subject: Option<&Expr>) -> Option<&str> {
    match &subject?.kind {
        ExprKind::Name(name) => Some(name),
        ExprKind::Index { collection, .. } => subject_root(Some(collection)),
        _ => None,
    }
}

/// Under strict typing, a kind with nothing said of its contents, as a
/// bare `list` a case binds, holds values of any type, as the annotation
/// `list` does.
fn strict_kind(kind: Type) -> Type {
    if !super::semantic::strict_typing() {
        return kind;
    }
    let universal = || Box::new(Type::universal());
    match kind {
        Type::List(None) => Type::List(Some(universal())),
        Type::Map(None) => Type::Map(Some((Box::new(Type::Any), universal()))),
        Type::Task(None) => Type::Task(Some(universal())),
        Type::Channel(None) => Type::Channel(Some(universal())),
        other => other,
    }
}

fn kind_test(constraint: Type) -> Type {
    if !super::semantic::strict_typing() {
        return constraint;
    }
    let universal = Type::universal();
    match constraint {
        Type::List(Some(element)) if *element == universal => Type::List(None),
        Type::Map(Some((key, value))) if *key == Type::Any && *value == universal => {
            Type::Map(None)
        }
        Type::Task(Some(result)) if *result == universal => Type::Task(None),
        Type::Channel(Some(value)) if *value == universal => Type::Channel(None),
        other => other,
    }
}

/// The members of `value_type`, a union of tuple or record types, that
/// `pattern`, a list or map pattern with string literals among its items or
/// values, may match, when that is fewer than all.
fn pattern_members(pattern: &Pattern, value_type: &Type) -> Option<Type> {
    let Type::Union(members) = value_type.unfolded() else {
        return None;
    };
    let matching = members
        .iter()
        .filter(|member| pattern_may_match(pattern, member))
        .cloned()
        .collect::<Vec<_>>();
    (!matching.is_empty() && matching.len() < members.len()).then(|| Type::union(matching))
}

/// Whether a list or map pattern may match a value of `member`, a tuple or
/// record type, by the string literals among its items or values: each one
/// is of a type the member has there.
fn pattern_may_match(pattern: &Pattern, member: &Type) -> bool {
    let accepts = |tag: Option<&Type>, value: &Value| {
        tag.is_none_or(|tag| {
            literal_type(value).is_none_or(|literal| literal.is_assignable_to(tag))
        })
    };
    match (pattern, member.unfolded()) {
        (Pattern::List { items, rest }, Type::Tuple(elements)) => {
            (if rest.is_none() {
                elements.len() == items.len()
            } else {
                elements.len() >= items.len()
            }) && items
                .iter()
                .zip(&elements)
                .all(|(item, element)| match item {
                    Pattern::Literal(value) => accepts(Some(element), value),
                    _ => true,
                })
        }
        (Pattern::Map { entries, .. }, record @ Type::Record { .. }) => {
            entries.iter().all(|(key, value)| match (key, value) {
                (MapPatternKey::String(name), Pattern::Literal(value)) => {
                    accepts(record.record_field(name), value)
                }
                _ => true,
            })
        }
        // A map pattern matches only a map, record, or struct, and a list
        // pattern only a list, tuple, or bytes.
        (Pattern::Map { .. }, other) => !matches!(
            other,
            Type::Nil
                | Type::Bool
                | Type::Num
                | Type::Number(_)
                | Type::Str
                | Type::Text(_)
                | Type::Bytes
                | Type::List(_)
                | Type::Tuple(_)
                | Type::Function(_)
                | Type::Task(_)
                | Type::Channel(_)
        ),
        (Pattern::List { .. }, other) => !matches!(
            other,
            Type::Nil
                | Type::Bool
                | Type::Num
                | Type::Number(_)
                | Type::Str
                | Type::Text(_)
                | Type::Map(_)
                | Type::Record { .. }
                | Type::Struct(..)
                | Type::Function(_)
                | Type::Task(_)
                | Type::Channel(_)
        ),
        // Any other member, or pattern, may match.
        _ => true,
    }
}

/// The type a map pattern's `key` binds of a `value_type`: its record field,
/// the field every record of its union lists, its schema's member, or a map's
/// value.
fn map_pattern_field(
    value_type: &Type,
    key: &MapPatternKey,
    schema: Option<&SemanticBinding>,
    map_value: &Type,
) -> Type {
    let MapPatternKey::String(name) = key else {
        return map_value.clone();
    };
    if let Some(field) = value_type.record_field(name) {
        return field.clone();
    }
    if let Some(shared) = shared_record_field(value_type, name) {
        return shared;
    }
    schema
        .and_then(|schema| schema.members.get::<str>(name))
        .map_or(map_value, |member| &member.value_type)
        .clone()
}

/// The type of field `name` of a union of records that each list it: any of
/// theirs.
fn shared_record_field(value_type: &Type, name: &str) -> Option<Type> {
    let Type::Union(members) = value_type.unfolded() else {
        return None;
    };
    members
        .iter()
        .map(|member| member.unfolded().record_field(name).cloned())
        .collect::<Option<Vec<_>>>()
        .map(Type::union)
}

fn bind_case_pattern(pattern: &Pattern, value_type: &Type, environment: &mut Environment) {
    super::stack::grow(|| {
        // A list or map pattern with string literals in it narrows a union
        // of tuples or records to the members it may match, as `["buy", n]`
        // does `["buy", num]|["sell", str]` to its first.
        if let Some(narrowed) = pattern_members(pattern, value_type) {
            return bind_case_pattern(pattern, &narrowed, environment);
        }
        match pattern {
            Pattern::Binding(name) => {
                environment.declare(name.clone(), SemanticBinding::value(value_type.clone()));
            }
            Pattern::At { name, pattern } => {
                environment.declare(name.clone(), SemanticBinding::value(value_type.clone()));
                bind_case_pattern(pattern, value_type, environment);
            }
            // What matches is of the type named, and of the value's.
            Pattern::Typed { pattern, span, .. } => {
                let narrowed = match environment.pattern_constraint(span) {
                    Some(constraint) => strict_kind(
                        type_intersection(value_type, &constraint).unwrap_or(constraint),
                    ),
                    None => value_type.clone(),
                };
                bind_case_pattern(pattern, &narrowed, environment);
            }
            Pattern::List { items, rest } => {
                // A tuple's items bind its elements in order, and a rest the
                // ones after them.
                if let Type::Tuple(elements) = value_type
                    && (if rest.is_none() {
                        elements.len() == items.len()
                    } else {
                        elements.len() >= items.len()
                    })
                {
                    for (item, element) in items.iter().zip(elements) {
                        bind_case_pattern(item, element, environment);
                    }
                    if let Some(super::ast::RestPattern::Binding(name)) = rest {
                        environment.declare(
                            name.clone(),
                            SemanticBinding::value(Type::Tuple(elements[items.len()..].to_vec())),
                        );
                    }
                    return;
                }
                let widened = value_type.as_list();
                let universal = Type::universal();
                let element = match &widened {
                    Type::List(Some(element)) => element.as_ref(),
                    Type::Bytes => &Type::Num,
                    _ if matched_from_any(value_type) => &universal,
                    _ => &Type::Unknown,
                };
                for item in items {
                    bind_case_pattern(item, element, environment);
                }
                if let Some(super::ast::RestPattern::Binding(name)) = rest {
                    let rest_type = if matches!(value_type, Type::Bytes) {
                        Type::Bytes
                    } else {
                        Type::List(Some(Box::new(element.clone())))
                    };
                    environment.declare(name.clone(), SemanticBinding::value(rest_type));
                }
            }
            Pattern::Map { entries, rest, .. } => {
                let as_map = value_type.as_map();
                let universal = Type::universal();
                let (key, map_value) = match &as_map {
                    Type::Map(Some((key, value))) => (key.as_ref(), value.as_ref()),
                    _ if matched_from_any(value_type) => (&Type::Any, &universal),
                    _ => (&Type::Unknown, &Type::Unknown),
                };
                let schema = known_struct_schema(value_type, environment);
                for (map_key, pattern) in entries {
                    let value = map_pattern_field(value_type, map_key, schema.as_ref(), map_value);
                    bind_case_pattern(pattern, &value, environment);
                }
                if let Some(super::ast::RestPattern::Binding(name)) = rest {
                    environment.declare(
                        name.clone(),
                        SemanticBinding::value(Type::Map(Some((
                            Box::new(key.clone()),
                            Box::new(map_value.clone()),
                        )))),
                    );
                }
            }
            Pattern::Literal(_)
            | Pattern::Wildcard
            | Pattern::Pinned(_)
            | Pattern::MapAll
            | Pattern::EnumCase { .. } => {}
        }
    });
}

#[allow(clippy::too_many_lines)]
fn check_call(
    callee: &Expr,
    arguments: &[CallArgument],
    expression: &Expr,
    environment: &mut Environment,
    type_parameters: &[String],
    piped: Option<Type>,
) -> Result<Type, SourceError> {
    super::stack::grow(|| {
        // Its argument is a literal, already checked when the asset was read.
        if super::assets::is_asset(callee) {
            return Ok(Type::Bytes);
        }
        // An import whose module names are not all written out loads modules
        // the checker cannot know, so what it gives is a map of their
        // exports' values, of no type known here: each is converted with
        // `as` where it is used.
        if matches!(&callee.kind, ExprKind::Name(name) if name == "import")
            && environment
                .lookup("import")
                .is_none_or(|binding| binding.implicit)
            && !arguments.iter().all(|argument| {
                matches!(
                    argument,
                    CallArgument::Positional(Expr {
                        kind: ExprKind::Value(Value::Str(_)),
                        ..
                    })
                )
            })
        {
            for argument in arguments {
                let (CallArgument::Positional(value)
                | CallArgument::Named { value, .. }
                | CallArgument::Spread(value)) = argument;
                let name = check_expression(value, environment, type_parameters)?;
                require(&Type::Str, &name, &value.span)?;
            }
            return Ok(Type::Map(Some((
                Box::new(Type::Str),
                Box::new(Type::universal()),
            ))));
        }
        // A static import used as a value, as `me = import("selfref")`, is
        // the map of the module's exports, as its binding is.
        if super::semantic::strict_typing()
            && matches!(&callee.kind, ExprKind::Name(name) if name == "import")
            && environment
                .lookup("import")
                .is_none_or(|binding| binding.implicit)
            && let Some(module) = imported_modules(arguments, environment)
        {
            return Ok(module.value_type);
        }
        let callee_type = check_expression(callee, environment, type_parameters)?;
        // A function literal argument of a callee with one signature takes
        // its parameters' types from what the signature expects there, with
        // the type arguments the arguments before it give.
        let sole_signature = match &callee.kind {
            ExprKind::TypeApply { .. } => None,
            _ => expression_binding(callee, environment).and_then(|binding| {
                match binding.callables.as_slice() {
                    [signature] => Some(signature.clone()),
                    _ => None,
                }
            }),
        };
        if let Some(signature) = &sole_signature {
            note_key_parameters(signature, arguments, environment);
        }
        let expected_result = environment.expected_result(&expression.span).or_else(|| {
            sole_signature.as_ref().and_then(|signature| {
                accumulator_seed(
                    signature,
                    arguments,
                    piped.as_ref(),
                    environment,
                    type_parameters,
                )
            })
        });
        let mut actuals = piped.into_iter().collect::<Vec<_>>();
        let piped_count = actuals.len();
        for (position, argument) in arguments.iter().enumerate() {
            if let Some(signature) = &sole_signature {
                expect_function_argument(
                    signature,
                    piped_count + position,
                    argument,
                    &actuals,
                    expected_result.as_ref(),
                    environment,
                );
                // A parameter's type known before inference reaches what
                // makes the argument.
                if let CallArgument::Positional(value) = argument
                    && matches!(value.kind, ExprKind::Map(_) | ExprKind::List(_))
                    && let Some(parameter) = signature.parameters.get(piped_count + position)
                    && !parameter.variadic
                    && first_generic_parameter(&parameter.value_type).is_none()
                {
                    expect_down(value, &parameter.value_type, environment);
                }
            }
            let actual = check_argument(argument, environment, type_parameters)?;
            // An argument is what its parameter wants of it, where that is
            // known before inference: a literal its literal type, a list
            // literal its tuple.
            let actual = match (&sole_signature, argument) {
                (Some(signature), CallArgument::Positional(value)) => {
                    match signature.parameters.get(piped_count + position) {
                        Some(parameter)
                            if !parameter.variadic
                                && first_generic_parameter(&parameter.value_type).is_none() =>
                        {
                            as_expected_tuple(&parameter.value_type, value, actual, environment)
                        }
                        _ => actual,
                    }
                }
                _ => actual,
            };
            actuals.push(actual);
        }
        // A call through a generic function's function-typed parameter must
        // pass exactly what it takes, for the function to be parametric.
        if let ExprKind::Name(name) = &callee.kind
            && let Some(takes) = environment.through_parameter(name)
        {
            let exact = arguments
                .iter()
                .all(|argument| matches!(argument, CallArgument::Positional(_)))
                && actuals.len() == takes.len()
                && actuals
                    .iter()
                    .zip(&takes)
                    .all(|(actual, takes)| actual.is_exactly_assignable_to(takes));
            if !exact {
                environment.note_unparametric();
            }
        }
        let mut shapes = vec![ArgumentShape::Positional; actuals.len() - arguments.len()];
        shapes.extend(arguments.iter().map(|argument| match argument {
            CallArgument::Positional(_) => ArgumentShape::Positional,
            CallArgument::Named { name, .. } => ArgumentShape::Named(name),
            CallArgument::Spread(_) => ArgumentShape::Spread,
        }));
        let (name, binding, explicit) = match &callee.kind {
            ExprKind::Name(name) => (name.clone(), environment.lookup(name).cloned(), None),
            ExprKind::TypeApply { callee, arguments } => {
                let Some(binding) = expression_binding(callee, environment) else {
                    return Ok(Type::Unknown);
                };
                (callable_name(callee), Some(binding), Some(arguments))
            }
            _ => (
                callable_name(callee),
                expression_binding(callee, environment),
                None,
            ),
        };
        // A callee with no binding of its own, as a record's field `g.state`
        // or a call's result, is a function value of the type it has.
        let binding = binding.or_else(|| {
            matches!(callee_type.unfolded(), Type::Function(Some(_)))
                .then(|| SemanticBinding::value(callee_type.clone()))
        });
        let Some(binding) = binding else {
            return Ok(Type::Unknown);
        };
        if binding.callables.is_empty() {
            let result = check_function_value_call(
                &binding.value_type,
                &shapes,
                &actuals,
                &expression.span,
            )?;
            // A function value was checked only to be a function, so what
            // its type says it returns is checked when it does. Checks are
            // kept by where an expression starts, so a call of a call's
            // result, as `seer()(x, y)`, would check the inner call: it is
            // not checked.
            if !(callee.span == expression.span && matches!(callee.kind, ExprKind::Call { .. })) {
                environment.record_boundary_check(
                    &expression.span,
                    &Type::Unknown,
                    &result,
                    CheckPlace::CallResult,
                );
            }
            return Ok(result);
        }
        let callables = binding.callables.clone();
        if callables.len() > 1
            && shapes
                .iter()
                .any(|shape| matches!(shape, ArgumentShape::Spread))
        {
            return Err(SourceError::semantic(
                SourceErrorCode::NoMatchingOverload,
                format!("cannot resolve overload `{name}` with spread arguments"),
                expression.span.clone(),
            )
            .with_extent(expression));
        }
        let mut applicable = Vec::new();
        for signature in &callables {
            if let Some(candidate) = instantiate_candidate(
                signature,
                &shapes,
                &actuals,
                explicit,
                type_parameters,
                &expression.span,
                environment,
                callables.len() == 1,
                expected_result.as_ref().filter(|_| callables.len() == 1),
            )? {
                applicable.push(candidate);
            }
        }
        if applicable.is_empty() {
            if callables.len() == 1
                && shapes
                    .iter()
                    .any(|shape| matches!(shape, ArgumentShape::Spread))
            {
                // The runtime binder remains responsible for a dynamic spread's
                // arity. It cannot prove parameter or generic relationships, so
                // do not report a successfully instantiated callable here; but
                // a result that names no type parameter is what any call gives.
                let result = &callables[0].result;
                return Ok(
                    if first_generic_parameter(result).is_none() && !matches!(result, Type::Unknown)
                    {
                        result.clone()
                    } else {
                        Type::Unknown
                    },
                );
            }
            return Err(SourceError::semantic(
                SourceErrorCode::NoMatchingOverload,
                format!("no matching overload for `{name}`"),
                expression.span.clone(),
            )
            .with_extent(expression));
        }
        let most_specific = applicable
            .iter()
            .enumerate()
            .filter(|(index, candidate)| {
                !applicable.iter().enumerate().any(|(other_index, other)| {
                    index != &other_index && more_specific(other, candidate)
                })
            })
            .map(|(_, candidate)| candidate)
            .collect::<Vec<_>>();
        if most_specific.len() != 1 {
            return Err(SourceError::semantic(
                SourceErrorCode::AmbiguousOverload,
                format!("ambiguous overload for `{name}`"),
                expression.span.clone(),
            )
            .with_extent(expression));
        }
        if callables.len() > 1 {
            environment
                .record_selected_call(expression.span.clone(), most_specific[0].identity.clone());
        }
        if let ([signature], 0) = (callables.as_slice(), piped_count)
            && names_function(callee, environment)
            && binding.declared.is_none()
            && binding.function_kind != super::environment::FunctionKind::Foreign
            && (!binding.implicit
                || binding.function_kind == super::environment::FunctionKind::Predeclared)
        {
            let enters = enters_past_checks(signature, arguments);
            if enters {
                // It enters past the callee's entry checks, as a full `recur`
                // does, so it checks here each argument not proven to pass.
                for (index, (parameter, actual)) in
                    signature.parameters.iter().zip(&actuals).enumerate()
                {
                    environment.record_boundary_check(
                        &expression.span,
                        actual,
                        &parameter.value_type,
                        CheckPlace::Parameter {
                            name: parameter.label.clone().unwrap_or_default(),
                            index,
                            inferred: parameter.inferred,
                        },
                    );
                }
            }
            environment.record_proven_call(expression.span.clone(), enters);
        }
        if let [signature] = callables.as_slice()
            && signature.parametric
        {
            trust_closures(
                most_specific[0],
                arguments,
                &actuals,
                piped_count,
                environment,
            );
        }
        // A conversion, `value as Type`, is checked where it is written,
        // unless the checker proves its value is of the type already.
        let conversion = matches!(&callee.kind,
            ExprKind::TypeApply { callee, .. } if matches!(&callee.kind, ExprKind::Name(name) if name == "as"));
        if conversion
            && actuals.last().is_some_and(|actual| {
                !actual.contains_part(&|part| matches!(part, Type::Any | Type::Unknown))
                    && actual.is_exactly_assignable_to(&most_specific[0].result)
            })
        {
            return Ok(most_specific[0].result.clone());
        }
        let configuration = matches!(&callee.kind, ExprKind::Name(name) if name == "cfg")
            && environment
                .lookup("cfg")
                .is_some_and(|binding| binding.implicit);
        // A configured value replaces the fallback, as a `var`'s later value
        // does its first, so it need not keep a list literal's length or a
        // map literal's keys: its type is the fallback's, widened as a
        // `var`'s is.
        let widened;
        let selected = if configuration {
            widened = InstantiatedCandidate {
                result: most_specific[0].result.widen_literals(),
                ..most_specific[0].clone()
            };
            &widened
        } else {
            most_specific[0]
        };
        check_generic_result(
            &callables,
            selected,
            arguments,
            &actuals[..piped_count],
            expression,
            environment,
            if conversion {
                CheckPlace::Conversion
            } else if configuration {
                CheckPlace::Configuration
            } else {
                CheckPlace::CallResult
            },
        );
        if configuration {
            return Ok(selected.result.clone());
        }
        Ok(
            selected_by_predicate(callee, arguments, &most_specific[0].result, environment)
                .unwrap_or_else(|| most_specific[0].result.clone()),
        )
    })
}

/// What a call of `slug.std`'s `filter` or `find` gives, narrowed by its
/// predicate: the elements the predicate holds for are those its body,
/// holding, narrows its parameter to, as `fn(a) { a.kind == "war" }`
/// narrows a union of events to its `"war"` members, so `filter` gives a
/// list of them and `find` one of them or `nil`. `None` when the callee is
/// neither or the predicate narrows nothing.
///
/// The checker knows these two by what they do, not by a type that says it:
/// a generic `fn<T>(list<T>, fn<bool, T>):list<T>` may as well give the
/// elements its predicate fails. A type for predicates that narrow, as
/// TypeScript's `x is S`, would let any function say so; see
/// docs/planning/typed-slug.md.
fn selected_by_predicate(
    callee: &Expr,
    arguments: &[CallArgument],
    result: &Type,
    environment: &Environment,
) -> Option<Type> {
    let selection = expression_binding(callee, environment)?.selection?;
    let element = match (selection, result) {
        (Selection::Every, Type::List(Some(element))) => element.as_ref().clone(),
        (Selection::First, found) => found.without_nil(),
        _ => return None,
    };
    let (parameter, body) = arguments.iter().find_map(|argument| match argument {
        CallArgument::Positional(Expr {
            kind: ExprKind::Function {
                parameters, body, ..
            },
            ..
        }) => match parameters.as_slice() {
            [parameter] if !parameter.variadic => Some((parameter, body)),
            _ => None,
        },
        _ => None,
    })?;
    // The body's one expression is the predicate's condition; a body that
    // declares names first may rebind the parameter's.
    let condition = match &body.kind {
        ExprKind::Block(values) => match values.as_slice() {
            [value] => value,
            _ => return None,
        },
        _ => body.as_ref(),
    };
    let mut scoped = environment.clone();
    scoped.declare(
        parameter.name.clone(),
        SemanticBinding::value(element.clone()),
    );
    let (holds, _) = condition_facts(condition, &scoped);
    let narrowed = holds.into_iter().rev().find_map(|fact| match fact {
        FlowFact::Binding(name, narrowed) if name == parameter.name => Some(narrowed),
        _ => None,
    })?;
    if narrowed == element || !narrowed.is_assignable_to(&element) {
        return None;
    }
    Some(match selection {
        Selection::Every => Type::List(Some(Box::new(narrowed))),
        Selection::First => Type::union([narrowed, Type::Nil]),
    })
}

/// Records whether the generic function at `span`, with `body` and the
/// function-typed parameters `through`, is parametric: it passed them only
/// what they take, let none escape, and proved its result.
fn record_parametricity(
    scoped: &Environment,
    span: &SourceSpan,
    body: &Expr,
    through: &[(String, usize, Vec<Type>)],
) {
    let names = through
        .iter()
        .map(|(name, index, _)| (name.as_str(), *index))
        .collect::<Vec<_>>();
    scoped.record_parametric(
        span.clone(),
        !scoped.unparametric()
            && !scoped.result_unproven()
            && !parameters_escape(body, &names, false),
    );
}

/// A generic function's function-typed parameters, by name and position,
/// with the types each takes; none for a function that is not generic.
fn watched_parameters(
    parameters: &[Parameter],
    signature: &CallableSignature,
    type_parameters: &[String],
) -> Vec<(String, usize, Vec<Type>)> {
    if type_parameters.is_empty() {
        return Vec::new();
    }
    parameters
        .iter()
        .zip(&signature.parameters)
        .enumerate()
        .filter_map(|(index, (parameter, signature_parameter))| {
            match &signature_parameter.value_type {
                Type::Function(Some(types)) if !parameter.discard && !parameter.variadic => {
                    Some((parameter.name.clone(), index, types[1..].to_vec()))
                }
                _ => None,
            }
        })
        .collect()
}

/// Notes, for each function literal a call gives a parametric function,
/// whether it may go without checking its parameters: when every other
/// argument is proven to be of its parameter's type and the literal's result
/// of the one the function expects, the function passes the literal only
/// values from those.
fn trust_closures(
    candidate: &InstantiatedCandidate,
    arguments: &[CallArgument],
    actuals: &[Type],
    piped_count: usize,
    environment: &Environment,
) {
    if candidate.bound_types.len() < actuals.len()
        || !arguments
            .iter()
            .all(|argument| matches!(argument, CallArgument::Positional(_)))
    {
        return;
    }
    let literal = |index: usize| {
        index
            .checked_sub(piped_count)
            .and_then(|index| arguments.get(index))
            .and_then(|argument| match argument {
                CallArgument::Positional(value)
                    if matches!(value.kind, ExprKind::Function { .. }) =>
                {
                    Some(value)
                }
                _ => None,
            })
    };
    // A named function of one signature, taking just the values the callee
    // passes it, one of them checked deeply on entry: called through a
    // literal that calls it by name, it is not checked.
    let reference = |index: usize, expected: &Type| -> Option<(&Expr, usize)> {
        let CallArgument::Positional(value) = arguments.get(index.checked_sub(piped_count)?)?
        else {
            return None;
        };
        let ExprKind::Name(name) = &value.kind else {
            return None;
        };
        let binding = environment.lookup(name)?;
        let [signature] = binding.callables.as_slice() else {
            return None;
        };
        let Type::Function(Some(passed)) = expected else {
            return None;
        };
        let arity = passed.len().checked_sub(1)?;
        let fits = !binding.implicit
            && !matches!(
                binding.function_kind,
                super::environment::FunctionKind::Foreign
            )
            && signature.parameters.len() == arity
            && signature
                .parameters
                .iter()
                .all(|parameter| !parameter.variadic && !parameter.has_default)
            && signature
                .parameters
                .iter()
                .any(|parameter| checked_deeply(&parameter.value_type));
        fits.then_some((value, arity))
    };
    let others_proven = actuals
        .iter()
        .zip(&candidate.bound_types)
        .enumerate()
        .filter(|(index, expected)| {
            literal(*index).is_none() && reference(*index, expected.1).is_none()
        })
        .all(|(index, (actual, expected))| {
            // An empty start is of whatever collection the call made it.
            let empty = index
                .checked_sub(piped_count)
                .and_then(|index| arguments.get(index))
                .is_some_and(|argument| match argument {
                    CallArgument::Positional(value) => as_expected_empty(expected, value).is_some(),
                    _ => false,
                });
            empty || actual.is_proven_assignable_to(expected)
        });
    for (index, (actual, expected)) in actuals.iter().zip(&candidate.bound_types).enumerate() {
        if let Some((value, arity)) = reference(index, expected) {
            let trusted = others_proven && function_result_proven(actual, expected);
            environment.record_trusted_reference(value.span.clone(), trusted.then_some(arity));
            continue;
        }
        let Some(value) = literal(index) else {
            continue;
        };
        let result_proven = function_result_proven(actual, expected);
        environment.record_trusted_closure(value.span.clone(), others_proven && result_proven);
    }
}

/// Whether a function of type `actual` returns what `expected`, the function
/// type a parameter takes, says it returns.
fn function_result_proven(actual: &Type, expected: &Type) -> bool {
    match (actual, expected) {
        (Type::Function(Some(actual)), Type::Function(Some(expected))) => {
            actual.len() == expected.len() && actual[0].is_proven_assignable_to(&expected[0])
        }
        _ => false,
    }
}

/// Whether a parameter of `value_type` is checked on entry by more than its
/// kind: a collection with elements, a record, a tuple, or a function type.
fn checked_deeply(value_type: &Type) -> bool {
    match value_type.unfolded() {
        Type::Union(members) => members.iter().any(checked_deeply),
        Type::List(Some(_))
        | Type::Map(Some(_))
        | Type::Record { .. }
        | Type::Tuple(_)
        | Type::Function(Some(_)) => true,
        _ => false,
    }
}

/// Whether one of a generic function's function-typed `parameters`, by name
/// and position, escapes its `body`: is used other than called, given to a
/// `recur` in its own position, or piped into; inside a nested function at
/// all; or shadowed.
fn parameters_escape(body: &Expr, parameters: &[(&str, usize)], nested: bool) -> bool {
    let watched = |name: &str| parameters.iter().any(|(parameter, _)| *parameter == name);
    let named =
        |expression: &Expr| matches!(&expression.kind, ExprKind::Name(name) if watched(name));
    let escapes = |expression: &Expr| parameters_escape(expression, parameters, nested);
    let arguments_escape = |arguments: &[CallArgument]| {
        arguments.iter().any(|argument| match argument {
            CallArgument::Positional(value)
            | CallArgument::Named { value, .. }
            | CallArgument::Spread(value) => escapes(value),
        })
    };
    let shadows = |pattern: &Pattern| {
        let mut bound = Vec::new();
        pattern_binding_names(pattern, &mut bound);
        bound.iter().any(|name| watched(name))
    };
    super::stack::grow(|| {
        match &body.kind {
        ExprKind::Name(name) => watched(name),
        ExprKind::Call { callee, arguments } if named(callee) && !nested => {
            arguments_escape(arguments)
        }
        ExprKind::Binary {
            left,
            operator: Binary::Pipeline,
            right,
        } if !nested => match &right.kind {
            _ if named(right) => escapes(left),
            ExprKind::Call { callee, arguments } if named(callee) => {
                escapes(left) || arguments_escape(arguments)
            }
            _ => escapes(left) || escapes(right),
        },
        ExprKind::Recur(arguments) if !nested => {
            arguments.iter().enumerate().any(|(position, argument)| match argument {
                CallArgument::Positional(value)
                    if matches!(&value.kind, ExprKind::Name(name)
                        if parameters.iter().any(|(parameter, index)| parameter == name && *index == position)) =>
                {
                    false
                }
                CallArgument::Positional(value)
                | CallArgument::Named { value, .. }
                | CallArgument::Spread(value) => escapes(value),
            })
        }
        ExprKind::Function { parameters: inner, body: inner_body, .. } => {
            inner.iter().any(|parameter| watched(&parameter.name))
                || parameters_escape(inner_body, parameters, true)
        }
        // A function whose body is a `match` matches its arguments: the
        // subject lists its parameters, and a parameter escapes only if a
        // case binds its position.
        ExprKind::Match {
            subject: Some(subject),
            cases,
        } if subject_lists_parameters(subject, parameters)
            || matches!(&subject.kind, ExprKind::Name(name)
                if parameters.len() == 1 && parameters[0] == (name.as_str(), 0)) =>
        {
            cases.iter().any(|case| {
                case.patterns
                    .iter()
                    .any(|pattern| binds_watched(&pattern.pattern, subject, parameters))
                    || case.guard.as_ref().is_some_and(escapes)
                    || escapes(&case.value)
            })
        }
        ExprKind::Declare { pattern, .. } if shadows(pattern) => true,
        ExprKind::Match { cases, .. }
            if cases
                .iter()
                .any(|case| case.patterns.iter().any(|pattern| shadows(&pattern.pattern))) =>
        {
            true
        }
        _ => {
            let mut found = false;
            body.for_each_child(|child| found = found || escapes(child));
            found
        }
    }
    })
}

/// The map `expression` names, when it is an immutable binding's or its
/// constant fields', as `empire.kills`.
fn stable_path(expression: &Expr, environment: &Environment) -> Option<KeyPath> {
    match &expression.kind {
        ExprKind::Name(name) => {
            let binding = environment.lookup(name)?;
            binding.declared.is_none().then(|| KeyPath {
                root: name.clone(),
                binding: std::ptr::from_ref(binding) as usize,
                fields: Vec::new(),
            })
        }
        ExprKind::Index { collection, index } => {
            let ExprKind::Value(Value::Str(field)) = &index.kind else {
                return None;
            };
            let mut path = stable_path(collection, environment)?;
            path.fields.push(field.as_ref().to_owned());
            Some(path)
        }
        _ => None,
    }
}

/// The map whose keys `expression` lists: `keys(m)` for a stable `m`, or a
/// `val` bound to it.
fn keys_source(expression: &Expr, environment: &Environment) -> Option<KeyPath> {
    match &expression.kind {
        ExprKind::Call { callee, arguments } => match (&callee.kind, arguments.as_slice()) {
            (ExprKind::Name(name), [CallArgument::Positional(map)])
                if name == "keys" && environment.lookup(name).is_some_and(|keys| keys.implicit) =>
            {
                stable_path(map, environment)
            }
            _ => None,
        },
        ExprKind::Name(name) => environment.lookup(name)?.keys_of.as_deref().cloned(),
        _ => None,
    }
}

/// Whether `index` is one of the keys of the map at `path`: a parameter
/// ranging over them, or an element of a list of them.
fn is_key_of(index: &Expr, path: &KeyPath, environment: &Environment) -> bool {
    match &index.kind {
        ExprKind::Name(name) => environment
            .lookup(name)
            .and_then(|binding| binding.key_of.as_deref())
            .is_some_and(|of| of == path),
        ExprKind::Index { collection, .. } => {
            keys_source(collection, environment).is_some_and(|of| of == *path)
        }
        _ => false,
    }
}

/// Notes, for each function literal a call to the generic `signature`
/// gives, which parameters range over the keys of a map another argument
/// lists with `keys(m)`: those whose type is the element type of the
/// parameter that list is given to.
fn note_key_parameters(
    signature: &CallableSignature,
    arguments: &[CallArgument],
    environment: &Environment,
) {
    if signature.generic_arity == 0 {
        return;
    }
    let positional = |index: usize| match arguments.get(index) {
        Some(CallArgument::Positional(value)) => Some(value),
        _ => None,
    };
    let sources = signature
        .parameters
        .iter()
        .enumerate()
        .filter_map(|(index, parameter)| match &parameter.value_type {
            Type::List(Some(element)) => match element.as_ref() {
                Type::Generic(generic) => {
                    Some((*generic, keys_source(positional(index)?, environment)?))
                }
                _ => None,
            },
            _ => None,
        })
        .collect::<Vec<_>>();
    if sources.is_empty() {
        return;
    }
    for (index, parameter) in signature.parameters.iter().enumerate() {
        let (Some(value), Type::Function(Some(types))) = (positional(index), &parameter.value_type)
        else {
            continue;
        };
        if !matches!(value.kind, ExprKind::Function { .. }) {
            continue;
        }
        let keyed = types[1..]
            .iter()
            .enumerate()
            .filter_map(|(position, takes)| match takes {
                Type::Generic(generic) => sources
                    .iter()
                    .find(|(source, _)| source == generic)
                    .map(|(_, path)| (position, path.clone())),
                _ => None,
            })
            .collect::<Vec<_>>();
        if !keyed.is_empty() {
            environment.record_key_parameters(value.span.clone(), keyed);
        }
    }
}

/// Whether `subject` is the list of a function's parameters that a `match`
/// body matches, with each watched one of `parameters` in its own position.
fn subject_lists_parameters(subject: &Expr, parameters: &[(&str, usize)]) -> bool {
    let ExprKind::List(items) = &subject.kind else {
        return false;
    };
    parameters.iter().all(|(name, index)| {
        matches!(items.get(*index), Some(ListElement::Value(Expr { kind: ExprKind::Name(item), .. })) if item == name)
    })
}

/// Whether `pattern`, a case of a `match` body over `subject`, the
/// parameters, binds one of the watched `parameters`: a list pattern does
/// unless the item at its position, or the rest past its items, discards it;
/// any other pattern but `_` binds the arguments whole.
fn binds_watched(pattern: &Pattern, subject: &Expr, parameters: &[(&str, usize)]) -> bool {
    match (pattern, &subject.kind) {
        (Pattern::Wildcard, _) => false,
        (Pattern::List { items, rest }, ExprKind::List(_)) => {
            parameters.iter().any(|(_, index)| match items.get(*index) {
                Some(item) => {
                    !matches!(item, Pattern::Wildcard) && !matches!(item, Pattern::Literal(_))
                }
                None => matches!(rest, Some(super::ast::RestPattern::Binding(_))),
            })
        }
        _ => true,
    }
}

/// Whether `callee` names its function directly, so a call knows which it
/// calls: a name, or an imported module's member, as `empire.holder`, whose
/// exports are fixed when it is imported.
fn names_function(callee: &Expr, environment: &Environment) -> bool {
    match &callee.kind {
        ExprKind::Name(_) => true,
        ExprKind::Index { collection, index } => {
            matches!(&index.kind, ExprKind::Value(Value::Str(_)))
                && matches!(&collection.kind, ExprKind::Name(_))
                && expression_binding(collection, environment)
                    .is_some_and(|module| module.module_binding)
        }
        _ => false,
    }
}

/// Whether a call of `signature` with `arguments` may enter past the
/// callee's entry checks, checking where it is the arguments the checker
/// cannot prove: each parameter given, positionally. A generic callee,
/// whose checks depend on its type arguments, is left to make them.
fn enters_past_checks(signature: &CallableSignature, arguments: &[CallArgument]) -> bool {
    signature.generic_arity == 0
        && arguments.len() == signature.parameters.len()
        && arguments
            .iter()
            .all(|argument| matches!(argument, CallArgument::Positional(_)))
        && signature
            .parameters
            .iter()
            .all(|parameter| !parameter.variadic)
}

/// Records a check of a generic call's result where its callee cannot
/// vouch for it, at a type parameter: when the callee's result is unproven,
/// which a callee declared later in the module is only known to be once the
/// module is checked, or when a type argument may come from a function
/// value, whose type nothing enforced, as `map(xs, g)` for a `g` that was
/// only checked to be a function.
fn check_generic_result(
    callables: &[CallableSignature],
    selected: &InstantiatedCandidate,
    arguments: &[CallArgument],
    piped: &[Type],
    expression: &Expr,
    environment: &Environment,
    place: CheckPlace,
) {
    let Some(signature) = callables
        .iter()
        .find(|signature| signature.identity() == selected.identity)
    else {
        return;
    };
    if first_generic_parameter(&signature.result).is_none() {
        return;
    }
    let unproven_function = piped.iter().any(holds_function_signature)
        || arguments.iter().any(|argument| match argument {
            CallArgument::Positional(value) | CallArgument::Named { value, .. } => {
                is_unproven_function_value(value, environment)
            }
            CallArgument::Spread(_) => false,
        });
    let unproven = unproven_function || signature.result_unproven == Some(true);
    // A check here tests nothing of the enclosing function's own type
    // parameters, so where they appear in an unproven result, the enclosing
    // function's result is unproven too, and its callers check it: even a
    // bare `T`, which nothing here can test.
    if unproven
        && selected
            .result
            .contains_part(&|part| matches!(part, Type::Generic(_)))
    {
        environment.mark_result_unproven();
    }
    if selected.result.accepts_every_value() {
        return;
    }
    if !unproven {
        if signature.result_unproven.is_none() {
            environment.record_conditional_result(
                expression.span.clone(),
                selected.result.clone(),
                selected.identity.clone(),
            );
        }
        return;
    }
    environment.record_boundary_check(&expression.span, &Type::Unknown, &selected.result, place);
}

/// Whether `value` may hold a function whose type the checker has but
/// nothing enforced: one that is neither a function literal nor a declared
/// function, which are checked as they are defined, but has a function type,
/// as a parameter `g:fn<num, str>` does, or holds one.
fn is_unproven_function_value(value: &Expr, environment: &Environment) -> bool {
    if matches!(value.kind, ExprKind::Function { .. })
        || expression_binding(value, environment)
            .is_some_and(|binding| !binding.callables.is_empty())
    {
        return false;
    }
    environment
        .recorded_expression_type(&value.span)
        .is_some_and(|value_type| holds_function_signature(&value_type))
}

/// Whether a value of `value_type` is, or holds, a function of known type.
fn holds_function_signature(value_type: &Type) -> bool {
    match value_type {
        Type::Function(signature) => signature.is_some(),
        Type::List(Some(value)) | Type::Task(Some(value)) | Type::Channel(Some(value)) => {
            holds_function_signature(value)
        }
        Type::Map(Some((key, value))) => {
            holds_function_signature(key) || holds_function_signature(value)
        }
        Type::Tuple(values) | Type::Union(values) => values.iter().any(holds_function_signature),
        Type::Record { fields, .. } => fields
            .iter()
            .any(|(_, value)| holds_function_signature(value)),
        Type::Struct(_, arguments) | Type::Enum(_, arguments) => {
            arguments.iter().any(holds_function_signature)
        }
        // A recursive type holds one when its body does: a reference to
        // itself there adds nothing, and unfolding it would never end.
        Type::Recursive { body, .. } => holds_function_signature(body),
        _ => false,
    }
}

/// Notes, for a function whose declared result `expected` has a type
/// parameter, whether `actual` proves it there.
/// Checks that `body`, which completes with `completed`, gives the result
/// `expected` its function declares, and notes where it must be checked.
fn check_declared_result(
    span: &SourceSpan,
    body: &Expr,
    expected: &Type,
    completed: &Type,
    environment: &Environment,
) -> Result<(), SourceError> {
    let result = result_expression(body);
    let completed = as_expected_tuple(expected, result, completed.clone(), environment);
    // A value of no known kind given back as a type parameter, as
    // `assertType` does, is narrowed by each caller's check of the result it
    // instantiates.
    let narrowed = matches!(expected, Type::Generic(_)) && is_any_value(&completed);
    if !narrowed {
        require(expected, &completed, &result.span).map_err(|error| {
            let error = error.with_extent(result);
            if *expected == Type::Nil {
                end_with_nil(error, result)
            } else {
                error
            }
        })?;
    }
    environment.record_boundary_check(span, &completed, expected, CheckPlace::Result);
    note_generic_result(environment, &completed, expected);
    Ok(())
}

/// Whether `value_type` is `any` or `any|nil`: a value of no known kind.
fn is_any_value(value_type: &Type) -> bool {
    match value_type {
        Type::Any => true,
        Type::Union(members) => {
            members.iter().any(|member| matches!(member, Type::Any))
                && members
                    .iter()
                    .all(|member| matches!(member, Type::Any | Type::Nil))
        }
        _ => false,
    }
}

fn note_generic_result(environment: &Environment, actual: &Type, expected: &Type) {
    if first_generic_parameter(expected).is_some() {
        environment.note_result(actual, expected);
    }
}

fn check_function_value_call(
    value_type: &Type,
    shapes: &[ArgumentShape<'_>],
    actuals: &[Type],
    span: &SourceSpan,
) -> Result<Type, SourceError> {
    let Type::Function(Some(signature)) = value_type else {
        // Under strict typing a function of unknown parameters, as a bare
        // `fn`, gives a value of any type, which is narrowed before use.
        return Ok(if super::semantic::strict_typing() {
            Type::universal()
        } else {
            Type::Unknown
        });
    };
    let Some((result, parameters)) = signature.split_first() else {
        return Ok(Type::Unknown);
    };
    if shapes
        .iter()
        .any(|shape| !matches!(shape, ArgumentShape::Positional))
    {
        return Ok(Type::Unknown);
    }
    // Structural function types retain only a result and positional parameter
    // types. They cannot prove whether omitted inputs have defaults or whether
    // a variadic parameter accepts extras, so an arity mismatch stays dynamic.
    if actuals.len() != parameters.len() {
        return Ok(Type::Unknown);
    }
    for (expected, actual) in parameters.iter().zip(actuals) {
        require(expected, &actual.clone().widen_unknown(), span)?;
    }
    Ok(result.clone().widen_unknown())
}

fn callable_name(expression: &Expr) -> String {
    match &expression.kind {
        ExprKind::Name(name) => name.clone(),
        ExprKind::Index { index, .. } => match &index.kind {
            ExprKind::Value(Value::Str(name)) => name.to_string(),
            _ => "<computed>".into(),
        },
        _ => "<callable>".into(),
    }
}

/// Records the parameter types `signature` expects of `argument` when it is a
/// function literal at `position`, filling in type arguments from the
/// arguments before it, `earlier`.
fn expect_function_argument(
    signature: &CallableSignature,
    position: usize,
    argument: &CallArgument,
    earlier: &[Type],
    expected_result: Option<&Type>,
    environment: &Environment,
) {
    let (value, parameter) = match argument {
        CallArgument::Positional(value) => (value, signature.parameters.get(position)),
        CallArgument::Named { name, value } => (
            value,
            signature
                .parameters
                .iter()
                .find(|parameter| parameter.label.as_deref() == Some(name.as_str())),
        ),
        CallArgument::Spread(_) => return,
    };
    let (ExprKind::Function { .. }, Some(parameter)) = (&value.kind, parameter) else {
        return;
    };
    if parameter.variadic {
        return;
    }
    let mut substitutions = expected_result.map_or_else(HashMap::new, |expected| {
        expected_seed(signature, earlier, expected, &value.span)
    });
    for (earlier_parameter, actual) in signature.parameters.iter().zip(earlier) {
        if earlier_parameter.variadic || is_dynamic_operation_type(actual) {
            continue;
        }
        // A mismatch is reported when the call is checked.
        let _ = infer(
            &earlier_parameter.value_type,
            actual,
            &mut substitutions,
            &value.span,
        );
    }
    let expected = super::semantic::substitute(&parameter.value_type, &substitutions);
    if let Type::Function(Some(types)) = expected
        && let Some((result, parameters)) = types.split_first()
    {
        environment.expect_parameters(value.span.clone(), parameters.to_vec());
        if first_generic_parameter(result).is_none() {
            environment.expect_literal_result(value.span.clone(), result.clone());
        }
    }
}

/// The result a call of `signature` gives when an empty literal stands for
/// the type parameter it returns, as the start of `reduce(xs, [], fn(acc, x)
/// { acc :+ x })`: what the function literal argument makes of it, so the
/// accumulator is the `list<T>` it builds rather than a bare `list`. Found
/// by checking the arguments twice in trials, with the empty start and then
/// with what that gave, which the literal must keep; `None` otherwise, and
/// inside a trial, so nested folds are not checked again for each.
fn accumulator_seed(
    signature: &CallableSignature,
    arguments: &[CallArgument],
    piped: Option<&Type>,
    environment: &Environment,
    type_parameters: &[String],
) -> Option<Type> {
    if environment.in_trial() || signature.generic_arity == 0 {
        return None;
    }
    let Type::Generic(returned) = signature.result else {
        return None;
    };
    let offset = usize::from(piped.is_some());
    let positional = arguments
        .iter()
        .map(|argument| match argument {
            CallArgument::Positional(value) => Some(value),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    // The empty start as a collection of nothing, which what is added to it
    // then says the elements of.
    let empty_start = positional.iter().enumerate().find_map(|(index, value)| {
        let start = match &value.kind {
            ExprKind::List(items) if items.is_empty() => {
                Type::List(Some(Box::new(Type::Never)))
            }
            ExprKind::Map(entries) if entries.is_empty() => {
                Type::Map(Some((Box::new(Type::Never), Box::new(Type::Never))))
            }
            _ => return None,
        };
        signature
            .parameters
            .get(index + offset)
            .is_some_and(|parameter| matches!(parameter.value_type, Type::Generic(index) if index == returned))
            .then_some(start)
    });
    let literal = positional
        .iter()
        .any(|value| matches!(value.kind, ExprKind::Function { .. }));
    let start = empty_start.filter(|_| literal)?;
    // What the function literal given a parameter that returns the
    // accumulator, `fn<A, ...>`, returns, checked with `seed` for it.
    let result_with = |seed: &Type| -> Option<Type> {
        let mut trial = environment.trial(HashMap::new());
        let mut actuals = piped.into_iter().cloned().collect::<Vec<_>>();
        let mut made = None;
        for (position, argument) in arguments.iter().enumerate() {
            expect_function_argument(
                signature,
                offset + position,
                argument,
                &actuals,
                Some(seed),
                &trial,
            );
            let actual = check_argument(argument, &mut trial, type_parameters).ok()?;
            if let Some(Type::Function(Some(types))) = signature
                .parameters
                .get(offset + position)
                .map(|parameter| &parameter.value_type)
                && matches!(types.first(), Some(Type::Generic(index)) if *index == returned)
                && let Type::Function(Some(returns)) = &actual
            {
                made = returns.first().cloned();
            }
            actuals.push(actual);
        }
        made
    };
    let first = result_with(&start)?;
    if mentions(&first, &|part| {
        is_undetermined(part) || is_dynamic_operation_type(part) || matches!(part, Type::Never)
    }) {
        return None;
    }
    let kept = result_with(&first)?;
    kept.is_proven_assignable_to(&first).then_some(first)
}

/// Whether `value_type` or a list, map, tuple, or union member in it is
/// `what`: `never`, as a collection of nothing holds, or unknown, which an
/// accumulator gains nothing from.
fn mentions(value_type: &Type, what: &dyn Fn(&Type) -> bool) -> bool {
    what(value_type)
        || match value_type {
            Type::List(Some(element)) => mentions(element, what),
            Type::Map(Some((key, value))) => mentions(key, what) || mentions(value, what),
            Type::Tuple(elements) | Type::Union(elements) => {
                elements.iter().any(|element| mentions(element, what))
            }
            _ => false,
        }
}

/// The type arguments the type an annotation gives a call's result
/// determines and its non-function arguments do not, as the accumulator of
/// `val names:list<str> = reduce(xs, [], f)`, which `[]` leaves open. An
/// argument that says more wins: `find([nil, 3], f)` keeps `num|nil`.
fn expected_seed(
    signature: &CallableSignature,
    actuals: &[Type],
    expected: &Type,
    span: &SourceSpan,
) -> HashMap<usize, Type> {
    let mut from_arguments = HashMap::new();
    for (parameter, actual) in signature.parameters.iter().zip(actuals) {
        if parameter.variadic
            || is_dynamic_operation_type(actual)
            || matches!(actual, Type::Function(_))
        {
            continue;
        }
        let _ = infer(&parameter.value_type, actual, &mut from_arguments, span);
    }
    let mut from_expected = HashMap::new();
    let _ = infer(&signature.result, expected, &mut from_expected, span);
    from_expected
        .into_iter()
        .filter(|(index, _)| from_arguments.get(index).is_none_or(is_undetermined))
        .collect()
}

/// Whether inference learned nothing of a type argument's contents: an
/// unknown, or a collection of unknown elements, as `[]` gives.
fn is_undetermined(value_type: &Type) -> bool {
    matches!(
        value_type,
        Type::Unknown
            | Type::List(None)
            | Type::Map(None)
            | Type::Function(None)
            | Type::Task(None)
            | Type::Channel(None)
    )
}

fn check_argument(
    argument: &CallArgument,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    super::stack::grow(|| {
        let value = match argument {
            CallArgument::Positional(value)
            | CallArgument::Named { value, .. }
            | CallArgument::Spread(value) => value,
        };
        check_expression(value, environment, type_parameters)
    })
}

#[derive(Clone)]
struct InstantiatedCandidate {
    bound_types: Vec<Type>,
    generic_arity: usize,
    non_variadic: bool,
    uses_empty_variadic: bool,
    result: Type,
    identity: CallableIdentity,
}

#[derive(Clone, Copy)]
enum ArgumentShape<'a> {
    Positional,
    Named(&'a str),
    Spread,
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn instantiate_candidate(
    signature: &CallableSignature,
    arguments: &[ArgumentShape<'_>],
    actuals: &[Type],
    explicit: Option<&Vec<TypeAnnotation>>,
    type_parameters: &[String],
    span: &SourceSpan,
    environment: &Environment,
    report_mismatch: bool,
    expected_result: Option<&Type>,
) -> Result<Option<InstantiatedCandidate>, SourceError> {
    let mut substitutions = if explicit.is_none()
        && let Some(expected) = expected_result
    {
        expected_seed(signature, actuals, expected, span)
    } else {
        HashMap::new()
    };
    if let Some(explicit) = explicit {
        if explicit.len() != signature.generic_arity {
            if report_mismatch {
                return Err(SourceError::semantic(
                    SourceErrorCode::InvalidTypeArguments,
                    "wrong number of type arguments",
                    span.clone(),
                ));
            }
            return Ok(None);
        }
        for (index, value) in explicit.iter().enumerate() {
            let value = resolve_static_annotation(value, type_parameters, span, environment)?;
            substitutions.insert(index, value);
        }
    }
    let Some(bound) = bind_arguments(&signature.parameters, arguments, actuals) else {
        return Ok(None);
    };
    if !signature.inferred_alternatives.is_empty()
        && bound.values.len() == signature.parameters.len()
        && !bound
            .values
            .iter()
            .any(|(_, _, actual)| is_dynamic_operation_type(actual))
    {
        let mut alternative_actuals = vec![Type::Unknown; signature.parameters.len()];
        for (index, _, actual) in &bound.values {
            alternative_actuals[*index] = (*actual).clone();
        }
        let alternatives = signature
            .inferred_alternatives
            .iter()
            .filter_map(|alternative| alternative.instantiate(&alternative_actuals))
            .collect::<Vec<_>>();
        if alternatives.len() != 1 {
            if report_mismatch {
                return Err(SourceError::semantic(
                    SourceErrorCode::NoMatchingOverload,
                    if alternatives.is_empty() {
                        "no inferred overload alternative matches the call"
                    } else {
                        "ambiguous inferred overload alternative"
                    },
                    span.clone(),
                ));
            }
            return Ok(None);
        }
        let (bound_types, result) = alternatives.into_iter().next().expect("one alternative");
        return Ok(Some(InstantiatedCandidate {
            bound_types,
            generic_arity: signature.generic_arity,
            non_variadic: !signature
                .parameters
                .last()
                .is_some_and(|parameter| parameter.variadic),
            uses_empty_variadic: bound.uses_empty_variadic,
            result,
            identity: signature.identity(),
        }));
    }
    for (_, parameter, actual) in &bound.values {
        let actual = (*actual).clone();
        if is_dynamic_operation_type(&actual) {
            continue;
        }
        if let Err(error) = infer(&parameter.value_type, &actual, &mut substitutions, span) {
            if report_mismatch {
                if let Some(index) = first_generic_parameter(&parameter.value_type)
                    && let Some(inferred) = substitutions.get(&index)
                {
                    let name = signature
                        .type_parameter_names
                        .get(index)
                        .cloned()
                        .unwrap_or_else(|| format!("T{index}"));
                    let message = format!(
                        "{} (generic {name} was inferred as {})",
                        error.message,
                        inferred.diagnostic_display()
                    );
                    return Err(SourceError {
                        expected: error.expected,
                        actual: error.actual,
                        ..SourceError::semantic(error.code, message, span.clone())
                    });
                }
                return Err(error);
            }
            return Ok(None);
        }
    }
    // A bounded type argument is its literal's type widened, and must meet
    // its bound.
    for (index, bound) in signature.bounds.iter().enumerate() {
        let (Some(bound), Some(argument)) = (bound, substitutions.get(&index)) else {
            continue;
        };
        let argument = argument.widen_literal_record();
        if !is_dynamic_operation_type(&argument) && !argument.meets_bound(bound) {
            if report_mismatch {
                let name = signature
                    .type_parameter_names
                    .get(index)
                    .cloned()
                    .unwrap_or_else(|| format!("T{index}"));
                return Err(SourceError::semantic(
                    SourceErrorCode::TypeMismatch,
                    format!(
                        "{} does not meet {name}'s bound {bound}: it must have each field the \
                         bound lists, of exactly its type",
                        argument.diagnostic_display()
                    ),
                    span.clone(),
                ));
            }
            return Ok(None);
        }
        substitutions.insert(index, argument);
    }
    let bound_types = bound
        .values
        .iter()
        .map(|(_, parameter, _)| substitute(&parameter.value_type, &substitutions).widen_unknown())
        .collect();
    Ok(Some(InstantiatedCandidate {
        bound_types,
        generic_arity: signature.generic_arity,
        non_variadic: !signature
            .parameters
            .last()
            .is_some_and(|parameter| parameter.variadic),
        uses_empty_variadic: bound.uses_empty_variadic,
        result: substitute(&signature.result, &substitutions),
        identity: signature.identity(),
    }))
}

fn first_generic_parameter(value_type: &Type) -> Option<usize> {
    match value_type {
        Type::Generic(index) => Some(*index),
        Type::List(Some(value)) | Type::Task(Some(value)) | Type::Channel(Some(value)) => {
            first_generic_parameter(value)
        }
        Type::Map(Some((key, value))) => {
            first_generic_parameter(key).or_else(|| first_generic_parameter(value))
        }
        Type::Function(Some(values))
        | Type::Tuple(values)
        | Type::Union(values)
        | Type::AliasApplication(_, values) => values.iter().find_map(first_generic_parameter),
        Type::Recursive { body, .. } => first_generic_parameter(body),
        Type::Record { fields, .. } => fields
            .iter()
            .find_map(|(_, value)| first_generic_parameter(value)),
        Type::Struct(_, arguments) | Type::Enum(_, arguments) => {
            arguments.iter().find_map(first_generic_parameter)
        }
        Type::Never
        | Type::Unknown
        | Type::Any
        | Type::Nil
        | Type::Bool
        | Type::Num
        | Type::Str
        | Type::Text(_)
        | Type::Number(_)
        | Type::Bytes
        | Type::Resource(_)
        | Type::List(None)
        | Type::Map(None)
        | Type::Function(None)
        | Type::Task(None)
        | Type::Channel(None)
        | Type::Schema
        | Type::RecursionVar(_) => None,
    }
}

struct BoundArguments<'a> {
    values: Vec<(usize, &'a CallableParameter, &'a Type)>,
    uses_empty_variadic: bool,
}

fn bind_arguments<'a>(
    parameters: &'a [CallableParameter],
    arguments: &[ArgumentShape<'_>],
    actuals: &'a [Type],
) -> Option<BoundArguments<'a>> {
    if arguments
        .iter()
        .any(|argument| matches!(argument, ArgumentShape::Spread))
    {
        // Positional arguments for at least the fixed parameters, the rest
        // of them the variadic parameter's, then one spread of a typed list,
        // whose elements it takes too: `statement.query(prepared,
        // ...parameters)`, or `log("tag:", ...values)`.
        let variadic = parameters.len().checked_sub(1)?;
        if let Some((ArgumentShape::Spread, leading)) = arguments.split_last()
            && leading
                .iter()
                .all(|argument| matches!(argument, ArgumentShape::Positional))
            && parameters[variadic].variadic
            && leading.len() >= variadic
            && let Type::List(Some(element)) = &actuals[leading.len()]
        {
            let mut values = actuals
                .iter()
                .take(leading.len())
                .enumerate()
                .map(|(index, actual)| {
                    let at = index.min(variadic);
                    (at, &parameters[at], actual)
                })
                .collect::<Vec<_>>();
            values.push((variadic, &parameters[variadic], element.as_ref()));
            return Some(BoundArguments {
                values,
                uses_empty_variadic: false,
            });
        }
        return None;
    }
    let variadic = parameters
        .last()
        .is_some_and(|parameter| parameter.variadic);
    let fixed = parameters.len() - usize::from(variadic);
    let mut assigned = vec![false; parameters.len()];
    let mut bound = Vec::new();
    let mut positional = 0usize;
    let mut variadic_supplied = false;
    for (argument, actual) in arguments.iter().zip(actuals) {
        let index = match argument {
            ArgumentShape::Positional => {
                let index = if positional < fixed {
                    positional
                } else if variadic {
                    parameters.len() - 1
                } else {
                    return None;
                };
                positional += 1;
                if index < fixed {
                    assigned[index] = true;
                } else {
                    variadic_supplied = true;
                }
                index
            }
            ArgumentShape::Named(name) => {
                let index = parameters
                    .iter()
                    .position(|parameter| parameter.label.as_deref() == Some(*name))?;
                if assigned[index] {
                    return None;
                }
                assigned[index] = true;
                if parameters[index].variadic {
                    variadic_supplied = true;
                }
                index
            }
            ArgumentShape::Spread => unreachable!("spread calls were handled above"),
        };
        // A variadic parameter given by name takes a list of its values, as
        // `collect(rest = [2, 3])`, so the list's elements are its arguments.
        let actual = match (argument, actual) {
            (ArgumentShape::Named(_), Type::List(Some(element))) if parameters[index].variadic => {
                element.as_ref()
            }
            _ => actual,
        };
        bound.push((index, &parameters[index], actual));
    }
    if parameters
        .iter()
        .enumerate()
        .any(|(index, parameter)| !assigned[index] && !parameter.has_default && !parameter.variadic)
    {
        return None;
    }
    Some(BoundArguments {
        values: bound,
        uses_empty_variadic: variadic && !variadic_supplied,
    })
}

fn more_specific(left: &InstantiatedCandidate, right: &InstantiatedCandidate) -> bool {
    if left.bound_types.len() != right.bound_types.len()
        || !left
            .bound_types
            .iter()
            .zip(&right.bound_types)
            .all(|(left, right)| left.is_assignable_to(right))
    {
        return false;
    }
    let type_or_generic_more_specific = left
        .bound_types
        .iter()
        .zip(&right.bound_types)
        .any(|(left, right)| !right.is_assignable_to(left))
        || left.generic_arity < right.generic_arity;
    type_or_generic_more_specific || (left.non_variadic && right.uses_empty_variadic)
}

fn infer(
    expected: &Type,
    actual: &Type,
    substitutions: &mut HashMap<usize, Type>,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    if let Type::Generic(index) = expected {
        if matches!(actual, Type::Unknown) {
            return Ok(());
        }
        // A type argument may include `nil`: `T` is then `str|nil`, and a
        // body cannot assume a `T` is not `nil`.
        if let Some(previous) = substitutions.get(index) {
            // `nil` where `T` is known widens it, so `or(result, nil)` is a
            // `T|nil`; any other disagreement is an error.
            if !actual.is_assignable_to(previous)
                && (*actual == Type::Nil || *previous == Type::Nil)
            {
                let widened = Type::union([previous.clone(), actual.clone()]);
                substitutions.insert(*index, widened);
                return Ok(());
            }
            return require(previous, actual, span);
        }
        substitutions.insert(*index, actual.clone());
        return Ok(());
    }
    if matches!(expected, Type::Map(_)) && matches!(actual, Type::Record { map: true, .. }) {
        return infer(expected, &actual.as_map(), substitutions, span);
    }
    if let Type::Record {
        fields: expected_fields,
        map: false,
    } = expected
        && let Type::Record { .. } = actual
    {
        // A field that does not conform is reported with the whole record.
        for (name, expected) in expected_fields.iter() {
            if let Some(actual) = actual.record_field(name) {
                let _ = infer(expected, actual, substitutions, span);
            }
        }
        return require(&substitute(expected, substitutions), actual, span);
    }
    match (expected, actual) {
        (Type::Union(expected), actual) => infer_union(expected, actual, substitutions, span),
        (Type::List(Some(expected)), Type::List(Some(actual))) => {
            infer(expected, actual, substitutions, span)
        }
        (Type::List(Some(_)), Type::Tuple(_)) => {
            infer(expected, &actual.as_list(), substitutions, span)
        }
        (Type::Channel(Some(expected)), Type::Channel(Some(actual))) => {
            infer_channel_payload(expected, actual, substitutions, span)
        }
        (Type::Task(Some(expected)), Type::Task(Some(actual))) => {
            infer_task_payload(expected, actual, substitutions, span)
        }
        (
            Type::Map(Some((expected_key, expected_value))),
            Type::Map(Some((actual_key, actual_value))),
        ) => {
            infer(expected_key, actual_key, substitutions, span)?;
            infer(expected_value, actual_value, substitutions, span)
        }
        (Type::Enum(expected_enum, expected), Type::Enum(actual_enum, actual))
            if expected_enum == actual_enum && expected.len() == actual.len() =>
        {
            for (expected, actual) in expected.iter().zip(actual) {
                infer(expected, actual, substitutions, span)?;
            }
            Ok(())
        }
        // A payload case's struct shares its enum's type parameters.
        (Type::Enum(expected_enum, expected), Type::Struct(Some(case), actual))
            if case.case_enum().as_ref() == Some(expected_enum)
                && expected.len() == actual.len() =>
        {
            for (expected, actual) in expected.iter().zip(actual) {
                infer(expected, actual, substitutions, span)?;
            }
            Ok(())
        }
        (
            Type::Struct(Some(expected_schema), expected),
            Type::Struct(Some(actual_schema), actual),
        ) if expected_schema == actual_schema && expected.len() == actual.len() => {
            for (expected, actual) in expected.iter().zip(actual) {
                infer(expected, actual, substitutions, span)?;
            }
            Ok(())
        }
        (Type::Tuple(expected), Type::Tuple(actual)) if expected.len() == actual.len() => {
            for (expected, actual) in expected.iter().zip(actual) {
                infer(expected, actual, substitutions, span)?;
            }
            Ok(())
        }
        // A function's result is covariant and its parameters contravariant:
        // one that accepts more than a parameter's type will do.
        (Type::Function(Some(expected)), Type::Function(Some(actual)))
            if expected.len() == actual.len() =>
        {
            let mut pairs = expected.iter().zip(actual);
            if let Some((expected, actual)) = pairs.next() {
                infer(expected, actual, substitutions, span)?;
            }
            for (expected, actual) in pairs {
                infer_parameter(expected, actual, substitutions, span)?;
            }
            Ok(())
        }
        _ => require(&substitute(expected, substitutions), actual, span),
    }
}

/// Infers from a function argument's parameter type `actual` at a position
/// whose type is `expected`: the parameter must accept every value of
/// `expected`, so a type argument already known need only conform to it.
fn infer_parameter(
    expected: &Type,
    actual: &Type,
    substitutions: &mut HashMap<usize, Type>,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    if is_dynamic_operation_type(actual) {
        return Ok(());
    }
    if let Type::Generic(index) = expected
        && let Some(previous) = substitutions.get(index)
    {
        return require(actual, previous, span);
    }
    infer(expected, actual, substitutions, span)
}

fn infer_union(
    expected: &[Type],
    actual: &Type,
    substitutions: &mut HashMap<usize, Type>,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    let mut remaining = match actual {
        Type::Union(members) => members.clone(),
        actual => vec![actual.clone()],
    };
    for expected in expected {
        if matches!(expected, Type::Generic(_)) {
            continue;
        }
        let Some(index) = remaining.iter().position(|actual| {
            let mut trial = substitutions.clone();
            infer(expected, actual, &mut trial, span).is_ok()
        }) else {
            continue;
        };
        let actual = remaining.remove(index);
        infer(expected, &actual, substitutions, span)?;
    }
    let untouched = matches!(actual, Type::Union(members) if members.len() == remaining.len());
    for expected in expected {
        if let Type::Generic(index) = expected {
            // What no other member took is the rest of the union; all of it,
            // already normalized, when none did.
            let actual = if untouched && !remaining.is_empty() {
                remaining.clear();
                actual.clone()
            } else {
                Type::union(remaining.drain(..))
            };
            if !matches!(actual, Type::Never) {
                infer(&Type::Generic(*index), &actual, substitutions, span)?;
            }
        }
    }
    require(
        &substitute(&Type::union(expected.iter().cloned()), substitutions),
        actual,
        span,
    )
}

fn infer_task_payload(
    expected: &Type,
    actual: &Type,
    substitutions: &mut HashMap<usize, Type>,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    infer_payload(expected, actual, substitutions, span, false)
}

fn infer_channel_payload(
    expected: &Type,
    actual: &Type,
    substitutions: &mut HashMap<usize, Type>,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    infer_payload(expected, actual, substitutions, span, true)
}

fn infer_payload(
    expected: &Type,
    actual: &Type,
    substitutions: &mut HashMap<usize, Type>,
    span: &SourceSpan,
    preserve_unknown: bool,
) -> Result<(), SourceError> {
    let Type::Generic(index) = expected else {
        return infer(expected, actual, substitutions, span);
    };
    // Under gradual typing a channel of any value leaves `T` to be filled;
    // under strict typing `any|nil` is its type, as any other.
    if matches!(actual, Type::Unknown)
        || (preserve_unknown && actual == &Type::universal() && !super::semantic::strict_typing())
    {
        substitutions.entry(*index).or_insert(Type::Unknown);
        return Ok(());
    }
    if let Some(previous) = substitutions.get(index) {
        return require(previous, actual, span);
    }
    substitutions.insert(*index, actual.clone());
    Ok(())
}

fn known_schema_identity(expression: &Expr, environment: &Environment) -> Option<SchemaIdentity> {
    let ExprKind::Name(name) = &expression.kind else {
        return None;
    };
    environment.lookup(name).and_then(|binding| {
        (binding.value_type == Type::Schema)
            .then(|| binding.schema_identity.clone())
            .flatten()
    })
}

fn value_type(value: &Value) -> Type {
    if let Value::Enum(value) = value {
        return Type::Enum(
            super::semantic::EnumIdentity::declared(value.module.as_ref(), value.name.as_ref()),
            Vec::new(),
        );
    }
    match value.kind() {
        ValueKind::Nil => Type::Nil,
        ValueKind::Bool => Type::Bool,
        ValueKind::Num => Type::Num,
        ValueKind::Str => Type::Str,
        ValueKind::Bytes => Type::Bytes,
        ValueKind::List => Type::List(None),
        ValueKind::Map => Type::Map(None),
        ValueKind::StructSchema => Type::Schema,
        ValueKind::Struct => Type::Struct(None, Vec::new()),
        ValueKind::Enum => unreachable!("enum values are handled before kind conversion"),
        ValueKind::Channel => Type::Channel(None),
        ValueKind::Function => Type::Function(None),
        ValueKind::Task => Type::Task(None),
        ValueKind::Unknown => Type::Unknown,
    }
}

fn require(expected: &Type, actual: &Type, span: &SourceSpan) -> Result<(), SourceError> {
    if actual.is_assignable_to(expected) {
        Ok(())
    } else {
        // Where no tuple is expected, a tuple is shown as the list it also
        // is: `expected list<num>, got list<num|str>`. Likewise, where no
        // record type is expected, a map literal is shown as its map type:
        // `expected map<str, num>, got map<str, str>`.
        let expected_text = expected.to_string();
        let shown = match (expected_text.contains('['), expected_text.contains('{')) {
            (true, _) => actual.clone(),
            (false, true) => actual.widen_tuples(),
            (false, false) => actual.widen_literals(),
        };
        let actual = &shown;
        let expected_display = expected.to_string();
        let actual_display = actual.to_string();
        let (expected_display, actual_display) = if expected_display == actual_display {
            (expected.diagnostic_display(), actual.diagnostic_display())
        } else {
            (expected_display, actual_display)
        };
        let detail = actual
            .record_mismatch(expected)
            .map_or_else(String::new, |detail| format!(": {detail}"));
        // A `str` where a literal type is wanted was a string the checker
        // could not see as one, as a name bound to a literal.
        let literal = if expected_display.contains('"') && actual_display.contains("str") {
            "; a string is of a literal type only where it is written as that literal, \
             or annotated as one"
        } else {
            ""
        };
        // A value of any type, as an element of a bare `list` or a field of
        // parsed JSON, is narrowed or converted before it is used as one.
        let any = if actual.contains_part(&|part| matches!(part, Type::Any))
            && !expected.contains_part(&|part| matches!(part, Type::Any))
        {
            format!(
                "; a value of any type is narrowed first: match it by its type, or convert it \
                 with `as`, as `value as {expected_display}`, or give where it comes from a \
                 type, as `list<{expected_display}>` for a bare `list`"
            )
        } else {
            String::new()
        };
        let detail = format!("{detail}{literal}{any}");
        Err(SourceError::semantic(
            SourceErrorCode::TypeMismatch,
            format!("expected {expected_display}, got {actual_display}{detail}"),
            span.clone(),
        )
        .with_expected_actual(expected_display, actual_display))
    }
}

/// Explains a mismatch whose value is a `var` that started as `nil`. Its
/// declared type then comes from its first assignment, which the message
/// names; with none of known type it is `any|nil`, and a nested function,
/// which may run after any assignment, sees only that, so the fix is to
/// declare the type it holds.
fn explain_nil_start(
    mut error: SourceError,
    value: &Expr,
    environment: &Environment,
) -> SourceError {
    let ExprKind::Name(name) = &value.kind else {
        return error;
    };
    if !matches!(error.code, SourceErrorCode::TypeMismatch) {
        return error;
    }
    let Some(binding) = environment.lookup(name) else {
        return error;
    };
    if binding.nil_start.is_none() {
        return error;
    }
    // What started as `nil` says better than the general hint how to type it.
    if let Some(hint) = error
        .message
        .find("; a value of any type is narrowed first")
    {
        error.message.truncate(hint);
    }
    if let Some(origin) = nil_start_origin(name, binding) {
        error.message = format!("{}: {origin}", error.message);
        return error;
    }
    let Some(expected) = error.expected.clone() else {
        return error;
    };
    let declared = if expected.split('|').any(|member| member == "nil") {
        expected.to_string()
    } else {
        format!("{expected}|nil")
    };
    error.message = format!(
        "{}: `{name}` starts as `nil`, so its type is `any|nil`; declare the type it holds, as in `var {name}:{declared} = nil`",
        error.message
    );
    error
}

/// Explains an assignment whose value fits the `var` except that it may be
/// `nil`, such as `name = find(...)` for a `var name = ""`: it names the two
/// ways out and suggests a `??` default when the type has an obvious one.
fn explain_possible_nil(
    mut error: SourceError,
    name: &str,
    value: &Expr,
    expected: &Type,
    actual: &Type,
) -> SourceError {
    if !matches!(error.code, SourceErrorCode::TypeMismatch)
        || !matches!(actual, Type::Union(members) if members.contains(&Type::Nil))
        || expected.includes_nil()
        || !actual.without_nil().is_assignable_to(expected)
    {
        return error;
    }
    error.message = format!(
        "{}: the value may be `nil`; give a default with `??`, or declare `var {name}:{expected}|nil`",
        error.message
    );
    let default = match expected {
        Type::Str => "\"\"",
        Type::Num => "0",
        Type::Bool => "false",
        Type::List(_) => "[]",
        Type::Map(_) => "{}",
        _ => return error,
    };
    // `??` binds more loosely than arithmetic, so only a value that is
    // already a single operand takes it without parentheses.
    let bare = matches!(
        value.kind,
        ExprKind::Call { .. }
            | ExprKind::Index { .. }
            | ExprKind::Slice { .. }
            | ExprKind::Name(_)
            | ExprKind::TypeApply { .. }
    );
    let end = SourceEdit {
        range: SourceRange {
            start: value.end,
            end: value.end,
        },
        text: if bare {
            format!(" ?? {default}")
        } else {
            format!(") ?? {default}")
        },
    };
    if bare {
        error.with_suggestion(format!("use `{default}` when the value is `nil`"), end)
    } else {
        let start = value.extent_start();
        error.with_suggestion_edits(
            format!("use `{default}` when the value is `nil`"),
            vec![
                SourceEdit {
                    range: SourceRange { start, end: start },
                    text: "(".into(),
                },
                end,
            ],
        )
    }
}

/// Explains a mismatch in an assignment to a `var` that started as `nil`,
/// whose declared type its first assignment set: it names that assignment
/// and the declaration that would hold both types.
fn explain_nil_start_assignment(
    mut error: SourceError,
    name: &str,
    binding: &SemanticBinding,
    actual: &Type,
) -> SourceError {
    let Some(origin) = nil_start_origin(name, binding) else {
        return error;
    };
    if !matches!(error.code, SourceErrorCode::TypeMismatch) {
        return error;
    }
    let declared = binding.declared.clone().unwrap_or(Type::universal());
    let both = Type::union([declared, actual.clone()]);
    error.message = format!(
        "{}: {origin}; to hold both, declare `var {name}:{both} = nil`",
        error.message
    );
    error
}

/// Where a `nil`-started `var`'s declared type came from, when its first
/// assignment set it.
fn nil_start_origin(name: &str, binding: &SemanticBinding) -> Option<String> {
    let (span, _) = binding.nil_start.as_ref()?.assignments.first()?;
    let declared = binding.declared.clone().unwrap_or(Type::universal());
    Some(format!(
        "`{name}` is `{declared}`, from its first value `nil` and its first assignment at {}:{}",
        span.line, span.column
    ))
}

fn validate_expression(expression: &Expr, type_parameters: &[String]) -> Result<(), SourceError> {
    super::stack::grow(|| {
        validate_expression_inner(expression, type_parameters)
            .map_err(|error| error.claimed_by(expression))
    })
}

#[allow(clippy::too_many_lines)]
fn validate_expression_inner(
    expression: &Expr,
    type_parameters: &[String],
) -> Result<(), SourceError> {
    super::stack::grow(|| match &expression.kind {
        ExprKind::Declare {
            annotation,
            value,
            tags,
            ..
        } => {
            if let Some(annotation) = annotation {
                resolve_annotation(annotation, type_parameters, &expression.span)?;
            }
            validate_tags(tags, type_parameters)?;
            validate_expression(value, type_parameters)
        }
        ExprKind::Foreign {
            signature, tags, ..
        } => {
            validate_tags(tags, type_parameters)?;
            for parameter in &signature.parameters {
                validate_parameter(parameter, &signature.type_parameters, &expression.span)?;
            }
            if let Some(result) = &signature.return_annotation {
                resolve_annotation(result, &signature.type_parameters, &expression.span)?;
            }
            Ok(())
        }
        ExprKind::Function {
            type_parameters: function_type_parameters,
            type_bounds: function_type_bounds,
            parameters,
            return_annotation,
            body,
        } => {
            // A bound may not mention the function's type parameters.
            for bound in function_type_bounds.iter().flatten() {
                resolve_annotation(bound, &[], &expression.span)?;
            }
            for parameter in parameters {
                validate_parameter(parameter, function_type_parameters, &expression.span)?;
            }
            if let Some(result) = return_annotation {
                resolve_annotation(result, function_type_parameters, &expression.span)?;
            }
            validate_expression(body, function_type_parameters)
        }
        ExprKind::TypeApply { callee, arguments } => {
            validate_expression(callee, type_parameters)?;
            for argument in arguments {
                resolve_annotation(argument, type_parameters, &expression.span)?;
            }
            Ok(())
        }
        ExprKind::Assign { value, .. }
        | ExprKind::Return { value }
        | ExprKind::Throw { value }
        | ExprKind::Defer { value, .. }
        | ExprKind::Spawn { body: value, .. }
        | ExprKind::Prefix { value, .. } => validate_expression(value, type_parameters),
        ExprKind::Recur(arguments) => validate_arguments(arguments, type_parameters),
        ExprKind::Nursery { limit, body } => {
            if let Some(limit) = limit {
                validate_expression(limit, type_parameters)?;
            }
            validate_expression(body, type_parameters)
        }
        ExprKind::Select(cases) => {
            for case in cases {
                match &case.kind {
                    SelectCaseKind::Receive(value)
                    | SelectCaseKind::After(value)
                    | SelectCaseKind::Await(value) => {
                        validate_expression(value, type_parameters)?;
                    }
                    SelectCaseKind::Send { channel, value } => {
                        validate_expression(channel, type_parameters)?;
                        validate_expression(value, type_parameters)?;
                    }
                    SelectCaseKind::Default => {}
                }
                if let Some(handler) = &case.handler {
                    validate_expression(handler, type_parameters)?;
                }
            }
            Ok(())
        }
        ExprKind::Match { subject, cases } => {
            if let Some(subject) = subject {
                validate_expression(subject, type_parameters)?;
            }
            for case in cases {
                for pattern in &case.patterns {
                    validate_case_pattern(pattern, type_parameters, &case.span)?;
                }
                if let Some(guard) = &case.guard {
                    validate_expression(guard, type_parameters)?;
                }
                validate_expression(&case.value, type_parameters)?;
            }
            Ok(())
        }
        ExprKind::Binary { left, right, .. } => {
            validate_expression(left, type_parameters)?;
            validate_expression(right, type_parameters)
        }
        ExprKind::Call { callee, arguments } => {
            validate_expression(callee, type_parameters)?;
            validate_arguments(arguments, type_parameters)
        }
        ExprKind::Block(values) => {
            for value in values {
                validate_expression(value, type_parameters)?;
            }
            Ok(())
        }
        ExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            validate_expression(condition, type_parameters)?;
            validate_expression(then_branch, type_parameters)?;
            if let Some(else_branch) = else_branch {
                validate_expression(else_branch, type_parameters)?;
            }
            Ok(())
        }
        ExprKind::List(values) => {
            for value in values {
                let value = match value {
                    ListElement::Value(value) | ListElement::Spread(value) => value,
                };
                validate_expression(value, type_parameters)?;
            }
            Ok(())
        }
        ExprKind::Map(entries) => {
            for (key, value) in entries {
                validate_expression(key, type_parameters)?;
                validate_expression(value, type_parameters)?;
            }
            Ok(())
        }
        ExprKind::StructSchema(fields, own) => {
            for field in fields {
                if let Some(annotation) = &field.annotation {
                    resolve_annotation(
                        annotation,
                        schema_type_parameters(own, type_parameters),
                        &expression.span,
                    )?;
                }
                if let Some(default) = &field.default {
                    validate_expression(default, type_parameters)?;
                }
            }
            Ok(())
        }
        ExprKind::StructInit { schema, fields } => {
            validate_expression(schema, type_parameters)?;
            for (_, value) in fields {
                validate_expression(value, type_parameters)?;
            }
            Ok(())
        }
        ExprKind::StructCopy { value, fields } => {
            validate_expression(value, type_parameters)?;
            for (_, replacement) in fields {
                validate_expression(replacement, type_parameters)?;
            }
            Ok(())
        }
        ExprKind::Index { collection, index } => {
            validate_expression(collection, type_parameters)?;
            validate_expression(index, type_parameters)
        }
        ExprKind::Slice {
            collection,
            start,
            end,
            step,
        } => {
            validate_expression(collection, type_parameters)?;
            for bound in [start, end, step].into_iter().flatten() {
                validate_expression(bound, type_parameters)?;
            }
            Ok(())
        }
        ExprKind::Resource { .. }
        | ExprKind::Enum { .. }
        | ExprKind::TypeAlias { .. }
        | ExprKind::Value(_)
        | ExprKind::Interpolate(_)
        | ExprKind::Documentation(_)
        | ExprKind::NotImplemented
        | ExprKind::Name(_) => Ok(()),
    })
}

fn validate_parameter(
    parameter: &Parameter,
    type_parameters: &[String],
    span: &SourceSpan,
) -> Result<(), SourceError> {
    super::stack::grow(|| {
        if let Some(annotation) = &parameter.annotation {
            resolve_annotation(annotation, type_parameters, span)?;
        }
        validate_tags(&parameter.tags, type_parameters)?;
        if let Some(default) = &parameter.default {
            validate_expression(default, type_parameters)?;
        }
        Ok(())
    })
}

fn validate_tags(tags: &[Tag], type_parameters: &[String]) -> Result<(), SourceError> {
    super::stack::grow(|| {
        for tag in tags {
            for argument in &tag.arguments {
                validate_expression(argument, type_parameters)?;
            }
        }
        Ok(())
    })
}

fn validate_arguments(
    arguments: &[CallArgument],
    type_parameters: &[String],
) -> Result<(), SourceError> {
    super::stack::grow(|| {
        for argument in arguments {
            let value = match argument {
                CallArgument::Positional(value)
                | CallArgument::Named { value, .. }
                | CallArgument::Spread(value) => value,
            };
            validate_expression(value, type_parameters)?;
        }
        Ok(())
    })
}

/// The error for a match type constraint the runtime cannot check, saying
/// so when it is a generic struct's type arguments, which are erased.
fn unreifiable_constraint(constraint: &Type, span: &SourceSpan) -> SourceError {
    fn struct_with_arguments(value_type: &Type) -> Option<String> {
        match value_type {
            Type::Struct(Some(identity), arguments)
                if arguments.iter().any(|argument| *argument != Type::Unknown) =>
            {
                Some(identity.name.clone())
            }
            Type::Enum(identity, arguments)
                if arguments.iter().any(|argument| *argument != Type::Unknown) =>
            {
                Some(identity.name.clone())
            }
            Type::List(Some(value)) => struct_with_arguments(value),
            Type::Map(Some((key, value))) => {
                struct_with_arguments(key).or_else(|| struct_with_arguments(value))
            }
            Type::Union(members) => members.iter().find_map(struct_with_arguments),
            Type::Record { fields, .. } => fields
                .iter()
                .find_map(|(_, value)| struct_with_arguments(value)),
            _ => None,
        }
    }
    let message = struct_with_arguments(constraint).map_or_else(
        || "match type constraint is not runtime-checkable".to_owned(),
        |schema| {
            let bare = if constraint_names_enum(constraint) {
                schema.clone()
            } else {
                format!("struct<{schema}>")
            };
            format!(
                "match type constraint is not runtime-checkable: type arguments are not checked at run time, so match `{bare}`"
            )
        },
    );
    SourceError::semantic(SourceErrorCode::InvalidMatch, message, span.clone())
}

fn constraint_names_enum(constraint: &Type) -> bool {
    match constraint {
        Type::Enum(..) => true,
        Type::Union(members) => members.iter().any(constraint_names_enum),
        _ => false,
    }
}

fn validate_case_pattern(
    pattern: &CasePattern,
    type_parameters: &[String],
    span: &SourceSpan,
) -> Result<(), SourceError> {
    super::stack::grow(|| {
        if let Some(constraint) = &pattern.constraint {
            let constraint = kind_test(resolve_annotation(constraint, type_parameters, span)?);
            if !constraint.is_reifiable_match_constraint() {
                return Err(unreifiable_constraint(&constraint, span));
            }
        }
        validate_pattern(&pattern.pattern, type_parameters)
    })
}

fn validate_pattern(pattern: &Pattern, type_parameters: &[String]) -> Result<(), SourceError> {
    super::stack::grow(|| match pattern {
        Pattern::At { pattern, .. } | Pattern::Typed { pattern, .. } => {
            validate_pattern(pattern, type_parameters)
        }
        Pattern::List { items, .. } => {
            for item in items {
                validate_pattern(item, type_parameters)?;
            }
            Ok(())
        }
        Pattern::Map { entries, .. } => {
            for (key, value) in entries {
                if let MapPatternKey::Computed(key) = key {
                    validate_expression(key, type_parameters)?;
                }
                validate_pattern(value, type_parameters)?;
            }
            Ok(())
        }
        Pattern::Literal(_)
        | Pattern::Wildcard
        | Pattern::Binding(_)
        | Pattern::Pinned(_)
        | Pattern::MapAll
        | Pattern::EnumCase { .. } => Ok(()),
    })
}

/// Whether every value of `value_type` is a task handle or a native resource,
/// which a fork cannot return. Collections are not checked: a `list<task>`
/// may be empty, and the runtime checks what a fork returns.
fn certainly_unsendable(value_type: &Type) -> bool {
    match value_type {
        Type::Task(_) | Type::Resource(_) => true,
        Type::Union(members) => !members.is_empty() && members.iter().all(certainly_unsendable),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span() -> SourceSpan {
        SourceSpan::new("test.slug", 1, 1)
    }

    fn test_end() -> crate::source::SourcePosition {
        crate::source::SourcePosition { line: 1, column: 2 }
    }

    fn name(name: &str) -> Expr {
        Expr::new(ExprKind::Name(name.into()), span(), test_end())
    }

    fn parameter(name: &str) -> Parameter {
        Parameter {
            name: name.into(),
            discard: false,
            tags: Vec::new(),
            annotation: None,
            default: None,
            variadic: false,
        }
    }

    fn analyzed_signatures(source: &str) -> HashMap<String, CallableSignature> {
        let tokens = super::super::Lexer::new("test.slug", source)
            .tokens()
            .expect("source lexes");
        let expressions = super::super::Parser::new(tokens)
            .parse()
            .expect("source parses");
        analyze_with_imports(&expressions, ImportSnapshots::new(), None)
            .expect("source analyzes")
            .snapshot
            .exports
            .into_iter()
            .map(|(name, binding)| {
                let signature = binding
                    .callables
                    .into_iter()
                    .next()
                    .expect("exported function has one signature");
                (name, signature)
            })
            .collect()
    }

    /// The runtime checks the checker records for `source`, by line: each
    /// as its line, its place, and its expected type.
    fn recorded_checks(source: &str) -> Vec<(u32, CheckPlace, String)> {
        let tokens = super::super::Lexer::new("test.slug", source)
            .tokens()
            .expect("source lexes");
        let expressions = super::super::Parser::new(tokens)
            .parse()
            .expect("source parses");
        let mut checks = analyze_with_imports(&expressions, ImportSnapshots::new(), None)
            .expect("source analyzes")
            .boundary_checks
            .into_iter()
            .flat_map(|(span, checks)| {
                checks
                    .into_iter()
                    .map(move |check| (span.line, check.place, check.expected.to_string()))
            })
            .collect::<Vec<_>>();
        checks.sort_by(|left, right| format!("{left:?}").cmp(&format!("{right:?}")));
        checks
    }

    #[test]
    fn only_a_value_the_checker_could_not_prove_is_checked_at_an_annotation() {
        let checks = recorded_checks(
            "val dynamic = fn(x) { x }\n\
             val literal:num = 1\n\
             val unknown:num = dynamic(2)\n\
             val numbers:list<num> = [1, 2]\n\
             val unknowns:list<num> = dynamic([1])\n\
             var count:num = 0\n\
             count = dynamic(3)\n\
             count = 4\n",
        );
        assert_eq!(
            checks,
            vec![
                (3, CheckPlace::Binding(Some("unknown".into())), "num".into()),
                (
                    5,
                    CheckPlace::Binding(Some("unknowns".into())),
                    "list<num>".into()
                ),
                (7, CheckPlace::Assignment("count".into()), "num".into()),
            ]
        );
    }

    #[test]
    fn a_function_checks_its_parameters_on_entry_and_an_unproven_result() {
        let checks = recorded_checks(
            "val dynamic = fn(x) { x }\n\
             val annotated = fn(n:num, rest) { n }\n\
             val inferred = fn(v) { v / 10 }\n\
             val unproven = fn(x):str { dynamic(x) }\n\
             val proven = fn(x):str { \"s\" }\n\
             val identity = fn<T>(x:T):T { x }\n\
             val early = fn(x):num { if (x == nil) { return dynamic(x) }\n 0 }\n",
        );
        let parameter = |name: &str, inferred| CheckPlace::Parameter {
            name: name.into(),
            index: 0,
            inferred,
        };
        assert_eq!(
            checks,
            vec![
                (2, parameter("n", false), "num".into()),
                (3, parameter("v", true), "num".into()),
                (4, CheckPlace::Result, "str".into()),
                (7, CheckPlace::Result, "num".into()),
            ]
        );
    }

    #[test]
    fn a_recur_checks_only_the_arguments_the_checker_cannot_prove() {
        // `out :+ i` is a `list<num>` from a `list<num>` and a number; the
        // dynamic one is checked where the `recur` is, as it re-enters past
        // the entry checks.
        let checks = recorded_checks(
            "val dynamic = fn(x) { x }\n\
             val build = fn(i:num, out:list<num>) { if (i == 0) { out } else { recur(i - 1, out :+ i) } }\n\
             val loose = fn(i:num, out:list<num>) { if (i == 0) { out } else { recur(i - 1, dynamic(out)) } }\n",
        );
        let parameter = |name: &str, index| CheckPlace::Parameter {
            name: name.into(),
            index,
            inferred: false,
        };
        assert_eq!(
            checks,
            vec![
                (2, parameter("i", 0), "num".into()),
                (2, parameter("out", 1), "list<num>".into()),
                (3, parameter("i", 0), "num".into()),
                (3, parameter("out", 1), "list<num>".into()),
                (3, parameter("out", 1), "list<num>".into()),
            ]
        );
    }

    /// How many annotation checks `source` compiles to.
    fn check_count(source: &str) -> usize {
        let program = compile_with_builtins(source)
            .unwrap_or_else(|error| panic!("{source}: {}", error.message));
        (0..program.chunk_count())
            .map(|index| {
                program
                    .chunk(index)
                    .expect("existing chunk")
                    .code
                    .iter()
                    .filter(|instruction| instruction.opcode == slug_vm::PackedOpcode::CheckFailed)
                    .count()
            })
            .sum::<usize>()
    }

    #[test]
    fn literals_take_the_tuple_types_expected_of_their_elements() {
        // A list literal where a list of tuples is expected, one appended or
        // prepended to one, a map or record literal's values where a map of
        // tuples is, and a tuple field's replacement in a copy, are those
        // tuples; so none needs a check.
        for source in [
            "val a:list<[num, num]> = [[1, 2]]\n",
            "val f = fn():list<[num, str]> { [[1, \"a\"], [2, \"b\"]] }\n",
            "val xs:list<[num, str]> = []\nval ys:list<[num, str]> = xs :+ [1, \"a\"]\n",
            "val xs:list<[num, num]> = []\nval ys:list<[num, num]> = [1, 2] +: xs\n",
            "val m:map<str, [num, num]> = {}\nval k = \"a\"\n\
             val n:map<str, [num, num]> = m + {[k]: [1, 2]}\n",
            "val k = \"a\"\nval n:map<str, [num, num]> = {[k]: [1, 2]}\n",
            "val m:map<str, [num, num]> = {a: [1, 2]}\n",
            "type P = {at: [num, num]|nil, n: num}\nval p:P = {n: 1}\nval q:P = p + {at: [1, 2]}\n",
            // An empty literal after `??` is one of the kind before it.
            "val pick = fn():list<num>|nil { nil }\nval xs:list<num> = pick() ?? []\n",
            "val pick = fn():map<str, num>|nil { nil }\nval m:map<str, num> = pick() ?? {}\n",
        ] {
            assert_eq!(check_count(source), 0, "{source}");
        }
        // A literal of another length is no such tuple.
        for source in [
            "val a:list<[num, num]> = [[1, 2, 3]]\n",
            "val m:map<str, [num, num]> = {a: [1]}\n",
            "val pick = fn():list<num>|nil { nil }\nval xs:list<num> = pick() ?? {}\n",
        ] {
            assert!(compile_with_builtins(source).is_err(), "{source}");
        }
    }

    #[test]
    fn a_function_reads_an_annotated_value_declared_after_it_as_its_type() {
        // So a cache a function reads, declared below it, is proven, and a
        // misuse of it is found.
        assert_eq!(
            check_count(
                "val get = fn(k:str):list<num> {\n\
                   val c = cache\n\
                   if (c != nil) { val v = c[k]; if (v != nil) { return v } }\n\
                   []\n\
                 }\n\
                 task var cache:map<str, list<num>>|nil = nil\n"
            ),
            0
        );
        let error = compile_with_builtins("val f = fn():str { later }\nvar later:num = 1\n")
            .expect_err("a num is not a str");
        assert!(
            error.message.contains("expected str, got num"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_fold_from_an_empty_start_is_of_what_its_function_makes() {
        // `reduce`'s accumulator, from `[]` or `{}`, is what the literal
        // makes of it, so a typed result needs no check.
        const REDUCE: &str = "val reduce = fn<T, A>(vs:list<T>, v:A, f:fn<A, A, T>):A match {\n\
              [[], ...] => v\n\
              [[h, ...t], ...] => recur(t, f(v, h), f)\n\
            }\n";
        let fold = |start: &str, body: &str, result: &str| {
            format!(
                "{REDUCE}val f = fn():{result} {{ reduce([1, 2], {start}, fn(acc, x) {{ {body} }}) }}\n"
            )
        };
        assert_eq!(check_count(&fold("[]", "acc :+ x", "list<num>")), 0);
        assert_eq!(
            check_count(&fold("{}", "acc + {[\"k\" + x]: x}", "map<str, num>")),
            0
        );
        // The type it infers holds where it is used.
        let error = compile_with_builtins(&format!(
            "{REDUCE}val r = reduce([1, 2], [], fn(acc, x) {{ acc :+ x }})\nval s:str = r\n"
        ))
        .expect_err("a list<num> is not a str");
        assert!(error.message.contains("got list<num>"), "{}", error.message);
        // A literal that does not keep what it first makes leaves the start
        // a bare list, as before.
        assert!(
            compile_with_builtins(&fold(
                "[]",
                "if (x > 1) { [\"s\"] } else { acc :+ x }",
                "list"
            ),)
            .is_ok()
        );
    }

    #[test]
    fn a_function_literal_gives_the_tuple_its_call_expects() {
        // A literal whose result the call's other arguments determine, as a
        // fold's tuple accumulator, makes that tuple of a list literal.
        compile_with_builtins(
            "val reduce = fn<T, A>(vs:list<T>, v:A, f:fn<A, A, T>):A match {\n\
               [[], ...] => v\n\
               [[h, ...t], ...] => recur(t, f(v, h), f)\n\
             }\n\
             val start:[num, num] = [0, 0]\n\
             val r:[num, num] = reduce([1, 2], start, fn(acc, x) { [acc[0] + x, acc[1] + 1] })\n",
        )
        .unwrap_or_else(|error| panic!("{}", error.message));
    }

    #[test]
    fn a_field_of_an_annotated_var_is_of_its_declared_type() {
        // Not of the literal's that the `var` started from: `{}` is a bare
        // `map`, which a typed reader would check.
        assert_eq!(
            check_count(
                "type D = {m: map<str, list<str>>}\n\
                 var d:D = {m: {}}\n\
                 val f = fn():map<str, list<str>> {\n\
                   val m = d.m\n\
                   m\n\
                 }\n"
            ),
            0
        );
    }

    #[test]
    fn a_function_is_checked_when_first_needed() {
        // A call before the callee's declaration has its result, and a body
        // reads a value declared after it as its type; each is a `num` here,
        // which a `str` does not accept.
        for source in [
            "val early = fn() { later(1) }\nval later = fn(n:num) { n + 1 }\nval s:str = early()\n",
            "val reads = fn() { LIMIT + 1 }\nval LIMIT = 3\nval s:str = reads()\n",
        ] {
            let error = compile_with_builtins(source).expect_err(source);
            assert!(
                error.message.contains("expected str, got num"),
                "{}",
                error.message
            );
        }
        // A function's own parameter of a module function's name is that
        // parameter, not a call of the function.
        assert_eq!(
            check_count(
                "val reduce = fn<T, A>(vs:list<T>, v:A, f:fn<A, A, T>):A match {\n\
                   [[], ...] => v\n\
                   [[h, ...t], ...] => recur(t, f(v, h), f)\n\
                 }\n\
                 val f = fn():list<num> { reduce([1, 2], [], fn(acc, x) { acc :+ x }) }\n"
            ),
            0
        );
    }

    #[test]
    fn an_annotated_var_keeps_the_tuples_its_annotation_names() {
        // Only an unannotated `var` from a tuple literal holds a list.
        compile_with_builtins(
            "var c:map<str, list<[str, num]>> = {}\n\
             val get = fn(k:str):list<[str, num]> { c[k] ?? [] }\n",
        )
        .unwrap_or_else(|error| panic!("{}", error.message));
    }

    #[test]
    fn a_generic_narrows_a_value_of_any_type_by_its_callers_check() {
        // `any|nil` given back as `T` is checked where the call instantiates
        // `T`; any other type must be `T`.
        let narrowing = "type P = {name: str}\n\
             val assertType = fn<T>(value:any|nil):T { value }\n\
             val p = assertType<P>({name: \"a\"})\n\
             val s:str = p.name\n";
        assert!(check_count(narrowing) > 0);
        assert!(compile_with_builtins("val f = fn<T>(value:num):T { value }\n").is_err());
    }

    #[test]
    fn a_string_literal_takes_the_literal_type_expected_of_it() {
        // Where a literal type is expected, a string literal is one: in a
        // declaration, an argument, a tuple's element, a record's field, a
        // union's member, and a literal's result; none needs a check.
        for source in [
            "val m:\"GET\"|\"POST\" = \"GET\"\n",
            "val t:[\"buy\", num] = [\"buy\", 2]\n",
            "type Act = [\"buy\", num]|[\"sell\", str]\n\
             val acts:list<Act> = [[\"buy\", 1], [\"sell\", \"a\"]]\n",
            "type Item = {kind: \"potion\", type: num}|{kind: \"gold\", amount: num}\n\
             val i:Item = {kind: \"gold\", amount: 3}\n",
            // A result's `match` cases end in records of the union's members.
            "type Item = {kind: \"potion\", type: num}|{kind: \"gold\", amount: num}\n\
             val make = fn():Item { match 1 { 1 => {kind: \"gold\", amount: 3}\n _ => {kind: \"potion\", type: 0} } }\n",
        ] {
            assert_eq!(check_count(source), 0, "{source}");
        }
        // An argument takes its parameter's literal type, and a literal type
        // takes part in operations as a `str`.
        for source in [
            "val f = fn(m:\"a\"|\"b\"):num { len(m) }\nval n:num = f(\"a\")\n",
            "type M = \"GET\"|\"POST\"\nval f = fn(m:M):str { m + \"!\" }\nval s = f(\"GET\")\n",
        ] {
            compile_with_builtins(source)
                .unwrap_or_else(|error| panic!("{source}: {}", error.message));
        }
        // Elsewhere a string is a `str`, which a literal type does not
        // accept, and another literal is not one the type lists.
        for (source, message) in [
            (
                "val m:\"GET\"|\"POST\" = \"PUT\"\n",
                "expected \"GET\"|\"POST\", got str",
            ),
            (
                "val k = \"potion\"\nval p:{kind: \"potion\"} = {kind: k}\n",
                "a string is of a literal type only where it is written as that literal",
            ),
            (
                "type Item = {kind: \"potion\", type: num}|{kind: \"gold\", amount: num}\n\
                 val i:Item = {kind: \"gold\", type: 3}\n",
                "got {kind: str, type: num}",
            ),
        ] {
            let error = compile_with_builtins(source).expect_err(source);
            assert!(error.message.contains(message), "{}", error.message);
        }
    }

    #[test]
    fn a_union_of_records_or_tuples_narrows_by_its_tag() {
        const TYPES: &str = "type Potion = {kind: \"potion\", type: num}\n\
            type Gold = {kind: \"gold\", amount: num}\n\
            type Item = Potion|Gold\n\
            type Act = [\"buy\", num]|[\"sell\", str]\n";
        let compiles = |body: &str| compile_with_builtins(&format!("{TYPES}{body}"));
        // Each is a `num` where narrowed, which a `str` result rejects; a
        // narrowed member's fields are its own.
        for body in [
            "val f = fn(i:Item):str { if (i.kind == \"potion\") { i.type } else { \"\" } }\n",
            "val f = fn(i:Item):str { if (i.kind != \"potion\") { i.amount } else { \"\" } }\n",
            "val f = fn(i:Item):str { match i.kind { \"potion\" => \"\"\n _ => i.amount } }\n",
            "val f = fn(i:Item):str { match i { {kind: \"potion\", type: t} => t\n _ => \"\" } }\n",
            "val f = fn(a:Act):str { if (a[0] == \"buy\") { a[1] } else { \"\" } }\n",
            "val f = fn(a:Act):str { match a { [\"buy\", n] => n\n _ => \"\" } }\n",
        ] {
            let error = compiles(body).expect_err(body);
            assert!(
                error.message.contains("got num"),
                "{body}: {}",
                error.message
            );
        }
        // A match over every tag is exhaustive; one that misses a tag is not,
        // and a tag no member has is unreachable.
        compiles(
            "val f = fn(i:Item):num { match i.kind { \"potion\" => i.type\n \"gold\" => i.amount } }\n",
        )
        .unwrap_or_else(|error| panic!("{}", error.message));
        let missing = compiles("val f = fn(i:Item):num { match i.kind { \"potion\" => 1 } }\n")
            .expect_err("gold is not covered");
        assert!(
            missing.message.contains("missing \"gold\""),
            "{}",
            missing.message
        );
        let unreachable = compiles(
            "val f = fn(i:Item):num { match i.kind { \"potion\" => 1\n \"gold\" => 2\n \"food\" => 3 } }\n",
        )
        .expect_err("food is no tag");
        assert!(
            unreachable.message.contains("unreachable"),
            "{}",
            unreachable.message
        );
        // A `str` is matched as before.
        compiles("val f = fn(s:str):num { match s { \"a\" => 1\n _ => 2 } }\n")
            .unwrap_or_else(|error| panic!("{}", error.message));
    }

    #[test]
    fn a_match_over_a_tagged_union_is_exhaustive_by_its_patterns() {
        const TYPES: &str = "type Item = {kind: \"potion\", type: num}|{kind: \"gold\", amount: num}\n\
            type Act = [\"buy\", num]|[\"sell\", str]\n";
        let compiles = |body: &str| compile_with_builtins(&format!("{TYPES}{body}"));
        for body in [
            "val f = fn(a:Act):num { match a { [\"buy\", n] => n\n [\"sell\", s] => len(s) } }\n",
            "val f = fn(i:Item):num { match i { {kind: \"potion\", type: t} => t\n {kind: \"gold\", amount} => amount } }\n",
            // A pattern with another constraint covers nothing alone.
            "val f = fn(i:Item):num { match i { {kind: \"potion\", type: 0} => 0\n _ => 1 } }\n",
        ] {
            compiles(body).unwrap_or_else(|error| panic!("{body}: {}", error.message));
        }
        for (body, message) in [
            (
                "val f = fn(a:Act):num { match a { [\"buy\", n] => n } }\n",
                "missing [\"sell\", str]",
            ),
            (
                "val f = fn(i:Item):num { match i { {kind: \"potion\", type: t} => t } }\n",
                "missing {amount: num, kind: \"gold\"}",
            ),
            (
                "val f = fn(i:Item):num { match i { {kind: \"potion\", type: t} => t\n {kind: \"gold\", amount} => amount\n _ => 9 } }\n",
                "unreachable",
            ),
        ] {
            let error = compiles(body).expect_err(body);
            assert!(error.message.contains(message), "{body}: {}", error.message);
        }
    }

    #[test]
    fn as_converts_with_a_check_where_it_is_written() {
        let checks = recorded_checks("val v:any|nil = 1\nval n = v as num\nval m:num = 1 as num\n");
        // The unproven value is checked as the conversion; the proven one is
        // not checked at all.
        assert!(
            checks.iter().any(|(line, place, expected)| *line == 2
                && matches!(place, CheckPlace::Conversion)
                && expected == "num"),
            "{checks:?}"
        );
        assert!(!checks.iter().any(|(line, _, _)| *line == 3), "{checks:?}");
        // It binds tighter than binary operators: `1 + v as num` adds a num.
        compile_with_builtins("val v:any|nil = 1\nval n:num = 1 + v as num\n")
            .unwrap_or_else(|error| panic!("{}", error.message));
        let error = compile_with_builtins("val v:any|nil = 1\nval s:str = v as num\n")
            .expect_err("a num is not a str");
        assert!(
            error.message.contains("expected str, got num"),
            "{}",
            error.message
        );
    }

    /// Ends a test of gradual typing itself when the run previews strict
    /// typing, `SLUG_STRICT=1`, under which it has nothing to test. The
    /// switch to strict typing deletes every test that uses it.
    macro_rules! gradual_only {
        () => {
            if super::super::semantic::strict_typing() {
                return;
            }
        };
    }

    /// A function's code past the checks of its annotated parameters, each
    /// `GetLocal, CheckKinds, Pop` for a kind, or `GetLocal, MatchCase,
    /// Jump, CheckFailed, Pop` for a type of parts, which a test of its body
    /// looks past.
    fn without_entry_checks(mut opcodes: Vec<slug_vm::PackedOpcode>) -> Vec<slug_vm::PackedOpcode> {
        use slug_vm::PackedOpcode::{CheckFailed, CheckKinds, GetLocal, Jump, MatchCase, Pop};
        loop {
            if opcodes.starts_with(&[GetLocal, CheckKinds, Pop]) {
                opcodes.drain(..3);
            } else if opcodes.starts_with(&[GetLocal, MatchCase, Jump, CheckFailed, Pop]) {
                opcodes.drain(..5);
            } else {
                return opcodes;
            }
        }
    }

    /// `source` compiled as the desktop host compiles it, with its builtin
    /// contract's names and types, as `len`'s.
    fn compile_with_builtins(source: &str) -> Result<slug_vm::Program, SourceError> {
        let contract = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../lib/slug/builtin.slug"
        ));
        super::super::compile_with_resolver(
            "test.slug",
            source,
            None,
            |name| {
                if name != "slug.builtin" {
                    return Err(format!("no module `{name}` here"));
                }
                super::super::compile_with_resolver(
                    "<slug.builtin>",
                    contract,
                    Some("slug.builtin"),
                    |_| Err("the builtin contract imports nothing".into()),
                    super::super::no_assets,
                )
                .map(|compiled| compiled.snapshot)
                .map_err(|error| error.message)
            },
            super::super::no_assets,
        )
        .map(|compiled| compiled.program)
    }

    fn compiles(source: &str) {
        compile_with_builtins(source).unwrap_or_else(|error| panic!("{}", error.message));
    }

    fn refuses(source: &str, message: &str) {
        let error = compile_with_builtins(source).expect_err(message);
        assert!(error.message.contains(message), "{}", error.message);
    }

    #[test]
    fn list_and_tuple_patterns_establish_coverage() {
        let unreachable = "earlier cases match every value it does";
        // `[]` and `[h, ...t]` cover a list, so a case after them cannot match.
        refuses(
            "val f = fn(xs:list<num>):num { match xs { [] => 0; [h, ...t] => h; [_, ...] => 1 } }\n",
            unreachable,
        );
        // Bindings of each element cover a tuple.
        refuses(
            "val f = fn(p:[num, str]):num { match p { [n, _] => n; [_, _] => 0 } }\n",
            unreachable,
        );
        // Literal cases of each value cover a tuple of booleans.
        refuses(
            concat!(
                "val f = fn(p:[bool, bool]):num { match p { [true, true] => 1; ",
                "[true, false] => 2; [false, _] => 3; [_, _] => 4 } }\n",
            ),
            unreachable,
        );
        // Map patterns covering each field cover a record type.
        refuses(
            "val f = fn(p:{x: bool}):num { match p { {x: true} => 1; {x: false} => 2; _ => 3 } }\n",
            unreachable,
        );
        // Cases that leave values uncovered leave a later case reachable.
        compiles(
            "val f = fn(p:[bool, bool]):num { match p { [true, true] => 1; [false, _] => 3; _ => 4 } }\n",
        );
        compiles("val f = fn(xs:list<num>):num { match xs { [] => 0; [h] => h; _ => 2 } }\n");
        // A value of any type may be of each type a case names.
        compiles(
            "val f = fn(v:any|nil):num { match v { nil => 0; s:str => 1; b:bool => 2; _ => 3 } }\n",
        );
        // A map pattern never covers a map, whose keys may be absent.
        compiles("val f = fn(m:map<str, num>):num { match m { {a: a} => a; _ => 0 } }\n");
        // A type parameter's lists are covered as any list is.
        refuses(
            "val f = fn<T>(xs:list<T>):num { match xs { [] => 0; [h, ...t] => 1; _ => 2 } }\n",
            unreachable,
        );
    }

    #[test]
    fn every_match_must_be_exhaustive() {
        let gap = "non-exhaustive match: no case matches some values of";
        // Of a list, a map, a record, or a value of any type, as of a `str`.
        refuses(
            "val f = fn(xs:list<num>):num { match xs { [a, b] => a } }\n",
            gap,
        );
        refuses(
            "val f = fn(m:map<str, num>):num { match m { {a: a} => a } }\n",
            gap,
        );
        refuses(
            "val f = fn(p:{x: num}):num { match p { {x: 0} => 0 } }\n",
            gap,
        );
        refuses(
            "val f = fn(v:any|nil):num { match v { {type: t:str} => 1 } }\n",
            gap,
        );
        // `_ => nil` says the rest gives `nil`.
        compiles("val f = fn(v:any|nil) { match v { {type: t:str} => t; _ => nil } }\n");
        compiles("val f = fn(xs:list<num>):num { match xs { [] => 0; [h, ...t] => h } }\n");
        // A list literal subject is as long as it is written.
        compiles("val n = match [1, 3] { [h, 2] => h; [l, r] => l + r }\n");
        compiles("val e = fn() match { [] => \"empty\" }\n");
        // A subjectless match takes the type of the value piped to it.
        compiles("val first = [1, 2] /> match { [h, ...] => h; [] => 0 }\n");
        refuses("val first = [1, 2] /> match { [h, ...] => h }\n", gap);
        // A subject of unknown type is gradual code, checked once it has one.
        if !super::super::semantic::strict_typing() {
            compiles("val f = fn(xs) { match xs { [] => 0; [h, ...t] => h } }\n");
        }
    }

    #[test]
    fn a_non_exhaustive_match_suggests_a_last_case_giving_nil() {
        let error = compile_with_builtins("val f = fn(xs:list<num>) { match xs { [a] => a } }\n")
            .expect_err("not exhaustive");
        assert!(
            error.suggestions().iter().any(|suggestion| suggestion
                .edits
                .iter()
                .any(|edit| edit.text == "; _ => nil")),
            "{error:?}"
        );
    }

    #[test]
    fn a_field_of_a_union_of_a_map_and_a_struct_is_any_members() {
        compiles(
            "val Point = struct { x:num }\n\
             val get = fn(m:map<str, str>|struct<Point>):num|str|nil { m.x }\n",
        );
        refuses(
            "val Point = struct { x:num }\n\
             val get = fn(m:map<str, str>|struct<Point>):num { m.x }\n",
            "expected num",
        );
    }

    #[test]
    fn a_map_of_any_keys_read_by_any_key_gives_its_values() {
        compiles("val m:map<any, str> = {[1]: \"a\"}\nval k:any = 1\nval v:str|nil = m[k]\n");
        refuses(
            "val m:map<any, str> = {[1]: \"a\"}\nval k:any = 1\nval v:num = m[k]\n",
            "expected num, got str|nil",
        );
    }

    #[test]
    fn empty_and_rest_only_map_patterns_cover_as_they_match() {
        // `{...}` matches every map; `{}` only an empty one.
        compiles(
            "val f = fn(m:map<str, num>):str { match m { {} => \"empty\"; {...} => \"some\" } }\n",
        );
        refuses(
            "val f = fn(m:map<str, num>):str { match m { {} => \"empty\" } }\n",
            "non-exhaustive match",
        );
        compiles("val f = fn(r:{a: num}):str { match r { {} => \"empty\"; {a} => \"a\" } }\n");
    }

    #[test]
    fn arguments_before_a_spread_may_fill_the_variadic_parameter() {
        compiles(
            "val log = fn<T>(...values:T):list<T> { values }\n\
             val xs:list<str> = [\"b\"]\nval r:list<str> = log(\"a\", ...xs)\n",
        );
    }

    #[test]
    fn a_list_given_by_name_fills_a_variadic_parameter() {
        compiles(
            "val collect = fn(first:num, ...rest:num):list<num> { rest }\n\
             val r = collect(first = 1, rest = [2, 3])\n",
        );
        refuses(
            "val collect = fn(first:num, ...rest:num):list<num> { rest }\n\
             val r = collect(first = 1, rest = [\"a\"])\n",
            "expected num, got str",
        );
    }

    #[test]
    fn a_function_shadowing_a_builtin_is_not_what_code_before_it_names() {
        // Before the module's `println` is declared, `println` is the
        // builtin, so `original` calls it, as it does when it runs.
        compiles(
            "val original = println\n\
             val println = fn(x:any|nil):nil { original(\"PL:\", x) }\n",
        );
    }

    #[test]
    fn a_placeholder_gives_no_value() {
        compiles("val f = fn():num { ??? }\nval g = fn(x:num):str { if (x > 0) { ??? }\n\"s\" }\n");
    }

    #[test]
    fn struct_types_may_be_recursive() {
        // A schema's fields may name it, directly or through an alias.
        compiles(
            "val Node = struct { value:num, next:struct<Node>|nil }\n\
             val n = Node { value: 1, next: Node { value: 2, next: nil } }\n",
        );
        compiles(
            "val Leaf = struct { value:num }\nval Pair = struct { left:Tree, right:Tree }\n\
             type Tree = struct<Leaf>|struct<Pair>\n\
             val t:Tree = Pair { left: Leaf { value: 1 }, right: Leaf { value: 2 } }\n",
        );
        refuses(
            "val Node = struct { value:num, next:struct<Node>|nil }\n\
             val n = Node { value: 1, next: 5 }\n",
            "expected struct<Node>|nil, got num",
        );
    }

    #[test]
    fn field_patterns_cover_a_struct() {
        // A struct has every field its schema declares, so a pattern of its
        // fields under its type covers it.
        compiles(
            "val Num = struct { value:num }\nval Var = struct { name:str }\n\
             type Node = struct<Num>|struct<Var>\n\
             val f = fn(n:Node):num { match n { {value}: struct<Num> => value; {name}: struct<Var> => len(name) } }\n",
        );
        refuses(
            "val Num = struct { value:num }\nval Var = struct { name:str }\n\
             type Node = struct<Num>|struct<Var>\n\
             val f = fn(n:Node):num { match n { {value: 0}: struct<Num> => 0; {name}: struct<Var> => len(name) } }\n",
            "non-exhaustive match",
        );
    }

    #[test]
    fn an_assigned_list_literal_is_the_tuple_its_variable_takes() {
        compiles("var t:[num, num]|nil = nil\nt = [1, 2]\n");
        compiles("var t:[num, str] = [0, \"\"]\nval f = fn() { t = [1, \"a\"] }\n");
        refuses(
            "var t:[num, num] = [0, 0]\nt = [1, 2, 3]\n",
            "expected [num, num]",
        );
    }

    #[test]
    fn a_spread_into_a_variadic_parameter_binds_its_elements() {
        // The spread's element type fills the variadic parameter's, so the
        // generic result is known.
        refuses(
            "val g = fn<T>(x:num, ...p:T):list<T> { p }\n\
             val xs:list<str> = [\"a\"]\nval r:list<num> = g(1, ...xs)\n",
            "generic T was inferred as num",
        );
        compiles(
            "val g = fn<T>(x:num, ...p:T):list<T> { p }\n\
             val xs:list<str> = [\"a\"]\nval r:list<str> = g(1, ...xs)\n",
        );
    }

    #[test]
    fn never_is_the_result_of_a_function_that_does_not_return() {
        compiles(
            "val fail = fn(m:str):never { throw Error { type: \"t\", msg: m } }\n\
             val f = fn(v:num|nil):num {\n    if (v == nil) { fail(\"nil\") }\n    v + 1\n}\n",
        );
        compiles("val l:list<never> = []\n");
        refuses("val f = fn():never { 1 }\n", "expected never, got num");
        refuses(
            "val f = fn(v:num):never { if (v > 0) { throw Error { type: \"t\", msg: \"\" } } }\n",
            "expected never",
        );
        refuses("val f = fn():never<num> { 1 }\n", "never");
    }

    #[test]
    fn coverage_of_many_columns_takes_no_exponential_time() {
        // Without the default matrix, checking a wildcard over 24 booleans
        // tries each of their 2^24 combinations.
        let parameters = (0..24)
            .map(|index| format!("p{index}:bool"))
            .collect::<Vec<_>>()
            .join(", ");
        compiles(&format!(
            "val f = fn({parameters}):num match {{ [true, ...] => 1; [_, true, ...] => 2; _ => 3 }}\n"
        ));
    }

    #[test]
    fn structural_coverage_makes_a_closed_match_exhaustive() {
        // A tagged tuple union covered by list patterns of each tag.
        compiles(concat!(
            "type Act = [\"buy\", num]|[\"sell\", str]\n",
            "val f = fn(a:Act):num { match a { [\"buy\", n] => n; [\"sell\", _] => 0 } }\n",
        ));
    }

    #[test]
    fn a_bounded_type_parameter_keeps_the_callers_record_type() {
        compiles(concat!(
            "val shift = fn<T:{x: num}>(p:T):T { p + {x: p.x + 1} }\n",
            "type Place = {name: str, x: num}\n",
            "val home:Place = {name: \"home\", x: 1}\n",
            "val name:str = shift(home).name\n",
            // A literal's field types are widened: `T` is `{x: num, y: num}`.
            "val moved = shift({x: 1, y: 2})\n",
            "val x:num = moved.x\n",
        ));
    }

    #[test]
    fn a_type_argument_must_meet_its_bound_exactly() {
        let bound = "does not meet T's bound {x: num}";
        refuses(
            concat!(
                "val shift = fn<T:{x: num}>(p:T):T { p + {x: p.x + 1} }\n",
                "val r = shift({y: 1})\n"
            ),
            bound,
        );
        // A bound field is invariant: an `x` of `0` would not stay one.
        refuses(
            concat!(
                "val shift = fn<T:{x: num}>(p:T):T { p + {x: p.x + 1} }\n",
                "val z:{x: 0} = {x: 0}\nval r = shift(z)\n"
            ),
            bound,
        );
        refuses(
            concat!(
                "val shift = fn<T:{x: num}>(p:T):T { p + {x: p.x + 1} }\n",
                "val s:{x: str} = {x: \"a\"}\nval r = shift(s)\n"
            ),
            bound,
        );
    }

    #[test]
    fn a_bounded_value_has_only_its_bounds_fields() {
        refuses(
            "val f = fn<T:{x: num}>(p:T):num { p.y }\n",
            "known only by its bound",
        );
        refuses(
            "val f = fn<T:{x: num}>(p:T):T { p + {y: 1} }\n",
            "whose bound {x: num} does not list it",
        );
        refuses(
            "val f = fn<T:{x: num}>(p:T):T { p + {x: \"s\"} }\n",
            "but its bound gives it num",
        );
        // A `T` serves where its bound does.
        compiles("val g = fn(q:{x: num}):num { q.x }\nval f = fn<T:{x: num}>(p:T):num { g(p) }\n");
    }

    #[test]
    fn a_bound_is_a_record_type_of_no_type_parameter() {
        refuses("val f = fn<T:num>(p:T):T { p }\n", "must be a record type");
        refuses("val f = fn<T, U:{x: T}>(p:U):U { p }\n", "T");
    }

    #[test]
    fn cfg_gives_its_fallbacks_type_widened_as_a_vars() {
        let error = compile_with_builtins("val n = cfg(\"n\", 1)\nval s:str = n\n")
            .expect_err("a configured num is not a str");
        assert!(
            error.message.contains("expected str, got num"),
            "{}",
            error.message
        );
        // A list literal's length is not the configured list's.
        compile_with_builtins(
            "val words = cfg(\"w\", [\"a\", \"b\"])\nval w:list<str> = words :+ \"c\"\n",
        )
        .unwrap_or_else(|error| panic!("{}", error.message));
    }

    #[test]
    fn a_value_of_any_type_says_how_to_narrow_it() {
        refuses(
            "val v:any|nil = 1\nval n:num = v\n",
            "expected num, got any|nil; a value of any type is narrowed first",
        );
    }

    #[test]
    fn a_computed_import_is_a_map_of_any_value() {
        refuses(
            "val name = \"slug.\" + \"std\"\nval std = import(name)\nval z:bool = std\n",
            "got map<str, any|nil>",
        );
        refuses("val std = import(1)\n", "expected str, got num");
    }

    #[test]
    fn a_bare_kind_case_binds_the_subjects_own_type() {
        // `l` is the subject's `list<V>`, not a list of anything, even
        // through a recursive type.
        refuses(
            "type V = nil|num|list<V>\n\
             val f = fn(v:V):bool {\n\
             match v {\n\
             l:list => l\n\
             _ => false\n\
             }\n\
             }\n",
            "list<V>",
        );
    }

    #[test]
    fn a_bare_kind_case_leaves_the_other_members() {
        compile_with_builtins(
            "val f = fn(v:list<num>|{name: str}):str {\n\
             match v {\n\
             l:list => \"list\"\n\
             r => r.name\n\
             }\n\
             }\n",
        )
        .unwrap_or_else(|error| panic!("{}", error.message));
    }

    #[test]
    fn a_record_pattern_binds_its_fields_types() {
        let error = compile_with_builtins(
            "val f = fn(v:num|{kind: \"a\", xs: list<str>}|{kind: \"b\"}):bool {\n\
             match v {\n\
             {kind: \"a\", xs: xs} => xs\n\
             _ => false\n\
             }\n\
             }\n",
        )
        .expect_err("xs is a list<str>");
        assert!(error.message.contains("list<str>"), "{}", error.message);
    }

    #[test]
    fn an_alias_cycle_through_a_list_is_contractive() {
        compile_with_builtins(
            "type Stmt = Block|{node: \"print\", text: str}\n\
             type Block = {node: \"block\", body: list<Stmt>}\n\
             val count = fn(s:Stmt):num {\n\
             match s.node {\n\
             \"block\" => len(s.body)\n\
             _ => 1\n\
             }\n\
             }\n",
        )
        .unwrap_or_else(|error| panic!("{}", error.message));
    }

    #[test]
    fn a_function_serves_with_a_narrower_result_or_wider_parameters() {
        compile_with_builtins("val f:fn<any|nil, num> = fn(x:num):str { \"s\" }\n\
             val g:fn<num, num> = fn(x:any|nil):num { 1 }\n\
             val handlers:list<[str, fn<any|nil, num>]> = [[\"a\", fn(q) { \"s\" }], [\"b\", fn(q) { 1 }]]\n",
        )
        .unwrap_or_else(|error| panic!("{}", error.message));
        let error = compile_with_builtins("val h:fn<num, any|nil> = fn(x:num):num { x }\n")
            .expect_err("a function taking only nums cannot take any value");
        assert!(
            error.message.contains("expected fn<num, any|nil>"),
            "{}",
            error.message
        );
    }

    #[test]
    fn only_std_filter_narrows_by_its_predicate() {
        // A function of `filter`'s type may give what its predicate fails, as
        // this one does, so a local `filter` narrows nothing.
        let error = compile_with_builtins(
            "val filter = fn<T>(xs:list<T>, keep:fn<bool, T>):list<T> { xs }\n\
             val events:list<{kind: \"war\"}|{kind: \"rose\"}> = [{kind: \"rose\"}]\n\
             val wars:list<{kind: \"war\"}> = filter(events, fn(a) { a.kind == \"war\" })\n",
        )
        .expect_err("a local filter does not narrow");
        assert!(
            error.message.contains("expected list<{kind: \"war\"}>"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_literal_key_reads_a_typed_maps_value() {
        // The read is typed, not left unknown by the literal's member.
        let error = compile_with_builtins("val m:map<str, num> = {a: 1}\nval s:str = m[\"a\"]\n")
            .expect_err("a num is not a str");
        assert!(
            error.message.contains("expected str, got num"),
            "{}",
            error.message
        );
    }

    #[test]
    fn as_of_a_type_parameter_leaves_its_check_to_the_caller() {
        let checks = recorded_checks(
            "val rowsOf = fn<T>(data:any|nil):list<T> { data as list<T> }\n\
             val one = fn<T>(data:any|nil):T { data as T }\n\
             val rows:list<{id: num}> = rowsOf([{id: 1}])\n\
             val n:num = one(1)\n",
        );
        for line in [3, 4] {
            assert!(
                checks
                    .iter()
                    .any(|(at, place, _)| *at == line && matches!(place, CheckPlace::CallResult)),
                "line {line}: {checks:?}"
            );
        }
    }

    #[test]
    fn a_return_leaves_where_it_is_written() {
        // `found` is never `nil`: the case that would give it returns.
        compile_with_builtins("val f = fn(t:str|nil):str {\n val found = match t {\n nil => return \"none\"\n s => s\n }\n found + \"!\"\n}\n",
        )
        .unwrap_or_else(|error| panic!("{}", error.message));
    }

    #[test]
    fn a_union_of_map_literals_merges_member_by_member() {
        compile_with_builtins("type I = {type: str, from: num|nil, to: num|nil}\n\
             val f = fn(at:bool):I {\n val location = if (at) { {from: 1, to: 2} } else { {} }\n location + {type: \"x\"}\n}\n",
        )
        .unwrap_or_else(|error| panic!("{}", error.message));
    }

    #[test]
    fn a_call_of_a_function_valued_field_is_of_its_result() {
        let error = compile_with_builtins("type G = {state: fn<num>}\nval g:G = {state: fn() { 1 }}\nval mk = fn():G { g }\nval a:str = mk().state()\n",
        )
        .expect_err("state gives a num");
        assert!(
            error.message.contains("expected str, got num"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_spread_call_of_one_signature_is_of_its_plain_result() {
        let error = compile_with_builtins("val f = fn(...xs:any|nil):num { 1 }\nval args:list<any|nil> = [1]\nval a:str = f(...args)\n",
        )
        .expect_err("f gives a num");
        assert!(
            error.message.contains("expected str, got num"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_typed_binding_inside_a_pattern_binds_its_type() {
        let compiles = |body: &str| compile_with_builtins(body);
        compiles(
            "val f = fn(r:[bool, str|nil]):str { match r {\n [true, c: str] => c\n _ => \"\"\n} }\n\
             val g = fn(m:map<str, any|nil>):num { match m {\n {n: n: num} => n + 1\n _ => 0\n} }\n\
             val [first: num, second] = [5, \"x\"]\n\
             val n:num = first\n",
        )
        .unwrap_or_else(|error| panic!("{}", error.message));
        let error = compiles(
            "val f = fn(r:[bool, str|nil]):num { match r {\n [true, c: str] => c\n _ => 0\n} }\n",
        )
        .expect_err("c is a str");
        assert!(error.message.contains("got num|str"), "{}", error.message);
    }

    #[test]
    fn a_whole_number_is_a_literal_type_that_tags_a_union() {
        const REPLY: &str = "type Reply = [0, str]|[1]|[2, num, str]\n";
        let compiles = |body: &str| compile_with_builtins(body);
        compiles(&format!(
            "{REPLY}val read = fn(r:Reply):str {{ match r {{\n [0, line] => line\n [1] => \"end\"\n [2, errno, msg] => msg + errno\n}} }}\n\
             val tag = fn(r:Reply):str {{ match r[0] {{\n 0 => \"a\"\n 1 => \"b\"\n 2 => \"c\"\n}} }}\n\
             val code:0|1 = 1\n"
        ))
        .unwrap_or_else(|error| panic!("{}", error.message));
        for (body, message) in [
            (
                "val read = fn(r:Reply):str { match r {\n [0, line] => line\n} }\n",
                "missing",
            ),
            ("val c:0 = 1\n", "expected 0, got num"),
        ] {
            let error = compiles(&format!("{REPLY}{body}")).expect_err(body);
            assert!(error.message.contains(message), "{body}: {}", error.message);
        }
    }

    #[test]
    fn describe_gives_a_modules_declarations_typed() {
        let error =
            compile_with_builtins("val d = describe(\"slug.string\")[0]\nval n:num = d.name\n")
                .expect_err("a name is a str");
        assert!(
            error.message.contains("expected num, got str"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_select_is_of_the_values_its_cases_select_with() {
        let compiles = |body: &str| compile_with_builtins(body);
        for (body, message) in [
            (
                "val c:chan<num> = chan(1)\nval v:bool = select { recv c }\n",
                "got num|nil",
            ),
            ("val v:bool = select { after 1 }\n", "got nil"),
            (
                "val c:chan<num> = chan(1)\nval v:bool = select { recv c /> fn(x) { x }\n after 5 /> fn(_) { \"t\" } }\n",
                "got num|str|nil",
            ),
        ] {
            let error = compiles(body).expect_err(body);
            assert!(error.message.contains(message), "{body}: {}", error.message);
        }
    }

    #[test]
    fn an_inner_function_names_its_enclosing_functions_type_parameters() {
        let compiles = |body: &str| compile_with_builtins(body);
        compiles(
            "val first = fn<T>(xs:list<T>):T|nil {\n\
               val go = fn(i:num, ys:list<T>):T|nil { if (i < len(ys)) { ys[i] } else { nil } }\n\
               go(0, xs)\n\
             }\n\
             val n:num|nil = first([1, 2])\n",
        )
        .unwrap_or_else(|error| panic!("{}", error.message));
        // There `T` is the enclosing function's, fixed: not one to infer.
        let error = compiles("val f = fn<T>(x:T):T {\n val g = fn(y:T):T { y }\n g(1)\n}\n")
            .expect_err("1 is not a T");
        assert!(
            error.message.contains("expected T, got num"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_key_of_a_maps_own_key_type_removes() {
        compile_with_builtins("val remove = fn<K, V>(m:map<K, V>, k:K):map<K, V> { m - k }\n")
            .unwrap_or_else(|error| panic!("{}", error.message));
    }

    #[test]
    fn a_generic_result_made_by_an_unproven_generic_call_is_checked_by_its_caller() {
        // `rowsOf` returns `cast`'s result, which nothing in it could test:
        // its own caller checks it, as it would `cast`'s.
        let source = "val cast = fn<U>(v:any|nil):U { v }\n\
             val rowsOf = fn<T>(data:any|nil):list<T> { cast(data) }\n\
             val rows:list<{id: num}> = rowsOf([{id: \"x\"}])\n";
        let checks = recorded_checks(source);
        assert!(
            checks.iter().any(|(line, place, expected)| *line == 3
                && matches!(place, CheckPlace::CallResult)
                && expected == "list<{id: num}>"),
            "{checks:?}"
        );
    }

    #[test]
    fn appending_a_value_a_lists_elements_accept_keeps_their_type() {
        let compiles = |body: &str| compile_with_builtins(body);
        compiles("val xs:list<any|nil> = []\nval v:any|nil = 1\nval ys:list<any|nil> = xs :+ v\n")
            .unwrap_or_else(|error| panic!("{}", error.message));
        // One they do not accept leaves a list checked where it is used,
        // as a value of no type does only in gradual code.
        gradual_only!();
        compiles("val xs:list<num> = [1]\nval v:any|nil = 2\nval ys:list<num> = xs :+ v\n")
            .unwrap_or_else(|error| panic!("{}", error.message));
    }

    #[test]
    fn a_merge_into_a_union_of_records_sets_each_members_field() {
        const TYPES: &str = "type E = {kind: \"a\", by: num, leader: str|nil}|{kind: \"b\", who: str, leader: str|nil}\n";
        let compiles = |body: &str| compile_with_builtins(&format!("{TYPES}{body}"));
        compiles("val f = fn(e:E):E { e + {leader: \"x\"} }\n")
            .unwrap_or_else(|error| panic!("{}", error.message));
        // A field one member lacks is not set on any.
        let error = compiles("val f = fn(e:E):E { e + {who: \"x\"} }\n").expect_err("a has no who");
        assert!(
            error.message.contains("has no field `who`"),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_matchs_last_tag_case_narrows_to_the_one_member_left() {
        // The earlier cases leave one member, which is not a union.
        let source = "type D = {kind: \"deed\", deed: \"slew\", what: str}|{kind: \"deed\", deed: \"weakened\", against: num}\n\
             val f = fn(e:D):str {\n\
               match e.deed {\n\
                 \"slew\" => e.what\n\
                 \"weakened\" => { val x:bool = e.against\n \"\" }\n\
               }\n\
             }\n";
        let error = compile_with_builtins(source).expect_err("against is a num");
        assert!(
            error.message.contains("expected bool, got num"),
            "{}",
            error.message
        );
    }

    #[test]
    fn an_expected_type_reaches_the_calls_and_literals_that_make_a_value() {
        // A declared result's record field made by a call gives the call its
        // result, and so the function literal given to it its tuple.
        let source = "val map = fn<T, U>(vs:list<T>, f:fn<U, T>, acc:list<U> = []):list<U> match {\n\
               [[], ...] => acc\n\
               [[h, ...t], ...] => recur(t, f, acc :+ f(h))\n\
             }\n\
             type Act = [\"buy\", num]|[\"sell\", str]\n\
             type Menu = {entries: list<{key: str, act: Act}>}\n\
             val menu = fn():Menu {\n\
               {entries: map([1, 2], fn(i) { {key: \"k\", act: [\"buy\", i]} })}\n\
             }\n";
        compile_with_builtins(source).unwrap_or_else(|error| panic!("{}", error.message));
    }

    #[test]
    fn a_val_of_a_vars_value_ranges_over_its_keys() {
        // A `val` holding a `var`'s map is no `var`: its keys read values.
        compile_with_builtins(
            "val filter = fn<T>(vs:list<T>, f:fn<bool, T>, acc:list<T> = []):list<T> match {\n\
               [[], ...] => acc\n\
               [[h, ...t], ...] if h /> f() => recur(t, f, acc :+ h)\n\
               [[h, ...t], ...] => recur(t, f, acc)\n\
             }\n\
             var things:map<str, list<num>> = {}\n\
             val f = fn():list<str> {\n\
               val now = things\n\
               filter(keys(now), fn(k) { len(now[k]) > 0 })\n\
             }\n",
        )
        .unwrap_or_else(|error| panic!("{}", error.message));
    }

    #[test]
    fn a_literal_given_to_a_parametric_function_checks_no_parameters() {
        use slug_vm::PackedOpcode::CheckFailed;
        gradual_only!();
        // `fold` passes `f` only its own `v` and elements and `f`'s results,
        // so a literal given it, with a proven start, checks nothing on entry;
        // from an unproven start it checks its accumulator.
        let checks = |start: &str| {
            let source = format!(
                "val fold = fn<T, A>(vs:list<T>, v:A, f:fn<A, A, T>):A match {{\n\
                   [[], ...] => v\n\
                   [[h, ...t], ...] => recur(t, f(v, h), f)\n\
                 }}\n\
                 type E = {{n: num, xs: list<str>}}\n\
                 val bump = fn(e:E, x:num):E {{ e + {{n: e.n + x}} }}\n\
                 val dyn = fn(x) {{ x }}\n\
                 val run = fn(e:E):E {{ fold([1, 2], {start}, fn(acc, x) {{ bump(acc, x) }}) }}\n"
            );
            let program = compile_with_builtins(&source).expect("folds compile");
            (0..program.chunk_count())
                .map(|index| {
                    program
                        .chunk(index)
                        .expect("existing chunk")
                        .code
                        .iter()
                        .filter(|instruction| instruction.opcode == CheckFailed)
                        .count()
                })
                .sum::<usize>()
        };
        assert!(
            checks("e") < checks("dyn(e)"),
            "{} {}",
            checks("e"),
            checks("dyn(e)")
        );

        // A generic that keeps `f` or binds it in a case is not parametric:
        // the literal checks its parameter. (One cannot pass `f` a value not
        // of `A`: the checker rejects that.)
        let entry_checks = |callee: &str| {
            let source = format!(
                "{callee}\n\
                 type E = {{n: num, xs: list<str>}}\n\
                 val bump = fn(e:E):E {{ e + {{n: e.n + 1}} }}\n\
                 val run = fn(e:E) {{ g(e, fn(acc) {{ bump(acc) }}) }}\n"
            );
            let program = compile_with_builtins(&source).expect("calls compile");
            (0..program.chunk_count())
                .map(|index| {
                    program
                        .chunk(index)
                        .expect("existing chunk")
                        .code
                        .iter()
                        .filter(|instruction| instruction.opcode == CheckFailed)
                        .count()
                })
                .sum::<usize>()
        };
        let parametric = entry_checks("val g = fn<A>(v:A, f:fn<A, A>):A { f(v) }");
        for unsound in [
            "var kept = []\nval g = fn<A>(v:A, f:fn<A, A>):A { kept = [f]\n f(v) }",
            "val g = fn<A>(v:A, f:fn<A, A>):A match {\n  [x, h] => h(x)\n}",
        ] {
            assert!(entry_checks(unsound) > parametric, "{unsound}");
        }
    }

    #[test]
    fn a_checked_assignment_leaves_the_var_of_its_declared_type() {
        // The first assignment is checked; the copy after it is proven, so
        // only one check is made.
        let checks = recorded_checks(
            "type W = {n: num, s: list<str>}\n\
             var w:W = {n: 0, s: [\"a\"]}\n\
             val dyn = fn(x) { x }\n\
             val tick = fn() {\n\
               w = w + {s: dyn([\"x\"])}\n\
               w = w + {n: w.n + 1}\n\
             }\n",
        );
        let assignments = checks
            .iter()
            .filter(|(_, place, _)| matches!(place, CheckPlace::Assignment(_)))
            .map(|(line, _, _)| *line)
            .collect::<Vec<_>>();
        assert_eq!(assignments, vec![5]);
    }

    #[test]
    fn a_call_checks_its_unproven_arguments_where_it_is() {
        // `f(1, m.k)` proves `1` and not `m.k`: the call checks `m.k`
        // against `str`, at line 3, before it enters past `f`'s own checks.
        let checks = recorded_checks(
            "val f = fn(n:num, s:str):str { s }\n\
             val g = fn(m:map) {\n\
               f(1, m.k)\n\
             }\n",
        );
        assert!(checks.contains(&(
            3,
            CheckPlace::Parameter {
                name: "s".into(),
                index: 1,
                inferred: false,
            },
            "str".to_string(),
        )));
        assert!(!checks.iter().any(|(line, place, _)| *line == 3
            && matches!(place, CheckPlace::Parameter { index: 0, .. })));
    }

    #[test]
    fn a_generic_call_takes_a_recursive_type() {
        // Solving `V` to a recursive type once looked for functions in it by
        // unfolding it without end.
        recorded_checks(
            "type T = num|map<str, T>\n\
             val g = fn<V>(m:V):V { m }\n\
             val f = fn(m:T) { g(m) }\n",
        );
    }

    #[test]
    fn forward_calls_destructuring_and_empty_literals_are_proven() {
        // `later` is declared after the call, `[v, j]` destructures a tuple,
        // and `[[], i]` holds an empty list where a `list<num>` is expected:
        // the checker proves each, so nothing is checked when it runs.
        let checks = recorded_checks(
            "val first = fn(i:num):[list<num>, num] {\n\
               val [v, j] = later(i)\n\
               if (j > 0) { [v, j] } else { [[], i] }\n\
             }\n\
             val later = fn(i:num):[list<num>, num] { [[i], i - 1] }\n",
        );
        let parameter = |name: &str, line| {
            (
                line,
                CheckPlace::Parameter {
                    name: name.into(),
                    index: 0,
                    inferred: false,
                },
                "num".to_string(),
            )
        };
        assert_eq!(checks, vec![parameter("i", 1), parameter("i", 5)]);
    }

    #[test]
    fn a_call_through_a_function_value_checks_its_result() {
        let checks = recorded_checks(
            "val apply = fn(f:fn<str, num>) { f(1) }\n\
             val each = fn<T>(f:fn<T, num>) { f(1) }\n",
        );
        assert_eq!(
            checks,
            vec![
                (1, CheckPlace::CallResult, "str".into()),
                (
                    1,
                    CheckPlace::Parameter {
                        name: "f".into(),
                        index: 0,
                        inferred: false
                    },
                    "fn<str, num>".into()
                ),
                (
                    2,
                    CheckPlace::Parameter {
                        name: "f".into(),
                        index: 0,
                        inferred: false
                    },
                    "fn<T0, num>".into()
                ),
            ]
        );
    }

    #[test]
    fn a_struct_field_checks_a_value_the_checker_could_not_prove() {
        let checks = recorded_checks(
            "val dynamic = fn(x) { x }\n\
             val Pet = struct { name: str, age }\n\
             val rex = Pet { name: dynamic(\"Rex\"), age: dynamic(3) }\n\
             val proven = rex + { name: \"Max\" }\n\
             val unproven = rex + { name: dynamic(\"Max\") }\n",
        );
        assert_eq!(
            checks,
            vec![
                (2, CheckPlace::Field("name".into()), "str".into()),
                (3, CheckPlace::Field("name".into()), "str".into()),
                (5, CheckPlace::Field("name".into()), "str".into()),
            ]
        );
    }

    #[test]
    fn a_generic_call_checks_a_result_its_callee_could_not_prove() {
        let checks = recorded_checks(
            "val dynamic = fn(x) { x }\n\
             val launder = fn<T>(x:T):T { dynamic(x) }\n\
             val n:num = launder(1)\n\
             val early = fn():num { later(1) }\n\
             val later = fn<T>(x:T):T { dynamic(x) }\n\
             val identity = fn<T>(x:T):T { x }\n\
             val m:num = identity(1)\n\
             val outer = fn():num {\n\
               val first = fn():num { second(1) }\n\
               val second = fn<T>(x:T):T { dynamic(x) }\n\
               first()\n\
             }\n",
        );
        assert_eq!(
            checks,
            vec![
                (3, CheckPlace::CallResult, "num".into()),
                // A call before its callee is checked takes its declared
                // result, which the callee turns out not to prove: the
                // call checks it, as any other.
                (4, CheckPlace::CallResult, "num".into()),
                (9, CheckPlace::CallResult, "num".into()),
            ]
        );
    }

    #[test]
    fn a_type_argument_from_an_unchecked_function_value_leaves_the_result_unproven() {
        let checks = recorded_checks(
            "val apply = fn<T, U>(x:T, f:fn<U, T>):U { f(x) }\n\
             val viaValue = fn(g:fn<str, num>):str { apply(1, g) }\n\
             val viaLiteral = fn():str { apply(1, fn(n) { \"s\" }) }\n",
        );
        let parameter = |name: &str, index| CheckPlace::Parameter {
            name: name.into(),
            index,
            inferred: false,
        };
        assert_eq!(
            checks,
            vec![
                (1, parameter("f", 1), "fn<T1, T0>".into()),
                (2, CheckPlace::CallResult, "str".into()),
                (2, parameter("g", 0), "fn<str, num>".into()),
                (
                    3,
                    CheckPlace::Parameter {
                        name: "n".into(),
                        index: 0,
                        inferred: true,
                    },
                    "num".into()
                ),
            ]
        );
    }

    #[test]
    fn a_foreign_result_and_a_schema_s_annotated_fields_are_checked() {
        let checks = recorded_checks(
            "foreign raw = fn(x:num):num\n\
             foreign loose = fn(x)\n\
             val Pet = struct { name: str, age }\n",
        );
        // A schema checks what its annotated fields are given, wherever the
        // struct is made: a construction may not know the schema.
        assert_eq!(
            checks,
            vec![
                (1, CheckPlace::ForeignResult, "num".into()),
                (3, CheckPlace::Field("name".into()), "str".into()),
            ]
        );
    }

    #[test]
    fn inferred_signatures_propagate_direct_calls() {
        let signatures = analyzed_signatures(
            "export val divide = fn(value) { value / 10 }\n\
             export val apply = fn(value) { divide(value) }\n",
        );

        for name in ["divide", "apply"] {
            let signature = &signatures[name];
            assert_eq!(signature.parameters[0].value_type, Type::Num);
            assert_eq!(signature.result, Type::Num);
        }
    }

    #[test]
    fn inferred_signatures_join_nil_partitions() {
        let signatures = analyzed_signatures(
            "export val divide = fn(value) { value / 10 }\n\
             export val nil_first = fn(value) { if (value == nil) { 0 } else { value / 10 } }\n\
             export val non_nil_first = fn(value) { if (value != nil) { value / 10 } else { 0 } }\n\
             export val wrapped = fn(value) { if (value == nil) { 0 } else { divide(value) } }\n",
        );

        for name in ["nil_first", "non_nil_first", "wrapped"] {
            let signature = &signatures[name];
            assert_eq!(
                signature.parameters[0].value_type,
                Type::union([Type::Nil, Type::Num])
            );
            assert_eq!(signature.result, Type::Num);
        }
    }

    #[test]
    fn cyclic_unannotated_calls_do_not_create_body_derived_constraints() {
        gradual_only!();
        let signatures = analyzed_signatures(
            "export val self = fn(value) { self(value) }\n\
             export val left = fn(value) { right(value) }\n\
             export val right = fn(value) { left(value) }\n",
        );

        for name in ["self", "left", "right"] {
            let signature = &signatures[name];
            assert_eq!(signature.parameters[0].value_type, Type::universal());
            assert_eq!(signature.result, Type::Unknown);
        }
    }

    fn binary(left: Expr, operator: Binary, right: Expr) -> Expr {
        Expr::new(
            ExprKind::Binary {
                left: Box::new(left),
                operator,
                right: Box::new(right),
            },
            span(),
            test_end(),
        )
    }

    fn candidate(bound_types: Vec<Type>) -> InstantiatedCandidate {
        InstantiatedCandidate {
            bound_types,
            generic_arity: 0,
            non_variadic: true,
            uses_empty_variadic: false,
            result: Type::Unknown,
            identity: CallableSignature {
                generic_arity: 0,
                type_parameter_names: Vec::new(),
                parameters: Vec::new(),
                result: Type::Unknown,
                inferred_alternatives: Vec::new(),
                result_unproven: Some(false),
                parametric: false,
                bounds: Vec::new(),
            }
            .identity(),
        }
    }

    #[test]
    fn parameter_constraints_follow_control_flow_paths() {
        let negate = || {
            Expr::new(
                ExprKind::Prefix {
                    operators: vec![(Prefix::Negate, span())],
                    value: Box::new(name("value")),
                },
                span(),
                test_end(),
            )
        };
        let body = |else_branch: Option<Expr>| {
            Expr::new(
                ExprKind::If {
                    condition: Box::new(binary(name("value"), Binary::Less, name("limit"))),
                    then_branch: Box::new(negate()),
                    else_branch: else_branch.map(Box::new),
                },
                span(),
                test_end(),
            )
        };
        let parameters = [parameter("value"), parameter("limit")];

        // Both paths negate `value`, so it must be a number.
        let constraints =
            parameter_constraints(&parameters, &body(Some(negate())), &Environment::new())
                .expect("numeric body requirements collect");
        assert_eq!(constraints.requirements["value"].value_type, Type::Num);
        // Ordering two parameters may compare numbers or strings, so only the
        // negation constrains `value`, and `limit` stays unconstrained.
        assert_eq!(constraints.requirements["limit"].value_type, Type::Unknown);

        // Without an `else`, a path that does not negate `value` finishes, so
        // nothing requires it to be a number.
        let constraints = parameter_constraints(&parameters, &body(None), &Environment::new())
            .expect("numeric body requirements collect");
        assert_eq!(constraints.requirements["value"].value_type, Type::Unknown);
    }

    #[test]
    fn inferred_plus_alternatives_cover_the_five_runtime_families() {
        let body = binary(name("left"), Binary::Add, name("right"));
        let constraints = parameter_constraints(
            &[parameter("left"), parameter("right")],
            &body,
            &Environment::new(),
        )
        .expect("plus operands collect");
        let alternatives =
            inferred_plus_alternatives(&[parameter("left"), parameter("right")], &constraints)
                .expect("unconstrained plus body retains every family");

        assert_eq!(
            alternatives
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            vec![
                "(num, num) -> num",
                "(str, A0) -> str",
                "(list<A0>, list<A1>) -> list<A0|A1>",
                "(bytes, bytes) -> bytes",
                "(map<A0, A1>, map<A2, A3>) -> map<A0|A2, A1|A3>",
            ]
        );
    }

    #[test]
    fn inferred_plus_alternatives_intersect_numeric_body_facts() {
        let body = Expr::new(
            ExprKind::Block(vec![
                binary(name("left"), Binary::Add, name("right")),
                binary(name("left"), Binary::Divide, name("right")),
            ]),
            span(),
            test_end(),
        );
        let constraints = parameter_constraints(
            &[parameter("left"), parameter("right")],
            &body,
            &Environment::new(),
        )
        .expect("numeric body requirements collect");
        let alternatives =
            inferred_plus_alternatives(&[parameter("left"), parameter("right")], &constraints)
                .expect("numeric requirement retains the numeric alternative");

        assert_eq!(
            alternatives
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            vec!["(num, num) -> num"]
        );
    }

    #[test]
    fn inferred_subtract_alternatives_preserve_map_keys_without_unifying_them() {
        let body = binary(name("map"), Binary::Subtract, name("key"));
        let constraints = parameter_constraints(
            &[parameter("map"), parameter("key")],
            &body,
            &Environment::new(),
        )
        .expect("subtract operands collect");
        let alternatives =
            inferred_subtract_alternatives(&[parameter("map"), parameter("key")], &constraints)
                .expect("unconstrained subtraction body retains both families");

        assert_eq!(
            alternatives
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
            vec!["(num, num) -> num", "(map<A0, A1>, map-key) -> map<A0, A1>"]
        );
        let map = Type::Map(Some((Box::new(Type::Num), Box::new(Type::Str))));
        assert!(
            alternatives[1]
                .instantiate(&[map.clone(), Type::union([Type::Num, Type::Str])])
                .is_some()
        );
        assert!(
            alternatives[1]
                .instantiate(&[map, Type::List(Some(Box::new(Type::Num)))])
                .is_none()
        );
    }

    #[test]
    fn parameter_constraints_include_defaults_and_recur_arguments() {
        let mut value = parameter("value");
        value.default = Some(Expr::new(
            ExprKind::Binary {
                left: Box::new(name("value")),
                operator: Binary::Divide,
                right: Box::new(name("other")),
            },
            span(),
            test_end(),
        ));
        let body = Expr::new(
            ExprKind::Recur(vec![CallArgument::Positional(Expr::new(
                ExprKind::Binary {
                    left: Box::new(name("other")),
                    operator: Binary::Modulo,
                    right: Box::new(name("value")),
                },
                span(),
                test_end(),
            ))]),
            span(),
            test_end(),
        );
        let constraints =
            parameter_constraints(&[value, parameter("other")], &body, &Environment::new())
                .expect("defaults and recur expressions collect");

        assert_eq!(constraints.requirements["value"].value_type, Type::Num);
        assert_eq!(constraints.requirements["other"].value_type, Type::Num);
    }

    #[test]
    fn parameter_constraints_exclude_nested_and_ineligible_parameters() {
        let mut explicit = parameter("explicit");
        explicit.annotation = Some(TypeAnnotation::Name("str".into()));
        let mut rest = parameter("rest");
        rest.variadic = true;
        let mut discard = parameter("_");
        discard.discard = true;
        let body = Expr::new(
            ExprKind::Block(vec![
                Expr::new(
                    ExprKind::Binary {
                        left: Box::new(name("explicit")),
                        operator: Binary::Divide,
                        right: Box::new(name("rest")),
                    },
                    span(),
                    test_end(),
                ),
                Expr::new(
                    ExprKind::Function {
                        type_parameters: Vec::new(),
                        type_bounds: Vec::new(),
                        parameters: vec![parameter("outer")],
                        return_annotation: None,
                        body: Box::new(Expr::new(
                            ExprKind::Binary {
                                left: Box::new(name("outer")),
                                operator: Binary::Divide,
                                right: Box::new(name("outer")),
                            },
                            span(),
                            test_end(),
                        )),
                    },
                    span(),
                    test_end(),
                ),
            ]),
            span(),
            test_end(),
        );
        let constraints = parameter_constraints(
            &[parameter("outer"), explicit, rest, discard],
            &body,
            &Environment::new(),
        )
        .expect("ineligible and nested requirements are ignored");

        assert!(matches!(
            constraints.requirements["outer"].value_type,
            Type::Unknown
        ));
        assert!(!constraints.requirements.contains_key("explicit"));
        assert!(!constraints.requirements.contains_key("rest"));
        assert!(!constraints.requirements.contains_key("_"));
    }

    #[test]
    fn solved_parameter_signature_rejects_an_incompatible_direct_call() {
        let error = compile_with_builtins("val divide = fn(value) { value / 10 }\ndivide(\"no\")")
            .expect_err("a known string argument cannot satisfy the inferred num parameter");

        assert_eq!(error.kind, super::super::SourceErrorKind::Semantic);
        assert!(error.message.contains("expected num, got str"));
    }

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
        let masked =
            opcodes("val f = fn(xs:list<num>, n:num) { (xs[0] & 255) + (n >> 4) }\nf([1], 2)");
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
        let local =
            opcodes("val f = fn(r:{a: num, b: num}) { val g = fn() { r.a }\n r.b + g() }\n");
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
        let dynamic =
            opcodes("val values = [1, 2]\nval at = fn(index:num) { values[index + 1] }\n");
        assert!(dynamic.contains(&ReadIndex), "{dynamic:?}");
        assert!(!dynamic.contains(&GetIndex) && !dynamic.contains(&GetIndexConstant));
        // A key that calls something reads the name first, as written.
        let called =
            opcodes("var values = [1, 2]\nval k = fn() { 0 }\nval at = fn() { values[k()] }\n");
        assert!(called.contains(&GetIndex), "{called:?}");
        assert!(!called.contains(&ReadIndex));
    }

    #[test]
    fn narrower_parameter_types_are_more_specific() {
        let narrow = candidate(vec![Type::Str]);
        let broad = candidate(vec![Type::universal()]);
        assert!(more_specific(&narrow, &broad));
        assert!(!more_specific(&broad, &narrow));
    }

    #[test]
    fn incomparable_parameter_types_do_not_break_ties_by_order() {
        let string = candidate(vec![Type::Str]);
        let number = candidate(vec![Type::Num]);
        assert!(!more_specific(&string, &number));
        assert!(!more_specific(&number, &string));
    }

    #[test]
    fn lower_generic_arity_breaks_equivalent_instantiation_ties() {
        let concrete = candidate(vec![Type::Str]);
        let mut generic = candidate(vec![Type::Str]);
        generic.generic_arity = 1;
        assert!(more_specific(&concrete, &generic));
        assert!(!more_specific(&generic, &concrete));
    }

    #[test]
    fn generic_list_element_inference_preserves_known_result_types() {
        let signature = CallableSignature {
            generic_arity: 1,
            type_parameter_names: Vec::new(),
            parameters: vec![CallableParameter {
                label: Some("values".into()),
                value_type: Type::List(Some(Box::new(Type::Generic(0)))),
                has_default: false,
                variadic: false,
                inferred: false,
            }],
            result: Type::union([Type::Generic(0), Type::Nil]),
            inferred_alternatives: Vec::new(),
            result_unproven: Some(false),
            parametric: false,
            bounds: Vec::new(),
        };
        let database = Type::Resource(ResourceIdentity::declared("db.slug", "Database"));
        let status = Type::Enum(
            super::super::semantic::EnumIdentity::declared("status.slug", "Status"),
            Vec::new(),
        );
        let user = Type::Struct(
            Some(super::super::semantic::SchemaIdentity::declared(
                "user.slug",
                "User",
            )),
            Vec::new(),
        );

        for element in [Type::Str, database, status, user] {
            let actual = Type::List(Some(Box::new(element.clone())));
            let mut substitutions = HashMap::new();
            infer(
                &signature.parameters[0].value_type,
                &actual,
                &mut substitutions,
                &SourceSpan::new("test", 1, 1),
            )
            .expect("infer list element type");
            assert_eq!(
                substitute(&signature.result, &substitutions),
                Type::union([element, Type::Nil])
            );
        }
    }

    #[test]
    fn generic_inference_descends_through_structured_container_positions() {
        let span = SourceSpan::new("test", 1, 1);
        let cases = [
            (
                Type::List(Some(Box::new(Type::Generic(0)))),
                Type::List(Some(Box::new(Type::Str))),
            ),
            (
                Type::Map(Some((
                    Box::new(Type::Generic(0)),
                    Box::new(Type::Generic(1)),
                ))),
                Type::Map(Some((Box::new(Type::Str), Box::new(Type::Num)))),
            ),
            (
                Type::Channel(Some(Box::new(Type::Generic(0)))),
                Type::Channel(Some(Box::new(Type::Str))),
            ),
            (
                Type::Task(Some(Box::new(Type::Generic(0)))),
                Type::Task(Some(Box::new(Type::Num))),
            ),
            (
                Type::Function(Some(vec![Type::Generic(0), Type::Generic(1)])),
                Type::Function(Some(vec![Type::Str, Type::Num])),
            ),
            (
                Type::Tuple(vec![Type::Generic(0), Type::Generic(1)]),
                Type::Tuple(vec![Type::Str, Type::Num]),
            ),
            (
                Type::union([Type::Generic(0), Type::Bool]),
                Type::union([Type::Str, Type::Bool]),
            ),
        ];

        for (expected, actual) in cases {
            let mut substitutions = HashMap::new();
            infer(&expected, &actual, &mut substitutions, &span)
                .expect("infer through structured generic position");
            assert_ne!(substitute(&expected, &substitutions), expected);
        }
    }

    #[test]
    fn repeated_generic_parameters_require_one_exact_non_nil_type() {
        let span = SourceSpan::new("test", 1, 1);
        for (expected, actuals) in [
            (
                vec![Type::Generic(0), Type::Generic(0)],
                vec![Type::Str, Type::Str],
            ),
            (
                vec![
                    Type::List(Some(Box::new(Type::Generic(0)))),
                    Type::Generic(0),
                ],
                vec![Type::List(Some(Box::new(Type::Str))), Type::Str],
            ),
        ] {
            let mut substitutions = HashMap::new();
            for (expected, actual) in expected.iter().zip(&actuals) {
                infer(expected, actual, &mut substitutions, &span)
                    .expect("matching occurrences infer the same type");
            }
            assert_eq!(substitutions.get(&0), Some(&Type::Str));
        }

        let mut substitutions = HashMap::new();
        infer(&Type::Generic(0), &Type::Str, &mut substitutions, &span)
            .expect("first occurrence infers string");
        let error = infer(&Type::Generic(0), &Type::Num, &mut substitutions, &span)
            .expect_err("incompatible occurrence is rejected instead of widened");
        assert!(error.to_string().starts_with("expected str, got num"));
    }

    #[test]
    fn nullable_generic_positions_extract_the_non_nil_type() {
        let span = SourceSpan::new("test", 1, 1);
        for (expected, actual) in [
            (
                Type::union([Type::Generic(0), Type::Nil]),
                Type::union([Type::Str, Type::Nil]),
            ),
            (
                Type::List(Some(Box::new(Type::union([Type::Generic(0), Type::Nil])))),
                Type::List(Some(Box::new(Type::union([Type::Str, Type::Nil])))),
            ),
        ] {
            let mut substitutions = HashMap::new();
            infer(&expected, &actual, &mut substitutions, &span)
                .expect("nullable position infers its non-nil component");
            assert_eq!(substitutions.get(&0), Some(&Type::Str));
        }

        // A bare parameter takes the whole type, `nil` included.
        let mut substitutions = HashMap::new();
        infer(
            &Type::Generic(0),
            &Type::union([Type::Str, Type::Nil]),
            &mut substitutions,
            &span,
        )
        .expect("a bare parameter may be nilable");
        assert_eq!(
            substitutions.get(&0),
            Some(&Type::union([Type::Str, Type::Nil]))
        );
    }

    #[test]
    fn independent_generic_parameters_do_not_contaminate_each_other() {
        let span = SourceSpan::new("test", 1, 1);
        let expected = Type::Map(Some((
            Box::new(Type::Generic(0)),
            Box::new(Type::Generic(1)),
        )));
        let actual = Type::Map(Some((Box::new(Type::Str), Box::new(Type::Num))));
        let mut substitutions = HashMap::new();
        infer(&expected, &actual, &mut substitutions, &span)
            .expect("independent map key and value generics infer");
        assert_eq!(substitutions.get(&0), Some(&Type::Str));
        assert_eq!(substitutions.get(&1), Some(&Type::Num));
    }

    #[test]
    fn explicit_generic_arguments_match_inferred_substitutions() {
        let signature = CallableSignature {
            generic_arity: 1,
            type_parameter_names: Vec::new(),
            parameters: vec![CallableParameter {
                label: Some("values".into()),
                value_type: Type::List(Some(Box::new(Type::Generic(0)))),
                has_default: false,
                variadic: false,
                inferred: false,
            }],
            result: Type::union([Type::Generic(0), Type::Nil]),
            inferred_alternatives: Vec::new(),
            result_unproven: Some(false),
            parametric: false,
            bounds: Vec::new(),
        };
        let actual = Type::List(Some(Box::new(Type::Str)));
        let mut inferred = HashMap::new();
        infer(
            &signature.parameters[0].value_type,
            &actual,
            &mut inferred,
            &SourceSpan::new("test", 1, 1),
        )
        .expect("infer explicit-equivalent substitution");
        let explicit = HashMap::from([(0, Type::Str)]);
        assert_eq!(
            substitute(&signature.result, &inferred),
            substitute(&signature.result, &explicit)
        );
    }

    #[test]
    fn known_list_spreads_infer_a_sole_variadic_generic_parameter() {
        let parameter = CallableParameter {
            label: Some("values".into()),
            value_type: Type::Generic(0),
            has_default: false,
            variadic: true,
            inferred: false,
        };
        let actual = Type::List(Some(Box::new(Type::Str)));
        let parameters = [parameter];
        let actuals = [actual];
        let bound = bind_arguments(&parameters, &[ArgumentShape::Spread], &actuals)
            .expect("known spread binds");
        let mut substitutions = HashMap::new();
        infer(
            &bound.values[0].1.value_type,
            bound.values[0].2,
            &mut substitutions,
            &SourceSpan::new("test", 1, 1),
        )
        .expect("spread element infers generic");
        assert_eq!(substitutions.get(&0), Some(&Type::Str));
    }

    #[test]
    fn unprovable_spreads_do_not_bypass_argument_binding() {
        let parameters = [
            CallableParameter {
                label: Some("prefix".into()),
                value_type: Type::Str,
                has_default: false,
                variadic: false,
                inferred: false,
            },
            CallableParameter {
                label: Some("values".into()),
                value_type: Type::Generic(0),
                has_default: false,
                variadic: true,
                inferred: false,
            },
        ];
        let actuals = [Type::List(Some(Box::new(Type::Str)))];
        assert!(bind_arguments(&parameters, &[ArgumentShape::Spread], &actuals).is_none());
    }

    #[test]
    fn nullable_generic_lists_preserve_invariant_nominal_elements() {
        let file = Type::Resource(ResourceIdentity::declared("files.slug", "File"));
        let socket = Type::Resource(ResourceIdentity::declared("sockets.slug", "Socket"));
        let expected = Type::List(Some(Box::new(Type::union([Type::Generic(0), Type::Nil]))));
        let file_list = Type::List(Some(Box::new(Type::union([file.clone(), Type::Nil]))));
        let socket_list = Type::List(Some(Box::new(Type::union([socket, Type::Nil]))));
        let span = SourceSpan::new("test", 1, 1);
        let mut substitutions = HashMap::new();
        infer(&expected, &file_list, &mut substitutions, &span)
            .expect("nullable file list infers File");
        assert_eq!(substitutions.get(&0), Some(&file));
        assert!(infer(&expected, &socket_list, &mut substitutions, &span).is_err());
    }

    #[test]
    fn named_generic_arguments_contribute_without_defaulted_parameters() {
        let parameters = [
            CallableParameter {
                label: Some("value".into()),
                value_type: Type::Generic(0),
                has_default: false,
                variadic: false,
                inferred: false,
            },
            CallableParameter {
                label: Some("fallback".into()),
                value_type: Type::Generic(0),
                has_default: true,
                variadic: false,
                inferred: false,
            },
        ];
        let actuals = [Type::Str];
        let bound = bind_arguments(&parameters, &[ArgumentShape::Named("value")], &actuals)
            .expect("named required argument binds with omitted default");
        let mut substitutions = HashMap::new();
        infer(
            &bound.values[0].1.value_type,
            bound.values[0].2,
            &mut substitutions,
            &SourceSpan::new("test", 1, 1),
        )
        .expect("named argument infers generic");
        assert_eq!(substitutions.get(&0), Some(&Type::Str));
    }

    #[test]
    fn unresolved_generic_substitutions_remain_unknown_not_any() {
        let mut substitutions = HashMap::new();
        infer(
            &Type::Generic(0),
            &Type::Unknown,
            &mut substitutions,
            &SourceSpan::new("test", 1, 1),
        )
        .expect("dynamic evidence does not resolve a generic");
        assert!(substitutions.is_empty());
        assert_eq!(substitute(&Type::Generic(0), &substitutions), Type::Unknown);
    }

    #[test]
    fn generic_mismatch_diagnostics_include_the_inferred_type() {
        let signature = CallableSignature {
            generic_arity: 1,
            type_parameter_names: Vec::new(),
            parameters: vec![
                CallableParameter {
                    label: None,
                    value_type: Type::Generic(0),
                    has_default: false,
                    variadic: false,
                    inferred: false,
                },
                CallableParameter {
                    label: None,
                    value_type: Type::Generic(0),
                    has_default: false,
                    variadic: false,
                    inferred: false,
                },
            ],
            result: Type::Generic(0),
            inferred_alternatives: Vec::new(),
            result_unproven: Some(false),
            parametric: false,
            bounds: Vec::new(),
        };
        let result = instantiate_candidate(
            &signature,
            &[ArgumentShape::Positional, ArgumentShape::Positional],
            &[Type::Str, Type::Num],
            None,
            &[],
            &SourceSpan::new("test", 1, 1),
            &Environment::new(),
            true,
            None,
        );
        let Err(error) = result else {
            panic!("incompatible generic arguments must fail");
        };
        assert!(error.message.contains("generic T0 was inferred as str"));
    }
}
