//! Values across the native boundary: arities, statuses and kinds, errors,
//! owned values, and the borrowed views a native function reads.

use crate::sync::Rc;
use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use crate::Value;
use crate::collections::{Bytes, BytesView, List, Map};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum NativeArity {
    Exact(usize),
    Range { minimum: usize, maximum: usize },
    Variadic { minimum: usize },
}

impl NativeArity {
    pub(super) fn accepts(self, count: usize) -> bool {
        match self {
            Self::Exact(expected) => count == expected,
            Self::Range { minimum, maximum } => (minimum..=maximum).contains(&count),
            Self::Variadic { minimum } => count >= minimum,
        }
    }

    pub(super) fn describe(self) -> String {
        match self {
            Self::Exact(expected) => expected.to_string(),
            Self::Range { minimum, maximum } => format!("between {minimum} and {maximum}"),
            Self::Variadic { minimum } => format!("at least {minimum}"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeStatus {
    Ok,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativeValueKind {
    Nil,
    Bool,
    Int,
    Float,
    String,
    Bytes,
    List,
    Map,
    Enum,
    StructSchema,
    Struct,
    Channel,
    Function,
    Resource,
    Task,
}

#[derive(Clone, Debug)]
pub struct NativeError {
    pub(super) code: String,
    pub(super) message: String,
    /// Boxed, as errors rarely carry data and travel by value.
    pub(super) data: Option<Box<NativeOwnedValue>>,
}

impl NativeError {
    #[must_use]
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            data: None,
        }
    }

    #[must_use]
    pub fn with_data(mut self, data: NativeOwnedValue) -> Self {
        self.data = Some(Box::new(data));
        self
    }

    #[must_use]
    pub fn code(&self) -> &str {
        &self.code
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// A value a native gives the VM, which knows whether it holds a
/// non-finite number: only [`NativeOwnedValue::float`] can make one, as
/// the VM's own values never hold one.
#[derive(Clone, Debug)]
pub struct NativeOwnedValue(pub(super) Value, pub(super) bool);

impl NativeOwnedValue {
    #[must_use]
    pub fn nil() -> Self {
        Self(Value::Nil, false)
    }

    #[must_use]
    pub fn boolean(value: bool) -> Self {
        Self(Value::Bool(value), false)
    }

    #[must_use]
    pub fn integer(value: i64) -> Self {
        Self(Value::Int(value), false)
    }

    #[must_use]
    pub fn float(value: f64) -> Self {
        Self(Value::Float(value), !value.is_finite())
    }

    #[must_use]
    pub fn string(value: impl Into<crate::collections::Str>) -> Self {
        Self(Value::Str(value.into()), false)
    }

    #[must_use]
    pub fn bytes(value: impl Into<Rc<[u8]>>) -> Self {
        Self(
            Value::Bytes(Bytes::from_values(value.into().to_vec()).into_shared()),
            false,
        )
    }

    #[must_use]
    pub fn list(values: Vec<Self>) -> Self {
        let non_finite = values.iter().any(|value| value.1);
        Self(
            Value::List(List::from_values(
                values.into_iter().map(|value| value.0).collect(),
            )),
            non_finite,
        )
    }

    #[must_use]
    pub fn map(entries: Vec<(Self, Self)>) -> Self {
        let non_finite = entries.iter().any(|(key, value)| key.1 || value.1);
        Self(
            Value::Map(Map::new(
                entries
                    .into_iter()
                    .map(|(key, value)| (key.0, value.0))
                    .collect(),
            )),
            non_finite,
        )
    }

    /// Whether it holds a number that is not finite.
    pub(crate) fn is_non_finite(&self) -> bool {
        self.1
    }

    pub(crate) fn into_value(self) -> Value {
        self.0
    }

    #[doc(hidden)]
    #[must_use]
    pub fn as_ref(&self) -> NativeValueRef<'_> {
        NativeValueRef { value: &self.0 }
    }
}

#[derive(Clone, Copy)]
pub struct NativeValueRef<'call> {
    pub(super) value: &'call Value,
}

/// A borrowed fieldless enum case visible during one native call.
///
/// The declaration and case names are descriptive only; native code cannot
/// construct an enum value or obtain the compiler's private nominal identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeEnumCase<'call> {
    pub(super) enum_name: &'call str,
    pub(super) case_name: &'call str,
}

impl<'call> NativeEnumCase<'call> {
    #[must_use]
    pub fn enum_name(self) -> &'call str {
        self.enum_name
    }

    #[must_use]
    pub fn case_name(self) -> &'call str {
        self.case_name
    }
}

