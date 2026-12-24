//! Type aliases: resolving a module's aliases, and expanding recursive ones.

use crate::fxhash::{HashMap, HashSet};

use slug_vm::SourceSpan;

use crate::source::{
    SourceError, SourceErrorCode,
    ast::{Expr, ExprKind, TypeAnnotation},
    environment::Environment,
    semantic::{Type, resolve_annotation, resolve_resource_references},
};

pub(super) fn resolve_type_aliases(
    expressions: &[Expr],
    environment: &mut Environment,
    resource_names: &HashSet<String>,
    enum_names: &HashSet<String>,
) -> Result<(), SourceError> {
    let mut aliases = HashMap::default();
    for expression in expressions {
        let ExprKind::TypeAlias {
            name,
            parameters,
            annotation,
            ..
        } = &expression.kind
        else {
            continue;
        };
        if aliases
            .insert(
                name.clone(),
                (annotation, parameters.as_slice(), expression.span.clone()),
            )
            .is_some()
        {
            return Err(SourceError::semantic(
                SourceErrorCode::DuplicateName,
                format!("duplicate type `{name}`"),
                expression.span.clone(),
            )
            .with_extent(expression));
        }
    }
    for (name, (_, _, span)) in &aliases {
        if resource_names.contains(name) || enum_names.contains(name) {
            return Err(SourceError::semantic(
                SourceErrorCode::DuplicateName,
                format!("duplicate type `{name}`"),
                span.clone(),
            ));
        }
    }
    for expression in expressions {
        let ExprKind::TypeAlias { name, .. } = &expression.kind else {
            continue;
        };
        resolve_type_alias(name, &aliases, environment)?;
    }
    Ok(())
}

/// Each alias declared in a module: its annotation, its type parameters, and
/// where it is declared.
pub(super) type AliasDeclarations<'a> =
    HashMap<String, (&'a TypeAnnotation, &'a [String], SourceSpan)>;

/// Declares alias `name`, expanding the module's aliases in its body. A
/// generic alias's parameters resolve to `Type::Generic`, which each use
/// fills in.
pub(super) fn resolve_type_alias(
    name: &str,
    aliases: &AliasDeclarations<'_>,
    environment: &mut Environment,
) -> Result<(), SourceError> {
    let (_, parameters, span) = &aliases[name];
    let own = (0..parameters.len()).map(Type::Generic).collect::<Vec<_>>();
    let expanded = expand_alias(name, &own, aliases, environment, &mut Vec::new(), false)?;
    // Schema bindings are value declarations, so `struct<S>` keeps its
    // unresolved schema reference until the alias is used after `S` exists.
    // Resource and enum identities, by contrast, belong to the type namespace
    // and are available while aliases are collected.
    let value_type = resolve_resource_references(expanded, span, environment)?;
    let member = if parameters.is_empty() {
        crate::source::environment::TypeMember::Alias(value_type)
    } else {
        crate::source::environment::TypeMember::GenericAlias {
            parameters: parameters.len(),
            body: value_type,
        }
    };
    environment.declare_type(name.into(), member);
    Ok(())
}

/// An alias on the path of aliases being expanded: the arguments it was
/// given, and whether its body refers back to it.
pub(super) struct AliasExpansion {
    pub(super) name: String,
    pub(super) arguments: Vec<Type>,
    pub(super) recursive: bool,
    /// Whether the reference that began this expansion was inside a type
    /// that guards recursion, so a cycle through it is contractive.
    pub(super) entered_guarded: bool,
}

/// Alias `name` of this module with `arguments`, its body expanded. A
/// reference back to an alias on `path` is its recursion variable, and the
/// alias it names becomes a recursive type.
pub(super) fn expand_alias(
    name: &str,
    arguments: &[Type],
    aliases: &AliasDeclarations<'_>,
    environment: &Environment,
    path: &mut Vec<AliasExpansion>,
    entered_guarded: bool,
) -> Result<Type, SourceError> {
    crate::source::stack::grow(|| {
        let (annotation, parameters, span) = &aliases[name];
        if arguments.len() != parameters.len() {
            let message = if parameters.is_empty() {
                format!("type alias `{name}` cannot accept type arguments")
            } else if arguments.is_empty() {
                format!(
                    "type alias `{name}` needs {} type argument(s)",
                    parameters.len()
                )
            } else {
                format!(
                    "type alias `{name}` takes {} type argument(s), got {}",
                    parameters.len(),
                    arguments.len()
                )
            };
            return Err(SourceError::semantic(
                SourceErrorCode::InvalidTypeArguments,
                message,
                span.clone(),
            ));
        }
        let body = resolve_annotation(annotation, parameters, span)?;
        let substitutions = arguments.iter().cloned().enumerate().collect();
        let body = crate::source::semantic::substitute(&body, &substitutions);
        path.push(AliasExpansion {
            name: name.into(),
            arguments: arguments.to_vec(),
            recursive: false,
            entered_guarded,
        });
        let expanded = expand_alias_body(body, aliases, environment, path, false, span);
        let expansion = path.pop().expect("this alias's expansion was pushed");
        let expanded = expanded?;
        Ok(if expansion.recursive {
            Type::Recursive {
                name: name.into(),
                body: std::rc::Rc::new(expanded),
            }
        } else {
            expanded
        })
    })
}

/// A polymorphic type with the module's aliases in its parts and bounds
/// expanded.
fn expand_poly(
    poly: Type,
    aliases: &AliasDeclarations<'_>,
    environment: &Environment,
    path: &mut Vec<AliasExpansion>,
    span: &SourceSpan,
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
    let mut inside = |value: Type| expand_alias_body(value, aliases, environment, path, true, span);
    let signature = signature
        .into_iter()
        .map(&mut inside)
        .collect::<Result<Vec<_>, _>>()?;
    let bounds = bounds
        .into_iter()
        .map(|bound| bound.map(&mut inside).transpose())
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Type::poly(first, names, signature, bounds))
}

