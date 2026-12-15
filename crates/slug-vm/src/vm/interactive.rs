//! Interactive execution: a REPL host's environment of bindings, and the
//! executions and tasks it starts, runs until they stall, and commits or
//! cancels.

#[cfg(not(feature = "concurrency"))]
use super::HostExecution;
#[cfg(not(feature = "concurrency"))]
use super::Suspension;
#[cfg(feature = "concurrency")]
use super::TaskExecution;
#[cfg(feature = "concurrency")]
use super::calls::ClosureCallOptions;
#[cfg(not(feature = "concurrency"))]
use super::cleanup::Cleanup;
use super::error::RuntimeErrorKind;
#[cfg(not(feature = "concurrency"))]
use super::frames::Frame;
#[cfg(not(feature = "concurrency"))]
use super::progress::ProgressDriver;
#[cfg(feature = "concurrency")]
use super::scheduler::Nursery;
use super::{Vm, VmProgress, VmResult};
#[cfg(not(feature = "concurrency"))]
use crate::ModuleDeclaration;
use crate::platform::HashSet;
use crate::sync::Rc;
#[cfg(feature = "concurrency")]
use crate::value::Task;
#[cfg(not(feature = "concurrency"))]
use crate::value::WaitSet;
#[cfg(not(feature = "concurrency"))]
use crate::value::Waiter;
use crate::value::{Closure, GlobalEnvironment, binding_cell, global_environment, global_slots};
use crate::{Program, Value};
use alloc::string::String;
use alloc::vec::Vec;
#[cfg(feature = "concurrency")]
use core::cell::RefCell;
#[cfg(not(feature = "concurrency"))]
use core::mem;

/// Global bindings retained by one interactive session using a shared VM.
#[doc(hidden)]
pub struct InteractiveEnvironment {
    pub(super) globals: GlobalEnvironment,
    pub(super) host_globals: GlobalEnvironment,
    pub(super) local_bindings: HashSet<String>,
    pub(super) imported_globals: HashSet<String>,
}

/// Detached root-execution state for a slim interactive session.
#[cfg(not(feature = "concurrency"))]
#[doc(hidden)]
pub struct InteractiveExecution {
    pub(super) module_program: Option<crate::sync::Code<Program>>,
    pub(super) imported_globals: HashSet<String>,
    pub(super) module_metadata: Vec<ModuleDeclaration>,
    pub(super) stack: Vec<Value>,
    pub(super) frames: Vec<Frame>,
    pub(super) cleanup: Vec<Cleanup>,
    pub(super) progress: Rc<ProgressDriver>,
    pub(super) current_waiter: Option<Waiter>,
    pub(super) suspension: Option<Suspension>,
    pub(super) resume: Option<VmResult<Value>>,
    pub(super) wait_registration: Option<WaitSet>,
    pub(super) host_execution: Option<HostExecution>,
}

/// A scheduler-owned interactive submission running in the shared VM.
#[cfg(feature = "concurrency")]
#[derive(Clone)]
#[doc(hidden)]
pub struct InteractiveTask {
    pub(super) task: Rc<Task>,
    pub(super) nursery: Rc<Nursery>,
    pub(super) globals: GlobalEnvironment,
    pub(super) imported_globals: Rc<RefCell<HashSet<String>>>,
}

#[cfg(feature = "concurrency")]
impl InteractiveTask {
    #[doc(hidden)]
    #[must_use]
    pub fn outcome(&self) -> Option<VmResult<Value>> {
        self.task.outcome()
    }

    #[doc(hidden)]
    pub fn synchronize_environment(
        &self,
        environment: &mut InteractiveEnvironment,
        program: &Program,
    ) {
        let task_globals = self.globals.borrow();
        let mut session_globals = environment.globals.borrow_mut();
        for name in program.bindings() {
            if let Some(value) = task_globals.get(name) {
                // An overlay shares an existing mutable binding cell with its
                // session. Read its current value before synchronizing so a
                // redeclaration cannot store the binding wrapper in itself.
                let value = value.resolve().unwrap_or_else(|_| value.clone());
                let value =
                    Self::rebind_interactive_value(value, &self.globals, &environment.globals);
                let mutable = program
                    .declarations()
                    .iter()
                    .any(|declaration| declaration.mutable && declaration.bindings.contains(name));
                if mutable {
                    if !session_globals
                        .get(name)
                        .is_some_and(|binding| binding.replace_binding(value.clone()))
                    {
                        session_globals.insert(
                            name.clone(),
                            Value::Binding {
                                name: crate::sync::Code::new(crate::variables::BindingName::new(
                                    name.clone(),
                                    crate::variables::declared_kind(program, name),
                                )),
                                cell: binding_cell(value),
                            },
                        );
                    }
                } else {
                    session_globals.insert(name.clone(), value);
                }
            }
        }
        for name in self.imported_globals.borrow().iter() {
            if let Some(value) = task_globals.get(name) {
                session_globals.insert(name.clone(), value.clone());
            }
        }
        drop(session_globals);
        environment
            .imported_globals
            .clone_from(&self.imported_globals.borrow());
    }

