//! Assignability: whether a value of one type may stand where another is
//! expected, exactly, provably, or as the checker judges it, and how a record
//! fails to conform.

use super::display::record_field_name;
use super::{
    ASSUMED, EnumIdentity, PROVING, Proving, RECURSIVE_ASSIGNABLE, Type,
    parameters_accept_any_value, proving, schema_fields, type_parameter_bound, with_proving,
};

impl Type {
    /// Whether every value of this type certainly conforms to `expected`, so
    /// that one reaching an annotation of `expected` needs no runtime check.
    /// It is `is_assignable_to`, except that a part the checker could not
    /// determine, `unknown` or a collection or struct of unknown contents,
    /// conforms only to a type every value conforms to. As a check tests
    /// only a function's, task's, or channel's kind, and nothing of a type
    /// parameter, those conform by kind alone, and a type parameter accepts
    /// any value.
    pub(in super::super) fn is_proven_assignable_to(&self, expected: &Self) -> bool {
        self.is_assignable_to(expected)
            && with_proving(Proving::Checked, || self.is_assignable_to(expected))
    }

    /// Whether every value of this type certainly conforms to `expected`,
    /// type parameters included: as `is_proven_assignable_to`, except that a
    /// type parameter accepts only itself. A function whose result is
    /// proven only as far as a check goes may return, for its `T`, a value
    /// the checker could not determine.
    pub(in super::super) fn is_exactly_assignable_to(&self, expected: &Self) -> bool {
        self.is_proven_assignable_to(expected)
            && with_proving(Proving::Exact, || self.is_assignable_to(expected))
    }

    /// Whether every value conforms to this type, as far as a runtime check
    /// can tell: `any|nil`, `unknown`, or a union with a type parameter.
    pub(in super::super) fn accepts_every_value(&self) -> bool {
        match self {
            Self::Unknown => true,
            Self::Generic(_) => parameters_accept_any_value(),
            Self::Union(members) => {
                (parameters_accept_any_value()
                    && members
                        .iter()
                        .any(|member| matches!(member, Self::Generic(_))))
                    || (members.contains(&Self::Any) && members.contains(&Self::Nil))
            }
            Self::Recursive { .. } => self.unfolded().accepts_every_value(),
            _ => false,
        }
    }

    /// Whether a value of this type is one of the enum `expected`'s values:
    /// a value of the enum or of one of its payload cases, with type
    /// arguments that conform.
    pub(super) fn is_enum_value_of(
        &self,
        expected: &EnumIdentity,
        expected_arguments: &[Self],
    ) -> bool {
        let (actual, actual_arguments) = match self {
            Self::Enum(actual, arguments) => (actual.clone(), arguments),
            Self::Struct(Some(schema), arguments) => match schema.case_enum() {
                Some(actual) => (actual, arguments),
                None => return false,
            },
            _ => return false,
        };
        actual == *expected && arguments_assignable(actual_arguments, expected_arguments)
    }

    pub(in super::super) fn is_assignable_to(&self, expected: &Self) -> bool {
        if self == expected || matches!(self, Self::Never) {
            return true;
        }
        let recursive =
            |value: &Self| value.contains_part(&|part| matches!(part, Self::Recursive { .. }));
        // A type parameter's bound is the scope's, so a decision with one in
        // it holds only there.
        let generic = |value: &Self| value.contains_part(&|part| matches!(part, Self::Generic(_)));
        if ASSUMED.with(|assumed| assumed.borrow().is_empty())
            && (recursive(self) || recursive(expected))
            && !generic(self)
            && !generic(expected)
        {
            let key = (
                self.clone(),
                expected.clone(),
                PROVING.with(std::cell::Cell::get),
            );
            if let Some(decided) =
                RECURSIVE_ASSIGNABLE.with(|decided| decided.borrow().get(&key).copied())
            {
                return decided;
            }
            let decided = self.assignable_to(expected);
            RECURSIVE_ASSIGNABLE.with(|cache| cache.borrow_mut().insert(key, decided));
            return decided;
        }
        self.assignable_to(expected)
    }

