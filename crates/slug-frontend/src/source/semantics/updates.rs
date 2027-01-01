//! Finds assignments that discard a change made by a call inside them.
//!
//! In `output = output :+ render(evaluate(x))`, `output` is read before
//! `evaluate` runs. When `evaluate`, or a function it calls, assigns
//! `output`, the assignment then overwrites that change with a value built
//! from the earlier read. Lists, maps, and strings are immutable, so code that
//! accumulates into a `var` this way loses the inner updates silently.
//!
//! Names are resolved lexically, with a block's declarations visible
//! throughout it. Only calls of a function declared with `val name = fn ...`
//! are followed; a call through any other value, or a function passed on and
//! called elsewhere, is not, so the check reports only updates it can show are
//! lost. A call changes the same `var` only through functions nested in the
//! one that declares it: a path that leaves that function reaches the `var`
//! again only by calling it, which makes a new one.

use std::collections::{HashMap, HashSet};

use slug_vm::{SourcePosition, SourceSpan};

use super::{
    SourceError, SourceErrorCode,
    ast::{
        CallArgument, Expr, ExprKind, MapPatternKey, Parameter, Pattern, RestPattern, StringPart,
    },
};

/// Where a test of a `var` stops holding: a `var` some function assigns may
/// change while other code runs.
#[derive(Debug, Default)]
pub(super) struct Effects {
    /// Every `var` analysed, by its declaration and name.
    known: HashSet<VarSite>,
    /// Those a function that is passed around, exported, or spawned can
    /// assign, so any call or wait may run it.
    loose: HashSet<VarSite>,
    /// Those each direct call of a named function can assign, by the call.
    calls: HashMap<SourceSpan, HashSet<VarSite>>,
}

pub(super) type VarSite = (SourceSpan, String);

impl Effects {
    /// Whether the call at `call` may assign the `var` declared at `site`. A
    /// `var` not analysed, as one of an interactive session's earlier entry,
    /// may be assigned by any.
    pub(super) fn call_assigns(&self, call: &SourceSpan, site: &VarSite) -> bool {
        self.wait_assigns(site) || self.calls.get(call).is_some_and(|vars| vars.contains(site))
    }

    /// Whether another task or a passed function may assign it, which a wait
    /// lets run.
    pub(super) fn wait_assigns(&self, site: &VarSite) -> bool {
        self.loose.contains(site) || !self.known.contains(site)
    }
}

pub(super) fn effects(expressions: &[Expr]) -> Effects {
    let mut analysis = Analysis {
        for_effects: true,
        ..Analysis::default()
    };
    analysis.scopes.push(HashMap::new());
    analysis.predeclare(expressions);
    for expression in expressions {
        analysis.walk(expression);
    }
    analysis.effects()
}

/// Returns an error for the first assignment that discards a change a call
/// inside it makes to the assigned `var`.
pub(super) fn check_lost_updates(expressions: &[Expr]) -> Result<(), SourceError> {
    let mut analysis = Analysis::default();
    analysis.scopes.push(HashMap::new());
    analysis.predeclare(expressions);
    for expression in expressions {
        analysis.walk(expression);
    }
    analysis.report()
}

#[derive(Clone, Copy)]
enum Symbol {
    Var(usize),
    Function(usize),
    Other,
}

/// What one function's body does directly.
#[derive(Default)]
struct FunctionFacts {
    assigns: HashSet<usize>,
    calls: HashSet<usize>,
    /// The functions it is nested in, outermost first.
    enclosing: Vec<usize>,
}

/// An assignment to a `var`, with the reads of that `var` and the calls of
/// named functions its value makes.
struct Assignment<'a> {
    name: &'a str,
    var: usize,
    reads: Vec<&'a SourceSpan>,
    calls: Vec<(usize, &'a str, &'a Expr)>,
}

#[derive(Default)]
struct Analysis<'a> {
    scopes: Vec<HashMap<String, Symbol>>,
    /// Per `var`, the function that declares it, or `None` at module level.
    vars: Vec<Option<usize>>,
    sites: Vec<VarSite>,
    /// Whether this walk is for `effects`, which also follows how functions
    /// are used.
    for_effects: bool,
    /// The functions used other than by calling them by name.
    escaped: HashSet<usize>,
    /// The calls of named functions.
    direct: Vec<(SourceSpan, usize)>,
    functions: Vec<FunctionFacts>,
    /// The functions whose bodies are being walked, outermost first.
    enclosing: Vec<usize>,
    /// Functions declared by name but not yet walked, by the declaration's
    /// value, so walking it uses the predeclared function.
    pending: HashMap<*const Expr, usize>,
    assignments: Vec<Assignment<'a>>,
    /// The assignments whose values are being walked, innermost last. A
    /// nested function literal does not run with them, so it hides them.
    active: Vec<Vec<usize>>,
}

