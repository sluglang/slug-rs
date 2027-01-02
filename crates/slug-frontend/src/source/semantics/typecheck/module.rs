//! Checking a module as a whole: the order its declarations are checked
//! in, its imports, the functions and values it predeclares, and what it
//! exports.

use std::collections::{HashMap, HashSet};

use slug_vm::Value;

use super::aliases::resolve_type_aliases;
use super::declarations::{
    declare_enum, declare_enum_payloads, declare_vm_builtins, expression_binding, register_schema,
};
use super::functions::{function_type, resolve_type_bounds};
use super::nil_starts::infer_nil_starts;
use super::patterns::pattern_binding_names;
use super::{ImportScan, check_expression, check_expression_with_flow};
use crate::source::{
    SourceError, SourceErrorCode,
    ast::{CallArgument, Expr, ExprKind, Pattern},
    environment::{
        Environment, ImportSnapshots, ModuleSnapshot, Selection, SemanticAnalysis, SemanticBinding,
        SessionSnapshot, TypeMember,
    },
    semantic::{ResourceIdentity, Type, resolve_static_annotation},
};

#[allow(clippy::too_many_lines)]
pub(super) fn collect_imports(expression: &Expr, scan: &mut ImportScan) {
    crate::source::stack::grow(|| {
        if let ExprKind::Call { callee, arguments } = &expression.kind
            && is_import_callee(callee)
        {
            let mut dynamic = false;
            for argument in arguments {
                if let CallArgument::Positional(Expr {
                    kind: ExprKind::Value(Value::Str(name)),
                    ..
                }) = argument
                {
                    scan.names.push(name.to_string());
                } else {
                    dynamic = true;
                }
            }
            if dynamic {
                scan.dynamic.push(expression.span.clone());
            }
        }
        expression.for_each_child(|child| collect_imports(child, scan));
    });
}

/// Whether `callee` names `import`, given type arguments or not.
pub(in crate::source) fn is_import_callee(callee: &Expr) -> bool {
    let callee = match &callee.kind {
        ExprKind::TypeApply { callee, .. } => callee,
        _ => callee,
    };
    matches!(&callee.kind, ExprKind::Name(name) if name == "import")
}

/// What last bound a name at a module's top level.
#[derive(Clone, Copy, PartialEq)]
enum Declared {
    /// `import`, by name, by destructuring, or by `{*}`.
    Import,
    /// A function literal or a `foreign`, which another may overload.
    Function,
    Value,
}

/// Refuses a second top-level declaration of a name, except functions that
/// overload one another. A module has one of each name when it runs, which its
/// functions read whenever they are called, while a body is checked once,
/// against one declaration. `globbed` gives the names each `{*}` bound, by the
/// index of its declaration; a declaration before it keeps its name.
/// `export val word = word` is let be: it binds the name to what it already
/// is, to export it.
pub(super) fn reject_redeclared(
    expressions: &[Expr],
    globbed: &HashMap<usize, Vec<String>>,
) -> Result<(), SourceError> {
    let mut declared: HashMap<&str, Declared> = HashMap::new();
    for (index, expression) in expressions.iter().enumerate() {
        let (names, kind) = declared_names(expression);
        for name in names {
            let Some(earlier) = declared.insert(name, kind) else {
                continue;
            };
            if earlier == Declared::Function && kind == Declared::Function {
                continue;
            }
            let message = if earlier == Declared::Import {
                format!(
                    "`{name}` is already bound by an import in this module: a second \
                     declaration of it would replace the import where the module uses \
                     it, so rename one of them"
                )
            } else {
                format!(
                    "`{name}` is already declared in this module, which declares a name \
                     once except to overload a function: rename one of them"
                )
            };
            return Err(SourceError::semantic(
                SourceErrorCode::DuplicateName,
                message,
                expression.span.clone(),
            )
            .with_extent(expression));
        }
        for name in globbed.get(&index).into_iter().flatten() {
            declared.entry(name).or_insert(Declared::Import);
        }
    }
    Ok(())
}