    pub(super) fn rebind_interactive_value(
        value: Value,
        task_globals: &GlobalEnvironment,
        session_globals: &GlobalEnvironment,
    ) -> Value {
        match value {
            Value::Closure(closure)
                if crate::sync::Code::ptr_eq(&closure.globals, task_globals) =>
            {
                Value::Closure(crate::sync::Code::new(Closure {
                    chunk: closure.chunk,
                    captures: closure.captures.clone(),
                    program: closure.program.clone(),
                    globals: session_globals.clone(),
                    global_slots: Some(global_slots(&closure.program)),
                    #[cfg(feature = "concurrency")]
                    capture_sources: closure.capture_sources.clone(),
                    #[cfg(feature = "concurrency")]
                    domain: closure.domain,
                }))
            }
            Value::Overloads(values) => Value::Overloads(Rc::new(
                values
                    .iter()
                    .cloned()
                    .map(|value| {
                        Self::rebind_interactive_value(value, task_globals, session_globals)
                    })
                    .collect(),
            )),
            value => value,
        }
    }
}

impl Vm {
    #[doc(hidden)]
    #[must_use]
    pub fn interactive_environment(&self) -> InteractiveEnvironment {
        InteractiveEnvironment {
            globals: global_environment(),
            host_globals: self.globals.clone(),
            local_bindings: HashSet::new(),
            imported_globals: HashSet::new(),
        }
    }

    #[cfg(not(feature = "concurrency"))]
    #[doc(hidden)]
    pub fn start_named_interactive_execution(
        &mut self,
        program: &Program,
        entry: &str,
        environment: &mut InteractiveEnvironment,
    ) -> VmResult<InteractiveExecution> {
        Self::synchronize_host_interactive_environment(environment);
        let host_globals = mem::replace(&mut self.globals, environment.globals.clone());
        let host_imported = mem::replace(
            &mut self.imported_globals,
            mem::take(&mut environment.imported_globals),
        );
        if let Err(error) = self.start_named(program, entry) {
            environment
                .imported_globals
                .clone_from(&self.imported_globals);
            self.globals = host_globals;
            self.imported_globals = host_imported;
            return Err(error);
        }
        Ok(self.detach_interactive_execution(environment, host_globals, host_imported))
    }

    #[cfg(not(feature = "concurrency"))]
    #[doc(hidden)]
    pub fn run_interactive_execution_until_stalled(
        &mut self,
        execution: &mut InteractiveExecution,
        environment: &mut InteractiveEnvironment,
    ) -> VmProgress {
        let (host_globals, host_imported) =
            self.activate_interactive_execution(execution, environment);
        let progress = self.run_until_stalled();
        *execution = self.detach_interactive_execution(environment, host_globals, host_imported);
        progress
    }

    #[cfg(not(feature = "concurrency"))]
    #[doc(hidden)]
    pub fn cancel_interactive_execution(
        &mut self,
        execution: &mut InteractiveExecution,
        environment: &mut InteractiveEnvironment,
    ) {
        let (host_globals, host_imported) =
            self.activate_interactive_execution(execution, environment);
        let error = self.error(
            RuntimeErrorKind::InvalidCall,
            "interactive session was closed".into(),
            None,
        );
        if let Some(host_execution) = self.host_execution.take() {
            self.release_host_execution(host_execution, Some(&error));
        }
        *execution = self.detach_interactive_execution(environment, host_globals, host_imported);
    }

