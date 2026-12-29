//! Interface imports: `import<I>(name, ...)`, whose modules' exports must
//! conform to the record type `I`. With every name written out the checker
//! checks them here; with a computed name the host checks them when the
//! import runs, by the same rule ([`interface_mismatch`]).

use slug_vm::{SourceSpan, Value};

use super::check_expression;
use super::generics::{first_generic_parameter, fitted_function_type};
use super::module::imported_modules;
use super::require;
use crate::source::{
    SourceError, SourceErrorCode,
    ast::{CallArgument, Expr, ExprKind, TypeAnnotation},
    environment::{
        Environment, ImportSnapshots, ModuleSnapshot, SemanticBinding, SessionSnapshot, Unavailable,
    },
    semantic::{Type, resolve_static_annotation},
};

/// The type arguments of `callee` when it is the builtin `import` given
/// them, as in `import<Plugin>(name)`.
pub(super) fn interface_import_arguments<'a>(
    callee: &'a Expr,
    environment: &Environment,
) -> Option<&'a [TypeAnnotation]> {
    let ExprKind::TypeApply { callee, arguments } = &callee.kind else {
        return None;
    };
    (matches!(&callee.kind, ExprKind::Name(name) if name == "import")
        && environment
            .lookup("import")
            .is_none_or(|binding| binding.implicit))
    .then_some(arguments.as_slice())
}

/// Whether every module name `arguments` gives is a string literal.
pub(super) fn names_written_out(arguments: &[CallArgument]) -> bool {
    arguments.iter().all(|argument| {
        matches!(
            argument,
            CallArgument::Positional(Expr {
                kind: ExprKind::Value(Value::Str(_)),
                ..
            })
        )
    })
}

/// Checks `import<I>(arguments)`: `I` a record type with no type
/// parameters, every argument a `str`, and, when every name is written
/// out, the modules' exports conforming to `I`. Its value is an `I`.
pub(super) fn check_interface_import(
    type_arguments: &[TypeAnnotation],
    arguments: &[CallArgument],
    expression: &Expr,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    let invalid = |message: &str| {
        SourceError::semantic(
            SourceErrorCode::InvalidTypeArguments,
            message,
            expression.span.clone(),
        )
        .with_extent(expression)
    };
    let [annotation] = type_arguments else {
        return Err(invalid(
            "`import` takes one type argument: a record type of the exports it uses, as `import<{map: fn(list<num>, fn(num):num):list<num>}>(name)`",
        ));
    };
    let interface =
        resolve_static_annotation(annotation, type_parameters, &expression.span, environment)?
            .unfolded();
    if !matches!(interface, Type::Record { .. }) {
        return Err(invalid(&format!(
            "`import`'s type argument is the record type of the exports it uses, as `{{map: fn(list<num>):list<num>}}`, not {}",
            interface.diagnostic_display()
        )));
    }
    if first_generic_parameter(&interface).is_some() {
        return Err(invalid(
            "`import`'s type argument names no type parameter: the import is checked when it runs, where type parameters are not known",
        ));
    }
    for argument in arguments {
        let CallArgument::Positional(value) = argument else {
            return Err(SourceError::semantic(
                SourceErrorCode::InvalidImport,
                "`import` takes its module names positionally",
                expression.span.clone(),
            )
            .with_extent(expression));
        };
        let name = check_expression(value, environment, type_parameters)?;
        require(&Type::Str, &name, &value.span)?;
    }
    let written_out = names_written_out(arguments);
    if written_out
        && let Some(module) = imported_modules(arguments, environment)
        && let Some(mismatch) =
            interface_mismatch(&interface, &module, &expression.span, environment)
    {
        let names = arguments
            .iter()
            .filter_map(|argument| match argument {
                CallArgument::Positional(Expr {
                    kind: ExprKind::Value(Value::Str(name)),
                    ..
                }) => Some(format!("`{name}`")),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(", ");
        return Err(SourceError::semantic(
            SourceErrorCode::TypeMismatch,
            format!("{mismatch} of {names}"),
            expression.span.clone(),
        )
        .with_extent(expression));
    }
    environment.record_interface_import(expression.span.clone(), interface.clone(), written_out);
    Ok(interface)
}

/// Why `module`, the merged exports of an import's modules, does not
/// conform to `interface`, a record type, or `None` when it does. Each field
/// must be an export whose type conforms to the field's; a declared function
/// conforms through its signatures.
pub(in crate::source) fn interface_mismatch(
    interface: &Type,
    module: &SemanticBinding,
    span: &SourceSpan,
    environment: &Environment,
) -> Option<String> {
    let Type::Record { fields, .. } = interface.unfolded() else {
        return Some(format!(
            "expected a record type of exports, got {}",
            interface.diagnostic_display()
        ));
    };
    fields.iter().find_map(|(name, expected)| {
        let Some(member) = module.members.get(name) else {
            return Some(format!(
                "expected {}, got no such export: the export `{name}`",
                expected.diagnostic_display()
            ));
        };
        let conforms = member.value_type.is_assignable_to(expected)
            || fitted_function_type(&member.callables, expected, span, environment).is_some();
        (!conforms).then(|| {
            format!(
                "expected {}, got {}: the export `{name}`",
                expected.diagnostic_display(),
                member.value_type.diagnostic_display()
            )
        })
    })
}

/// Why the modules `modules`, by the names they were imported by, do not
/// conform to `interface`, or `None` when they do: the check of an
/// interface import with computed names, made when it runs.
pub(in crate::source) fn modules_interface_mismatch(
    interface: &Type,
    modules: Vec<(String, ModuleSnapshot)>,
) -> Option<String> {
    let span = SourceSpan::new("<interface import>", 0, 0);
    let arguments = modules
        .iter()
        .map(|(name, _)| {
            CallArgument::Positional(Expr::new(
                ExprKind::Value(Value::string(name.clone())),
                span.clone(),
                slug_vm::SourcePosition { line: 0, column: 0 },
            ))
        })
        .collect::<Vec<_>>();
    let names = modules.iter().map(|(name, _)| name.clone()).collect();
    let mut snapshots = modules
        .into_iter()
        .collect::<std::collections::HashMap<_, _>>();
    let imports = ImportSnapshots::resolve(names, false, |name| {
        snapshots
            .remove(name)
            .ok_or_else(|| Unavailable::CannotLoad(format!("`{name}` was not loaded")))
    });
    let environment = Environment::with_imports_and_session(imports, &SessionSnapshot::default());
    let Some(module) = imported_modules(&arguments, &environment) else {
        return Some("the import's modules have no types".into());
    };
    interface_mismatch(interface, &module, &span, &environment)
}
