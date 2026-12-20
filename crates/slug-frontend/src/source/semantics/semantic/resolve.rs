//! Resolving annotations to types: names, aliases and their applications,
//! and references to structs, resources, and enum cases.

use slug_vm::SourceSpan;

use super::super::ast::TypeAnnotation;
use super::super::environment::Environment;
use super::super::{SourceError, SourceErrorCode};
use super::{ResourceIdentity, SchemaIdentity, Type, substitute};

/// A polymorphic function type, `fn<T>(list<T>):T`, resolved. Its type
/// parameters are numbered after the function's around it while its parts
/// are, then from `POLY_BASE`, past those of the polymorphic types inside it,
/// so that the number depends on the type alone: the same type is equal to
/// itself wherever it is written, and one inside another has its own.
fn resolve_poly(
    declared: &[(String, Option<TypeAnnotation>)],
    parameters: &[TypeAnnotation],
    result: &TypeAnnotation,
    type_parameters: &[String],
    span: &SourceSpan,
) -> Result<Type, SourceError> {
    let names = declared
        .iter()
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    for (index, name) in names.iter().enumerate() {
        // A name that already means a type, and not one a program declares.
        if !matches!(resolve_name(name, &[]), Type::Resource(_)) {
            return Err(SourceError::semantic(
                SourceErrorCode::InvalidTypeArguments,
                format!("a type parameter cannot be named `{name}`, which is a type"),
                span.clone(),
            ));
        }
        if names[..index].contains(name) {
            return Err(SourceError::semantic(
                SourceErrorCode::InvalidTypeArguments,
                format!("type parameter `{name}` is repeated"),
                span.clone(),
            ));
        }
    }
    let scope = type_parameters
        .iter()
        .chain(&names)
        .cloned()
        .collect::<Vec<_>>();
    let signature = std::iter::once(result)
        .chain(parameters)
        .map(|part| resolve_annotation(part, &scope, span))
        .collect::<Result<Vec<_>, _>>()?;
    // A bound mentions no type parameter: its own would make it circular,
    // and the ones around are fixed types, not what a record says it has.
    let bounds = declared
        .iter()
        .map(|(_, bound)| {
            bound
                .as_ref()
                .map(|bound| resolve_annotation(bound, &[], span))
                .transpose()
        })
        .collect::<Result<Vec<_>, _>>()?;
    // One past the highest parameter a polymorphic type inside binds.
    let inside = std::cell::Cell::new(super::POLY_BASE);
    for part in signature.iter().chain(bounds.iter().flatten()) {
        part.contains_part(&|part| {
            if let Type::Poly { first, names, .. } = part {
                inside.set(inside.get().max(first + names.0.len()));
            }
            false
        });
    }
    let first = inside.get();
    let own = (0..names.len())
        .map(|offset| {
            (
                type_parameters.len() + offset,
                Type::Generic(first + offset),
            )
        })
        .collect();
    Ok(Type::Poly {
        first,
        names: super::BinderNames(names.iter().cloned().collect()),
        signature: signature
            .iter()
            .map(|part| super::substitute_known(part, &own))
            .collect(),
        bounds,
    })
}

pub(in super::super) fn resolve_annotation(
    annotation: &TypeAnnotation,
    type_parameters: &[String],
    span: &SourceSpan,
) -> Result<Type, SourceError> {
    super::super::stack::grow(|| match annotation {
        TypeAnnotation::Literal(text) => Ok(Type::Text(text.clone())),
        TypeAnnotation::Number(value) => Ok(Type::Number(*value)),
        TypeAnnotation::Name(name) => Ok(resolve_name(name, type_parameters)),
        TypeAnnotation::Apply { name, arguments } => {
            resolve_application(name, arguments, type_parameters, span)
        }
        TypeAnnotation::Poly {
            names,
            parameters,
            result,
        } => resolve_poly(names, parameters, result, type_parameters, span),
        TypeAnnotation::Tuple(elements) => elements
            .iter()
            .map(|element| resolve_annotation(element, type_parameters, span))
            .collect::<Result<Vec<_>, _>>()
            .map(Type::Tuple),
        TypeAnnotation::Union(members) => members
            .iter()
            .map(|member| resolve_annotation(member, type_parameters, span))
            .collect::<Result<Vec<_>, _>>()
            .map(Type::union),
        TypeAnnotation::Record { fields, closed } => fields
            .iter()
            .map(|(name, annotation)| {
                Ok((
                    name.clone(),
                    resolve_annotation(annotation, type_parameters, span)?,
                ))
            })
            .collect::<Result<Vec<_>, SourceError>>()
            .map(|fields| Type::record_of_kind(fields, false, *closed)),
    })
}

