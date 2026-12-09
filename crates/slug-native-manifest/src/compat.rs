//! Slug/C type compatibility between `foreign` declarations and typed
//! bindings. Hosts run it where they compile a clutch's module source: the
//! desktop loader at activation and static builds before linking.

use std::collections::BTreeSet;

use slug_loader::ForeignDeclaration;

use crate::{Binding, Direction, NativeManifest, NativeType};

/// Checks a module's `foreign` declarations against its typed bindings, by
/// the compatibility table in the typed native manifest bindings record.
/// Returns the bindings whose text result is annotated `str` without `nil`,
/// for which a NULL result must fail.
///
/// # Errors
///
/// Returns a message naming the first uncovered binding, unbound declaration,
/// or incompatible annotation.
pub fn check_foreign_declarations(
    manifest: &NativeManifest,
    module: &str,
    declarations: &[ForeignDeclaration],
) -> Result<Vec<String>, String> {
    let bindings = manifest
        .functions
        .iter()
        .filter(|binding| binding.module == module)
        .collect::<Vec<_>>();
    if let Some(binding) = bindings
        .iter()
        .find(|binding| !declarations.iter().any(|item| item.name == binding.name))
    {
        return Err(format!(
            "native binding `{module}.{}` has no foreign declaration",
            binding.name
        ));
    }
    let mut non_null_text = Vec::new();
    for declaration in declarations {
        let binding = bindings
            .iter()
            .find(|binding| binding.name == declaration.name)
            .ok_or_else(|| {
                format!(
                    "foreign `{module}.{}` has no native binding in the clutch manifest",
                    declaration.name
                )
            })?;
        check_declaration(module, binding, declaration)?;
        if matches!(binding.signature.result, Some(NativeType::Cstr { .. }))
            && declaration.result.as_deref() == Some("str")
        {
            non_null_text.push(declaration.name.clone());
        }
    }
    Ok(non_null_text)
}

fn check_declaration(
    module: &str,
    binding: &Binding,
    declaration: &ForeignDeclaration,
) -> Result<(), String> {
    let name = format!("{module}.{}", declaration.name);
    let arguments = binding
        .signature
        .parameters
        .iter()
        .filter(|parameter| parameter.direction != Direction::Out)
        .collect::<Vec<_>>();
    if declaration.parameters.len() != arguments.len() {
        return Err(format!(
            "foreign `{name}` declares {} parameters, but its native binding takes {}",
            declaration.parameters.len(),
            arguments.len()
        ));
    }
    for (parameter, native) in declaration.parameters.iter().zip(arguments) {
        if parameter.variadic || parameter.has_default {
            return Err(format!(
                "foreign `{name}` parameter `{}` cannot be variadic or have a default",
                parameter.name
            ));
        }
        let expected = argument_annotation(&native.native_type);
        compare(
            &format!("foreign `{name}` parameter `{}`", parameter.name),
            parameter.annotation.as_deref(),
            &[expected.as_str()],
        )?;
    }
    let has_out = binding
        .signature
        .parameters
        .iter()
        .any(|parameter| parameter.direction == Direction::Out);
    if has_out
        && let Some(annotation) = declaration.result.as_deref()
        && let Some(elements) = tuple_elements(annotation)
    {
        return check_tuple_result(&name, binding, annotation, &elements);
    }
    let accepted = if has_out {
        vec!["list".to_owned()]
    } else {
        match &binding.signature.result {
            None => vec!["nil".to_owned()],
            Some(NativeType::Cstr { .. }) => vec!["str".to_owned(), "nil|str".to_owned()],
            Some(NativeType::Handle { resource, .. }) => vec![union(&[resource, "nil"])],
            Some(other) => vec![argument_annotation(other)],
        }
    };
    compare(
        &format!("foreign `{name}` result"),
        declaration.result.as_deref(),
        &accepted.iter().map(String::as_str).collect::<Vec<_>>(),
    )
}

