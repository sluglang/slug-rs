//! Structural match coverage: whether a match's cases cover every value of
//! its subject's type, and whether a case can match a value no earlier case
//! does, by list, tuple, record, and literal patterns
//! (docs/decisions/2026-12-04-exhaustive-matches.md).
//!
//! It is the usefulness algorithm of pattern matrices. A subject's type is
//! split into constructors: each member of a union; `true` and `false`;
//! `nil`; each literal type; a tuple of its elements; a list by its length,
//! up to the longest list pattern, and one longer; a record by the fields
//! its patterns name. A type with no constructors of its own, as `num` or
//! `map<str, num>`, is one opaque constructor, which only a pattern matching
//! every value covers.
//!
//! It is conservative both ways. Where it cannot tell, a pattern does not
//! cover a value, so a match may be reported as not exhaustive when it is,
//! but never the reverse; and a pattern may still match one, so a case is
//! reported unreachable only when earlier cases certainly cover it.

use slug_vm::Value;

use super::{
    super::ast::{MapPatternKey, Pattern},
    Environment, Type, literal_type, type_intersection,
};

/// One pattern of one column, as written, or a wildcard standing for a part
/// a pattern does not name.
#[derive(Clone)]
enum Pat<'a> {
    Wild,
    /// A pattern that matches only values of the type, as a case's `x: num`
    /// or a nested `c: str`.
    Typed(Type, Box<Pat<'a>>),
    Ast(&'a Pattern),
}

/// What a value of a subject type is made of, at the top.
#[derive(Clone, Debug, PartialEq)]
enum Ctor {
    /// A type matched only whole.
    Opaque,
    Bool(bool),
    Nil,
    /// A literal type's one value.
    Literal,
    Tuple,
    /// A list of exactly this many elements.
    Length(usize),
    /// A list of at least this many elements.
    AtLeast(usize),
    /// A record, by the fields its patterns name.
    Record(Vec<String>),
}

/// A constructor, the member of the subject's type it is of, and the types
/// of its parts.
struct Constructor {
    ctor: Ctor,
    member: Type,
    parts: Vec<Type>,
}

/// One case's pattern, with the type its case constrains it to, if any.
pub(super) struct CaseRow<'a> {
    pub(super) constraint: Option<Type>,
    pub(super) pattern: &'a Pattern,
}

impl<'a> CaseRow<'a> {
    fn pat(&self) -> Pat<'a> {
        let pattern = Pat::Ast(self.pattern);
        match &self.constraint {
            Some(constraint) => Pat::Typed(constraint.clone(), Box::new(pattern)),
            None => pattern,
        }
    }
}

/// Whether `rows`, the patterns of a match's unguarded cases, cover every
/// value of `subject`.
pub(super) fn exhaustive(subject: &Type, rows: &[CaseRow], environment: &Environment) -> bool {
    let matrix = rows.iter().map(|row| vec![row.pat()]).collect::<Vec<_>>();
    !useful(
        &matrix,
        &[Pat::Wild],
        std::slice::from_ref(subject),
        environment,
    )
}

/// Whether `row` may match a value of `subject` that `earlier`, the patterns
/// of the unguarded cases before it, do not.
pub(super) fn reachable(
    subject: &Type,
    earlier: &[CaseRow],
    row: &CaseRow,
    environment: &Environment,
) -> bool {
    let matrix = earlier
        .iter()
        .map(|row| vec![row.pat()])
        .collect::<Vec<_>>();
    useful(
        &matrix,
        &[row.pat()],
        std::slice::from_ref(subject),
        environment,
    )
}

/// Whether some values of `types` match `query` and no row of `matrix`.
fn useful(matrix: &[Vec<Pat>], query: &[Pat], types: &[Type], environment: &Environment) -> bool {
    super::super::stack::grow(|| {
        let (Some((first, rest)), Some((first_type, rest_types))) =
            (query.split_first(), types.split_first())
        else {
            return matrix.is_empty();
        };
        let column = matrix
            .iter()
            .filter_map(|row| row.first())
            .chain(std::iter::once(first))
            .collect::<Vec<_>>();
        let constructors = constructors(first_type, &column, environment);
        // A wildcard query over a column some constructor of which no row
        // names: the rows that start with a wildcard decide it, as they are
        // all that match that constructor, and match every other one too.
        // Checking each constructor instead takes time exponential in the
        // number of columns.
        if matches!(normalize(first, environment), Pat::Wild) {
            let named = |constructor: &Constructor| {
                matrix.iter().any(|row| {
                    row.first().is_some_and(|head| {
                        !matches!(normalize(head, environment), Pat::Wild)
                            && specialize(head, constructor, false, environment).is_some()
                    })
                })
            };
            if constructors.iter().any(|constructor| !named(constructor)) {
                let default = matrix
                    .iter()
                    .filter(|row| {
                        row.first()
                            .is_some_and(|head| matches!(normalize(head, environment), Pat::Wild))
                    })
                    .map(|row| row[1..].to_vec())
                    .collect::<Vec<_>>();
                return useful(&default, rest, rest_types, environment);
            }
        }
        constructors.iter().any(|constructor| {
            let Some(mut query) = specialize(first, constructor, true, environment) else {
                return false;
            };
            query.extend(rest.iter().cloned());
            let specialized = matrix
                .iter()
                .filter_map(|row| {
                    let (head, tail) = row.split_first()?;
                    let mut parts = specialize(head, constructor, false, environment)?;
                    parts.extend(tail.iter().cloned());
                    Some(parts)
                })
                .collect::<Vec<_>>();
            let mut types = constructor.parts.clone();
            types.extend(rest_types.iter().cloned());
            useful(&specialized, &query, &types, environment)
        })
    })
}

