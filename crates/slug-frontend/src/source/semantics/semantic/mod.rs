//! The checker's types: `Type`, nominal identities, struct schemas' fields,
//! the scoped state type checks run under, union normalization, and
//! substitution. Its children hold the rest:
//!
//! - `assignability`: whether one type may stand where another is expected.
//! - `resolve`: annotations resolved to types, through names and aliases.
//! - `display`: types written as source spells them.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

mod assignability;
pub(in crate::source) use assignability::{entry_cannot_establish, holds_everything, own_generics};
mod display;
mod resolve;

pub(super) use resolve::{
    CHAN_IS_NOT_A_TYPE, resolve_annotation, resolve_resource_references, resolve_schema_references,
    resolve_static_annotation,
};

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
    /// For an enum, the line and column of its declaration, which the runtime
    /// keeps with each payload case's schema.
    position: Option<(u32, u32)>,
}

impl NominalIdentity {
    pub(super) fn declared(path: impl Into<String>, name: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            declaration_path: path.into(),
            declaration_name: name.clone(),
            name,
            runtime_module: None,
            position: None,
        }
    }

    pub(in crate::source) fn unresolved(name: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            declaration_path: String::new(),
            declaration_name: name.clone(),
            name,
            runtime_module: None,
            position: None,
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

    /// Records where an enum was declared.
    pub(super) fn set_position(&mut self, line: u32, column: u32) {
        self.position = Some((line, column));
    }

    /// For an enum payload case's schema, where its enum was declared and
    /// its own name there, which the runtime keeps with the schema.
    pub(super) fn case_declaration(&self) -> Option<(&str, u32, u32, &str)> {
        let (line, column) = self.position?;
        let (_, case) = self.declaration_name.rsplit_once('.')?;
        Some((&self.declaration_path, line, column, case))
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
            position: self.position,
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
            position: self.position,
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

/// The first index of the type parameters a polymorphic function type binds:
/// its own are `Generic(first..)`, above any a function declares, so that
/// one cannot be taken for the other.
pub(super) const POLY_BASE: usize = 1 << 20;

/// The names a polymorphic function type's parameters were written with, for
/// a diagnostic. They are not part of the type: `fn<T>(T):T` and
/// `fn<U>(U):U` are the same type.
#[derive(Clone, Debug)]
pub(super) struct BinderNames(pub(super) std::rc::Rc<[String]>);

impl PartialEq for BinderNames {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for BinderNames {}

impl Hash for BinderNames {
    fn hash<H: Hasher>(&self, _: &mut H) {}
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
    /// The end of a channel values are sent into; with no element type, a
    /// bare `sink`, which can only be closed.
    Sink(Option<Box<Type>>),
    /// The end of a channel values are received from.
    Source(Option<Box<Type>>),
    Schema,
    /// A struct of the schema the identity names, or of any schema; for a
    /// generic schema, with its type arguments, empty when they are unknown.
    Struct(Option<SchemaIdentity>, Vec<Type>),
    Tuple(Vec<Type>),
    /// A record type, as `{name: str}`: a map whose value at each field's
    /// string key, or a struct whose field of that name, conforms to the
    /// field's type, whatever other keys or fields it has. Fields are sorted
    /// by name; build one with [`Type::record`]. With `map`, the type of a
    /// map literal: a map whose keys are exactly these strings. With
    /// `closed`, a closed record type, `{| name: str |}`, which an annotation
    /// writes: also a map of exactly these keys, but declared, so its field
    /// types are kept as written and it is never widened as a literal's is.
    /// A record is at most one of the two.
    /// The fields are shared, so a large record type, as a program's state,
    /// clones in constant time.
    Record {
        fields: std::rc::Rc<Vec<(String, Type)>>,
        map: bool,
        closed: bool,
    },
    Generic(usize),
    /// A function type that is generic in type parameters of its own, as a
    /// record field `fn<T>(list<T>):T`: each call infers them afresh. They
    /// are `Generic(first..first + names.len())` in `signature`, the result
    /// then the parameters. `first` is where the polymorphic types around
    /// this one end, so a type means the same wherever it is written, and a
    /// type inside another has parameters of its own.
    Poly {
        first: usize,
        names: BinderNames,
        signature: Vec<Type>,
        /// Each own parameter's bound, a record type it must meet, or none.
        /// A bound is part of the type: two that differ in one are different.
        bounds: Vec<Option<Type>>,
    },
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

/// The field types of every schema a value of the generic nominal type
/// `identity` applied to `arguments` may be: a struct's own schema, or each
/// payload case of an enum, with the arguments for its type parameters.
/// `None` when the checker has seen none of them.
pub(super) fn nominal_field_types(
    identity: &NominalIdentity,
    arguments: &[Type],
) -> Option<Vec<Type>> {
    let schemas = SCHEMA_FIELDS.with(|schemas| {
        schemas
            .borrow()
            .iter()
            .filter(|(schema, _)| {
                *schema == identity || schema.case_enum().as_ref() == Some(identity)
            })
            .map(|(_, fields)| fields.clone())
            .collect::<Vec<_>>()
    });
    if schemas.is_empty() {
        return None;
    }
    Some(
        schemas
            .into_iter()
            .flat_map(|(arity, fields)| instantiate_fields(arity, fields, arguments).into_values())
            .collect(),
    )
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
        Type::List(Some(value))
        | Type::Task(Some(value))
        | Type::Sink(Some(value))
        | Type::Source(Some(value)) => uses_type_parameter(value),
        Type::Map(Some((key, value))) => uses_type_parameter(key) || uses_type_parameter(value),
        Type::Function(Some(values))
        | Type::Tuple(values)
        | Type::Union(values)
        | Type::AliasApplication(_, values)
        | Type::Struct(_, values)
        | Type::Enum(_, values) => values.iter().any(uses_type_parameter),
        Type::Record { fields, .. } => fields.iter().any(|(_, field)| uses_type_parameter(field)),
        Type::Recursive { body, .. } => uses_type_parameter(body),
        // Its own parameters are bound by it, so only another's counts.
        Type::Poly {
            signature, bounds, ..
        } => signature.iter().chain(bounds.iter().flatten()).any(|part| {
            part.contains_part(&|part| matches!(part, Type::Generic(index) if *index < POLY_BASE))
        }),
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
            Self::Poly {
                first,
                names,
                signature,
                bounds,
            } => Self::Poly {
                first: *first,
                names: names.clone(),
                signature: signature.clone(),
                bounds: bounds.clone(),
            },
            Self::Task(result) => Self::Task(result.clone()),
            Self::Sink(value) => Self::Sink(value.clone()),
            Self::Source(value) => Self::Source(value.clone()),
            Self::Schema => Self::Schema,
            Self::Struct(identity, arguments) => Self::Struct(identity.clone(), arguments.clone()),
            Self::Tuple(elements) => Self::Tuple(elements.clone()),
            Self::Record {
                fields,
                map,
                closed,
            } => Self::Record {
                fields: fields.clone(),
                map: *map,
                closed: *closed,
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

std::thread_local! {
    /// How many type parameters are fixed types where the checker is: those
    /// of the function whose body it checks, and of the functions around it.
    static FIXED_TYPE_PARAMETERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many type parameters are fixed types where the checker is.
pub(super) fn type_parameters_in_scope() -> usize {
    FIXED_TYPE_PARAMETERS.with(std::cell::Cell::get)
}

/// Runs `work` in the body of a function with `count` type parameters in
/// scope; with none, the count around it stays, for a function inside a
/// generic one.
pub(super) fn with_fixed_type_parameters<R>(count: usize, work: impl FnOnce() -> R) -> R {
    if count == 0 {
        return work();
    }
    let outer = FIXED_TYPE_PARAMETERS.with(|fixed| fixed.replace(count));
    let result = work();
    FIXED_TYPE_PARAMETERS.with(|fixed| fixed.set(outer));
    result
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
        Type::Poly {
            first,
            names,
            signature,
            bounds,
        } => {
            let present = bounds.iter().flatten().cloned().collect::<Vec<_>>();
            let (new_signature, new_present) = (all(signature), all(&present));
            if new_signature.is_none() && new_present.is_none() {
                return None;
            }
            let mut replaced = new_present.unwrap_or(present).into_iter();
            Some(Type::Poly {
                first: *first,
                names: names.clone(),
                signature: new_signature.unwrap_or_else(|| signature.clone()),
                bounds: bounds
                    .iter()
                    .map(|bound| bound.as_ref().and_then(|_| replaced.next()))
                    .collect(),
            })
        }
        Type::Task(Some(result)) => boxed(result).map(|result| Type::Task(Some(result))),
        Type::Sink(Some(value)) => boxed(value).map(|value| Type::Sink(Some(value))),
        Type::Source(Some(value)) => boxed(value).map(|value| Type::Source(Some(value))),
        Type::Tuple(elements) => all(elements).map(Type::Tuple),
        Type::Record {
            fields,
            map,
            closed,
        } => {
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
                closed: *closed,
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

impl Type {
    /// A polymorphic function type: `signature`, its result then its
    /// parameters, with its own type parameters from `first`.
    pub(super) fn poly(
        first: usize,
        names: BinderNames,
        signature: Vec<Type>,
        bounds: Vec<Option<Type>>,
    ) -> Self {
        Self::Poly {
            first,
            names,
            signature,
            bounds,
        }
    }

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
            Self::Struct(Some(identity), arguments) if identity.case_enum().is_some() => {
                let enumeration = identity.case_enum().expect("a payload case has an enum");
                let case = identity.name.rsplit('.').next().unwrap_or(&identity.name);
                let name = format!("{}.{case}", enumeration.diagnostic_name());
                if arguments.is_empty() {
                    name
                } else {
                    format!(
                        "{name}<{}>",
                        arguments
                            .iter()
                            .map(Self::diagnostic_display)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            }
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
            Self::Sink(Some(value)) => format!("sink<{}>", value.diagnostic_display()),
            Self::Source(Some(value)) => format!("source<{}>", value.diagnostic_display()),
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
            | Self::Sink(None)
            | Self::Source(None)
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
            | Self::Poly { .. }
            | Self::Task(Some(_))
            | Self::Sink(Some(_))
            | Self::Source(Some(_))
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
    pub(super) fn record(fields: Vec<(String, Self)>, map: bool) -> Self {
        Self::record_of_kind(fields, map, false)
    }

    /// A record of the kind given: a map literal's with `map`, a closed
    /// record type with `closed`, else an open one.
    pub(super) fn record_of_kind(mut fields: Vec<(String, Self)>, map: bool, closed: bool) -> Self {
        debug_assert!(
            !(map && closed),
            "a record is not both a literal and closed"
        );
        fields.sort_by(|(left, _), (right, _)| left.cmp(right));
        Self::Record {
            fields: std::rc::Rc::new(fields),
            map,
            closed,
        }
    }

    /// The standard error, `Error`: `{| type: str, msg: str, code: any|nil,
    /// data: any|nil, cause: any|nil |}`. `lib/slug/builtin.slug` declares it,
    /// and a test holds the two together.
    pub(super) fn standard_error() -> Self {
        Self::record_of_kind(
            vec![
                ("type".into(), Self::Str),
                ("msg".into(), Self::Str),
                ("code".into(), Self::universal()),
                ("data".into(), Self::universal()),
                ("cause".into(), Self::universal()),
            ],
            false,
            true,
        )
    }

    /// Whether the keys of this record type are exactly its fields: a map
    /// literal's type, or a closed record type.
    pub(super) fn is_exact_record(&self) -> bool {
        matches!(
            self,
            Self::Record { map: true, .. } | Self::Record { closed: true, .. }
        )
    }

    /// A map literal's record type as the map type it also is, of string keys
    /// and the union of its fields' types; any other type as it is.
    pub(super) fn as_map(&self) -> Self {
        match self {
            Self::Record { fields, .. } if self.is_exact_record() => Self::Map(Some((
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
            Self::Record {
                fields, map: true, ..
            } => Self::record(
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
            Self::List(Some(inner))
            | Self::Task(Some(inner))
            | Self::Sink(Some(inner))
            | Self::Source(Some(inner)) => inner.contains_part(test),
            Self::Recursive { body, .. } => body.contains_part(test),
            Self::Poly {
                signature, bounds, ..
            } => {
                signature.iter().any(|part| part.contains_part(test))
                    || bounds.iter().flatten().any(|part| part.contains_part(test))
            }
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
            Self::Poly {
                first,
                names,
                signature,
                bounds,
            } => Self::Poly {
                first,
                names,
                signature: signature.into_iter().map(Self::widen_unknown).collect(),
                bounds: bounds
                    .into_iter()
                    .map(|bound| bound.map(Self::widen_unknown))
                    .collect(),
            },
            Self::Task(result) => Self::Task(result.map(|result| Box::new(result.widen_unknown()))),
            Self::Sink(value) => Self::Sink(value.map(|value| Box::new(value.widen_unknown()))),
            Self::Source(value) => Self::Source(value.map(|value| Box::new(value.widen_unknown()))),
            Self::Tuple(elements) => {
                Self::Tuple(elements.into_iter().map(Self::widen_unknown).collect())
            }
            Self::Record {
                fields,
                map,
                closed,
            } => Self::Record {
                fields: std::rc::Rc::unwrap_or_clone(fields)
                    .into_iter()
                    .map(|(name, value)| (name, value.widen_unknown()))
                    .collect::<Vec<_>>()
                    .into(),
                map,
                closed,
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

    /// The type of a `var` declared without an annotation from a value of
    /// this type: a record keeps its fields, as do the records that are
    /// their values, and anything else is widened as `widen_literals` does.
    pub(super) fn widen_for_var(&self) -> Self {
        match self {
            Self::Record {
                fields,
                map: true,
                closed,
            } => Self::Record {
                fields: std::rc::Rc::new(
                    fields
                        .iter()
                        .map(|(name, value)| (name.clone(), value.widen_for_var()))
                        .collect(),
                ),
                map: true,
                closed: *closed,
            },
            other => other.widen_literals(),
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
        // Only a literal field can differ, so the other side is searched
        // for those alone.
        (Type::Record { fields, .. }, Type::Record { .. }) => fields.iter().any(|(name, value)| {
            matches!(value, Type::Text(_) | Type::Number(_))
                && differ(value, right.record_field(name))
        }),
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

std::thread_local! {
    /// Whether `substitute` keeps a type parameter it has no substitution
    /// for, as `substitute_known` does.
    static KEEP_UNRESOLVED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `value_type` with each `Type::Generic(i)` that has a substitution replaced
/// by it, and the rest kept, for a diagnostic: `list<T>` rather than
/// `list<unknown>` where nothing determined `T`.
pub(super) fn substitute_known(value_type: &Type, substitutions: &HashMap<usize, Type>) -> Type {
    let outer = KEEP_UNRESOLVED.with(|keep| keep.replace(true));
    let result = substitute(value_type, substitutions);
    KEEP_UNRESOLVED.with(|keep| keep.set(outer));
    result
}

/// A polymorphic type with `substitutions` made in it. Its own parameters
/// stay its own, whatever is substituted around it.
fn substitute_poly(
    first: usize,
    names: &BinderNames,
    signature: &[Type],
    bounds: &[Option<Type>],
    substitutions: &HashMap<usize, Type>,
) -> Type {
    let mut inner = substitutions.clone();
    for index in first..first + names.0.len() {
        inner.insert(index, Type::Generic(index));
    }
    Type::Poly {
        first,
        names: names.clone(),
        signature: signature
            .iter()
            .map(|value| substitute(value, &inner))
            .collect(),
        bounds: bounds
            .iter()
            .map(|bound| bound.as_ref().map(|bound| substitute(bound, &inner)))
            .collect(),
    }
}

/// `value_type` with each `Type::Generic(i)` replaced by substitution `i`, or
/// by `unknown` when there is none.
pub(super) fn substitute(value_type: &Type, substitutions: &HashMap<usize, Type>) -> Type {
    match value_type {
        Type::Generic(index) => substitutions.get(index).cloned().unwrap_or_else(|| {
            if KEEP_UNRESOLVED.with(std::cell::Cell::get) {
                Type::Generic(*index)
            } else {
                Type::Unknown
            }
        }),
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
        Type::Poly {
            first,
            names,
            signature,
            bounds,
        } => substitute_poly(*first, names, signature, bounds, substitutions),
        Type::Task(result) => Type::Task(
            result
                .as_ref()
                .map(|result| Box::new(substitute(result, substitutions))),
        ),
        Type::Sink(value) => Type::Sink(
            value
                .as_ref()
                .map(|value| Box::new(substitute(value, substitutions))),
        ),
        Type::Source(value) => Type::Source(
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
        Type::Record {
            fields,
            map,
            closed,
        } => Type::Record {
            fields: fields
                .iter()
                .map(|(name, value)| (name.clone(), substitute(value, substitutions)))
                .collect::<Vec<_>>()
                .into(),
            map: *map,
            closed: *closed,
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

#[cfg(test)]
mod tests {
    use super::{NominalIdentity, Type};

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
            Type::Sink,
            Type::Source,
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