/// Resolves a source annotation for static checking, including lexical schema
/// references carried by `struct<S>`.
pub(in super::super) fn resolve_static_annotation(
    annotation: &TypeAnnotation,
    type_parameters: &[String],
    span: &SourceSpan,
    environment: &Environment,
) -> Result<Type, SourceError> {
    reject_alias_applications(annotation, span, environment)?;
    let resolved = resolve_schema_references(
        resolve_annotation(annotation, type_parameters, span)?,
        span,
        environment,
    )?;
    check_poly_bounds(&resolved, span)?;
    Ok(resolved)
}

/// Each bound in a polymorphic type within `value` is a record type, as a
/// function's type parameter's is.
fn check_poly_bounds(value: &Type, span: &SourceSpan) -> Result<(), SourceError> {
    let bad = std::cell::RefCell::new(None);
    value.contains_part(&|part| {
        if let Type::Poly { bounds, .. } = part
            && let Some(bound) = bounds
                .iter()
                .flatten()
                .find(|bound| !matches!(bound.unfolded(), Type::Record { map: false, .. }))
        {
            *bad.borrow_mut() = Some(bound.clone());
        }
        false
    });
    match bad.into_inner() {
        Some(bound) => Err(SourceError::semantic(
            SourceErrorCode::TypeMismatch,
            format!("a type parameter's bound must be a record type, not {bound}"),
            span.clone(),
        )),
        None => Ok(()),
    }
}

pub(super) fn reject_alias_applications(
    annotation: &TypeAnnotation,
    span: &SourceSpan,
    environment: &Environment,
) -> Result<(), SourceError> {
    super::super::stack::grow(|| {
        match annotation {
            TypeAnnotation::Apply { name, arguments } => {
                if matches!(
                    environment.type_member(name),
                    Some(super::super::environment::TypeMember::Alias(_))
                ) {
                    return Err(SourceError::semantic(
                        SourceErrorCode::InvalidTypeArguments,
                        format!("type alias `{name}` cannot accept type arguments"),
                        span.clone(),
                    ));
                }
                for argument in arguments {
                    reject_alias_applications(argument, span, environment)?;
                }
            }
            TypeAnnotation::Tuple(elements) | TypeAnnotation::Union(elements) => {
                for element in elements {
                    reject_alias_applications(element, span, environment)?;
                }
            }
            TypeAnnotation::Record { fields, .. } => {
                for (_, annotation) in fields {
                    reject_alias_applications(annotation, span, environment)?;
                }
            }
            TypeAnnotation::Poly {
                names,
                parameters,
                result,
            } => {
                for annotation in names
                    .iter()
                    .filter_map(|(_, bound)| bound.as_ref())
                    .chain(parameters)
                    .chain([result.as_ref()])
                {
                    reject_alias_applications(annotation, span, environment)?;
                }
            }
            TypeAnnotation::Name(_) | TypeAnnotation::Literal(_) | TypeAnnotation::Number(_) => {}
        }
        Ok(())
    })
}