/// The names a top-level expression declares, and as what. None for one that
/// only exports what a name already is.
fn declared_names(expression: &Expr) -> (Vec<&str>, Declared) {
    match &expression.kind {
        ExprKind::Foreign { name, .. } => (vec![name], Declared::Function),
        ExprKind::Enum { name, .. } => (vec![name], Declared::Value),
        ExprKind::Declare { pattern, value, .. } => {
            if matches!((pattern, &value.kind), (Pattern::Binding(name), ExprKind::Name(read)) if name == read)
            {
                return (Vec::new(), Declared::Value);
            }
            let mut names = Vec::new();
            pattern_binding_names(pattern, &mut names);
            let kind = match &value.kind {
                ExprKind::Call { callee, .. } if is_import_callee(callee) => Declared::Import,
                ExprKind::Function { .. } if matches!(pattern, Pattern::Binding(_)) => {
                    Declared::Function
                }
                _ => Declared::Value,
            };
            (names.into_iter().map(String::as_str).collect(), kind)
        }
        _ => (Vec::new(), Declared::Value),
    }
}

pub(super) fn analyze_expressions(
    expressions: &[Expr],
    imports: ImportSnapshots,
    session: &SessionSnapshot,
    module_name: Option<&str>,
    interface: bool,
) -> Result<SemanticAnalysis, SourceError> {
    reject_redeclared(expressions, &HashMap::new())?;
    // A module's own resource and enum types carry the name it is imported
    // by, as its native resources and enum values do at runtime, so its
    // matches on them agree with an importer's.
    let in_module = |mut identity: crate::source::semantic::NominalIdentity| {
        if let Some(name) = module_name {
            identity.set_runtime_module(name.into());
        }
        identity
    };
    let mut environment = Environment::with_imports_and_session(imports, session);
    environment.effects = std::rc::Rc::new(crate::source::updates::effects(expressions));
    environment.builtin_contract = module_name == Some("slug.builtin");
    environment.module_names = std::rc::Rc::new(
        expressions
            .iter()
            .flat_map(|expression| declared_names(expression).0)
            .map(str::to_owned)
            .collect(),
    );
    if let Some(builtins) = environment.import_snapshot("slug.builtin") {
        for name in ["chan", "close", "Error", "print", "println", "len", "keys"] {
            environment.install_implicit_export(&builtins, name);
        }
    }
    declare_vm_builtins(&mut environment);
    let mut exports = HashMap::new();
    let mut types = HashMap::new();
    let mut resource_names = HashSet::new();
    let mut enum_names = HashSet::new();
    for expression in expressions {
        if let ExprKind::Resource { exported, name, .. } = &expression.kind {
            if !resource_names.insert(name.clone()) {
                return Err(SourceError::semantic(
                    SourceErrorCode::DuplicateName,
                    format!("duplicate resource type `{name}`"),
                    expression.span.clone(),
                )
                .with_extent(expression));
            }
            let identity = in_module(ResourceIdentity::declared(
                expression.span.path.as_ref(),
                name.clone(),
            ));
            environment.declare_type(name.clone(), TypeMember::Resource(identity));
            let _ = exported;
        }
    }
    for expression in expressions {
        if let ExprKind::Enum { name, .. } = &expression.kind {
            if !enum_names.insert(name.clone()) || resource_names.contains(name) {
                return Err(SourceError::semantic(
                    SourceErrorCode::DuplicateName,
                    format!("duplicate type `{name}`"),
                    expression.span.clone(),
                )
                .with_extent(expression));
            }
            declare_enum(&mut environment, expression, module_name);
        }
    }
    bind_imports(expressions, &mut environment);
    resolve_type_aliases(expressions, &mut environment, &resource_names, &enum_names)?;
    declare_enum_payloads(expressions, &mut environment)?;
    for expression in expressions {
        let name = match &expression.kind {
            ExprKind::Declare {
                pattern: Pattern::Binding(name),
                ..
            }
            | ExprKind::Foreign { name, .. } => Some(name),
            _ => None,
        };
        if let Some(name) = name
            && (enum_names.contains(name) || resource_names.contains(name))
        {
            return Err(SourceError::semantic(
                SourceErrorCode::DuplicateName,
                format!("enum type `{name}` conflicts with a value declaration"),
                expression.span.clone(),
            )
            .with_extent(expression));
        }
    }
    if !interface {
        infer_nil_starts(expressions, &environment, &[], false);
    }
    // A module's functions may call one another whatever their order, and
    // read its annotated values and `var`s declared after them.
    predeclare_functions_over(expressions, &mut environment, interface);
    predeclare_annotated(expressions, &mut environment);
    if interface {
        return interface_snapshot(expressions, environment);
    }
    // Function bodies are checked on demand: after every value, so a body
    // sees the module's values whatever their order, and before anything
    // that names them, so a call before a declaration has its result.
    check_in_order(expressions, &mut environment, &mut exports, &mut types)?;
    mark_runtime_schemas(&mut exports, module_name);
    let schemas = exported_schemas(&exports, &types, &environment);
    Ok(environment.analysis(ModuleSnapshot {
        exports,
        types,
        schemas,
    }))
}

