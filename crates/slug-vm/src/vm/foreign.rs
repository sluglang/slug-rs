//! Host functions: natives and foreign declarations defined into the VM,
//! the builtins installed at startup, and checks of foreign resources.

#[cfg(not(feature = "concurrency"))]
use super::error::RuntimeError;
use super::error::RuntimeErrorKind;
use super::{Vm, VmResult};
use crate::platform::HashSet;
use crate::sync::Rc;
use crate::value::{Builtin, ForeignDeclaration};
use crate::{
    ForeignResourceSignature, ModuleDeclaration, NativeDescriptorError, NativeFunction, Program,
    SourceSpan, Value, VmHost,
};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

impl Vm {
    /// Installs one validated native descriptor as a local VM global.
    ///
    /// # Errors
    ///
    /// Returns an error when that binding is already defined.
    pub fn define_native(&mut self, function: NativeFunction) -> Result<(), NativeDescriptorError> {
        let name = function.name().to_string();
        if self.globals.borrow().contains_key(&name) {
            return Err(NativeDescriptorError::new(format!(
                "native binding `{name}` is already defined"
            )));
        }
        let value = Value::Native(function);
        if let Some(host) = &self.host {
            host.define_native_global(name.clone(), value.clone());
        }
        self.globals.borrow_mut().insert(name, value);
        Ok(())
    }

    /// Registers one native descriptor for a matching source `foreign` declaration.
    ///
    /// The descriptor is visible only through a declaration in its owning module.
    ///
    /// # Errors
    ///
    /// Returns an error when the VM has no module loader or the module-qualified
    /// descriptor name is already registered.
    pub fn define_foreign(
        &mut self,
        function: NativeFunction,
    ) -> Result<(), NativeDescriptorError> {
        let host = self.host.as_ref().ok_or_else(|| {
            NativeDescriptorError::new("foreign bindings require a module loader")
        })?;
        host.define_foreign_batch(vec![function])
    }

    /// Registers native descriptors atomically for matching source `foreign`
    /// declarations.
    ///
    /// # Errors
    ///
    /// Returns an error when the VM has no module loader or when any descriptor
    /// conflicts with an existing or sibling descriptor. No descriptor is
    /// registered on failure.
    pub fn define_foreign_batch(
        &mut self,
        functions: Vec<NativeFunction>,
    ) -> Result<(), NativeDescriptorError> {
        let host = self.host.as_ref().ok_or_else(|| {
            NativeDescriptorError::new("foreign bindings require a module loader")
        })?;
        host.define_foreign_batch(functions)
    }

    /// Registers a host function in the implicitly available foundation module.
    ///
    /// # Errors
    ///
    /// Returns an error when the function does not belong to `slug.builtin`,
    /// or when its foreign descriptor cannot be registered.
    pub fn define_builtin(
        &mut self,
        function: NativeFunction,
    ) -> Result<(), NativeDescriptorError> {
        if function.module_name() != "slug.builtin" {
            return Err(NativeDescriptorError::new(
                "builtin bindings must belong to module slug.builtin",
            ));
        }
        self.define_foreign(function)
    }

    pub(super) fn bind_foreign_declarations(&mut self, program: &Program) -> VmResult<()> {
        let declared_resource_types = program
            .declarations()
            .iter()
            .filter_map(|declaration| declaration.resource_type.as_deref())
            .collect::<HashSet<_>>();
        let Some(host) = self.host.clone() else {
            return if program
                .declarations()
                .iter()
                .any(|declaration| declaration.foreign)
                || !declared_resource_types.is_empty()
            {
                Err(self.error(
                    RuntimeErrorKind::Module,
                    "foreign declarations and resource types require a module loader".into(),
                    None,
                ))
            } else {
                Ok(())
            };
        };
        let mut registered_resource_types = HashSet::new();
        for declaration in program
            .declarations()
            .iter()
            .filter(|declaration| declaration.foreign)
        {
            registered_resource_types.extend(self.bind_foreign_declaration(
                host.as_ref(),
                program,
                declaration,
            )?);
        }
        self.validate_resource_type_registrations(
            program,
            &declared_resource_types,
            registered_resource_types,
        )
    }