    /// Whether this type is assignable to `expected` where either is
    /// polymorphic, and `None` where neither is. A function is stored where
    /// a polymorphic type is expected if it is at least as general. A
    /// polymorphic function serves where a function of one type is, at the
    /// types that one asks of it, and where a bare `fn` is, if a function of
    /// its parameters would.
    fn poly_assignable(&self, expected: &Self) -> Option<bool> {
        match (self, expected) {
            // A function is stored where a polymorphic type is if it is at
            // least as general. A union, `any`, and the rest take their
            // ordinary arms.
            (Self::Function(Some(_)) | Self::Poly { .. }, Self::Poly { .. }) => {
                Some(crate::source::typecheck::generalises(self, expected))
            }
            (Self::Poly { signature, .. }, Self::Function(None)) => {
                Some(function_assignable(Some(signature), None))
            }
            (Self::Poly { .. }, Self::Function(Some(wanted))) => Some(
                crate::source::typecheck::instantiate_poly(self, wanted)
                    .is_some_and(|instance| instance.is_assignable_to(expected)),
            ),
            (_, Self::Poly { .. }) if !self.is_open_ended() => Some(false),
            _ => None,
        }
    }

    /// Whether another arm of assignability decides this type: a union is
    /// assignable if its members are, and `unknown`, `never`, a type
    /// parameter and a recursive type are not a function.
    fn is_open_ended(&self) -> bool {
        matches!(
            self,
            Self::Union(_)
                | Self::Unknown
                | Self::Never
                | Self::Generic(_)
                | Self::Recursive { .. }
                | Self::RecursionVar(_)
        )
    }

    pub(super) fn assignable_to(&self, expected: &Self) -> bool {
        // A bounded type parameter serves where its bound does.
        if let Self::Generic(index) = self
            && let Some(bound) = type_parameter_bound(*index)
            && bound.is_assignable_to(expected)
        {
            return true;
        }
        // A type parameter stands for some type, nilable or not, which
        // `any|nil` covers either way.
        if (proving() && expected.accepts_every_value())
            || (matches!(self, Self::Generic(_))
                && matches!(expected, Self::Union(members)
                    if members.contains(&Self::Any) && members.contains(&Self::Nil)))
        {
            return true;
        }
        if matches!(self, Self::Unknown) {
            return !proving();
        }
        if let Some(decided) = self.poly_assignable(expected) {
            return decided;
        }
        if matches!(self, Self::Recursive { .. }) || matches!(expected, Self::Recursive { .. }) {
            let pair = (self.clone(), expected.clone());
            if ASSUMED.with(|assumed| assumed.borrow().contains(&pair)) {
                return true;
            }
            ASSUMED.with(|assumed| assumed.borrow_mut().push(pair));
            let assignable = self.unfolded().is_assignable_to(&expected.unfolded());
            ASSUMED.with(|assumed| {
                assumed.borrow_mut().pop();
            });
            return assignable;
        }
        if let Self::Union(members) = self {
            return members
                .iter()
                .all(|member| member.is_assignable_to(expected));
        }
        match expected {
            Self::Unknown => true,
            // A type parameter may stand for a nilable type, so it is not
            // known to be `any`.
            Self::Any => !self.includes_nil() && !matches!(self, Self::Generic(_)),
            Self::Union(members) => members.iter().any(|member| self.is_assignable_to(member)),
            Self::List(expected) => match self {
                Self::List(actual) => {
                    optional_covariant_assignable(actual.as_deref(), expected.as_deref())
                }
                // A tuple is a list of its elements.
                Self::Tuple(actual) => expected.as_deref().is_none_or(|expected| {
                    actual
                        .iter()
                        .all(|actual| actual.is_assignable_to(expected))
                }),
                _ => false,
            },
            Self::Map(expected) => self.assignable_to_map(expected.as_ref()),
            Self::Record {
                fields,
                map,
                closed,
            } => self.conforms_to_record(fields, *map, *closed),
            // A bare `fn` says nothing of what it takes or returns, and no
            // check can find out, so it serves only where a bare one is
            // expected; and a bare `task` only where one of any value is.
            Self::Function(expected) => match self {
                Self::Function(None) => expected.is_none(),
                Self::Function(actual) => {
                    proving() || function_assignable(actual.as_deref(), expected.as_deref())
                }
                _ => false,
            },
            Self::Task(expected) => match self {
                Self::Task(None) => expected.as_deref().is_none_or(Self::accepts_every_value),
                Self::Task(actual) => {
                    proving()
                        || optional_covariant_assignable(actual.as_deref(), expected.as_deref())
                }
                _ => false,
            },
            Self::Sink(expected) => matches!(self, Self::Sink(actual) if proving()
                || optional_contravariant_assignable(actual.as_deref(), expected.as_deref())),
            Self::Source(expected) => matches!(self, Self::Source(actual) if proving()
                || optional_covariant_assignable(actual.as_deref(), expected.as_deref())),
            Self::Resource(expected) => {
                matches!(self, Self::Resource(actual) if actual == expected)
            }
            Self::Enum(expected, expected_arguments) => {
                self.is_enum_value_of(expected, expected_arguments)
            }
            Self::Schema => matches!(self, Self::Schema),
            // A string literal type is a `str`.
            Self::Str => matches!(self, Self::Text(_)),
            Self::Num => matches!(self, Self::Number(_)),
            Self::Struct(expected, expected_arguments) => match self {
                Self::Struct(actual, actual_arguments) => {
                    expected.is_none()
                        || (actual == expected
                            && arguments_assignable(actual_arguments, expected_arguments))
                }
                _ => false,
            },
            Self::Tuple(expected) => {
                matches!(self, Self::Tuple(actual) if tuple_assignable(actual, expected))
            }
            _ => false,
        }
    }
}

