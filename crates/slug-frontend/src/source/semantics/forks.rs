//! Reports what a `fork` cannot do that the source shows directly.
//!
//! A fork sees a snapshot of its captures and the module variables, so an
//! assignment inside it to a binding declared outside it could never reach
//! the code that declared it: it is an error, unless the binding is a
//! module `task var`, which every task owns a copy of. A fork in a module's
//! top-level code is an error too: it would start while the module
//! initializes, and could see the module's values set after it started.
//!
//! Names are resolved lexically, with a block's declarations visible
//! throughout it. Only what is written inside the fork is checked here; a
//! write reached through a call fails when it runs.

use std::collections::HashMap;

use slug_vm::SourceSpan;

use super::{
    SourceError, SourceErrorCode,
    ast::{Expr, ExprKind, MapPatternKey, Pattern, RestPattern, Tag},
};

/// Returns an error for the first write inside a fork to a binding declared
/// outside it, or the first fork in module top-level code.
///
/// An interactive session's entries are top-level code too, but each runs
/// after the earlier ones have finished, so a fork typed at the prompt
/// cannot see a value set after it starts: `interactive` allows it.
pub(super) fn check_forks(expressions: &[Expr], interactive: bool) -> Result<(), SourceError> {
    let mut analysis = Analysis {
        interactive,
        ..Analysis::default()
    };
    analysis.scopes.push(HashMap::new());
    analysis.predeclare(expressions);
    for expression in expressions {
        analysis.walk(expression)?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Binding {
    /// A module-level `task var`.
    task: bool,
    /// Declared at module level.
    module: bool,
    /// How many forks enclose the declaration.
    forks: usize,
}

#[derive(Default)]
struct Analysis {
    scopes: Vec<HashMap<String, Binding>>,
    /// The forks being walked, outermost first.
    forks: Vec<SourceSpan>,
    /// How many function bodies enclose the expression being walked; zero
    /// is module top-level code.
    functions: usize,
    /// The expressions are an interactive session's entry.
    interactive: bool,
}

impl Analysis {
    fn resolve(&self, name: &str) -> Option<Binding> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
    }

    fn declare(&mut self, name: &str, task: bool) {
        let binding = Binding {
            task,
            module: self.scopes.len() == 1,
            forks: self.forks.len(),
        };
        self.scopes
            .last_mut()
            .expect("an analysis always has a scope")
            .insert(name.into(), binding);
    }

    /// Declares every name the statements of a block or module declare, so a
    /// use anywhere in it resolves to them.
    fn predeclare(&mut self, values: &[Expr]) {
        for value in values {
            match &value.kind {
                ExprKind::Declare { task, pattern, .. } => {
                    let mut names = Vec::new();
                    pattern_names(pattern, &mut names);
                    for name in names {
                        self.declare(name, *task);
                    }
                }
                ExprKind::Foreign { name, .. }
                | ExprKind::Resource { name, .. }
                | ExprKind::Enum { name, .. } => self.declare(name, false),
                _ => {}
            }
        }
    }

    fn walk_scoped(&mut self, bindings: &[&str], expressions: &[&Expr]) -> Result<(), SourceError> {
        super::stack::grow(|| {
            self.scopes.push(HashMap::new());
            for name in bindings {
                self.declare(name, false);
            }
            let result = expressions
                .iter()
                .try_for_each(|expression| self.walk(expression));
            self.scopes.pop();
            result
        })
    }

    fn walk_tags(&mut self, tags: &[Tag]) -> Result<(), SourceError> {
        tags.iter()
            .flat_map(|tag| &tag.arguments)
            .try_for_each(|argument| self.walk(argument))
    }

    fn walk_pattern(&mut self, pattern: &Pattern) -> Result<(), SourceError> {
        super::stack::grow(|| match pattern {
            Pattern::At { pattern, .. } | Pattern::Typed { pattern, .. } => {
                self.walk_pattern(pattern)
            }
            Pattern::List { items, .. } | Pattern::Bytes { fields: items, .. } => {
                items.iter().try_for_each(|item| self.walk_pattern(item))
            }
            Pattern::Map { entries, .. } => entries.iter().try_for_each(|(key, value)| {
                if let MapPatternKey::Computed(key) = key {
                    self.walk(key)?;
                }
                self.walk_pattern(value)
            }),
            Pattern::Literal(_)
            | Pattern::Wildcard
            | Pattern::Binding(_)
            | Pattern::Pinned(_)
            | Pattern::MapAll
            | Pattern::EnumCase { .. } => Ok(()),
        })
    }

    fn assign(&self, name: &str, expression: &Expr) -> Result<(), SourceError> {
        let Some(fork) = self.forks.last() else {
            return Ok(());
        };
        let Some(binding) = self.resolve(name) else {
            return Ok(());
        };
        if binding.forks >= self.forks.len() || (binding.module && binding.task) {
            return Ok(());
        }
        let message = if binding.module {
            format!(
                "a fork cannot change `{name}`, a module `var`: the fork at {}:{} sees a snapshot of it, so the change would never reach the rest of the program; return the value from the fork, or declare it `task var {name}` if each task's copy is its own",
                fork.line, fork.column
            )
        } else {
            format!(
                "a fork cannot change `{name}`, which is declared outside it: the fork at {}:{} sees a snapshot of `{name}`, so the change would never reach the code that declared it; return the value from the fork instead",
                fork.line, fork.column
            )
        };
        Err(
            SourceError::semantic(SourceErrorCode::ForkWrite, message, expression.span.clone())
                .with_extent(expression),
        )
    }

    #[allow(clippy::too_many_lines)]
    fn walk(&mut self, expression: &Expr) -> Result<(), SourceError> {
        super::stack::grow(|| match &expression.kind {
            ExprKind::Declare {
                tags,
                pattern,
                value,
                ..
            } => {
                self.walk_tags(tags)?;
                self.walk_pattern(pattern)?;
                self.walk(value)
            }
            ExprKind::Assign { name, value } => {
                self.walk(value)?;
                self.assign(name, expression)
            }
            ExprKind::Function {
                parameters, body, ..
            } => {
                self.functions += 1;
                self.scopes.push(HashMap::new());
                for parameter in parameters {
                    self.declare(&parameter.name, false);
                }
                let result = parameters
                    .iter()
                    .filter_map(|parameter| parameter.default.as_ref())
                    .try_for_each(|default| self.walk(default))
                    .and_then(|()| self.walk(body));
                self.scopes.pop();
                self.functions -= 1;
                result
            }
            ExprKind::Spawn { body, fork } => {
                if !fork {
                    return self.walk(body);
                }
                if self.functions == 0 && !self.interactive {
                    return Err(SourceError::semantic(
                        SourceErrorCode::ForkDuringInitialization,
                        "a fork cannot start while a module initializes: it could see the module's values set after it started; start it from a function, such as `main`",
                        expression.span.clone(),
                    )
                    .with_extent(expression));
                }
                self.forks.push(expression.span.clone());
                let result = self.walk(body);
                self.forks.pop();
                result
            }
            ExprKind::Block(values) => {
                self.scopes.push(HashMap::new());
                self.predeclare(values);
                let result = values.iter().try_for_each(|value| self.walk(value));
                self.scopes.pop();
                result
            }
            ExprKind::Match { subject, cases } => {
                if let Some(subject) = subject {
                    self.walk(subject)?;
                }
                for case in cases {
                    let mut names = Vec::new();
                    for pattern in &case.patterns {
                        self.walk_pattern(&pattern.pattern)?;
                        pattern_names(&pattern.pattern, &mut names);
                    }
                    let mut values = case.guard.iter().collect::<Vec<_>>();
                    values.push(&case.value);
                    self.walk_scoped(&names, &values)?;
                }
                Ok(())
            }
            ExprKind::Defer {
                value, error_name, ..
            } => {
                let names = error_name.iter().map(String::as_str).collect::<Vec<_>>();
                self.walk_scoped(&names, &[value])
            }
            // A declaration's tag arguments run with it. A foreign
            // parameter's default never runs, so it is not walked.
            ExprKind::Foreign { tags, .. } | ExprKind::Resource { tags, .. } => {
                self.walk_tags(tags)
            }
            ExprKind::Enum { tags, .. } => {
                self.walk_tags(tags)?;
                // Its children are its payload cases' defaults.
                expression.try_for_each_child(|child| self.walk(child))
            }
            _ => expression.try_for_each_child(|child| self.walk(child)),
        })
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