    pub(super) fn bind_foreign_declaration(
        &mut self,
        host: &dyn VmHost,
        program: &Program,
        declaration: &ModuleDeclaration,
    ) -> VmResult<HashSet<String>> {
        let mut resource_types = HashSet::new();
        for name in &declaration.bindings {
            let function = host
                .foreign_function(program.module_name(), name)
                .ok_or_else(|| {
                    self.error(
                        RuntimeErrorKind::Module,
                        format!(
                            "foreign function `{}.{name}` is not registered",
                            program.module_name()
                        ),
                        None,
                    )
                })?;
            let (minimum, maximum) = declaration.foreign_arity.ok_or_else(|| {
                self.error(
                    RuntimeErrorKind::InvalidBytecode,
                    format!("foreign declaration `{name}` has no arity metadata"),
                    None,
                )
            })?;
            if !function.matches_declared_arity(minimum, maximum) {
                return Err(self.error(
                    RuntimeErrorKind::Module,
                    format!(
                        "foreign function `{}.{name}` does not accept its declared arity",
                        program.module_name()
                    ),
                    None,
                ));
            }
            resource_types.extend(function.resource_type_names());
            let identity = declaration
                .foreign_callable_identity
                .clone()
                .ok_or_else(|| {
                    self.error(
                        RuntimeErrorKind::InvalidBytecode,
                        format!("foreign declaration `{name}` has no callable identity"),
                        None,
                    )
                })?;
            let resource_signature =
                declaration
                    .foreign_resource_signature
                    .clone()
                    .ok_or_else(|| {
                        self.error(
                            RuntimeErrorKind::InvalidBytecode,
                            format!("foreign declaration `{name}` has no resource signature"),
                            None,
                        )
                    })?;
            let value = Value::DeclaredNative {
                function,
                declaration: crate::sync::Code::new(ForeignDeclaration {
                    identity,
                    resources: resource_signature,
                }),
            };
            self.install_foreign_value(name, &value);
        }
        Ok(resource_types)
    }

    pub(super) fn install_foreign_value(&mut self, name: &str, value: &Value) {
        let binding = self.globals.borrow().get(name).cloned();
        let value = binding
            .as_ref()
            .and_then(|binding| binding.resolve().ok())
            .and_then(|existing| self.callable_signature(&existing).map(|_| existing))
            .map_or_else(
                || value.clone(),
                |existing| match existing {
                    Value::Overloads(overloads) => {
                        let mut overloads = overloads.as_ref().clone();
                        overloads.push(value.clone());
                        Value::Overloads(Rc::new(overloads))
                    }
                    existing => Value::Overloads(Rc::new(vec![existing, value.clone()])),
                },
            );
        if !binding.is_some_and(|binding| binding.replace_binding(value.clone())) {
            self.globals.borrow_mut().insert(name.into(), value);
        }
    }

    pub(super) fn validate_resource_type_registrations(
        &self,
        program: &Program,
        declared: &HashSet<&str>,
        registered: HashSet<String>,
    ) -> VmResult<()> {
        for name in declared {
            if !registered.contains(*name) {
                return Err(self.error(
                    RuntimeErrorKind::Module,
                    format!(
                        "native module `{}` does not register declared resource type `{name}`",
                        program.module_name()
                    ),
                    None,
                ));
            }
        }
        for name in registered {
            if !declared.contains(name.as_str()) {
                return Err(self.error(
                    RuntimeErrorKind::Module,
                    format!(
                        "native module `{}` registers resource type `{name}` without a matching source declaration",
                        program.module_name()
                    ),
                    None,
                ));
            }
        }
        Ok(())
    }

    /// Installs the host's builtins, which it registers under `slug.builtin`.
    /// The VM's own, such as `Error`, are installed when it is made. Neither
    /// comes from a module: `slug.builtin` is their contract, which only the
    /// compiler reads.
    pub(super) fn install_implicit_builtins(&mut self) {
        let Some(host) = &self.host else {
            return;
        };
        let mut globals = self.globals.borrow_mut();
        for (name, value) in host.builtin_globals() {
            globals.insert_if_absent(name, || value);
        }
    }

