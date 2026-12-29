//! Where a module loses a type: what the checker accepted but could not
//! type, which strict typing rejects
//! (see `docs/decisions/2026-11-28-strict-typing-only.md`). Its first
//! finding, by where it is, is a compile error, under one of four codes.
//! Findings are of three kinds:
//!
//! - `unknown`: where an unknown type starts, an expression of wholly
//!   unknown type whose parts are known, as a call of an untyped function, a read of a
//!   field a record does not list, or a name; `parameter` when the name is
//!   an unannotated parameter inference left open.
//! - `any`: an operation on a value of type `any`, which strict typing
//!   requires narrowing before.
//! - `bare`: an annotation naming `list`, `map`, `fn`, `struct`, `task`, or
//!   `chan` without type arguments, which is allowed, so not reported.
//!
//! It reads only what the checker recorded, after it has run.

use std::collections::HashSet;

use slug_vm::Value;

use super::{
    SourceError, SourceErrorCode,
    ast::{Binary, Expr, ExprKind, Parameter, TypeAnnotation},
    environment::{SemanticAnalysis, deferred_import_failure},
    semantic::Type,
};

struct Finding {
    line: u32,
    column: u32,
    kind: &'static str,
    detail: String,
    /// The type found, where one says what is wrong, as an operand's `any`.
    actual: Option<String>,
    /// For an operand of type `any` that an `onerror` handler caught, its
    /// name.
    caught: Option<String>,
}

/// What strict typing would reject in a module, in the order the survey
/// meets it.
fn survey(expressions: &[Expr], analysis: &SemanticAnalysis) -> Vec<Finding> {
    let mut survey = Survey {
        analysis,
        modules: imported_modules(expressions),
        module_values: module_values(expressions),
        caught: Vec::new(),
        callees: HashSet::new(),
        shadowed: HashSet::new(),
        discarded: HashSet::new(),
        parameters: Vec::new(),
        findings: Vec::new(),
        seen: HashSet::new(),
    };
    survey.visit_sequence(expressions);
    survey.findings
}

/// The module's first finding, by where it is, as a compile error: what
/// strict typing rejects.
pub(super) fn enforce(
    path: &str,
    expressions: &[Expr],
    analysis: &SemanticAnalysis,
) -> Result<(), SourceError> {
    // Imports deferred until execution report their own failure there.
    if let Some((import, module, reason)) = first_unavailable_import(expressions, analysis) {
        return Err(SourceError::semantic(
            SourceErrorCode::UntypedValue,
            format!("module `{module}` has no types here, because {reason}"),
            import,
        ));
    }
    // A bare collection annotation is allowed: under strict typing it holds
    // values of any type, which are narrowed where they are used.
    let findings = survey(expressions, analysis)
        .into_iter()
        .filter(|finding| finding.kind != "bare")
        .collect::<Vec<_>>();
    // Of findings at one place, an operation on `any` says best what to do.
    let Some(first) = findings
        .iter()
        .min_by_key(|finding| (finding.line, finding.column, finding.kind != "any"))
    else {
        return Ok(());
    };
    let span = slug_vm::SourceSpan::new(path, first.line, first.column);
    let (code, message) = strict_message(first);
    let mut error = SourceError::semantic(code, message, span);
    if let Some(actual) = &first.actual {
        error.actual = Some(actual.as_str().into());
    }
    Err(error)
}

/// Calls `visit` with `expression` and each expression in it.
fn walk(expression: &Expr, visit: &mut impl FnMut(&Expr)) {
    super::stack::grow(|| {
        visit(expression);
        expression.for_each_child(|child| walk(child, visit));
    });
}

/// The first `import` of a module, by where it is written, that could not
/// be loaded: where it is, the module, and why.
fn first_unavailable_import(
    expressions: &[Expr],
    analysis: &SemanticAnalysis,
) -> Option<(slug_vm::SourceSpan, String, String)> {
    if analysis.unavailable_imports.is_empty() {
        return None;
    }
    let mut found: Option<(slug_vm::SourceSpan, String, String)> = None;
    let mut visit = |expression: &Expr| {
        if let ExprKind::Call { callee, arguments } = &expression.kind
            && super::typecheck::is_import_callee(callee)
        {
            for argument in arguments {
                if let super::ast::CallArgument::Positional(Expr {
                    kind: ExprKind::Value(Value::Str(module)),
                    ..
                }) = argument
                    && let Some(reason) = analysis.unavailable_imports.get(module.as_ref())
                    && !deferred_import_failure(reason)
                    && found.as_ref().is_none_or(|(span, ..)| {
                        (expression.span.line, expression.span.column) < (span.line, span.column)
                    })
                {
                    found = Some((
                        expression.span.clone(),
                        module.to_string(),
                        reason.to_string(),
                    ));
                }
            }
        }
    };
    for expression in expressions {
        walk(expression, &mut visit);
    }
    found
}