impl Type {
    /// Why a value of this type does not conform to `expected`, a record type,
    /// naming the first field that does not: `None` when `expected` is not a
    /// record type or this type is not a map, struct, or record.
    pub(in super::super) fn record_mismatch(&self, expected: &Self) -> Option<String> {
        let expected = expected.unfolded();
        if let Self::Record {
            fields,
            closed: true,
            ..
        } = &expected
        {
            return self.closed_record_mismatch(fields);
        }
        let Self::Record {
            fields: expected,
            map: false,
            closed: false,
        } = expected
        else {
            return None;
        };
        let schema = match self {
            Self::Struct(Some(identity), arguments) => schema_fields(identity, arguments),
            _ => None,
        };
        expected.iter().find_map(|(name, expected)| {
            let shown = record_field_name(name);
            let actual = match self {
                Self::Record { .. } => match self.record_field(name) {
                    Some(actual) => actual.clone(),
                    None if self.is_exact_record() && Self::Nil.is_assignable_to(expected) => {
                        return None;
                    }
                    None => return Some(format!("field `{shown}` is missing")),
                },
                Self::Map(None) if !Self::Nil.is_assignable_to(expected) => {
                    return Some(format!("the empty map has no field `{shown}`"));
                }
                Self::Map(Some((_, value))) => {
                    let value = Self::union([value.as_ref().clone(), Self::Nil]);
                    if value.is_assignable_to(expected) {
                        return None;
                    }
                    return Some(if value.without_nil().is_assignable_to(expected) {
                        format!(
                            "field `{shown}` may be missing, which reads `nil`, but must be {expected}"
                        )
                    } else {
                        format!("field `{shown}` would be {value}, but must be {expected}")
                    });
                }
                Self::Struct(Some(_), _) => match schema.as_ref()?.get(name) {
                    Some(actual) => actual.clone(),
                    None => return Some(format!("the struct has no field `{shown}`")),
                },
                _ => return None,
            };
            (!actual.is_assignable_to(expected))
                .then(|| format!("field `{shown}` is {actual}, but must be {expected}"))
        })
    }

