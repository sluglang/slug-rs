//! Runtime checks at typed boundaries: the checks the type checker recorded
//! for a site, lowered to the VM's check kinds and match types.

use slug_vm::{ForeignResourceSignature, MatchPattern, MatchType, Op, SourceSpan, Value};

use super::super::SourceError;
use super::super::ast::{CallArgument, Expr, ExprKind, Parameter};
use super::super::environment::{BoundaryCheck, CheckPlace};
use super::super::state::State;
use super::Compiler;
use super::patterns::{PatternOperand, lower_match_type};

/// What a check of a value against `value_type` tests, or `None` when it
/// tests nothing: `unknown`, a type parameter, whose check is erased, and a
/// type every value conforms to. A function, task, or channel type tests the
/// value's kind; a tuple, each position; a recursive type, by unfolding as
/// the value is walked; and a generic struct, its fields that use a type
/// parameter, with its type arguments.
pub(super) fn lower_check_type(
    value_type: &super::super::semantic::Type,
    operands: &mut Vec<PatternOperand>,
    reachable: &mut dyn FnMut(&str) -> bool,
) -> Option<MatchType> {
    lower_check_type_in(value_type, operands, reachable, &mut Vec::new())
}

/// [`lower_check_type`] inside the recursive types `recursion` names,
/// innermost last.
pub(super) fn lower_check_type_in(
    value_type: &super::super::semantic::Type,
    operands: &mut Vec<PatternOperand>,
    reachable: &mut dyn FnMut(&str) -> bool,
    recursion: &mut Vec<String>,
) -> Option<MatchType> {
    use super::super::semantic::Type;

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
        Type::Sink(_) => Some(MatchType::Sink),
        Type::Source(_) => Some(MatchType::Source),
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
            let fields = super::super::semantic::parameterized_fields(identity, arguments)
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
pub(super) fn check_kinds(constraint: &MatchType) -> Option<u32> {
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
        MatchType::Sink => k::SINK,
        MatchType::Source => k::SOURCE,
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
pub(super) fn shallow_check_kinds(constraint: &MatchType) -> Option<u32> {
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
pub(super) fn check_place_text(place: &CheckPlace) -> String {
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
        CheckPlace::ForeignSend(index) => format!("what host code sends into argument {index}"),
    }
}

impl Compiler {
    /// A named function given to a parametric function, as a literal that
    /// calls it by name past its checks, `fn(a, b) { insert(a, b) }`: the
    /// function passes it only values its other arguments and results prove,
    /// as it would a literal of its own.
    pub(super) fn trusted_reference(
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

    /// Emits a check that the function on the stack, which stays there, may
    /// be entered by the call at `site`, whose values the checker did not
    /// prove: every one of its parameters' entry checks establishes its type.
    pub(super) fn emit_unchecked_call_guard(state: &mut State, site: &SourceSpan) {
        let failed = state.match_case(
            MatchPattern::Constrained {
                pattern: Box::new(MatchPattern::Wildcard),
                constraint: MatchType::EntersUnchecked,
            },
            0,
            site,
        );
        let end = state.jump(site);
        state.patch(failed);
        let message = state.constant(Value::string(
            "a function whose parameters a check can establish\0a call through a bare `fn` or with a spread",
        ));
        state.emit(Op::CheckFailed(message), site);
        state.patch(end);
    }

    /// Emits the runtime checks the checker recorded at `site` whose places
    /// `wanted` selects, of the value on the stack, which stays there.
    pub(super) fn emit_checks(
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
    pub(super) fn parameter_kinds(&self, site: &SourceSpan, index: usize) -> Option<u32> {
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
    pub(super) fn schema_field_check(
        &self,
        site: &SourceSpan,
        name: &str,
    ) -> Option<(u32, String)> {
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

    /// `signature`, with its result checked when the checker recorded a
    /// check of the result of the `foreign` declaration at `site`. Host code
    /// gives its result, which is checked in full when it returns: a
    /// `list<str>` is checked to be a list of strings. A type whose check
    /// needs a value from where it is written, as a schema it names, is
    /// checked by its outermost part's kind.
    pub(super) fn check_foreign_result(
        &self,
        signature: ForeignResourceSignature,
        site: &SourceSpan,
    ) -> ForeignResourceSignature {
        let signature = self.check_foreign_sends(signature, site);
        let check = self.boundary_checks.get(site).and_then(|checks| {
            checks
                .iter()
                .find(|check| matches!(check.place, CheckPlace::ForeignResult))
        });
        let Some(check) = check else {
            return signature;
        };
        let mut operands = Vec::new();
        let Some(constraint) = lower_check_type(&check.runtime, &mut operands, &mut |_| false)
        else {
            return signature;
        };
        let expected = check.expected.to_string();
        if let Some(kinds) = check_kinds(&constraint) {
            return signature.with_result_kinds(kinds, expected);
        }
        if operands.is_empty() {
            return signature.with_result_type(constraint, expected);
        }
        match shallow_check_kinds(&constraint) {
            Some(kinds) => signature.with_result_kinds(kinds, expected),
            None => signature,
        }
    }

    /// `signature`, with what host code sends into each sink the `foreign`
    /// declaration at `site` takes checked against the sink's type, when
    /// the checker recorded that check and it needs no value from where it
    /// is written. A sink of `any|nil` takes every value, and checks none.
    fn check_foreign_sends(
        &self,
        mut signature: ForeignResourceSignature,
        site: &SourceSpan,
    ) -> ForeignResourceSignature {
        for check in self.boundary_checks.get(site).into_iter().flatten() {
            let CheckPlace::ForeignSend(index) = check.place else {
                continue;
            };
            let mut operands = Vec::new();
            if let Some(accepts) = lower_check_type(&check.runtime, &mut operands, &mut |_| false)
                && operands.is_empty()
            {
                signature = signature.with_send_type(index, accepts);
            }
        }
        signature
    }

    /// The value constant naming the deep check of `value_type`, in the
    /// canonical form a function's result signature and a
    /// `CallPositionalResult` compare: the lowered check's structure, which
    /// equal checks share. `None` when the check is not a deep one, or
    /// needs operands, as a schema named by a value does.
    pub(super) fn signature_constant(
        &mut self,
        state: &mut State,
        value_type: &super::super::semantic::Type,
    ) -> Option<usize> {
        let mut operands = Vec::new();
        let mut reachable = |name: &str| {
            let first = name.split('.').next().unwrap_or(name);
            state.lookup(first).is_some()
                || self.globals.contains_key(first)
                || self.is_builtin(first)
        };
        let constraint = lower_check_type(value_type, &mut operands, &mut reachable)?;
        if !operands.is_empty() || check_kinds(&constraint).is_some() {
            return None;
        }
        let text = format!("{constraint:?}");
        let value = self
            .signatures
            .entry(text)
            .or_insert_with_key(|text| Value::string(text.clone()))
            .clone();
        Some(state.constant(value))
    }

    /// Emits one check of the value on the stack: a match against
    /// `_: expected`, leaving the value, whose failure is a runtime error
    /// naming the place.
    pub(super) fn emit_check(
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
}
