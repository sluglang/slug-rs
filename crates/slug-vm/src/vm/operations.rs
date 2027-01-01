use crate::sync::Rc;
use alloc::{borrow::ToOwned, string::String, vec::Vec};
use core::cmp::Ordering;

#[cfg(feature = "metrics")]
use core::cell::RefCell;

use crate::{
    BinaryOperator, MatchMapKey, MatchPattern, MatchRest, MatchType, StructValue, Value,
    collections::{Bytes, Map},
};

use super::RuntimeErrorKind;
#[cfg(feature = "metrics")]
use super::VmMetrics;

fn finite_float(value: f64) -> Result<Value, String> {
    value
        .is_finite()
        .then_some(Value::Float(value))
        .ok_or_else(|| "numeric operation produced a non-finite number".into())
}

#[allow(clippy::cast_precision_loss)]
pub(super) fn numbers(left: Value, right: Value) -> Result<(f64, f64), String> {
    match (left, right) {
        (Value::Int(a), Value::Int(b)) => Ok((a as f64, b as f64)),
        (Value::Int(a), Value::Float(b)) => Ok((a as f64, b)),
        (Value::Float(a), Value::Int(b)) => Ok((a, b as f64)),
        (Value::Float(a), Value::Float(b)) => Ok((a, b)),
        (a, b) => Err(format!(
            "expected numbers, got {} and {}",
            a.type_name(),
            b.type_name()
        )),
    }
}
/// Applies `operator` to two integers or two floats without taking either
/// value, or returns `None` for every other case, including overflow and a
/// non-finite result, which the owned operations report.
#[inline]
pub(super) fn numeric_binary(
    operator: BinaryOperator,
    left: &Value,
    right: &Value,
) -> Option<Value> {
    use BinaryOperator as B;
    match (left, right) {
        (Value::Int(a), Value::Int(b)) => {
            let (a, b) = (*a, *b);
            Some(match operator {
                B::Add | B::AddNum => Value::Int(a.checked_add(b)?),
                B::Subtract | B::SubtractNum => Value::Int(a.checked_sub(b)?),
                B::Multiply | B::MultiplyNum => Value::Int(a.checked_mul(b)?),
                B::Equal => Value::Bool(a == b),
                B::Greater | B::GreaterNum => Value::Bool(a > b),
                B::Less | B::LessNum => Value::Bool(a < b),
                B::BitAnd => Value::Int(a & b),
                B::BitOr => Value::Int(a | b),
                B::BitXor => Value::Int(a ^ b),
                _ => return None,
            })
        }
        (Value::Float(a), Value::Float(b)) => {
            let (a, b) = (*a, *b);
            let finite = |value: f64| value.is_finite().then_some(Value::Float(value));
            match operator {
                B::Add | B::AddNum => finite(a + b),
                B::Subtract | B::SubtractNum => finite(a - b),
                B::Multiply | B::MultiplyNum => finite(a * b),
                // Exact, as `Value`'s equality is.
                #[allow(clippy::float_cmp)]
                B::Equal => Some(Value::Bool(a == b)),
                B::Greater | B::GreaterNum => Some(Value::Bool(a > b)),
                B::Less | B::LessNum => Some(Value::Bool(a < b)),
                _ => None,
            }
        }
        _ => None,
    }
}

pub(super) fn add(left: Value, right: Value) -> Result<Value, (RuntimeErrorKind, String)> {
    match (left, right) {
        (Value::Int(a), Value::Int(b)) => a
            .checked_add(b)
            .map(Value::Int)
            .ok_or_else(|| (RuntimeErrorKind::Type, "integer overflow".into())),
        (Value::Str(a), b) => Ok(Value::Str(a.append(b))),
        (Value::List(a), Value::List(b)) => Ok(Value::List(a.concat(&b))),
        (Value::Bytes(a), Value::Bytes(b)) => Ok(Value::Bytes(
            Bytes::from_shared(a)
                .concat(&Bytes::from_shared(b))
                .into_shared(),
        )),
        (Value::Map(left), Value::Map(right)) => Ok(Value::Map(left.merge(&right))),
        // A struct merged with a map of its field names is a copy with those
        // fields replaced, as `copy` makes: a value of a record type may be a
        // map or a struct, and `+` updates either.
        (Value::Struct(value), Value::Map(fields)) => {
            let mut names = Vec::with_capacity(fields.len());
            let mut replacements = Vec::with_capacity(fields.len());
            for (key, replacement) in fields.iter() {
                let Value::Str(name) = key else {
                    return Err((
                        RuntimeErrorKind::Type,
                        format!("cannot merge a struct with a {} key", key.type_name()),
                    ));
                };
                names.push(name.as_ref().to_owned());
                replacements.push(replacement.clone());
            }
            value.copy_fields(&names, &replacements).map(Value::Struct)
        }
        (a, b) => {
            let (a, b) = numbers(a, b).map_err(|message| (RuntimeErrorKind::Type, message))?;
            finite_float(a + b).map_err(|message| (RuntimeErrorKind::Type, message))
        }
    }
}

/// Adds values whose source operands were proven to be numbers.
///
/// The value checks remain because private bytecode can be host-constructed.
#[allow(clippy::cast_precision_loss)]
pub(super) fn add_num(left: Value, right: Value) -> Result<Value, String> {
    match (left, right) {
        (Value::Int(a), Value::Int(b)) => a
            .checked_add(b)
            .map(Value::Int)
            .ok_or_else(|| "integer overflow".into()),
        (Value::Int(a), Value::Float(b)) => finite_float(a as f64 + b),
        (Value::Float(a), Value::Int(b)) => finite_float(a + b as f64),
        (Value::Float(a), Value::Float(b)) => finite_float(a + b),
        (left, right) => Err(format!(
            "expected numbers, got {} and {}",
            left.type_name(),
            right.type_name()
        )),
    }
}
pub(super) fn subtract(left: Value, right: Value) -> Result<Value, (RuntimeErrorKind, String)> {
    if let Value::Map(entries) = left {
        if !is_map_key(&right) {
            return Err((RuntimeErrorKind::Type, map_key_error(&right)));
        }
        return Ok(Value::Map(entries.remove(&right)));
    }
    integer_or_float(left, right, i64::checked_sub, |a, b| a - b)
}

/// Subtracts values whose source operands were proven to be numbers.
pub(super) fn subtract_num(left: Value, right: Value) -> Result<Value, (RuntimeErrorKind, String)> {
    integer_or_float(left, right, i64::checked_sub, |a, b| a - b)
}