/// Checks a module's expressions in its [`ModuleOrder`], recording what they
/// export, and that what each `{*}` bound is declared nowhere after it.
fn check_in_order(
    expressions: &[Expr],
    environment: &mut Environment,
    exports: &mut HashMap<String, SemanticBinding>,
    types: &mut HashMap<String, TypeMember>,
) -> Result<(), SourceError> {
    let mut order = ModuleOrder::new(expressions, &|name| names_builtin(environment, name));
    let mut globbed = HashMap::new();
    for index in order.values_then_functions() {
        order.check(index, expressions, &mut |expression| {
            environment.globbed.clear();
            let _ = check_expression_with_flow(expression, environment, &[])?;
            record_exports(expression, environment, exports, types);
            if matches!(
                &expression.kind,
                ExprKind::Declare {
                    pattern: Pattern::MapAll,
                    ..
                }
            ) && let Some(index) = expressions
                .iter()
                .position(|other| std::ptr::eq(other, expression))
            {
                globbed.insert(index, std::mem::take(&mut environment.globbed));
            }
            Ok(())
        })?;
    }
    if !globbed.is_empty() {
        reject_redeclared(expressions, &globbed)?;
    }
    Ok(())
}

/// The interface of a module whose types and signatures `environment`
/// declares: its declarations of types, schemas, and foreign functions are
/// checked, as they run no code, and every other export is as it was
/// predeclared, by its annotations.
pub(super) fn interface_snapshot(
    expressions: &[Expr],
    mut environment: Environment,
) -> Result<SemanticAnalysis, SourceError> {
    let mut exports = HashMap::new();
    let mut types = HashMap::new();
    for expression in expressions {
        let declares_type = matches!(
            &expression.kind,
            ExprKind::Foreign { .. }
                | ExprKind::Enum { .. }
                | ExprKind::Resource { .. }
                | ExprKind::TypeAlias { .. }
        );
        if declares_type {
            check_expression(expression, &mut environment, &[])?;
        }
        record_exports(expression, &environment, &mut exports, &mut types);
    }
    for binding in exports.values_mut() {
        binding.implicit = false;
        if binding.function_kind == crate::source::environment::FunctionKind::Predeclared {
            binding.function_kind = crate::source::environment::FunctionKind::Ordinary;
        }
    }
    let schemas = exported_schemas(&exports, &types, &environment);
    Ok(environment.analysis(ModuleSnapshot {
        exports,
        types,
        schemas,
    }))
}

/// Whether `name` names an implicit builtin in `environment`, rather than a
/// function the module predeclared.
pub(super) fn names_builtin(environment: &Environment, name: &str) -> bool {
    environment.lookup_in_scope(name).is_some_and(|binding| {
        binding.implicit
            && binding.function_kind != crate::source::environment::FunctionKind::Predeclared
    })
}

/// Marks the schemas the builtin contract exports, as `Error`, as the
/// runtime's: the runtime defines them, not the contract's declarations, so
/// a check finds one by name rather than where the contract declares it.
pub(super) fn mark_runtime_schemas(
    exports: &mut HashMap<String, SemanticBinding>,
    module_name: Option<&str>,
) {
    if module_name != Some("slug.builtin") {
        return;
    }
    for binding in exports.values_mut() {
        if let Some(identity) = &mut binding.schema_identity {
            identity.set_runtime_module("slug.builtin".into());
        }
    }
}

