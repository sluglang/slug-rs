//! Body-derived inference of unannotated parameters: the constraints each
//! path through a function's body puts on its parameters, joined over the
//! paths that finish.

use std::collections::{HashMap, HashSet};

use slug_vm::{SourceSpan, Value};

use super::declarations::expression_binding;
use super::generics::{ArgumentShape, bind_arguments};
use super::operators::literal_family;
use super::patterns::{is_irrefutable_pattern, spans_families};
use crate::source::{
    SourceError, SourceErrorCode,
    ast::{
        Binary, CallArgument, Expr, ExprKind, ListElement, MapPatternKey, MatchCase, Parameter,
        Pattern, Prefix, SelectCaseKind, Tag,
    },
    environment::Environment,
    semantic::Type,
};

/// Requirements gathered for one function's unannotated parameters.
///
/// This state is intentionally scoped to the declaration currently being
/// checked. In particular, a nested function gets its own state rather than
/// contributing evidence to an enclosing parameter.
#[derive(Debug)]
pub(super) struct ParameterConstraints {
    /// What the path being collected requires of each parameter; once the
    /// body is collected, what every path that finishes requires.
    pub(super) requirements: HashMap<String, ParameterRequirement>,
    /// Whether the path being collected still runs: `return` and `throw`
    /// end it.
    pub(super) reachable: bool,
    /// The requirements of each path that left through `return`.
    pub(super) exits: Vec<HashMap<String, ParameterRequirement>>,
    /// The requirements the operator collection found, which known-call
    /// propagation reads but does not change.
    pub(super) facts: HashMap<String, Type>,
    /// Whether the body leaves through `return`, so its result is not only
    /// its final expression.
    pub(super) returns: bool,
}

#[derive(Clone, Debug)]
pub(super) struct ParameterRequirement {
    pub(super) value_type: Type,
    pub(super) span: SourceSpan,
}

/// Where one path of a branch ended.
pub(super) struct ConstraintPath {
    pub(super) requirements: HashMap<String, ParameterRequirement>,
    pub(super) reachable: bool,
}

