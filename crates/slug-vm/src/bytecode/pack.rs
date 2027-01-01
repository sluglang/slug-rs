//! Bytes templates: the layout a `Pack` instruction reads from a `bytes`
//! constant, and the packing itself.
//!
//! A layout is a run of items. A byte with its top bit set is a field:
//! signed (64), little-endian (32), and its width in bytes (1 to 8). Any
//! other byte, 1 to 127, is the length of the literal bytes after it.

use alloc::{format, string::String, vec::Vec};

use crate::Value;

const FIELD: u8 = 0x80;
const SIGNED: u8 = 0x40;
const LITTLE: u8 = 0x20;
const WIDTH: u8 = 0x0f;
const LONGEST_LITERAL: usize = 0x7f;

/// The names a field's type may have, with the item byte each writes.
const FIELDS: [(&str, u8); 16] = [
    ("u8", FIELD | 1),
    ("i8", FIELD | SIGNED | 1),
    ("u16be", FIELD | 2),
    ("u16le", FIELD | LITTLE | 2),
    ("i16be", FIELD | SIGNED | 2),
    ("i16le", FIELD | SIGNED | LITTLE | 2),
    ("u24be", FIELD | 3),
    ("u24le", FIELD | LITTLE | 3),
    ("i24be", FIELD | SIGNED | 3),
    ("i24le", FIELD | SIGNED | LITTLE | 3),
    ("u32be", FIELD | 4),
    ("u32le", FIELD | LITTLE | 4),
    ("i32be", FIELD | SIGNED | 4),
    ("i32le", FIELD | SIGNED | LITTLE | 4),
    ("i64be", FIELD | SIGNED | 8),
    ("i64le", FIELD | SIGNED | LITTLE | 8),
];

/// Builds the layout of a template, literal bytes and fields in order.
#[derive(Debug, Default)]
pub struct PackLayout {
    items: Vec<u8>,
    fields: usize,
}

impl PackLayout {
    /// # Panics
    ///
    /// Never: a run is at most 127 bytes.
    pub fn literal(&mut self, bytes: &[u8]) {
        for run in bytes.chunks(LONGEST_LITERAL) {
            self.items
                .push(u8::try_from(run.len()).expect("a run is at most 127 bytes"));
            self.items.extend_from_slice(run);
        }
    }

    /// Adds a field of the type `name`, or returns false when there is no
    /// such type.
    pub fn field(&mut self, name: &str) -> bool {
        let Some((_, item)) = FIELDS.iter().find(|(known, _)| *known == name) else {
            return false;
        };
        self.items.push(*item);
        self.fields += 1;
        true
    }

    /// The field types a template may name.
    pub fn field_types() -> impl Iterator<Item = &'static str> {
        FIELDS.iter().map(|(name, _)| *name)
    }

    #[must_use]
    pub fn fields(&self) -> usize {
        self.fields
    }

    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.items
    }
}

/// The number of fields in `layout`, or `None` when it is not a layout.
pub(crate) fn pack_fields(mut layout: &[u8]) -> Option<usize> {
    let mut fields = 0;
    while let Some((&item, rest)) = layout.split_first() {
        if item & FIELD == 0 {
            layout = rest.get(usize::from(item)..).filter(|_| item > 0)?;
        } else {
            if !FIELDS.iter().any(|(_, known)| *known == item) {
                return None;
            }
            fields += 1;
            layout = rest;
        }
    }
    Some(fields)
}

/// Why a template could not be packed.
pub(crate) enum PackFailure {
    /// The layout is not one, or does not fit the values.
    Layout,
    /// A value a field cannot hold, as the message says.
    Value(String),
}

/// The bytes `layout` makes of `values`.
pub(crate) fn pack(mut layout: &[u8], values: &[Value]) -> Result<Vec<u8>, PackFailure> {
    let mut values = values.iter();
    let mut output = Vec::with_capacity(layout.len() * 2);
    while let Some((&item, rest)) = layout.split_first() {
        if item & FIELD == 0 {
            let run = rest.get(..usize::from(item)).ok_or(PackFailure::Layout)?;
            output.extend_from_slice(run);
            layout = &rest[run.len()..];
            continue;
        }
        layout = rest;
        let width = usize::from(item & WIDTH);
        let value = match values.next() {
            Some(Value::Int(value)) => *value,
            Some(Value::Float(value)) => {
                return Err(PackFailure::Value(format!(
                    "a {} field needs an integer, got the float {value:?}; `int` makes one",
                    name(item)
                )));
            }
            Some(other) => {
                return Err(PackFailure::Value(format!(
                    "a {} field needs an integer, got {other}",
                    name(item)
                )));
            }
            None => return Err(PackFailure::Layout),
        };
        if !fits(value, width, item & SIGNED != 0) {
            return Err(PackFailure::Value(format!(
                "{value} does not fit a {} field",
                name(item)
            )));
        }
        if item & LITTLE != 0 {
            output.extend_from_slice(&value.to_le_bytes()[..width]);
        } else {
            output.extend_from_slice(&value.to_be_bytes()[8 - width..]);
        }
    }
    Ok(output)
}

fn name(item: u8) -> &'static str {
    FIELDS
        .iter()
        .find(|(_, known)| *known == item)
        .map_or("bytes", |(name, _)| name)
}

fn fits(value: i64, width: usize, signed: bool) -> bool {
    if width >= 8 {
        return true;
    }
    let bits = 8 * u32::try_from(width).expect("a field is at most 8 bytes");
    if signed {
        (-(1_i64 << (bits - 1))..1_i64 << (bits - 1)).contains(&value)
    } else {
        (0..1_i64 << bits).contains(&value)
    }
}