pub(super) fn multiply(left: Value, right: Value) -> Result<Value, (RuntimeErrorKind, String)> {
    if let (Value::Str(value), Value::Int(count)) = (&left, &right) {
        let count = usize::try_from(*count).map_err(|_| {
            (
                RuntimeErrorKind::Type,
                "string repetition count must be non-negative".into(),
            )
        })?;
        if value.is_empty() {
            return Ok(Value::string(""));
        }
        let capacity = value.len().checked_mul(count).ok_or_else(|| {
            (
                RuntimeErrorKind::Type,
                "string repetition is too large".into(),
            )
        })?;
        let mut repeated = String::new();
        repeated.try_reserve_exact(capacity).map_err(|_| {
            (
                RuntimeErrorKind::Type,
                "string repetition is too large".into(),
            )
        })?;
        for _ in 0..count {
            repeated.push_str(value);
        }
        return Ok(Value::string(repeated));
    }
    integer_or_float(left, right, i64::checked_mul, |a, b| a * b)
}

/// Multiplies values whose source operands were proven to be numbers.
pub(super) fn multiply_num(left: Value, right: Value) -> Result<Value, (RuntimeErrorKind, String)> {
    integer_or_float(left, right, i64::checked_mul, |a, b| a * b)
}

pub(super) fn divide(left: Value, right: Value) -> Result<Value, (RuntimeErrorKind, String)> {
    if let (Value::Int(left), Value::Int(right)) = (&left, &right) {
        if *right == 0 {
            return Err((RuntimeErrorKind::DivideByZero, "division by zero".into()));
        }
        if let Some(value) = left.checked_div(*right) {
            if left % right == 0 {
                return Ok(Value::Int(value));
            }
        } else {
            return Err((RuntimeErrorKind::Type, "integer overflow".into()));
        }
    }
    let (a, b) = numbers(left, right).map_err(|message| (RuntimeErrorKind::Type, message))?;
    if b == 0.0 {
        Err((RuntimeErrorKind::DivideByZero, "division by zero".into()))
    } else {
        finite_float(a / b).map_err(|message| (RuntimeErrorKind::Type, message))
    }
}

/// Divides values whose source operands were proven to be numbers.
pub(super) fn divide_num(left: Value, right: Value) -> Result<Value, (RuntimeErrorKind, String)> {
    divide(left, right)
}

pub(super) fn modulo(left: Value, right: Value) -> Result<Value, (RuntimeErrorKind, String)> {
    if let (Value::Int(left), Value::Int(right)) = (&left, &right) {
        // The remainder always fits, including `i64::MIN % -1`, which is 0:
        // only the quotient of that division overflows.
        if *right == 0 {
            return Err((RuntimeErrorKind::DivideByZero, "division by zero".into()));
        }
        return Ok(Value::Int(left.wrapping_rem(*right)));
    }
    let (a, b) = numbers(left, right).map_err(|message| (RuntimeErrorKind::Type, message))?;
    if b == 0.0 {
        Err((RuntimeErrorKind::DivideByZero, "division by zero".into()))
    } else {
        finite_float(a % b).map_err(|message| (RuntimeErrorKind::Type, message))
    }
}

/// Takes the remainder of values whose source operands were proven to be numbers.
pub(super) fn modulo_num(left: Value, right: Value) -> Result<Value, (RuntimeErrorKind, String)> {
    modulo(left, right)
}

/// Compares values whose source operands were proven to be numbers.
pub(super) fn compare_num(left: Value, right: Value, expected: Ordering) -> Result<bool, String> {
    if let (Value::Int(left), Value::Int(right)) = (&left, &right) {
        return Ok(left.cmp(right) == expected);
    }
    let (left, right) = numbers(left, right)?;
    Ok(left
        .partial_cmp(&right)
        .is_some_and(|ordering| ordering == expected))
}

pub(super) fn bitwise(
    left: Value,
    right: Value,
    operation: fn(i64, i64) -> i64,
) -> Result<Value, (RuntimeErrorKind, String)> {
    if let (Value::Int(left), Value::Int(right)) = (&left, &right) {
        return Ok(Value::Int(operation(*left, *right)));
    }
    let left = bitwise_bytes(left)?;
    let right = bitwise_bytes(right)?;
    if left.is_empty() || right.is_empty() {
        return Ok(Value::Bytes(Bytes::from_values(Vec::new()).into_shared()));
    }
    let length = left.len().max(right.len());
    let values = (0..length)
        .map(|index| {
            u8::try_from(operation(
                i64::from(left[index % left.len()]),
                i64::from(right[index % right.len()]),
            ))
            .expect("bitwise byte operation remains in range")
        })
        .collect::<Vec<_>>();
    Ok(Value::Bytes(Bytes::from_values(values).into_shared()))
}

fn bitwise_bytes(value: Value) -> Result<Vec<u8>, (RuntimeErrorKind, String)> {
    match value {
        Value::Bytes(values) => Ok(Bytes::from_shared(values).iter().collect()),
        Value::Int(value) => u8::try_from(value).map_or_else(
            |_| {
                Err((
                    RuntimeErrorKind::Type,
                    "bitwise byte operands must be integers from 0 through 255".into(),
                ))
            },
            |value| Ok(vec![value]),
        ),
        _ => Err((
            RuntimeErrorKind::Type,
            "bitwise operators require integers or bytes".into(),
        )),
    }
}

pub(super) fn shift(
    left: Value,
    right: Value,
    operation: fn(i64, u32) -> Option<i64>,
) -> Result<Value, (RuntimeErrorKind, String)> {
    let (Value::Int(left), Value::Int(right)) = (left, right) else {
        return Err((
            RuntimeErrorKind::Type,
            "shift operators require integers".into(),
        ));
    };
    let count = u32::try_from(right)
        .ok()
        .filter(|count| *count < i64::BITS)
        .ok_or_else(|| (RuntimeErrorKind::Type, "shift count is out of range".into()))?;
    operation(left, count).map(Value::Int).ok_or_else(|| {
        (
            RuntimeErrorKind::Type,
            "shift result is out of range".into(),
        )
    })
}

pub(super) fn bit_not(value: &Value) -> Result<Value, String> {
    match value {
        Value::Int(value) => Ok(Value::Int(!value)),
        Value::Bytes(values) => Ok(Value::Bytes(
            Bytes::from_values(
                Bytes::from_shared(values.clone())
                    .iter()
                    .map(|byte| !byte)
                    .collect(),
            )
            .into_shared(),
        )),
        _ => Err("bitwise operators require integers or bytes".into()),
    }
}