impl<'a> Analysis<'a> {
    fn resolve(&self, name: &str) -> Symbol {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
            .unwrap_or(Symbol::Other)
    }

    fn declare(&mut self, name: &str, symbol: Symbol) {
        self.scopes
            .last_mut()
            .expect("an analysis always has a scope")
            .insert(name.into(), symbol);
    }

    /// Declares every name the statements of a block or module declare, so a
    /// use anywhere in it resolves to them.
    fn predeclare(&mut self, values: &'a [Expr]) {
        for value in values {
            match &value.kind {
                ExprKind::Declare {
                    mutable,
                    pattern,
                    value: initial,
                    ..
                } => {
                    if let (false, Pattern::Binding(name), ExprKind::Function { .. }) =
                        (mutable, pattern, &initial.kind)
                    {
                        let function = self.new_function();
                        self.pending
                            .insert(std::ptr::from_ref(initial.as_ref()), function);
                        self.declare(name, Symbol::Function(function));
                        continue;
                    }
                    let mut names = Vec::new();
                    pattern_names(pattern, &mut names);
                    for name in names {
                        let symbol = if *mutable {
                            self.vars.push(self.enclosing.last().copied());
                            self.sites.push((value.span.clone(), name.to_string()));
                            Symbol::Var(self.vars.len() - 1)
                        } else {
                            Symbol::Other
                        };
                        self.declare(name, symbol);
                    }
                }
                ExprKind::Foreign { name, .. }
                | ExprKind::Resource { name, .. }
                | ExprKind::Enum { name, .. } => self.declare(name, Symbol::Other),
                _ => {}
            }
        }
    }

    fn new_function(&mut self) -> usize {
        self.functions.push(FunctionFacts {
            enclosing: self.enclosing.clone(),
            ..FunctionFacts::default()
        });
        self.functions.len() - 1
    }

    fn current(&self) -> Option<usize> {
        self.enclosing.last().copied()
    }

    fn read(&mut self, name: &str, span: &'a SourceSpan) {
        let var = match self.resolve(name) {
            Symbol::Var(var) => var,
            Symbol::Function(function) => {
                self.escaped.insert(function);
                return;
            }
            Symbol::Other => return,
        };
        for &index in self.active.last().into_iter().flatten() {
            if self.assignments[index].var == var {
                self.assignments[index].reads.push(span);
            }
        }
    }

    fn call(&mut self, function: usize, name: &'a str, call: &'a Expr) {
        if let Some(current) = self.current() {
            self.functions[current].calls.insert(function);
        }
        for &index in self.active.last().into_iter().flatten() {
            self.assignments[index].calls.push((function, name, call));
        }
    }

    fn walk_scoped(&mut self, bindings: &[&'a str], expressions: &[&'a Expr]) {
        super::stack::grow(|| {
            self.scopes.push(HashMap::new());
            for name in bindings {
                self.declare(name, Symbol::Other);
            }
            for expression in expressions {
                self.walk(expression);
            }
            self.scopes.pop();
        });
    }

    fn walk_function(&mut self, function: usize, parameters: &'a [Parameter], body: &'a Expr) {
        super::stack::grow(|| {
            self.enclosing.push(function);
            self.active.push(Vec::new());
            self.scopes.push(HashMap::new());
            for parameter in parameters {
                self.declare(&parameter.name, Symbol::Other);
            }
            for parameter in parameters {
                if let Some(default) = &parameter.default {
                    self.walk(default);
                }
            }
            self.walk(body);
            self.scopes.pop();
            self.active.pop();
            self.enclosing.pop();
        });
    }

    fn walk_arguments(&mut self, arguments: &'a [CallArgument]) {
        super::stack::grow(|| {
            for argument in arguments {
                match argument {
                    CallArgument::Positional(value)
                    | CallArgument::Named { value, .. }
                    | CallArgument::Spread(value) => self.walk(value),
                }
            }
        });
    }

    fn walk_pattern(&mut self, pattern: &'a Pattern) {
        super::stack::grow(|| match pattern {
            Pattern::At { pattern, .. } | Pattern::Typed { pattern, .. } => {
                self.walk_pattern(pattern);
            }
            Pattern::List { items, .. } | Pattern::Bytes { fields: items, .. } => {
                for item in items {
                    self.walk_pattern(item);
                }
            }
            Pattern::Map { entries, .. } => {
                for (key, value) in entries {
                    if let MapPatternKey::Computed(key) = key {
                        self.walk(key);
                    }
                    self.walk_pattern(value);
                }
            }
            Pattern::Literal(_)
            | Pattern::Wildcard
            | Pattern::Binding(_)
            | Pattern::Pinned(_)
            | Pattern::MapAll
            | Pattern::EnumCase { .. } => {}
        });
    }

