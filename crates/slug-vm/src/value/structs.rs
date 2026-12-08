//! Structs and enums: schemas, fields, struct and enum values, and foreign
//! declarations.

use crate::sync::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write as _;

use super::Value;
use super::teardown::drop_values;
use crate::{CallableIdentity, ForeignResourceSignature};

#[derive(Clone, Debug)]
pub struct StructField {
    pub(crate) name: Rc<str>,
    pub(crate) default: Option<Value>,
    /// The kinds the field's annotation accepts, as `check_kinds` bits, and
    /// the annotated type, which a failed check names.
    pub(crate) check: Option<(u32, Rc<str>)>,
}

impl StructField {
    /// Why `value` cannot be this field's, when its annotation's kinds do not
    /// include it: naming where the field's schema was declared, which has
    /// the annotation, when it is known.
    pub(crate) fn rejects(
        &self,
        value: &Value,
        declared_at: Option<&crate::SourceSpan>,
    ) -> Option<String> {
        let (kinds, expected) = self.check.as_ref()?;
        (!value.has_kind_in(*kinds)).then(|| {
            let mut message = format!(
                "expected {expected}, got {}: the field `{}`",
                value.type_name(),
                self.name
            );
            if let Some(declared) = declared_at {
                let _ = write!(
                    message,
                    ", annotated in the schema at {}:{}:{}",
                    declared.path, declared.line, declared.column
                );
            }
            message
        })
    }
}

#[derive(Clone, Debug)]
pub struct StructSchema {
    pub(crate) fields: Vec<StructField>,
    /// Set on a schema the runtime defines. A program's schemas are the same
    /// only as the same value; a builtin one is the same wherever it is made,
    /// so each VM of a program can build its own.
    pub(crate) builtin: Option<BuiltinSchema>,
    /// Where a program declared the schema: the `struct` expression's
    /// source position, which an annotation check of `struct<S>` compares,
    /// as the checker identifies a schema by its declaration.
    pub(crate) declared_at: Option<crate::SourceSpan>,
}

/// A struct schema the runtime defines rather than a program.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BuiltinSchema {
    /// `Error`, the standard error struct.
    Error,
}

impl StructSchema {
    /// Whether two schemas are the same type.
    pub(crate) fn same(a: &Rc<Self>, b: &Rc<Self>) -> bool {
        Rc::ptr_eq(a, b) || (a.builtin.is_some() && a.builtin == b.builtin)
    }

    /// The fields of the VM's `Error` and their defaults, for checking a
    /// `slug.builtin` contract against the runtime.
    #[doc(hidden)]
    #[must_use]
    pub fn error_fields() -> Vec<(String, Option<Value>)> {
        Self::error()
            .fields
            .into_iter()
            .map(|field| (String::from(&*field.name), field.default))
            .collect()
    }