pub(super) fn list_append(list: Value, value: Value) -> Result<Value, String> {
    match list {
        Value::List(list) => Ok(Value::List(list.append(value))),
        Value::Bytes(bytes) => {
            let byte = byte_collection_element(&value, ":+")?;
            Ok(Value::Bytes(
                Bytes::from_shared(bytes).append(byte).into_shared(),
            ))
        }
        _ => Err("left operand of :+ must be a list or bytes".into()),
    }
}

pub(super) fn list_prepend(value: Value, list: Value) -> Result<Value, String> {
    match list {
        Value::List(list) => Ok(Value::List(list.prepend(value))),
        Value::Bytes(bytes) => {
            let byte = byte_collection_element(&value, "+:")?;
            Ok(Value::Bytes(
                Bytes::from_shared(bytes).prepend(byte).into_shared(),
            ))
        }
        _ => Err("right operand of +: must be a list or bytes".into()),
    }
}

fn byte_collection_element(value: &Value, operator: &str) -> Result<u8, String> {
    match value {
        Value::Int(value) => u8::try_from(*value).map_err(|_| {
            format!("value for {operator} on bytes must be an integer from 0 through 255")
        }),
        Value::Bytes(value) if value.len() == 1 => Ok(value[0]),
        _ => Err(format!(
            "value for {operator} on bytes must be an integer from 0 through 255 or one byte"
        )),
    }
}

/// Whether `data` is laid out as `layout` says, with each field matching its
/// pattern. Kept out of `matches_pattern`, whose frame every pattern pays for.
#[inline(never)]
fn matches_bytes(
    layout: &[u8],
    fields: &[MatchPattern],
    data: &[u8],
    operands: &[Value],
    bindings: &mut Vec<Value>,
    list_views_created: &mut usize,
    read: crate::value::BindingReader<'_>,
) -> Result<bool, (RuntimeErrorKind, String)> {
    let binding_start = bindings.len();
    let mut fields = fields.iter();
    let matched = crate::bytecode::unpack(layout, data, |part| {
        let pattern = fields.next().ok_or_else(|| {
            (
                RuntimeErrorKind::InvalidBytecode,
                "match pattern has no field for its bytes layout".into(),
            )
        })?;
        // A discarded field is not read or copied.
        if matches!(pattern, MatchPattern::Wildcard) {
            return Ok(true);
        }
        let value = match part {
            crate::bytecode::Unpacked::Number(number) => match number.read() {
                Some(value) => value,
                None => return Ok(false),
            },
            crate::bytecode::Unpacked::Rest(rest) => Value::Bytes(rest.to_vec().into()),
        };
        matches_pattern(
            pattern,
            &value,
            operands,
            bindings,
            list_views_created,
            read,
        )
    })?;
    if !matched {
        bindings.truncate(binding_start);
    }
    Ok(matched)
}

#[allow(clippy::too_many_lines)]
/// Whether `value` matches `pattern`, binding what it captures, and reading
/// any module binding it compares through `read`, as `==` does.
pub(super) fn matches_pattern(
    pattern: &MatchPattern,
    value: &Value,
    operands: &[Value],
    bindings: &mut Vec<Value>,
    list_views_created: &mut usize,
    read: crate::value::BindingReader<'_>,
) -> Result<bool, (RuntimeErrorKind, String)> {
    match pattern {
        MatchPattern::Literal(expected) => Ok(value.equals_with(expected, read)),
        MatchPattern::Enum(index) => operands
            .get(*index)
            .map(|expected| value.equals_with(expected, read))
            .ok_or_else(|| {
                (
                    RuntimeErrorKind::InvalidBytecode,
                    "enum match operand is missing".into(),
                )
            }),
        MatchPattern::Wildcard => Ok(true),
        MatchPattern::Binding => {
            bindings.push(value.clone());
            Ok(true)
        }
        MatchPattern::Pinned(index) => operands
            .get(*index)
            .map(|expected| value.equals_with(expected, read))
            .ok_or_else(|| {
                (
                    RuntimeErrorKind::InvalidBytecode,
                    format!("match pattern operand {index} does not exist"),
                )
            }),
        MatchPattern::At(pattern) => {
            let binding_start = bindings.len();
            bindings.push(value.clone());
            if matches_pattern(pattern, value, operands, bindings, list_views_created, read)? {
                Ok(true)
            } else {
                bindings.truncate(binding_start);
                Ok(false)
            }
        }
        MatchPattern::Alternatives(patterns) => {
            let binding_start = bindings.len();
            for pattern in patterns {
                if matches_pattern(pattern, value, operands, bindings, list_views_created, read)? {
                    return Ok(true);
                }
                bindings.truncate(binding_start);
            }
            Ok(false)
        }
        MatchPattern::List { items, rest } => match value {
            Value::List(values) => {
                if values.len() < items.len()
                    || (*rest == MatchRest::None && values.len() != items.len())
                {
                    return Ok(false);
                }
                let binding_start = bindings.len();
                for (item, value) in items.iter().zip(values.iter()) {
                    // Plain names and `_`, the common items, need no recursion.
                    match item {
                        MatchPattern::Binding => bindings.push(value.clone()),
                        MatchPattern::Wildcard => {}
                        _ => {
                            if !matches_pattern(
                                item,
                                value,
                                operands,
                                bindings,
                                list_views_created,
                                read,
                            )? {
                                bindings.truncate(binding_start);
                                return Ok(false);
                            }
                        }
                    }
                }
                if *rest == MatchRest::Binding {
                    *list_views_created += 1;
                    bindings.push(Value::List(values.view(items.len(), values.len())));
                }
                Ok(true)
            }
            Value::Bytes(values) => {
                let values = Bytes::from_shared(values.clone());
                if values.len() < items.len()
                    || (*rest == MatchRest::None && values.len() != items.len())
                {
                    return Ok(false);
                }
                let binding_start = bindings.len();
                for (item, byte) in items.iter().zip(values.iter()) {
                    if !matches_pattern(
                        item,
                        &Value::Int(i64::from(byte)),
                        operands,
                        bindings,
                        list_views_created,
                        read,
                    )? {
                        bindings.truncate(binding_start);
                        return Ok(false);
                    }
                }
                if *rest == MatchRest::Binding {
                    bindings.push(Value::Bytes(
                        values.slice(items.len()..values.len()).into_shared(),
                    ));
                }
                Ok(true)
            }
            _ => Ok(false),
        },
        MatchPattern::Bytes { layout, fields } => match value {
            Value::Bytes(data) => matches_bytes(
                layout,
                fields,
                data,
                operands,
                bindings,
                list_views_created,
                read,
            ),
            _ => Ok(false),
        },
        MatchPattern::Map {
            entries: patterns,
            rest,
            exact,
        } => {
            check_map_pattern_keys(patterns, operands)?;
            let binding_start = bindings.len();
            match value {
                Value::Map(entries) => {
                    let entries = entries.clone();
                    if *exact && entries.len() != patterns.len() {
                        return Ok(false);
                    }
                    for (key, pattern) in patterns {
                        let key = map_pattern_key(key, operands)?;
                        let Some(value) = entries.get(&key) else {
                            bindings.truncate(binding_start);
                            return Ok(false);
                        };
                        if !matches_pattern(
                            pattern,
                            value,
                            operands,
                            bindings,
                            list_views_created,
                            read,
                        )? {
                            bindings.truncate(binding_start);
                            return Ok(false);
                        }
                    }
                    if *rest == MatchRest::Binding {
                        let rest_entries = entries
                            .iter()
                            .filter(|(key, _)| {
                                !patterns.iter().any(|(pattern_key, _)| {
                                    map_pattern_key(pattern_key, operands).is_ok_and(|k| *key == k)
                                })
                            })
                            .cloned()
                            .collect();
                        bindings.push(Value::Map(Map::from_unique(rest_entries)));
                    }
                    Ok(true)
                }
                Value::Struct(value) => {
                    if *exact && value.schema.fields.len() != patterns.len() {
                        return Ok(false);
                    }
                    for (key, pattern) in patterns {
                        let key = map_pattern_key(key, operands)?;
                        let Value::Str(key) = &key else {
                            bindings.truncate(binding_start);
                            return Ok(false);
                        };
                        let Some(index) = value
                            .schema
                            .fields
                            .iter()
                            .position(|field| field.name.as_ref() == key.as_ref())
                        else {
                            bindings.truncate(binding_start);
                            return Ok(false);
                        };
                        if !matches_pattern(
                            pattern,
                            &value.values[index],
                            operands,
                            bindings,
                            list_views_created,
                            read,
                        )? {
                            bindings.truncate(binding_start);
                            return Ok(false);
                        }
                    }
                    if *rest == MatchRest::Binding {
                        let rest_entries = value
                            .schema
                            .fields
                            .iter()
                            .zip(&value.values)
                            .filter(|(field, _)| {
                                !patterns.iter().any(|(key, _)| {
                                    matches!(map_pattern_key(key, operands), Ok(Value::Str(key)) if key.as_ref() == field.name.as_ref())
                                })
                            })
                            .map(|(field, value)| (Value::string(field.name.clone()), value.clone()))
                            .collect();
                        bindings.push(Value::Map(Map::from_unique(rest_entries)));
                    }
                    Ok(true)
                }
                _ => Ok(false),
            }
        }
        MatchPattern::Constrained {
            pattern,
            constraint,
        } => {
            if !matches_type(constraint, value, operands)? {
                return Ok(false);
            }
            matches_pattern(pattern, value, operands, bindings, list_views_created, read)
        }
    }
}

