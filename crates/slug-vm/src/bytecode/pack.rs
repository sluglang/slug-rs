//! Bytes templates and bytes patterns: the layout both read from a `bytes`
//! value, packing a template's values into it, and reading a pattern's back.
//!
//! A layout is a run of items. A byte with its top bit set is a field:
//! signed (64), little-endian (32), a float (16), and its width in bytes (1
//! to 8), with a width of 0 for a field of `bytes`, of any length. Any other
//! byte, 1 to 127, is the length of the literal bytes after it.

use alloc::{format, string::String, vec::Vec};

use crate::{Shared, Value};

const FIELD: u8 = 0x80;
const SIGNED: u8 = 0x40;
const LITTLE: u8 = 0x20;
const FLOAT: u8 = 0x10;
const WIDTH: u8 = 0x0f;
const BYTES: u8 = FIELD;
const LONGEST_LITERAL: usize = 0x7f;

/// The names a field's type may have, with the item byte each writes.
const FIELDS: [(&str, u8); 21] = [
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
    ("f32be", FIELD | FLOAT | 4),
    ("f32le", FIELD | FLOAT | LITTLE | 4),
    ("f64be", FIELD | FLOAT | 8),
    ("f64le", FIELD | FLOAT | LITTLE | 8),
    ("bytes", BYTES),
];

/// Builds the layout of a template or pattern, literal bytes and fields in
/// order.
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

    /// The field types a template or pattern may name.
    pub fn field_types() -> impl Iterator<Item = &'static str> {
        FIELDS.iter().map(|(name, _)| *name)
    }

    /// Whether each field of `layout`, in order, holds `bytes` rather than a
    /// number.
    pub fn bytes_fields(layout: &[u8]) -> impl Iterator<Item = bool> + '_ {
        PackItems(layout).filter_map(|item| match item {
            Some(PackItem::Literal(_)) | None => None,
            Some(PackItem::Field(item)) => Some(item == BYTES),
        })
    }

    /// Whether the field just added holds `bytes`.
    #[must_use]
    pub fn ends_in_bytes_field(&self) -> bool {
        self.items.last() == Some(&BYTES)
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

#[derive(Clone, Copy)]
enum PackItem<'a> {
    Literal(&'a [u8]),
    Field(u8),
}

/// The items of a layout; `None` where a literal run does not fit. Whether a
/// field's byte is one a type name writes is checked only by [`pack_fields`],
/// which verifies a layout before anything runs it.
struct PackItems<'a>(&'a [u8]);

impl<'a> Iterator for PackItems<'a> {
    type Item = Option<PackItem<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        let (&item, rest) = self.0.split_first()?;
        self.0 = rest;
        if item & FIELD != 0 {
            return Some(Some(PackItem::Field(item)));
        }
        let length = usize::from(item);
        if length == 0 || length > rest.len() {
            self.0 = &[];
            return Some(None);
        }
        let (run, rest) = rest.split_at(length);
        self.0 = rest;
        Some(Some(PackItem::Literal(run)))
    }
}

/// The number of fields in `layout`, or `None` when it is not a layout.
pub(crate) fn pack_fields(layout: &[u8]) -> Option<usize> {
    PackItems(layout).try_fold(0, |fields, item| match item? {
        PackItem::Literal(_) => Some(fields),
        PackItem::Field(item) => FIELDS
            .iter()
            .any(|(_, known)| *known == item)
            .then_some(fields + 1),
    })
}