    /// Why a value of this type does not conform to the closed record type of
    /// `expected` fields: a key it holds that the type does not list, a field
    /// it lacks, or a field of the wrong type; or that its keys are not known.
    fn closed_record_mismatch(&self, expected: &[(String, Self)]) -> Option<String> {
        match self {
            Self::Record { fields, .. } if self.is_exact_record() => {
                if let Some((name, _)) = fields
                    .iter()
                    .find(|(name, _)| !expected.iter().any(|(listed, _)| listed == name))
                {
                    return Some(format!(
                        "key `{}` is not listed, and a closed record type lists every key",
                        record_field_name(name)
                    ));
                }
                expected.iter().find_map(|(name, expected)| {
                    let shown = record_field_name(name);
                    match self.record_field(name) {
                        None => (!Self::Nil.is_assignable_to(expected))
                            .then(|| format!("field `{shown}` is missing")),
                        Some(actual) => (!actual.is_assignable_to(expected)).then(|| {
                            format!("field `{shown}` is {actual}, but must be {expected}")
                        }),
                    }
                })
            }
            Self::Record { .. } => Some(
                "an open record type may hold keys a closed one does not list; \
                 `as` checks that it holds none"
                    .to_owned(),
            ),
            Self::Map(_) => Some(
                "a map may hold keys a closed record type does not list; \
                 `as` checks that it holds none"
                    .to_owned(),
            ),
            Self::Struct(..) => Some("a struct is not a map, so not a closed record".to_owned()),
            _ => None,
        }
    }

    /// Whether this type is a map of the key and value types `expected`, or a
    /// record of exact keys that is one.
    fn assignable_to_map(&self, expected: Option<&(Box<Self>, Box<Self>)>) -> bool {
        match self {
            Self::Map(actual) => optional_pair_assignable(actual.as_ref(), expected),
            record if record.is_exact_record() => self
                .as_map()
                .is_assignable_to(&Self::Map(expected.cloned())),
            _ => false,
        }
    }

    /// Whether a value of this type conforms to the record type of
    /// `expected` fields: a map literal's with `map`, a closed record type
    /// with `closed`, else an open one.
    pub(super) fn conforms_to_record(
        &self,
        expected: &[(String, Self)],
        map: bool,
        closed: bool,
    ) -> bool {
        let exact = map || closed;
        match self {
            Self::Record { fields, .. } => {
                let actual_exact = self.is_exact_record();
                if exact {
                    // A type of exact keys, a map literal's or a closed
                    // record's, is met by a type of exactly its keys that
                    // lists none it does not; a key it omits reads `nil`, so
                    // the field must take that.
                    return actual_exact
                        && fields.iter().all(|(name, actual)| {
                            expected
                                .iter()
                                .find(|(expected_name, _)| expected_name == name)
                                .is_some_and(|(_, expected)| actual.is_assignable_to(expected))
                        })
                        && expected.iter().all(|(name, expected)| {
                            self.record_field(name).is_some()
                                || Self::Nil.is_assignable_to(expected)
                        });
                }
                expected.iter().all(|(name, expected)| {
                    match self.record_field(name) {
                        Some(actual) => actual.is_assignable_to(expected),
                        // A map literal or a closed record without the key
                        // reads `nil` there; an open record may hold anything
                        // there.
                        None if actual_exact => Self::Nil.is_assignable_to(expected),
                        None => Self::universal().is_assignable_to(expected),
                    }
                })
            }
            // An empty map, which strict typing leaves as the only map of no
            // key or value type, reads `nil` for every field.
            Self::Map(None) => {
                (!exact || expected.is_empty())
                    && expected
                        .iter()
                        .all(|(_, expected)| Self::Nil.is_assignable_to(expected))
            }
            // A struct whose schema the checker does not know, which only a
            // runtime check can show conforms.
            Self::Struct(None, _) => !exact && (!proving() || accept_every_value(expected)),
            // A map may lack any key, which then reads `nil`.
            Self::Map(Some((_, value))) => {
                let value = Self::union([value.as_ref().clone(), Self::Nil]);
                !exact
                    && expected
                        .iter()
                        .all(|(_, expected)| value.is_assignable_to(expected))
            }
            Self::Struct(Some(identity), arguments) => {
                !exact
                    && match schema_fields(identity, arguments) {
                        Some(fields) => expected.iter().all(|(name, expected)| {
                            fields
                                .get(name)
                                .is_some_and(|actual| actual.is_assignable_to(expected))
                        }),
                        None => !proving() || accept_every_value(expected),
                    }
            }
            _ => false,
        }
    }
}

