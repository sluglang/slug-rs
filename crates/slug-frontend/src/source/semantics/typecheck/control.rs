//! Control flow beyond branches: `defer` and `onerror`, and `select`.

use super::calls::callable_result_type;
use super::calls::note_generic_result;
use super::check_expression;
use super::require;
use crate::source::SourceError;
use crate::source::ast::Expr;
use crate::source::ast::ExprKind;
use crate::source::ast::SelectCase;
use crate::source::ast::SelectCaseKind;
use crate::source::environment::CheckPlace;
use crate::source::environment::Environment;
use crate::source::environment::SemanticBinding;
use crate::source::semantic::Type;
use slug_vm::DeferMode;

/// A `defer` or `onerror` block: its handler, with what it catches bound.
pub(super) fn check_defer(
    expression: &Expr,
    value: &Expr,
    mode: DeferMode,
    error_name: Option<&str>,
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    // What an `onerror` handler catches may be anything thrown,
    // so its binding is of any type, narrowed where it is used.
    let handled = if let Some(name) = error_name {
        let mut scoped = environment.clone();
        scoped.enter_scope();
        scoped.declare(name.to_string(), SemanticBinding::value(Type::universal()));
        scoped.enter_handler(name);
        let handled = check_expression(value, &mut scoped, type_parameters)?;
        environment.merge_compatible_types(&scoped, &scoped);
        handled
    } else {
        check_expression(value, environment, type_parameters)?
    };
    // An error handler that completes normally recovers, and its
    // value becomes the enclosing function's result.
    if matches!(mode, DeferMode::Error) {
        if let Some(expected) = environment.expected_return() {
            require(&expected, &handled, &value.span).map_err(|error| error.with_extent(value))?;
            environment.record_boundary_check(
                &expression.span,
                &handled,
                &expected,
                CheckPlace::Result,
            );
            note_generic_result(environment, &handled, &expected);
        }
        environment.record_return(handled);
    }
    Ok(Type::Nil)
}

/// A `select`: each case's channel, task, or timer, and the values its
/// handlers give.
pub(super) fn check_select(
    _expression: &Expr,
    cases: &[SelectCase],
    environment: &mut Environment,
    type_parameters: &[String],
) -> Result<Type, SourceError> {
    let mut results = Vec::new();
    for case in cases {
        // The value the case selects with: what a receive takes,
        // or `nil` once the channel is closed; a task's result;
        // and `nil` for a send, a timer, or the default.
        let selected = match &case.kind {
            SelectCaseKind::Receive(value) => {
                match check_expression(value, environment, type_parameters)?.unfolded() {
                    Type::Channel(Some(element)) => {
                        Type::union([element.as_ref().clone(), Type::Nil])
                    }
                    _ => Type::Unknown,
                }
            }
            SelectCaseKind::Await(value) => {
                match check_expression(value, environment, type_parameters)?.unfolded() {
                    Type::Task(Some(result)) => result.as_ref().clone(),
                    _ => Type::Unknown,
                }
            }
            SelectCaseKind::After(value) => {
                check_expression(value, environment, type_parameters)?;
                Type::Nil
            }
            SelectCaseKind::Send { channel, value } => {
                check_expression(channel, environment, type_parameters)?;
                check_expression(value, environment, type_parameters)?;
                Type::Nil
            }
            SelectCaseKind::Default => Type::Nil,
        };
        results.push(match &case.handler {
            None => selected,
            Some(handler) => {
                // A function literal handler takes the selected
                // value as its parameter.
                if matches!(handler.kind, ExprKind::Function { .. }) {
                    environment.expect_parameters(handler.span.clone(), vec![selected]);
                }
                let handler = check_expression(handler, environment, type_parameters)?;
                callable_result_type(&handler)
            }
        });
    }
    Ok(Type::union(results))
}
