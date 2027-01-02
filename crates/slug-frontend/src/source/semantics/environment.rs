use super::updates::{Effects, VarSite};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use slug_vm::{CallableIdentity, ForeignResourceSignature, SourcePosition, SourceSpan};

use super::SourceError;
use super::{
    ast::Expr,
    semantic::{EnumIdentity, ResourceIdentity, SchemaIdentity, Type},
};

/// Why an import has no snapshot.
#[derive(Clone, Debug)]
pub(crate) enum Unavailable {
    CannotLoad(String),
    /// With the error the module's own compilation gives.
    DoesNotCompile(Box<SourceError>),
    /// It imports the module being compiled.
    Cycle(String),
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CannotLoad(error) => write!(formatter, "it cannot be loaded: {error}"),
            Self::DoesNotCompile(error) => write!(formatter, "it does not compile: {error}"),
            Self::Cycle(reason) => formatter.write_str(reason),
        }
    }
}

pub(super) fn deferred_import_failure(reason: &Unavailable) -> bool {
    !matches!(reason, Unavailable::Cycle(_))
}

#[derive(Clone)]
pub(super) struct CallableParameter {
    pub(super) label: Option<String>,
    pub(super) value_type: Type,
    pub(super) has_default: bool,
    pub(super) variadic: bool,
    /// Whether `value_type` is what the function's body relies on, without
    /// an annotation, which a failed check of it says. It is not part of the
    /// signature: two that differ only in it are the same, with the same
    /// identity.
    pub(super) inferred: bool,
}

impl PartialEq for CallableParameter {
    fn eq(&self, other: &Self) -> bool {
        self.label == other.label
            && self.value_type == other.value_type
            && self.has_default == other.has_default
            && self.variadic == other.variadic
    }
}

impl Eq for CallableParameter {}

// A signature's identity is built from this, so it leaves `inferred` out.
impl std::fmt::Debug for CallableParameter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CallableParameter")
            .field("label", &self.label)
            .field("value_type", &self.value_type)
            .field("has_default", &self.has_default)
            .field("variadic", &self.variadic)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub(super) struct CallableSignature {
    pub(super) generic_arity: usize,
    /// How many type parameters of the functions around a generic literal
    /// come before its own: its own are `Generic(generic_base..)`, and the
    /// rest are fixed types in it, as they are in the body they were
    /// declared for, so a name keeps one index wherever it is written.
    pub(super) generic_base: usize,
    /// A generic signature's type parameters' names, for diagnostics.
    pub(super) type_parameter_names: Vec<String>,
    pub(super) parameters: Vec<CallableParameter>,
    pub(super) result: Type,
    /// Whether the result, at a type parameter, is what the function makes
    /// of a value it could not prove, so each call checks it against the type
    /// it instantiates: only `as` and `cfg`. Every other function's result
    /// is proven.
    pub(super) result_unproven: bool,
    /// Each type parameter's bound, a record type it must conform to, or
    /// none; empty when none has one.
    pub(super) bounds: Vec<Option<Type>>,
}

impl CallableSignature {
    pub(super) fn has_same_input(&self, other: &Self) -> bool {
        self.generic_arity == other.generic_arity && self.parameters == other.parameters
    }

    pub(super) fn identity(&self) -> CallableIdentity {
        CallableIdentity::new(format!("{:?}:{:?}", self.generic_arity, self.parameters))
    }
}

pub(super) fn foreign_resource_signature(
    signature: &CallableSignature,
) -> ForeignResourceSignature {
    let resource = |identity: &ResourceIdentity| {
        (
            identity.explicit_runtime_module().map(str::to_owned),
            identity.name.clone(),
        )
    };
    ForeignResourceSignature::new(
        signature
            .parameters
            .iter()
            .map(|parameter| match &parameter.value_type {
                Type::Resource(identity) => Some(resource(identity)),
                _ => None,
            })
            .collect(),
        match &signature.result {
            Type::Resource(identity) => Some(resource(identity)),
            _ => None,
        },
    )
}

/// A map named by an immutable binding and constant fields, as
/// `empire.kills`: it is the same map wherever the binding is the same one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct KeyPath {
    pub(super) root: String,
    /// The root's binding, by address: a name bound again is another map.
    pub(super) binding: usize,
    pub(super) fields: Vec<String>,
}

/// A binding's function, as far as a call entering past its checks cares.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum FunctionKind {
    /// Anything else: a value, or a function as its declaration gives it.
    #[default]
    Ordinary,
    /// A function declared later in its block or module, by the signature
    /// its annotations give, every parameter annotated: a call before the
    /// declaration calls what that signature describes.
    Predeclared,
    /// A `foreign` function, which the host calls and whose arguments it
    /// checks itself, answering with its own errors.
    Foreign,
}

#[derive(Clone, Debug)]
pub(super) struct SemanticBinding {
    pub(super) value_type: Type,
    pub(super) callables: Vec<CallableSignature>,
    pub(super) members: HashMap<String, SemanticBinding>,
    pub(super) required_fields: HashSet<String>,
    pub(super) schema_identity: Option<SchemaIdentity>,
    pub(super) resource_identity: Option<ResourceIdentity>,
    pub(super) type_members: HashMap<String, TypeMember>,
    pub(super) module_binding: bool,
    /// Where a `var` is declared, and its name.
    pub(super) site: Option<Rc<VarSite>>,
    /// For a module binding, the schemas its exported types name, including
    /// private ones, so an importer can check their fields.
    pub(super) schemas: Vec<SemanticBinding>,
    /// For a `var`, the type every assignment must conform to, fixed at its
    /// declaration. `value_type` is then its current type, which assignments
    /// and nil tests refine for the code that follows.
    pub(super) declared: Option<Type>,
    /// For a `var` whose first value is `nil`, where it was declared and the
    /// assignments its declared type was inferred from.
    pub(super) nil_start: Option<NilStart>,
    /// An implicit builtin, such as `close`, which a declaration of the same
    /// name replaces rather than overloads, as it does at runtime.
    pub(super) implicit: bool,
    /// What kind of function, if any, the binding is, as a proven call
    /// needs to know.
    pub(super) function_kind: FunctionKind,
    /// For a closure's parameter, the map whose keys it ranges over, as
    /// `k` in `filter(keys(m), fn(k) { ... })`: `m[k]` reads a value.
    pub(super) key_of: Option<Rc<KeyPath>>,
    /// For a `val` bound to `keys(m)`, the map `m`: an element of it is one
    /// of `m`'s keys.
    pub(super) keys_of: Option<Rc<KeyPath>>,
    /// For an import whose module has no types here, as one that does not
    /// compile, the module's name: a type named through it says so.
    pub(super) unavailable_module: Option<String>,
    /// For an immutable binding, the narrowed types of string-keyed members a
    /// nil test established on this path, such as `r.error` after
    /// `r.error != nil`. The binding never changes, so neither do they.
    pub(super) member_facts: HashMap<String, Type>,
    /// For a generic schema, how many type parameters it takes. Its fields'
    /// types refer to them as `Type::Generic(i)`.
    pub(super) schema_arity: usize,
    /// For `slug.std`'s `filter` and `find`, which elements they give: those
    /// their predicate holds for, so a predicate that narrows its parameter,
    /// as a tag test does, narrows what they give.
    pub(super) selection: Option<Selection>,
    /// For a `var`, what ended what was known of it, so that a later mismatch
    /// can name it. An assignment forgets it.
    pub(super) ended: Option<Box<Ended>>,
    /// Bound by a pattern to a value, rather than declared as a function. A
    /// function declared under the name cannot join what it holds as an
    /// overload: the declaration would replace it when it runs.
    pub(super) held: bool,
}

/// A call or a wait that may assign a `var`.
#[derive(Clone, Debug)]
pub(super) struct Ended {
    pub(super) at: SourceSpan,
    /// Another task assigns it while this one waits, rather than a call.
    pub(super) waited: bool,
}

/// What a function known to select by a predicate gives of a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Selection {
    /// Every element the predicate holds for, as `filter` gives.
    Every,
    /// The first element it holds for, or `nil`, as `find` gives.
    First,
}

