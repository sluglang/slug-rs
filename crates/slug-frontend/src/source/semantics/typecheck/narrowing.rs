//! Flow facts: what a condition or a tag test proves about a binding on
//! each branch.

use slug_vm::Value;

use super::expectation::literal_type;
use crate::source::{
    SourceError, SourceErrorCode, SourceSpan,
    ast::{Binary, Expr, ExprKind},
    environment::{Ended, Environment},
    semantic::Type,
};

/// Narrowed types known on one control-flow path: a binding's own, or that of
/// a string-keyed member of an immutable binding. Facts retain their actual
/// `Type` values, including nominal identities, so match constraints can share
/// this representation with direct conditions.
pub(super) type FlowFacts = Vec<FlowFact>;

#[derive(Clone, Debug)]
pub(super) enum FlowFact {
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
pub(super) fn tag_narrowing(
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
pub(super) fn lists_literal(value_type: &Type, literal: &Type) -> bool {
    let is = |member: &Type| member == literal;
    match value_type.unfolded() {
        Type::Union(members) => members.iter().any(is),
        other => is(&other),
    }
}

/// `value_type`, a union of record or tuple types, split by its tag at
/// `index` against `texts`, as `tag_narrowing` does.
pub(super) fn tag_split(value_type: &Type, index: &Expr, texts: &[Type]) -> Option<(Type, Type)> {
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
pub(super) fn tag_facts(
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

pub(super) fn condition_facts(
    expression: &Expr,
    environment: &Environment,
) -> (FlowFacts, FlowFacts) {
    crate::source::stack::grow(|| {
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
                let known = still_holding(left_known, right, environment)
                    .chain(right_known)
                    .collect();
                return if and {
                    (known, Vec::new())
                } else {
                    (Vec::new(), known)
                };
            }
            ExprKind::Prefix { operators, value }
                if operators
                    .iter()
                    .all(|(operator, _)| matches!(operator, crate::source::ast::Prefix::Not)) =>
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
            ExprKind::Index { collection, index } => match &collection.kind {
                ExprKind::Name(name)
                    if environment.lookup(name).is_some_and(|binding| {
                        binding.declared.is_none()
                            && !matches!(&index.kind, ExprKind::Value(Value::Str(key))
                                    if binding
                                        .members
                                        .get(key.as_ref())
                                        .is_some_and(|member| member.declared.is_some()))
                    }) =>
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

/// The `facts` that still hold once `later` has run.
fn still_holding(
    facts: FlowFacts,
    later: &Expr,
    environment: &Environment,
) -> impl Iterator<Item = FlowFact> {
    facts.into_iter().filter(move |fact| match fact {
        FlowFact::Binding(name, _) => !may_assign(later, name, environment),
        FlowFact::Member(..) => true,
    })
}

/// Whether running `expression` may assign the `var` `name`.
pub(super) fn may_assign(expression: &Expr, name: &str, environment: &Environment) -> bool {
    crate::source::stack::grow(|| {
        let site = environment
            .lookup(name)
            .and_then(|binding| binding.site.clone());
        let Some(site) = site else {
            return false;
        };
        let direct = match &expression.kind {
            // A function's body runs only when it is called.
            ExprKind::Function { .. } => return false,
            ExprKind::Assign { name: assigned, .. } => assigned.as_str() == name,
            ExprKind::Call { .. } => environment.effects.call_assigns(&expression.span, &site),
            ExprKind::Select(_) | ExprKind::Nursery { .. } => {
                environment.effects.wait_assigns(&site)
            }
            // `x /> f` calls `f`, which is then a function passed around.
            ExprKind::Binary {
                operator: Binary::Pipeline,
                right,
                ..
            } if !matches!(right.kind, ExprKind::Call { .. }) => {
                environment.effects.wait_assigns(&site)
            }
            _ => false,
        };
        let mut found = direct;
        expression.for_each_child(|child| found |= may_assign(child, name, environment));
        found
    })
}

/// Forgets what is known of the `var`s the `defer`s among `values` assign,
/// as they run when the block of `values` exits.
pub(super) fn forget_deferred(values: &[Expr], environment: &mut Environment) {
    for value in values {
        let ExprKind::Defer { value, .. } = &value.kind else {
            continue;
        };
        for name in environment.var_names() {
            if may_assign(value, &name, environment) {
                environment.forget_var(&name);
            }
        }
    }
}

pub(super) fn apply_flow_facts(environment: &mut Environment, facts: FlowFacts) {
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

/// Says of a mismatch in `expression` which call or wait ended what was known
/// of a `var` it reads, as a `nil` test of it, which otherwise reads as if it
/// had done nothing.
pub(super) fn explain_ended_narrowing(
    mut error: SourceError,
    expression: &Expr,
    environment: &Environment,
) -> SourceError {
    if !matches!(error.code, SourceErrorCode::TypeMismatch)
        || error.span.as_ref() != Some(&expression.span)
        // Expressions at one place may each be asked.
        || error.message.contains(ENDED)
    {
        return error;
    }
    let Some((name, ended)) = ended_var(expression, &error, environment) else {
        return error;
    };
    let SourceSpan { line, column, .. } = ended.at;
    let cause = if ended.waited {
        format!("another task may assign it while this one waits at {line}:{column}")
    } else {
        format!("the call at {line}:{column} may assign it")
    };
    error.message = format!(
        "{}: what was known of `{name}` {ENDED}, since {cause}; test it again afterwards, or bind it to a `val` first",
        error.message
    );
    error
}

const ENDED: &str = "no longer holds";

/// The `var` that `expression` itself reads, as an operand or an argument,
/// whose narrowing a call or a wait ended and whose type `error` refuses.
/// `None` where another such read is of the same type, since either may be
/// the one refused.
fn ended_var(
    expression: &Expr,
    error: &SourceError,
    environment: &Environment,
) -> Option<(String, Ended)> {
    let mut names = Vec::new();
    let mut read = |expression: &Expr| {
        if let ExprKind::Name(name) = &expression.kind {
            names.push(name.clone());
        }
    };
    match &expression.kind {
        // What is wrong in one of these is reported where it is.
        ExprKind::Block(_)
        | ExprKind::Function { .. }
        | ExprKind::If { .. }
        | ExprKind::Match { .. } => {}
        ExprKind::Name(_) => read(expression),
        _ => expression.for_each_child(&mut read),
    }
    let found = |name: &str| {
        let binding = environment.lookup(name)?;
        Some((binding, binding.value_type.to_string()))
    };
    names.iter().find_map(|name| {
        let (binding, value_type) = found(name)?;
        let ended = binding.ended.as_deref()?;
        let refused = match &error.actual {
            Some(actual) => **actual == *value_type,
            None => error.message.contains(&value_type),
        };
        let alone = names
            .iter()
            .filter(|other| found(other).is_some_and(|(_, other)| other == value_type))
            .count()
            == 1;
        (binding.declared.as_ref() == Some(&binding.value_type) && refused && alone)
            .then(|| (name.clone(), ended.clone()))
    })
}
