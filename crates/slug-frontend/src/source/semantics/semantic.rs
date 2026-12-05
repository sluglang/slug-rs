use std::{
    collections::HashMap,
    fmt,
    hash::{Hash, Hasher},
};

use slug_vm::SourceSpan;

use super::{SourceError, SourceErrorCode, ast::TypeAnnotation, environment::Environment};

/// Private identity shared by nominal source declarations.
///
/// `declaration_path` and `declaration_name` identify the declaration; `name`
/// is the spelling visible at the current use site and may therefore differ
/// after an import.
#[derive(Clone, Debug)]
pub(super) struct NominalIdentity {
    declaration_path: String,
    declaration_name: String,
    pub(super) name: String,
    runtime_module: Option<String>,
}

impl NominalIdentity {
    pub(super) fn declared(path: impl Into<String>, name: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            declaration_path: path.into(),
            declaration_name: name.clone(),
            name,
            runtime_module: None,
        }
    }

    fn unresolved(name: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            declaration_path: String::new(),
            declaration_name: name.clone(),
            name,
            runtime_module: None,
        }
    }

    /// Where a program declared the schema this identity names: its
    /// `struct` expression's path, line, and column, which the runtime keeps
    /// with the schema. `None` for a payload case's schema, which its enum
    /// declares, and for a schema not resolved.
    pub(super) fn declaration_position(&self) -> Option<(&str, u32, u32)> {
        if self.declaration_name != "<schema>" {
            return None;
        }
        let mut parts = self.declaration_path.rsplitn(3, ':');
        let column = parts.next()?.parse().ok()?;
        let line = parts.next()?.parse().ok()?;
        Some((parts.next()?, line, column))
    }

    pub(super) fn is_unresolved(&self) -> bool {
        self.declaration_path.is_empty()
    }

    /// The schema identity of this enum's payload case `case`: the enum's,
    /// qualified by the case, as `Result.Ok`.
    pub(super) fn enum_case(&self, case: &str) -> Self {
        Self {
            declaration_path: self.declaration_path.clone(),
            declaration_name: format!("{}.{case}", self.declaration_name),
            name: format!("{}.{case}", self.name),
            runtime_module: self.runtime_module.clone(),
        }
    }

    /// For an enum payload case's schema, the enum's identity.
    pub(super) fn case_enum(&self) -> Option<Self> {
        let (declaration_name, _) = self.declaration_name.rsplit_once('.')?;
        Some(Self {
            declaration_path: self.declaration_path.clone(),
            declaration_name: declaration_name.to_owned(),
            name: self
                .name
                .rsplit_once('.')
                .map_or(declaration_name, |(name, _)| name)
                .to_owned(),
            runtime_module: self.runtime_module.clone(),
        })
    }

    pub(super) fn runtime_module(&self) -> &str {
        self.runtime_module
            .as_deref()
            .unwrap_or(&self.declaration_path)
    }

    pub(super) fn explicit_runtime_module(&self) -> Option<&str> {
        self.runtime_module.as_deref()
    }

    pub(super) fn set_runtime_module(&mut self, module: String) {
        self.runtime_module = Some(module);
    }

    fn diagnostic_name(&self) -> String {
        let module = std::path::Path::new(&self.declaration_path)
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or(&self.declaration_path);
        format!("{module}.{}", self.name)
    }
}

impl PartialEq for NominalIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.declaration_path == other.declaration_path
            && self.declaration_name == other.declaration_name
    }
}

impl Eq for NominalIdentity {}

impl Hash for NominalIdentity {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.declaration_path.hash(state);
        self.declaration_name.hash(state);
    }
}

pub(super) type SchemaIdentity = NominalIdentity;
pub(super) type ResourceIdentity = NominalIdentity;
pub(super) type EnumIdentity = NominalIdentity;

#[derive(Debug, Eq, PartialEq, Hash)]
pub(super) enum Type {
    /// Internal bottom type for expressions that cannot produce a value.
    Never,
    Unknown,
    Any,
    Nil,
    Bool,
    Num,
    Str,
    /// A string literal type, as `"potion"`: the one string it names. It is
    /// a `str`.
    Text(String),
    /// A whole number literal type: the type of that one number.
    Number(i64),
    Bytes,
    Resource(ResourceIdentity),
    /// An enum's values; for a generic enum, with its type arguments, empty
    /// when they are unknown.
    Enum(EnumIdentity, Vec<Type>),
    List(Option<Box<Type>>),
    Map(Option<(Box<Type>, Box<Type>)>),
    Function(Option<Vec<Type>>),
    Task(Option<Box<Type>>),
    Channel(Option<Box<Type>>),
    Schema,
    /// A struct of the schema the identity names, or of any schema; for a
    /// generic schema, with its type arguments, empty when they are unknown.
    Struct(Option<SchemaIdentity>, Vec<Type>),
    Tuple(Vec<Type>),
    /// A record type, as `{name: str}`: a map whose value at each field's
    /// string key, or a struct whose field of that name, conforms to the
    /// field's type, whatever other keys or fields it has. Fields are sorted
    /// by name; build one with [`Type::record`]. With `map`, the type of a
    /// map literal: a map whose keys are exactly these strings.
    /// The fields are shared, so a large record type, as a program's state,
    /// clones in constant time.
    Record {
        fields: std::rc::Rc<Vec<(String, Type)>>,
        map: bool,
    },
    Generic(usize),
    Union(Vec<Type>),
    /// A generic alias applied to type arguments, as `Optional<num>`, until
    /// annotation resolution looks the alias up and fills in its body.
    AliasApplication(String, Vec<Type>),
    /// A recursive alias's type: its body, in which `RecursionVar(name)`
    /// stands for the whole type again. It carries its own definition, so it
    /// unfolds without the environment.
    Recursive {
        name: String,
        body: std::rc::Rc<Type>,
    },
    /// Inside a `Recursive` body named `name`, the recursive type itself.
    RecursionVar(String),
}

/// A schema's type parameter count and field types.
type SchemaFields = (usize, HashMap<String, Type>);

std::thread_local! {
    /// The field types of each schema the checker has seen, so a struct type,
    /// which carries only its schema's identity, can be compared with a
    /// record type.
    /// A generic schema's fields refer to its type parameters as
    /// `Type::Generic(i)`; the count is kept with them.
    static SCHEMA_FIELDS: std::cell::RefCell<HashMap<SchemaIdentity, SchemaFields>> =
        std::cell::RefCell::new(HashMap::new());
}

/// Records the field types of the schema `identity` names, for comparing its
/// structs with record types.
pub(super) fn register_schema_fields(
    identity: &SchemaIdentity,
    arity: usize,
    fields: HashMap<String, Type>,
) {
    SCHEMA_FIELDS.with(|schemas| {
        schemas
            .borrow_mut()
            .insert(identity.clone(), (arity, fields));
    });
    // A struct type compares by its schema's fields, so what was decided
    // without them may differ now.
    RECURSIVE_ASSIGNABLE.with(|decided| decided.borrow_mut().clear());
}

/// The field types of a struct of the schema `identity` names, with
/// `arguments` for a generic schema's type parameters, when the checker has
/// seen it.
pub(super) fn schema_fields(
    identity: &SchemaIdentity,
    arguments: &[Type],
) -> Option<HashMap<String, Type>> {
    let (arity, fields) = SCHEMA_FIELDS.with(|schemas| schemas.borrow().get(identity).cloned())?;
    Some(instantiate_fields(arity, fields, arguments))
}

/// The fields of a struct of the schema `identity` whose declared types use
/// a type parameter, each with `arguments` for the parameters and sorted by
/// name: what a check of `S<A>` tests beyond the struct's schema. None when
/// there are no arguments or the checker has not seen the schema.
pub(super) fn parameterized_fields(
    identity: &SchemaIdentity,
    arguments: &[Type],
) -> Vec<(String, Type)> {
    if arguments.is_empty() {
        return Vec::new();
    }
    let Some((arity, fields)) =
        SCHEMA_FIELDS.with(|schemas| schemas.borrow().get(identity).cloned())
    else {
        return Vec::new();
    };
    let parameterized = fields
        .iter()
        .filter(|(_, field)| uses_type_parameter(field))
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    let instantiated = instantiate_fields(arity, fields, arguments);
    let mut fields = parameterized
        .into_iter()
        .filter_map(|name| instantiated.get(&name).cloned().map(|field| (name, field)))
        .collect::<Vec<_>>();
    fields.sort_by(|(left, _), (right, _)| left.cmp(right));
    fields
}