    #[allow(clippy::too_many_lines)]
    fn walk(&mut self, expression: &'a Expr) {
        super::stack::grow(|| match &expression.kind {
            ExprKind::Name(name) => self.read(name, &expression.span),
            ExprKind::Pack { values, .. } => {
                for name in values {
                    self.read(name, &expression.span);
                }
            }
            ExprKind::Interpolate(parts) => {
                for part in parts {
                    if let StringPart::Name(name) = part {
                        self.read(name, &expression.span);
                    }
                }
            }
            ExprKind::Declare {
                pattern,
                value,
                exported,
                ..
            } => {
                self.walk_pattern(pattern);
                if *exported
                    && let Pattern::Binding(name) = pattern
                    && let Symbol::Function(function) = self.resolve(name)
                {
                    self.escaped.insert(function);
                }
                if let (
                    ExprKind::Function {
                        parameters, body, ..
                    },
                    Some(function),
                ) = (
                    &value.kind,
                    self.pending.remove(&std::ptr::from_ref(value.as_ref())),
                ) {
                    self.walk_function(function, parameters, body);
                } else {
                    self.walk(value);
                }
            }
            ExprKind::Assign { name, value } => {
                let Symbol::Var(var) = self.resolve(name) else {
                    self.walk(value);
                    return;
                };
                if let Some(current) = self.current() {
                    self.functions[current].assigns.insert(var);
                }
                self.assignments.push(Assignment {
                    name,
                    var,
                    reads: Vec::new(),
                    calls: Vec::new(),
                });
                let index = self.assignments.len() - 1;
                if self.active.is_empty() {
                    self.active.push(Vec::new());
                }
                self.active
                    .last_mut()
                    .expect("an active list exists")
                    .push(index);
                self.walk(value);
                self.active
                    .last_mut()
                    .expect("an active list exists")
                    .retain(|active| *active != index);
            }
            ExprKind::Function {
                parameters, body, ..
            } => {
                let function = self.new_function();
                self.escaped.insert(function);
                self.walk_function(function, parameters, body);
            }
            ExprKind::Spawn { body, .. } if self.for_effects => {
                let function = self.new_function();
                self.escaped.insert(function);
                self.walk_function(function, &[], body);
            }
            ExprKind::Call { callee, arguments } => {
                let named = match &callee.kind {
                    ExprKind::Name(name) => match self.resolve(name) {
                        Symbol::Function(function) => Some((name, function)),
                        _ => None,
                    },
                    _ => None,
                };
                // Calling a function by name does not pass it around.
                if named.is_none() {
                    self.walk(callee);
                }
                self.walk_arguments(arguments);
                if let Some((name, function)) = named {
                    self.direct.push((expression.span.clone(), function));
                    self.call(function, name, expression);
                }
            }
            ExprKind::Recur(arguments) => {
                self.walk_arguments(arguments);
                if let Some(current) = self.current() {
                    self.call(current, "recur", expression);
                }
            }
            ExprKind::Block(values) => {
                self.scopes.push(HashMap::new());
                self.predeclare(values);
                for value in values {
                    self.walk(value);
                }
                self.scopes.pop();
            }
            ExprKind::Match { subject, cases } => {
                if let Some(subject) = subject {
                    self.walk(subject);
                }
                for case in cases {
                    let mut names = Vec::new();
                    for pattern in &case.patterns {
                        self.walk_pattern(&pattern.pattern);
                        pattern_names(&pattern.pattern, &mut names);
                    }
                    let mut values = case.guard.iter().collect::<Vec<_>>();
                    values.push(&case.value);
                    self.walk_scoped(&names, &values);
                }
            }
            ExprKind::Defer {
                value, error_name, ..
            } => {
                let names = error_name.iter().map(String::as_str).collect::<Vec<_>>();
                if self.for_effects {
                    let function = self.new_function();
                    if let Some(current) = self.current() {
                        self.functions[current].calls.insert(function);
                    }
                    self.enclosing.push(function);
                    self.walk_scoped(&names, &[value]);
                    self.enclosing.pop();
                } else {
                    self.walk_scoped(&names, &[value]);
                }
            }
            // Their defaults are not walked.
            ExprKind::Foreign { .. } | ExprKind::Enum { .. } => {}
            _ => expression.for_each_child(|child| self.walk(child)),
        });
    }