/// The order a module's top-level expressions are checked in: its values in
/// source order, then its functions, each function first when something
/// checked names it, and the functions it names before it. A function whose
/// check is under way when it is named again, as in mutual recursion, is
/// seen as predeclared.
pub(super) struct ModuleOrder {
    /// The declarations of each function the module declares, by name; an
    /// overload set has several.
    pub(super) functions: HashMap<String, Vec<usize>>,
    /// The module functions each expression names, by index.
    pub(super) names: Vec<Vec<String>>,
    pub(super) is_function: Vec<bool>,
    pub(super) state: Vec<CheckState>,
    /// The indexes of functions that shadow an implicit builtin, which an
    /// expression before them names: it names the builtin, as it runs.
    pub(super) shadowing: HashSet<usize>,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum CheckState {
    Waiting,
    Checking,
    Checked,
}

impl ModuleOrder {
    /// `builtin` says whether a name is an implicit builtin's before its
    /// declaration: naming one there names the builtin, as it runs, so it
    /// does not check the module's function of that name first.
    pub(super) fn new(expressions: &[Expr], builtin: &dyn Fn(&str) -> bool) -> Self {
        let mut functions: HashMap<String, Vec<usize>> = HashMap::new();
        let is_function = expressions
            .iter()
            .enumerate()
            .map(|(index, expression)| match &expression.kind {
                ExprKind::Declare {
                    pattern: Pattern::Binding(name),
                    value,
                    mutable: false,
                    ..
                } if matches!(value.kind, ExprKind::Function { .. }) => {
                    functions.entry(name.clone()).or_default().push(index);
                    true
                }
                _ => false,
            })
            .collect();
        let names = expressions
            .iter()
            .map(|expression| {
                let mut found = Vec::new();
                named_functions(expression, &functions, &[], &mut found);
                found
            })
            .collect();
        let shadowing = functions
            .iter()
            .filter(|(name, _)| builtin(name))
            .flat_map(|(_, indexes)| indexes.iter().copied())
            .collect();
        Self {
            functions,
            names,
            is_function,
            state: vec![CheckState::Waiting; expressions.len()],
            shadowing,
        }
    }

    /// The expressions' indexes, values first, in source order.
    pub(super) fn values_then_functions(&self) -> Vec<usize> {
        let (functions, values): (Vec<usize>, Vec<usize>) =
            (0..self.is_function.len()).partition(|index| self.is_function[*index]);
        values.into_iter().chain(functions).collect()
    }

