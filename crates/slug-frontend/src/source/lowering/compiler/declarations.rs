//! Declarations and assignments: `val` and `var`, assignments, and enums.

use slug_vm::{EnumValue, Op, Value};

use super::super::ast::{Expr, ExprKind, Pattern};
use super::super::environment::CheckPlace;
use super::super::state::{Binding, State};
use super::super::{SourceError, SourceErrorCode};
use super::Compiler;

impl Compiler {
    /// A `val` or `var` declaration: its tags, its value and checks, and the
    /// bindings its pattern makes, combining overloads of a callable.
    #[allow(clippy::too_many_lines)]
    pub(super) fn compile_declaration(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<(), SourceError> {
        let ExprKind::Declare {
            mutable,
            exported,
            pattern,
            documentation,
            tags,
            value,
            ..
        } = &expression.kind
        else {
            unreachable!("compile_declaration compiles a `Declare` expression");
        };
        if *exported {
            debug_assert!(state.is_root());
        }
        if let Some(documentation) = documentation {
            debug_assert!(
                !documentation.contains('\n')
                    || documentation
                        .lines()
                        .all(|line| line.trim().is_empty() || line.trim_start().starts_with('*'))
            );
        }
        let declaration = if state.is_module_scope() {
            Some(self.module_declaration_index(expression))
        } else {
            None
        };
        let callable_name = matches!(&value.kind, ExprKind::Function { .. })
            .then(|| match pattern {
                Pattern::Binding(name) => Some(name),
                _ => None,
            })
            .flatten();
        let existing_callable = callable_name.and_then(|name| {
            if state.is_root() {
                self.callable_globals
                    .contains(name)
                    .then_some(Binding::Global { mutable: false })
            } else {
                state.current_callable(name)
            }
        });
        self.tags(state, tags, declaration, &expression.span)?;
        let declaration_span = expression.span.clone();
        // A local function is bound before its body is compiled, so
        // the body can call it by name; captures are live, so the
        // slot holds the function by the time the body runs. Module
        // functions already resolve by name when called.
        let own_slot = callable_name
            .filter(|_| existing_callable.is_none() && !state.is_root())
            .map(|name| {
                state
                    .claim_hoisted(name)
                    .unwrap_or_else(|| state.declare(name.clone(), *mutable, true))
            });
        self.function_name = callable_name.cloned();
        self.expression(state, value)?;
        self.function_name = None;
        self.emit_checks(state, &declaration_span, |place| {
            matches!(place, CheckPlace::Binding(_))
        })?;
        if let Some(slot) = own_slot {
            state.emit(Op::SetLocal(slot), &expression.span);
        } else if let Some(binding) = existing_callable {
            match binding {
                Binding::Global { .. } => state.emit(
                    Op::GetGlobal(
                        self.program
                            .intern_global_name(callable_name.expect("callable name").clone()),
                    ),
                    &expression.span,
                ),
                Binding::Local { slot, .. } => {
                    state.emit(Op::GetLocal(slot), &expression.span);
                }
                Binding::Capture { .. } => {
                    unreachable!("current scope cannot contain a capture")
                }
                Binding::Inherited { .. } => {
                    unreachable!("current scope cannot contain an inherited binding")
                }
            }
            state.emit(Op::CombineOverloads, &expression.span);
            match binding {
                Binding::Global { .. } => state.emit(
                    Op::SetGlobal(
                        self.program
                            .intern_global_name(callable_name.expect("callable name").clone()),
                    ),
                    &expression.span,
                ),
                Binding::Local { slot, .. } => {
                    state.emit(Op::SetLocal(slot), &expression.span);
                }
                Binding::Capture { .. } => {
                    unreachable!("current scope cannot contain a capture")
                }
                Binding::Inherited { .. } => {
                    unreachable!("current scope cannot contain an inherited binding")
                }
            }
        } else {
            self.bind_pattern(
                state,
                pattern,
                *mutable,
                callable_name.is_some(),
                &expression.span,
            )?;
            if state.is_root()
                && let Some(name) = callable_name
            {
                self.callable_globals.insert(name.clone());
            } else if state.is_root()
                && let Pattern::Binding(name) = pattern
            {
                self.callable_globals.remove(name);
            }
        }
        state.emit(Op::Nil, &expression.span);
        Ok(())
    }

    /// An assignment to a `var`, with the checks on its value.
    pub(super) fn compile_assignment(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<(), SourceError> {
        let ExprKind::Assign { name, value } = &expression.kind else {
            unreachable!("compile_assignment compiles a `Assign` expression");
        };
        let binding = state
            .lookup(name)
            .or_else(|| {
                self.globals
                    .get(name)
                    .map(|mutable| Binding::Global { mutable: *mutable })
            })
            .ok_or_else(|| {
                SourceError::semantic(
                    SourceErrorCode::UnknownName,
                    format!("unknown name `{name}`"),
                    expression.span.clone(),
                )
                .with_extent(expression)
            })?;
        let mutable = match binding {
            Binding::Global { mutable }
            | Binding::Local { mutable, .. }
            | Binding::Capture { mutable, .. }
            | Binding::Inherited { mutable } => mutable,
        };
        if !mutable {
            return Err(SourceError::semantic(
                SourceErrorCode::ImmutableAssignment,
                format!("cannot assign to immutable binding `{name}`"),
                expression.span.clone(),
            )
            .with_extent(expression));
        }
        self.expression(state, value)?;
        self.emit_checks(state, &expression.span, |place| {
            matches!(place, CheckPlace::Assignment(_))
        })?;
        // A module-level binding or a captured `var` updated by
        // `+`, `-`, `:+`, or `copy` assigns in the operator, so
        // the collection can change in place.
        let fused = match binding {
            Binding::Global { .. } => {
                let id = self.program.intern_global_name(name.clone());
                state.fuse_global_update(&self.program, id)
            }
            Binding::Capture { slot, .. } => state.fuse_capture_update(slot),
            _ => false,
        };
        if !fused {
            // Stores consume their operand, while assignment expressions evaluate to it.
            state.emit(Op::Duplicate, &expression.span);
            match binding {
                Binding::Global { .. } => {
                    state.emit(
                        Op::SetGlobal(self.program.intern_global_name(name.clone())),
                        &expression.span,
                    );
                }
                Binding::Local { slot, .. } => {
                    state.emit(Op::SetLocal(slot), &expression.span);
                }
                Binding::Capture { slot, .. } => {
                    state.emit(Op::SetCapture(slot), &expression.span);
                }
                Binding::Inherited { .. } => {
                    unreachable!("inherited bindings are captured lazily")
                }
            }
        }
        Ok(())
    }

    /// An `enum` declaration: its tags and a value for each case.
    pub(super) fn compile_enum(
        &mut self,
        state: &mut State,
        expression: &Expr,
    ) -> Result<(), SourceError> {
        let ExprKind::Enum {
            name,
            cases,
            payloads,
            tags,
            ..
        } = &expression.kind
        else {
            unreachable!("compile_enum compiles a `Enum` expression");
        };
        let declaration = self.module_declaration_index(expression);
        self.tags(state, tags, Some(declaration), &expression.span)?;
        for case in cases {
            let key = state.constant(Value::string(case.clone()));
            state.emit(Op::Constant(key), &expression.span);
            // A payload case is a schema, which constructs its
            // values as a struct's does.
            if let Some((_, fields)) = payloads.iter().find(|(payload, _)| payload == case) {
                let label = format!("{name}.{case}");
                self.struct_schema(state, fields, expression, Some(&label))?;
                continue;
            }
            let value = state.constant(Value::Enum(slug_vm::Shared::new(EnumValue {
                module: self
                    .module_name
                    .as_ref()
                    .unwrap_or(&self.path)
                    .clone()
                    .into(),
                name: name.clone().into(),
                case: case.clone().into(),
            })));
            state.emit(Op::Constant(value), &expression.span);
        }
        state.emit(Op::Map(cases.len()), &expression.span);
        state.emit(
            Op::DefineGlobal(self.program.intern_global_name(name.clone())),
            &expression.span,
        );
        state.emit(
            Op::GetGlobal(self.program.intern_global_name(name.clone())),
            &expression.span,
        );
        Ok(())
    }
}
