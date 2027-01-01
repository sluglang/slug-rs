//! The checked reader records are decoded with: bounded counts, strings,
//! values, match patterns and types, and chunks.

use super::{DEFAULT_STRING_BYTES, Error};
use crate::bytecode::{CompiledChunk, PackedInstruction};
use crate::sync::Rc;
use crate::{
    CallArgumentKind, Constant, MatchMapKey, MatchPattern, MatchRest, MatchType, PackedOpcode,
    ParameterSignature, SelectCase, SpanId, Value,
};
use alloc::borrow::ToOwned;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

pub(super) struct Reader<'a> {
    pub(super) bytes: &'a [u8],
    pub(super) cursor: usize,
    pub(super) entry_limit: usize,
    pub(super) string_limit: usize,
}

impl<'a> Reader<'a> {
    pub(super) const fn new(bytes: &'a [u8]) -> Self {
        Self::with_limits(bytes, usize::MAX, DEFAULT_STRING_BYTES)
    }

    pub(super) const fn with_limits(
        bytes: &'a [u8],
        entry_limit: usize,
        string_limit: usize,
    ) -> Self {
        Self {
            bytes,
            cursor: 0,
            entry_limit,
            string_limit,
        }
    }

    pub(super) fn byte(&mut self, context: &'static str) -> Result<u8, Error> {
        let byte = *self
            .bytes
            .get(self.cursor)
            .ok_or(Error::Truncated { context })?;
        self.cursor += 1;
        Ok(byte)
    }