/// Whether `value_type` mentions a type parameter.
fn uses_type_parameter(value_type: &Type) -> bool {
    match value_type {
        Type::Generic(_) => true,
        Type::List(Some(value)) | Type::Task(Some(value)) | Type::Channel(Some(value)) => {
            uses_type_parameter(value)
        }
        Type::Map(Some((key, value))) => uses_type_parameter(key) || uses_type_parameter(value),
        Type::Function(Some(values))
        | Type::Tuple(values)
        | Type::Union(values)
        | Type::AliasApplication(_, values)
        | Type::Struct(_, values)
        | Type::Enum(_, values) => values.iter().any(uses_type_parameter),
        Type::Record { fields, .. } => fields.iter().any(|(_, field)| uses_type_parameter(field)),
        Type::Recursive { body, .. } => uses_type_parameter(body),
        _ => false,
    }
}

/// A generic schema's `fields` with `arguments` for its `arity` type
/// parameters, each unknown when it is not given.
pub(super) fn instantiate_fields<K: Eq + Hash>(
    arity: usize,
    fields: HashMap<K, Type>,
    arguments: &[Type],
) -> HashMap<K, Type> {
    if arity == 0 {
        return fields;
    }
    let substitutions = arguments.iter().cloned().enumerate().collect();
    fields
        .into_iter()
        .map(|(name, field)| (name, substitute(&field, &substitutions)))
        .collect()
}

/// Types nest as deeply as source annotations may, so a clone, which goes
/// one level down per call, runs through [`super::stack::grow`].
impl Clone for Type {
    fn clone(&self) -> Self {
        super::stack::grow(|| match self {
            Self::Never => Self::Never,
            Self::Unknown => Self::Unknown,
            Self::Any => Self::Any,
            Self::Nil => Self::Nil,
            Self::Bool => Self::Bool,
            Self::Num => Self::Num,
            Self::Str => Self::Str,
            Self::Text(text) => Self::Text(text.clone()),
            Self::Number(value) => Self::Number(*value),
            Self::Bytes => Self::Bytes,
            Self::Resource(identity) => Self::Resource(identity.clone()),
            Self::Enum(identity, arguments) => Self::Enum(identity.clone(), arguments.clone()),
            Self::List(element) => Self::List(element.clone()),
            Self::Map(entries) => Self::Map(entries.clone()),
            Self::Function(signature) => Self::Function(signature.clone()),
            Self::Task(result) => Self::Task(result.clone()),
            Self::Channel(value) => Self::Channel(value.clone()),
            Self::Schema => Self::Schema,
            Self::Struct(identity, arguments) => Self::Struct(identity.clone(), arguments.clone()),
            Self::Tuple(elements) => Self::Tuple(elements.clone()),
            Self::Record { fields, map } => Self::Record {
                fields: fields.clone(),
                map: *map,
            },
            Self::Generic(index) => Self::Generic(*index),
            Self::Union(members) => Self::Union(members.clone()),
            Self::AliasApplication(name, arguments) => {
                Self::AliasApplication(name.clone(), arguments.clone())
            }
            Self::Recursive { name, body } => Self::Recursive {
                name: name.clone(),
                body: body.clone(),
            },
            Self::RecursionVar(name) => Self::RecursionVar(name.clone()),
        })
    }
}