    /// `Error`: `type:str = "Error"`, `msg:str`, and `code`, `data`, and
    /// `cause`, which default to `nil`. `lib/slug/builtin.slug` declares it.
    pub(crate) fn error() -> Self {
        let field = |name: &str, default: Option<Value>| StructField {
            name: name.into(),
            default,
            check: None,
        };
        Self {
            fields: alloc::vec![
                field("type", Some(Value::string("Error"))),
                field("msg", None),
                field("code", Some(Value::Nil)),
                field("data", Some(Value::Nil)),
                field("cause", Some(Value::Nil)),
            ],
            builtin: Some(BuiltinSchema::Error),
            declared_at: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct StructValue {
    pub(crate) schema: Rc<StructSchema>,
    pub(crate) values: Vec<Value>,
}

impl Drop for StructValue {
    /// As a list's storage does: nested values it alone holds are taken
    /// apart with a loop.
    fn drop(&mut self) {
        drop_values(&mut self.values);
    }
}

impl StructValue {
    /// Takes the value of field `name` out of a struct nothing else holds,
    /// leaving `nil`; `None` when it is shared or has no such field.
    pub(crate) fn take_field(value: &mut Rc<Self>, name: &str) -> Option<Value> {
        let value = Rc::get_mut(value)?;
        let index = value
            .schema
            .fields
            .iter()
            .position(|field| field.name.as_ref() == name)?;
        Some(core::mem::replace(&mut value.values[index], Value::Nil))
    }

    pub(crate) fn copy_fields(
        self: Rc<Self>,
        names: &[String],
        replacements: &[Value],
    ) -> Result<Rc<Self>, (crate::RuntimeErrorKind, String)> {
        let type_error = |message: String| (crate::RuntimeErrorKind::Type, message);
        for (index, name) in names.iter().enumerate() {
            if names[..index].contains(name) {
                return Err(type_error(format!("duplicate struct field '{name}'")));
            }
            if !self
                .schema
                .fields
                .iter()
                .any(|field| field.name.as_ref() == name)
            {
                return Err(type_error(format!("struct has no field '{name}'")));
            }
        }
        let mut copy = Rc::try_unwrap(self).unwrap_or_else(|value| (*value).clone());
        for (name, replacement) in names.iter().zip(replacements) {
            let index = copy
                .schema
                .fields
                .iter()
                .position(|field| field.name.as_ref() == name)
                .expect("field names were validated");
            if let Some(rejected) =
                copy.schema.fields[index].rejects(replacement, copy.schema.declared_at.as_ref())
            {
                return Err((crate::RuntimeErrorKind::AnnotationMismatch, rejected));
            }
            copy.values[index] = replacement.clone();
        }
        Ok(Rc::new(copy))
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct EnumValue {
    #[doc(hidden)]
    pub module: Rc<str>,
    #[doc(hidden)]
    pub name: Rc<str>,
    #[doc(hidden)]
    pub case: Rc<str>,
}

/// A foreign declaration's private identity and resource positions, shared
/// behind one `Rc` so a declared native stays within the 24-byte `Value`.
#[derive(Debug)]
#[doc(hidden)]
pub struct ForeignDeclaration {
    pub(crate) identity: CallableIdentity,
    pub(crate) resources: ForeignResourceSignature,
}

/// The kinds of value an annotation check of a first-order type tests, as
/// bits of a set: `CheckKinds`'s operand.
#[doc(hidden)]
pub mod check_kinds {
    pub const NIL: u32 = 1;
    pub const BOOL: u32 = 1 << 1;
    pub const NUM: u32 = 1 << 2;
    pub const STR: u32 = 1 << 3;
    pub const BYTES: u32 = 1 << 4;
    pub const LIST: u32 = 1 << 5;
    pub const MAP: u32 = 1 << 6;
    pub const SCHEMA: u32 = 1 << 7;
    pub const STRUCT: u32 = 1 << 8;
    pub const ENUM: u32 = 1 << 9;
    pub const SINK: u32 = 1 << 10;
    pub const FUNCTION: u32 = 1 << 11;
    pub const TASK: u32 = 1 << 12;
    pub const RESOURCE: u32 = 1 << 13;
    pub const SOURCE: u32 = 1 << 14;
    /// Every kind but `nil`: what `any` accepts.
    pub const ANY: u32 = (1 << 15) - 1 - NIL;

    /// Each `Value` tag's kind, by the tag, which is the variant's position
    /// in `Value`'s declaration: 0 for an uninitialized marker and a live
    /// module binding, which no check accepts as they are. Code that reads
    /// a value's tag word tests it with [`tag_mask`].
    #[cfg(feature = "concurrency")]
    pub const BY_TAG: &[u32] = &[
        0, NIL, BOOL, NUM, NUM, STR, BYTES, LIST, MAP, SCHEMA, STRUCT, ENUM, SINK, SOURCE,
        FUNCTION, TASK, FUNCTION, FUNCTION, RESOURCE, FUNCTION, FUNCTION, 0,
    ];
    /// Each `Value` tag's kind, without the `Task` variant.
    #[cfg(not(feature = "concurrency"))]
    pub const BY_TAG: &[u32] = &[
        0, NIL, BOOL, NUM, NUM, STR, BYTES, LIST, MAP, SCHEMA, STRUCT, ENUM, SINK, SOURCE,
        FUNCTION, FUNCTION, FUNCTION, RESOURCE, FUNCTION, FUNCTION, 0,
    ];

    /// The tags of the values of one of `kinds`, as bits of a word: a value
    /// whose tag is `t` is of one of them when bit `t` is set.
    #[must_use]
    pub fn tag_mask(kinds: u32) -> u64 {
        BY_TAG
            .iter()
            .enumerate()
            .filter(|(_, kind)| *kind & kinds != 0)
            .fold(0, |mask, (tag, _)| mask | 1 << tag)
    }
}