    #[cfg(not(feature = "concurrency"))]
    pub(super) fn activate_interactive_execution(
        &mut self,
        execution: &mut InteractiveExecution,
        environment: &mut InteractiveEnvironment,
    ) -> (GlobalEnvironment, HashSet<String>) {
        debug_assert!(self.host_execution.is_none());
        let host_globals = mem::replace(&mut self.globals, environment.globals.clone());
        let host_imported = mem::replace(
            &mut self.imported_globals,
            mem::take(&mut execution.imported_globals),
        );
        self.module_program = execution.module_program.take();
        self.module_metadata = mem::take(&mut execution.module_metadata);
        self.stack = mem::take(&mut execution.stack);
        self.frames = mem::take(&mut execution.frames);
        self.frames_changed();
        self.cleanup = mem::take(&mut execution.cleanup);
        self.progress = mem::replace(&mut execution.progress, Rc::new(ProgressDriver::new()));
        self.current_waiter = execution.current_waiter.take();
        self.suspension = execution.suspension.take();
        self.resume = execution.resume.take();
        self.wait_registration = execution.wait_registration.take();
        self.host_execution = execution.host_execution.take();
        (host_globals, host_imported)
    }

    #[cfg(not(feature = "concurrency"))]
    pub(super) fn detach_interactive_execution(
        &mut self,
        environment: &mut InteractiveEnvironment,
        host_globals: GlobalEnvironment,
        host_imported: HashSet<String>,
    ) -> InteractiveExecution {
        let execution_imported = mem::take(&mut self.imported_globals);
        environment.globals.clone_from(&self.globals);
        environment.imported_globals.clone_from(&execution_imported);
        self.globals = host_globals;
        self.imported_globals = host_imported;
        InteractiveExecution {
            module_program: self.module_program.take(),
            imported_globals: execution_imported,
            module_metadata: mem::take(&mut self.module_metadata),
            stack: mem::take(&mut self.stack),
            frames: {
                self.frames_changed();
                mem::take(&mut self.frames)
            },
            cleanup: mem::take(&mut self.cleanup),
            progress: mem::replace(&mut self.progress, Rc::new(ProgressDriver::new())),
            current_waiter: self.current_waiter.take(),
            suspension: self.suspension.take(),
            resume: self.resume.take(),
            wait_registration: self.wait_registration.take(),
            host_execution: self.host_execution.take(),
        }
    }

    #[cfg(feature = "concurrency")]
    #[doc(hidden)]
    pub fn start_named_interactive_task(
        &mut self,
        program: &Program,
        entry: &str,
        environment: &mut InteractiveEnvironment,
    ) -> VmResult<InteractiveTask> {
        self.reset_metrics();
        let task_environment = Self::interactive_overlay(environment);
        let nursery = Rc::new(Nursery::root(
            self.progress.clone(),
            #[cfg(feature = "metrics")]
            self.metrics.clone(),
        ));
        let installed = self.install_compat_named(program, entry)?;
        let program = installed.program;
        let entry = installed.entry;
        let closure = crate::sync::Code::new(Closure {
            chunk: entry,
            captures: Vec::new(),
            program: program.clone(),
            globals: task_environment.globals.clone(),
            global_slots: Some(global_slots(&program)),
            capture_sources: Vec::new(),
            domain: 0,
        });
        let imported_globals = Rc::new(RefCell::new(task_environment.imported_globals));
        let mut task_vm = self.module_closure_vm(
            program.clone(),
            closure,
            Vec::new(),
            None,
            None,
            ClosureCallOptions {
                direct_task_limit: None,
                direct_task_count: None,
                nursery: nursery.clone(),
            },
        )?;
        task_vm
            .imported_globals
            .clone_from(&imported_globals.borrow());
        let task = Rc::new(Task::pending(
            TaskExecution {
                vm: task_vm,
                settle_nursery: false,
                settling: None,
                interactive_imported_globals: Some(imported_globals.clone()),
                forked: false,
            },
            None,
            nursery.ready_queue(),
        ));
        nursery.start(task.clone());
        Ok(InteractiveTask {
            task,
            nursery,
            globals: task_environment.globals,
            imported_globals,
        })
    }

    #[cfg(feature = "concurrency")]
    #[doc(hidden)]
    pub fn cancel_interactive_task(&self, task: &InteractiveTask) {
        let error = self.error(
            RuntimeErrorKind::InvalidCall,
            "interactive session was closed".into(),
            None,
        );
        task.nursery.cancel_all(&error);
        task.nursery.clear();
    }

    #[cfg(feature = "concurrency")]
    #[doc(hidden)]
    pub fn release_interactive_task(task: &InteractiveTask) {
        task.nursery.clear();
    }