impl ParameterConstraints {
    pub(super) fn for_parameters(parameters: &[Parameter]) -> Self {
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
            returns: false,
        }
    }

    /// Collects one path of a branch from the current point, and returns
    /// where it ended, leaving the current point as it was.
    pub(super) fn path(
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
    pub(super) fn untaken(&self) -> ConstraintPath {
        ConstraintPath {
            requirements: self.requirements.clone(),
            reachable: self.reachable,
        }
    }

    /// Continues from the paths of a branch that still run. A body may take
    /// any of them, so a parameter keeps a requirement only when every one
    /// has it; with none still running, neither does the current path.
    pub(super) fn join(&mut self, paths: Vec<ConstraintPath>) {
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
    pub(super) fn finish(&mut self) {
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
    pub(super) fn start_known_calls(&mut self) -> HashMap<String, ParameterRequirement> {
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
    pub(super) fn combine(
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
    pub(super) fn require(
        &mut self,
        expression: &Expr,
        value_type: Type,
    ) -> Result<(), SourceError> {
        let ExprKind::Name(name) = &expression.kind else {
            return Ok(());
        };
        self.require_name(name, value_type, &expression.span, Some(expression))
    }

    pub(super) fn require_name(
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
    pub(super) fn narrow_from_nested_functions(
        &mut self,
        expression: &Expr,
        environment: &Environment,
        shadowed: &HashSet<String>,
    ) -> Result<(), SourceError> {
        crate::source::stack::grow(|| {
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

    pub(super) fn narrow_from_nested_function(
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

    pub(super) fn include_nil_partition(&mut self, name: &str) {
        let Some(requirement) = self.requirements.get_mut(name) else {
            return;
        };
        if !matches!(requirement.value_type, Type::Unknown) {
            requirement.value_type = Type::union([requirement.value_type.clone(), Type::Nil]);
        }
    }

    pub(super) fn collect_nil_partitions(&mut self, expression: &Expr) {
        crate::source::stack::grow(|| match &expression.kind {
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

    #[allow(clippy::too_many_lines)]
    pub(super) fn collect(&mut self, expression: &Expr) -> Result<(), SourceError> {
        crate::source::stack::grow(|| {
            match &expression.kind {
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
                    for (index, case) in cases.iter().enumerate() {
                        let mut path = self.path(|constraints| {
                            // An earlier case whose patterns always match ran
                            // its guard, and it failed, before this case.
                            for guard in always_tried_guards(&cases[..index]) {
                                constraints.collect(guard)?;
                            }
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

    pub(super) fn collect_tags(&mut self, tags: &[Tag]) -> Result<(), SourceError> {
        crate::source::stack::grow(|| {
            for tag in tags {
                for argument in &tag.arguments {
                    self.collect(argument)?;
                }
            }
            Ok(())
        })
    }

    pub(super) fn collect_arguments(
        &mut self,
        arguments: &[CallArgument],
    ) -> Result<(), SourceError> {
        crate::source::stack::grow(|| {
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
    pub(super) fn collect_known_calls(
        &mut self,
        expression: &Expr,
        environment: &Environment,
    ) -> Result<(), SourceError> {
        crate::source::stack::grow(|| match &expression.kind {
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
                        let selected = Some(
                            signature
                                .parameters
                                .iter()
                                .map(|parameter| parameter.value_type.clone())
                                .collect::<Vec<_>>(),
                        );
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
                for (index, case) in cases.iter().enumerate() {
                    let mut path = self.path(|constraints| {
                        for guard in always_tried_guards(&cases[..index]) {
                            constraints.collect_known_calls(guard, environment)?;
                        }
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
    pub(super) fn body_fact_type(&self, expression: &Expr) -> Type {
        let ExprKind::Name(name) = &expression.kind else {
            return Type::Unknown;
        };
        self.facts.get(name).cloned().unwrap_or(Type::Unknown)
    }

    pub(super) fn collect_known_call_arguments(
        &mut self,
        arguments: &[CallArgument],
        environment: &Environment,
    ) -> Result<(), SourceError> {
        crate::source::stack::grow(|| {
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

    pub(super) fn collect_pattern(&mut self, pattern: &Pattern) -> Result<(), SourceError> {
        crate::source::stack::grow(|| match pattern {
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

pub(super) fn parameter_constraints(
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
    // A parameter tested against `nil` takes `nil` as well as what its other
    // uses require.
    constraints.collect_nil_partitions(body);
    Ok(constraints)
}

/// For a condition comparing a parameter with `nil`, gives the path it takes
/// when the parameter is `nil` the other path's requirement of it, if it has
/// none of its own: that path holds only `nil`, which the nil partition adds
/// to the requirement.
pub(super) fn cover_nil_path(
    condition: &Expr,
    then: &mut ConstraintPath,
    otherwise: &mut ConstraintPath,
) {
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
pub(super) fn assume(path: &mut ConstraintPath, condition: &Expr, holds: bool) {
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
pub(super) fn assume_short_circuit(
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
/// The guards of `earlier` cases that every value reaching a later case has
/// run: those of cases whose patterns all match whatever they are given.
pub(super) fn always_tried_guards(earlier: &[MatchCase]) -> impl Iterator<Item = &Expr> {
    earlier.iter().filter_map(|case| {
        case.patterns
            .iter()
            .all(|pattern| is_irrefutable_pattern(&pattern.pattern))
            .then_some(case.guard.as_ref())
            .flatten()
    })
}

pub(super) fn assume_match_case(path: &mut ConstraintPath, case: &MatchCase) {
    if let Some(guard) = &case.guard {
        assume(path, guard, true);
    }
}

/// The parameters `condition` evaluating to `holds` shows to equal a
/// literal, with the literal's type.
pub(super) fn literal_equalities<'a>(
    condition: &'a Expr,
    holds: bool,
    facts: &mut Vec<(&'a str, Type)>,
) {
    crate::source::stack::grow(|| {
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
pub(super) fn joined_requirements(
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

pub(super) fn solved_parameter_types(constraints: &ParameterConstraints) -> HashMap<String, Type> {
    constraints
        .requirements
        .iter()
        .filter(|(_, requirement)| !matches!(requirement.value_type, Type::Unknown))
        .map(|(name, requirement)| (name.clone(), requirement.value_type.clone()))
        .collect()
}