#[derive(Clone, Debug)]
pub(super) enum TypeMember {
    Resource(ResourceIdentity),
    Enum {
        identity: EnumIdentity,
        cases: Vec<String>,
        /// How many type parameters a generic enum takes.
        arity: usize,
        /// The cases that carry a payload, each a schema under the enum.
        payloads: Vec<String>,
    },
    Alias(Type),
    /// A generic alias: its body, in which `Type::Generic(i)` is its `i`th
    /// parameter, filled in at each use.
    GenericAlias {
        parameters: usize,
        body: Type,
    },
}

impl TypeMember {
    pub(super) fn with_resource_runtime_module(&self, module: &str) -> Self {
        match self {
            Self::Resource(identity) => {
                let mut identity = identity.clone();
                identity.set_runtime_module(module.into());
                Self::Resource(identity)
            }
            Self::Enum {
                identity,
                cases,
                arity,
                payloads,
            } => {
                let mut identity = identity.clone();
                identity.set_runtime_module(module.into());
                Self::Enum {
                    identity,
                    cases: cases.clone(),
                    arity: *arity,
                    payloads: payloads.clone(),
                }
            }
            Self::Alias(_) | Self::GenericAlias { .. } => self.clone(),
        }
    }
}

impl SemanticBinding {
    pub(super) fn value(value_type: Type) -> Self {
        Self {
            value_type,
            callables: Vec::new(),
            members: HashMap::new(),
            required_fields: HashSet::new(),
            schema_identity: None,
            resource_identity: None,
            type_members: HashMap::new(),
            module_binding: false,
            site: None,
            schemas: Vec::new(),
            declared: None,
            nil_start: None,
            implicit: false,
            function_kind: FunctionKind::Ordinary,
            key_of: None,
            keys_of: None,
            unavailable_module: None,
            member_facts: HashMap::new(),
            schema_arity: 0,
            selection: None,
            ended: None,
            held: false,
        }
    }

    pub(super) fn callable(signature: CallableSignature) -> Self {
        Self {
            value_type: function_value_type(&signature),
            callables: vec![signature],
            members: HashMap::new(),
            required_fields: HashSet::new(),
            schema_identity: None,
            resource_identity: None,
            type_members: HashMap::new(),
            module_binding: false,
            site: None,
            schemas: Vec::new(),
            declared: None,
            nil_start: None,
            implicit: false,
            function_kind: FunctionKind::Ordinary,
            key_of: None,
            keys_of: None,
            unavailable_module: None,
            member_facts: HashMap::new(),
            schema_arity: 0,
            selection: None,
            ended: None,
            held: false,
        }
    }

    pub(super) fn module(
        members: HashMap<String, SemanticBinding>,
        type_members: HashMap<String, TypeMember>,
        schemas: Vec<SemanticBinding>,
    ) -> Self {
        // A module used as a value is the map of its exports, which a
        // computed import also gives: of values of any type, read by key and
        // narrowed.
        let value_type = Type::Map(Some((Box::new(Type::Str), Box::new(Type::universal()))));
        Self {
            value_type,
            callables: Vec::new(),
            members,
            required_fields: HashSet::new(),
            schema_identity: None,
            resource_identity: None,
            type_members,
            module_binding: true,
            site: None,
            schemas,
            declared: None,
            nil_start: None,
            implicit: false,
            function_kind: FunctionKind::Ordinary,
            key_of: None,
            keys_of: None,
            unavailable_module: None,
            member_facts: HashMap::new(),
            schema_arity: 0,
            selection: None,
            ended: None,
            held: false,
        }
    }

    pub(super) fn set_resource_runtime_module(&mut self, module: &str) {
        if let Some(identity) = &mut self.resource_identity {
            identity.set_runtime_module(module.into());
        }
        for member in self.members.values_mut() {
            member.set_resource_runtime_module(module);
        }
    }
}

/// A function value's types, result then parameters, as `signature` numbers
/// its type parameters: a polymorphic value's own, which it numbers apart,
/// are renumbered to follow the `generic_base` around them.
pub(super) fn function_value_parts(value: &Type, generic_base: usize) -> Option<Vec<Type>> {
    match value {
        Type::Function(Some(types)) => Some(types.clone()),
        Type::Poly {
            first,
            names,
            signature,
            ..
        } => {
            let renumber = (0..names.0.len())
                .map(|offset| (first + offset, Type::Generic(generic_base + offset)))
                .collect();
            Some(
                signature
                    .iter()
                    .map(|part| crate::source::semantic::substitute_known(part, &renumber))
                    .collect(),
            )
        }
        _ => None,
    }
}

pub(super) fn function_value_type(signature: &CallableSignature) -> Type {
    let types = std::iter::once(signature.result.clone())
        .chain(
            signature
                .parameters
                .iter()
                .map(|parameter| parameter.value_type.clone()),
        )
        .collect::<Vec<_>>();
    let own = signature.generic_base..signature.generic_base + signature.generic_arity;
    let own_bounds = signature
        .bounds
        .iter()
        .skip(signature.generic_base)
        .take(signature.generic_arity)
        .cloned()
        .collect::<Vec<_>>();
    // A function with a bound on a type parameter of its own is a value of a
    // polymorphic type, which says what each must meet; any other, whose type
    // parameters nothing limits, is the plain function type.
    if own_bounds.iter().all(Option::is_none) {
        return Type::Function(Some(types));
    }
    let inside = std::cell::Cell::new(crate::source::semantic::POLY_BASE);
    for part in &types {
        part.contains_part(&|part| {
            if let Type::Poly { first, names, .. } = part {
                inside.set(inside.get().max(first + names.0.len()));
            }
            false
        });
    }
    let first = inside.get();
    let renumber = own
        .clone()
        .enumerate()
        .map(|(offset, index)| (index, Type::Generic(first + offset)))
        .collect();
    Type::poly(
        first,
        crate::source::semantic::BinderNames(
            signature
                .type_parameter_names
                .iter()
                .skip(signature.generic_base)
                .take(signature.generic_arity)
                .cloned()
                .collect(),
        ),
        types
            .iter()
            .map(|part| crate::source::semantic::substitute_known(part, &renumber))
            .collect(),
        own_bounds,
    )
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ModuleSnapshot {
    pub(super) exports: HashMap<String, SemanticBinding>,
    pub(super) types: HashMap<String, TypeMember>,
    /// The schemas that exported values and types name.
    pub(super) schemas: Vec<SemanticBinding>,
}

impl ModuleSnapshot {
    /// The names of the module's exported values.
    pub(crate) fn export_names(&self) -> impl Iterator<Item = &str> {
        self.exports.keys().map(String::as_str)
    }
}

/// Semantic bindings retained by one interactive source session.
#[derive(Clone, Debug, Default)]
pub(crate) struct SessionSnapshot {
    bindings: HashMap<String, SemanticBinding>,
    types: HashMap<String, TypeMember>,
}

/// The semantic snapshots of a compilation's static imports, and, for each
/// import with none, why: it cannot be loaded, it does not compile, or it
/// imports the module being compiled.
#[derive(Clone, Debug, Default)]
pub(crate) struct ImportSnapshots {
    snapshots: HashMap<String, ModuleSnapshot>,
    unavailable: HashMap<String, Unavailable>,
}

impl ImportSnapshots {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Resolves each of `names`, then, with `builtins`, the implicit
    /// `slug.builtin`, unless `names` resolved it.
    pub(crate) fn resolve(
        names: Vec<String>,
        builtins: bool,
        mut resolve: impl FnMut(&str) -> Result<ModuleSnapshot, Unavailable>,
    ) -> Self {
        let mut imports = Self::new();
        for name in names {
            match resolve(&name) {
                Ok(snapshot) => {
                    imports.snapshots.insert(name, snapshot);
                }
                Err(reason) => {
                    imports.unavailable.insert(name, reason);
                }
            }
        }
        if builtins
            && !imports.snapshots.contains_key("slug.builtin")
            && let Ok(snapshot) = resolve("slug.builtin")
        {
            imports.snapshots.insert("slug.builtin".into(), snapshot);
        }
        imports
    }

    pub(crate) fn get(&self, name: &str) -> Option<&ModuleSnapshot> {
        self.snapshots.get(name)
    }

    /// Each imported module's exported names. The builtin contract's are
    /// left out: they are in scope without an import.
    fn exports(&self) -> BTreeMap<String, Vec<String>> {
        self.snapshots
            .iter()
            .filter(|(module, _)| module.as_str() != "slug.builtin")
            .map(|(module, snapshot)| {
                let names = snapshot.export_names().map(str::to_owned).collect();
                (module.clone(), names)
            })
            .collect()
    }

    /// Why import `name` has no snapshot, if it was resolved and has none.
    pub(super) fn unavailable(&self, name: &str) -> Option<&Unavailable> {
        self.unavailable.get(name)
    }
}

/// The annotated place a runtime check guards, which its error names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CheckPlace {
    /// The value of an annotated declaration, binding `name` unless it
    /// destructures.
    Binding(Option<String>),
    /// An assignment to the annotated `var` `name`.
    Assignment(String),
    /// What a function completes with, by its body's end, `return`, or a
    /// recovering `defer onerror`.
    Result,
    /// The parameter `name`, at `index`, on entry. `inferred` when its type
    /// is not annotated but what the checker inferred inside the body, from
    /// how the body uses it or what a callee expects of the function.
    Parameter {
        name: String,
        index: usize,
        inferred: bool,
    },
    /// The field `name` of a struct being constructed or copied.
    Field(String),
    /// The value an `as` conversion converts.
    Conversion,
    /// The value `cfg` reads, which must be of its fallback's type.
    Configuration,
    /// What a `foreign` function returns, which host code gives.
    ForeignResult,
    /// What host code sends into the sink a `foreign` function is given as
    /// its parameter at this index.
    ForeignSend(usize),
}