/// Resolves only resource names for constraints that must carry their nominal
/// identity into private match metadata. Other constraint forms retain their
/// ordinary annotation resolution behavior.
pub(in super::super) fn resolve_resource_references(
    value_type: Type,
    span: &SourceSpan,
    environment: &Environment,
) -> Result<Type, SourceError> {
    match value_type {
        Type::Resource(identity) if identity.is_unresolved() => {
            if let Some(case) = enum_case_type(&identity.name, environment) {
                return Ok(case);
            }
            match environment.type_member(&identity.name) {
                Some(super::super::environment::TypeMember::Enum { identity, .. }) => {
                    Ok(Type::Enum(identity.clone(), Vec::new()))
                }
                Some(super::super::environment::TypeMember::Alias(value_type)) => {
                    resolve_resource_references(value_type.clone(), span, environment)
                }
                Some(super::super::environment::TypeMember::GenericAlias {
                    parameters, ..
                }) => Err(missing_alias_arguments(&identity.name, *parameters, span)),
                _ => environment
                    .resolve_resource_type(&identity.name, span)
                    .map(Type::Resource),
            }
        }
        Type::Recursive { name, body } => Ok(Type::Recursive {
            name,
            body: std::rc::Rc::new(resolve_resource_references(
                std::rc::Rc::unwrap_or_clone(body),
                span,
                environment,
            )?),
        }),
        Type::AliasApplication(name, arguments) => {
            let arguments = arguments
                .into_iter()
                .map(|argument| resolve_resource_references(argument, span, environment))
                .collect::<Result<Vec<_>, _>>()?;
            resolve_resource_references(
                expand_alias_application(&name, &arguments, span, environment)?,
                span,
                environment,
            )
        }
        Type::Function(signature) => signature
            .map(|types| map_parts(types, resolve_resource_references, span, environment))
            .transpose()
            .map(Type::Function),
        poly @ Type::Poly { .. } => map_poly(poly, resolve_resource_references, span, environment),
        Type::Task(result) => result
            .map(|result| resolve_resource_references(*result, span, environment).map(Box::new))
            .transpose()
            .map(Type::Task),
        Type::Sink(value) => value
            .map(|value| resolve_resource_references(*value, span, environment).map(Box::new))
            .transpose()
            .map(Type::Sink),
        Type::Source(value) => value
            .map(|value| resolve_resource_references(*value, span, environment).map(Box::new))
            .transpose()
            .map(Type::Source),
        Type::Tuple(values) => values
            .into_iter()
            .map(|value| resolve_resource_references(value, span, environment))
            .collect::<Result<Vec<_>, _>>()
            .map(Type::Tuple),
        Type::Record {
            fields,
            map,
            closed,
        } => map_record_fields(fields, (map, closed), |value| {
            resolve_resource_references(value, span, environment)
        }),
        Type::Struct(identity, arguments) => arguments
            .into_iter()
            .map(|argument| resolve_resource_references(argument, span, environment))
            .collect::<Result<Vec<_>, _>>()
            .map(|arguments| Type::Struct(identity, arguments)),
        Type::Enum(identity, arguments) => arguments
            .into_iter()
            .map(|argument| resolve_resource_references(argument, span, environment))
            .collect::<Result<Vec<_>, _>>()
            .map(|arguments| Type::Enum(identity, arguments)),
        Type::List(element) => element
            .map(|element| resolve_resource_references(*element, span, environment).map(Box::new))
            .transpose()
            .map(Type::List),
        Type::Map(entries) => entries
            .map(|(key, value)| {
                Ok::<_, SourceError>((
                    Box::new(resolve_resource_references(*key, span, environment)?),
                    Box::new(resolve_resource_references(*value, span, environment)?),
                ))
            })
            .transpose()
            .map(Type::Map),
        Type::Union(values) => values
            .into_iter()
            .map(|value| resolve_resource_references(value, span, environment))
            .collect::<Result<Vec<_>, _>>()
            .map(Type::union),
        other => Ok(other),
    }
}

