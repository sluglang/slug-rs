//! Operators and indexing: the result types of binary and prefix
//! operators, record merges and field updates, and indexes and slices.

use super::call_facts::is_key_of;
use super::call_facts::stable_path;
use super::calls::check_call;
use super::declarations::expression_binding;
use super::declarations::known_struct_field_type;
use super::narrowing::apply_flow_facts;
use super::narrowing::condition_facts;

use std::collections::HashSet;

use slug_vm::{SourceSpan, Value};

use super::declarations::known_struct_schema;
use super::expectation::as_expected_tuple;
use super::nil_starts::explain_nil_start;
use super::type_relations::{
    is_dynamic_operation_type, is_map_key_type, type_intersection, type_subtract,
};
use super::{check_expression, require};
use crate::source::{
    SourceError, SourceErrorCode,
    ast::{Binary, Expr, ExprKind, Prefix},
    environment::{CheckPlace, Environment},
    semantic::Type,
};

pub(super) fn binary_result(
    operator: Binary,
    left: &Type,
    right: &Type,
    span: &SourceSpan,
) -> Result<Type, SourceError> {
    // `??`, `&&` and `||` do not always run their right side, so one that
    // never completes, as `x ?? throw "no"`, does not end what they are in.
    let short_circuits = matches!(operator, Binary::And | Binary::Or | Binary::Coalesce);
    if matches!(left, Type::Never) || (!short_circuits && matches!(right, Type::Never)) {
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
pub(super) fn coalesce_result(left: &Type, right: &Type) -> Type {
    match type_subtract(left, &Type::Nil) {
        None => right.clone(),
        Some(present) if present == *left && !matches!(left, Type::Unknown) => present,
        Some(present) => Type::union([present, right.clone()]),
    }
}

pub(super) fn bitwise_result(
    left: &Type,
    right: &Type,
    span: &SourceSpan,
) -> Result<Type, SourceError> {
    if is_dynamic_operation_type(left) || is_dynamic_operation_type(right) {
        return Ok(Type::Unknown);
    }
    match (left, right) {
        (Type::Num, Type::Num) => Ok(Type::Num),
        (Type::Bytes, Type::Bytes | Type::Num) | (Type::Num, Type::Bytes) => Ok(Type::Bytes),
        _ => invalid_operation("bitwise operator", left, right, span),
    }
}

pub(super) fn prefix_result(
    operator: Prefix,
    value: &Type,
    span: &SourceSpan,
) -> Result<Type, SourceError> {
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

pub(super) fn bit_not_result(value: &Type, span: &SourceSpan) -> Result<Type, SourceError> {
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
pub(super) fn literal_family(expression: &Expr) -> Option<Type> {
    crate::source::stack::grow(|| match &expression.kind {
        ExprKind::Value(Value::Int(_) | Value::Float(_)) => Some(Type::Num),
        ExprKind::Value(Value::Str(_)) | ExprKind::Interpolate(_) => Some(Type::Str),
        ExprKind::Pack { .. } => Some(Type::Bytes),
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
pub(super) fn ordering_operands(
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

pub(super) fn numeric_operands(
    left: &Type,
    right: &Type,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    require_operation_operand(&Type::Num, left, span)?;
    require_operation_operand(&Type::Num, right, span)
}

pub(super) fn add_result(
    left: &Type,
    right: &Type,
    span: &SourceSpan,
) -> Result<Type, SourceError> {
    if matches!(left, Type::Str) {
        return Ok(Type::Str);
    }
    if let Some(merged) = record_merge(left, right, span)? {
        return Ok(merged);
    }
    // An empty map merged with a map literal gives the literal's fields.
    if matches!(left, Type::Map(None)) && matches!(right, Type::Record { map: true, .. }) {
        return Ok(right.clone());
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
            .all(|member| matches!(member, Type::Record { map: true, .. } | Type::Map(None)))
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
            ..
        },
        Type::Record {
            fields: right_fields,
            map: true,
            ..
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
pub(super) fn is_field_merge_target(value_type: &Type) -> bool {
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
pub(super) fn check_field_update(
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
        // A closed record lists every key, so a merge may add one.
        if merge
            && schema.is_none()
            && matches!(result, Type::Record { closed: false, .. })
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
    if let Type::Record {
        fields,
        map,
        closed,
    } = &result
    {
        let kept = fields
            .iter()
            .filter(|(name, _)| !replaced.contains(name))
            .cloned();
        return Ok(Type::record_of_kind(
            kept.chain(record_fields).collect(),
            *map,
            *closed,
        ));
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

/// A closed record type merged with another type of exact keys, a closed one
/// or a map literal's, is closed: the right's fields over the left's. `None`
/// when neither is closed, or either is not of exact keys.
fn closed_merge(left: &Type, right: &Type) -> Option<Type> {
    let left = left.unfolded();
    let (
        Type::Record {
            fields: left_fields,
            ..
        },
        Type::Record {
            fields: right_fields,
            ..
        },
    ) = (&left, right)
    else {
        return None;
    };
    let closed = |side: &Type| matches!(side, Type::Record { closed: true, .. });
    if !(left.is_exact_record() && right.is_exact_record() && (closed(&left) || closed(right))) {
        return None;
    }
    let kept = left_fields
        .iter()
        .filter(|(name, _)| right.record_field(name).is_none())
        .cloned();
    Some(Type::record_of_kind(
        kept.chain(right_fields.iter().cloned()).collect(),
        false,
        true,
    ))
}

/// `record + {k: v, ...}`, for a record type, which may describe a map or a
/// struct: it sets fields, as `copy` does, so each key must be one the type
/// lists, and the result is the record type with each set field of its new
/// value's type. `None` when `left` is no record type or `right` no literal
/// of constant keys.
pub(super) fn record_merge(
    left: &Type,
    right: &Type,
    span: &SourceSpan,
) -> Result<Option<Type>, SourceError> {
    // A bounded type parameter's value stays one when the merge sets fields
    // its bound lists to values of their types: its fields are exactly
    // those types.
    if let Type::Generic(index) = left
        && let Some(bound) = crate::source::semantic::type_parameter_bound(*index)
        && let Type::Record {
            fields: set,
            map: true,
            ..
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
    if let Some(merged) = closed_merge(left, right) {
        return Ok(Some(merged));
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
        Type::Record {
            fields, map: false, ..
        },
        Type::Record {
            fields: set,
            map: true,
            ..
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

pub(super) fn subtract_result(
    left: &Type,
    right: &Type,
    span: &SourceSpan,
) -> Result<Type, SourceError> {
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

pub(super) fn multiply_result(
    left: &Type,
    right: &Type,
    span: &SourceSpan,
) -> Result<Type, SourceError> {
    if is_dynamic_operation_type(left) || is_dynamic_operation_type(right) {
        return Ok(Type::Unknown);
    }
    match (left, right) {
        (Type::Num, Type::Num) => Ok(Type::Num),
        (Type::Str, Type::Num) => Ok(Type::Str),
        _ => invalid_operation("*", left, right, span),
    }
}

pub(super) fn list_append_result(
    list: &Type,
    value: &Type,
    span: &SourceSpan,
) -> Result<Type, SourceError> {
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

/// The type of `value` where `expected` wants a tuple, when it ends in list
/// literals: each branch of an `if` or a `match` and the last value of a
/// block, a list literal of the length a tuple wants becoming that tuple,
/// and one that does not complete adding nothing. `None` when a branch ends
/// otherwise.
pub(super) fn tuple_tails(
    expected: &Type,
    value: &Expr,
    environment: &Environment,
) -> Option<Type> {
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
pub(super) fn constant_index(index: &Expr, length: usize) -> Option<usize> {
    let value = match &index.kind {
        ExprKind::Value(Value::Int(value)) => *value,
        ExprKind::Prefix { operators, value } if operators.len() == 1 => {
            match (&operators[0].0, &value.kind) {
                (crate::source::ast::Prefix::Negate, ExprKind::Value(Value::Int(value))) => {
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

pub(super) fn index_result(
    collection: &Type,
    index: &Type,
    span: &SourceSpan,
) -> Result<Type, SourceError> {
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

pub(super) fn slice_result(collection: &Type, span: &SourceSpan) -> Result<Type, SourceError> {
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

pub(super) fn require_operation_operand(
    expected: &Type,
    actual: &Type,
    span: &SourceSpan,
) -> Result<(), SourceError> {
    if is_dynamic_operation_type(actual) || actual.is_assignable_to(expected) {
        return Ok(());
    }
    require(expected, actual, span)
}

pub(super) fn invalid_operation(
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

/// A binary operation, including a pipeline into a call.
#[allow(clippy::too_many_lines)]
pub(super) fn check_binary(
    expression: &Expr,
    left: &Expr,
    operator: Binary,
    right: &Expr,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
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
            ExprKind::Name(_) | ExprKind::TypeApply { .. } | ExprKind::Index { .. } => check_call(
                right,
                &[],
                right,
                environment,
                type_parameters,
                Some(left_type),
            ),
            // A subjectless `match` matches the value piped to it.
            ExprKind::Match { subject: None, .. } => {
                environment.record_implicit_subject(right.span.clone(), left_type);
                check_expression(right, environment, type_parameters)
            }
            // A function written here runs now.
            _ => {
                let result = check_expression(right, environment, type_parameters);
                environment.forget_after_wait(&right.span);
                result
            }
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
        environment.carry_vars(&right_environment);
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
    let right_type = if matches!(operator, Binary::Coalesce) {
        // It runs only when the left side is `nil`.
        let mut right_environment = environment.clone();
        let right_type = check_expression(right, &mut right_environment, type_parameters)?;
        environment.carry_vars(&right_environment);
        right_type
    } else {
        check_expression(right, environment, type_parameters)?
    };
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
            let right_type = as_expected_tuple(&left_type, right, right_type, environment);
            (left_type, right_type)
        }
        _ => (left_type, right_type),
    };
    binary_result(operator, &left_type, &right_type, &expression.span)
}

/// An index: a module's export, a record's field, or a collection's element.
#[allow(clippy::too_many_lines)]
pub(super) fn check_index(
    expression: &Expr,
    collection: &Expr,
    index: &Expr,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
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
        && let Some(bound) = crate::source::semantic::type_parameter_bound(*parameter)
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
                    crate::source::semantic::schema_fields(&identity, &arguments)?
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