/// The constructors of `subject`, splitting a list by the lengths `column`'s
/// patterns name and a record by the fields they name.
fn constructors(subject: &Type, column: &[&Pat], environment: &Environment) -> Vec<Constructor> {
    let members = match subject.unfolded() {
        Type::Union(members) => members.iter().map(Type::unfolded).collect(),
        Type::Never => Vec::new(),
        other => vec![other],
    };
    let mut constructors = Vec::new();
    for member in members {
        let one = |ctor: Ctor, parts: Vec<Type>| Constructor {
            ctor,
            member: member.clone(),
            parts,
        };
        match &member {
            Type::Bool => {
                constructors.push(one(Ctor::Bool(true), Vec::new()));
                constructors.push(one(Ctor::Bool(false), Vec::new()));
            }
            Type::Nil => constructors.push(one(Ctor::Nil, Vec::new())),
            Type::Text(_) | Type::Number(_) => constructors.push(one(Ctor::Literal, Vec::new())),
            Type::Tuple(elements) => constructors.push(one(Ctor::Tuple, elements.clone())),
            Type::List(_) | Type::Bytes => {
                let element = match &member {
                    Type::List(Some(element)) => element.as_ref().clone(),
                    Type::Bytes => Type::Num,
                    _ => Type::universal(),
                };
                let longest = column
                    .iter()
                    .filter_map(|pat| list_items(pat, environment))
                    .max()
                    .unwrap_or(0);
                for length in 0..=longest {
                    constructors.push(one(Ctor::Length(length), vec![element.clone(); length]));
                }
                constructors.push(one(
                    Ctor::AtLeast(longest + 1),
                    vec![element.clone(); longest + 1],
                ));
            }
            Type::Record { fields, .. } => {
                let mut names = column
                    .iter()
                    .filter_map(|pat| map_keys(pat, environment))
                    .flatten()
                    .filter(|name| fields.iter().any(|(field, _)| field == name))
                    .collect::<Vec<_>>();
                names.sort();
                names.dedup();
                let parts = names
                    .iter()
                    .map(|name| member.record_field(name).cloned().unwrap_or(Type::Nil))
                    .collect();
                constructors.push(one(Ctor::Record(names), parts));
            }
            // A struct has every field its schema declares, so field
            // patterns split it as they do a record type.
            Type::Struct(Some(identity), arguments)
                if let Some(fields) =
                    super::super::semantic::schema_fields(identity, arguments) =>
            {
                let mut names = column
                    .iter()
                    .filter_map(|pat| map_keys(pat, environment))
                    .flatten()
                    .filter(|name| fields.contains_key(name))
                    .collect::<Vec<_>>();
                names.sort();
                names.dedup();
                let parts = names
                    .iter()
                    .map(|name| fields.get(name).cloned().unwrap_or(Type::Nil))
                    .collect();
                constructors.push(one(Ctor::Record(names), parts));
            }
            _ => constructors.push(one(Ctor::Opaque, Vec::new())),
        }
    }
    constructors
}

/// The pattern `pat` stands for, once wildcards, bindings, `@` names, and
/// nested typed patterns are seen through.
fn normalize<'a>(pat: &Pat<'a>, environment: &Environment) -> Pat<'a> {
    match pat {
        Pat::Ast(Pattern::Wildcard | Pattern::Binding(_)) => Pat::Wild,
        Pat::Ast(Pattern::At { pattern, .. }) => normalize(&Pat::Ast(pattern), environment),
        Pat::Ast(Pattern::Typed { pattern, span, .. }) => {
            match environment.pattern_constraint(span) {
                Some(constraint) => Pat::Typed(constraint, Box::new(Pat::Ast(pattern))),
                None => normalize(&Pat::Ast(pattern), environment),
            }
        }
        other => other.clone(),
    }
}

/// How many items a list pattern names before its rest, if `pat` is one.
fn list_items(pat: &Pat, environment: &Environment) -> Option<usize> {
    match normalize(pat, environment) {
        Pat::Ast(Pattern::List { items, .. }) => Some(items.len()),
        Pat::Typed(_, inner) => list_items(&inner, environment),
        _ => None,
    }
}

/// The string keys a map pattern names, if `pat` is one.
fn map_keys(pat: &Pat, environment: &Environment) -> Option<Vec<String>> {
    match normalize(pat, environment) {
        Pat::Ast(Pattern::Map { entries, .. }) => Some(
            entries
                .iter()
                .filter_map(|(key, _)| match key {
                    MapPatternKey::String(name) => Some(name.clone()),
                    MapPatternKey::Computed(_) => None,
                })
                .collect(),
        ),
        Pat::Typed(_, inner) => map_keys(&inner, environment),
        _ => None,
    }
}