pub(super) fn matches_type(
    constraint: &MatchType,
    value: &Value,
    operands: &[Value],
) -> Result<bool, (RuntimeErrorKind, String)> {
    matches_type_in(constraint, value, operands, None)
}

/// The recursive types enclosing a part of a match type, innermost first.
struct Recursion<'a> {
    body: &'a MatchType,
    outer: Option<&'a Recursion<'a>>,
}

impl<'a> Recursion<'a> {
    /// The `index`th enclosing recursive type, counting from the innermost.
    fn get(&'a self, index: usize) -> Option<&'a Recursion<'a>> {
        match index {
            0 => Some(self),
            _ => self.outer?.get(index - 1),
        }
    }
}

#[allow(clippy::too_many_lines)]
fn matches_type_in(
    constraint: &MatchType,
    value: &Value,
    operands: &[Value],
    recursion: Option<&Recursion<'_>>,
) -> Result<bool, (RuntimeErrorKind, String)> {
    let matches_type =
        |constraint, value, operands| matches_type_in(constraint, value, operands, recursion);
    match constraint {
        MatchType::Any => Ok(!matches!(value, Value::Nil)),
        MatchType::Nil => Ok(matches!(value, Value::Nil)),
        MatchType::Bool => Ok(matches!(value, Value::Bool(_))),
        MatchType::Num => Ok(matches!(value, Value::Int(_) | Value::Float(_))),
        MatchType::Str => Ok(matches!(value, Value::Str(_))),
        MatchType::Text(text) => {
            Ok(matches!(value, Value::Str(value) if value.as_ref() == text.as_str()))
        }
        // A literal type is the one number, so equality is exact.
        #[allow(clippy::cast_precision_loss, clippy::float_cmp)]
        MatchType::Number(number) => Ok(match value {
            Value::Int(value) => value == number,
            Value::Float(value) => *value == *number as f64,
            _ => false,
        }),
        MatchType::Bytes => Ok(matches!(value, Value::Bytes(_))),
        MatchType::Resource { module, name } => {
            Ok(matches!(value, Value::NativeResource(resource) if resource.has_type(module, name)))
        }
        MatchType::Enum { module, name } => Ok(
            matches!(value, Value::Enum(value) if value.module.as_ref() == module && value.name.as_ref() == name),
        ),
        MatchType::List(element) => {
            let Value::List(values) = value else {
                return Ok(false);
            };
            if let Some(element) = element.as_deref() {
                for value in values.iter() {
                    if !matches_type(element, value, operands)? {
                        return Ok(false);
                    }
                }
            }
            Ok(true)
        }
        MatchType::Map(entries) => {
            let Value::Map(values) = value else {
                return Ok(false);
            };
            if let Some((key, value)) = entries {
                for (entry_key, entry_value) in values.view().iter() {
                    if !(matches_type(key, entry_key, operands)?
                        && matches_type(value, entry_value, operands)?)
                    {
                        return Ok(false);
                    }
                }
            }
            Ok(true)
        }
        MatchType::Function => Ok(matches!(
            value,
            Value::Closure(_)
                | Value::Native(_)
                | Value::DeclaredNative { .. }
                | Value::Builtin(_)
                | Value::Overloads(_)
        )),
        #[cfg(feature = "concurrency")]
        MatchType::Task => Ok(matches!(value, Value::Task(_))),
        #[cfg(not(feature = "concurrency"))]
        MatchType::Task => Ok(false),
        MatchType::Sink => Ok(matches!(value, Value::Sink(_))),
        MatchType::Source => Ok(matches!(value, Value::Source(_))),
        MatchType::Schema => Ok(matches!(value, Value::StructSchema(_))),
        MatchType::Struct(None) => Ok(matches!(value, Value::Struct(_))),
        MatchType::Struct(Some(index)) => {
            let expected = operands.get(*index).ok_or_else(|| {
                (
                    RuntimeErrorKind::InvalidBytecode,
                    format!("match pattern operand {index} does not exist"),
                )
            })?;
            let Value::StructSchema(expected) = expected else {
                return Err((
                    RuntimeErrorKind::Type,
                    "struct match type must be a struct schema".into(),
                ));
            };
            let Value::Struct(actual) = value else {
                return Ok(false);
            };
            Ok(crate::StructSchema::same(&actual.schema, expected))
        }
        MatchType::Union(members) => members.iter().try_fold(false, |matches, member| {
            Ok(matches || matches_type(member, value, operands)?)
        }),
        MatchType::Record(fields) => matches_record(fields, value, operands, recursion),
        MatchType::ExactRecord(fields) => matches_exact_record(fields, value, operands, recursion),
        MatchType::Tuple(elements) => {
            let Value::List(values) = value else {
                return Ok(false);
            };
            if values.len() != elements.len() {
                return Ok(false);
            }
            elements
                .iter()
                .zip(values.iter())
                .try_fold(true, |matches, (element, value)| {
                    Ok(matches && matches_type(element, value, operands)?)
                })
        }
        MatchType::EntersUnchecked => Ok(uncheckable_parameter(value).is_none()),
        MatchType::DeclaredStruct {
            path,
            line,
            column,
            case,
        } => Ok(matches!(
            value,
            Value::Struct(actual) if actual.schema.declared_at.as_ref().is_some_and(|declared| {
                declared.line == *line && declared.column == *column && declared.path.as_ref() == path
            }) && actual.schema.case.as_deref() == case.as_deref()
        )),
        MatchType::Recursive(body) => {
            let inner = Recursion {
                body,
                outer: recursion,
            };
            matches_type_in(body, value, operands, Some(&inner))
        }
        MatchType::Recur(index) => {
            let frame = recursion
                .and_then(|recursion| recursion.get(*index))
                .ok_or_else(|| {
                    (
                        RuntimeErrorKind::InvalidBytecode,
                        format!("match recursion {index} has no enclosing type"),
                    )
                })?;
            matches_type_in(frame.body, value, operands, Some(frame))
        }
        MatchType::Fields(base, fields) => {
            if !matches_type(base, value, operands)? {
                return Ok(false);
            }
            let Value::Struct(actual) = value else {
                return Ok(false);
            };
            fields.iter().try_fold(true, |matches, (name, field)| {
                if !matches {
                    return Ok(false);
                }
                let Some(position) = actual
                    .schema
                    .fields
                    .iter()
                    .position(|candidate| candidate.name.as_ref() == name)
                else {
                    return Ok(false);
                };
                matches_type(field, &actual.values[position], operands)
            })
        }
    }
}