    /// Checks the expression at `index`, after the functions it names, with
    /// `check`, unless it has been or is being checked.
    pub(super) fn check(
        &mut self,
        index: usize,
        expressions: &[Expr],
        check: &mut dyn FnMut(&Expr) -> Result<(), SourceError>,
    ) -> Result<(), SourceError> {
        if self.state[index] != CheckState::Waiting {
            return Ok(());
        }
        self.state[index] = CheckState::Checking;
        let named = self.names[index]
            .iter()
            .flat_map(|name| self.functions.get(name).cloned().unwrap_or_default())
            .filter(|other| *other != index)
            .filter(|other| !(self.shadowing.contains(other) && *other > index))
            .collect::<Vec<_>>();
        for other in named {
            self.check(other, expressions, check)?;
        }
        check(&expressions[index])?;
        self.state[index] = CheckState::Checked;
        Ok(())
    }
}

/// The names of `functions` that `expression` mentions anywhere in it,
/// each once, but where a parameter or a local declaration of the same name
/// in a function around it is meant: a local declaration counts for the
/// whole function it is in.
pub(super) fn named_functions(
    expression: &Expr,
    functions: &HashMap<String, Vec<usize>>,
    bound: &[String],
    found: &mut Vec<String>,
) {
    crate::source::stack::grow(|| {
        if let ExprKind::Function {
            parameters, body, ..
        } = &expression.kind
        {
            let mut inner = bound.to_vec();
            inner.extend(parameters.iter().map(|parameter| parameter.name.clone()));
            local_names(body, &mut inner);
            for parameter in parameters {
                if let Some(default) = &parameter.default {
                    named_functions(default, functions, &inner, found);
                }
            }
            return named_functions(body, functions, &inner, found);
        }
        if let ExprKind::Name(name) = &expression.kind
            && functions.contains_key(name)
            && !bound.contains(name)
            && !found.contains(name)
        {
            found.push(name.clone());
        }
        expression.for_each_child(|child| named_functions(child, functions, bound, found));
    });
}

/// The names `expression` declares, outside the functions nested in it.
pub(super) fn local_names(expression: &Expr, names: &mut Vec<String>) {
    crate::source::stack::grow(|| {
        match &expression.kind {
            ExprKind::Function { .. } => return,
            ExprKind::Declare { pattern, .. } => {
                let mut declared = Vec::new();
                pattern_binding_names(pattern, &mut declared);
                names.extend(declared.into_iter().cloned());
            }
            _ => {}
        }
        expression.for_each_child(|child| local_names(child, names));
    });
}

/// The schemas that exported values and type aliases name, so importers can
/// check fields of a struct whose schema the module keeps private.
pub(super) fn exported_schemas(
    exports: &HashMap<String, SemanticBinding>,
    types: &HashMap<String, crate::source::environment::TypeMember>,
    environment: &Environment,
) -> Vec<SemanticBinding> {
    pub(super) fn collect(
        value_type: &Type,
        identities: &mut Vec<crate::source::semantic::SchemaIdentity>,
    ) {
        match value_type {
            Type::Struct(Some(identity), arguments) => {
                if !identities.contains(identity) {
                    identities.push(identity.clone());
                }
                for argument in arguments {
                    collect(argument, identities);
                }
            }
            Type::List(Some(element))
            | Type::Task(Some(element))
            | Type::Sink(Some(element))
            | Type::Source(Some(element)) => {
                collect(element, identities);
            }
            Type::Map(Some((key, value))) => {
                collect(key, identities);
                collect(value, identities);
            }
            Type::Function(Some(values)) | Type::Tuple(values) | Type::Union(values) => {
                for value in values {
                    collect(value, identities);
                }
            }
            Type::Poly { signature, .. } => {
                for value in signature {
                    collect(value, identities);
                }
            }
            Type::Record { fields, .. } => {
                for (_, value) in fields.iter() {
                    collect(value, identities);
                }
            }
            _ => {}
        }
    }
    let mut identities = Vec::new();
    for binding in exports.values() {
        collect(&binding.value_type, &mut identities);
        for signature in &binding.callables {
            collect(&signature.result, &mut identities);
            for parameter in &signature.parameters {
                collect(&parameter.value_type, &mut identities);
            }
        }
    }
    for member in types.values() {
        match member {
            crate::source::environment::TypeMember::Alias(value_type)
            | crate::source::environment::TypeMember::GenericAlias {
                body: value_type, ..
            } => collect(value_type, &mut identities),
            _ => {}
        }
    }
    identities
        .iter()
        .filter_map(|identity| environment.schema_by_identity(identity))
        .collect()
}

pub(super) fn record_exports(
    expression: &Expr,
    environment: &Environment,
    exports: &mut HashMap<String, SemanticBinding>,
    types: &mut HashMap<String, crate::source::environment::TypeMember>,
) {
    match &expression.kind {
        ExprKind::Declare {
            exported: true,
            pattern,
            ..
        } => {
            let mut names = Vec::new();
            pattern_binding_names(pattern, &mut names);
            for name in names {
                if let Some(binding) = environment.lookup(name) {
                    exports.insert(name.clone(), binding.clone());
                }
            }
        }
        ExprKind::Foreign {
            exported: true,
            name,
            ..
        } => {
            if let Some(binding) = environment.lookup(name) {
                exports.insert(name.clone(), binding.clone());
            }
        }
        ExprKind::Resource {
            exported: true,
            name,
            ..
        } => {
            if let Some(identity) = environment.resource_type(name) {
                types.insert(name.clone(), TypeMember::Resource(identity));
            }
        }
        ExprKind::Enum {
            exported: true,
            name,
            cases,
            type_parameters,
            payloads,
            ..
        } => {
            if let Some(binding) = environment.lookup(name) {
                exports.insert(name.clone(), binding.clone());
            }
            if let Some(crate::source::environment::TypeMember::Enum { identity, .. }) =
                environment.type_member(name)
            {
                types.insert(
                    name.clone(),
                    crate::source::environment::TypeMember::Enum {
                        identity: identity.clone(),
                        cases: cases.clone(),
                        arity: type_parameters.len(),
                        payloads: payloads.iter().map(|(case, _)| case.clone()).collect(),
                    },
                );
            }
        }
        ExprKind::TypeAlias {
            exported: true,
            name,
            ..
        } => {
            // An alias's `struct<S>` stays unresolved until a use resolves
            // it, but an importer has no binding `S`, so the export carries
            // the schema identity resolved here.
            let member = match environment.type_member(name) {
                Some(crate::source::environment::TypeMember::Alias(value_type)) => {
                    crate::source::semantic::resolve_schema_references(
                        value_type.clone(),
                        &expression.span,
                        environment,
                    )
                    .ok()
                    .map(crate::source::environment::TypeMember::Alias)
                }
                Some(crate::source::environment::TypeMember::GenericAlias { parameters, body }) => {
                    crate::source::semantic::resolve_schema_references(
                        body.clone(),
                        &expression.span,
                        environment,
                    )
                    .ok()
                    .map(|body| {
                        crate::source::environment::TypeMember::GenericAlias {
                            parameters: *parameters,
                            body,
                        }
                    })
                }
                member => member.cloned(),
            };
            if let Some(member) = member {
                types.insert(name.clone(), member);
            }
        }
        _ => {}
    }
}

/// Check an expression while retaining its source-level continuation outcome.
///
/// The existing type checker remains the authority for an expression's value
/// type. Flow-sensitive constructs progressively use this result to decide
/// which environments can reach their continuation.
/// Declares, as dynamic, each function a block declares by name, as the
/// compiler hoists them, so an earlier function's call to a later one is not
/// checked against an outer binding of that name. Each declaration then
/// replaces its entry with the function's signature.
pub(super) fn predeclare_functions(values: &[Expr], environment: &mut Environment) {
    predeclare_functions_over(values, environment, false);
}

/// [`predeclare_functions`], and with `over_builtins`, over an implicit
/// builtin of the same name, as a module's interface declares its own
/// `close`. Elsewhere code before the declaration still names the builtin,
/// as `val original = println` before `val println = ...` does.
pub(super) fn predeclare_functions_over(
    values: &[Expr],
    environment: &mut Environment,
    over_builtins: bool,
) {
    for value in values {
        if let ExprKind::Declare {
            pattern: Pattern::Binding(name),
            value: declared,
            ..
        } = &value.kind
            && let ExprKind::Function {
                type_parameters,
                type_bounds,
                parameters,
                return_annotation,
                ..
            } = &declared.kind
            && environment
                .lookup_in_scope(name)
                .is_none_or(|binding| over_builtins && binding.implicit)
        {
            // A function with a declared result is called, before its
            // declaration, as its annotations say: its declaration replaces
            // this, as a declaration replaces an implicit builtin.
            let annotated = return_annotation
                .as_ref()
                .and_then(|annotation| {
                    function_type(
                        type_parameters,
                        parameters,
                        Some(annotation),
                        &declared.span,
                        environment,
                        None,
                    )
                    .ok()
                    .and_then(|mut signature| {
                        signature.bounds =
                            resolve_type_bounds(type_bounds, &declared.span, environment).ok()?;
                        Some(signature)
                    })
                })
                .map(|signature| {
                    let mut binding = SemanticBinding::callable(signature);
                    binding.implicit = true;
                    if parameters
                        .iter()
                        .all(|parameter| parameter.annotation.is_some())
                    {
                        binding.function_kind =
                            crate::source::environment::FunctionKind::Predeclared;
                    }
                    binding
                });
            environment.declare(
                name.clone(),
                annotated.unwrap_or_else(|| SemanticBinding::value(Type::Unknown)),
            );
        }
    }
}

/// Binds a module's imports before its type aliases resolve, so an alias may
/// name an imported module's type, as `{c: region.Counts}`.
pub(super) fn bind_imports(expressions: &[Expr], environment: &mut Environment) {
    for expression in expressions {
        if let ExprKind::Declare {
            pattern: Pattern::Binding(name),
            value,
            ..
        } = &expression.kind
            && let ExprKind::Call { callee, arguments } = &value.kind
            && matches!(&callee.kind, ExprKind::Name(callee) if callee == "import")
            && let Some(binding) = expression_binding(value, environment)
                .or_else(|| unavailable_import(callee, arguments, environment))
        {
            environment.declare(name.clone(), binding);
        }
    }
}

/// The binding of `import(module)` when `module` has no snapshot, as one
/// that cannot be loaded or does not compile: it has no types, and naming
/// one through it says which module it is and why.
pub(super) fn unavailable_import(
    callee: &Expr,
    arguments: &[CallArgument],
    environment: &Environment,
) -> Option<SemanticBinding> {
    let module = unavailable_import_name(callee, arguments, environment)?;
    let mut binding = SemanticBinding::value(Type::Unknown);
    binding.unavailable_module = Some(module.to_string());
    Some(binding)
}

pub(super) fn unavailable_import_name<'a>(
    callee: &Expr,
    arguments: &'a [CallArgument],
    environment: &Environment,
) -> Option<&'a str> {
    if !matches!(&callee.kind, ExprKind::Name(callee) if callee == "import")
        || environment
            .lookup("import")
            .is_some_and(|binding| !binding.implicit)
    {
        return None;
    }
    let mut unavailable = None;
    for argument in arguments {
        let CallArgument::Positional(Expr {
            kind: ExprKind::Value(Value::Str(module)),
            ..
        }) = argument
        else {
            return None;
        };
        if unavailable.is_none() && environment.unavailable_import(module.as_ref()).is_some() {
            unavailable = Some(module.as_ref());
        }
    }
    unavailable
}