/// The code and message of a strict typing error for `finding`.
fn strict_message(finding: &Finding) -> (SourceErrorCode, String) {
    let detail = &finding.detail;
    match finding.kind {
        "parameter" => (
            SourceErrorCode::UntypedParameter,
            format!(
                "parameter `{detail}` has no type: annotate it with the type of value it takes, \
                 as `{detail}:list<num>` for a list of numbers, or pass the function where its \
                 parameters' types are known"
            ),
        ),
        "bare" => {
            let name = detail.split_whitespace().next().unwrap_or(detail);
            let example = match name {
                "map" => "map<str, num>",
                "fn" => "fn(str):num",
                "task" => "task<num>",
                "source" => "source<str>",
                _ => "list<num>",
            };
            (
                SourceErrorCode::BareCollectionType,
                format!(
                    "`{name}` here ({detail}) says nothing of what it holds: write its type \
                     arguments, as `{example}`"
                ),
            )
        }
        "any" if finding.caught.is_some() => {
            let name = finding.caught.as_deref().unwrap_or("error");
            (
                SourceErrorCode::UnnarrowedAny,
                format!(
                    "this {detail} uses `{name}`, which `onerror` binds to whatever was thrown, \
                     of type any|nil: match it by its shape first, as \
                     `match {name} {{ {{type: t:str, msg: m:str}} => ...; _ => throw {name} }}`"
                ),
            )
        }
        "any" => (
            SourceErrorCode::UnnarrowedAny,
            format!(
                "this {detail} uses a value of type {}, which must be narrowed first: match it by \
                 its type, as `n: num => ...`, or convert it with `as`, as `value as num`",
                finding.actual.as_deref().unwrap_or("any")
            ),
        ),
        _ => (SourceErrorCode::UntypedValue, untyped_message(detail)),
    }
}

/// The message for a value of no known type, by what the survey found.
fn untyped_message(detail: &str) -> String {
    let named = |prefix: &str| {
        detail
            .strip_prefix(prefix)
            .and_then(|rest| rest.split('`').next())
            .map(str::to_string)
    };
    if let Some(callee) = named("call of `") {
        return format!(
            "what `{callee}` returns has no type: annotate its result, or convert what it \
             gives with `as`"
        );
    }
    if let Some(member) = named("member `") {
        let module = detail
            .split("of module `")
            .nth(1)
            .and_then(|rest| rest.split('`').next())
            .unwrap_or("the module");
        return format!(
            "`{module}.{member}` has no type: give `{member}` a type where `{module}` \
             declares it, annotating its parameters and result"
        );
    }
    if let Some(callee) = named("undetermined `") {
        let parameter = detail.split('`').nth(3).unwrap_or("T");
        let arguments = detail.split('`').nth(5).unwrap_or("num");
        let plural = if arguments.contains(',') { "s" } else { "" };
        return format!(
            "nothing in this call of `{callee}` determines its type parameter `{parameter}`, so \
             its result has no type: give the call its type argument{plural}, as \
             `{callee}<{arguments}>(...)`, or annotate what its result is bound to"
        );
    }
    if let Some(field) = named("unannotated field `") {
        return format!(
            "field `{field}` has no type: its schema declares it with neither an annotation \
             nor a default, so annotate it there, as `{field}:num`"
        );
    }
    if let Some(field) = named("read of `") {
        return format!(
            "this read of `{field}` has no type, as the value read does not list `{field}`: \
             give that value a type that does, or convert what it gives with `as`"
        );
    }
    if let Some(name) = named("starts empty `") {
        let example = detail.split('`').nth(3).unwrap_or_default();
        let keyword = detail.rsplit(' ').next().unwrap_or("list");
        return format!(
            "`{name}` starts as an empty {keyword}, which gives it no element type: annotate \
             it with the type of what it will hold, as `{example}`"
        );
    }
    if let Some(name) = named("module value `") {
        if detail.ends_with("read before it is declared") {
            return format!(
                "`{name}` is read before its declaration, where its type is not yet known: \
                 declare it before it is read, or annotate it"
            );
        }
        return format!(
            "`{name}` has no type: annotate its declaration, as `val {name}:num = ...`"
        );
    }
    format!(
        "this {} has no type: annotate the values it uses, or convert them with `as`",
        detail.to_lowercase()
    )
}