    #[cfg(feature = "concurrency")]
    #[doc(hidden)]
    pub fn run_interactive_task_until_stalled(&mut self, task: &InteractiveTask) -> VmProgress {
        loop {
            if let Some(result) = task.outcome() {
                let cancellation = self.error(
                    RuntimeErrorKind::Cancelled,
                    "sibling cancelled due to fail-fast".into(),
                    None,
                );
                if let Some(result) = task.nursery.settle_available(&result, &cancellation) {
                    return match result {
                        Ok(value) => VmProgress::Completed(value),
                        Err(error) => VmProgress::Failed(error),
                    };
                }
            }
            let ingress_progress = self.progress.make_available_progress();
            let task_progress = task.nursery.make_available_progress();
            let timer_progress = task.nursery.wake_due_timers();
            if !(ingress_progress || task_progress || timer_progress) {
                return VmProgress::Stalled;
            }
        }
    }

    pub(super) fn synchronize_host_interactive_environment(
        environment: &mut InteractiveEnvironment,
    ) {
        let host = environment.host_globals.borrow();
        let mut globals = environment.globals.borrow_mut();
        for (name, value) in host.iter() {
            if !environment.local_bindings.contains(name) {
                globals.insert(name.clone(), value.clone());
            }
        }
    }

    #[doc(hidden)]
    pub fn interactive_overlay(environment: &mut InteractiveEnvironment) -> InteractiveEnvironment {
        Self::synchronize_host_interactive_environment(environment);
        InteractiveEnvironment {
            globals: crate::sync::Code::new(crate::sync::SoloCell::new(
                environment.globals.borrow().clone(),
            )),
            host_globals: environment.host_globals.clone(),
            local_bindings: environment.local_bindings.clone(),
            imported_globals: environment.imported_globals.clone(),
        }
    }

    #[doc(hidden)]
    pub fn commit_interactive_bindings(
        environment: &mut InteractiveEnvironment,
        program: &Program,
    ) {
        environment
            .local_bindings
            .extend(program.bindings().iter().cloned());
    }

    #[cfg(not(feature = "concurrency"))]
    #[doc(hidden)]
    pub fn synchronize_interactive_submission(
        source: &InteractiveEnvironment,
        destination: &mut InteractiveEnvironment,
        program: &Program,
    ) {
        let source_globals = source.globals.borrow();
        let mut destination_globals = destination.globals.borrow_mut();
        for name in program.bindings() {
            if let Some(value) = source_globals.get(name) {
                // An overlay shares an existing mutable binding cell with its
                // session. Read its current value before synchronizing so a
                // redeclaration cannot store the binding wrapper in itself.
                let value = value.resolve().unwrap_or_else(|_| value.clone());
                let value = Self::rebind_slim_interactive_value(
                    value,
                    &source.globals,
                    &destination.globals,
                );
                let mutable = program
                    .declarations()
                    .iter()
                    .any(|declaration| declaration.mutable && declaration.bindings.contains(name));
                if mutable
                    && !destination_globals
                        .get(name)
                        .is_some_and(|binding| binding.replace_binding(value.clone()))
                {
                    destination_globals.insert(
                        name.clone(),
                        Value::Binding {
                            name: crate::sync::Code::new(crate::variables::BindingName::new(
                                name.clone(),
                                crate::variables::declared_kind(program, name),
                            )),
                            cell: binding_cell(value.clone()),
                        },
                    );
                } else if !mutable {
                    destination_globals.insert(name.clone(), value);
                }
            }
        }
        for name in &source.imported_globals {
            if let Some(value) = source_globals.get(name) {
                destination_globals.insert(name.clone(), value.clone());
            }
        }
        destination
            .imported_globals
            .clone_from(&source.imported_globals);
    }

    #[cfg(not(feature = "concurrency"))]
    pub(super) fn rebind_slim_interactive_value(
        value: Value,
        source: &GlobalEnvironment,
        destination: &GlobalEnvironment,
    ) -> Value {
        match value {
            Value::Closure(closure) if crate::sync::Code::ptr_eq(&closure.globals, source) => {
                Value::Closure(crate::sync::Code::new(Closure {
                    chunk: closure.chunk,
                    captures: closure.captures.clone(),
                    program: closure.program.clone(),
                    globals: destination.clone(),
                    global_slots: Some(global_slots(&closure.program)),
                }))
            }
            Value::Overloads(values) => Value::Overloads(Rc::new(
                values
                    .iter()
                    .cloned()
                    .map(|value| Self::rebind_slim_interactive_value(value, source, destination))
                    .collect(),
            )),
            value => value,
        }
    }
}
