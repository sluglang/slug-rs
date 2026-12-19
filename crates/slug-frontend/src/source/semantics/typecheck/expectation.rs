//! Expected types passed down to literals, function literals, and calls
//! before they are checked.

use slug_vm::Value;

use super::generics::first_generic_parameter;
use super::operators::tuple_tails;
use crate::source::{
    ast::{Binary, Expr, ExprKind, ListElement},
    environment::Environment,
    semantic::Type,
};

/// The literal type of `value`, a string or a whole number, as a case or a
/// comparison tests it; `None` for any other value.
pub(super) fn literal_type(value: &Value) -> Option<Type> {
    match value {
        Value::Str(text) => Some(Type::Text(text.to_string())),
        Value::Int(number) => Some(Type::Number(*number)),
        _ => None,
    }
}

/// The literal type `literal` in `expected`, itself or a member of it.
pub(super) fn expected_literal(expected: &Type, literal: &Type) -> Option<Type> {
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
pub(super) fn expect_down(value: &Expr, expected: &Type, environment: &Environment) {
    // A union of kinds, as `str|list`, constrains a call's result rather than
    // saying what to infer it as.
    let precise = !matches!(expected.unfolded(), Type::Union(members)
        if members.iter().filter(|member| !matches!(member, Type::Nil)).count() > 1
            && !members.iter().all(|member| matches!(member.unfolded(), Type::Record { .. } | Type::Tuple(_) | Type::Text(_) | Type::Number(_) | Type::Nil)));
    crate::source::stack::grow(|| match &value.kind {
        ExprKind::Call { .. } if precise => {
            environment.expect_result(value.span.clone(), expected.clone());
        }
        ExprKind::Binary {
            operator: Binary::Pipeline,
            right,
            ..
        } if precise => environment.expect_result(right.span.clone(), expected.clone()),
        // A declared function named here may fit a function type through
        // its signatures.
        ExprKind::Name(_) | ExprKind::Index { .. } if expects_function(expected) => {
            environment.expect_function(value.span.clone(), expected.clone());
        }
        ExprKind::Function { .. } => {
            if let poly @ Type::Poly { .. } = expected.unfolded() {
                environment.expect_poly(value.span.clone(), poly);
            }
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

/// Whether `expected` is a function type, or a union with one.
fn expects_function(expected: &Type) -> bool {
    match expected.unfolded() {
        Type::Function(Some(_)) => true,
        Type::Union(members) => members
            .iter()
            .any(|member| matches!(member.unfolded(), Type::Function(Some(_)))),
        _ => false,
    }
}

/// An empty literal where a list or map is expected, as that type: it has
/// no elements to be otherwise, so `[]` is a `list<str>` where one is wanted.
pub(super) fn as_expected_empty(expected: &Type, value: &Expr) -> Option<Type> {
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
pub(super) fn as_expected_map_values(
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
pub(super) fn as_expected_tuple(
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