/// A runtime check where a value whose type the checker could not prove
/// reaches an annotated place: the value must conform to `expected`, whose
/// type parameters a check does not test.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct BoundaryCheck {
    pub(super) expected: Type,
    pub(super) place: CheckPlace,
    /// `expected` as the runtime tests it: an enum with payload cases is
    /// its fieldless cases or the structs of its payload cases.
    pub(super) runtime: Type,
}

/// An `import<I>(...)`: the interface's index among the module's, the
/// exports it names, and whether the checker checked them, so the import
/// does not when it runs.
#[derive(Clone, Debug)]
pub(super) struct InterfaceImport {
    pub(super) id: usize,
    pub(super) fields: Vec<String>,
    pub(super) checked: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct SemanticAnalysis {
    pub(super) snapshot: ModuleSnapshot,
    pub(super) session_snapshot: SessionSnapshot,
    pub(super) selected_calls: HashMap<SourceSpan, CallableIdentity>,
    /// The generic calls whose result has a type parameter nothing in the
    /// call determined, by the callee's name, the parameter's, and how many
    /// type parameters the callee has.
    pub(super) undetermined_calls: HashMap<SourceSpan, (String, String, usize)>,
    /// The calls of a function a `val` names that give every argument
    /// positionally: such a call checks the arguments the checker cannot
    /// prove where it is, and enters past the function's entry checks.
    pub(super) proven_calls: HashSet<SourceSpan>,
    /// The parameters of each function literal, by index, whose types no
    /// check at run time can establish: a call that passes values the
    /// checker did not prove may not enter it.
    pub(super) uncheckable_parameters: HashMap<SourceSpan, HashMap<usize, Type>>,
    /// The calls that pass values the checker did not prove of the
    /// parameters they reach: through a bare `fn`, or with a spread
    /// argument. Each may enter only a function whose parameters' checks
    /// establish their types.
    pub(super) unchecked_calls: HashSet<SourceSpan>,
    /// Each `import<I>(...)`, by its span, and the interfaces they name, in
    /// the order of their spans.
    pub(super) interface_imports: HashMap<SourceSpan, InterfaceImport>,
    pub(crate) interfaces: Vec<Type>,
    pub(super) function_identities: HashMap<SourceSpan, CallableIdentity>,
    pub(super) foreign_identities: HashMap<SourceSpan, CallableIdentity>,
    pub(crate) foreign_resource_signatures: HashMap<SourceSpan, ForeignResourceSignature>,
    pub(super) match_constraints: HashMap<SourceSpan, Vec<Option<Type>>>,
    /// The type each typed binding inside a list or map pattern names, by
    /// the span of its colon.
    pub(super) pattern_constraints: HashMap<SourceSpan, Type>,
    pub(super) expression_types: HashMap<SourceSpan, Type>,
    /// The runtime checks each site makes: a declaration, an assignment, a
    /// `return`, a `defer`, a function literal for its parameters and its
    /// body's result, a struct construction or copy for its fields, or a
    /// call through a function value for its result.
    pub(super) boundary_checks: HashMap<SourceSpan, Vec<BoundaryCheck>>,
    /// The names `{*}` declarations define, or `None` when one selects from
    /// a map whose entries are not known until it runs.
    pub(super) selected_globals: Option<HashSet<String>>,
    /// What each module the module imports by a literal name exports, by
    /// which an error about an unknown name can say where it is.
    pub(super) import_exports: BTreeMap<String, Vec<String>>,
    /// Each module the module imports that could not be loaded, as one that
    /// does not compile, with why.
    pub(super) unavailable_imports: HashMap<String, Unavailable>,
    /// Source ranges whose unknown types originate in an import that fails at runtime.
    pub(super) deferred_import_values: HashMap<(SourceSpan, SourcePosition), String>,
}

#[derive(Clone, Debug, Default)]
struct SemanticRecords {
    /// For a call whose result an annotation describes, that type.
    expected_results: HashMap<SourceSpan, Type>,
    /// For a name or module member where a function type is expected, that
    /// type, which a declared function may fit through its signatures.
    expected_functions: HashMap<SourceSpan, Type>,
    /// Each `import<I>(...)`, by its span: the interface `I`, and whether
    /// the checker checked the modules' exports against it, their names
    /// being written out.
    interface_imports: HashMap<SourceSpan, (Type, bool)>,
    /// For a function body that is a `match` without a subject, the type of
    /// the arguments it matches.
    implicit_subjects: HashMap<SourceSpan, Type>,
    /// For a function literal that is an argument, the parameter types its
    /// callee expects of it.
    expected_parameters: HashMap<SourceSpan, Vec<Type>>,
    /// The result a function literal argument is expected to give, when the
    /// call's types determine it, which its last value is refined to, as a
    /// list literal to the tuple it makes.
    expected_literal_results: HashMap<SourceSpan, Type>,
    /// For a function literal where a polymorphic type is expected, that
    /// type, whose type parameters the literal takes as its own.
    expected_polys: HashMap<SourceSpan, Type>,
    selected_calls: HashMap<SourceSpan, CallableIdentity>,
    undetermined_calls: HashMap<SourceSpan, (String, String, usize)>,
    /// Whether each call that may skip its callee's entry checks was found
    /// proven every time it was checked: a trial, or a body checked again,
    /// that finds it unproven makes it unproven for good.
    proven_calls: HashMap<SourceSpan, bool>,
    uncheckable_parameters: HashMap<SourceSpan, HashMap<usize, Type>>,
    unchecked_calls: HashSet<SourceSpan>,
    /// For a function literal given with `keys(m)`, which of its parameters
    /// range over `m`'s keys, by position.
    key_parameters: HashMap<SourceSpan, Vec<(usize, KeyPath)>>,
    function_identities: HashMap<SourceSpan, CallableIdentity>,
    foreign_identities: HashMap<SourceSpan, CallableIdentity>,
    foreign_resource_signatures: HashMap<SourceSpan, ForeignResourceSignature>,
    match_constraints: HashMap<SourceSpan, Vec<Option<Type>>>,
    pattern_constraints: HashMap<SourceSpan, Type>,
    expression_types: HashMap<SourceSpan, Type>,
    deferred_import_values: HashMap<(SourceSpan, SourcePosition), String>,
    boundary_checks: HashMap<SourceSpan, Vec<BoundaryCheck>>,
    selected_globals: HashSet<String>,
    unknown_selection: bool,
}

/// A `var` whose first value is `nil`. Its declared type is `nil` with the
/// type of its first assignment written in its scope, which a trial check of
/// that scope finds; with none found, or one of unknown type, it is
/// `any|nil`. `assignments` holds that first assignment, if found.
#[derive(Clone, Debug)]
pub(super) struct NilStart {
    pub(super) site: NilStartSite,
    pub(super) assignments: Rc<Vec<(SourceSpan, Type)>>,
}

/// A `nil`-started `var`, by the span of its declaration and its name.
pub(super) type NilStartSite = (SourceSpan, String);

#[derive(Clone, Debug, Default)]
struct NilStarts {
    /// Present during a trial check: the assignments seen to each `var`.
    trial: Option<HashMap<NilStartSite, Vec<(SourceSpan, Type)>>>,
    /// The assignments trial checks found, for the real check to declare.
    inferred: HashMap<NilStartSite, Rc<Vec<(SourceSpan, Type)>>>,
}

#[derive(Clone, Debug)]
pub(super) struct Environment {
    /// Innermost last. A clone shares every scope and binding, and a scope
    /// or binding is copied when it is first changed (`Rc::make_mut`), so
    /// cloning for a block, branch, or function body costs one pointer per
    /// scope rather than a copy of every binding's type.
    scopes: Vec<Rc<Scope>>,
    type_scopes: Vec<Rc<HashMap<String, TypeMember>>>,
    imports: Rc<ImportSnapshots>,
    /// An unavailable `{*}` import may supply names absent from this scope.
    pub(super) deferred_glob: Option<String>,
    /// The names the module being checked declares at its top level.
    pub(super) module_names: Rc<HashSet<String>>,
    /// The names `{*}` has bound since this was last cleared.
    pub(super) globbed: Vec<String>,
    /// Whether this is the host's `slug.builtin` contract, whose `foreign`
    /// results are proven: the runtime implements them with their types.
    pub(super) builtin_contract: bool,
    records: Rc<RefCell<SemanticRecords>>,
    /// The function body being checked, shared by every environment cloned
    /// within it, such as a match case's, and replaced inside a nested
    /// function. `None` outside any function.
    function: Option<Rc<RefCell<FunctionReturns>>>,
    nil_starts: Rc<RefCell<NilStarts>>,
    /// Which calls and waits may assign which `var`s.
    pub(super) effects: Rc<Effects>,
    /// The name the innermost enclosing `onerror` handler binds to what it
    /// caught, for a non-exhaustive match over it to suggest rethrowing.
    caught: Option<Rc<str>>,
}

/// One lexical scope's bindings, each shared until changed.
type Scope = HashMap<String, Rc<SemanticBinding>>;

/// What a function body's `return` expressions must and do produce.
#[derive(Clone, Debug)]
struct FunctionReturns {
    expected: Option<Type>,
    returned: Vec<Type>,
    /// Each parameter's entry check, by position: its name, the type it is
    /// checked against, and whether that type was inferred. A `recur`
    /// checks its arguments against them, so it need not re-enter them.
    parameters: Vec<Option<(String, Type, bool)>>,
}

impl Environment {
    #[cfg(test)]
    pub(super) fn new() -> Self {
        Self::with_imports_and_session(ImportSnapshots::new(), &SessionSnapshot::default())
    }