std::thread_local! {
    /// The names of the type parameters in scope where the checker is, so a
    /// diagnostic shows `T` rather than its index.
    static TYPE_PARAMETER_NAMES: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Runs `work` with `names` as the type parameters diagnostics name; with
/// none, the names around it stay, for a function inside a generic one.
pub(super) fn with_type_parameter_names<R>(names: &[String], work: impl FnOnce() -> R) -> R {
    if names.is_empty() {
        return work();
    }
    let outer = TYPE_PARAMETER_NAMES.with(|scope| scope.replace(names.to_vec()));
    let result = work();
    TYPE_PARAMETER_NAMES.with(|scope| scope.replace(outer));
    result
}

std::thread_local! {
    /// The bounds of the type parameters in scope where the checker is, by
    /// index, as `with_type_parameter_bounds` sets them.
    static TYPE_PARAMETER_BOUNDS: std::cell::RefCell<Vec<Option<Type>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Runs `work` with `bounds` as the bounds of the type parameters in scope;
/// with `own` false, for a function that declares none, the bounds around it
/// stay, as its annotations name the enclosing function's parameters.
pub(super) fn with_type_parameter_bounds<R>(
    own: bool,
    bounds: &[Option<Type>],
    work: impl FnOnce() -> R,
) -> R {
    if !own {
        return work();
    }
    let outer = TYPE_PARAMETER_BOUNDS.with(|scope| scope.replace(bounds.to_vec()));
    let result = work();
    TYPE_PARAMETER_BOUNDS.with(|scope| scope.replace(outer));
    result
}

/// The bound of the type parameter in scope at `index`, if it has one.
pub(super) fn type_parameter_bound(index: usize) -> Option<Type> {
    TYPE_PARAMETER_BOUNDS.with(|scope| scope.borrow().get(index).cloned().flatten())
}

/// How assignability is being decided.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Proving {
    /// What may be assigned: an undetermined part conforms to anything.
    Allowed,
    /// What a runtime check would not reject, which tests nothing of a type
    /// parameter.
    Checked,
    /// What is certain, a type parameter included.
    Exact,
}

std::thread_local! {
    static PROVING: std::cell::Cell<Proving> = const { std::cell::Cell::new(Proving::Allowed) };
}

fn proving() -> bool {
    PROVING.with(std::cell::Cell::get) != Proving::Allowed
}

/// Whether a type parameter accepts any value, as a runtime check of it,
/// which is erased, does.
fn parameters_accept_any_value() -> bool {
    PROVING.with(std::cell::Cell::get) != Proving::Exact
}

/// Runs `work` deciding assignability as `proving` says.
fn with_proving<R>(proving: Proving, work: impl FnOnce() -> R) -> R {
    let outer = PROVING.with(|flag| flag.replace(proving));
    let result = work();
    PROVING.with(|flag| flag.set(outer));
    result
}

std::thread_local! {
    /// Whether one type is assignable to another, as decided outside any
    /// coinductive assumption, for pairs with a recursive type in them:
    /// comparing those unfolds them, which copies them whole, so a program
    /// whose types are mutually recursive, as an interpreter's syntax tree
    /// and values are, would otherwise compare the same pairs again and
    /// again at that cost.
    static RECURSIVE_ASSIGNABLE: std::cell::RefCell<HashMap<(Type, Type, Proving), bool>> =
        std::cell::RefCell::new(HashMap::new());
}

std::thread_local! {
    /// Pairs of types being compared while one of them is recursive: a pair
    /// met again is assumed to conform, as recursive types are compared
    /// coinductively.
    static ASSUMED: std::cell::RefCell<Vec<(Type, Type)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A recursive type's unfolding, by its body's address and its name, with
/// the body it unfolds, which the entry keeps alive.
type Unfoldings = HashMap<(usize, String), (std::rc::Rc<Type>, Type)>;

std::thread_local! {
    /// Each recursive type's unfolding once, by its body's address: the
    /// body is shared, so the same type unfolds alike wherever it is met,
    /// and what an unfolding holds shares its own bodies in turn, so the
    /// types inside it unfold from here too. The entry keeps its body alive,
    /// so the address is not reused.
    static UNFOLDINGS: std::cell::RefCell<Unfoldings> =
        std::cell::RefCell::new(HashMap::new());
}

/// Forgets the unfoldings and assignability decisions kept for recursive
/// types, as each analysis starts: they are only a cache, and a long-lived
/// process, as the interactive server, would otherwise keep every
/// analysis's types alive.
pub(super) fn clear_type_caches() {
    UNFOLDINGS.with(|unfoldings| unfoldings.borrow_mut().clear());
    RECURSIVE_ASSIGNABLE.with(|decided| decided.borrow_mut().clear());
}

/// The recursive type `recursive`, named `name` with `body`, unfolded once.
fn unfold_once(name: &str, body: &std::rc::Rc<Type>, recursive: &Type) -> Type {
    let key = (std::rc::Rc::as_ptr(body) as usize, name.to_owned());
    if let Some(unfolded) = UNFOLDINGS.with(|unfoldings| {
        unfoldings
            .borrow()
            .get(&key)
            .map(|(_, unfolded)| unfolded.clone())
    }) {
        return unfolded;
    }
    let unfolded = replace_recursion(body, name, recursive);
    UNFOLDINGS.with(|unfoldings| {
        unfoldings
            .borrow_mut()
            .insert(key, (body.clone(), unfolded.clone()));
    });
    unfolded
}

/// `body` with each free `RecursionVar(name)` replaced by `replacement`: a
/// nested recursive type of the same name binds its own.
fn replace_recursion(body: &Type, name: &str, replacement: &Type) -> Type {
    replaced(body, name, replacement).unwrap_or_else(|| body.clone())
}

/// `body` with each free `RecursionVar(name)` replaced by `replacement`, or
/// `None` when it has none, so a part without one is shared rather than
/// rebuilt: unfolding a recursive type then copies only the paths to its
/// recursion, as `Rc` bodies and the parts beside them are kept.
fn replaced(body: &Type, name: &str, replacement: &Type) -> Option<Type> {
    let recur = |value: &Type| replaced(value, name, replacement);
    // Each item replaced, or `None` when none of them is.
    let all = |items: &[Type]| -> Option<Vec<Type>> {
        let changed = items.iter().map(recur).collect::<Vec<_>>();
        changed.iter().any(Option::is_some).then(|| {
            changed
                .into_iter()
                .zip(items)
                .map(|(changed, item)| changed.unwrap_or_else(|| item.clone()))
                .collect()
        })
    };
    let boxed = |value: &Type| recur(value).map(Box::new);
    match body {
        Type::RecursionVar(var) if var == name => Some(replacement.clone()),
        Type::Recursive { name: inner, .. } if inner == name => None,
        Type::Recursive { name: inner, body } => recur(body).map(|body| Type::Recursive {
            name: inner.clone(),
            body: std::rc::Rc::new(body),
        }),
        Type::List(Some(element)) => boxed(element).map(|element| Type::List(Some(element))),
        Type::Map(Some((key, value))) => match (recur(key), recur(value)) {
            (None, None) => None,
            (new_key, new_value) => Some(Type::Map(Some((
                Box::new(new_key.unwrap_or_else(|| key.as_ref().clone())),
                Box::new(new_value.unwrap_or_else(|| value.as_ref().clone())),
            )))),
        },
        Type::Function(Some(types)) => all(types).map(|types| Type::Function(Some(types))),
        Type::Task(Some(result)) => boxed(result).map(|result| Type::Task(Some(result))),
        Type::Channel(Some(value)) => boxed(value).map(|value| Type::Channel(Some(value))),
        Type::Tuple(elements) => all(elements).map(Type::Tuple),
        Type::Record { fields, map } => {
            let values = fields
                .iter()
                .map(|(_, value)| value.clone())
                .collect::<Vec<_>>();
            all(&values).map(|values| Type::Record {
                fields: fields
                    .iter()
                    .zip(values)
                    .map(|((field, _), value)| (field.clone(), value))
                    .collect::<Vec<_>>()
                    .into(),
                map: *map,
            })
        }
        Type::Struct(identity, arguments) => {
            all(arguments).map(|arguments| Type::Struct(identity.clone(), arguments))
        }
        Type::Enum(identity, arguments) => {
            all(arguments).map(|arguments| Type::Enum(identity.clone(), arguments))
        }
        Type::Union(members) => all(members).map(Type::Union),
        Type::AliasApplication(alias, arguments) => {
            all(arguments).map(|arguments| Type::AliasApplication(alias.clone(), arguments))
        }
        _ => None,
    }
}

/// A variable whose meaning is scoped to one inferred overload alternative.
///
/// This deliberately does not reuse [`Type::Generic`]: source generic
/// parameters have callable-wide identity, while these variables describe a
/// single body-derived relationship.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[allow(dead_code)] // Wired into callable metadata by the following plan step.
pub(super) struct AlternativeVariable(usize);

#[allow(dead_code)]
impl AlternativeVariable {
    pub(super) fn new(index: usize) -> Self {
        Self(index)
    }
}

/// A type expression in a body-derived overload alternative.
///
/// The recursive forms are kept separate from [`Type`] so an alternative can
/// retain relationships such as `list<A> + list<B> -> list<A|B>` without
/// introducing private symbols into ordinary source types or their unions.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(dead_code)] // The model precedes its first producer in this plan.
pub(super) enum AlternativeType {
    Concrete(Type),
    HashableMapKey,
    Variable(AlternativeVariable),
    List(Box<Self>),
    Map(Box<Self>, Box<Self>),
    Union(Vec<Self>),
}

#[allow(dead_code)]
impl AlternativeType {
    pub(super) fn concrete(value_type: Type) -> Self {
        Self::Concrete(value_type)
    }

    pub(super) fn variable(variable: AlternativeVariable) -> Self {
        Self::Variable(variable)
    }

    pub(super) fn hashable_map_key() -> Self {
        Self::HashableMapKey
    }

    pub(super) fn list(element: Self) -> Self {
        Self::List(Box::new(element))
    }

    pub(super) fn map(key: Self, value: Self) -> Self {
        Self::Map(Box::new(key), Box::new(value))
    }

    pub(super) fn union(members: impl IntoIterator<Item = Self>) -> Self {
        Self::normalized_union(members.into_iter().collect())
    }

    fn normalized_union(members: Vec<Self>) -> Self {
        let mut flattened = Vec::new();
        for member in members {
            match member {
                Self::Union(nested) => flattened.extend(nested),
                member => flattened.push(member),
            }
        }
        flattened.sort_by_cached_key(ToString::to_string);
        flattened.dedup();
        match flattened.len() {
            0 => Self::Concrete(Type::Never),
            1 => flattened
                .pop()
                .expect("one normalized alternative union member"),
            _ => Self::Union(flattened),
        }
    }

    fn canonicalized(
        self,
        variables: &mut HashMap<AlternativeVariable, AlternativeVariable>,
        next_variable: &mut usize,
    ) -> Self {
        match self {
            Self::Concrete(value_type) => Self::Concrete(value_type),
            Self::HashableMapKey => Self::HashableMapKey,
            Self::Variable(variable) => {
                let variable = *variables.entry(variable).or_insert_with(|| {
                    let canonical = AlternativeVariable(*next_variable);
                    *next_variable += 1;
                    canonical
                });
                Self::Variable(variable)
            }
            Self::List(element) => {
                Self::List(Box::new(element.canonicalized(variables, next_variable)))
            }
            Self::Map(key, value) => Self::Map(
                Box::new(key.canonicalized(variables, next_variable)),
                Box::new(value.canonicalized(variables, next_variable)),
            ),
            Self::Union(members) => Self::normalized_union(
                members
                    .into_iter()
                    .map(|member| member.canonicalized(variables, next_variable))
                    .collect(),
            ),
        }
    }

    fn substitute(&self, substitutions: &HashMap<AlternativeVariable, Type>) -> Type {
        match self {
            Self::Concrete(value_type) => value_type.clone(),
            Self::HashableMapKey => Type::union([Type::Bool, Type::Num, Type::Str, Type::Bytes]),
            Self::Variable(variable) => substitutions
                .get(variable)
                .cloned()
                .unwrap_or(Type::Unknown),
            Self::List(element) => Type::List(Some(Box::new(element.substitute(substitutions)))),
            Self::Map(key, value) => Type::Map(Some((
                Box::new(key.substitute(substitutions)),
                Box::new(value.substitute(substitutions)),
            ))),
            Self::Union(members) => Type::union(
                members
                    .iter()
                    .map(|member| member.substitute(substitutions)),
            ),
        }
    }

    fn accepts_constraint(
        &self,
        actual: &Type,
        substitutions: &mut HashMap<AlternativeVariable, Type>,
    ) -> bool {
        if is_dynamic_alternative_constraint(actual) {
            return true;
        }
        match (self, actual) {
            (Self::Concrete(expected), actual) => actual.is_assignable_to(expected),
            (Self::HashableMapKey, actual) => is_hashable_map_key_type(actual),
            (Self::Variable(variable), actual) => {
                if let Some(previous) = substitutions.get(variable) {
                    actual == previous
                } else {
                    substitutions.insert(*variable, actual.clone());
                    true
                }
            }
            (Self::List(expected), Type::List(Some(actual))) => {
                expected.accepts_constraint(actual, substitutions)
            }
            (Self::Map(_, _), Type::Record { map: true, .. }) => {
                self.accepts_constraint(&actual.as_map(), substitutions)
            }
            (Self::List(_), Type::List(None)) | (Self::Map(_, _), Type::Map(None)) => true,
            (
                Self::Map(expected_key, expected_value),
                Type::Map(Some((actual_key, actual_value))),
            ) => {
                expected_key.accepts_constraint(actual_key, substitutions)
                    && expected_value.accepts_constraint(actual_value, substitutions)
            }
            (Self::Union(expected), actual) => expected.iter().any(|member| {
                let mut trial = substitutions.clone();
                if member.accepts_constraint(actual, &mut trial) {
                    *substitutions = trial;
                    true
                } else {
                    false
                }
            }),
            _ => false,
        }
    }
}

fn is_hashable_map_key_type(value_type: &Type) -> bool {
    match value_type {
        Type::Bool | Type::Num | Type::Str | Type::Bytes => true,
        Type::Union(members) => members.iter().all(is_hashable_map_key_type),
        _ => false,
    }
}

fn is_dynamic_alternative_constraint(value_type: &Type) -> bool {
    match value_type {
        Type::Unknown | Type::Any => true,
        Type::Union(members) => members.iter().any(is_dynamic_alternative_constraint),
        _ => false,
    }
}

impl fmt::Display for AlternativeType {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Concrete(value_type) => formatter.write_str(&value_type.diagnostic_display()),
            Self::HashableMapKey => formatter.write_str("map-key"),
            Self::Variable(variable) => write!(formatter, "A{}", variable.0),
            Self::List(element) => write!(formatter, "list<{element}>"),
            Self::Map(key, value) => write!(formatter, "map<{key}, {value}>"),
            Self::Union(members) => write!(
                formatter,
                "{}",
                members
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("|")
            ),
        }
    }
}