impl<'call> NativeValueRef<'call> {
    #[must_use]
    pub fn kind(self) -> NativeValueKind {
        match self.value {
            Value::Nil => NativeValueKind::Nil,
            Value::Bool(_) => NativeValueKind::Bool,
            Value::Int(_) => NativeValueKind::Int,
            Value::Float(_) => NativeValueKind::Float,
            Value::Str(_) => NativeValueKind::String,
            Value::Bytes(_) => NativeValueKind::Bytes,
            Value::List(_) => NativeValueKind::List,
            Value::Map(_) => NativeValueKind::Map,
            Value::Enum(_) => NativeValueKind::Enum,
            Value::StructSchema(_) => NativeValueKind::StructSchema,
            Value::Struct(_) => NativeValueKind::Struct,
            Value::Sink(_) | Value::Source(_) => NativeValueKind::Channel,
            Value::Closure(_)
            | Value::Native(_)
            | Value::DeclaredNative { .. }
            | Value::Builtin(_)
            | Value::Overloads(_) => NativeValueKind::Function,
            Value::NativeResource(_) => NativeValueKind::Resource,
            #[cfg(feature = "concurrency")]
            Value::Task(_) => NativeValueKind::Task,
            Value::Uninitialized | Value::Binding { .. } => {
                unreachable!("native arguments are resolved before invocation")
            }
        }
    }

    /// Reads a boolean without exposing its VM representation.
    ///
    /// # Errors
    ///
    /// Returns `native.type` when the value is not a boolean.
    pub fn as_bool(self) -> Result<bool, NativeError> {
        let Value::Bool(value) = self.value else {
            return Err(self.type_error("bool"));
        };
        Ok(*value)
    }

    /// Reads an integer without numeric narrowing.
    ///
    /// # Errors
    ///
    /// Returns `native.type` when the value is not an integer.
    pub fn as_i64(self) -> Result<i64, NativeError> {
        let Value::Int(value) = self.value else {
            return Err(self.type_error("int"));
        };
        Ok(*value)
    }

    /// Reads a floating-point value without converting an integer.
    ///
    /// # Errors
    ///
    /// Returns `native.type` when the value is not a float.
    pub fn as_f64(self) -> Result<f64, NativeError> {
        let Value::Float(value) = self.value else {
            return Err(self.type_error("float"));
        };
        Ok(*value)
    }

    /// Borrows UTF-8 text for the current native call.
    ///
    /// # Errors
    ///
    /// Returns `native.type` when the value is not a string.
    pub fn as_str(self) -> Result<&'call str, NativeError> {
        let Value::Str(value) = self.value else {
            return Err(self.type_error("str"));
        };
        Ok(value)
    }

    /// Borrows bytes for the current native call.
    ///
    /// # Errors
    ///
    /// Returns `native.type` when the value is not bytes.
    pub fn as_bytes(self) -> Result<&'call [u8], NativeError> {
        let Value::Bytes(value) = self.value else {
            return Err(self.type_error("bytes"));
        };
        Ok(BytesView::new(value).as_slice())
    }

    /// Borrows the declaration and case names of a fieldless enum value.
    ///
    /// # Errors
    ///
    /// Returns `native.type` when the value is not an enum case.
    pub fn as_enum_case(self) -> Result<NativeEnumCase<'call>, NativeError> {
        let Value::Enum(value) = self.value else {
            return Err(self.type_error("enum"));
        };
        Ok(NativeEnumCase {
            enum_name: value.name.as_ref(),
            case_name: value.case.as_ref(),
        })
    }

    /// The element count of a list or map, or the Unicode scalar count of a
    /// string, without scanning the string.
    #[must_use]
    pub fn len(self) -> Option<usize> {
        match self.value {
            Value::Str(text) => Some(text.char_len()),
            Value::List(values) => Some(values.len()),
            Value::Map(entries) => Some(entries.view().len()),
            _ => None,
        }
    }

    #[must_use]
    pub fn is_empty(self) -> Option<bool> {
        self.len().map(|length| length == 0)
    }

    /// Reads one list slot, borrowing it for the current call.
    ///
    /// # Errors
    ///
    /// Returns `native.type` when the value is not a list.
    pub fn list_get(self, index: usize) -> Result<Option<NativeValueRef<'call>>, NativeError> {
        let Value::List(values) = self.value else {
            return Err(self.type_error("list"));
        };
        Ok(values.get(index).map(|value| NativeValueRef { value }))
    }

    /// Reads one map entry, borrowing it for the current call.
    ///
    /// # Errors
    ///
    /// Returns `native.type` when the value is not a map.
    pub fn map_get(
        self,
        index: usize,
    ) -> Result<Option<(NativeValueRef<'call>, NativeValueRef<'call>)>, NativeError> {
        let Value::Map(entries) = self.value else {
            return Err(self.type_error("map"));
        };
        Ok(entries
            .view()
            .get(index)
            .map(|(key, value)| (NativeValueRef { value: key }, NativeValueRef { value })))
    }

    #[must_use]
    pub fn to_display_string(self) -> String {
        self.value.to_string()
    }

    #[must_use]
    pub fn to_owned(self) -> NativeOwnedValue {
        NativeOwnedValue(self.value.clone(), false)
    }

    pub(super) fn type_error(self, expected: &str) -> NativeError {
        NativeError::new(
            "native.type",
            format!("expected {expected}, got {:?}", self.kind()),
        )
    }
}

impl fmt::Debug for NativeValueRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("NativeValueRef").field(&self.kind()).finish()
    }
}