    pub(super) fn with_imports_and_session(
        imports: ImportSnapshots,
        session: &SessionSnapshot,
    ) -> Self {
        Self {
            scopes: vec![Rc::new(
                session
                    .bindings
                    .iter()
                    .map(|(name, binding)| (name.clone(), Rc::new(binding.clone())))
                    .collect(),
            )],
            type_scopes: vec![Rc::new(session.types.clone())],
            imports: Rc::new(imports),
            deferred_glob: None,
            module_names: Rc::default(),
            globbed: Vec::new(),
            builtin_contract: false,
            records: Rc::new(RefCell::new(SemanticRecords::default())),
            function: None,
            nil_starts: Rc::new(RefCell::new(NilStarts::default())),
            effects: Rc::default(),
            caught: None,
        }
    }

    /// A copy for a trial check, sharing nothing it could record into with
    /// this environment, in which `nil`-started vars are dynamic, except
    /// those `seed` gives assignments for, and their assignments are logged.
    pub(super) fn trial(&self, seed: HashMap<NilStartSite, Rc<Vec<(SourceSpan, Type)>>>) -> Self {
        let mut trial = self.clone();
        trial.records = Rc::new(RefCell::new(self.records.borrow().clone()));
        trial.function = self
            .function
            .as_ref()
            .map(|function| Rc::new(RefCell::new(function.borrow().clone())));
        trial.nil_starts = Rc::new(RefCell::new(NilStarts {
            trial: Some(HashMap::new()),
            inferred: seed,
        }));
        trial
    }

    /// A copy for checking code on an assumption that may not hold, as a
    /// recursive function's result: it records into copies of what this
    /// environment records into, so nothing it finds remains, and is
    /// otherwise checked as this one is.
    pub(super) fn speculative(&self) -> Self {
        let mut copy = self.clone();
        copy.records = Rc::new(RefCell::new(self.records.borrow().clone()));
        copy.function = self
            .function
            .as_ref()
            .map(|function| Rc::new(RefCell::new(function.borrow().clone())));
        copy.nil_starts = Rc::new(RefCell::new(self.nil_starts.borrow().clone()));
        copy
    }

    pub(super) fn in_trial(&self) -> bool {
        self.nil_starts.borrow().trial.is_some()
    }

    /// The assignments a finished trial logged.
    pub(super) fn trial_assignments(&self) -> HashMap<NilStartSite, Vec<(SourceSpan, Type)>> {
        self.nil_starts.borrow().trial.clone().unwrap_or_default()
    }

    /// Records the assignments a `var` declared at `site` was found to have.
    pub(super) fn infer_nil_start(&self, site: NilStartSite, assignments: Vec<(SourceSpan, Type)>) {
        self.nil_starts
            .borrow_mut()
            .inferred
            .insert(site, Rc::new(assignments));
    }

    /// Logs, during a trial, an assignment of `value_type` to `name`.
    pub(super) fn log_assignment(&self, name: &str, span: &SourceSpan, value_type: &Type) {
        let Some(site) = self
            .lookup(name)
            .and_then(|binding| binding.nil_start.as_ref())
            .map(|start| start.site.clone())
        else {
            return;
        };
        if let Some(trial) = &mut self.nil_starts.borrow_mut().trial {
            trial
                .entry(site)
                .or_default()
                .push((span.clone(), value_type.clone()));
        }
    }

    /// Notes that this scope is an `onerror` handler binding `name` to what
    /// it caught.
    pub(super) fn enter_handler(&mut self, name: &str) {
        self.caught = Some(name.into());
    }

    /// The name the innermost enclosing `onerror` handler binds to what it
    /// caught, while that name still refers to it.
    pub(super) fn caught(&self) -> Option<&str> {
        let name = self.caught.as_deref()?;
        let binding = self.lookup(name)?;
        (binding.value_type == Type::universal() || binding.value_type == Type::Unknown)
            .then_some(name)
    }

    /// Begins checking a function body whose result must conform to
    /// `expected`, when it is declared.
    pub(super) fn enter_function(
        &mut self,
        expected: Option<Type>,
        parameters: Vec<Option<(String, Type, bool)>>,
    ) {
        self.function = Some(Rc::new(RefCell::new(FunctionReturns {
            expected,
            returned: Vec::new(),
            parameters,
        })));
    }

    /// The entry check of the parameter at `index` of the function being
    /// checked, if it has one: its name, type, and whether it was inferred.
    pub(super) fn parameter_check(&self, index: usize) -> Option<(String, Type, bool)> {
        self.function
            .as_ref()
            .and_then(|function| function.borrow().parameters.get(index).cloned().flatten())
    }

    /// The declared result of the function being checked, if any.
    pub(super) fn expected_return(&self) -> Option<Type> {
        self.function
            .as_ref()
            .and_then(|function| function.borrow().expected.clone())
    }

