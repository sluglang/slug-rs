//! Formatting values for `Debug` and `Display`, bounded in depth.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::fmt::Write as _;

use super::Value;
use super::structs::StructField;
use crate::collections::BytesView;

/// A container [`Value`]'s `Debug` is part way through: what is left of its
/// parts, and whether one has been written yet.
pub(super) enum Formatting<'a> {
    List {
        items: core::slice::Iter<'a, Value>,
        first: bool,
    },
    Map {
        entries: core::slice::Iter<'a, (Value, Value)>,
        /// The value of the entry whose key was just written.
        value: Option<&'a Value>,
        first: bool,
    },
    Struct {
        fields: core::iter::Zip<core::slice::Iter<'a, StructField>, core::slice::Iter<'a, Value>>,
        first: bool,
    },
}

/// How many lists, maps, and structs inside each other `Debug` writes by
/// recursion; deeper parts take a stack of their own.
pub(super) const FORMAT_RECURSION: u32 = 64;

impl fmt::Debug for Value {
    /// Writes `[a, b]`, `{key: value}`, and `struct {"field": value}`. The
    /// first [`FORMAT_RECURSION`] levels recurse, which needs no allocation;
    /// deeper parts are written with a stack of their own, so a value nested
    /// deeper than the native stack can hold is written in full rather than
    /// aborting the process. Pretty-printing (`{:#?}`) is not supported:
    /// the alternate flag is ignored.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_within(f, 0)
    }
}

impl Value {
    pub(super) fn fmt_within(&self, f: &mut fmt::Formatter<'_>, depth: u32) -> fmt::Result {
        if depth >= FORMAT_RECURSION && self.holds_parts() {
            return self.fmt_deep(f);
        }
        let depth = depth + 1;
        match self {
            Self::List(values) => {
                f.write_str("[")?;
                for (index, item) in values.iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    item.fmt_within(f, depth)?;
                }
                f.write_str("]")
            }
            Self::Map(entries) => {
                f.write_str("{")?;
                for (index, (key, value)) in entries.entries().iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    key.fmt_within(f, depth)?;
                    f.write_str(": ")?;
                    value.fmt_within(f, depth)?;
                }
                f.write_str("}")
            }
            Self::Struct(value) => {
                f.write_str("struct {")?;
                for (index, (field, value)) in
                    value.schema.fields.iter().zip(&value.values).enumerate()
                {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{:?}: ", field.name)?;
                    value.fmt_within(f, depth)?;
                }
                f.write_str("}")
            }
            leaf => leaf.fmt_leaf(f),
        }
    }

    /// [`Value::fmt_within`] with a stack of its own, in the same form.
    pub(super) fn fmt_deep(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut open: Vec<Formatting<'_>> = Vec::new();
        let mut next = Some(self);
        loop {
            if let Some(value) = next.take() {
                match value {
                    Self::List(values) => {
                        f.write_str("[")?;
                        open.push(Formatting::List {
                            items: values[..].iter(),
                            first: true,
                        });
                    }
                    Self::Map(entries) => {
                        f.write_str("{")?;
                        open.push(Formatting::Map {
                            entries: entries.entries().iter(),
                            value: None,
                            first: true,
                        });
                    }
                    Self::Struct(value) => {
                        f.write_str("struct {")?;
                        open.push(Formatting::Struct {
                            fields: value.schema.fields.iter().zip(value.values.iter()),
                            first: true,
                        });
                    }
                    leaf => leaf.fmt_leaf(f)?,
                }
            }
            let Some(top) = open.last_mut() else {
                return Ok(());
            };
            match top {
                Formatting::List { items, first } => {
                    if let Some(item) = items.next() {
                        if !core::mem::replace(first, false) {
                            f.write_str(", ")?;
                        }
                        next = Some(item);
                    } else {
                        f.write_str("]")?;
                        open.pop();
                    }
                }
                Formatting::Map {
                    entries,
                    value,
                    first,
                } => {
                    if let Some(value) = value.take() {
                        f.write_str(": ")?;
                        next = Some(value);
                    } else if let Some((key, entry)) = entries.next() {
                        if !core::mem::replace(first, false) {
                            f.write_str(", ")?;
                        }
                        *value = Some(entry);
                        next = Some(key);
                    } else {
                        f.write_str("}")?;
                        open.pop();
                    }
                }
                Formatting::Struct { fields, first } => {
                    if let Some((field, value)) = fields.next() {
                        if !core::mem::replace(first, false) {
                            f.write_str(", ")?;
                        }
                        write!(f, "{:?}: ", field.name)?;
                        next = Some(value);
                    } else {
                        f.write_str("}")?;
                        open.pop();
                    }
                }
            }
        }
    }

    /// Whether `Debug` writes this value's parts, as a list, map, or struct.
    #[inline]
    pub(super) fn holds_parts(&self) -> bool {
        matches!(self, Self::List(_) | Self::Map(_) | Self::Struct(_))
    }

    /// `Debug` for a value that holds no others to write.
    pub(super) fn fmt_leaf(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::List(_) | Self::Map(_) | Self::Struct(_) => {
                unreachable!("containers are written by Debug")
            }
            Self::Uninitialized => write!(f, "<uninitialized>"),
            Self::Nil => write!(f, "nil"),
            Self::Bool(value) => write!(f, "{value}"),
            Self::Int(value) => write!(f, "{value}"),
            Self::Float(value) => write!(f, "{value}"),
            Self::Str(value) => write!(f, "{value:?}"),
            Self::Bytes(value) => write!(f, "0x\"{}\"", hex(BytesView::new(value).as_slice())),
            Self::StructSchema(_) => write!(f, "<struct schema>"),
            Self::Enum(value) => write!(f, "{}.{}", value.name, value.case),
            Self::Sink(_) => write!(f, "<sink>"),
            Self::Source(_) => write!(f, "<source>"),
            Self::Closure(_) => write!(f, "<fn>"),
            #[cfg(feature = "concurrency")]
            Self::Task(_) => write!(f, "<task>"),
            Self::Native(function) => write!(f, "<native {}>", function.qualified_name()),
            Self::DeclaredNative { function, .. } => {
                write!(f, "<native {}>", function.qualified_name())
            }
            Self::NativeResource(_) => write!(f, "<native resource>"),
            Self::Builtin(builtin) => write!(f, "<builtin {builtin:?}>"),
            Self::Overloads(_) => write!(f, "<overloads>"),
            Self::Binding { name, .. } => write!(f, "<binding {name}>"),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Str(value) => write!(f, "{value}"),
            value => write!(f, "{value:?}"),
        }
    }
}

pub(super) fn hex(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(output, "{byte:02x}").expect("writing into String cannot fail");
    }
    output
}