/// `struct<name<arguments>>` with `name` looked up as a schema binding.
pub(super) fn resolve_struct_reference(
    name: &str,
    arguments: Vec<Type>,
    span: &SourceSpan,
    environment: &Environment,
) -> Result<Type, SourceError> {
    let arguments = arguments
        .into_iter()
        .map(|argument| resolve_schema_references(argument, span, environment))
        .collect::<Result<Vec<_>, _>>()?;
    // A schema an imported module exports is named through it, as
    // `struct<data.Monster>`.
    let binding = environment
        .lookup(name)
        .or_else(|| {
            let (module, member) = name.split_once('.')?;
            environment
                .lookup(module)
                .filter(|module| module.module_binding)?
                .members
                .get(member)
        })
        .ok_or_else(|| {
            // A module that has no types here has no schemas: say why.
            if let Some((module, _)) = name.split_once('.')
                && let Some(unavailable) = environment
                    .lookup(module)
                    .and_then(|binding| binding.unavailable_module.as_ref())
            {
                let reason = environment.unavailable_import(unavailable).unwrap_or(
                    "it cannot be loaded, it does not compile, or it imports this module",
                );
                return SourceError::semantic(
                    SourceErrorCode::UnknownType,
                    format!(
                        "`{name}` cannot be resolved: module `{unavailable}`, imported as \
                         `{module}`, has no types here, because {reason}"
                    ),
                    span.clone(),
                );
            }
            SourceError::semantic(
                SourceErrorCode::InvalidTypeArguments,
                format!("struct type argument `{name}` must resolve to a schema binding"),
                span.clone(),
            )
        })?;
    binding.schema_identity.clone().map_or_else(
        || {
            Err(SourceError::semantic(
                SourceErrorCode::InvalidTypeArguments,
                format!("struct type argument `{name}` must resolve to a schema binding"),
                span.clone(),
            ))
        },
        |mut resolved| {
            if !arguments.is_empty() && arguments.len() != binding.schema_arity {
                return Err(SourceError::semantic(
                    SourceErrorCode::InvalidTypeArguments,
                    if binding.schema_arity == 0 {
                        format!("schema `{name}` takes no type arguments")
                    } else {
                        format!(
                            "schema `{name}` takes {} type argument(s)",
                            binding.schema_arity
                        )
                    },
                    span.clone(),
                ));
            }
            name.clone_into(&mut resolved.name);
            Ok(Type::Struct(Some(resolved), arguments))
        },
    )
}