    /// `expected` as a runtime check tests it, with each enum that has
    /// payload cases as the union of the enum, for its fieldless cases, and
    /// its payload cases' structs, which is what its values are.
    fn runtime_check_type(&self, expected: &Type) -> Type {
        let part = |value: &Type| self.runtime_check_type(value);
        match expected {
            // Type arguments are expanded too: a generic struct's check
            // takes its fields' types from them.
            Type::Enum(identity, arguments) => {
                let arguments = arguments.iter().map(part).collect::<Vec<_>>();
                let enum_type = Type::Enum(identity.clone(), arguments.clone());
                let payloads = self.enum_payloads(identity);
                if payloads.is_empty() {
                    return enum_type;
                }
                Type::Union(
                    std::iter::once(enum_type)
                        .chain(payloads.iter().map(|case| {
                            Type::Struct(Some(identity.enum_case(case)), arguments.clone())
                        }))
                        .collect(),
                )
            }
            Type::Struct(identity, arguments) => {
                Type::Struct(identity.clone(), arguments.iter().map(part).collect())
            }
            Type::List(Some(element)) => Type::List(Some(Box::new(part(element)))),
            Type::Map(Some((key, value))) => {
                Type::Map(Some((Box::new(part(key)), Box::new(part(value)))))
            }
            Type::Union(members) => Type::Union(members.iter().map(part).collect()),
            Type::Tuple(elements) => Type::Tuple(elements.iter().map(part).collect()),
            Type::Record {
                fields,
                map,
                closed,
            } => Type::Record {
                fields: fields
                    .iter()
                    .map(|(name, field)| (name.clone(), part(field)))
                    .collect::<Vec<_>>()
                    .into(),
                map: *map,
                closed: *closed,
            },
            other => other.clone(),
        }
    }

    /// Records the type a `return` in the current function produces.
    pub(super) fn record_return(&self, value_type: Type) {
        if let Some(function) = &self.function {
            function.borrow_mut().returned.push(value_type);
        }
    }

    /// The types every `return` in the current function produced.
    pub(super) fn returned_types(&self) -> Vec<Type> {
        self.function
            .as_ref()
            .map(|function| function.borrow().returned.clone())
            .unwrap_or_default()
    }

    /// Installs the contract's export `name`, a function or a schema, as an
    /// implicit builtin, so calls to it and `struct<name>` constraints check
    /// against its declaration.
    pub(super) fn install_implicit_export(&mut self, module: &ModuleSnapshot, name: &str) {
        let Some(binding) = module
            .exports
            .get(name)
            .filter(|binding| !binding.callables.is_empty() || binding.schema_identity.is_some())
        else {
            return;
        };
        let mut binding = binding.clone();
        binding.implicit = true;
        Rc::make_mut(
            self.scopes
                .first_mut()
                .expect("a semantic environment always has a root scope"),
        )
        .insert(name.into(), Rc::new(binding));
    }

    pub(super) fn import_snapshot(&self, name: &str) -> Option<ModuleSnapshot> {
        self.imports.get(name).cloned()
    }

    pub(super) fn enter_scope(&mut self) {
        self.scopes.push(Rc::default());
        self.type_scopes.push(Rc::default());
    }

    /// The innermost scope, to change.
    fn innermost_mut(&mut self) -> &mut Scope {
        Rc::make_mut(
            self.scopes
                .last_mut()
                .expect("a semantic environment always has a scope"),
        )
    }

    /// The innermost scope's binding of `name`, to change, when it has one.
    fn innermost_binding_mut(&mut self, name: &str) -> Option<&mut SemanticBinding> {
        if !self.scopes.last()?.contains_key(name) {
            return None;
        }
        self.innermost_mut().get_mut(name).map(Rc::make_mut)
    }

    #[cfg(test)]
    pub(super) fn leave_scope(&mut self) {
        debug_assert!(self.scopes.len() > 1);
        self.scopes.pop();
        self.type_scopes.pop();
    }

    pub(super) fn declare(&mut self, name: String, binding: SemanticBinding) {
        self.innermost_mut().insert(name, Rc::new(binding));
    }

    pub(super) fn declare_type(&mut self, name: String, member: TypeMember) {
        Rc::make_mut(
            self.type_scopes
                .last_mut()
                .expect("a semantic environment always has a type scope"),
        )
        .insert(name, member);
    }

    pub(super) fn declare_callable(
        &mut self,
        name: String,
        signature: CallableSignature,
        span: &SourceSpan,
    ) -> Result<(), super::SourceError> {
        let scope = self.innermost_mut();
        let Some(existing) = scope.get_mut(&name).map(Rc::make_mut) else {
            scope.insert(name, Rc::new(SemanticBinding::callable(signature)));
            return Ok(());
        };
        if existing.callables.is_empty() || existing.implicit {
            *existing = SemanticBinding::callable(signature);
            return Ok(());
        }
        if existing.held {
            return Err(super::SourceError::semantic(
                super::SourceErrorCode::DuplicateName,
                format!(
                    "`{name}` is both declared as a function and bound to a function value: \
                     the two do not join as overloads, since one replaces the other when \
                     it runs, so rename one of them"
                ),
                span.clone(),
            ));
        }
        if existing
            .callables
            .iter()
            .any(|candidate| candidate.has_same_input(&signature))
        {
            return Err(super::SourceError::semantic(
                super::SourceErrorCode::DuplicateSignature,
                format!("duplicate callable signature for `{name}`"),
                span.clone(),
            ));
        }
        existing.callables.push(signature);
        Ok(())
    }

    pub(super) fn update_callable_result(
        &mut self,
        name: &str,
        identity: &CallableIdentity,
        result: Type,
    ) {
        let Some(binding) = self.innermost_binding_mut(name) else {
            return;
        };
        if let Some(signature) = binding
            .callables
            .iter_mut()
            .find(|signature| signature.identity() == *identity)
        {
            signature.result = result;
            binding.value_type = function_value_type(signature);
        }
    }

    /// Makes the named binding a `var` whose declared type is its current
    /// one, except that a `nil` initializer declares `nil` with the type of
    /// the first assignment a trial check found, or else `any|nil`: `nil`
    /// there means no value yet, not a value that is always `nil`.
    pub(super) fn declare_mutable(
        &mut self,
        name: &str,
        declaration: &SourceSpan,
        annotated: bool,
    ) {
        let in_trial = self.in_trial();
        let site = (declaration.clone(), name.to_string());
        let inferred = self.nil_starts.borrow().inferred.get(&site).cloned();
        if let Some(binding) = self.innermost_binding_mut(name) {
            if binding.value_type == Type::Nil {
                let assignments = inferred.unwrap_or_default();
                binding.value_type = if assignments.is_empty() && in_trial {
                    Type::Unknown
                } else if assignments.is_empty() {
                    Type::universal()
                } else {
                    Type::union(
                        std::iter::once(Type::Nil)
                            .chain(assignments.iter().map(|(_, value_type)| value_type.clone())),
                    )
                };
                binding.nil_start = Some(NilStart { site, assignments });
            }
            // What was known of each member of the first value is not known
            // of a later one, so its members are read from its type alone. A
            // module is never assigned another value's members.
            if !binding.module_binding {
                binding.members.clear();
            }
            // A `var`'s later values need not keep its first value's length,
            // but a record keeps its fields, unless an annotation says
            // otherwise.
            if !annotated {
                binding.value_type = binding.value_type.widen_for_var();
            }
            binding.declared = Some(binding.value_type.clone());
            binding.site = Some(Rc::new((declaration.clone(), name.to_string())));
        }
    }

    /// Forgets what is known of each `var` the call at `call` may assign.
    pub(super) fn forget_after_call(&mut self, call: &SourceSpan) {
        let effects = Rc::clone(&self.effects);
        let ended = Ended {
            at: call.clone(),
            waited: false,
        };
        self.forget_where(Some(&ended), |site| {
            site.is_none_or(|site| effects.call_assigns(call, site))
        });
    }

    /// Forgets what is known of each `var` another task may assign while this
    /// one waits.
    pub(super) fn forget_after_wait(&mut self, wait: &SourceSpan) {
        let effects = Rc::clone(&self.effects);
        let ended = Ended {
            at: wait.clone(),
            waited: true,
        };
        self.forget_where(Some(&ended), |site| {
            site.is_none_or(|site| effects.wait_assigns(site))
        });
    }

    /// Forgets what is known of the `var` `name`.
    pub(super) fn forget_var(&mut self, name: &str) {
        if let Some(binding) = self.lookup_mut(name)
            && let Some(declared) = binding.declared.clone()
        {
            binding.value_type = declared;
        }
    }