struct Survey<'a> {
    analysis: &'a SemanticAnalysis,
    /// The names the module binds to imported modules, which are modules,
    /// not values of a type.
    modules: HashSet<String>,
    /// The names called, which name functions: a function's name has no
    /// value type, as the call does.
    callees: HashSet<(u32, u32)>,
    /// The reads of an imported module's member whose recorded type is
    /// another expression's that starts where they do, kept by identity:
    /// one that names an enum of the module, as `store.StoreError` in
    /// `store.StoreError.Missing`, which has no value type, as its cases
    /// do; and one called with an argument of unknown type, as
    /// `channel.recv` in `channel.recv(chan(1))`, whose call is unknown
    /// from that argument, which is reported.
    shadowed: HashSet<*const Expr>,
    /// The calls whose results are discarded, which need no type.
    discarded: HashSet<*const Expr>,
    /// The module's own top-level names, with where each is declared.
    module_values: std::collections::HashMap<String, (u32, u32)>,
    /// The names `onerror` handlers bind around where the survey is.
    caught: Vec<String>,
    /// The unannotated parameters of each enclosing function literal, with
    /// the literal, where one inference left open is reported.
    parameters: Vec<(Expr, Vec<String>)>,
    findings: Vec<Finding>,
    seen: HashSet<(u32, u32, &'static str)>,
}