/// The parts of `pat` for `constructor`, when it matches every value of it,
/// or, with `may`, when it may match some.
fn specialize<'a>(
    pat: &Pat<'a>,
    constructor: &Constructor,
    may: bool,
    environment: &Environment,
) -> Option<Vec<Pat<'a>>> {
    let wild = || Some(vec![Pat::Wild; constructor.parts.len()]);
    match normalize(pat, environment) {
        Pat::Wild => wild(),
        Pat::Typed(constraint, inner) => {
            let fits = if may {
                may_overlap(&constructor.member, &constraint)
            } else {
                covers_type(&constructor.member, &constraint)
            };
            if fits {
                specialize(&inner, constructor, may, environment)
            } else {
                None
            }
        }
        Pat::Ast(pattern) => match (pattern, &constructor.ctor) {
            (Pattern::Literal(Value::Bool(value)), Ctor::Bool(bool)) => {
                (value == bool).then(Vec::new)
            }
            (Pattern::Literal(Value::Nil), Ctor::Nil) => Some(Vec::new()),
            (Pattern::Literal(value), Ctor::Literal) => {
                (literal_type(value).as_ref() == Some(&constructor.member)).then(Vec::new)
            }
            (Pattern::List { items, rest }, Ctor::Tuple | Ctor::Length(_) | Ctor::AtLeast(_)) => {
                let length = constructor.parts.len();
                let fits = match (&constructor.ctor, rest) {
                    (Ctor::AtLeast(_), None) => false,
                    (_, None) => items.len() == length,
                    (_, Some(_)) => items.len() <= length,
                };
                fits.then(|| {
                    let mut parts = items.iter().map(Pat::Ast).collect::<Vec<_>>();
                    parts.resize(length, Pat::Wild);
                    parts
                })
            }
            // `{}` matches only an empty map, so it covers no map or
            // record type, though it may match one of their values.
            (
                Pattern::Map {
                    entries,
                    rest: None,
                    ..
                },
                _,
            ) if entries.is_empty() => {
                if may {
                    wild()
                } else {
                    None
                }
            }
            // `{...}` matches every map, of any keys.
            (
                Pattern::Map {
                    entries,
                    rest: Some(_),
                    exact: false,
                },
                Ctor::Opaque | Ctor::Record(_),
            ) if entries.is_empty()
                && matches!(
                    constructor.member,
                    Type::Map(_) | Type::Record { .. } | Type::Struct(..)
                ) =>
            {
                wild()
            }
            (Pattern::Map { entries, exact, .. }, Ctor::Record(names)) => {
                // An exact pattern rejects other keys, which a record type
                // allows, so it covers none of its values.
                if *exact && !may {
                    return None;
                }
                let mut parts = vec![Pat::Wild; names.len()];
                for (key, value) in entries {
                    let MapPatternKey::String(key) = key else {
                        return may.then(|| vec![Pat::Wild; names.len()]);
                    };
                    // A key the record type does not list may still be
                    // there, as a record type allows other keys.
                    match names.iter().position(|name| name == key) {
                        Some(index) => parts[index] = Pat::Ast(value),
                        None if may => {}
                        None => return None,
                    }
                }
                Some(parts)
            }
            // A pattern that may match part of a type matched only whole, as
            // a literal of a `str`, a map pattern of a `map<str, num>`, or one
            // of an enum's cases.
            (
                Pattern::Literal(_)
                | Pattern::Map { .. }
                | Pattern::List { .. }
                | Pattern::EnumCase { .. },
                Ctor::Opaque,
            ) if may => Some(Vec::new()),
            (Pattern::Pinned(_) | Pattern::Bytes { .. } | Pattern::MapAll, _) if may => wild(),
            _ => None,
        },
    }
}

/// Whether a value of `member` may be of `constraint`: as their
/// intersection says, and always for a member of `any`, of unknown type, or
/// of a type parameter, which may be a value of any type but `nil`.
fn may_overlap(member: &Type, constraint: &Type) -> bool {
    match member {
        Type::Unknown | Type::Generic(_) => true,
        Type::Any => !matches!(constraint, Type::Nil),
        _ => {
            matches!(constraint, Type::Unknown | Type::Any | Type::Generic(_))
                || type_intersection(member, constraint).is_some()
        }
    }
}

/// Whether every value of `member` is of `constraint`. A value of unknown
/// type or of a type parameter may be of any type, so only a constraint of
/// every type covers it, though the checker lets it pass for any.
fn covers_type(member: &Type, constraint: &Type) -> bool {
    let everything = |constraint: &Type| {
        matches!(constraint, Type::Unknown)
            || constraint.contains_part(&|part| matches!(part, Type::Any))
                && Type::Nil.is_assignable_to(constraint)
    };
    match member {
        Type::Unknown | Type::Generic(_) => everything(constraint),
        Type::Any => constraint.contains_part(&|part| matches!(part, Type::Any)),
        _ => member.is_assignable_to(constraint),
    }
}