/// A canonical parameter/result scheme inferred from one function body.
///
/// Its variables are local to this value. Constructing an alternative
/// canonicalizes variable identity by first occurrence, which makes equality
/// suitable for duplicate-signature identity without conflating it with
/// ordinary [`Type`] equality.
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(dead_code)] // Published after body derivation is implemented.
pub(super) struct InferredAlternative {
    parameters: Vec<AlternativeType>,
    result: AlternativeType,
}

#[allow(dead_code)]
impl InferredAlternative {
    pub(super) fn new(parameters: Vec<AlternativeType>, result: AlternativeType) -> Self {
        let mut variables = HashMap::new();
        let mut next_variable = 0;
        let parameters = parameters
            .into_iter()
            .map(|parameter| parameter.canonicalized(&mut variables, &mut next_variable))
            .collect();
        let result = result.canonicalized(&mut variables, &mut next_variable);
        Self { parameters, result }
    }

    pub(super) fn substitute(
        &self,
        substitutions: &HashMap<AlternativeVariable, Type>,
    ) -> (Vec<Type>, Type) {
        (
            self.parameters
                .iter()
                .map(|parameter| parameter.substitute(substitutions))
                .collect(),
            self.result.substitute(substitutions),
        )
    }

    pub(super) fn parameter_types(&self) -> &[AlternativeType] {
        &self.parameters
    }

    pub(super) fn result_type(&self) -> &AlternativeType {
        &self.result
    }

    /// Whether the known body facts are compatible with this symbolic scheme.
    /// Missing facts deliberately remain dynamic and cannot remove a scheme.
    pub(super) fn accepts_constraints(&self, constraints: &[Option<&Type>]) -> bool {
        if self.parameters.len() != constraints.len() {
            return false;
        }
        let mut substitutions = HashMap::new();
        self.parameters
            .iter()
            .zip(constraints)
            .all(|(parameter, constraint)| {
                constraint.is_none_or(|constraint| {
                    parameter.accepts_constraint(constraint, &mut substitutions)
                })
            })
    }

    pub(super) fn instantiate(&self, actuals: &[Type]) -> Option<(Vec<Type>, Type)> {
        if self.parameters.len() != actuals.len() {
            return None;
        }
        let mut substitutions = HashMap::new();
        if !self
            .parameters
            .iter()
            .zip(actuals)
            .all(|(parameter, actual)| parameter.accepts_constraint(actual, &mut substitutions))
        {
            return None;
        }
        Some(self.substitute(&substitutions))
    }
}

impl fmt::Display for InferredAlternative {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "({}) -> {}",
            self.parameters
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            self.result
        )
    }
}

