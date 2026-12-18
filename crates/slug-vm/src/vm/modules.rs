//! Modules: importing and loading them, their exports, their configuration,
//! and describing their declarations.

#[cfg(feature = "concurrency")]
use super::error::RuntimeError;
use super::error::RuntimeErrorKind;
use super::{Vm, VmResult};
use crate::bytecode::CallArgumentsId;
use crate::collections::Map;
use crate::sync::Rc;
use crate::{ModuleDeclaration, Program, SourceSpan, Value, VmHost};
use alloc::string::String;
use alloc::vec::Vec;

impl Vm {
    #[must_use]
    pub fn module_metadata(&self) -> &[ModuleDeclaration] {
        &self.module_metadata
    }

    #[must_use]
    pub fn exported_values(&self, program: &Program) -> Value {
        Value::Map(Map::new(
            program
                .exports()
                .iter()
                .filter_map(|name| {
                    self.globals
                        .borrow()
                        .get(name)
                        .and_then(|value| value.resolve().ok())
                        .map(|value| (Value::string(name.as_str()), value))
                })
                .collect(),
        ))
    }

    #[doc(hidden)]
    #[must_use]
    pub fn live_exported_values(&self, program: &Program) -> Value {
        Value::Map(Map::new(
            program
                .exports()
                .iter()
                .filter_map(|name| {
                    self.globals
                        .borrow()
                        .get(name)
                        .cloned()
                        .map(|value| (Value::string(name.as_str()), value))
                })
                .collect(),
        ))
    }

    /// Reuses export cells that escaped during an earlier initialization
    /// attempt. The retry keeps its own environment and private bindings.
    #[doc(hidden)]
    pub fn reuse_module_exports(&mut self, program: &Program, exports: &Value) {
        let Value::Map(exports) = exports else { return };
        let mut globals = self.globals.borrow_mut();
        for name in program.exports() {
            if let Some(binding @ Value::Binding { .. }) =
                exports.get(&Value::string(name.as_str()))
            {
                globals.insert(name.clone(), binding.clone());
            }
        }
    }

    /// Invalidates exports of an initialization attempt that failed after
    /// exposing its binding cells to another module.
    #[doc(hidden)]
    pub fn reset_module_exports(exports: &Value) {
        if let Value::Map(exports) = exports {
            for (_, binding) in exports.iter() {
                binding.replace_binding(Value::Uninitialized);
            }
        }
    }

    /// The description `describe` reads of the module `name`, imported by
    /// the module whose code is running.
    pub(super) fn module_description(
        &self,
        host: &dyn VmHost,
        name: &str,
        span: Option<&SourceSpan>,
    ) -> VmResult<crate::VmModuleDescription> {
        let importer = self.running_module_key();
        self.load_module(
            name,
            "describe",
            || host.describe_initialized(importer, name),
            || host.describe_module(importer, name),
        )?
        .map_err(|error| self.import_error(&error, span.cloned()))
    }