    /// The names of the `var`s in scope.
    pub(super) fn var_names(&self) -> Vec<String> {
        self.scopes
            .iter()
            .flat_map(|scope| scope.iter())
            .filter(|(_, binding)| binding.declared.is_some())
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Carries into this environment what `copy`, checked from a copy of it,
    /// assigned or forgot of its `var`s: code that may or may not run.
    pub(super) fn carry_vars(&mut self, copy: &Self) {
        for (index, scope) in self.scopes.iter_mut().enumerate() {
            let Some(other) = copy.scopes.get(index) else {
                continue;
            };
            if Rc::ptr_eq(scope, other) {
                continue;
            }
            let changed = scope
                .iter()
                .filter(|(_, binding)| binding.declared.is_some())
                .filter_map(|(name, binding)| {
                    let other = other.get(name)?;
                    (other.value_type != binding.value_type).then(|| {
                        let joined =
                            Type::union([binding.value_type.clone(), other.value_type.clone()]);
                        (name.clone(), joined, other.ended.clone())
                    })
                })
                .collect::<Vec<_>>();
            if changed.is_empty() {
                continue;
            }
            let scope = Rc::make_mut(scope);
            for (name, value_type, ended) in changed {
                let binding = Rc::make_mut(scope.get_mut(&name).expect("read from this scope"));
                binding.value_type = value_type;
                binding.ended = ended.or_else(|| binding.ended.take());
            }
        }
    }

    /// Forgets what assignments and nil tests established about every `var`
    /// in scope, as a nested function must: it may run after any later
    /// assignment.
    pub(super) fn forget_mutable_facts(&mut self) {
        self.forget_where(None, |_| true);
    }

    fn forget_where(&mut self, ended: Option<&Ended>, forgets: impl Fn(Option<&VarSite>) -> bool) {
        let established = |binding: &SemanticBinding| {
            binding
                .declared
                .as_ref()
                .is_some_and(|declared| *declared != binding.value_type)
                && forgets(binding.site.as_deref())
        };
        for scope in &mut self.scopes {
            if !scope.values().any(|binding| established(binding)) {
                continue;
            }
            for binding in Rc::make_mut(scope).values_mut() {
                if established(binding) {
                    let binding = Rc::make_mut(binding);
                    binding.value_type = binding
                        .declared
                        .clone()
                        .expect("an established fact is about a declared var");
                    binding.ended = ended.cloned().map(Box::new);
                }
            }
        }
    }

    /// The binding of `name` in the innermost scope only.
    pub(super) fn lookup_in_scope(&self, name: &str) -> Option<&SemanticBinding> {
        self.scopes.last()?.get(name).map(Rc::as_ref)
    }

    pub(super) fn lookup(&self, name: &str) -> Option<&SemanticBinding> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name))
            .map(Rc::as_ref)
    }

    /// The binding of `name`, to change: its scope and the binding are
    /// copied first when another environment shares them.
    pub(super) fn lookup_mut(&mut self, name: &str) -> Option<&mut SemanticBinding> {
        let scope = self
            .scopes
            .iter_mut()
            .rev()
            .find(|scope| scope.contains_key(name))?;
        Rc::make_mut(scope).get_mut(name).map(Rc::make_mut)
    }

    pub(super) fn schema_by_identity(&self, identity: &SchemaIdentity) -> Option<SemanticBinding> {
        self.scopes
            .iter()
            .rev()
            .flat_map(|scope| scope.values())
            .find_map(|binding| find_schema_binding(binding, identity))
    }

    pub(super) fn resource_type(&self, name: &str) -> Option<ResourceIdentity> {
        if let Some((module, type_name)) = name.split_once('.') {
            return self
                .lookup(module)
                .filter(|binding| binding.module_binding)
                .and_then(|binding| binding.type_members.get(type_name))
                .and_then(|member| match member {
                    TypeMember::Resource(identity) => Some(identity.clone()),
                    TypeMember::Enum { .. }
                    | TypeMember::Alias(_)
                    | TypeMember::GenericAlias { .. } => None,
                });
        }
        self.type_scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name))
            .and_then(|member| match member {
                TypeMember::Resource(identity) => Some(identity.clone()),
                TypeMember::Enum { .. }
                | TypeMember::Alias(_)
                | TypeMember::GenericAlias { .. } => None,
            })
    }

    pub(super) fn type_member(&self, name: &str) -> Option<&TypeMember> {
        if let Some((module, type_name)) = name.split_once('.') {
            return self
                .lookup(module)
                .filter(|binding| binding.module_binding)
                .and_then(|binding| binding.type_members.get(type_name));
        }
        self.type_scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name))
    }

    pub(super) fn enum_cases(&self, identity: &EnumIdentity) -> Option<Vec<String>> {
        self.enum_member(identity).map(|(cases, _)| cases)
    }

    /// The cases of the enum `identity` names that carry a payload.
    pub(super) fn enum_payloads(&self, identity: &EnumIdentity) -> Vec<String> {
        self.enum_member(identity)
            .map(|(_, payloads)| payloads)
            .unwrap_or_default()
    }

    fn enum_member(&self, identity: &EnumIdentity) -> Option<(Vec<String>, Vec<String>)> {
        self.type_scopes
            .iter()
            .rev()
            .flat_map(|scope| scope.values())
            .chain(
                self.scopes
                    .iter()
                    .rev()
                    .flat_map(|scope| scope.values())
                    .flat_map(|binding| binding.type_members.values()),
            )
            .find_map(|member| match member {
                TypeMember::Enum {
                    identity: candidate,
                    cases,
                    payloads,
                    ..
                } if candidate == identity => Some((cases.clone(), payloads.clone())),
                TypeMember::Resource(_)
                | TypeMember::Enum { .. }
                | TypeMember::Alias(_)
                | TypeMember::GenericAlias { .. } => None,
            })
    }

    pub(super) fn resolve_resource_type(
        &self,
        name: &str,
        span: &SourceSpan,
    ) -> Result<ResourceIdentity, super::SourceError> {
        if let Some((module, type_name)) = name.split_once('.') {
            let binding = self.lookup(module).ok_or_else(|| {
                super::SourceError::semantic(
                    super::SourceErrorCode::UnknownName,
                    format!("unknown module binding `{module}`"),
                    span.clone(),
                )
            })?;
            if let Some(unavailable) = &binding.unavailable_module {
                return Err(self.unavailable_type_error(name, module, unavailable, span));
            }
            if !binding.module_binding {
                return Err(super::SourceError::semantic(
                    super::SourceErrorCode::UnknownType,
                    format!("type prefix `{module}` is not a module binding"),
                    span.clone(),
                ));
            }
            return binding
                .type_members
                .get(type_name)
                .and_then(|member| match member {
                    TypeMember::Resource(identity) => Some(identity.clone()),
                    TypeMember::Enum { .. }
                    | TypeMember::Alias(_)
                    | TypeMember::GenericAlias { .. } => None,
                })
                .ok_or_else(|| {
                    super::SourceError::semantic(
                        super::SourceErrorCode::UnknownType,
                        format!("unknown type `{name}`"),
                        span.clone(),
                    )
                });
        }
        self.resource_type(name).ok_or_else(|| {
            let message = if self
                .lookup(name)
                .is_some_and(|binding| binding.schema_identity.is_some())
            {
                format!("`{name}` is a struct schema, not a type; write `struct<{name}>`")
            } else if name == "chan" {
                super::semantic::CHAN_IS_NOT_A_TYPE.to_string()
            } else {
                format!("unknown type `{name}`")
            };
            super::SourceError::semantic(super::SourceErrorCode::UnknownType, message, span.clone())
        })
    }

    /// The types bindings may have after two branches, `left` and `right`,
    /// rejoin: each binding's type is the union of its types in them, since
    /// either may have run. A binding a branch assigned is not left at its
    /// type from before the branch, which that assignment may have changed.
    pub(super) fn merge_compatible_types(&mut self, left: &Self, right: &Self) {
        // A block, or the only branch that continues.
        let one_path = core::ptr::eq(left, right);
        for (index, scope) in self.scopes.iter_mut().enumerate() {
            let (Some(left_scope), Some(right_scope)) =
                (left.scopes.get(index), right.scopes.get(index))
            else {
                continue;
            };
            // A scope neither branch changed is still this one.
            if Rc::ptr_eq(scope, left_scope) && Rc::ptr_eq(scope, right_scope) {
                continue;
            }
            let merged = scope
                .iter()
                .filter_map(|(name, binding)| {
                    let (Some(left), Some(right)) = (left_scope.get(name), right_scope.get(name))
                    else {
                        return None;
                    };
                    if Rc::ptr_eq(binding, left) && Rc::ptr_eq(binding, right) {
                        return None;
                    }
                    let value_type = if left.value_type == right.value_type {
                        left.value_type.clone()
                    } else {
                        Type::union([left.value_type.clone(), right.value_type.clone()])
                    };
                    // A member fact holds after the branches only when each
                    // one that continues established it.
                    let member_facts = left
                        .member_facts
                        .iter()
                        .filter(|(key, value_type)| {
                            right.member_facts.get(*key) == Some(*value_type)
                        })
                        .map(|(key, value_type)| (key.clone(), value_type.clone()))
                        .collect::<HashMap<_, _>>();
                    // Where two branches rejoin, a test made inside one is
                    // over anyway, so what ended it there explains nothing
                    // after them.
                    let carries = one_path
                        || binding.ended.is_some()
                        || binding.declared.as_ref() != Some(&binding.value_type);
                    let ended = carries
                        .then(|| right.ended.clone().or_else(|| left.ended.clone()))
                        .flatten();
                    let newly_ended = binding.ended.is_none() && ended.is_some();
                    (binding.value_type != value_type
                        || binding.member_facts != member_facts
                        || newly_ended)
                        .then(|| (name.clone(), value_type, member_facts, ended))
                })
                .collect::<Vec<_>>();
            if merged.is_empty() {
                continue;
            }
            let scope = Rc::make_mut(scope);
            for (name, value_type, member_facts, ended) in merged {
                let binding = Rc::make_mut(scope.get_mut(&name).expect("merged from this scope"));
                binding.ended = ended.or_else(|| binding.ended.take());
                binding.value_type = value_type;
                binding.member_facts = member_facts;
            }
        }
    }

    /// Merge the environments that can reach a control-flow continuation.
    /// Returns whether at least one input environment survives.
    pub(super) fn merge_reachable_types(
        &mut self,
        left: Option<&Self>,
        right: Option<&Self>,
    ) -> bool {
        match (left, right) {
            (Some(left), Some(right)) => {
                self.merge_compatible_types(left, right);
                true
            }
            (Some(environment), None) | (None, Some(environment)) => {
                self.merge_compatible_types(environment, environment);
                true
            }
            (None, None) => false,
        }
    }

    pub(super) fn import(&self, name: &str) -> Option<&ModuleSnapshot> {
        self.imports.get(name)
    }

    /// Why import `name` has no snapshot here, when it has none.
    /// The error for `name`, a type named through the import `module` of
    /// `unavailable`, which has none. For a module that does not compile,
    /// that is its own error: what is wrong is there, not at the name.
    pub(super) fn unavailable_type_error(
        &self,
        name: &str,
        module: &str,
        unavailable: &str,
        span: &SourceSpan,
    ) -> super::SourceError {
        let reason = self.unavailable_import(unavailable);
        if let Some(Unavailable::DoesNotCompile(error)) = reason {
            return (**error).clone();
        }
        let reason = reason.map_or_else(
            || "it cannot be loaded, it does not compile, or it imports this module".into(),
            ToString::to_string,
        );
        super::SourceError::semantic(
            super::SourceErrorCode::UnknownType,
            format!(
                "`{name}` cannot be resolved: module `{unavailable}`, imported as \
                 `{module}`, has no types here, because {reason}"
            ),
            span.clone(),
        )
    }

    pub(super) fn unavailable_import(&self, name: &str) -> Option<&Unavailable> {
        self.imports.unavailable(name)
    }

    /// Notes that the parameters at `parameters`' positions of the function
    /// literal at `span` range over the keys of those maps.
    pub(super) fn record_key_parameters(
        &self,
        span: SourceSpan,
        parameters: Vec<(usize, KeyPath)>,
    ) {
        self.records
            .borrow_mut()
            .key_parameters
            .insert(span, parameters);
    }

    /// The map whose keys parameter `index` of the function literal at
    /// `span` ranges over, if it does.
    pub(super) fn key_parameter(&self, span: &SourceSpan, index: usize) -> Option<KeyPath> {
        self.records
            .borrow()
            .key_parameters
            .get(span)?
            .iter()
            .find(|(position, _)| *position == index)
            .map(|(_, path)| path.clone())
    }

    /// Notes whether the call at `span` was proven, this time it is checked,
    /// to pass every one of its callee's entry checks.
    /// Records that the parameter at `index` of the function literal at
    /// `span` is of `value_type`, which no check at run time can establish.
    pub(super) fn record_uncheckable_parameter(
        &self,
        span: &SourceSpan,
        index: usize,
        value_type: &Type,
    ) {
        if self.in_trial() {
            return;
        }
        self.records
            .borrow_mut()
            .uncheckable_parameters
            .entry(span.clone())
            .or_default()
            .insert(index, value_type.clone());
    }

    /// Records that the call at `span` passes values the checker did not
    /// prove of the parameters they reach.
    pub(super) fn record_unchecked_call(&self, span: &SourceSpan) {
        if !self.in_trial() {
            self.records
                .borrow_mut()
                .unchecked_calls
                .insert(span.clone());
        }
    }

    pub(super) fn record_proven_call(&self, span: SourceSpan, proven: bool) {
        let mut records = self.records.borrow_mut();
        let entry = records.proven_calls.entry(span).or_insert(true);
        *entry &= proven;
    }

    /// Records whether the generic call at `span` leaves a type parameter of
    /// its result undetermined, as `chan(1)` does `chan`'s `T`. A body
    /// checked again decides, as it knows more.
    pub(super) fn record_undetermined(
        &self,
        span: &SourceSpan,
        undetermined: Option<(String, String, usize)>,
    ) {
        if self.in_trial() {
            return;
        }
        let mut records = self.records.borrow_mut();
        match undetermined {
            Some(found) => {
                records.undetermined_calls.insert(span.clone(), found);
            }
            None => {
                records.undetermined_calls.remove(span);
            }
        }
    }

    pub(super) fn record_selected_call(&self, span: SourceSpan, identity: CallableIdentity) {
        self.records
            .borrow_mut()
            .selected_calls
            .insert(span, identity);
    }

    pub(super) fn record_function(&self, span: SourceSpan, identity: CallableIdentity) {
        self.records
            .borrow_mut()
            .function_identities
            .insert(span, identity);
    }

    pub(super) fn record_foreign(
        &self,
        span: SourceSpan,
        identity: CallableIdentity,
        resource_signature: ForeignResourceSignature,
    ) {
        let mut records = self.records.borrow_mut();
        records.foreign_identities.insert(span.clone(), identity);
        records
            .foreign_resource_signatures
            .insert(span, resource_signature);
    }

    /// Records the type `value_type` a typed binding inside a pattern names,
    /// at its colon's `span`.
    pub(super) fn record_pattern_constraint(&self, span: SourceSpan, value_type: Type) {
        self.records
            .borrow_mut()
            .pattern_constraints
            .insert(span, value_type);
    }

    /// The type the typed binding at `span` names, once it is checked.
    pub(super) fn pattern_constraint(&self, span: &SourceSpan) -> Option<Type> {
        self.records.borrow().pattern_constraints.get(span).cloned()
    }

    pub(super) fn record_match_constraints(
        &self,
        span: SourceSpan,
        constraints: Vec<Option<Type>>,
    ) {
        self.records
            .borrow_mut()
            .match_constraints
            .insert(span, constraints);
    }

    /// Records the type of the arguments the subject-less `match` at `span`
    /// matches, as a function's body.
    pub(super) fn record_implicit_subject(&self, span: SourceSpan, value_type: Type) {
        self.records
            .borrow_mut()
            .implicit_subjects
            .insert(span, value_type);
    }

    /// The type of the arguments the subject-less `match` at `span` matches.
    pub(super) fn implicit_subject(&self, span: &SourceSpan) -> Option<Type> {
        self.records.borrow().implicit_subjects.get(span).cloned()
    }

    /// Records the type an annotation gives the result of the call at `span`.
    pub(super) fn expect_result(&self, span: SourceSpan, value_type: Type) {
        self.records
            .borrow_mut()
            .expected_results
            .insert(span, value_type);
    }

    /// The type an annotation gives the result of the call at `span`.
    pub(super) fn expected_result(&self, span: &SourceSpan) -> Option<Type> {
        self.records.borrow().expected_results.get(span).cloned()
    }

    /// Records the import at `span` of the interface `interface`, which
    /// the checker checked when `checked`.
    pub(super) fn record_interface_import(&self, span: SourceSpan, interface: Type, checked: bool) {
        self.records
            .borrow_mut()
            .interface_imports
            .insert(span, (interface, checked));
    }

    /// Records the type, with function members, expected of the name or
    /// module member at `span`.
    pub(super) fn expect_function(&self, span: SourceSpan, value_type: Type) {
        self.records
            .borrow_mut()
            .expected_functions
            .insert(span, value_type);
    }

    /// The type, with function members, expected of the name or module
    /// member at `span`.
    pub(super) fn expected_function(&self, span: &SourceSpan) -> Option<Type> {
        self.records.borrow().expected_functions.get(span).cloned()
    }

    /// Records the parameter types expected of the function literal at
    /// `span`, as an argument.
    pub(super) fn expect_parameters(&self, span: SourceSpan, types: Vec<Type>) {
        self.records
            .borrow_mut()
            .expected_parameters
            .insert(span, types);
    }

    /// Records the polymorphic type expected of the function literal at
    /// `span`.
    pub(super) fn expect_poly(&self, span: SourceSpan, poly: Type) {
        self.records.borrow_mut().expected_polys.insert(span, poly);
    }

    /// The polymorphic type expected of the function literal at `span`.
    pub(super) fn expected_poly(&self, span: &SourceSpan) -> Option<Type> {
        self.records.borrow().expected_polys.get(span).cloned()
    }

    /// Records the result expected of the function literal at `span`.
    pub(super) fn expect_literal_result(&self, span: SourceSpan, result: Type) {
        self.records
            .borrow_mut()
            .expected_literal_results
            .insert(span, result);
    }

    /// The result expected of the function literal at `span`, if known.
    pub(super) fn expected_literal_result(&self, span: &SourceSpan) -> Option<Type> {
        self.records
            .borrow()
            .expected_literal_results
            .get(span)
            .cloned()
    }

    /// The parameter types expected of the function literal at `span`.
    pub(super) fn expected_parameters(&self, span: &SourceSpan) -> Option<Vec<Type>> {
        self.records.borrow().expected_parameters.get(span).cloned()
    }

    /// The type last recorded for the expression at `span`.
    pub(super) fn recorded_expression_type(&self, span: &SourceSpan) -> Option<Type> {
        self.records.borrow().expression_types.get(span).cloned()
    }

    pub(super) fn record_expression_type(&self, span: SourceSpan, value_type: Type) {
        self.records
            .borrow_mut()
            .expression_types
            .insert(span, value_type);
    }

    pub(super) fn has_unavailable_imports(&self) -> bool {
        !self.imports.unavailable.is_empty()
    }

    pub(super) fn deferred_import_value(&self, expression: &Expr) -> Option<String> {
        self.records
            .borrow()
            .deferred_import_values
            .get(&(expression.span.clone(), expression.end))
            .cloned()
    }

    pub(super) fn record_deferred_import_value(&self, expression: &Expr, module: Option<String>) {
        let mut records = self.records.borrow_mut();
        let key = (expression.span.clone(), expression.end);
        if let Some(module) = module {
            records.deferred_import_values.insert(key, module);
        } else {
            records.deferred_import_values.remove(&key);
        }
    }

    /// Records that the site at `site` checks its value, of type `actual`,
    /// against `expected` when it runs, unless the checker proved it
    /// conforms. A trial check records nothing: the check that follows it
    /// does.
    pub(super) fn record_boundary_check(
        &self,
        site: &SourceSpan,
        actual: &Type,
        expected: &Type,
        place: CheckPlace,
    ) {
        if self.in_trial() || actual.is_proven_assignable_to(expected) {
            return;
        }
        let check = BoundaryCheck {
            expected: expected.clone(),
            place,
            runtime: self.runtime_check_type(expected),
        };
        let mut records = self.records.borrow_mut();
        let checks = records.boundary_checks.entry(site.clone()).or_default();
        if !checks.contains(&check) {
            checks.push(check);
        }
    }

    /// Records the names a `{*}` declaration defines, or, with `None`, that
    /// they are not known until it runs.
    pub(super) fn record_selection<'a>(&self, names: Option<impl Iterator<Item = &'a String>>) {
        let mut records = self.records.borrow_mut();
        match names {
            Some(names) => records.selected_globals.extend(names.cloned()),
            None => records.unknown_selection = true,
        }
    }

    pub(super) fn analysis(&self, snapshot: ModuleSnapshot) -> SemanticAnalysis {
        let records = self.records.borrow();
        let boundary_checks = records.boundary_checks.clone();
        let mut interface_spans = records.interface_imports.keys().collect::<Vec<_>>();
        interface_spans.sort_by_key(|span| (span.path.clone(), span.line, span.column));
        let mut interfaces = Vec::new();
        let mut interface_imports = HashMap::new();
        for span in interface_spans {
            let (interface, checked) = &records.interface_imports[span];
            let fields = match interface.unfolded() {
                Type::Record { fields, .. } => {
                    fields.iter().map(|(name, _)| name.clone()).collect()
                }
                _ => Vec::new(),
            };
            interface_imports.insert(
                span.clone(),
                InterfaceImport {
                    id: interfaces.len(),
                    fields,
                    checked: *checked,
                },
            );
            interfaces.push(interface.clone());
        }
        SemanticAnalysis {
            snapshot,
            session_snapshot: self.session_snapshot(),
            interface_imports,
            interfaces,
            selected_calls: records.selected_calls.clone(),
            undetermined_calls: records.undetermined_calls.clone(),
            proven_calls: records
                .proven_calls
                .iter()
                .filter(|(_, proven)| **proven)
                .map(|(span, _)| span.clone())
                .collect(),
            uncheckable_parameters: records.uncheckable_parameters.clone(),
            unchecked_calls: records.unchecked_calls.clone(),
            function_identities: records.function_identities.clone(),
            foreign_identities: records.foreign_identities.clone(),
            foreign_resource_signatures: records.foreign_resource_signatures.clone(),
            match_constraints: records.match_constraints.clone(),
            pattern_constraints: records.pattern_constraints.clone(),
            expression_types: records.expression_types.clone(),
            boundary_checks,
            selected_globals: (!records.unknown_selection)
                .then(|| records.selected_globals.clone()),
            import_exports: self.imports.exports(),
            unavailable_imports: self.imports.unavailable.clone(),
            deferred_import_values: records.deferred_import_values.clone(),
        }
    }

    fn session_snapshot(&self) -> SessionSnapshot {
        SessionSnapshot {
            bindings: self
                .scopes
                .first()
                .map(|scope| {
                    scope
                        .iter()
                        .map(|(name, binding)| (name.clone(), SemanticBinding::clone(binding)))
                        .collect()
                })
                .unwrap_or_default(),
            types: self
                .type_scopes
                .first()
                .map(|scope| HashMap::clone(scope))
                .unwrap_or_default(),
        }
    }
}