impl Survey<'_> {
    fn note(&mut self, expression: &Expr, kind: &'static str, detail: String) {
        let (line, column) = (expression.span.line, expression.span.column);
        if self.seen.insert((line, column, kind)) {
            self.findings.push(Finding {
                line,
                column,
                kind,
                detail,
                actual: None,
                caught: None,
            });
        }
    }

    /// Notes `kind` at `expression` once for each `detail`, as a parameter
    /// once for its function.
    fn note_once(&mut self, expression: &Expr, kind: &'static str, detail: String) {
        let (line, column) = (expression.span.line, expression.span.column);
        if !self.findings.iter().any(|finding| {
            finding.line == line
                && finding.column == column
                && finding.kind == kind
                && finding.detail == detail
        }) {
            self.findings.push(Finding {
                line,
                column,
                kind,
                detail,
                actual: None,
                caught: None,
            });
        }
    }

    fn type_of(&self, expression: &Expr) -> Option<&Type> {
        self.analysis.expression_types.get(&expression.span)
    }

    fn deferred_import_value(&self, expression: &Expr) -> bool {
        !self.analysis.deferred_import_values.is_empty()
            && self
                .analysis
                .deferred_import_values
                .contains_key(&(expression.span.clone(), expression.end))
    }

    /// Whether `expression` is of unknown type. An import itself reports
    /// its own failure.
    fn unknown(&self, expression: &Expr) -> bool {
        match &expression.kind {
            ExprKind::Call { callee, .. } if matches!(&callee.kind, ExprKind::Name(name) if name == "import") => {
                false
            }
            _ => self.type_of(expression).is_some_and(unknownish),
        }
    }

    /// Whether `expression`'s type is wholly unknown, where an unknown
    /// starts; one that only holds an unknown part, as a value of a record
    /// type with a bare `map` field, has it from that annotation.
    fn wholly_unknown(&self, expression: &Expr) -> bool {
        self.unknown(expression)
            && matches!(
                self.type_of(expression),
                Some(Type::Unknown | Type::List(None) | Type::Map(None) | Type::Function(None))
            )
            // A literal is of its own type; one recorded unknown shares its
            // place with what holds it, as a field name with its read.
            && !matches!(expression.kind, ExprKind::Declare { .. } | ExprKind::Value(_))
    }

    /// Surveys statements in order, the last giving their value: a call
    /// before it, whose result is discarded, need not have a type, as what
    /// a host function returns, so only what it is made of is surveyed.
    fn visit_sequence(&mut self, statements: &[Expr]) {
        let Some((last, discarded)) = statements.split_last() else {
            return;
        };
        for statement in discarded {
            if matches!(statement.kind, ExprKind::Call { .. }) {
                self.discarded.insert(std::ptr::from_ref(statement));
            }
            if let ExprKind::Call { callee, .. } = &statement.kind
                && matches!(callee.kind, ExprKind::Name(_))
            {
                self.callees.insert((callee.span.line, callee.span.column));
                statement.for_each_child(|child| self.visit(child));
            } else {
                self.visit(statement);
            }
        }
        self.visit(last);
    }

    /// Surveys `expression` and what it is made of, as deep as a source
    /// nests, as the checker does.
    fn visit(&mut self, expression: &Expr) {
        super::stack::grow(|| self.visit_one(expression));
    }

    fn visit_one(&mut self, expression: &Expr) {
        self.undetermined(expression);
        match &expression.kind {
            ExprKind::Block(statements) => {
                self.origin(expression);
                self.visit_sequence(statements);
                return;
            }
            ExprKind::Defer {
                error_name: Some(name),
                ..
            } => {
                self.caught.push(name.clone());
                expression.for_each_child(|child| self.visit(child));
                self.caught.pop();
                return;
            }
            ExprKind::Function {
                parameters,
                return_annotation,
                ..
            } => {
                self.annotations(expression, parameters, return_annotation.as_ref());
                self.parameters.push((
                    Expr::new(
                        ExprKind::Block(Vec::new()),
                        expression.span.clone(),
                        expression.end,
                    ),
                    parameters
                        .iter()
                        .filter(|parameter| parameter.annotation.is_none())
                        .map(|parameter| parameter.name.clone())
                        .collect(),
                ));
                expression.for_each_child(|child| self.visit(child));
                self.parameters.pop();
                return;
            }
            ExprKind::Declare {
                annotation: Some(annotation),
                ..
            } => {
                if let Some(bare) = bare_name(annotation) {
                    self.note(expression, "bare", bare.to_string());
                }
            }
            ExprKind::Declare {
                annotation: None,
                mutable,
                pattern: super::ast::Pattern::Binding(name),
                value,
                ..
            } => self.empty_start(expression, *mutable, name, value),
            // A conversion gives the value it converts its type, so that
            // value may have none, as what a host function returns: only
            // what it is made of is surveyed.
            ExprKind::Call { callee, arguments }
                if matches!(&callee.kind, ExprKind::TypeApply { callee, .. }
                    if matches!(&callee.kind, ExprKind::Name(name) if name == "as")) =>
            {
                for argument in arguments {
                    let super::ast::CallArgument::Positional(value) = argument else {
                        continue;
                    };
                    if let ExprKind::Call { callee, .. } = &value.kind
                        && matches!(callee.kind, ExprKind::Name(_))
                    {
                        self.callees.insert((callee.span.line, callee.span.column));
                    }
                    value.for_each_child(|child| self.visit(child));
                }
                self.origin(expression);
                self.any_operation(expression);
                return;
            }
            ExprKind::Call { callee, .. } if matches!(callee.kind, ExprKind::Name(_)) => {
                self.callees.insert((callee.span.line, callee.span.column));
            }
            ExprKind::Call { callee, arguments }
                if matches!(&callee.kind, ExprKind::Index { .. }) =>
            {
                self.shadow_member(callee, arguments);
            }
            ExprKind::Index { collection, .. } => {
                if let ExprKind::Index {
                    collection: module, ..
                } = &collection.kind
                    && matches!(&module.kind, ExprKind::Name(name) if self.modules.contains::<str>(name))
                {
                    self.shadowed
                        .insert(std::ptr::from_ref(collection.as_ref()));
                }
            }
            _ => {}
        }
        self.origin(expression);
        self.any_operation(expression);
        expression.for_each_child(|child| self.visit(child));
    }

    /// An unannotated declaration from an empty literal: it gives what it
    /// declares no element type, which nothing after it adds, so what is
    /// read from it is unknown.
    fn empty_start(&mut self, expression: &Expr, mutable: bool, name: &str, value: &Expr) {
        if !is_empty_literal(value)
            || !matches!(
                self.type_of(value),
                Some(Type::List(None) | Type::Map(None))
            )
        {
            return;
        }
        let (keyword, example) = match &value.kind {
            ExprKind::List(_) => ("list", "list<num> = []"),
            _ => ("map", "map<str, num> = {}"),
        };
        let declaration = if mutable { "var" } else { "val" };
        self.note(
            expression,
            "unknown",
            format!("starts empty `{name}` `{declaration} {name}:{example}` {keyword}"),
        );
    }

    /// Marks a module member called with an argument of unknown type as
    /// shadowed: its call starts where it does, and is unknown from that
    /// argument, which is reported.
    fn shadow_member(&mut self, callee: &Expr, arguments: &[super::ast::CallArgument]) {
        let ExprKind::Index { collection, .. } = &callee.kind else {
            return;
        };
        if matches!(&collection.kind, ExprKind::Name(name) if self.modules.contains(name))
            && arguments.iter().any(|argument| match argument {
                super::ast::CallArgument::Positional(value)
                | super::ast::CallArgument::Named { value, .. }
                | super::ast::CallArgument::Spread(value) => self.unknown(value),
            })
        {
            self.shadowed.insert(std::ptr::from_ref(callee));
        }
    }

    /// A generic call whose arguments leave a type parameter of its result
    /// open, where that part of its result loses its type, rather than the
    /// callee or what the result is bound to. A discarded one needs none.
    fn undetermined(&mut self, expression: &Expr) {
        if matches!(expression.kind, ExprKind::Call { .. })
            && !self.discarded.contains(&std::ptr::from_ref(expression))
            && self.unknown(expression)
            && let Some((callee, parameter, arity)) =
                self.analysis.undetermined_calls.get(&expression.span)
        {
            let arguments = vec!["num"; (*arity).max(1)].join(", ");
            self.note(
                expression,
                "unknown",
                format!("undetermined `{callee}` `{parameter}` `{arguments}`"),
            );
        }
    }

    fn annotations(
        &mut self,
        expression: &Expr,
        parameters: &[Parameter],
        result: Option<&TypeAnnotation>,
    ) {
        for parameter in parameters {
            if let Some(bare) = parameter.annotation.as_ref().and_then(bare_name) {
                self.note(
                    expression,
                    "bare",
                    format!("{bare} parameter `{}`", parameter.name),
                );
            }
        }
        if let Some(bare) = result.and_then(bare_name) {
            self.note(expression, "bare", format!("{bare} result"));
        }
    }

    /// An expression of unknown type whose parts, those the checker
    /// recorded apart from it, are known.
    fn origin(&mut self, expression: &Expr) {
        if !self.wholly_unknown(expression)
            || self.deferred_import_value(expression)
            || is_empty_literal(expression)
            || self.shadowed.contains(&std::ptr::from_ref(expression))
        {
            return;
        }
        let mut parts_known = true;
        expression.for_each_child(|child| {
            if child.span != expression.span && self.unknown(child) {
                parts_known = false;
            }
        });
        if !parts_known {
            return;
        }
        let detail = match &expression.kind {
            ExprKind::Name(_)
                if self
                    .callees
                    .contains(&(expression.span.line, expression.span.column)) =>
            {
                return;
            }
            ExprKind::Name(name) => {
                // A parameter, once for its function; a module value read
                // before its declaration; a local is unknown from its value,
                // which is reported where it is declared.
                let literal = self
                    .parameters
                    .iter()
                    .rev()
                    .find(|(_, names)| names.contains(name))
                    .map(|(literal, _)| literal.clone());
                if let Some(literal) = literal {
                    return self.note_once(&literal, "parameter", name.clone());
                }
                let Some(declared) = self.module_values.get(name) else {
                    return;
                };
                if (expression.span.line, expression.span.column) < *declared {
                    format!("module value `{name}` read before it is declared")
                } else {
                    format!("module value `{name}` of unknown type")
                }
            }
            ExprKind::Call { callee, .. } => format!("call of `{}`", callee_name(callee)),
            ExprKind::Index { collection, index } => match (&collection.kind, &index.kind) {
                (ExprKind::Name(module), ExprKind::Value(Value::Str(member)))
                    if self.modules.contains(module) =>
                {
                    format!("member `{member}` of module `{module}`")
                }
                // A struct's schema lists every field it has, so one read of
                // no type is declared with neither an annotation nor a default.
                (_, ExprKind::Value(Value::Str(field)))
                    if matches!(self.type_of(collection), Some(Type::Struct(Some(_), _))) =>
                {
                    format!("unannotated field `{field}`")
                }
                (_, ExprKind::Value(Value::Str(field))) => format!("read of `{field}`"),
                _ => "index".to_string(),
            },
            ExprKind::Binary { operator, .. } => {
                format!("operator `{}`", operator_symbol(*operator))
            }
            other => expression_kind(other),
        };
        self.note(expression, "unknown", detail);
    }

    /// An operation strict typing would reject until its operand of type
    /// `any` is narrowed: a read, a call, or arithmetic.
    fn any_operation(&mut self, expression: &Expr) {
        let (detail, operand) = match &expression.kind {
            ExprKind::Index { collection, .. } if self.type_of(collection).is_some_and(is_any) => {
                ("read".to_string(), self.type_of(collection))
            }
            ExprKind::Call { callee, .. }
                if callee.span != expression.span && self.type_of(callee).is_some_and(is_any) =>
            {
                ("call".to_string(), self.type_of(callee))
            }
            // A string concatenation takes every value as its right operand,
            // so one of type `any` needs no narrowing: `"" + value`.
            ExprKind::Binary {
                left,
                operator: Binary::Add,
                ..
            } if self
                .type_of(left)
                .is_some_and(|left| left.is_assignable_to(&Type::Str)) =>
            {
                return;
            }
            ExprKind::Binary {
                left,
                operator,
                right,
            } if !matches!(
                operator,
                Binary::Equal
                    | Binary::NotEqual
                    | Binary::And
                    | Binary::Or
                    | Binary::Coalesce
                    | Binary::Pipeline
            ) && ((!matches!(operator, Binary::Prepend) && self.type_of(left).is_some_and(is_any))
                // The value `:+` and `+:` add is only stored.
                || (!matches!(operator, Binary::Append) && self.type_of(right).is_some_and(is_any))) =>
            {
                let left_any =
                    !matches!(operator, Binary::Prepend) && self.type_of(left).is_some_and(is_any);
                (
                    format!("`{}` operation", operator_symbol(*operator)),
                    if left_any {
                        self.type_of(left)
                    } else {
                        self.type_of(right)
                    },
                )
            }
            _ => return,
        };
        let actual = operand.map(ToString::to_string);
        let operand = match &expression.kind {
            ExprKind::Index { collection, .. } => Some(&**collection),
            ExprKind::Call { callee, .. } => Some(&**callee),
            ExprKind::Binary { left, right, .. } => {
                Some(if self.type_of(left).is_some_and(is_any) {
                    &**left
                } else {
                    &**right
                })
            }
            _ => None,
        };
        // A name an enclosing handler binds, unless a nearer scope rebinds
        // it, which the survey does not track: it is then still of `any`.
        let caught = operand.and_then(|operand| match &operand.kind {
            ExprKind::Name(name) if self.caught.contains(name) => Some(name.clone()),
            _ => None,
        });
        self.note(expression, "any", detail);
        if let Some(finding) = self.findings.last_mut()
            && finding.kind == "any"
            && finding.actual.is_none()
        {
            finding.actual = actual;
            finding.caught = caught;
        }
    }
}