/// `value` with the module's aliases in it expanded. `guarded` says whether
/// it lies inside a type constructor, where a reference back to an alias on
/// the path may be.
pub(super) fn expand_alias_body(
    value: Type,
    aliases: &AliasDeclarations<'_>,
    environment: &Environment,
    path: &mut Vec<AliasExpansion>,
    guarded: bool,
    span: &SourceSpan,
) -> Result<Type, SourceError> {
    crate::source::stack::grow(|| {
        let inside = |value: Type, path: &mut Vec<AliasExpansion>| {
            expand_alias_body(value, aliases, environment, path, true, span)
        };
        let inside_all = |values: Vec<Type>, path: &mut Vec<AliasExpansion>| {
            values
                .into_iter()
                .map(|value| inside(value, path))
                .collect::<Result<Vec<_>, _>>()
        };
        Ok(match value {
            Type::Resource(identity)
                if identity.is_unresolved() && aliases.contains_key(&identity.name) =>
            {
                alias_reference(
                    &identity.name,
                    &[],
                    aliases,
                    environment,
                    path,
                    guarded,
                    span,
                )?
            }
            Type::AliasApplication(name, arguments) if aliases.contains_key(&name) => {
                alias_reference(&name, &arguments, aliases, environment, path, guarded, span)?
            }
            // An imported generic alias, expanded here so that where its
            // parameters appear decides whether a reference in an argument
            // is inside a constructor.
            Type::AliasApplication(name, arguments) => match environment.type_member(&name) {
                Some(crate::source::environment::TypeMember::GenericAlias { parameters, body })
                    if *parameters == arguments.len() =>
                {
                    let substitutions = arguments.into_iter().enumerate().collect();
                    expand_alias_body(
                        crate::source::semantic::substitute(body, &substitutions),
                        aliases,
                        environment,
                        path,
                        guarded,
                        span,
                    )?
                }
                _ => Type::AliasApplication(name, arguments),
            },
            Type::List(element) => Type::List(
                element
                    .map(|element| inside(*element, path).map(Box::new))
                    .transpose()?,
            ),
            Type::Map(entries) => Type::Map(
                entries
                    .map(|(key, value)| {
                        Ok::<_, SourceError>((
                            Box::new(inside(*key, path)?),
                            Box::new(inside(*value, path)?),
                        ))
                    })
                    .transpose()?,
            ),
            Type::Function(signature) => {
                Type::Function(signature.map(|types| inside_all(types, path)).transpose()?)
            }
            poly @ Type::Poly { .. } => expand_poly(poly, aliases, environment, path, span)?,
            Type::Task(result) => Type::Task(
                result
                    .map(|result| inside(*result, path).map(Box::new))
                    .transpose()?,
            ),
            Type::Sink(value) => {
                Type::Sink(value.map(|v| inside(*v, path).map(Box::new)).transpose()?)
            }
            Type::Source(value) => {
                Type::Source(value.map(|v| inside(*v, path).map(Box::new)).transpose()?)
            }
            Type::Tuple(elements) => Type::Tuple(inside_all(elements, path)?),
            Type::Record {
                fields,
                map,
                closed,
            } => Type::record_of_kind(
                std::rc::Rc::unwrap_or_clone(fields)
                    .into_iter()
                    .map(|(name, value)| Ok::<_, SourceError>((name, inside(value, path)?)))
                    .collect::<Result<Vec<_>, _>>()?,
                map,
                closed,
            ),
            Type::Struct(identity, arguments) => {
                Type::Struct(identity, inside_all(arguments, path)?)
            }
            Type::Union(members) => Type::union(
                members
                    .into_iter()
                    .map(|member| {
                        expand_alias_body(member, aliases, environment, path, guarded, span)
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            other => other,
        })
    })
}

/// A use of the module's alias `name` with `arguments` inside an alias body:
/// a recursion variable when `name` is being expanded already, which must be
/// contractive and regular, and otherwise its expansion.
pub(super) fn alias_reference(
    name: &str,
    arguments: &[Type],
    aliases: &AliasDeclarations<'_>,
    environment: &Environment,
    path: &mut Vec<AliasExpansion>,
    guarded: bool,
    span: &SourceSpan,
) -> Result<Type, SourceError> {
    let Some(index) = path.iter().position(|expansion| expansion.name == name) else {
        return expand_alias(name, arguments, aliases, environment, path, guarded);
    };
    // The cycle back to `name` is contractive when any reference on it is
    // guarded: `type Stmt = Block|...` with `type Block = {body: list<Stmt>}`
    // passes through a list, though `Stmt` names `Block` directly.
    if !guarded
        && !path[index + 1..]
            .iter()
            .any(|expansion| expansion.entered_guarded)
    {
        let mut chain = path[index..]
            .iter()
            .map(|expansion| expansion.name.clone())
            .collect::<Vec<_>>();
        chain.push(name.into());
        return Err(SourceError::semantic(
            SourceErrorCode::RecursiveTypeAlias,
            format!(
                "recursive type alias: {}; a reference back to an alias must be inside \
                 `list`, `map`, `task`, `chan`, a tuple, or a function type",
                chain.join(" -> ")
            ),
            span.clone(),
        ));
    }
    if path[index].arguments != arguments {
        return Err(SourceError::semantic(
            SourceErrorCode::RecursiveTypeAlias,
            format!(
                "recursive type alias `{name}` must refer to itself with the same type \
                 arguments it was given"
            ),
            span.clone(),
        ));
    }
    path[index].recursive = true;
    Ok(Type::RecursionVar(name.into()))
}