/// Declares each of a module's annotated values and `var`s, but functions,
/// with its annotated type, so a function declared before it reads it as
/// that, as `companyIn` reads the cache `companies`: every value it holds is
/// checked to be one. Its declaration replaces this.
pub(super) fn predeclare_annotated(values: &[Expr], environment: &mut Environment) {
    for value in values {
        if let ExprKind::Declare {
            mutable,
            pattern: Pattern::Binding(name),
            annotation: Some(annotation),
            value: declared,
            ..
        } = &value.kind
            && !matches!(declared.kind, ExprKind::Function { .. })
            && environment.lookup_in_scope(name).is_none()
            && let Ok(annotated) =
                resolve_static_annotation(annotation, &[], &value.span, environment)
        {
            let mut binding = SemanticBinding::value(annotated.clone());
            binding.implicit = true;
            if *mutable {
                binding.declared = Some(annotated);
            }
            environment.declare(name.clone(), binding);
        }
    }
}

pub(super) fn imported_modules(
    arguments: &[CallArgument],
    environment: &Environment,
) -> Option<SemanticBinding> {
    let mut result: HashMap<String, SemanticBinding> = HashMap::new();
    let mut type_members = HashMap::new();
    let mut schemas = Vec::new();
    for argument in arguments {
        let CallArgument::Positional(Expr {
            kind: ExprKind::Value(Value::Str(module_name)),
            ..
        }) = argument
        else {
            return None;
        };
        let snapshot = environment.import(module_name.as_ref())?;
        for (name, incoming) in &snapshot.exports {
            let mut incoming = incoming.clone();
            incoming.set_resource_runtime_module(module_name.as_ref());
            if module_name.as_ref() == "slug.std" {
                incoming.selection = match name.as_str() {
                    "filter" => Some(Selection::Every),
                    "find" => Some(Selection::First),
                    _ => None,
                };
            }
            let Some(existing) = result.get_mut(name) else {
                result.insert(name.clone(), incoming);
                continue;
            };
            if existing.callables.is_empty() || incoming.callables.is_empty() {
                continue;
            }
            for signature in &incoming.callables {
                if !existing
                    .callables
                    .iter()
                    .any(|existing| existing.has_same_input(signature))
                {
                    existing.callables.push(signature.clone());
                }
            }
        }
        for (name, member) in &snapshot.types {
            type_members
                .entry(name.clone())
                .or_insert_with(|| member.with_resource_runtime_module(module_name.as_ref()));
        }
        schemas.extend(snapshot.schemas.iter().cloned());
    }
    let module = SemanticBinding::module(result, type_members, schemas);
    register_schema(&module);
    Some(module)
}