/// The names the module declares at its top level, with where.
fn module_values(expressions: &[Expr]) -> std::collections::HashMap<String, (u32, u32)> {
    expressions
        .iter()
        .filter_map(|expression| match &expression.kind {
            ExprKind::Declare {
                pattern: super::ast::Pattern::Binding(name),
                ..
            } => Some((name.clone(), (expression.span.line, expression.span.column))),
            _ => None,
        })
        .collect()
}

/// The names bound at module level to `import(...)`.
fn imported_modules(expressions: &[Expr]) -> HashSet<String> {
    expressions
        .iter()
        .filter_map(|expression| match &expression.kind {
            ExprKind::Declare {
                pattern: super::ast::Pattern::Binding(name),
                value,
                ..
            } if matches!(&value.kind, ExprKind::Call { callee, .. }
                if matches!(&callee.kind, ExprKind::Name(callee) if callee == "import")) =>
            {
                Some(name.clone())
            }
            _ => None,
        })
        .collect()
}

/// Whether `value_type` is, or holds, what the checker could not type: an
/// unknown, or a collection, function, task, or source of unknown parts.
fn unknownish(value_type: &Type) -> bool {
    match value_type {
        Type::Unknown
        | Type::List(None)
        | Type::Map(None)
        | Type::Task(None)
        | Type::Source(None) => true,
        // A bare `fn`, whose calls give `any|nil`, and a bare sink, which
        // takes no value, are not unknown: `_` below.
        Type::List(Some(element))
        | Type::Task(Some(element))
        | Type::Sink(Some(element))
        | Type::Source(Some(element)) => unknownish(element),
        Type::Map(Some((key, value))) => unknownish(key) || unknownish(value),
        Type::Function(Some(types)) | Type::Tuple(types) | Type::Union(types) => {
            types.iter().any(unknownish)
        }
        Type::Poly { signature, .. } => signature.iter().any(unknownish),
        Type::Record { fields, .. } => fields.iter().any(|(_, field)| unknownish(field)),
        _ => false,
    }
}