/// Whether a tuple of `actual` elements conforms to one of `expected`
/// elements: of the same length, element by element.
pub(super) fn tuple_assignable(actual: &[Type], expected: &[Type]) -> bool {
    actual.len() == expected.len()
        && actual
            .iter()
            .zip(expected)
            .all(|(actual, expected)| actual.is_assignable_to(expected))
}

/// Whether every field of a record type accepts every value.
pub(super) fn accept_every_value(fields: &[(String, Type)]) -> bool {
    fields.iter().all(|(_, field)| field.accepts_every_value())
}

/// Whether a generic struct's or enum's type arguments conform, covariantly;
/// unknown ones, which are empty, conform when allowed, and when proven only
/// to arguments that accept every value.
pub(super) fn arguments_assignable(actual: &[Type], expected: &[Type]) -> bool {
    expected.is_empty()
        || (actual.is_empty() && (!proving() || expected.iter().all(Type::accepts_every_value)))
        || actual
            .iter()
            .zip(expected)
            .all(|(actual, expected)| actual.is_assignable_to(expected))
}

/// Lists, maps, tasks, and sources only give their elements out, so one
/// whose elements fit the expected element type fits. One of no element type is empty, as strict typing reports
/// any other where it starts, so fits any.
pub(super) fn optional_covariant_assignable(
    actual: Option<&Type>,
    expected: Option<&Type>,
) -> bool {
    match (actual, expected) {
        (_, None) | (None, Some(_)) => true,
        (Some(Type::Unknown), Some(expected)) => !proving() || expected.accepts_every_value(),
        (Some(actual), Some(expected)) => actual.is_assignable_to(expected),
    }
}

/// A sink takes values in, so one that takes every value the expected sink
/// is given fits it. A bare sink, of no element type, fits only a bare one:
/// nothing is known that it takes.
pub(super) fn optional_contravariant_assignable(
    actual: Option<&Type>,
    expected: Option<&Type>,
) -> bool {
    match (actual, expected) {
        (_, None) | (Some(Type::Unknown), Some(_)) => true,
        (None, Some(_)) => false,
        (Some(actual), Some(expected)) => expected.is_assignable_to(actual),
    }
}

pub(super) fn optional_pair_assignable(
    actual: Option<&(Box<Type>, Box<Type>)>,
    expected: Option<&(Box<Type>, Box<Type>)>,
) -> bool {
    match (actual, expected) {
        // One of no key or value type is empty, as an element-less list is.
        (_, None) | (None, Some(_)) => true,
        (Some(actual), Some(expected)) => {
            actual.0.is_assignable_to(&expected.0) && actual.1.is_assignable_to(&expected.1)
        }
    }
}

/// Signatures match position by position, where `unknown` on either side, a
/// result or parameter the checker could not infer, such as a recursive
/// function's own result, matches any type.
pub(super) fn optional_signature_assignable(
    actual: Option<&[Type]>,
    expected: Option<&[Type]>,
) -> bool {
    match (actual, expected) {
        (_, None) | (None, Some(_)) => true,
        // A signature lists its result first, then its parameters. A
        // function whose result is narrower, or whose parameters are wider,
        // serves where another is expected: its callers pass what the
        // expected parameters take, which it accepts, and get what it gives,
        // which the expected result accepts.
        (Some(actual), Some(expected)) => {
            actual.len() == expected.len()
                && actual
                    .iter()
                    .zip(expected)
                    .enumerate()
                    .all(|(position, (actual, expected))| {
                        actual == expected
                            || matches!(actual, Type::Unknown)
                            || matches!(expected, Type::Unknown)
                            || if position == 0 {
                                actual.is_assignable_to(expected)
                            } else {
                                expected.is_assignable_to(actual)
                            }
                    })
        }
    }
}

