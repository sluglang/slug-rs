//! `match` expressions: the subject, each case, and coverage.

use super::Continuation;
use super::check_expression;
use super::check_expression_with_flow;
use super::declarations::known_struct_schema;
use super::expectation::literal_type;
use super::narrowing::FlowFact;
use super::narrowing::apply_flow_facts;
use super::narrowing::condition_facts;
use super::narrowing::lists_literal;
use super::narrowing::may_assign;
use super::narrowing::tag_split;
use super::patterns::bind_case_pattern;
use super::patterns::check_case_pattern;
use super::patterns::covers_struct;
use super::patterns::enum_case;
use super::patterns::enum_cases;
use super::patterns::enum_cases_for_constraint;
use super::patterns::is_closed_coverage_type;
use super::patterns::is_irrefutable_pattern;
use super::patterns::join_branches;
use super::patterns::literal_subject;
use super::patterns::non_exhaustive;
use super::patterns::pattern_covers;
use super::patterns::runtime_constraint;
use super::patterns::strict_kind;
use super::patterns::subject_root;
use super::patterns::with_subject_arguments;
use super::type_relations::type_intersection;
use super::type_relations::type_subtract;
use super::value_type;
use crate::source::SourceError;
use crate::source::SourceErrorCode;
use crate::source::ast::Expr;
use crate::source::ast::ExprKind;
use crate::source::ast::MatchCase;
use crate::source::ast::Pattern;
use crate::source::environment::Environment;
use crate::source::semantic::Type;
use slug_vm::ValueKind;