/// Whether `value_type` is `any`, or `any|nil`: a value of no known kind.
fn is_any(value_type: &Type) -> bool {
    match value_type {
        Type::Any => true,
        Type::Union(members) => members.iter().any(|member| matches!(member, Type::Any)),
        _ => false,
    }
}

fn is_empty_literal(expression: &Expr) -> bool {
    matches!(&expression.kind, ExprKind::List(items) if items.is_empty())
        || matches!(&expression.kind, ExprKind::Map(entries) if entries.is_empty())
}

/// The first collection named without its type arguments in `annotation`.
fn bare_name(annotation: &TypeAnnotation) -> Option<&str> {
    match annotation {
        TypeAnnotation::Name(name) => {
            matches!(name.as_str(), "list" | "map" | "fn" | "task" | "source")
                .then_some(name.as_str())
        }
        TypeAnnotation::Apply { arguments, .. }
        | TypeAnnotation::Tuple(arguments)
        | TypeAnnotation::Union(arguments) => arguments.iter().find_map(bare_name),
        TypeAnnotation::Record { fields, .. } => {
            fields.iter().find_map(|(_, field)| bare_name(field))
        }
        TypeAnnotation::Poly {
            names,
            parameters,
            result,
        } => names
            .iter()
            .filter_map(|(_, bound)| bound.as_ref())
            .chain(parameters)
            .chain([result.as_ref()])
            .find_map(bare_name),
        TypeAnnotation::Literal(_) | TypeAnnotation::Number(_) => None,
    }
}