/// Whether `value_type` is `any|nil`, of which every value is one.
pub(in crate::source) fn holds_everything(value_type: &Type) -> bool {
    Type::universal().is_exactly_assignable_to(value_type)
}

/// Whether a parameter of `value_type` takes a value no entry check can
/// establish, so that a call whose values the checker did not prove, as one
/// through a bare `fn`, may not enter its function: one that holds a
/// function, sink, source, or task type, which promise what happens later,
/// or a generic struct or enum whose fields do once its type arguments
/// are given. A value at a type parameter alone is fine: values are
/// immutable, so the body can only pass it on, compare, narrow, or return
/// it, and such a call's result is `any|nil`.
pub(in crate::source) fn entry_cannot_establish(value_type: &Type) -> bool {
    entry_cannot_establish_in(value_type, &mut Vec::new())
}

fn entry_cannot_establish_in(value_type: &Type, entered: &mut Vec<Type>) -> bool {
    let mut holds = |value_type: &Type| entry_cannot_establish_in(value_type, entered);
    match value_type {
        // A polymorphic function is a promise about later too.
        Type::Function(Some(_)) | Type::Poly { .. } | Type::Sink(Some(_)) => true,
        Type::Task(Some(given)) | Type::Source(Some(given)) => !holds_everything(given),
        Type::List(Some(value)) => holds(value),
        Type::Map(Some((key, value))) => holds(key) || holds(value),
        Type::Tuple(values) | Type::Union(values) => values.iter().any(holds),
        Type::Record { fields, .. } => fields.iter().any(|(_, value)| holds(value)),
        Type::Recursive { body, .. } => holds(body),
        Type::Struct(Some(identity), arguments) | Type::Enum(identity, arguments)
            if arguments.iter().any(|argument| {
                argument.contains_part(&|part| matches!(part, Type::Generic(_)))
            }) =>
        {
            if arguments.iter().any(&mut holds) {
                return true;
            }
            if entered.contains(value_type) {
                return false;
            }
            entered.push(value_type.clone());
            let fields = crate::source::semantic::nominal_field_types(identity, arguments);
            let held = fields.is_none_or(|fields| {
                fields
                    .iter()
                    .any(|field| entry_cannot_establish_in(field, entered))
            });
            entered.pop();
            held
        }
        Type::Struct(_, arguments)
        | Type::Enum(_, arguments)
        | Type::AliasApplication(_, arguments) => arguments.iter().any(holds),
        _ => false,
    }
}

/// Whether a function of signature `actual` serves where one of `expected`
/// is. A typed function whose parameter no check can establish cannot be
/// called through a bare `fn`, so it does not serve where one is expected.
/// The type parameters of the generic function whose signature is `given`
/// that are its own, in the order it declares them: those the functions
/// around it do not fix, and no polymorphic type inside it binds.
pub(in crate::source) fn own_generics(given: &[Type]) -> Vec<usize> {
    let fixed = super::type_parameters_in_scope();
    let found = std::cell::RefCell::new(Vec::new());
    for part in given {
        part.contains_part(&|part| {
            if let Type::Generic(index) = part
                && (fixed..super::POLY_BASE).contains(index)
                && !found.borrow().contains(index)
            {
                found.borrow_mut().push(*index);
            }
            false
        });
    }
    let mut own = found.into_inner();
    own.sort_unstable();
    own
}

fn function_assignable(actual: Option<&[Type]>, expected: Option<&[Type]>) -> bool {
    optional_signature_assignable(actual, expected)
        && !(expected.is_none()
            && actual.is_some_and(|signature| signature.iter().skip(1).any(entry_cannot_establish)))
}