fn find_schema_binding(
    binding: &SemanticBinding,
    identity: &SchemaIdentity,
) -> Option<SemanticBinding> {
    if binding
        .schema_identity
        .as_ref()
        .is_some_and(|schema| schema == identity)
    {
        return Some(binding.clone());
    }
    binding
        .members
        .values()
        .chain(&binding.schemas)
        .find_map(|member| find_schema_binding(member, identity))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signature(input: Type, result: Type) -> CallableSignature {
        CallableSignature {
            generic_arity: 0,
            generic_base: 0,
            type_parameter_names: Vec::new(),
            parameters: vec![CallableParameter {
                label: Some("value".into()),
                value_type: input,
                has_default: false,
                variadic: false,
                inferred: false,
            }],
            result,
            result_unproven: false,
            bounds: Vec::new(),
        }
    }

    #[test]
    fn lexical_bindings_shadow_and_restore_callable_sets() {
        let mut environment = Environment::new();
        environment.declare(
            "render".into(),
            SemanticBinding::callable(signature(Type::Str, Type::Str)),
        );
        environment.enter_scope();
        environment.declare("render".into(), SemanticBinding::value(Type::Num));
        assert!(environment.lookup("render").unwrap().callables.is_empty());
        environment.leave_scope();
        assert_eq!(environment.lookup("render").unwrap().callables.len(), 1);
    }

    #[test]
    fn result_types_do_not_participate_in_callable_identity() {
        let left = signature(Type::Str, Type::Str);
        let right = signature(Type::Str, Type::Num);
        assert!(left.has_same_input(&right));
    }
}