/// A `match`: its subject, each case's patterns, guard, and value, and
/// whether its cases cover the subject and each can match.
#[allow(clippy::too_many_lines)]
pub(super) fn check_match(
    expression: &Expr,
    subject: Option<&Expr>,
    cases: &[MatchCase],
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    let subject_type = subject
        .as_ref()
        .map(|subject| check_expression(subject, environment, type_parameters))
        .transpose()?
        .or_else(|| environment.implicit_subject(&expression.span))
        .unwrap_or_else(Type::universal);
    let mut enum_remaining = enum_cases(&subject_type, environment);
    let coverage_enabled = enum_remaining.is_some() || is_closed_coverage_type(&subject_type);
    let mut remaining = coverage_enabled.then_some(subject_type.clone());
    if enum_remaining.is_some() {
        remaining = None;
    }
    let mut results = Vec::new();
    let mut surviving_subject_types = Vec::new();
    // The patterns of the unguarded cases so far, with the types
    // their cases constrain them to, for structural coverage.
    let mut covering: Vec<super::coverage::CaseRow> = Vec::new();
    // The type a value can still have on reaching each case, after
    // every earlier unguarded case that matches it whole.
    let mut unmatched = Some(subject_type.clone());
    // For a match over a tag, as `match item.kind`, the binding
    // whose tag it is and the members it may still be.
    let mut tagged = match subject.map(|subject| &subject.kind) {
        Some(ExprKind::Index { collection, index }) => match &collection.kind {
            ExprKind::Name(name) => environment
                .lookup(name)
                .filter(|binding| binding.declared.is_none())
                .filter(|binding| matches!(binding.value_type.unfolded(), Type::Union(_)))
                .map(|binding| {
                    (
                        name.clone(),
                        index.as_ref().clone(),
                        binding.value_type.clone(),
                    )
                }),
            _ => None,
        },
        _ => None,
    };
    let mut arms = Vec::new();
    // Whether an earlier case's guard may have assigned the subject.
    let mut subject_changed = false;
    for case in cases {
        let reaching_type = unmatched.clone().unwrap_or_else(|| subject_type.clone());
        let mut scoped = environment.clone();
        scoped.enter_scope();
        let mut constraints = Vec::new();
        let mut irrefutable_constraints = Vec::new();
        for pattern in &case.patterns {
            let constraint = check_case_pattern(pattern, &mut scoped, type_parameters, &case.span)?
                .map(|constraint| with_subject_arguments(&constraint, &reaching_type));
            constraints.push(constraint.clone());
            if is_irrefutable_pattern(&pattern.pattern) {
                irrefutable_constraints.push(constraint.clone());
            } else if let Pattern::Literal(value) = &pattern.pattern
                && value.kind() == ValueKind::Nil
            {
                // `nil` is the only value of its type, so its
                // literal covers the type whole.
                irrefutable_constraints.push(Some(Type::Nil));
            } else if let Some(covered) = pattern_covers(&pattern.pattern, &reaching_type) {
                // A pattern of a union's tag and bindings covers
                // the members it may match.
                irrefutable_constraints.push(Some(covered));
            } else if let Pattern::Literal(value) = &pattern.pattern
                && let Some(literal) = literal_type(value)
                && lists_literal(&reaching_type, &literal)
            {
                // So does a string or number of a literal type
                // the subject lists.
                irrefutable_constraints.push(Some(literal));
            }
            // A kind with nothing said of its contents, as
            // `l:list`, binds what of the subject is of that kind,
            // as a `list<Value>` of a `Value`.
            let bound = match constraint.as_ref() {
                Some(
                    kind @ (Type::List(None)
                    | Type::Map(None)
                    | Type::Function(None)
                    | Type::Task(None)
                    | Type::Sink(None)
                    | Type::Source(None)),
                ) => strict_kind(
                    type_intersection(&reaching_type, kind).unwrap_or_else(|| kind.clone()),
                ),
                Some(constraint) => constraint.clone(),
                None => reaching_type.clone(),
            };
            bind_case_pattern(&pattern.pattern, &bound, &mut scoped);
        }
        if case.guard.is_none() {
            unmatched = case.patterns.iter().zip(&constraints).fold(
                unmatched,
                |unmatched, (pattern, constraint)| {
                    let unmatched = unmatched?;
                    match (&pattern.pattern, constraint) {
                        (pattern, None) if is_irrefutable_pattern(pattern) => None,
                        (pattern, Some(constraint)) if is_irrefutable_pattern(pattern) => {
                            type_subtract(&unmatched, constraint)
                        }
                        (Pattern::Literal(value), _) if value.kind() == ValueKind::Nil => {
                            type_subtract(&unmatched, &Type::Nil)
                        }
                        (pattern, _) if pattern_covers(pattern, &unmatched).is_some() => {
                            type_subtract(
                                &unmatched,
                                &pattern_covers(pattern, &unmatched).expect("checked"),
                            )
                        }
                        (Pattern::Literal(value), _)
                            if literal_type(value)
                                .is_some_and(|literal| lists_literal(&unmatched, &literal)) =>
                        {
                            type_subtract(&unmatched, &literal_type(value).expect("checked"))
                        }
                        _ => Some(unmatched),
                    }
                },
            );
        }
        // A case of string or number literals narrows the tag's
        // binding to the members whose tag it may be; any other
        // case, to those no earlier case matched.
        if let Some((name, index, remaining_members)) = &mut tagged {
            let texts = case
                .patterns
                .iter()
                .map(|pattern| match &pattern.pattern {
                    Pattern::Literal(value) => literal_type(value),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>();
            let narrowed = match &texts {
                Some(texts) => tag_split(remaining_members, index, texts),
                None => Some((remaining_members.clone(), remaining_members.clone())),
            };
            if let Some((matched, rest)) = narrowed {
                if !subject_changed {
                    apply_flow_facts(&mut scoped, vec![FlowFact::Binding(name.clone(), matched)]);
                }
                if case.guard.is_none() && texts.is_some() {
                    *remaining_members = rest;
                }
            }
        }
        let mut case_subject_type = None;
        if let Some(Expr {
            kind: ExprKind::Name(name),
            ..
        }) = subject
            && !subject_changed
        {
            // Only when every alternative says what it matches: one that
            // does not may match anything.
            let narrowed = case
                .patterns
                .iter()
                .zip(&constraints)
                .map(|(pattern, constraint)| {
                    constraint.clone().or_else(|| match &pattern.pattern {
                        Pattern::Literal(value) => Some(value_type(value)),
                        Pattern::Bytes { .. } => Some(Type::Bytes),
                        Pattern::Wildcard
                        | Pattern::Binding(_)
                        | Pattern::At { .. }
                        | Pattern::Typed { .. }
                        | Pattern::List { .. }
                        | Pattern::Map { .. }
                        | Pattern::Pinned(_)
                        | Pattern::MapAll
                        | Pattern::EnumCase { .. } => None,
                    })
                })
                .collect::<Option<Vec<_>>>();
            if let Some(narrowed) = narrowed.filter(|types| !types.is_empty()) {
                let narrowed = Type::union(narrowed);
                apply_flow_facts(
                    &mut scoped,
                    vec![FlowFact::Binding(name.clone(), narrowed.clone())],
                );
                case_subject_type = Some(narrowed);
            } else if reaching_type != subject_type
                && case
                    .patterns
                    .iter()
                    .any(|pattern| is_irrefutable_pattern(&pattern.pattern))
            {
                apply_flow_facts(
                    &mut scoped,
                    vec![FlowFact::Binding(name.clone(), reaching_type.clone())],
                );
                case_subject_type = Some(reaching_type.clone());
            }
        }
        environment.record_match_constraints(
            case.span.clone(),
            constraints
                .iter()
                .map(|constraint| {
                    constraint
                        .as_ref()
                        .map(|constraint| runtime_constraint(constraint, environment))
                })
                .collect(),
        );
        if let Some(remaining_cases) = &mut enum_remaining {
            if remaining_cases.is_empty() {
                return Err(SourceError::semantic(
                    SourceErrorCode::UnreachableMatchCase,
                    "match case is unreachable",
                    case.span.clone(),
                )
                .unreachable_case(case));
            }
            let mut covered = Vec::new();
            // Payload cases a refutable pattern may match, but
            // does not cover, as `{value: 0}: Result.Ok`.
            let mut reachable = Vec::new();
            for (pattern, constraint) in case.patterns.iter().zip(&constraints) {
                let payload_schema = constraint
                    .as_ref()
                    .filter(|constraint| {
                        matches!(constraint, Type::Struct(Some(schema), _) if schema.case_enum().is_some())
                    })
                    .and_then(|constraint| known_struct_schema(constraint, environment));
                match &pattern.pattern {
                    Pattern::EnumCase {
                        path,
                        case: case_name,
                    } => covered.push(enum_case(path, case_name, environment, &case.span)?),
                    pattern if payload_schema.is_some() => {
                        let cases = enum_cases_for_constraint(
                            constraint.as_ref(),
                            &subject_type,
                            environment,
                        );
                        if payload_schema
                            .as_ref()
                            .is_some_and(|schema| covers_struct(pattern, schema))
                        {
                            covered.extend(cases);
                        } else {
                            reachable.extend(cases);
                        }
                    }
                    pattern if is_irrefutable_pattern(pattern) => {
                        covered.extend(enum_cases_for_constraint(
                            constraint.as_ref(),
                            &subject_type,
                            environment,
                        ));
                    }
                    _ => {}
                }
            }
            covered.sort_by(|left, right| left.1.cmp(&right.1));
            covered.dedup();
            let matching = covered
                .iter()
                .filter(|candidate| remaining_cases.contains(candidate))
                .cloned()
                .collect::<Vec<_>>();
            if matching.is_empty()
                && !reachable
                    .iter()
                    .any(|candidate| remaining_cases.contains(candidate))
            {
                return Err(SourceError::semantic(
                    SourceErrorCode::UnreachableMatchCase,
                    "match case cannot match remaining enum cases",
                    case.span.clone(),
                )
                .unreachable_case(case));
            }
            if case.guard.is_none() {
                remaining_cases.retain(|candidate| !matching.contains(candidate));
            }
        }
        if enum_remaining.is_none() && coverage_enabled && remaining.is_none() {
            return Err(SourceError::semantic(
                SourceErrorCode::UnreachableMatchCase,
                "match case is unreachable",
                case.span.clone(),
            )
            .unreachable_case(case));
        }
        if let Some(current) = &remaining {
            if constraints.iter().all(Option::is_some)
                && constraints.iter().all(|constraint| {
                    type_intersection(current, constraint.as_ref().expect("checked above"))
                        .is_none()
                })
            {
                return Err(SourceError::semantic(
                    SourceErrorCode::UnreachableMatchCase,
                    format!("match case cannot match remaining type {current}"),
                    case.span.clone(),
                )
                .unreachable_case(case));
            }
            if case.guard.is_none() && !irrefutable_constraints.is_empty() {
                let coverage = if irrefutable_constraints.iter().any(Option::is_none) {
                    current.clone()
                } else {
                    Type::union(irrefutable_constraints.into_iter().flatten())
                };
                if type_intersection(current, &coverage).is_none() {
                    return Err(SourceError::semantic(
                        SourceErrorCode::UnreachableMatchCase,
                        "match case is unreachable",
                        case.span.clone(),
                    )
                    .unreachable_case(case));
                }
                remaining = type_subtract(current, &coverage);
            }
        }
        // A case whose every pattern earlier cases already
        // cover, as a `[_, ...]` after `[]` and `[h, ...t]`.
        let rows = case
            .patterns
            .iter()
            .zip(&constraints)
            .map(|(pattern, constraint)| super::coverage::CaseRow {
                constraint: constraint.clone(),
                pattern: &pattern.pattern,
            })
            .collect::<Vec<_>>();
        if !covering.is_empty()
            && rows
                .iter()
                .all(|row| !super::coverage::reachable(&subject_type, &covering, row, environment))
        {
            return Err(SourceError::semantic(
                SourceErrorCode::UnreachableMatchCase,
                "match case is unreachable: earlier cases match every value it does",
                case.span.clone(),
            )
            .unreachable_case(case));
        }
        if case.guard.is_none() {
            covering.extend(rows);
        }
        if let Some(guard) = &case.guard {
            check_expression(guard, &mut scoped, type_parameters)?;
            // A guard runs whether or not its case is taken.
            environment.carry_vars(&scoped);
            if let Some(Expr {
                kind: ExprKind::Name(name),
                ..
            }) = subject
            {
                subject_changed |= may_assign(guard, name, environment);
            }
            {
                let (facts, _) = condition_facts(guard, &scoped);
                apply_flow_facts(&mut scoped, facts);
            }
        }
        let checked = check_expression_with_flow(&case.value, &mut scoped, type_parameters)?;
        // A case that falls through leaves the subject with the type
        // it narrowed it to, or, narrowing nothing, the type that
        // reached it.
        if checked.continuation == Continuation::FallsThrough && case.guard.is_none() {
            surviving_subject_types.push(case_subject_type.unwrap_or(reaching_type));
        }
        results.push(checked.value_type);
        // What a body that leaves the match assigns is not seen after it.
        if checked.continuation == Continuation::FallsThrough {
            arms.push(scoped);
        }
    }
    // Any one arm may have run.
    for arm in &arms {
        environment.carry_vars(arm);
    }
    // Every match covers every value of its subject
    // (docs/decisions/2026-12-04-exhaustive-matches.md): by the
    // types its cases take whole, or by their structure.
    let covered_by_type = if coverage_enabled {
        remaining.is_none()
    } else {
        unmatched
            .as_ref()
            .is_none_or(|rest| matches!(rest, Type::Never))
    };
    // A subject of unknown type, or with unknown parts, as the
    // arguments of a function whose parameters have no types, is
    // gradual code, checked once it has types; under strict
    // typing every subject has them.
    let unchecked = subject_type.contains_part(&|part| matches!(part, Type::Unknown));
    if !covered_by_type
        && !unchecked
        && !super::coverage::exhaustive(
            &literal_subject(subject, environment).unwrap_or_else(|| subject_type.clone()),
            &covering,
            environment,
        )
    {
        // In an `onerror` handler, a match over what it caught
        // rethrows what it does not handle, rather than
        // recovering from it with `nil`.
        let rethrown = environment
            .caught()
            .filter(|caught| subject_root(subject) == Some(*caught));
        let rest = match rethrown {
            Some(caught) => format!(
                "`_ => throw {caught}` to rethrow the errors this handler does not \
                 handle"
            ),
            None => "`_ => nil` to give `nil` for the rest".into(),
        };
        let message = match remaining.filter(|_| coverage_enabled) {
            Some(remaining) => format!("non-exhaustive match; missing {remaining}"),
            None => format!(
                "non-exhaustive match: no case matches some values of {}; add cases \
                 for them, or {rest}",
                subject_type.widen_literals()
            ),
        };
        return Err(non_exhaustive(message, expression, cases, rethrown));
    }
    if let Some(remaining) = enum_remaining
        && !remaining.is_empty()
    {
        let missing = remaining
            .iter()
            .map(|(identity, case)| format!("{}.{}", identity.name, case))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(SourceError::semantic(
            SourceErrorCode::NonExhaustiveMatch,
            format!("non-exhaustive match; missing {missing}"),
            expression.span.clone(),
        )
        .with_extent(expression));
    }
    if let Some(Expr {
        kind: ExprKind::Name(name),
        ..
    }) = subject
        && !surviving_subject_types.is_empty()
        // What a case matched may not be what the subject holds after it.
        && !cases.iter().any(|case| {
            may_assign(&case.value, name, environment)
                || case
                    .guard
                    .as_ref()
                    .is_some_and(|guard| may_assign(guard, name, environment))
        })
    {
        apply_flow_facts(
            environment,
            vec![FlowFact::Binding(
                name.clone(),
                Type::union(surviving_subject_types),
            )],
        );
    }
    Ok(
        if results
            .iter()
            .all(|value_type| matches!(value_type, Type::Never))
        {
            Type::Never
        } else {
            join_branches(results)
        },
    )
}