fn callee_name(callee: &Expr) -> String {
    match &callee.kind {
        ExprKind::Name(name) => name.clone(),
        ExprKind::Index { collection, index } => match (&collection.kind, &index.kind) {
            (ExprKind::Name(module), ExprKind::Value(Value::Str(member))) => {
                format!("{module}.{member}")
            }
            _ => "a value".to_string(),
        },
        _ => "a value".to_string(),
    }
}

/// How `operator` is written.
fn operator_symbol(operator: Binary) -> &'static str {
    match operator {
        Binary::Or => "||",
        Binary::And => "&&",
        Binary::Coalesce => "??",
        Binary::BitOr => "|",
        Binary::BitXor => "^",
        Binary::BitAnd => "&",
        Binary::ShiftLeft => "<<",
        Binary::ShiftRight => ">>",
        Binary::Pipeline => "/>",
        Binary::Append => ":+",
        Binary::Prepend => "+:",
        Binary::Add => "+",
        Binary::Subtract => "-",
        Binary::Multiply => "*",
        Binary::Divide => "/",
        Binary::Modulo => "%",
        Binary::Equal => "==",
        Binary::NotEqual => "!=",
        Binary::Greater => ">",
        Binary::GreaterEqual => ">=",
        Binary::Less => "<",
        Binary::LessEqual => "<=",
    }
}

/// The kind of expression `kind` is, as its variant's name.
fn expression_kind(kind: &ExprKind) -> String {
    let text = format!("{kind:?}");
    text.split(|character: char| !character.is_alphanumeric())
        .next()
        .unwrap_or("expression")
        .to_string()
}