pub(in super::super) fn resolve_schema_references(
    value_type: Type,
    span: &SourceSpan,
    environment: &Environment,
) -> Result<Type, SourceError> {
    match value_type {
        Type::Resource(identity) if identity.is_unresolved() => {
            if let Some(case) = enum_case_type(&identity.name, environment) {
                return Ok(case);
            }
            match environment.type_member(&identity.name) {
                Some(super::super::environment::TypeMember::Enum { identity, .. }) => {
                    Ok(Type::Enum(identity.clone(), Vec::new()))
                }
                Some(super::super::environment::TypeMember::Alias(value_type)) => {
                    resolve_schema_references(value_type.clone(), span, environment)
                }
                Some(super::super::environment::TypeMember::GenericAlias {
                    parameters, ..
                }) => Err(missing_alias_arguments(&identity.name, *parameters, span)),
                _ => environment
                    .resolve_resource_type(&identity.name, span)
                    .map(Type::Resource),
            }
        }
        Type::Recursive { name, body } => Ok(Type::Recursive {
            name,
            body: std::rc::Rc::new(resolve_schema_references(
                std::rc::Rc::unwrap_or_clone(body),
                span,
                environment,
            )?),
        }),
        Type::AliasApplication(name, arguments) => {
            let arguments = arguments
                .into_iter()
                .map(|argument| resolve_schema_references(argument, span, environment))
                .collect::<Result<Vec<_>, _>>()?;
            resolve_schema_references(
                expand_alias_application(&name, &arguments, span, environment)?,
                span,
                environment,
            )
        }
        Type::Struct(Some(identity), arguments) if identity.is_unresolved() => {
            resolve_struct_reference(&identity.name, arguments, span, environment)
        }
        Type::List(element) => element
            .map(|element| resolve_schema_references(*element, span, environment).map(Box::new))
            .transpose()
            .map(Type::List),
        Type::Map(entries) => entries
            .map(|(key, value)| {
                Ok::<_, SourceError>((
                    Box::new(resolve_schema_references(*key, span, environment)?),
                    Box::new(resolve_schema_references(*value, span, environment)?),
                ))
            })
            .transpose()
            .map(Type::Map),
        Type::Function(signature) => signature
            .map(|types| map_parts(types, resolve_schema_references, span, environment))
            .transpose()
            .map(Type::Function),
        poly @ Type::Poly { .. } => map_poly(poly, resolve_schema_references, span, environment),
        Type::Task(result) => result
            .map(|result| resolve_schema_references(*result, span, environment).map(Box::new))
            .transpose()
            .map(Type::Task),
        Type::Sink(value) => value
            .map(|value| resolve_schema_references(*value, span, environment).map(Box::new))
            .transpose()
            .map(Type::Sink),
        Type::Source(value) => value
            .map(|value| resolve_schema_references(*value, span, environment).map(Box::new))
            .transpose()
            .map(Type::Source),
        Type::Tuple(values) => values
            .into_iter()
            .map(|value| resolve_schema_references(value, span, environment))
            .collect::<Result<Vec<_>, _>>()
            .map(Type::Tuple),
        Type::Record {
            fields,
            map,
            closed,
        } => map_record_fields(fields, (map, closed), |value| {
            resolve_schema_references(value, span, environment)
        }),
        // A union with nothing to resolve in it is unchanged, and already
        // normalized, as an alias's expanded body often is.
        union @ Type::Union(_) if !union.contains_part(&needs_resolution) => Ok(union),
        Type::Union(values) => values
            .into_iter()
            .map(|value| resolve_schema_references(value, span, environment))
            .collect::<Result<Vec<_>, _>>()
            .map(Type::union),
        other => Ok(other),
    }
}

/// Whether `part` is a reference `resolve_schema_references` resolves.
pub(super) fn needs_resolution(part: &Type) -> bool {
    match part {
        Type::Resource(identity) | Type::Struct(Some(identity), _) => identity.is_unresolved(),
        Type::AliasApplication(..) => true,
        _ => false,
    }
}

/// A record type of `fields`, each with its type resolved by `resolve`.
pub(super) fn map_record_fields(
    fields: std::rc::Rc<Vec<(String, Type)>>,
    (map, closed): (bool, bool),
    resolve: impl Fn(Type) -> Result<Type, SourceError>,
) -> Result<Type, SourceError> {
    std::rc::Rc::unwrap_or_clone(fields)
        .into_iter()
        .map(|(name, value)| Ok((name, resolve(value)?)))
        .collect::<Result<Vec<_>, _>>()
        .map(|fields| Type::Record {
            fields: fields.into(),
            map,
            closed,
        })
}

/// What a channel's type is, for an annotation that names `chan`, which
/// makes a channel and is not a type.
pub(crate) const CHAN_IS_NOT_A_TYPE: &str = "`chan` makes a channel and is not a type: a channel's ends are `sink<T>`, which values are sent into, and `source<T>`, which they are received from, as `val [sink, source] = chan<T>(capacity)` gives";