/// Where `value`, which fails `constraint`, first fails it within: the part,
/// as a path from the value such as `.children[0].value`, that part's type,
/// and the type it must have. `None` when the value fails as a whole.
pub(super) fn first_mismatch(constraint: &MatchType, value: &Value) -> Option<String> {
    if let MatchType::EntersUnchecked = constraint {
        let (name, value_type) = uncheckable_parameter(value)?;
        return Some(format!(
            "its parameter `{name}` is {value_type}, which no check at run time can establish"
        ));
    }
    let (path, actual, expected) = mismatch_in(constraint, value, None)?;
    Some(format!(
        "the part `{path}` is {actual}, but must be {expected}"
    ))
}

type Mismatch = (String, &'static str, String);

/// Where `value`, a map, fails a closed record type of `fields`: a field that
/// fails, as in any record, else the first key the type does not list, in the
/// order of their text.
fn exact_record_mismatch(
    fields: &[(String, MatchType)],
    value: &Value,
    recursion: Option<&Recursion<'_>>,
) -> Option<Mismatch> {
    let mismatch = mismatch_in(&MatchType::Record(fields.to_vec()), value, recursion);
    if mismatch.is_some() {
        return mismatch;
    }
    let Value::Map(values) = value else {
        return None;
    };
    let entries = values.view();
    let mut extra = entries
        .iter()
        .filter(|(key, _)| !lists_key(fields, key))
        .map(|(key, value)| match key {
            Value::Str(name) => (field_path(name.as_ref()), value),
            other => (format!("[{other:?}]"), value),
        })
        .collect::<Vec<_>>();
    extra.sort_by(|(left, _), (right, _)| left.cmp(right));
    extra.first().map(|(key, value)| {
        (
            key.clone(),
            value.type_name(),
            "absent, as the closed record type lists no such key".to_owned(),
        )
    })
}

/// A field's name as a path from its record: `.name`, or `["odd name"]`.
fn field_path(name: &str) -> String {
    if name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        format!(".{name}")
    } else {
        format!("[{name:?}]")
    }
}