/// The number of fields in the layout of a pattern, where a `bytes` field
/// takes what is left and so must be last.
pub(crate) fn pattern_fields(layout: &[u8]) -> Option<usize> {
    let fields = pack_fields(layout)?;
    let mut items = PackItems(layout);
    if items.any(|item| matches!(item, Some(PackItem::Field(BYTES)))) && items.next().is_some() {
        return None;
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
///
/// A template that begins with a `bytes` field appends the rest to that
/// value's buffer where nothing else holds it, as `+` does, so that a loop
/// building bytes up does not copy them each time. The value is taken only
/// once the rest is packed, so on an error `values` are as they were.
pub(crate) fn pack(layout: &[u8], values: &mut [Value]) -> Result<Shared<Vec<u8>>, PackFailure> {
    let mut items = PackItems(layout);
    if matches!(items.next(), Some(Some(PackItem::Field(BYTES))))
        && let Some((first, rest)) = values.split_first_mut()
        && let Value::Bytes(buffer) = first
        && let Some(output) = Shared::get_mut(buffer)
    {
        let start = output.len();
        if let Err(failure) = pack_items(items, rest, output) {
            output.truncate(start);
            return Err(failure);
        }
        let Value::Bytes(buffer) = core::mem::replace(first, Value::Nil) else {
            return Err(PackFailure::Layout);
        };
        return Ok(buffer);
    }
    let mut output = Vec::with_capacity(layout.len() * 2);
    pack_items(PackItems(layout), values, &mut output)?;
    Ok(Shared::new(output))
}

/// Appends what `items` make of `values` to `output`.
fn pack_items(
    items: PackItems<'_>,
    values: &[Value],
    output: &mut Vec<u8>,
) -> Result<(), PackFailure> {
    let mut values = values.iter();
    for item in items {
        match item.ok_or(PackFailure::Layout)? {
            PackItem::Literal(run) => output.extend_from_slice(run),
            PackItem::Field(item) => {
                let value = values.next().ok_or(PackFailure::Layout)?;
                write(output, item, value)?;
            }
        }
    }
    Ok(())
}

fn write(output: &mut Vec<u8>, item: u8, value: &Value) -> Result<(), PackFailure> {
    let refused = |what: String| Err(PackFailure::Value(format!("a {} field {what}", name(item))));
    let width = usize::from(item & WIDTH);
    let bytes = if item == BYTES {
        let Value::Bytes(bytes) = value else {
            return refused(format!("needs bytes, got {value}"));
        };
        output.extend_from_slice(bytes);
        return Ok(());
    } else if item & FLOAT != 0 {
        let number = match value {
            // The nearest float, as arithmetic on the two would use.
            #[allow(clippy::cast_precision_loss)]
            Value::Int(value) => *value as f64,
            Value::Float(value) => *value,
            other => return refused(format!("needs a number, got {other}")),
        };
        if width == 4 {
            // Rounds to the nearest `f32`.
            #[allow(clippy::cast_possible_truncation)]
            let narrow = number as f32;
            if !narrow.is_finite() {
                return Err(PackFailure::Value(format!(
                    "{number:?} does not fit a {} field",
                    name(item)
                )));
            }
            let mut bytes = [0; 8];
            bytes[4..].copy_from_slice(&narrow.to_be_bytes());
            bytes
        } else {
            number.to_be_bytes()
        }
    } else {
        let number = match value {
            Value::Int(value) => *value,
            Value::Float(value) => {
                return refused(format!(
                    "needs an integer, got the float {value:?}; `int` makes one"
                ));
            }
            other => return refused(format!("needs an integer, got {other}")),
        };
        if !fits(number, width, item & SIGNED != 0) {
            return Err(PackFailure::Value(format!(
                "{number} does not fit a {} field",
                name(item)
            )));
        }
        number.to_be_bytes()
    };
    let start = output.len();
    output.extend_from_slice(&bytes[8 - width..]);
    if item & LITTLE != 0 {
        output[start..].reverse();
    }
    Ok(())
}

/// A part of bytes that a pattern's layout picked out.
pub(crate) enum Unpacked<'a> {
    /// A number field's value.
    Number(UnpackedNumber<'a>),
    /// What is left, for a `bytes` field.
    Rest(&'a [u8]),
}

/// A number field not yet read, so that one a pattern discards costs
/// nothing.
pub(crate) struct UnpackedNumber<'a> {
    item: u8,
    bytes: &'a [u8],
}

impl UnpackedNumber<'_> {
    /// The number, or `None` for a float that is infinite or not a number,
    /// which no Slug value is.
    pub(crate) fn read(&self) -> Option<Value> {
        let mut bytes = [0; 8];
        let start = 8 - self.bytes.len();
        bytes[start..].copy_from_slice(self.bytes);
        if self.item & LITTLE != 0 {
            bytes[start..].reverse();
        }
        if self.item & FLOAT != 0 {
            let number = if self.bytes.len() == 4 {
                f64::from(f32::from_bits(
                    u32::try_from(u64::from_be_bytes(bytes)).ok()?,
                ))
            } else {
                f64::from_be_bytes(bytes)
            };
            return number.is_finite().then_some(Value::Float(number));
        }
        if self.item & SIGNED != 0 && start > 0 && bytes[start] & 0x80 != 0 {
            bytes[..start].fill(0xff);
        }
        Some(Value::Int(i64::from_be_bytes(bytes)))
    }
}

/// Splits `data` as `layout` says, giving each field to `field` in order.
/// False when `data` is not so long, or its literal bytes differ, or `field`
/// returns false.
pub(crate) fn unpack<'a, E>(
    layout: &[u8],
    data: &'a [u8],
    mut field: impl FnMut(Unpacked<'a>) -> Result<bool, E>,
) -> Result<bool, E> {
    let mut fixed = 0;
    let mut rest = false;
    for item in PackItems(layout) {
        match item {
            Some(PackItem::Literal(run)) => fixed += run.len(),
            Some(PackItem::Field(item)) => {
                fixed += usize::from(item & WIDTH);
                rest |= item == BYTES;
            }
            None => return Ok(false),
        }
    }
    if data.len() < fixed || (!rest && data.len() != fixed) {
        return Ok(false);
    }
    let mut data = data;
    for item in PackItems(layout).flatten() {
        match item {
            PackItem::Literal(run) => {
                let Some(after) = data.strip_prefix(run) else {
                    return Ok(false);
                };
                data = after;
            }
            PackItem::Field(BYTES) => {
                if !field(Unpacked::Rest(data))? {
                    return Ok(false);
                }
                data = &[];
            }
            PackItem::Field(item) => {
                let (bytes, after) = data.split_at(usize::from(item & WIDTH));
                data = after;
                if !field(Unpacked::Number(UnpackedNumber { item, bytes }))? {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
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

#[cfg(test)]
mod tests {
    use super::*;

    // `${buffer:bytes}${n:u8}`.
    fn layout() -> Vec<u8> {
        let mut layout = PackLayout::default();
        assert!(layout.field("bytes") && layout.field("u8"));
        layout.into_bytes()
    }

    fn values(buffer: &Shared<Vec<u8>>, n: i64) -> [Value; 2] {
        [Value::Bytes(buffer.clone()), Value::Int(n)]
    }

    #[test]
    fn a_leading_bytes_field_is_appended_to_only_where_nothing_else_holds_it() {
        let mut alone = values(&Shared::new(alloc::vec![1]), 2);
        let Value::Bytes(buffer) = &alone[0] else {
            unreachable!()
        };
        let held = Shared::as_ptr(buffer);
        let Ok(packed) = pack(&layout(), &mut alone) else {
            panic!("packs");
        };
        assert_eq!(*packed, [1, 2]);
        assert_eq!(Shared::as_ptr(&packed), held);

        let kept = Shared::new(alloc::vec![1]);
        let Ok(packed) = pack(&layout(), &mut values(&kept, 2)) else {
            panic!("packs");
        };
        assert_eq!(*packed, [1, 2]);
        assert_eq!(*kept, [1]);
    }

    #[test]
    fn a_template_that_cannot_be_packed_leaves_its_values() {
        // Compiled code leaves to the interpreter with the same values, so a
        // field written before the refused one is taken back off the buffer.
        let mut layout = PackLayout::default();
        assert!(layout.field("bytes") && layout.field("u8") && layout.field("u8"));
        let mut refused = [
            Value::Bytes(Shared::new(alloc::vec![1])),
            Value::Int(2),
            Value::Int(256),
        ];
        assert!(pack(&layout.into_bytes(), &mut refused).is_err());
        assert!(matches!(&refused[0], Value::Bytes(bytes) if **bytes == [1]));
    }
}