/// The elements of a tuple annotation, `(a,b|c)`, split at its top-level
/// commas; `None` for any other annotation.
fn tuple_elements(annotation: &str) -> Option<Vec<&str>> {
    let inner = annotation.strip_prefix('(')?.strip_suffix(')')?;
    let mut elements = Vec::new();
    let (mut depth, mut start) = (0_i32, 0);
    for (index, character) in inner.char_indices() {
        match character {
            '<' | '(' | '{' => depth += 1,
            '>' | ')' | '}' => depth -= 1,
            ',' if depth == 0 => {
                elements.push(&inner[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    elements.push(&inner[start..]);
    Some(elements)
}

/// Checks a tuple result annotation against a binding with `out` parameters,
/// whose result is a list of its return value, if any, then each `out`. A
/// pointer result, text, bytes, or a handle, is `nil` when NULL, so it may be
/// annotated with or without `|nil`: without it, the result's runtime check
/// fails on a NULL.
fn check_tuple_result(
    name: &str,
    binding: &Binding,
    annotation: &str,
    elements: &[&str],
) -> Result<(), String> {
    let results = binding
        .signature
        .result
        .iter()
        .chain(
            binding
                .signature
                .parameters
                .iter()
                .filter(|parameter| parameter.direction == Direction::Out)
                .map(|parameter| &parameter.native_type),
        )
        .collect::<Vec<_>>();
    let expected = results
        .iter()
        .map(|native| {
            let plain = argument_annotation(native);
            match native {
                NativeType::Str { .. }
                | NativeType::Cstr { .. }
                | NativeType::Bytes { .. }
                | NativeType::Handle { .. } => vec![union(&[&plain, "nil"]), plain],
                _ => vec![plain],
            }
        })
        .collect::<Vec<_>>();
    let needed = format!(
        "({})",
        expected
            .iter()
            .map(|accepted| accepted[0].as_str())
            .collect::<Vec<_>>()
            .join(",")
    );
    if elements.len() != expected.len()
        || !elements.iter().zip(&expected).all(|(element, accepted)| {
            accepted
                .iter()
                .any(|expected| annotation_matches(element, expected))
        })
    {
        return Err(format!(
            "foreign `{name}` result is annotated `{annotation}`, but its native binding needs `list` or `{needed}`"
        ));
    }
    Ok(())
}

fn argument_annotation(native_type: &NativeType) -> String {
    match native_type {
        NativeType::Bool => "bool".into(),
        NativeType::Str { .. } | NativeType::Cstr { .. } => "str".into(),
        NativeType::Bytes { .. } => "bytes".into(),
        NativeType::Producer => "sink".into(),
        NativeType::Handle { resource, .. } => resource.clone(),
        _ => "num".into(),
    }
}

/// The members of a union annotation, split at its top-level `|`s, so that
/// `sink<list<any|nil>>` is one member.
fn union_members(annotation: &str) -> Vec<&str> {
    let mut members = Vec::new();
    let (mut depth, mut start) = (0_i32, 0);
    for (index, character) in annotation.char_indices() {
        match character {
            '<' | '(' | '{' => depth += 1,
            '>' | ')' | '}' => depth -= 1,
            '|' if depth == 0 => {
                members.push(&annotation[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    members.push(&annotation[start..]);
    members
}

/// Spells a union the way the frontend renders it: members sorted.
fn union(members: &[&str]) -> String {
    members
        .iter()
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join("|")
}

fn compare(what: &str, annotation: Option<&str>, accepted: &[&str]) -> Result<(), String> {
    let Some(annotation) = annotation else {
        return Err(format!(
            "{what} must be annotated `{}` for its native binding",
            accepted[0]
        ));
    };
    if accepted
        .iter()
        .any(|expected| annotation_matches(annotation, expected))
    {
        return Ok(());
    }
    Err(format!(
        "{what} is annotated `{annotation}`, but its native binding needs `{}`",
        accepted.join("` or `")
    ))
}

/// Compares union annotations member by member, in any order. A qualified
/// resource member, `module.R`, matches any import-qualified spelling of `R`,
/// such as `alias.R`; the VM checks the exact resource identity at run time.
fn annotation_matches(annotation: &str, expected: &str) -> bool {
    let mut members = union_members(annotation);
    let wanted = union_members(expected);
    if members.len() != wanted.len() {
        return false;
    }
    wanted.iter().all(|wanted| {
        let position = members
            .iter()
            .position(|member| match wanted.rsplit_once('.') {
                Some((_, resource)) => member
                    .rsplit_once('.')
                    .is_some_and(|(_, name)| name == resource),
                // A producer takes a sink of any element type, which it says:
                // what the host sends is checked against it.
                None if *wanted == "sink" => member.starts_with("sink<"),
                None => member == wanted,
            });
        position.map(|index| members.swap_remove(index)).is_some()
    })
}