/// The innermost part of `value` that fails `constraint`, as
/// [`first_mismatch`] reports it, within `recursion`.
fn mismatch_in(
    constraint: &MatchType,
    value: &Value,
    recursion: Option<&Recursion<'_>>,
) -> Option<Mismatch> {
    // The first of `parts` that fails its type: deeper when it can say
    // where, and otherwise that part.
    let first = |parts: &mut dyn Iterator<Item = (String, &MatchType, &Value)>| {
        for (at, constraint, part) in parts {
            if matches_type_in(constraint, part, &[], recursion).unwrap_or(true) {
                continue;
            }
            return Some(match mismatch_in(constraint, part, recursion) {
                Some((path, actual, expected)) => (format!("{at}{path}"), actual, expected),
                None => (at, part.type_name(), match_type_text(constraint)),
            });
        }
        None
    };
    let field = field_path;
    match (constraint, value) {
        (MatchType::List(Some(element)), Value::List(values)) => first(
            &mut values
                .iter()
                .enumerate()
                .map(|(index, value)| (format!("[{index}]"), element.as_ref(), value)),
        ),
        (MatchType::Tuple(elements), Value::List(values)) if values.len() == elements.len() => {
            first(
                &mut elements
                    .iter()
                    .zip(values.iter())
                    .enumerate()
                    .map(|(index, (element, value))| (format!("[{index}]"), element, value)),
            )
        }
        (MatchType::Map(Some((_, entry))), Value::Map(values)) => {
            let entries = values.view();
            first(
                &mut entries
                    .iter()
                    .map(|(key, value)| (format!("[{key:?}]"), entry.as_ref(), value)),
            )
        }
        (MatchType::ExactRecord(fields), Value::Map(_)) => {
            exact_record_mismatch(fields, value, recursion)
        }
        (MatchType::Record(fields), Value::Map(values)) => {
            first(&mut fields.iter().map(|(name, field_type)| {
                (
                    field(name),
                    field_type,
                    values
                        .get(&Value::string(name.as_str()))
                        .unwrap_or(&Value::Nil),
                )
            }))
        }
        (MatchType::Record(fields) | MatchType::Fields(_, fields), Value::Struct(actual)) => {
            first(&mut fields.iter().filter_map(|(name, field_type)| {
                let position = actual
                    .schema
                    .fields
                    .iter()
                    .position(|candidate| candidate.name.as_ref() == name)?;
                Some((field(name), field_type, &actual.values[position]))
            }))
        }
        // A union says where only through a member whose struct the value
        // may be, as an enum's payload case: one whose schema the check
        // takes from its operands, which are gone, may be, and one whose
        // fields the struct lacks says nothing.
        (MatchType::Union(members), Value::Struct(_)) => members.iter().find_map(|member| {
            let MatchType::Fields(base, _) = member else {
                return None;
            };
            if !matches_type_in(base, value, &[], recursion).unwrap_or(true) {
                return None;
            }
            mismatch_in(member, value, recursion)
        }),
        (MatchType::Recursive(body), _) => {
            let inner = Recursion {
                body,
                outer: recursion,
            };
            mismatch_in(body, value, Some(&inner))
        }
        (MatchType::Recur(index), _) => {
            let frame = recursion?.get(*index)?;
            mismatch_in(frame.body, value, Some(frame))
        }
        _ => None,
    }
}

/// `constraint` as a failed check names the type a part must have.
/// The first parameter of the function `value`, by name and type, whose
/// type no check at run time can establish: of an overload set, of any of
/// its members.
fn uncheckable_parameter(value: &Value) -> Option<(String, String)> {
    match value {
        Value::Closure(closure) => {
            let chunk = closure.program.chunk(closure.chunk)?;
            chunk.parameters.iter().find_map(|parameter| {
                parameter
                    .uncheckable
                    .as_ref()
                    .map(|value_type| (parameter.name.clone(), value_type.clone()))
            })
        }
        Value::Overloads(members) => members.iter().find_map(uncheckable_parameter),
        Value::Binding { .. } => uncheckable_parameter(&value.resolve().ok()?),
        _ => None,
    }
}