pub(super) fn resolve_name(name: &str, type_parameters: &[String]) -> Type {
    // A bare collection holds values of any type, which are narrowed before
    // use.
    match name {
        "list" => return Type::List(Some(Box::new(Type::universal()))),
        "map" => {
            return Type::Map(Some((Box::new(Type::Any), Box::new(Type::universal()))));
        }
        "task" => return Type::Task(Some(Box::new(Type::universal()))),
        // A bare source gives values of any type; a bare sink takes none.
        "source" => return Type::Source(Some(Box::new(Type::universal()))),
        "sink" => return Type::Sink(None),
        _ => {}
    }
    // The last of that name: a literal's own type parameter shadows one of
    // the function it is written in.
    if let Some(index) = type_parameters
        .iter()
        .rposition(|parameter| parameter == name)
    {
        return Type::Generic(index);
    }
    match name {
        "any" => Type::Any,
        "nil" => Type::Nil,
        // What has no value: the result of a function that never returns,
        // as one that always throws.
        "never" => Type::Never,
        "bool" => Type::Bool,
        "num" => Type::Num,
        "str" => Type::Str,
        "bytes" => Type::Bytes,
        "fn" => Type::Function(None),
        "schema" => Type::Schema,
        "struct" => Type::Struct(None, Vec::new()),
        _ => Type::Resource(ResourceIdentity::unresolved(name)),
    }
}

pub(super) fn resolve_application(
    name: &str,
    arguments: &[TypeAnnotation],
    type_parameters: &[String],
    span: &SourceSpan,
) -> Result<Type, SourceError> {
    super::super::stack::grow(|| {
        if name == "struct" {
            if arguments.len() != 1 {
                return Err(wrong_type_arity(name, "1", span));
            }
            // `struct<S>`, or `struct<S<T, ...>>` for a generic schema.
            let (name, schema_arguments) = match &arguments[0] {
                TypeAnnotation::Name(name) => (name, Vec::new()),
                TypeAnnotation::Apply { name, arguments } => (
                    name,
                    arguments
                        .iter()
                        .map(|argument| resolve_annotation(argument, type_parameters, span))
                        .collect::<Result<Vec<_>, _>>()?,
                ),
                _ => {
                    return Err(SourceError::semantic(
                        SourceErrorCode::InvalidTypeArguments,
                        "struct type argument must be a schema name",
                        span.clone(),
                    ));
                }
            };
            return Ok(Type::Struct(
                Some(SchemaIdentity::unresolved(name)),
                schema_arguments,
            ));
        }
        let resolved = arguments
            .iter()
            .map(|argument| resolve_annotation(argument, type_parameters, span))
            .collect::<Result<Vec<_>, _>>()?;
        match (name, resolved.as_slice()) {
            ("list", [element]) => Ok(Type::List(Some(Box::new(element.clone())))),
            ("map", [key, value]) => Ok(Type::Map(Some((
                Box::new(key.clone()),
                Box::new(value.clone()),
            )))),
            ("fn", [_, ..]) => Ok(Type::Function(Some(resolved))),
            ("task", [result]) => Ok(Type::Task(Some(Box::new(result.clone())))),
            ("sink", [value]) => Ok(Type::Sink(Some(Box::new(value.clone())))),
            ("source", [value]) => Ok(Type::Source(Some(Box::new(value.clone())))),
            ("list" | "task" | "sink" | "source", _) => Err(wrong_type_arity(name, "1", span)),
            ("map", _) => Err(wrong_type_arity(name, "2", span)),
            ("fn", _) => Err(wrong_type_arity(name, "at least 1", span)),
            ("schema" | "never", _) => Err(wrong_type_arity(name, "0", span)),
            // A generic alias, looked up when the annotation is resolved.
            _ => Ok(Type::AliasApplication(name.into(), resolved)),
        }
    })
}