impl Type {
    pub(super) fn diagnostic_display(&self) -> String {
        match self {
            Self::Resource(identity) => identity.diagnostic_name(),
            Self::Enum(identity, arguments) if arguments.is_empty() => identity.diagnostic_name(),
            Self::Enum(identity, arguments) => format!(
                "{}<{}>",
                identity.diagnostic_name(),
                arguments
                    .iter()
                    .map(Self::diagnostic_display)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::Struct(Some(identity), _) if identity.case_enum().is_some() => self.to_string(),
            Self::Struct(Some(identity), arguments) if arguments.is_empty() => {
                format!("struct<{}>", identity.diagnostic_name())
            }
            Self::Struct(Some(identity), arguments) => format!(
                "struct<{}<{}>>",
                identity.diagnostic_name(),
                arguments
                    .iter()
                    .map(Self::diagnostic_display)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::List(Some(value)) => format!("list<{}>", value.diagnostic_display()),
            Self::Task(Some(value)) => format!("task<{}>", value.diagnostic_display()),
            Self::Channel(Some(value)) => format!("chan<{}>", value.diagnostic_display()),
            Self::Union(values) => values
                .iter()
                .map(Self::diagnostic_display)
                .collect::<Vec<_>>()
                .join("|"),
            _ => self.to_string(),
        }
    }

    pub(super) fn is_reifiable_match_constraint(&self) -> bool {
        match self {
            Self::Any
            | Self::Nil
            | Self::Bool
            | Self::Num
            | Self::Str
            | Self::Text(_)
            | Self::Number(_)
            | Self::Bytes
            | Self::Resource(_)
            | Self::Function(None)
            | Self::Task(None)
            | Self::Channel(None)
            | Self::Schema
            // An alias application is resolved by the environment, and checked
            // again once it is, as an unresolved alias name is.
            | Self::AliasApplication(..) => true,
            Self::List(element) => element
                .as_deref()
                .is_none_or(Self::is_reifiable_match_constraint),
            Self::Map(entries) => entries.as_ref().is_none_or(|(key, value)| {
                key.is_reifiable_match_constraint() && value.is_reifiable_match_constraint()
            }),
            Self::Union(members) => members.iter().all(Self::is_reifiable_match_constraint),
            // A struct's or enum's type arguments are erased, so only its
            // schema or enum is checked.
            Self::Struct(_, arguments) | Self::Enum(_, arguments) => {
                arguments.iter().all(|argument| *argument == Self::Unknown)
            }
            Self::Record { fields, .. } => fields
                .iter()
                .all(|(_, field)| field.is_reifiable_match_constraint()),
            Self::Never
            | Self::Unknown
            | Self::Function(Some(_))
            | Self::Task(Some(_))
            | Self::Channel(Some(_))
            | Self::Tuple(_)
            | Self::Generic(_)
            // A recursive type needs a recursive runtime check, which match
            // constraints do not have yet.
            | Self::Recursive { .. }
            | Self::RecursionVar(_) => false,
        }
    }
    pub(super) fn universal() -> Self {
        Self::Union(vec![Self::Any, Self::Nil])
    }

    /// A record type of these fields, sorted by name.
    pub(super) fn record(mut fields: Vec<(String, Self)>, map: bool) -> Self {
        fields.sort_by(|(left, _), (right, _)| left.cmp(right));
        Self::Record {
            fields: std::rc::Rc::new(fields),
            map,
        }
    }

    /// A map literal's record type as the map type it also is, of string keys
    /// and the union of its fields' types; any other type as it is.
    pub(super) fn as_map(&self) -> Self {
        match self {
            Self::Record { fields, map: true } => Self::Map(Some((
                Box::new(Self::Str),
                Box::new(Self::union(fields.iter().map(|(_, value)| value.clone()))),
            ))),
            other => other.clone(),
        }
    }

    /// The type of field `name` of a value of this record type, if it has
    /// that field.
    pub(super) fn record_field(&self, name: &str) -> Option<&Self> {
        let Self::Record { fields, .. } = self else {
            return None;
        };
        fields
            .binary_search_by(|(field, _)| field.as_str().cmp(name))
            .ok()
            .map(|index| &fields[index].1)
    }

    pub(super) fn union(members: impl IntoIterator<Item = Self>) -> Self {
        // A union is normalized by what may be assigned, even while proving.
        with_proving(Proving::Allowed, || Self::normalized_union(members))
    }

    fn normalized_union(members: impl IntoIterator<Item = Self>) -> Self {
        let mut flattened = Vec::new();
        for member in members {
            match member {
                Self::Union(nested) => flattened.extend(nested),
                member => flattened.push(member),
            }
        }
        flattened.retain(|member| !matches!(member, Self::Never));
        if flattened.iter().any(|member| member == &Self::Unknown) {
            return Self::Unknown;
        }
        // A type parameter may stand for a nilable type, so `any` does not
        // cover it, and nothing covers it until it is filled in.
        if flattened.iter().any(|member| member == &Self::Any) {
            flattened.retain(|member| matches!(member, Self::Any | Self::Nil | Self::Generic(_)));
        }
        flattened.sort_by_cached_key(sort_key);
        flattened.dedup();
        // A member that another member already covers adds nothing, such as
        // `list<num>` beside `list<num|str>`. Of two members that cover each
        // other, the first is kept.
        let covered = (0..flattened.len())
            .filter(|&index| {
                let member = &flattened[index];
                !matches!(member, Self::Generic(_))
                    && flattened.iter().enumerate().any(|(other_index, other)| {
                        other_index != index
                            && !distinct_tags(member, other)
                            && member.is_assignable_to(other)
                            && (!other.is_assignable_to(member) || other_index < index)
                    })
            })
            .collect::<Vec<_>>();
        for index in covered.into_iter().rev() {
            flattened.remove(index);
        }
        match flattened.len() {
            0 => Self::Never,
            1 => flattened.pop().expect("one normalized union member"),
            _ => Self::Union(flattened),
        }
    }

    /// The type with each literal type at its top, or in a union there, as
    /// `str` or `num`, as operations take it.
    pub(super) fn widen_text(&self) -> Self {
        match self {
            Self::Text(_) => Self::Str,
            Self::Number(_) => Self::Num,
            Self::Union(members)
                if members
                    .iter()
                    .any(|member| matches!(member, Self::Text(_) | Self::Number(_))) =>
            {
                Self::union(members.iter().map(Self::widen_text))
            }
            other => other.clone(),
        }
    }

    /// A literal's record type with the literal types of its fields widened,
    /// as `{x: 1}`'s to `{x: num}`: a type argument inferred from a literal
    /// is the type the literal is of, not that one value's. A declared
    /// record type keeps its own, as its tags.
    pub(super) fn widen_literal_record(&self) -> Self {
        match self {
            Self::Record { fields, map: true } => Self::record(
                fields
                    .iter()
                    .map(|(name, value)| (name.clone(), value.widen_literal_record().widen_text()))
                    .collect(),
                true,
            ),
            Self::Union(members) => Self::union(members.iter().map(Self::widen_literal_record)),
            other => other.clone(),
        }
    }

    /// Whether this type meets the bound `bound`, a record type: it conforms
    /// to it, and has each field the bound lists of exactly the bound's type,
    /// so a merge that sets one to a value of that type keeps it this type.
    pub(super) fn meets_bound(&self, bound: &Self) -> bool {
        let Self::Record { fields, .. } = bound.unfolded() else {
            return false;
        };
        let own = self.unfolded();
        self.is_assignable_to(bound)
            && fields.iter().all(|(name, expected)| {
                let field = match &own {
                    Self::Struct(Some(identity), arguments) => schema_fields(identity, arguments)
                        .and_then(|fields| fields.get(name).cloned()),
                    Self::Union(members) => {
                        return members.iter().all(|member| member.meets_bound(bound));
                    }
                    other => other.record_field(name).cloned(),
                };
                field.is_some_and(|field| expected.is_assignable_to(&field))
            })
    }

    /// The type with a recursive type at its top unfolded once, as many times
    /// as it takes to show its structure; any other type as it is. A
    /// recursive type's body is contractive, so this ends.
    pub(super) fn unfolded(&self) -> Self {
        let mut value = self.clone();
        while let Self::Recursive { name, body } = &value {
            value = unfold_once(name, body, &value);
        }
        value
    }

    pub(super) fn includes_nil(&self) -> bool {
        if let Self::Recursive { .. } = self {
            return self.unfolded().includes_nil();
        }
        match self {
            Self::Unknown | Self::Nil => true,
            Self::Union(members) => members.iter().any(Self::includes_nil),
            _ => false,
        }
    }

    pub(super) fn without_nil(&self) -> Self {
        if let Self::Recursive { .. } = self {
            return self.unfolded().without_nil();
        }
        match self {
            Self::Nil => Self::Unknown,
            Self::Union(members) => Self::union(
                members
                    .iter()
                    .filter(|member| !matches!(member, Self::Nil))
                    .cloned(),
            ),
            other => other.clone(),
        }
    }

    /// Whether `test` holds of this type or of a type within it.
    pub(super) fn contains_part(&self, test: &impl Fn(&Self) -> bool) -> bool {
        if test(self) {
            return true;
        }
        match self {
            Self::List(Some(inner)) | Self::Task(Some(inner)) | Self::Channel(Some(inner)) => {
                inner.contains_part(test)
            }
            Self::Recursive { body, .. } => body.contains_part(test),
            Self::Map(Some((key, value))) => key.contains_part(test) || value.contains_part(test),
            Self::Function(Some(types))
            | Self::Tuple(types)
            | Self::Union(types)
            | Self::Enum(_, types)
            | Self::Struct(_, types)
            | Self::AliasApplication(_, types) => types.iter().any(|part| part.contains_part(test)),
            Self::Record { fields, .. } => fields.iter().any(|(_, part)| part.contains_part(test)),
            _ => false,
        }
    }

    pub(super) fn widen_unknown(self) -> Self {
        match self {
            // A union with nothing unknown in it is already normalized.
            Self::Union(_) if !self.contains_part(&|part| matches!(part, Self::Unknown)) => self,
            Self::Unknown => Self::universal(),
            Self::List(element) => {
                Self::List(element.map(|element| Box::new(element.widen_unknown())))
            }
            Self::Map(entries) => Self::Map(entries.map(|(key, value)| {
                (
                    Box::new(key.widen_unknown()),
                    Box::new(value.widen_unknown()),
                )
            })),
            Self::Function(signature) => Self::Function(
                signature.map(|types| types.into_iter().map(Self::widen_unknown).collect()),
            ),
            Self::Task(result) => Self::Task(result.map(|result| Box::new(result.widen_unknown()))),
            Self::Channel(value) => {
                Self::Channel(value.map(|value| Box::new(value.widen_unknown())))
            }
            Self::Tuple(elements) => {
                Self::Tuple(elements.into_iter().map(Self::widen_unknown).collect())
            }
            Self::Record { fields, map } => Self::Record {
                fields: std::rc::Rc::unwrap_or_clone(fields)
                    .into_iter()
                    .map(|(name, value)| (name, value.widen_unknown()))
                    .collect::<Vec<_>>()
                    .into(),
                map,
            },
            Self::Union(members) => Self::union(members.into_iter().map(Self::widen_unknown)),
            other => other,
        }
    }

    /// A tuple as the list it also is, of the union of its elements; any
    /// other type as it is.
    pub(super) fn as_list(&self) -> Self {
        match self {
            Self::Tuple(elements) if elements.is_empty() => Self::List(None),
            Self::Tuple(elements) => Self::List(Some(Box::new(Self::union(elements.clone())))),
            other => other.clone(),
        }
    }

    /// The type with every tuple in it widened to a list, and every map
    /// literal's record type to its map type, for a `var`, whose later values
    /// need not keep its first value's length or keys.
    pub(super) fn widen_literals(&self) -> Self {
        match self {
            Self::Tuple(_) => self.as_list().widen_literals(),
            Self::Record { map: true, .. } => self.as_map().widen_literals(),
            Self::List(Some(element)) => Self::List(Some(Box::new(element.widen_literals()))),
            Self::Map(Some((key, value))) => Self::Map(Some((
                Box::new(key.widen_literals()),
                Box::new(value.widen_literals()),
            ))),
            Self::Union(members) => Self::union(members.iter().map(Self::widen_literals)),
            other => other.clone(),
        }
    }

    /// The type with every tuple in it widened to a list.
    pub(super) fn widen_tuples(&self) -> Self {
        match self {
            Self::Tuple(_) => self.as_list().widen_tuples(),
            Self::List(Some(element)) => Self::List(Some(Box::new(element.widen_tuples()))),
            Self::Map(Some((key, value))) => Self::Map(Some((
                Box::new(key.widen_tuples()),
                Box::new(value.widen_tuples()),
            ))),
            Self::Union(members) => Self::union(members.iter().map(Self::widen_tuples)),
            other => other.clone(),
        }
    }

    /// Whether every value of this type certainly conforms to `expected`, so
    /// that one reaching an annotation of `expected` needs no runtime check.
    /// It is `is_assignable_to`, except that a part the checker could not
    /// determine, `unknown` or a collection or struct of unknown contents,
    /// conforms only to a type every value conforms to. As a check tests
    /// only a function's, task's, or channel's kind, and nothing of a type
    /// parameter, those conform by kind alone, and a type parameter accepts
    /// any value.
    pub(super) fn is_proven_assignable_to(&self, expected: &Self) -> bool {
        self.is_assignable_to(expected)
            && with_proving(Proving::Checked, || self.is_assignable_to(expected))
    }

    /// Whether every value of this type certainly conforms to `expected`,
    /// type parameters included: as `is_proven_assignable_to`, except that a
    /// type parameter accepts only itself. A function whose result is
    /// proven only as far as a check goes may return, for its `T`, a value
    /// the checker could not determine.
    pub(super) fn is_exactly_assignable_to(&self, expected: &Self) -> bool {
        self.is_proven_assignable_to(expected)
            && with_proving(Proving::Exact, || self.is_assignable_to(expected))
    }

    /// Whether every value conforms to this type, as far as a runtime check
    /// can tell: `any|nil`, `unknown`, or a union with a type parameter.
    pub(super) fn accepts_every_value(&self) -> bool {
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
    fn is_enum_value_of(&self, expected: &EnumIdentity, expected_arguments: &[Self]) -> bool {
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

    pub(super) fn is_assignable_to(&self, expected: &Self) -> bool {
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

    fn assignable_to(&self, expected: &Self) -> bool {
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
            Self::Map(expected) => match self {
                Self::Map(actual) => optional_pair_assignable(actual.as_ref(), expected.as_ref()),
                Self::Record { map: true, .. } => {
                    self.as_map().is_assignable_to(&Self::Map(expected.clone()))
                }
                _ => false,
            },
            Self::Record { fields, map } => self.conforms_to_record(fields, *map),
            Self::Function(expected) => match self {
                Self::Function(actual) => {
                    proving()
                        || optional_signature_assignable(actual.as_deref(), expected.as_deref())
                }
                _ => false,
            },
            Self::Task(expected) => match self {
                Self::Task(actual) => {
                    proving()
                        || optional_covariant_assignable(actual.as_deref(), expected.as_deref())
                }
                _ => false,
            },
            Self::Channel(expected) => match self {
                Self::Channel(actual) => {
                    proving()
                        || optional_argument_assignable(actual.as_deref(), expected.as_deref())
                }
                _ => false,
            },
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
    pub(super) fn record_mismatch(&self, expected: &Self) -> Option<String> {
        let Self::Record {
            fields: expected,
            map: false,
        } = expected.unfolded()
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
                Self::Record { map, .. } => match self.record_field(name) {
                    Some(actual) => actual.clone(),
                    None if *map && Self::Nil.is_assignable_to(expected) => return None,
                    None => return Some(format!("field `{shown}` is missing")),
                },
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

    /// Whether a value of this type conforms to the record type of
    /// `expected` fields; with `exact`, to a map literal's record type.
    fn conforms_to_record(&self, expected: &[(String, Self)], exact: bool) -> bool {
        match self {
            Self::Record { fields, map } => {
                if exact {
                    return *map
                        && fields.len() == expected.len()
                        && fields.iter().zip(expected).all(
                            |((name, actual), (expected_name, expected))| {
                                name == expected_name && actual.is_assignable_to(expected)
                            },
                        );
                }
                expected.iter().all(|(name, expected)| {
                    match self.record_field(name) {
                        Some(actual) => actual.is_assignable_to(expected),
                        // A map literal without the key reads `nil` there; an
                        // open record may hold anything there.
                        None if *map => Self::Nil.is_assignable_to(expected),
                        None => Self::universal().is_assignable_to(expected),
                    }
                })
            }
            // A map or struct whose contents the checker does not know, which
            // only a runtime check can show conforms.
            Self::Map(None) => !proving() || accept_every_value(expected),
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
fn tuple_assignable(actual: &[Type], expected: &[Type]) -> bool {
    actual.len() == expected.len()
        && actual
            .iter()
            .zip(expected)
            .all(|(actual, expected)| actual.is_assignable_to(expected))
}

/// Whether every field of a record type accepts every value.
fn accept_every_value(fields: &[(String, Type)]) -> bool {
    fields.iter().all(|(_, field)| field.accepts_every_value())
}

/// Whether a generic struct's or enum's type arguments conform, covariantly;
/// unknown ones, which are empty, conform when allowed, and when proven only
/// to arguments that accept every value.
fn arguments_assignable(actual: &[Type], expected: &[Type]) -> bool {
    expected.is_empty()
        || (actual.is_empty() && (!proving() || expected.iter().all(Type::accepts_every_value)))
        || actual
            .iter()
            .zip(expected)
            .all(|(actual, expected)| actual.is_assignable_to(expected))
}

fn optional_argument_assignable(actual: Option<&Type>, expected: Option<&Type>) -> bool {
    match (actual, expected) {
        (_, None) | (None | Some(Type::Unknown), Some(_)) => true,
        (Some(actual), Some(expected)) => actual == expected,
    }
}

/// Lists, maps, and tasks only give their elements out, so one whose elements
/// fit the expected element type fits; a channel, which also takes them in,
/// matches exactly.
fn optional_covariant_assignable(actual: Option<&Type>, expected: Option<&Type>) -> bool {
    match (actual, expected) {
        (_, None) => true,
        (None | Some(Type::Unknown), Some(expected)) => {
            !proving() || expected.accepts_every_value()
        }
        (Some(actual), Some(expected)) => actual.is_assignable_to(expected),
    }
}

fn optional_pair_assignable(
    actual: Option<&(Box<Type>, Box<Type>)>,
    expected: Option<&(Box<Type>, Box<Type>)>,
) -> bool {
    match (actual, expected) {
        (_, None) => true,
        (None, Some((key, value))) => {
            !proving() || (key.accepts_every_value() && value.accepts_every_value())
        }
        (Some(actual), Some(expected)) => {
            actual.0.is_assignable_to(&expected.0) && actual.1.is_assignable_to(&expected.1)
        }
    }
}

/// Signatures match position by position, where `unknown` on either side, a
/// result or parameter the checker could not infer, such as a recursive
/// function's own result, matches any type.
fn optional_signature_assignable(actual: Option<&[Type]>, expected: Option<&[Type]>) -> bool {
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
            Self::Function(signature) => {
                if let Some(signature) = signature {
                    write!(
                        formatter,
                        "fn<{}>",
                        signature
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                } else {
                    formatter.write_str("fn")
                }
            }
            Self::Task(argument) => display_application(formatter, "task", argument.as_deref()),
            Self::Channel(argument) => display_application(formatter, "chan", argument.as_deref()),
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
            Self::Record { fields, .. } => write!(
                formatter,
                "{{{}}}",
                fields
                    .iter()
                    .map(|(name, value)| format!("{}: {value}", record_field_name(name)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::Generic(index) => {
                TYPE_PARAMETER_NAMES.with(|names| match names.borrow().get(*index) {
                    Some(name) => formatter.write_str(name),
                    None => write!(formatter, "T{index}"),
                })
            }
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
            Self::Union(members) => write!(
                formatter,
                "{}",
                members
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("|")
            ),
        }
    }
}

/// A record field's name as source writes it: bare when it is a name, quoted
/// otherwise.
fn record_field_name(name: &str) -> String {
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
fn write_type_arguments(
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

fn display_application(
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

/// Whether two record or tuple types differ in a tag, a field or element
/// both have of two different string literal types: then neither is
/// assignable to the other, as two members of a tagged union are not.
fn distinct_tags(left: &Type, right: &Type) -> bool {
    let differ = |left: &Type, right: Option<&Type>| {
        matches!((left, right), (Type::Text(left), Some(Type::Text(right))) if left != right)
            || matches!((left, right), (Type::Number(left), Some(Type::Number(right))) if left != right)
    };
    match (left, right) {
        (Type::Record { fields, .. }, Type::Record { .. }) => fields
            .iter()
            .any(|(name, value)| differ(value, right.record_field(name))),
        (Type::Tuple(lefts), Type::Tuple(rights)) => lefts
            .iter()
            .zip(rights)
            .any(|(left, right)| differ(left, Some(right))),
        _ => false,
    }
}

fn sort_key(value: &Type) -> (bool, String) {
    (matches!(value, Type::Nil), value.to_string())
}

pub(super) fn resolve_annotation(
    annotation: &TypeAnnotation,
    type_parameters: &[String],
    span: &SourceSpan,
) -> Result<Type, SourceError> {
    super::stack::grow(|| match annotation {
        TypeAnnotation::Literal(text) => Ok(Type::Text(text.clone())),
        TypeAnnotation::Number(value) => Ok(Type::Number(*value)),
        TypeAnnotation::Name(name) => Ok(resolve_name(name, type_parameters)),
        TypeAnnotation::Apply { name, arguments } => {
            resolve_application(name, arguments, type_parameters, span)
        }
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
        TypeAnnotation::Record(fields) => fields
            .iter()
            .map(|(name, annotation)| {
                Ok((
                    name.clone(),
                    resolve_annotation(annotation, type_parameters, span)?,
                ))
            })
            .collect::<Result<Vec<_>, SourceError>>()
            .map(|fields| Type::record(fields, false)),
    })
}

/// Resolves a source annotation for static checking, including lexical schema
/// references carried by `struct<S>`.
pub(super) fn resolve_static_annotation(
    annotation: &TypeAnnotation,
    type_parameters: &[String],
    span: &SourceSpan,
    environment: &Environment,
) -> Result<Type, SourceError> {
    reject_alias_applications(annotation, span, environment)?;
    resolve_schema_references(
        resolve_annotation(annotation, type_parameters, span)?,
        span,
        environment,
    )
}

fn reject_alias_applications(
    annotation: &TypeAnnotation,
    span: &SourceSpan,
    environment: &Environment,
) -> Result<(), SourceError> {
    super::stack::grow(|| {
        match annotation {
            TypeAnnotation::Apply { name, arguments } => {
                if matches!(
                    environment.type_member(name),
                    Some(super::environment::TypeMember::Alias(_))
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
            TypeAnnotation::Record(fields) => {
                for (_, annotation) in fields {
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
pub(super) fn resolve_resource_references(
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
                Some(super::environment::TypeMember::Enum { identity, .. }) => {
                    Ok(Type::Enum(identity.clone(), Vec::new()))
                }
                Some(super::environment::TypeMember::Alias(value_type)) => {
                    resolve_resource_references(value_type.clone(), span, environment)
                }
                Some(super::environment::TypeMember::GenericAlias { parameters, .. }) => {
                    Err(missing_alias_arguments(&identity.name, *parameters, span))
                }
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
            .map(|types| {
                types
                    .into_iter()
                    .map(|value| resolve_resource_references(value, span, environment))
                    .collect()
            })
            .transpose()
            .map(Type::Function),
        Type::Task(result) => result
            .map(|result| resolve_resource_references(*result, span, environment).map(Box::new))
            .transpose()
            .map(Type::Task),
        Type::Channel(value) => value
            .map(|value| resolve_resource_references(*value, span, environment).map(Box::new))
            .transpose()
            .map(Type::Channel),
        Type::Tuple(values) => values
            .into_iter()
            .map(|value| resolve_resource_references(value, span, environment))
            .collect::<Result<Vec<_>, _>>()
            .map(Type::Tuple),
        Type::Record { fields, map } => map_record_fields(fields, map, |value| {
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
fn resolve_struct_reference(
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

pub(super) fn resolve_schema_references(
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
                Some(super::environment::TypeMember::Enum { identity, .. }) => {
                    Ok(Type::Enum(identity.clone(), Vec::new()))
                }
                Some(super::environment::TypeMember::Alias(value_type)) => {
                    resolve_schema_references(value_type.clone(), span, environment)
                }
                Some(super::environment::TypeMember::GenericAlias { parameters, .. }) => {
                    Err(missing_alias_arguments(&identity.name, *parameters, span))
                }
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
            .map(|types| {
                types
                    .into_iter()
                    .map(|value| resolve_schema_references(value, span, environment))
                    .collect()
            })
            .transpose()
            .map(Type::Function),
        Type::Task(result) => result
            .map(|result| resolve_schema_references(*result, span, environment).map(Box::new))
            .transpose()
            .map(Type::Task),
        Type::Channel(value) => value
            .map(|value| resolve_schema_references(*value, span, environment).map(Box::new))
            .transpose()
            .map(Type::Channel),
        Type::Tuple(values) => values
            .into_iter()
            .map(|value| resolve_schema_references(value, span, environment))
            .collect::<Result<Vec<_>, _>>()
            .map(Type::Tuple),
        Type::Record { fields, map } => map_record_fields(fields, map, |value| {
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
fn needs_resolution(part: &Type) -> bool {
    match part {
        Type::Resource(identity) | Type::Struct(Some(identity), _) => identity.is_unresolved(),
        Type::AliasApplication(..) => true,
        _ => false,
    }
}

/// A record type of `fields`, each with its type resolved by `resolve`.
fn map_record_fields(
    fields: std::rc::Rc<Vec<(String, Type)>>,
    map: bool,
    resolve: impl Fn(Type) -> Result<Type, SourceError>,
) -> Result<Type, SourceError> {
    std::rc::Rc::unwrap_or_clone(fields)
        .into_iter()
        .map(|(name, value)| Ok((name, resolve(value)?)))
        .collect::<Result<Vec<_>, _>>()
        .map(|fields| Type::Record {
            fields: fields.into(),
            map,
        })
}

/// Whether strict typing is previewed, with `SLUG_STRICT` set: a bare
/// collection annotation then holds values of any type, as it will once
/// typing is only strict (docs/decisions/2026-11-28-strict-typing-only.md).
pub(super) fn strict_typing() -> bool {
    static STRICT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *STRICT.get_or_init(|| {
        std::env::var_os("SLUG_STRICT").is_some_and(|value| !value.is_empty() && value != "0")
    })
}

fn resolve_name(name: &str, type_parameters: &[String]) -> Type {
    // Under strict typing a bare collection holds values of any type, which
    // are narrowed before use, rather than of types inference may fill.
    if strict_typing() {
        match name {
            "list" => return Type::List(Some(Box::new(Type::universal()))),
            "map" => {
                return Type::Map(Some((Box::new(Type::Any), Box::new(Type::universal()))));
            }
            "task" => return Type::Task(Some(Box::new(Type::universal()))),
            "chan" => return Type::Channel(Some(Box::new(Type::universal()))),
            _ => {}
        }
    }
    if let Some(index) = type_parameters
        .iter()
        .position(|parameter| parameter == name)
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
        "list" => Type::List(None),
        "map" => Type::Map(None),
        "fn" => Type::Function(None),
        "task" => Type::Task(None),
        "chan" => Type::Channel(None),
        "schema" => Type::Schema,
        "struct" => Type::Struct(None, Vec::new()),
        _ => Type::Resource(ResourceIdentity::unresolved(name)),
    }
}

fn resolve_application(
    name: &str,
    arguments: &[TypeAnnotation],
    type_parameters: &[String],
    span: &SourceSpan,
) -> Result<Type, SourceError> {
    super::stack::grow(|| {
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
            ("chan", [value]) => Ok(Type::Channel(Some(Box::new(value.clone())))),
            ("list" | "task" | "chan", _) => Err(wrong_type_arity(name, "1", span)),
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
fn expand_alias_application(
    name: &str,
    arguments: &[Type],
    span: &SourceSpan,
    environment: &Environment,
) -> Result<Type, SourceError> {
    match environment.type_member(name) {
        Some(super::environment::TypeMember::GenericAlias { parameters, body }) => {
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
        Some(super::environment::TypeMember::Alias(_)) => Err(SourceError::semantic(
            SourceErrorCode::InvalidTypeArguments,
            format!("type alias `{name}` cannot accept type arguments"),
            span.clone(),
        )),
        Some(super::environment::TypeMember::Enum {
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
            format!("unknown type constructor `{name}`"),
            span.clone(),
        )),
    }
}

/// The type `Result.Ok` names: the structs of an enum's payload case.
fn enum_case_type(name: &str, environment: &Environment) -> Option<Type> {
    let (enum_name, case) = name.rsplit_once('.')?;
    let Some(super::environment::TypeMember::Enum {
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
fn missing_alias_arguments(name: &str, parameters: usize, span: &SourceSpan) -> SourceError {
    SourceError::semantic(
        SourceErrorCode::InvalidTypeArguments,
        format!("type alias `{name}` needs {parameters} type argument(s)"),
        span.clone(),
    )
}

/// `value_type` with each `Type::Generic(i)` replaced by substitution `i`, or
/// by `unknown` when there is none.
pub(super) fn substitute(value_type: &Type, substitutions: &HashMap<usize, Type>) -> Type {
    match value_type {
        Type::Generic(index) => substitutions.get(index).cloned().unwrap_or(Type::Unknown),
        Type::List(argument) => Type::List(
            argument
                .as_ref()
                .map(|argument| Box::new(substitute(argument, substitutions))),
        ),
        Type::Map(arguments) => Type::Map(arguments.as_ref().map(|(key, value)| {
            (
                Box::new(substitute(key, substitutions)),
                Box::new(substitute(value, substitutions)),
            )
        })),
        Type::Function(signature) => Type::Function(signature.as_ref().map(|signature| {
            signature
                .iter()
                .map(|value| substitute(value, substitutions))
                .collect()
        })),
        Type::Task(result) => Type::Task(
            result
                .as_ref()
                .map(|result| Box::new(substitute(result, substitutions))),
        ),
        Type::Channel(value) => Type::Channel(
            value
                .as_ref()
                .map(|value| Box::new(substitute(value, substitutions))),
        ),
        Type::Tuple(elements) => Type::Tuple(
            elements
                .iter()
                .map(|element| substitute(element, substitutions))
                .collect(),
        ),
        // A union with no type parameter in it is unchanged, and already
        // normalized.
        Type::Union(_) if !value_type.contains_part(&|part| matches!(part, Type::Generic(_))) => {
            value_type.clone()
        }
        Type::Union(members) => Type::union(
            members
                .iter()
                .map(|member| substitute(member, substitutions)),
        ),
        Type::AliasApplication(name, arguments) => Type::AliasApplication(
            name.clone(),
            arguments
                .iter()
                .map(|argument| substitute(argument, substitutions))
                .collect(),
        ),
        Type::Recursive { name, body } => Type::Recursive {
            name: name.clone(),
            body: std::rc::Rc::new(substitute(body, substitutions)),
        },
        Type::Record { fields, map } => Type::Record {
            fields: fields
                .iter()
                .map(|(name, value)| (name.clone(), substitute(value, substitutions)))
                .collect::<Vec<_>>()
                .into(),
            map: *map,
        },
        Type::Struct(identity, arguments) => Type::Struct(
            identity.clone(),
            arguments
                .iter()
                .map(|argument| substitute(argument, substitutions))
                .collect(),
        ),
        Type::Enum(identity, arguments) => Type::Enum(
            identity.clone(),
            arguments
                .iter()
                .map(|argument| substitute(argument, substitutions))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn wrong_type_arity(name: &str, expected: &str, span: &SourceSpan) -> SourceError {
    SourceError::semantic(
        SourceErrorCode::InvalidTypeArguments,
        format!("type `{name}` expects {expected} argument(s)"),
        span.clone(),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{AlternativeType, AlternativeVariable, InferredAlternative, NominalIdentity, Type};

    #[test]
    fn inferred_alternatives_canonicalize_scoped_symbols() {
        let first = InferredAlternative::new(
            vec![
                AlternativeType::list(AlternativeType::variable(AlternativeVariable::new(7))),
                AlternativeType::list(AlternativeType::variable(AlternativeVariable::new(3))),
            ],
            AlternativeType::list(AlternativeType::union([
                AlternativeType::variable(AlternativeVariable::new(3)),
                AlternativeType::variable(AlternativeVariable::new(7)),
            ])),
        );
        let equivalent = InferredAlternative::new(
            vec![
                AlternativeType::list(AlternativeType::variable(AlternativeVariable::new(42))),
                AlternativeType::list(AlternativeType::variable(AlternativeVariable::new(99))),
            ],
            AlternativeType::list(AlternativeType::union([
                AlternativeType::variable(AlternativeVariable::new(99)),
                AlternativeType::variable(AlternativeVariable::new(42)),
            ])),
        );

        assert_eq!(first, equivalent);
        assert_eq!(first.to_string(), "(list<A0>, list<A1>) -> list<A0|A1>");
    }

    #[test]
    fn inferred_alternatives_substitute_symbols_without_source_generics() {
        let alternative = InferredAlternative::new(
            vec![
                AlternativeType::map(
                    AlternativeType::variable(AlternativeVariable::new(4)),
                    AlternativeType::variable(AlternativeVariable::new(5)),
                ),
                AlternativeType::concrete(Type::Generic(0)),
            ],
            AlternativeType::variable(AlternativeVariable::new(5)),
        );

        let (parameters, result) = alternative.substitute(&HashMap::from([
            (AlternativeVariable::new(0), Type::Str),
            (AlternativeVariable::new(1), Type::Num),
        ]));

        assert_eq!(
            parameters,
            vec![
                Type::Map(Some((Box::new(Type::Str), Box::new(Type::Num)))),
                Type::Generic(0),
            ]
        );
        assert_eq!(result, Type::Num);
    }

    #[test]
    fn any_excludes_nil_and_any_nil_is_universal() {
        let universal = Type::universal();

        assert!(Type::Str.is_assignable_to(&Type::Any));
        assert!(!Type::Nil.is_assignable_to(&Type::Any));
        assert!(Type::Str.is_assignable_to(&universal));
        assert!(Type::Nil.is_assignable_to(&universal));
    }

    #[test]
    fn unions_are_canonical_and_absorb_redundant_members() {
        assert_eq!(Type::union([Type::Any, Type::Str]), Type::Any);
        assert_eq!(
            Type::union([Type::Str, Type::Nil, Type::Any]),
            Type::universal()
        );
        assert_eq!(
            Type::union([Type::Str, Type::Nil, Type::Str]),
            Type::Union(vec![Type::Str, Type::Nil])
        );
        assert_eq!(Type::union([Type::Unknown, Type::Any]), Type::Unknown);
    }

    #[test]
    fn unions_normalize_nested_nominal_and_non_returning_members() {
        assert_eq!(Type::union([Type::Str, Type::Str]), Type::Str);
        assert_eq!(
            Type::union([Type::Str, Type::union([Type::Num, Type::Str])]),
            Type::Union(vec![Type::Num, Type::Str])
        );

        let file = Type::Resource(NominalIdentity::declared("slug.io.fs", "File"));
        assert_eq!(Type::union([file.clone(), file.clone()]), file);

        assert_eq!(Type::union([Type::Never, Type::Str]), Type::Str);
        assert_eq!(Type::union(Vec::new()), Type::Never);
        assert_eq!(Type::union([Type::Never, Type::Unknown]), Type::Unknown);
        assert_eq!(
            Type::union([Type::Never, Type::Any, Type::Nil]),
            Type::universal()
        );

        let repeated = (0..8).fold(Type::Never, |value, _| Type::union([value, Type::Str]));
        assert_eq!(repeated, Type::Str);
    }

    #[test]
    fn structured_types_are_reflexive() {
        let list = Type::List(Some(Box::new(Type::Str)));
        let tuple = Type::Tuple(vec![Type::Str, Type::Num]);

        assert!(list.is_assignable_to(&list));
        assert!(tuple.is_assignable_to(&tuple));
        assert!(Type::universal().is_assignable_to(&Type::universal()));
    }

    #[test]
    fn compound_types_retain_nominal_resource_identity() {
        let file = Type::Resource(NominalIdentity::declared("test", "File"));
        let socket = Type::Resource(NominalIdentity::declared("test", "Socket"));

        for wrap in [
            Type::List as fn(Option<Box<Type>>) -> Type,
            Type::Channel,
            Type::Task,
        ] {
            let files = wrap(Some(Box::new(file.clone())));
            let sockets = wrap(Some(Box::new(socket.clone())));
            assert!(files.is_assignable_to(&files));
            assert!(!files.is_assignable_to(&sockets));
            assert!(!sockets.is_assignable_to(&files));
        }

        let maybe_file = Type::union([file.clone(), Type::Nil]);
        let maybe_socket = Type::union([socket.clone(), Type::Nil]);
        assert!(!maybe_file.is_assignable_to(&maybe_socket));
        assert!(
            !Type::List(Some(Box::new(maybe_file)))
                .is_assignable_to(&Type::List(Some(Box::new(maybe_socket))))
        );
    }

    #[test]
    fn invariant_compounds_do_not_bypass_nominal_assignability() {
        let file = Type::Resource(NominalIdentity::declared("test", "File"));
        let socket = Type::Resource(NominalIdentity::declared("test", "Socket"));
        let file_map = Type::Map(Some((Box::new(Type::Str), Box::new(file.clone()))));
        let socket_map = Type::Map(Some((Box::new(Type::Str), Box::new(socket.clone()))));
        let file_function = Type::Function(Some(vec![file.clone(), file]));
        let socket_function = Type::Function(Some(vec![socket.clone(), socket]));

        assert!(!file_map.is_assignable_to(&socket_map));
        assert!(!socket_map.is_assignable_to(&file_map));
        assert!(!file_function.is_assignable_to(&socket_function));
        assert!(!socket_function.is_assignable_to(&file_function));
    }
}
