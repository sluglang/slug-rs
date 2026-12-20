//! Writing types as source spells them, for diagnostics and hovers.

use std::fmt;

use super::{TYPE_PARAMETER_NAMES, Type};

std::thread_local! {
    /// The type parameters of the polymorphic function types being written,
    /// by index and name, innermost last.
    static POLY_NAMES: std::cell::RefCell<Vec<(usize, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

impl fmt::Display for Type {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Never => formatter.write_str("never"),
            Self::Unknown => formatter.write_str("unknown"),
            Self::Any => formatter.write_str("any"),
            Self::Nil => formatter.write_str("nil"),
            Self::Bool => formatter.write_str("bool"),
            Self::Num => formatter.write_str("num"),
            Self::Str => formatter.write_str("str"),
            Self::Text(text) => write!(formatter, "{text:?}"),
            Self::Number(value) => write!(formatter, "{value}"),
            Self::Bytes => formatter.write_str("bytes"),
            Self::Resource(identity) => formatter.write_str(&identity.name),
            Self::Enum(identity, arguments) => {
                write_type_arguments(formatter, &identity.name, arguments)
            }
            Self::List(argument) => display_application(formatter, "list", argument.as_deref()),
            Self::Map(arguments) => {
                if let Some((key, value)) = arguments {
                    write!(formatter, "map<{key}, {value}>")
                } else {
                    formatter.write_str("map")
                }
            }
            // `fn(params):result`; the signature lists the result first.
            Self::Function(signature) => {
                if let Some([result, parameters @ ..]) = signature.as_deref() {
                    write!(
                        formatter,
                        "fn({}):{result}",
                        parameters
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                } else {
                    formatter.write_str("fn")
                }
            }
            Self::Poly {
                first,
                names,
                signature,
                bounds,
            } => write_poly(formatter, *first, names, signature, bounds),
            Self::Task(argument) => display_application(formatter, "task", argument.as_deref()),
            Self::Sink(argument) => display_application(formatter, "sink", argument.as_deref()),
            Self::Source(argument) => display_application(formatter, "source", argument.as_deref()),
            Self::Schema => formatter.write_str("schema"),
            // A payload case's structs are its enum's values, so they are
            // shown as the case: `Result.Ok<num, str>`.
            Self::Struct(Some(name), arguments) if name.case_enum().is_some() => {
                write_type_arguments(formatter, &name.name, arguments)
            }
            Self::Struct(Some(name), arguments) => {
                formatter.write_str("struct<")?;
                write_type_arguments(formatter, &name.name, arguments)?;
                formatter.write_str(">")
            }
            Self::Struct(None, _) => formatter.write_str("struct"),
            Self::Tuple(elements) => write!(
                formatter,
                "[{}]",
                elements
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            // A map literal's type and a closed record type list every key,
            // and print as the exact map pattern does.
            Self::Record { fields, .. } => {
                let fields = fields
                    .iter()
                    .map(|(name, value)| format!("{}: {value}", record_field_name(name)))
                    .collect::<Vec<_>>()
                    .join(", ");
                if self.is_exact_record() {
                    write!(formatter, "{{| {fields} |}}")
                } else {
                    write!(formatter, "{{{fields}}}")
                }
            }
            Self::Generic(index) => write_generic(formatter, *index),
            Self::Recursive { name, .. } | Self::RecursionVar(name) => formatter.write_str(name),
            Self::AliasApplication(name, arguments) => write!(
                formatter,
                "{name}<{}>",
                arguments
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::Union(members) => write_union(formatter, members),
        }
    }
}

/// A record field's name as source writes it: bare when it is a name, quoted
/// otherwise.
pub(super) fn record_field_name(name: &str) -> String {
    let mut characters = name.chars();
    let bare = characters
        .next()
        .is_some_and(|first| first.is_alphabetic() || first == '_')
        && characters.all(|character| character.is_alphanumeric() || character == '_');
    if bare {
        name.to_owned()
    } else {
        format!("{name:?}")
    }
}

/// `name`, with its type arguments in angle brackets when it has any.
pub(super) fn write_type_arguments(
    formatter: &mut fmt::Formatter<'_>,
    name: &str,
    arguments: &[Type],
) -> fmt::Result {
    formatter.write_str(name)?;
    if arguments.is_empty() {
        return Ok(());
    }
    write!(
        formatter,
        "<{}>",
        arguments
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    )
}

pub(super) fn display_application(
    formatter: &mut fmt::Formatter<'_>,
    name: &str,
    argument: Option<&Type>,
) -> fmt::Result {
    if let Some(argument) = argument {
        write!(formatter, "{name}<{argument}>")
    } else {
        formatter.write_str(name)
    }
}

/// A union's members joined by `|`. A function type's result takes the rest
/// of a union, so one that is not last is grouped.
fn write_union(formatter: &mut fmt::Formatter<'_>, members: &[Type]) -> fmt::Result {
    let last = members.len().saturating_sub(1);
    let shown = members
        .iter()
        .enumerate()
        .map(|(index, member)| {
            if index < last && matches!(member, Type::Function(Some(_)) | Type::Poly { .. }) {
                format!("({member})")
            } else {
                member.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("|");
    write!(formatter, "{shown}")
}

/// `fn<T>(list<T>):T`: the type parameters, then the parameters and the
/// result, as a function literal is written.
fn write_poly(
    formatter: &mut fmt::Formatter<'_>,
    first: usize,
    names: &super::BinderNames,
    signature: &[Type],
    bounds: &[Option<Type>],
) -> fmt::Result {
    let depth = POLY_NAMES.with(|stack| {
        let mut stack = stack.borrow_mut();
        let depth = stack.len();
        stack.extend(
            names
                .0
                .iter()
                .enumerate()
                .map(|(offset, name)| (first + offset, name.clone())),
        );
        depth
    });
    let written = if let [result, parameters @ ..] = signature {
        write!(
            formatter,
            "fn<{}>({}):{result}",
            names
                .0
                .iter()
                .enumerate()
                .map(|(index, name)| match bounds.get(index) {
                    Some(Some(bound)) => format!("{name}:{bound}"),
                    _ => name.clone(),
                })
                .collect::<Vec<_>>()
                .join(", "),
            parameters
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )
    } else {
        formatter.write_str("fn")
    };
    POLY_NAMES.with(|stack| stack.borrow_mut().truncate(depth));
    written
}

/// A type parameter by the name it was written with: a polymorphic type's
/// own, or one in scope, or `T` and its index where neither is known.
fn write_generic(formatter: &mut fmt::Formatter<'_>, index: usize) -> fmt::Result {
    let polymorphic = POLY_NAMES.with(|stack| {
        stack
            .borrow()
            .iter()
            .rev()
            .find(|(bound, _)| *bound == index)
            .map(|(_, name)| name.clone())
    });
    if let Some(name) = polymorphic {
        return formatter.write_str(&name);
    }
    TYPE_PARAMETER_NAMES.with(|names| match names.borrow().get(index) {
        Some(name) => formatter.write_str(name),
        None => write!(formatter, "T{index}"),
    })
}