/// The type a use of generic alias `name` with `arguments` stands for: its
/// body with each parameter filled in.
pub(super) fn expand_alias_application(
    name: &str,
    arguments: &[Type],
    span: &SourceSpan,
    environment: &Environment,
) -> Result<Type, SourceError> {
    match environment.type_member(name) {
        Some(super::super::environment::TypeMember::GenericAlias { parameters, body }) => {
            if arguments.len() != *parameters {
                return Err(SourceError::semantic(
                    SourceErrorCode::InvalidTypeArguments,
                    format!(
                        "type alias `{name}` takes {parameters} type argument(s), got {}",
                        arguments.len()
                    ),
                    span.clone(),
                ));
            }
            let substitutions = arguments.iter().cloned().enumerate().collect();
            Ok(substitute(body, &substitutions))
        }
        Some(super::super::environment::TypeMember::Alias(_)) => Err(SourceError::semantic(
            SourceErrorCode::InvalidTypeArguments,
            format!("type alias `{name}` cannot accept type arguments"),
            span.clone(),
        )),
        Some(super::super::environment::TypeMember::Enum {
            identity, arity, ..
        }) => {
            if arguments.len() != *arity {
                return Err(SourceError::semantic(
                    SourceErrorCode::InvalidTypeArguments,
                    if *arity == 0 {
                        format!("enum `{name}` takes no type arguments")
                    } else {
                        format!("enum `{name}` takes {arity} type argument(s)")
                    },
                    span.clone(),
                ));
            }
            let mut identity = identity.clone();
            name.clone_into(&mut identity.name);
            Ok(Type::Enum(identity, arguments.to_vec()))
        }
        _ => Err(SourceError::semantic(
            SourceErrorCode::UnknownType,
            if name == "chan" {
                CHAN_IS_NOT_A_TYPE.to_string()
            } else {
                format!("unknown type constructor `{name}`")
            },
            span.clone(),
        )),
    }
}

/// The type `Result.Ok` names: the structs of an enum's payload case.
pub(super) fn enum_case_type(name: &str, environment: &Environment) -> Option<Type> {
    let (enum_name, case) = name.rsplit_once('.')?;
    let Some(super::super::environment::TypeMember::Enum {
        identity, payloads, ..
    }) = environment.type_member(enum_name)
    else {
        return None;
    };
    if !payloads.iter().any(|payload| payload == case) {
        return None;
    }
    let mut schema = identity.enum_case(case);
    name.clone_into(&mut schema.name);
    Some(Type::Struct(Some(schema), Vec::new()))
}

/// The error for a generic alias named without its type arguments.
pub(super) fn missing_alias_arguments(
    name: &str,
    parameters: usize,
    span: &SourceSpan,
) -> SourceError {
    SourceError::semantic(
        SourceErrorCode::InvalidTypeArguments,
        format!("type alias `{name}` needs {parameters} type argument(s)"),
        span.clone(),
    )
}

pub(super) fn wrong_type_arity(name: &str, expected: &str, span: &SourceSpan) -> SourceError {
    SourceError::semantic(
        SourceErrorCode::InvalidTypeArguments,
        format!("type `{name}` expects {expected} argument(s)"),
        span.clone(),
    )
}

/// A polymorphic type with `resolve` applied to its parts and bounds.
fn map_poly(
    poly: Type,
    resolve: fn(Type, &SourceSpan, &Environment) -> Result<Type, SourceError>,
    span: &SourceSpan,
    environment: &Environment,
) -> Result<Type, SourceError> {
    let Type::Poly {
        first,
        names,
        signature,
        bounds,
    } = poly
    else {
        return Ok(poly);
    };
    let signature = map_parts(signature, resolve, span, environment)?;
    let bounds = map_bounds(bounds, resolve, span, environment)?;
    Ok(Type::poly(first, names, signature, bounds))
}

/// `bounds` with `resolve` applied to each that is there.
fn map_bounds(
    bounds: Vec<Option<Type>>,
    resolve: fn(Type, &SourceSpan, &Environment) -> Result<Type, SourceError>,
    span: &SourceSpan,
    environment: &Environment,
) -> Result<Vec<Option<Type>>, SourceError> {
    bounds
        .into_iter()
        .map(|bound| {
            bound
                .map(|bound| resolve(bound, span, environment))
                .transpose()
        })
        .collect()
}

fn map_parts(
    parts: Vec<Type>,
    resolve: fn(Type, &SourceSpan, &Environment) -> Result<Type, SourceError>,
    span: &SourceSpan,
    environment: &Environment,
) -> Result<Vec<Type>, SourceError> {
    parts
        .into_iter()
        .map(|value| resolve(value, span, environment))
        .collect()
}