    /// Whether calling `function` can assign the instance of `var` that the
    /// caller sees: through a path of functions nested in the one that
    /// declares it, one of which assigns it.
    fn reaches(&self, function: usize, var: usize, visited: &mut HashSet<usize>) -> bool {
        if !visited.insert(function) {
            return false;
        }
        let facts = &self.functions[function];
        if let Some(declaring) = self.vars[var]
            && !facts.enclosing.contains(&declaring)
        {
            return false;
        }
        facts.assigns.contains(&var)
            || facts
                .calls
                .iter()
                .any(|&callee| self.reaches(callee, var, visited))
    }

    /// The `var`s each function can assign, through the functions it calls.
    fn reached(&self) -> Vec<HashSet<usize>> {
        let visible = |function: usize, var: usize| {
            self.vars[var]
                .is_none_or(|declaring| self.functions[function].enclosing.contains(&declaring))
        };
        let mut reached = self
            .functions
            .iter()
            .enumerate()
            .map(|(function, facts)| {
                facts
                    .assigns
                    .iter()
                    .copied()
                    .filter(|&var| visible(function, var))
                    .collect::<HashSet<_>>()
            })
            .collect::<Vec<_>>();
        let mut changed = true;
        while changed {
            changed = false;
            for (function, facts) in self.functions.iter().enumerate() {
                let found = facts
                    .calls
                    .iter()
                    .flat_map(|&callee| reached[callee].iter().copied())
                    .filter(|&var| visible(function, var) && !reached[function].contains(&var))
                    .collect::<Vec<_>>();
                changed |= !found.is_empty();
                reached[function].extend(found);
            }
        }
        reached
    }

    fn effects(&self) -> Effects {
        let reached = self.reached();
        let sites = |functions: &mut dyn Iterator<Item = &usize>| {
            functions
                .flat_map(|&function| reached[function].iter())
                .map(|&var| self.sites[var].clone())
                .collect::<HashSet<_>>()
        };
        let mut calls = HashMap::<SourceSpan, HashSet<VarSite>>::new();
        for (call, function) in &self.direct {
            if !reached[*function].is_empty() {
                calls
                    .entry(call.clone())
                    .or_default()
                    .extend(sites(&mut std::iter::once(function)));
            }
        }
        Effects {
            known: self.sites.iter().cloned().collect(),
            loose: sites(&mut self.escaped.iter()),
            calls,
        }
    }

    fn report(&self) -> Result<(), SourceError> {
        for assignment in &self.assignments {
            for &(function, callee, call) in &assignment.calls {
                if !self.reaches(function, assignment.var, &mut HashSet::new()) {
                    continue;
                }
                let Some(read) = assignment
                    .reads
                    .iter()
                    .find(|read| (read.line, read.column) < (call.end.line, call.end.column))
                else {
                    continue;
                };
                let name = assignment.name;
                return Err(SourceError::semantic(
                    SourceErrorCode::LostUpdate,
                    format!(
                        "this assignment to `{name}` discards what the call to `{callee}` at {}:{} assigns to it: `{name}` is read here, before that call runs; bind the call's result first, as in `val value = {callee}(...)`, then read `{name}`",
                        call.span.line, call.span.column
                    ),
                    (*read).clone(),
                )
                .with_end(SourcePosition {
                    line: read.line,
                    column: read.column + u32::try_from(name.chars().count()).unwrap_or(0),
                }));
            }
        }
        Ok(())
    }
}

fn pattern_names<'a>(pattern: &'a Pattern, names: &mut Vec<&'a str>) {
    super::stack::grow(|| match pattern {
        Pattern::Binding(name) => names.push(name),
        Pattern::At { name, pattern } => {
            names.push(name);
            pattern_names(pattern, names);
        }
        Pattern::Typed { pattern, .. } => pattern_names(pattern, names),
        Pattern::Bytes { fields, .. } => {
            for field in fields {
                pattern_names(field, names);
            }
        }
        Pattern::List { items, rest } => {
            for item in items {
                pattern_names(item, names);
            }
            if let Some(RestPattern::Binding(name)) = rest {
                names.push(name);
            }
        }
        Pattern::Map { entries, rest, .. } => {
            for (_, value) in entries {
                pattern_names(value, names);
            }
            if let Some(RestPattern::Binding(name)) = rest {
                names.push(name);
            }
        }
        Pattern::Literal(_)
        | Pattern::Wildcard
        | Pattern::Pinned(_)
        | Pattern::MapAll
        | Pattern::EnumCase { .. } => {}
    });
}