    pub(super) fn bytes(
        &mut self,
        length: usize,
        context: &'static str,
    ) -> Result<&'a [u8], Error> {
        let end = self
            .cursor
            .checked_add(length)
            .ok_or(Error::LimitExceeded { context })?;
        let value = self
            .bytes
            .get(self.cursor..end)
            .ok_or(Error::Truncated { context })?;
        self.cursor = end;
        Ok(value)
    }

    pub(super) fn usize(&mut self, context: &'static str) -> Result<usize, Error> {
        let value = self.u64(context)?;
        if value > usize::MAX as u64 {
            return Err(Error::NonCanonicalInteger { context });
        }
        usize::try_from(value).map_err(|_| Error::NonCanonicalInteger { context })
    }

    pub(super) fn count(&mut self, context: &'static str) -> Result<usize, Error> {
        let count = self.usize(context)?;
        if count > self.entry_limit {
            return Err(Error::LimitExceeded { context });
        }
        Ok(count)
    }

    pub(super) fn u64(&mut self, context: &'static str) -> Result<u64, Error> {
        let mut value = 0u64;
        let mut shift = 0u32;
        let mut bytes = 0usize;
        loop {
            let byte = self.byte(context)?;
            bytes += 1;
            if bytes > 10 || shift >= 64 {
                return Err(Error::NonCanonicalInteger { context });
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                if bytes != uleb_length(value) {
                    return Err(Error::NonCanonicalInteger { context });
                }
                return Ok(value);
            }
            shift += 7;
        }
    }

    pub(super) fn u32(&mut self, context: &'static str) -> Result<u32, Error> {
        let bytes = self.bytes(4, context)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub(super) fn i64(&mut self, context: &'static str) -> Result<i64, Error> {
        let encoded = self.u64(context)?;
        let value =
            i64::try_from(encoded >> 1).map_err(|_| Error::NonCanonicalInteger { context })?;
        Ok(value ^ -i64::from((encoded & 1) as u8))
    }

    pub(super) fn value(&mut self, context: &'static str) -> Result<Value, Error> {
        match self.byte(context)? {
            0 => Ok(Value::Nil),
            1 => Ok(Value::Bool(false)),
            2 => Ok(Value::Bool(true)),
            3 => Ok(Value::Int(self.i64(context)?)),
            4 => {
                let bytes = self.bytes(8, context)?;
                let value = f64::from_le_bytes([
                    bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
                ]);
                if !value.is_finite() {
                    return Err(Error::UnsupportedValue("non-finite number".into()));
                }
                Ok(Value::Float(value))
            }
            5 => Ok(Value::string(self.string(context)?)),
            6 => {
                let length = self.usize(context)?;
                Ok(Value::Bytes(Rc::new(self.bytes(length, context)?.to_vec())))
            }
            7 => Ok(Value::Enum(Rc::new(crate::EnumValue {
                module: self.string(context)?.into(),
                name: self.string(context)?.into(),
                case: self.string(context)?.into(),
            }))),
            _ => Err(Error::UnsupportedValue("value tag".into())),
        }
    }

    pub(super) fn string(&mut self, context: &'static str) -> Result<String, Error> {
        let length = self.usize(context)?;
        if length > self.string_limit {
            return Err(Error::LimitExceeded { context });
        }
        let bytes = self.bytes(length, context)?;
        core::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| Error::InvalidUtf8 { context })
    }

    pub(super) fn bool(&mut self, context: &'static str) -> Result<bool, Error> {
        match self.byte(context)? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::InvalidStructure(format!(
                "invalid boolean {context}"
            ))),
        }
    }

    pub(super) fn optional_string(
        &mut self,
        context: &'static str,
    ) -> Result<Option<String>, Error> {
        match self.byte(context)? {
            0 => Ok(None),
            1 => self.string(context).map(Some),
            _ => Err(Error::InvalidStructure(format!(
                "invalid optional {context}"
            ))),
        }
    }

    pub(super) fn strings(&mut self, context: &'static str) -> Result<Vec<String>, Error> {
        let count = self.count(context)?;
        let mut values = Vec::with_capacity(count);
        for _ in 0..count {
            values.push(self.string(context)?);
        }
        Ok(values)
    }

    pub(super) fn strings_lists(
        &mut self,
        context: &'static str,
    ) -> Result<Vec<Vec<String>>, Error> {
        let count = self.count(context)?;
        let mut values = Vec::with_capacity(count);
        for _ in 0..count {
            values.push(self.strings(context)?);
        }
        Ok(values)
    }

    pub(super) fn bool_lists(&mut self, context: &'static str) -> Result<Vec<Vec<bool>>, Error> {
        let count = self.count(context)?;
        let mut values = Vec::with_capacity(count);
        for _ in 0..count {
            let items = self.count(context)?;
            let mut list = Vec::with_capacity(items);
            for _ in 0..items {
                list.push(self.bool(context)?);
            }
            values.push(list);
        }
        Ok(values)
    }

    pub(super) fn call_argument_lists(&mut self) -> Result<Vec<Vec<CallArgumentKind>>, Error> {
        let count = self.count("call argument lists")?;
        let mut lists = Vec::with_capacity(count);
        for _ in 0..count {
            let argument_count = self.count("call argument count")?;
            let mut arguments = Vec::with_capacity(argument_count);
            for _ in 0..argument_count {
                arguments.push(match self.byte("call argument kind")? {
                    0 => CallArgumentKind::Positional,
                    1 => CallArgumentKind::Spread,
                    2 => CallArgumentKind::Named(self.string("call argument name")?),
                    _ => return Err(Error::InvalidStructure("call argument kind".into())),
                });
            }
            lists.push(arguments);
        }
        Ok(lists)
    }

    pub(super) fn match_pattern(&mut self, depth: usize) -> Result<MatchPattern, Error> {
        if depth >= 128 {
            return Err(Error::LimitExceeded {
                context: "match pattern depth",
            });
        }
        match self.byte("match pattern kind")? {
            0 => Ok(MatchPattern::Literal(self.value("match literal")?)),
            1 => Ok(MatchPattern::Enum(self.usize("match enum operand")?)),
            2 => Ok(MatchPattern::Wildcard),
            3 => Ok(MatchPattern::Binding),
            4 => Ok(MatchPattern::Pinned(self.usize("match pinned operand")?)),
            5 => Ok(MatchPattern::At(Box::new(self.match_pattern(depth + 1)?))),
            6 => {
                let count = self.count("match alternative count")?;
                let mut patterns = Vec::with_capacity(count);
                for _ in 0..count {
                    patterns.push(self.match_pattern(depth + 1)?);
                }
                Ok(MatchPattern::Alternatives(patterns))
            }
            7 => {
                let count = self.count("match list item count")?;
                let mut items = Vec::with_capacity(count);
                for _ in 0..count {
                    items.push(self.match_pattern(depth + 1)?);
                }
                Ok(MatchPattern::List {
                    items,
                    rest: self.match_rest()?,
                })
            }
            8 => {
                let count = self.count("match map entry count")?;
                let mut entries = Vec::with_capacity(count);
                for _ in 0..count {
                    let key = match self.byte("match map key kind")? {
                        0 => MatchMapKey::String(self.string("match map key")?.into()),
                        1 => MatchMapKey::Operand(self.usize("match map key operand")?),
                        _ => return Err(Error::InvalidStructure("match map key kind".into())),
                    };
                    entries.push((key, self.match_pattern(depth + 1)?));
                }
                Ok(MatchPattern::Map {
                    entries,
                    rest: self.match_rest()?,
                    exact: self.bool("match map exact")?,
                })
            }
            9 => Ok(MatchPattern::Constrained {
                pattern: Box::new(self.match_pattern(depth + 1)?),
                constraint: self.match_type(depth + 1)?,
            }),
            10 => {
                let length = self.usize("match bytes layout length")?;
                let layout = self.bytes(length, "match bytes layout")?.to_vec();
                let count = self.count("match bytes field count")?;
                let mut fields = Vec::with_capacity(count);
                for _ in 0..count {
                    fields.push(self.match_pattern(depth + 1)?);
                }
                Ok(MatchPattern::Bytes { layout, fields })
            }
            _ => Err(Error::InvalidStructure("match pattern kind".into())),
        }
    }

    pub(super) fn match_rest(&mut self) -> Result<MatchRest, Error> {
        match self.byte("match rest")? {
            0 => Ok(MatchRest::None),
            1 => Ok(MatchRest::Discard),
            2 => Ok(MatchRest::Binding),
            _ => Err(Error::InvalidStructure("match rest".into())),
        }
    }

    /// A record match type's fields, each a name and its type.
    fn match_fields(&mut self, depth: usize) -> Result<Vec<(String, MatchType)>, Error> {
        let count = self.count("match record field count")?;
        let mut fields = Vec::with_capacity(count);
        for _ in 0..count {
            fields.push((
                self.string("match record field name")?,
                self.match_type(depth + 1)?,
            ));
        }
        Ok(fields)
    }

    pub(super) fn match_type(&mut self, depth: usize) -> Result<MatchType, Error> {
        if depth >= 128 {
            return Err(Error::LimitExceeded {
                context: "match type depth",
            });
        }
        match self.byte("match type kind")? {
            0 => Ok(MatchType::Any),
            1 => Ok(MatchType::Nil),
            2 => Ok(MatchType::Bool),
            3 => Ok(MatchType::Num),
            4 => Ok(MatchType::Str),
            5 => Ok(MatchType::Bytes),
            6 => Ok(MatchType::Resource {
                module: self.string("match resource module")?,
                name: self.string("match resource name")?,
            }),
            7 => Ok(MatchType::Enum {
                module: self.string("match enum module")?,
                name: self.string("match enum name")?,
            }),
            8 => Ok(MatchType::List(self.optional_match_type(depth + 1)?)),
            9 => Ok(MatchType::Map(
                match self.byte("match map type presence")? {
                    0 => None,
                    1 => Some((
                        Box::new(self.match_type(depth + 1)?),
                        Box::new(self.match_type(depth + 1)?),
                    )),
                    _ => return Err(Error::InvalidStructure("match map type presence".into())),
                },
            )),
            10 => Ok(MatchType::Function),
            11 => Ok(MatchType::Task),
            12 => Ok(MatchType::Sink),
            24 => Ok(MatchType::Source),
            13 => Ok(MatchType::Schema),
            14 => Ok(MatchType::Struct(
                match self.byte("match struct type presence")? {
                    0 => None,
                    1 => Some(self.usize("match struct operand")?),
                    _ => return Err(Error::InvalidStructure("match struct type presence".into())),
                },
            )),
            15 => {
                let count = self.count("match union type count")?;
                let mut types = Vec::with_capacity(count);
                for _ in 0..count {
                    types.push(self.match_type(depth + 1)?);
                }
                Ok(MatchType::Union(types))
            }
            16 => Ok(MatchType::Record(self.match_fields(depth)?)),
            26 => Ok(MatchType::ExactRecord(self.match_fields(depth)?)),
            17 => {
                let count = self.count("match tuple element count")?;
                let mut elements = Vec::with_capacity(count);
                for _ in 0..count {
                    elements.push(self.match_type(depth + 1)?);
                }
                Ok(MatchType::Tuple(elements))
            }
            18 => Ok(MatchType::Recursive(Box::new(self.match_type(depth + 1)?))),
            19 => Ok(MatchType::Recur(self.usize("match recursion index")?)),
            20 => {
                let base = Box::new(self.match_type(depth + 1)?);
                let count = self.count("match field count")?;
                let mut fields = Vec::with_capacity(count);
                for _ in 0..count {
                    fields.push((
                        self.string("match field name")?,
                        self.match_type(depth + 1)?,
                    ));
                }
                Ok(MatchType::Fields(base, fields))
            }
            21 => {
                let path = self.string("match struct declaration path")?;
                let mut position = |context| {
                    u32::try_from(self.usize(context)?)
                        .map_err(|_| Error::InvalidStructure(context.into()))
                };
                let line = position("match struct declaration line")?;
                let column = position("match struct declaration column")?;
                let case = match self.byte("match struct declaration case")? {
                    0 => None,
                    1 => Some(self.string("match struct declaration case name")?),
                    _ => return Err(Error::InvalidStructure("match struct case".into())),
                };
                Ok(MatchType::DeclaredStruct {
                    path,
                    line,
                    column,
                    case,
                })
            }
            22 => Ok(MatchType::Text(self.string("match text type")?)),
            23 => Ok(MatchType::Number(self.i64("match number type")?)),
            25 => Ok(MatchType::EntersUnchecked),
            _ => Err(Error::InvalidStructure("match type kind".into())),
        }
    }

    pub(super) fn optional_match_type(
        &mut self,
        depth: usize,
    ) -> Result<Option<Box<MatchType>>, Error> {
        match self.byte("match type presence")? {
            0 => Ok(None),
            1 => Ok(Some(Box::new(self.match_type(depth)?))),
            _ => Err(Error::InvalidStructure("match type presence".into())),
        }
    }

    pub(super) fn select_case_lists(&mut self) -> Result<Vec<Vec<SelectCase>>, Error> {
        let count = self.count("select case lists")?;
        let mut lists = Vec::with_capacity(count);
        for _ in 0..count {
            let case_count = self.count("select case count")?;
            let mut cases = Vec::with_capacity(case_count);
            for _ in 0..case_count {
                let has_handler = self.bool("select case handler")?;
                cases.push(match self.byte("select case kind")? {
                    0 => SelectCase::Receive { has_handler },
                    1 => SelectCase::Send { has_handler },
                    2 => SelectCase::After { has_handler },
                    3 => SelectCase::Await { has_handler },
                    4 => SelectCase::Default { has_handler },
                    _ => return Err(Error::InvalidStructure("select case kind".into())),
                });
            }
            lists.push(cases);
        }
        Ok(lists)
    }

    pub(super) fn chunk(&mut self) -> Result<CompiledChunk, Error> {
        let name = self.string("chunk name")?;
        // Arity and local count size per-call frames and installation-time
        // analyses, so they are bounded like every other table count.
        let arity = self.count("chunk arity")?;
        let parameter_count = self.count("chunk parameter count")?;
        let mut parameters = Vec::with_capacity(parameter_count);
        for _ in 0..parameter_count {
            let name = self.string("parameter name")?;
            let has_default = self.bool("parameter default")?;
            let variadic = self.bool("parameter variadic")?;
            let kinds = match self.byte("parameter kinds")? {
                0 => None,
                1 => Some(
                    u32::try_from(self.usize("parameter kinds")?)
                        .map_err(|_| Error::InvalidStructure("parameter kinds".into()))?,
                ),
                _ => return Err(Error::InvalidStructure("parameter kinds".into())),
            };
            let uncheckable = match self.byte("parameter uncheckable type")? {
                0 => None,
                1 => Some(self.string("parameter uncheckable type")?),
                _ => return Err(Error::InvalidStructure("parameter uncheckable type".into())),
            };
            parameters.push(ParameterSignature {
                name,
                has_default,
                variadic,
                kinds,
                uncheckable,
            });
        }
        let callable_identity = match self.byte("chunk callable identity")? {
            0 => None,
            1 => Some(self.usize("chunk callable identity")?),
            _ => return Err(Error::InvalidStructure("chunk callable identity".into())),
        };
        let locals = self.count("chunk local count")?;
        let recur_entry = self.usize("chunk recur entry")?;
        let constant_count = self.count("constant count")?;
        let mut constants = Vec::with_capacity(constant_count);
        for _ in 0..constant_count {
            constants.push(match self.byte("constant kind")? {
                0 => Constant::Value(self.value("constant value")?),
                1 => Constant::Function(self.usize("constant function chunk")?),
                _ => return Err(Error::InvalidStructure("constant kind".into())),
            });
        }
        let instruction_count = self.count("instruction count")?;
        let mut code = Vec::with_capacity(instruction_count);
        for _ in 0..instruction_count {
            let opcode = PackedOpcode::from_cslug_tag(self.byte("opcode")?)
                .ok_or_else(|| Error::InvalidStructure("opcode".into()))?;
            let a = self.u32_uleb("instruction operand")?;
            let b = self.u32_uleb("instruction operand")?;
            let c = self.u32_uleb("instruction operand")?;
            let span = match self.usize("instruction span")? {
                0 => None,
                index => Some(SpanId::new(u32::try_from(index - 1).map_err(|_| {
                    Error::InvalidReference("instruction source span".into())
                })?)),
            };
            code.push(PackedInstruction::from_cslug(opcode, a, b, c, span));
        }
        Ok(CompiledChunk::from_cslug(
            name,
            arity,
            parameters,
            callable_identity,
            locals,
            recur_entry,
            constants,
            code,
            Vec::new(),
        ))
    }

    pub(super) fn u32_uleb(&mut self, context: &'static str) -> Result<u32, Error> {
        u32::try_from(self.u64(context)?).map_err(|_| Error::NonCanonicalInteger { context })
    }

    pub(super) fn finish(&self, context: &'static str) -> Result<(), Error> {
        if self.cursor == self.bytes.len() {
            Ok(())
        } else {
            Err(Error::InvalidStructure(format!(
                "trailing bytes in {context}"
            )))
        }
    }
}

pub(super) const fn uleb_length(mut value: u64) -> usize {
    let mut length = 1;
    while value >= 0x80 {
        value >>= 7;
        length += 1;
    }
    length
}