    /// What `operation` (`import` or `describe`) on the module `name` gives:
    /// in a fork, only a module already initialized, found and given in one
    /// lookup (`initialized`), since loading one would initialize it;
    /// elsewhere, whatever `load` gives.
    #[cfg_attr(
        not(feature = "concurrency"),
        allow(clippy::unused_self, clippy::unnecessary_wraps)
    )]
    pub(super) fn load_module<T>(
        &self,
        name: &str,
        operation: &str,
        initialized: impl FnOnce() -> Option<Result<T, crate::VmHostError>>,
        load: impl FnOnce() -> Result<T, crate::VmHostError>,
    ) -> VmResult<Result<T, crate::VmHostError>> {
        #[cfg(feature = "concurrency")]
        if self.fork_context().is_some() {
            return initialized().ok_or_else(|| self.fork_cannot_load(name, operation));
        }
        #[cfg(not(feature = "concurrency"))]
        let _ = (name, operation, initialized);
        Ok(load())
    }

    /// The error for a fork's `operation` (`import` or `describe`) on the
    /// module `name`, which has not initialized: initializing it would run
    /// the module's code, which sets variables the rest of the program
    /// shares, on the spawner's thread at whatever point it serves the
    /// fork's request.
    #[cfg(feature = "concurrency")]
    pub(super) fn fork_cannot_load(&self, name: &str, operation: &str) -> RuntimeError {
        self.error_at(
            RuntimeErrorKind::Fork,
            format!(
                "a fork cannot initialize `{name}`, as `{operation}` would: initializing a module runs code that sets its variables, which the rest of the program would share; import it before the fork starts"
            ),
        )
    }

    #[cold]
    #[inline(never)]
    pub(super) fn import(&mut self, program: &Program, id: CallArgumentsId) -> VmResult<()> {
        let kinds = self.pooled_call_arguments(program, id)?;
        let values = self.pop_values(kinds.len())?;
        let (names, named_arguments) = self.expand_call_arguments(values, kinds)?;
        if !named_arguments.is_empty() {
            return Err(self.error_at(
                RuntimeErrorKind::Arity,
                "import does not accept named arguments".into(),
            ));
        }
        if names.is_empty() {
            return Err(self.error_at(
                RuntimeErrorKind::Arity,
                "import expects at least one module name".into(),
            ));
        }
        let exports = self.import_exports(program, names)?;
        self.stack.push(Value::Map(Map::new(exports)));
        Ok(())
    }

    /// The exports of the modules `names` names, merged in order: a later
    /// module's callable of another signature joins an earlier one's as an
    /// overload; anything else it repeats is ignored, with a warning.
    pub(super) fn import_exports(
        &mut self,
        program: &Program,
        names: Vec<Value>,
    ) -> VmResult<Vec<(Value, Value)>> {
        let host = self.host.clone().ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::Module,
                "module loader is not configured".into(),
            )
        })?;
        // The importer is the module whose code is running, which differs
        // from this VM's module when it runs a function another module made.
        let importer = program.module_key().or_else(|| {
            self.module_program
                .as_ref()
                .and_then(|program| program.module_key())
        });
        let mut exports = Vec::new();
        for name in names {
            let Value::Str(name) = name else {
                return Err(self.error_at(
                    RuntimeErrorKind::Type,
                    format!(
                        "import expects string module names, got {}",
                        name.type_name()
                    ),
                ));
            };
            let watch = self.profile_watch();
            let loaded = self.load_module(
                &name,
                "import",
                || host.import_initialized(importer, &name),
                || host.import_module(importer, &name),
            )?;
            self.profile_done(watch, super::profile::Boundary::Import, || {
                String::from(&*name)
            });
            let instance =
                loaded.map_err(|error| self.import_error(&error, self.owned_span(None)))?;
            let Value::Map(module_exports) = instance.exports else {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    "module exports are not a map".into(),
                ));
            };
            for (key, value) in module_exports.iter() {
                let Some(index) = exports.iter().position(|(existing, _)| existing == key) else {
                    exports.push((key.clone(), value.clone()));
                    continue;
                };
                let existing = exports[index].1.clone();
                if let (Some(existing_signatures), Some(incoming_signature)) = (
                    self.callable_signatures(&existing),
                    self.callable_signature(value),
                ) {
                    if existing_signatures
                        .iter()
                        .any(|signature| signature == &incoming_signature)
                    {
                        if let Value::Str(name) = key {
                            self.warning(format!(
                                "imported callable `{name}` with a duplicate signature was ignored because an earlier module provided it"
                            ));
                        }
                    } else {
                        let mut overloads = match existing {
                            Value::Overloads(overloads) => overloads.as_ref().clone(),
                            value => vec![value],
                        };
                        overloads.push(value.clone());
                        exports[index].1 = Value::Overloads(Rc::new(overloads));
                    }
                } else if let Value::Str(name) = key {
                    self.warning(format!(
                        "imported binding `{name}` was ignored because an earlier module provided it"
                    ));
                }
            }
        }
        Ok(exports)
    }

    /// `import<I>(names)`: `arguments` are the exports `I` names, the
    /// interface's index among the importer's, whether the checker checked
    /// the modules against it, and the names. An unchecked import asks the
    /// host to check the modules' types before any of them runs. The value
    /// holds the exports `I` names, only.
    #[cold]
    #[inline(never)]
    pub(super) fn interface_import(
        &mut self,
        program: &Program,
        arguments: &[Value],
        span: Option<SourceSpan>,
    ) -> VmResult<Value> {
        let [
            Value::List(fields),
            Value::Int(interface),
            Value::Bool(checked),
            names @ ..,
        ] = arguments
        else {
            return Err(self.error(
                RuntimeErrorKind::InvalidBytecode,
                "an interface import expects its exports, interface, and whether it was checked"
                    .into(),
                span,
            ));
        };
        let interface = usize::try_from(*interface).map_err(|_| {
            self.error(
                RuntimeErrorKind::InvalidBytecode,
                "an interface import's interface is not an index".into(),
                span.clone(),
            )
        })?;
        if names.is_empty() {
            return Err(self.error(
                RuntimeErrorKind::Arity,
                "import expects at least one module name".into(),
                span,
            ));
        }
        let mut module_names = Vec::with_capacity(names.len());
        for name in names {
            let Value::Str(name) = name else {
                return Err(self.error(
                    RuntimeErrorKind::Type,
                    format!(
                        "import expects string module names, got {}",
                        name.type_name()
                    ),
                    span,
                ));
            };
            module_names.push(String::from(name.as_ref()));
        }
        if !checked {
            let host = self.host.clone().ok_or_else(|| {
                self.error(
                    RuntimeErrorKind::Module,
                    "module loader is not configured".into(),
                    span.clone(),
                )
            })?;
            let importer = program.module_key().or_else(|| {
                self.module_program
                    .as_ref()
                    .and_then(|program| program.module_key())
            });
            match host.check_import_interface(importer, &module_names, interface) {
                Ok(None) => {}
                Ok(Some(mismatch)) => {
                    let modules = module_names
                        .iter()
                        .map(|name| format!("`{name}`"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(self.error(
                        RuntimeErrorKind::AnnotationMismatch,
                        format!("{mismatch} of {modules}"),
                        span,
                    ));
                }
                Err(error) => return Err(self.import_error(&error, span)),
            }
        }
        let exports = self.import_exports(program, names.to_vec())?;
        let mut held = Vec::with_capacity(fields.len());
        for field in fields.iter() {
            let Some((key, value)) = exports.iter().find(|(key, _)| key == field) else {
                return Err(self.error(
                    RuntimeErrorKind::AnnotationMismatch,
                    format!("the import's modules have no export {field}"),
                    span,
                ));
            };
            held.push((key.clone(), value.clone()));
        }
        Ok(Value::Map(Map::new(held)))
    }

    /// The key of the module whose code is running, which `describe`
    /// resolves module names from. It differs from this VM's module when the
    /// VM runs a function another module made.
    pub(super) fn running_module_key(&self) -> Option<&str> {
        self.frames
            .last()
            .and_then(|frame| frame.program().module_key())
            .or_else(|| {
                self.module_program
                    .as_ref()
                    .and_then(|program| program.module_key())
            })
    }

    /// `describe(module, unexported = false)`: the top-level declarations of
    /// the named module, one map per binding, in source order. Unexported
    /// ones are included only when asked for and the host's user granted it.
    pub(super) fn describe(
        &self,
        arguments: &[Value],
        span: Option<SourceSpan>,
    ) -> VmResult<Value> {
        if arguments.is_empty() || arguments.len() > 2 {
            return Err(self.error(
                RuntimeErrorKind::Arity,
                format!(
                    "`describe` expects 1 or 2 arguments, got {}",
                    arguments.len()
                ),
                span,
            ));
        }
        let Value::Str(name) = &arguments[0] else {
            return Err(self.error(
                RuntimeErrorKind::Type,
                format!(
                    "`describe` expects a module name, got {}",
                    arguments[0].type_name()
                ),
                span,
            ));
        };
        let unexported = match arguments.get(1) {
            None => false,
            Some(Value::Bool(unexported)) => *unexported,
            Some(other) => {
                return Err(self.error(
                    RuntimeErrorKind::Type,
                    format!(
                        "`describe` expects `unexported` to be bool, got {}",
                        other.type_name()
                    ),
                    span,
                ));
            }
        };
        let host = self.host.clone().ok_or_else(|| {
            self.error(
                RuntimeErrorKind::Module,
                "module loader is not configured".into(),
                span.clone(),
            )
        })?;
        if unexported && !host.permits(crate::DESCRIBE_UNEXPORTED) {
            return Err(self.error(
                RuntimeErrorKind::Permission,
                "`describe` with `unexported = true` requires running slug with --allow-unexported"
                    .into(),
                span,
            ));
        }
        let description = self.module_description(host.as_ref(), name, span.as_ref())?;
        let mut declarations = Vec::new();
        for declaration in &description.declarations {
            if !declaration.exported && !unexported {
                continue;
            }
            let tags = Value::list(
                declaration
                    .tags
                    .iter()
                    .map(|tag| {
                        Value::map(vec![
                            (Value::string("name"), Value::string(tag.name.as_str())),
                            (
                                Value::string("arguments"),
                                Value::list(tag.arguments.clone()),
                            ),
                        ])
                    })
                    .collect(),
            );
            let documentation = declaration
                .documentation
                .as_deref()
                .map_or(Value::Nil, |raw| {
                    Value::string(Self::documentation_text(raw))
                });
            for binding in &declaration.bindings {
                let value = description
                    .values
                    .get(binding)
                    .cloned()
                    .unwrap_or(Value::Nil);
                declarations.push(Value::map(vec![
                    (Value::string("name"), Value::string(binding.as_str())),
                    (Value::string("exported"), Value::Bool(declaration.exported)),
                    (Value::string("mutable"), Value::Bool(declaration.mutable)),
                    (Value::string("task"), Value::Bool(declaration.task)),
                    (Value::string("documentation"), documentation.clone()),
                    (Value::string("tags"), tags.clone()),
                    (Value::string("value"), value),
                ]));
            }
        }
        Ok(Value::list(declarations))
    }

    /// A doc block's text without its comment markers: each line's leading
    /// `*` and the one space after it, and blank lines at either end.
    pub(super) fn documentation_text(raw: &str) -> String {
        let lines = raw
            .lines()
            .map(|line| {
                let line = line.trim_start();
                let line = line.strip_prefix('*').unwrap_or(line);
                line.strip_prefix(' ').unwrap_or(line).trim_end()
            })
            .collect::<Vec<_>>();
        let first = lines.iter().position(|line| !line.is_empty());
        let last = lines.iter().rposition(|line| !line.is_empty());
        match (first, last) {
            (Some(first), Some(last)) => lines[first..=last].join("\n"),
            _ => String::new(),
        }
    }

    /// The values of the module's top-level declarations, as initialization
    /// left them, by binding name.
    #[doc(hidden)]
    #[must_use]
    pub fn declared_values(&self) -> crate::platform::HashMap<String, Value> {
        let globals = self.globals.borrow();
        self.module_metadata
            .iter()
            .flat_map(|declaration| &declaration.bindings)
            .filter_map(|name| {
                globals
                    .get(name)
                    .and_then(|value| value.resolve().ok())
                    .map(|value| (name.clone(), value))
            })
            .collect()
    }

    pub(super) fn configuration(
        &self,
        span: Option<SourceSpan>,
    ) -> VmResult<&dyn crate::VmConfiguration> {
        self.host
            .as_ref()
            .ok_or_else(|| {
                self.error(
                    RuntimeErrorKind::Module,
                    "configuration service is not configured".into(),
                    span,
                )
            })
            .map(|host| host.configuration())
    }
}