fn match_type_text(constraint: &MatchType) -> String {
    let join = |types: &mut dyn Iterator<Item = &MatchType>, separator: &str| {
        types
            .map(match_type_text)
            .collect::<Vec<_>>()
            .join(separator)
    };
    match constraint {
        MatchType::Any => "any".into(),
        MatchType::Nil => "nil".into(),
        MatchType::Bool => "bool".into(),
        MatchType::Num => "num".into(),
        MatchType::Str => "str".into(),
        MatchType::Text(text) => format!("{text:?}"),
        MatchType::Number(value) => format!("{value}"),
        MatchType::Bytes => "bytes".into(),
        MatchType::Resource { name, .. } | MatchType::Enum { name, .. } => name.clone(),
        MatchType::List(None) => "list".into(),
        MatchType::List(Some(element)) => format!("list<{}>", match_type_text(element)),
        MatchType::Map(None) => "map".into(),
        MatchType::Map(Some((key, value))) => {
            format!("map<{}, {}>", match_type_text(key), match_type_text(value))
        }
        MatchType::Function => "fn".into(),
        MatchType::EntersUnchecked => "a function whose parameters a check can establish".into(),
        MatchType::Task => "task".into(),
        MatchType::Sink => "sink".into(),
        MatchType::Source => "source".into(),
        MatchType::Schema => "schema".into(),
        MatchType::Struct(_) | MatchType::DeclaredStruct { .. } => "struct".into(),
        MatchType::Fields(base, _) => match_type_text(base),
        MatchType::Union(members) if members.is_empty() => "never".into(),
        MatchType::Union(members) => join(&mut members.iter(), "|"),
        MatchType::Tuple(elements) => format!("[{}]", join(&mut elements.iter(), ", ")),
        MatchType::ExactRecord(fields) => format!(
            "{{| {} |}}",
            fields
                .iter()
                .map(|(name, field)| format!("{name}: {}", match_type_text(field)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        MatchType::Record(fields) => format!(
            "{{{}}}",
            fields
                .iter()
                .map(|(name, field)| format!("{name}: {}", match_type_text(field)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        MatchType::Recursive(body) => match_type_text(body),
        MatchType::Recur(_) => "the recursive type".into(),
    }
}

/// Whether `value` is a map whose value at each field's string key, a
/// missing key reading `nil`, or a struct whose field of each name, matches
/// the field's type.
/// Whether `value` is a map of no key outside `fields` whose value at each
/// field matches its type, a missing key reading `nil`.
fn matches_exact_record(
    fields: &[(String, MatchType)],
    value: &Value,
    operands: &[Value],
    recursion: Option<&Recursion<'_>>,
) -> Result<bool, (RuntimeErrorKind, String)> {
    let Value::Map(values) = value else {
        return Ok(false);
    };
    if values.view().iter().any(|(key, _)| !lists_key(fields, key)) {
        return Ok(false);
    }
    matches_record(fields, value, operands, recursion)
}

/// Whether `key` is one of the string keys `fields` names.
fn lists_key(fields: &[(String, MatchType)], key: &Value) -> bool {
    matches!(key, Value::Str(key) if fields.iter().any(|(name, _)| key.as_ref() == name.as_str()))
}

fn matches_record(
    fields: &[(String, MatchType)],
    value: &Value,
    operands: &[Value],
    recursion: Option<&Recursion<'_>>,
) -> Result<bool, (RuntimeErrorKind, String)> {
    let matches_type =
        |constraint, value, operands| matches_type_in(constraint, value, operands, recursion);
    match value {
        Value::Map(values) => fields.iter().try_fold(true, |matches, (name, field)| {
            Ok(matches
                && matches_type(field, values.get_str(name).unwrap_or(&Value::Nil), operands)?)
        }),
        Value::Struct(actual) => fields.iter().try_fold(true, |matches, (name, field)| {
            if !matches {
                return Ok(false);
            }
            let Some(position) = actual
                .schema
                .fields
                .iter()
                .position(|candidate| candidate.name.as_ref() == name)
            else {
                return Ok(false);
            };
            matches_type(field, &actual.values[position], operands)
        }),
        _ => Ok(false),
    }
}

/// Checks that every key of a map pattern can be one, before any is used.
fn check_map_pattern_keys(
    patterns: &[(MatchMapKey, MatchPattern)],
    operands: &[Value],
) -> Result<(), (RuntimeErrorKind, String)> {
    for (key, _) in patterns {
        if let MatchMapKey::Operand(_) = key {
            let key = map_pattern_key(key, operands)?;
            if !is_map_key(&key) {
                return Err((RuntimeErrorKind::Type, map_key_error(&key)));
            }
        }
    }
    Ok(())
}

/// A map pattern's key: a text key is shared, not copied.
fn map_pattern_key(
    key: &MatchMapKey,
    operands: &[Value],
) -> Result<Value, (RuntimeErrorKind, String)> {
    match key {
        MatchMapKey::String(key) => Ok(Value::Str(key.clone())),
        MatchMapKey::Operand(index) => operands.get(*index).cloned().ok_or_else(|| {
            (
                RuntimeErrorKind::InvalidBytecode,
                format!("match pattern operand {index} does not exist"),
            )
        }),
    }
}

pub(super) use crate::collections::is_map_key;

/// Why `value` cannot be a map key, naming the part of a list or struct that
/// cannot.
pub(super) fn map_key_error(value: &Value) -> String {
    let part = crate::collections::first_non_key(value).map_or(value.type_name(), Value::type_name);
    if part == value.type_name() {
        format!("{part} cannot be used as a map key")
    } else {
        format!(
            "a {} containing {part} cannot be used as a map key",
            value.type_name()
        )
    }
}

pub(super) fn index_value(
    collection: &Value,
    index: &Value,
    #[cfg(feature = "metrics")] metrics: &Rc<RefCell<VmMetrics>>,
) -> Result<Value, (RuntimeErrorKind, String)> {
    match collection {
        Value::List(values) => {
            #[cfg(feature = "metrics")]
            {
                metrics.borrow_mut().collection_lookups += 1;
            }
            let Value::Int(index) = index else {
                return Err((
                    RuntimeErrorKind::Type,
                    "list index must be an integer".into(),
                ));
            };
            let length = i64::try_from(values.len())
                .map_err(|_| (RuntimeErrorKind::Type, "list is too large".to_owned()))?;
            let index = if *index < 0 { length + *index } else { *index };
            usize::try_from(index)
                .ok()
                .and_then(|index| values.get(index))
                .cloned()
                .ok_or_else(|| out_of_bounds("list"))
        }
        Value::Bytes(values) => {
            #[cfg(feature = "metrics")]
            {
                metrics.borrow_mut().collection_lookups += 1;
            }
            let Value::Int(index) = index else {
                return Err((
                    RuntimeErrorKind::Type,
                    "bytes index must be an integer".into(),
                ));
            };
            let values = Bytes::from_shared(values.clone());
            let length = i64::try_from(values.len())
                .map_err(|_| (RuntimeErrorKind::Type, "bytes are too large".to_owned()))?;
            let index = if *index < 0 { length + *index } else { *index };
            values
                .get(usize::try_from(index).map_err(|_| out_of_bounds("bytes"))?)
                .map(i64::from)
                .map(Value::Int)
                .ok_or_else(|| out_of_bounds("bytes"))
        }
        Value::Str(value) => {
            #[cfg(feature = "metrics")]
            {
                metrics.borrow_mut().collection_lookups += 1;
            }
            let Value::Int(index) = index else {
                return Err((
                    RuntimeErrorKind::Type,
                    "string index must be an integer".into(),
                ));
            };
            let length = i64::try_from(value.char_len())
                .map_err(|_| (RuntimeErrorKind::Type, "string is too large".to_owned()))?;
            let index = if *index < 0 { length + *index } else { *index };
            value
                .char_at(usize::try_from(index).map_err(|_| out_of_bounds("string"))?)
                .map(Value::string)
                .ok_or_else(|| out_of_bounds("string"))
        }
        Value::Map(entries) => {
            #[cfg(feature = "metrics")]
            {
                let mut metrics = metrics.borrow_mut();
                metrics.collection_lookups += 1;
                metrics.map_entries_examined += entries.lookup_cost(index);
            }
            Ok(entries.get(index).map_or(Value::Nil, Value::read_out))
        }
        Value::Struct(value) => {
            let Value::Str(name) = index else {
                return Err((
                    RuntimeErrorKind::Type,
                    "struct index must be a string".into(),
                ));
            };
            value
                .schema
                .fields
                .iter()
                .position(|field| field.name.as_ref() == name.as_ref())
                .and_then(|index| value.values.get(index))
                .cloned()
                .ok_or_else(|| {
                    (
                        RuntimeErrorKind::Type,
                        format!("struct has no field '{name}'"),
                    )
                })
        }
        value => Err((
            RuntimeErrorKind::Type,
            format!("cannot index {}", value.type_name()),
        )),
    }
}

fn out_of_bounds(collection: &str) -> (RuntimeErrorKind, String) {
    (
        RuntimeErrorKind::OutOfBounds,
        format!("{collection} index is out of bounds"),
    )
}

pub(super) fn slice_value(
    collection: Value,
    start: Option<&Value>,
    end: Option<&Value>,
    step: Option<&Value>,
) -> Result<Value, String> {
    let (length, kind) = match &collection {
        Value::List(values) => (
            i64::try_from(values.len()).map_err(|_| "list is too large".to_owned())?,
            "list",
        ),
        Value::Bytes(values) => (
            i64::try_from(values.len()).map_err(|_| "bytes are too large".to_owned())?,
            "bytes",
        ),
        Value::Str(value) => (
            i64::try_from(value.char_len()).map_err(|_| "string is too large".to_owned())?,
            "string",
        ),
        value => return Err(format!("cannot slice {}", value.type_name())),
    };
    let start = slice_bound(start, 0, length, "start", kind)?;
    let end = slice_bound(end, length, length, "end", kind)?;
    let step = match step {
        None => 1,
        Some(Value::Int(step)) if *step > 0 => *step,
        Some(Value::Int(_)) => return Err(format!("{kind} slice step must be positive")),
        Some(_) => return Err(format!("{kind} slice step must be an integer")),
    };
    match collection {
        Value::List(values) => {
            if step == 1 {
                let start = usize::try_from(start).expect("slice bounds are non-negative");
                let end = usize::try_from(end).expect("slice bounds are non-negative");
                // An end before the start is an empty slice, as for strings
                // and bytes.
                return Ok(Value::List(values.view(start, end.max(start))));
            }
            Ok(Value::List(values.slice(stepped(start, end, step))))
        }
        Value::Bytes(values) => {
            if step == 1 {
                let start = usize::try_from(start).expect("slice bounds are non-negative");
                let end = usize::try_from(end).expect("slice bounds are non-negative");
                return Ok(Value::Bytes(Rc::new(
                    values[start..end.max(start)].to_vec(),
                )));
            }
            Ok(Value::Bytes(
                Bytes::from_shared(values)
                    .slice(stepped(start, end, step))
                    .into_shared(),
            ))
        }
        Value::Str(value) => {
            let start = usize::try_from(start).expect("slice bounds are non-negative");
            let end = usize::try_from(end).expect("slice bounds are non-negative");
            if start >= end {
                return Ok(Value::string(""));
            }
            let text = value.scalar_range(start, end);
            if step == 1 {
                return Ok(Value::string(text));
            }
            let step =
                usize::try_from(step).map_err(|_| "string slice step is too large".to_owned())?;
            Ok(Value::string(
                text.chars().step_by(step).collect::<String>(),
            ))
        }
        _ => unreachable!("collection kind was checked above"),
    }
}

/// The positions a slice with a step selects, from `start` up to `end`.
/// Bounds are already clamped to the collection, and a step past the end
/// selects only `start`.
fn stepped(start: i64, end: i64, step: i64) -> impl Iterator<Item = usize> {
    let start = usize::try_from(start).expect("slice bounds are non-negative");
    let end = usize::try_from(end).expect("slice bounds are non-negative");
    let step = usize::try_from(step).expect("slice steps are positive");
    (start..end.max(start)).step_by(step)
}

fn slice_bound(
    value: Option<&Value>,
    default: i64,
    length: i64,
    name: &str,
    kind: &str,
) -> Result<i64, String> {
    let value = match value {
        None => default,
        Some(Value::Int(value)) if *value < 0 => length.saturating_add(*value),
        Some(Value::Int(value)) => *value,
        Some(_) => return Err(format!("{kind} slice {name} must be an integer")),
    };
    Ok(value.clamp(0, length))
}

pub(super) fn construct_struct(
    schema: Value,
    names: &[String],
    provided: &[Value],
) -> Result<Value, (RuntimeErrorKind, String)> {
    let type_error = |message: String| (RuntimeErrorKind::Type, message);
    let Value::StructSchema(schema) = schema else {
        return Err(type_error(format!(
            "cannot construct struct from {}",
            schema.type_name()
        )));
    };
    for (index, name) in names.iter().enumerate() {
        if names[..index].contains(name) {
            return Err(type_error(format!("duplicate struct field '{name}'")));
        }
        if !schema
            .fields
            .iter()
            .any(|field| field.name.as_ref() == name)
        {
            return Err(type_error(format!("struct schema has no field '{name}'")));
        }
    }
    let values = schema
        .fields
        .iter()
        .map(|field| {
            let given = names
                .iter()
                .position(|name| name == field.name.as_ref())
                .and_then(|index| provided.get(index).cloned());
            if let Some(rejected) = given
                .as_ref()
                .and_then(|value| field.rejects(value, schema.declared_at.as_ref()))
            {
                return Err((RuntimeErrorKind::AnnotationMismatch, rejected));
            }
            given.or_else(|| field.default.clone()).ok_or_else(|| {
                type_error(format!("missing required struct field '{}'", field.name))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Value::Struct(Rc::new(StructValue { schema, values })))
}

pub(super) fn copy_value(
    value: Value,
    names: &[String],
    replacements: &[Value],
) -> Result<Value, (RuntimeErrorKind, String)> {
    match value {
        Value::Struct(value) => Ok(Value::Struct(value.copy_fields(names, replacements)?)),
        Value::Map(value) => Ok(Value::Map(
            value
                .copy_string_fields(names, replacements)
                .map_err(|message| (RuntimeErrorKind::Type, message))?,
        )),
        // `value + {field: v}` is compiled to this copy, so anything else
        // adds the literal as `+` would, as `"s" + {a: 1}` appends it.
        value => {
            let entries = names
                .iter()
                .zip(replacements)
                .map(|(name, replacement)| (Value::string(name.clone()), replacement.clone()))
                .collect();
            let map = Map::from_literal(entries).map_err(|key| {
                (
                    RuntimeErrorKind::Type,
                    format!("map literal repeats key {key}"),
                )
            })?;
            add(value, Value::Map(map))
        }
    }
}

fn integer_or_float(
    left: Value,
    right: Value,
    integer_operation: fn(i64, i64) -> Option<i64>,
    operation: fn(f64, f64) -> f64,
) -> Result<Value, (RuntimeErrorKind, String)> {
    if let (Value::Int(left), Value::Int(right)) = (&left, &right) {
        return integer_operation(*left, *right)
            .map(Value::Int)
            .ok_or_else(|| (RuntimeErrorKind::Type, "integer overflow".into()));
    }
    let (a, b) = numbers(left, right).map_err(|message| (RuntimeErrorKind::Type, message))?;
    finite_float(operation(a, b)).map_err(|message| (RuntimeErrorKind::Type, message))
}
pub(super) fn negate(value: Value) -> Result<Value, String> {
    match value {
        Value::Int(value) => value
            .checked_neg()
            .map(Value::Int)
            .ok_or_else(|| "integer overflow".into()),
        Value::Float(value) => finite_float(-value),
        value => Err(format!("expected number, got {}", value.type_name())),
    }
}