    pub(super) fn install_configuration_builtins(&mut self) {
        let mut globals = self.globals.borrow_mut();
        globals.insert("cfg".into(), Value::Builtin(Builtin::Cfg));
        globals.insert("int".into(), Value::Builtin(Builtin::Int));
        globals.insert("stacktrace".into(), Value::Builtin(Builtin::Stacktrace));
        globals.insert("describe".into(), Value::Builtin(Builtin::Describe));
        // `value as Type`: the value, whose check the call site makes.
        globals.insert("as".into(), Value::Builtin(Builtin::As));
        globals.insert(
            crate::INTERFACE_IMPORT.into(),
            Value::Builtin(Builtin::ImportInterface),
        );
        globals.insert(
            "Error".into(),
            Value::StructSchema(Rc::new(crate::StructSchema::error())),
        );
    }

    #[cfg(not(feature = "concurrency"))]
    pub(super) fn runtime_capability_error(&self, capability: &str) -> RuntimeError {
        self.error_at(
            RuntimeErrorKind::CapabilityUnavailable,
            format!("runtime capability `{capability}` is unavailable"),
        )
    }

    pub(super) fn validate_foreign_resource_arguments(
        &self,
        function: &NativeFunction,
        signature: &ForeignResourceSignature,
        arguments: &[Value],
        span: Option<&SourceSpan>,
    ) -> VmResult<()> {
        for (index, value) in arguments.iter().enumerate() {
            let Some(expected) = signature.parameter_identity(index) else {
                continue;
            };
            self.validate_foreign_resource_value(function, expected, value, "argument", span)?;
        }
        Ok(())
    }

    pub(super) fn validate_foreign_resource_result(
        &self,
        function: &NativeFunction,
        signature: &ForeignResourceSignature,
        value: &Value,
        span: Option<&SourceSpan>,
    ) -> VmResult<()> {
        if let Some((check, expected)) = signature.result_check() {
            // The part that fails, for a deep check that can say.
            let failed = match check {
                crate::bytecode::ForeignResultCheck::Kinds(kinds) => {
                    (!value.has_kind_in(*kinds)).then_some(None)
                }
                crate::bytecode::ForeignResultCheck::Deep(constraint) => {
                    let matches = super::operations::matches_type(constraint, value, &[]).map_err(
                        |(kind, message)| self.error(kind, message, self.owned_span(span)),
                    )?;
                    (!matches).then(|| super::operations::first_mismatch(constraint, value))
                }
            };
            if let Some(part) = failed {
                let part = part.map(|part| format!(": {part}")).unwrap_or_default();
                return Err(self.error(
                    RuntimeErrorKind::AnnotationMismatch,
                    format!(
                        "expected {expected}, got {}: the result of foreign `{}`{part}",
                        value.type_name(),
                        function.qualified_name()
                    ),
                    self.owned_span(span),
                ));
            }
        }
        let Some(expected) = signature.result_identity() else {
            return Ok(());
        };
        self.validate_foreign_resource_value(function, expected, value, "result", span)
    }

    pub(super) fn validate_foreign_resource_value(
        &self,
        function: &NativeFunction,
        expected: (Option<&str>, &str),
        value: &Value,
        position: &str,
        span: Option<&SourceSpan>,
    ) -> VmResult<()> {
        let expected_module = expected.0.unwrap_or_else(|| function.module_name());
        let Value::NativeResource(resource) = value else {
            return Err(self.error(
                RuntimeErrorKind::NativeContract,
                format!(
                    "native `{}` returned a non-resource {position} where `{}.{}` is declared",
                    function.qualified_name(),
                    expected_module,
                    expected.1
                ),
                self.owned_span(span),
            ));
        };
        if resource.has_type_in_scope(function.resource_scope_id(), expected_module, expected.1) {
            return Ok(());
        }
        Err(self.error(
            RuntimeErrorKind::NativeContract,
            format!(
                "native `{}` returned the wrong resource type for its {position}; expected `{}.{}`",
                function.qualified_name(),
                expected_module,
                expected.1
            ),
            self.owned_span(span),
        ))
    }
}
