use crate::sync::Rc;
use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
#[cfg(any(feature = "concurrency", feature = "metrics"))]
use core::cell::RefCell;
use core::{cmp, mem};

use crate::platform::HashSet;

#[cfg(feature = "concurrency")]
use core::cell::Cell;

use crate::bytecode::{
    BinaryOperator, CallArgumentsId, CaptureListId, DeferMode, EntrypointArguments, GlobalNameId,
    InterpolationId, ListSpreadId, MOVE_LOCAL, MOVE_LOCAL_OPERAND, PackedInstruction, PackedOpcode,
    SchemaFieldsId, SelectCasesId, SelectedCallId, StructFieldsId,
};
use crate::collections::{List, Map};
use crate::native::{NativeInvocation, NativeResourceRegistry, native_resource_registry};
#[cfg(feature = "concurrency")]
use crate::value::Task;
#[cfg(feature = "concurrency")]
use crate::value::TaskAdmission;
#[cfg(feature = "concurrency")]
use crate::value::WaitRegistration;
#[cfg(feature = "concurrency")]
use crate::value::binding_cell;
use crate::value::{
    Builtin, Closure, GlobalEnvironment, GlobalSlots, RootWaiter, UNRESOLVED_GLOBAL, WaitSet,
    Waiter, global_environment, global_slots, module_binding,
};
use crate::{
    CallArgumentKind, CallableIdentity, Capture, ForeignResourceSignature, MatchPatternId,
    ModuleDeclaration, NativeFunction, Program, SourceSpan, Value, VmHost,
};

mod calls;
mod cleanup;
mod error;
#[cfg(feature = "concurrency")]
mod fork;
mod frames;
mod installation;
#[cfg(feature = "native-hooks")]
mod native;
#[cfg(feature = "native-hooks")]
pub use native::NativeOperation;
#[cfg(feature = "native-hooks")]
pub use native::NativeReadSource;
mod foreign;
mod interactive;
#[cfg(all(feature = "threads", not(target_os = "none")))]
pub(crate) mod island;
mod metrics;
mod modules;
mod operations;
#[cfg(feature = "metrics")]
mod profile;
mod progress;
mod reads;
#[cfg(feature = "concurrency")]
mod scheduler;
mod select;
mod stack;
#[cfg(feature = "concurrency")]
pub(crate) mod timers;
mod updates;

pub use interactive::InteractiveEnvironment;
#[cfg(not(feature = "concurrency"))]
pub use interactive::InteractiveExecution;
#[cfg(feature = "concurrency")]
pub use interactive::InteractiveTask;
pub use metrics::VmLayoutMetrics;
#[cfg(feature = "metrics")]
pub use metrics::VmMetrics;

#[cfg(feature = "concurrency")]
use calls::ClosureCallOptions;
use calls::{CallableRuntimeSignature, ExpandedCallArguments, NamedArgument};
use cleanup::{Cleanup, Deferred};
use error::render_stacktrace;
pub use error::{
    CallFrame, ImportFailure, InitializationFailure, NativeErrorDetails, RuntimeError,
    RuntimeErrorKind,
};
#[cfg(feature = "concurrency")]
use frames::CallSpan;
use frames::{Frame, LocalSlot, ProvidedArguments};
pub use installation::InstalledProgram;
use operations::{
    add, add_num, bit_not, bitwise, construct_struct, copy_value, divide, divide_num, index_value,
    is_map_key, list_append, list_prepend, map_key_error, matches_pattern, modulo, modulo_num,
    multiply, multiply_num, negate, numbers, numeric_binary, shift, slice_value, subtract,
    subtract_num,
};

const MIN_I64_AS_F64: f64 = -9_223_372_036_854_775_808.0;
const EXCLUSIVE_MAX_I64_AS_F64: f64 = 9_223_372_036_854_775_808.0;
use progress::ProgressDriver;
#[cfg(feature = "concurrency")]
use scheduler::Nursery;

pub type VmResult<T> = Result<T, RuntimeError>;

/// The observable result of one host-driven VM progress turn.
#[derive(Clone, Debug)]
pub enum VmProgress {
    MadeProgress,
    Stalled,
    Completed(Value),
    Failed(RuntimeError),
}

struct HostExecution {
    root: RootWaiter,
    result: Option<VmResult<Value>>,
}

/// Whether `callee`'s parameters accept `arguments`, bound to them, by the
/// kinds their entry checks accept: an argument not `provided` takes its
/// default, which its entry check tests.
fn parameters_accept(callee: &Value, arguments: &[Value], provided: &[bool]) -> bool {
    let Value::Closure(closure) = callee else {
        return true;
    };
    let Some(chunk) = closure.program.chunk(closure.chunk) else {
        return true;
    };
    chunk
        .parameters
        .iter()
        .zip(arguments.iter().zip(provided))
        .all(|(parameter, (argument, provided))| {
            !provided
                || parameter.kinds.is_none_or(|kinds| match argument {
                    Value::Binding { .. } => argument
                        .resolve()
                        .is_ok_and(|argument| argument.has_kind_in(kinds)),
                    argument => argument.has_kind_in(kinds),
                })
        })
}

impl Vm {
    /// `==` as this task sees its operands: a module `var` inside either is
    /// read through the task's view, which in a fork is its snapshot, on
    /// every build.
    fn values_equal(&self, left: &Value, right: &Value) -> bool {
        left.equals_with(right, &|cell, name| self.seen_binding(cell, name))
    }

    /// The value of the module binding `cell`, `name`, as this task sees it.
    /// One a fork has no snapshot of reads as uninitialized.
    #[cfg_attr(not(feature = "concurrency"), allow(clippy::unused_self))]
    fn seen_binding(
        &self,
        cell: &crate::value::BindingCell,
        name: &crate::variables::BindingName,
    ) -> Value {
        #[cfg(feature = "concurrency")]
        return fork::seen_through(self.view.as_deref(), cell, name);
        #[cfg(not(feature = "concurrency"))]
        {
            let _ = name;
            cell.borrow().clone()
        }
    }
}

/// A task's view of the variables, by reference, or nothing on a build
/// without tasks.
#[cfg(feature = "concurrency")]
type ViewRef<'a> = Option<&'a fork::TaskView>;
#[cfg(not(feature = "concurrency"))]
type ViewRef<'a> = Option<&'a ()>;

/// `int(value)` of a float: toward zero, when the integer fits.
pub(super) fn float_to_int(value: f64) -> Option<i64> {
    #[allow(clippy::cast_possible_truncation)] // In range, as checked.
    (MIN_I64_AS_F64..EXCLUSIVE_MAX_I64_AS_F64)
        .contains(&value)
        .then_some(value as i64)
}

/// A module binding as the task whose view is `view` sees it, for a
/// comparison: a reader borrowing only the view, so it can be passed beside
/// the VM's stack.
fn read_binding(
    view: ViewRef<'_>,
    cell: &crate::value::BindingCell,
    name: &crate::variables::BindingName,
) -> Value {
    #[cfg(feature = "concurrency")]
    return fork::seen_through(view, cell, name);
    #[cfg(not(feature = "concurrency"))]
    {
        let _ = (view, name);
        cell.borrow().clone()
    }
}

/// Why `value` cannot cross between a fork and the rest of the program, if
/// it cannot.
#[cfg(feature = "concurrency")]
pub(crate) use fork::seen_binding;

#[cfg(feature = "concurrency")]
pub(crate) fn unsendable_reason(value: &Value) -> Option<String> {
    fork::unsendable(value, &crate::value::running_reader)
}

/// Reported when no task can make progress while one is still waiting.
const BLOCKED_TASK_MESSAGE: &str = "task remains blocked with no runnable work";

/// What a task's VM takes from the VM that starts it, or, for a fork's
/// island, from the worker it runs on.
#[cfg(feature = "concurrency")]
struct Inherited {
    host: Option<Rc<dyn VmHost>>,
    progress: Rc<ProgressDriver>,
    view: Option<Rc<fork::TaskView>>,
    domain: u32,
    #[cfg(all(feature = "threads", not(target_os = "none")))]
    cancel: Option<alloc::sync::Arc<island::IslandControl>>,
    #[cfg(all(feature = "threads", not(target_os = "none")))]
    attention: alloc::sync::Arc<island::Inbox>,
    variables: crate::ModuleVariables,
    native_resources: NativeResourceRegistry,
    #[cfg(feature = "metrics")]
    metrics: Rc<RefCell<VmMetrics>>,
    #[cfg(feature = "metrics")]
    profile: profile::Samples,
}

/// The independently owned interpreter state for a spawned task.
///
/// It currently runs to settlement, but keeping the VM intact makes future
/// blocking operations able to return it to the scheduler without rebuilding
/// frames, locals, or the operand stack.
#[cfg(feature = "concurrency")]
pub(crate) struct TaskExecution {
    vm: Vm,
    settle_nursery: bool,
    /// What a nursery's body returned, while it waits for its children.
    settling: Option<VmResult<Value>>,
    interactive_imported_globals: Option<Rc<RefCell<HashSet<String>>>>,
    /// A fork's task, whose result must be sendable.
    forked: bool,
}

#[cfg(feature = "concurrency")]
enum TaskRunOutcome {
    Settled(VmResult<Value>),
    Suspended(Box<TaskExecution>),
}

enum ExecutionOutcome {
    Settled(VmResult<Value>),
    Suspended,
}

/// What entering a frame's native code did.
#[cfg(feature = "native-hooks")]
enum NativeEntry {
    /// The frame stays interpreted.
    Declined,
    /// Native code left the frame to the interpreter.
    Exited,
    /// The function returned this value.
    Returned(Value),
}

/// A deferred action native code runs: whether it recovers an error, and
/// the depth of the frame whose cleanup it is.
#[cfg(feature = "native-hooks")]
#[derive(Clone, Copy)]
struct NativeCleanup {
    recovers: bool,
    owner_depth: usize,
}

/// What the dispatch loop does after an instruction. Jumps write the loop's
/// instruction pointer instead, and a settled execution leaves its value on
/// the stack, so the outcome carries no data and decodes with one compare.
enum InstructionOutcome {
    Continue,
    Settled,
}

#[derive(Clone)]
enum Suspension {
    Select {
        #[cfg(feature = "concurrency")]
        span: Option<SourceSpan>,
    },
    /// A fork's turn is over on a build that runs forks cooperatively: it
    /// waits in the ready queue, to resume where it stopped, so the tasks it
    /// would otherwise run in parallel with get to run.
    #[cfg(all(
        feature = "concurrency",
        not(all(feature = "threads", not(target_os = "none")))
    ))]
    Yield,
}

/// How many calls, returns, and `recur`s a fork runs on a cooperative build
/// before it yields to other tasks.
#[cfg(all(
    feature = "concurrency",
    not(all(feature = "threads", not(target_os = "none")))
))]
const FORK_TURN: u32 = 10_000;

#[cfg(feature = "concurrency")]
impl TaskExecution {
    /// Whether this is a fork's execution, which runs on an island.
    #[cfg(all(feature = "threads", not(target_os = "none")))]
    pub(crate) fn is_fork(&self) -> bool {
        self.forked
    }

    /// Whether this task suspended only because its fork's turn was over.
    #[cfg(all(
        feature = "concurrency",
        not(all(feature = "threads", not(target_os = "none")))
    ))]
    pub(crate) fn yielded(&self) -> bool {
        matches!(self.vm.suspension, Some(Suspension::Yield))
    }

    /// The fork domain this task's code runs in, or zero.
    #[cfg(all(
        feature = "concurrency",
        not(all(feature = "threads", not(target_os = "none")))
    ))]
    pub(crate) fn domain(&self) -> u32 {
        self.vm.domain
    }

    /// The error reporting that this suspended task can never resume, at the
    /// operation it is suspended in and with its own call frames.
    pub(crate) fn blocked_error(&self) -> RuntimeError {
        self.vm.suspended_error()
    }

    fn run(mut self) -> TaskRunOutcome {
        let result = if let Some(result) = self.settling.take() {
            // Woken because a child settled, with nothing to take.
            self.vm.resume = None;
            result
        } else {
            let outcome = self.vm.execute();
            self.sync_interactive_imports();
            match outcome {
                ExecutionOutcome::Suspended => return TaskRunOutcome::Suspended(Box::new(self)),
                ExecutionOutcome::Settled(result) => result,
            }
        };
        let result = if self.settle_nursery {
            let Some(result) = self.vm.settle_body(&result) else {
                self.settling = Some(result);
                return TaskRunOutcome::Suspended(Box::new(self));
            };
            result
        } else {
            result
        };
        let result = if self.forked {
            self.vm.sendable_outcome(result)
        } else {
            result
        };
        TaskRunOutcome::Settled(result)
    }

    fn sync_interactive_imports(&self) {
        if let Some(imported_globals) = &self.interactive_imported_globals {
            imported_globals
                .borrow_mut()
                .clone_from(&self.vm.imported_globals);
        }
    }

    pub(crate) fn set_current_task(&mut self, task: &Rc<Task>) {
        self.vm.current_waiter = Some(Waiter::task(task));
    }

    pub(crate) fn resume(&mut self, result: VmResult<Value>) {
        self.vm.resume = Some(result);
    }

    pub(crate) fn reject_closed_send(&mut self) {
        let span = match &self.vm.suspension {
            Some(Suspension::Select { span }) => span.clone(),
            _ => None,
        };
        self.vm.resume = Some(Err(self.vm.error(
            RuntimeErrorKind::InvalidCall,
            "send on a closed channel".into(),
            span,
        )));
    }

    pub(crate) fn take_wait_registration(&mut self) -> Option<WaitSet> {
        self.vm.wait_registration.take()
    }

    /// For a nursery body suspended to settle, the watch on its children.
    pub(crate) fn settling_watch(&self) -> Option<Rc<crate::value::NurseryWatch>> {
        self.settling.as_ref()?;
        self.vm.nursery.watch().cloned()
    }
}

/// A small, checked stack VM for compiler-produced Slug bytecode.
pub struct Vm {
    host: Option<Rc<dyn VmHost>>,
    module_program: Option<crate::sync::Code<Program>>,
    globals: GlobalEnvironment,
    imported_globals: HashSet<String>,
    module_metadata: Vec<ModuleDeclaration>,
    stack: Vec<Value>,
    frames: Vec<Frame>,
    local_slot_pool: Vec<Vec<LocalSlot>>,
    /// The arguments of an entry into native code, kept so that entering
    /// allocates nothing.
    #[cfg(feature = "native-hooks")]
    native_arguments: Vec<Value>,
    /// Native code entered at a call left a frame at its first
    /// instruction, which the interpreter runs rather than entering native
    /// code for it again.
    #[cfg(feature = "native-hooks")]
    native_resumed: bool,
    cleanup: Vec<Cleanup>,
    progress: Rc<ProgressDriver>,
    #[cfg(feature = "concurrency")]
    nursery: Rc<Nursery>,
    #[cfg(feature = "concurrency")]
    direct_task_limit: Option<usize>,
    #[cfg(feature = "concurrency")]
    direct_task_count: Option<Rc<Cell<usize>>>,
    /// What this VM's task sees of the module variables, when that is not
    /// simply their values: inside a fork, or with `task var`s of its own.
    /// A nursery body shares its task's view.
    #[cfg(feature = "concurrency")]
    view: Option<Rc<fork::TaskView>>,
    /// The domain of the fork this VM's task runs in, or zero: its view's,
    /// kept here so a call compares it with the callee's at no extra cost.
    #[cfg(feature = "concurrency")]
    domain: u32,
    /// On a fork's island, the flag its spawner sets to cancel it, read at
    /// every call, return, and `recur`, so a fork busy computing stops too.
    #[cfg(all(feature = "threads", not(target_os = "none")))]
    cancel: Option<alloc::sync::Arc<island::IslandControl>>,
    /// This thread's inbox, whose attention flag every call, return, and
    /// `recur` reads: to serve forks' host calls while this VM is busy, and
    /// to stop a cancelled fork.
    #[cfg(all(feature = "threads", not(target_os = "none")))]
    attention: alloc::sync::Arc<island::Inbox>,
    /// What is left of this fork's turn, on a build that runs forks
    /// cooperatively (see [`FORK_TURN`]).
    #[cfg(all(
        feature = "concurrency",
        not(all(feature = "threads", not(target_os = "none")))
    ))]
    fork_turn: u32,
    /// The module variables of every VM sharing this one's host.
    #[cfg(feature = "concurrency")]
    variables: crate::ModuleVariables,
    native_resources: NativeResourceRegistry,
    current_waiter: Option<Waiter>,
    suspension: Option<Suspension>,
    resume: Option<VmResult<Value>>,
    wait_registration: Option<WaitSet>,
    host_execution: Option<HostExecution>,
    /// Changes whenever the active frame may have changed or execution was
    /// suspended, so the dispatch loop knows to reload its cached code.
    frame_epoch: u32,
    shutdown: bool,
    #[cfg(feature = "metrics")]
    metrics: Rc<RefCell<VmMetrics>>,
    #[cfg(feature = "metrics")]
    profile: profile::Samples,
}

impl Default for Vm {
    fn default() -> Self {
        #[cfg(feature = "metrics")]
        let metrics = Rc::new(RefCell::new(VmMetrics::default()));
        let progress = Rc::new(ProgressDriver::new());
        Self {
            host: None,
            module_program: None,
            globals: global_environment(),
            imported_globals: HashSet::new(),
            module_metadata: Vec::new(),
            stack: Vec::new(),
            frames: Vec::new(),
            local_slot_pool: Vec::new(),
            #[cfg(feature = "native-hooks")]
            native_arguments: Vec::new(),
            #[cfg(feature = "native-hooks")]
            native_resumed: false,
            cleanup: Vec::new(),
            progress: progress.clone(),
            #[cfg(feature = "concurrency")]
            nursery: Rc::new(Nursery::root(
                progress,
                #[cfg(feature = "metrics")]
                metrics.clone(),
            )),
            #[cfg(feature = "concurrency")]
            direct_task_limit: None,
            #[cfg(feature = "concurrency")]
            direct_task_count: None,
            #[cfg(feature = "concurrency")]
            view: None,
            #[cfg(feature = "concurrency")]
            domain: 0,
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            cancel: None,
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            attention: island::Inbox::current(),
            #[cfg(all(
                feature = "concurrency",
                not(all(feature = "threads", not(target_os = "none")))
            ))]
            fork_turn: FORK_TURN,
            #[cfg(feature = "concurrency")]
            variables: crate::module_variables(),
            native_resources: native_resource_registry(),
            current_waiter: None,
            suspension: None,
            resume: None,
            wait_registration: None,
            host_execution: None,
            frame_epoch: 0,
            shutdown: false,
            #[cfg(feature = "metrics")]
            metrics,
            #[cfg(feature = "metrics")]
            profile: profile::Samples::default(),
        }
    }
}

impl Vm {
    #[must_use]
    pub fn new() -> Self {
        let mut vm = Self::default();
        vm.install_configuration_builtins();
        vm
    }

    /// Creates a VM using explicitly supplied host callbacks.
    ///
    /// This contract is intentionally unstable and exists only at the private
    /// frontend-to-runtime seam during the crate migration.
    #[must_use]
    pub fn with_host(host: Rc<dyn VmHost>) -> Self {
        let native_resources = host.native_resources();
        #[cfg(feature = "concurrency")]
        let variables = host.module_variables();
        let mut vm = Self {
            host: Some(host),
            native_resources,
            #[cfg(feature = "concurrency")]
            variables,
            ..Self::default()
        };
        vm.install_configuration_builtins();
        vm
    }

    #[doc(hidden)]
    #[must_use]
    pub fn has_module_loader(&self) -> bool {
        self.host.is_some()
    }

    /// Stops this VM and releases clutch-owned runtime state.
    ///
    /// Further execution attempts return a checked runtime error. Hosts sharing
    /// a module loader must shut down all dependent VMs before this call.
    pub fn shutdown(&mut self) {
        if self.shutdown {
            return;
        }
        self.shutdown = true;
        if let Some(execution) = self.host_execution.take() {
            let cancellation = self.error(
                RuntimeErrorKind::InvalidCall,
                "VM has shut down".into(),
                None,
            );
            self.release_host_execution(execution, Some(&cancellation));
        }
        self.native_resources.close_all();
        // Forks it cancelled report back, and what they let go of last is
        // destroyed here, before the host goes.
        #[cfg(all(feature = "threads", not(target_os = "none")))]
        self.progress.group().join_islands(&self.attention);
        if let Some(host) = &self.host {
            host.shutdown();
        }
    }

    #[doc(hidden)]
    pub fn with_module_bindings(host: &Rc<dyn VmHost>, names: &[String]) -> Self {
        let vm = Self::with_host(host.clone());
        vm.globals.borrow_mut().extend(host.builtin_globals());
        vm.globals.borrow_mut().extend(host.native_globals());
        for name in names {
            vm.globals
                .borrow_mut()
                .insert(name.clone(), module_binding(name.as_str()));
        }
        vm
    }

    #[doc(hidden)]
    pub fn run_module(&mut self, program: &InstalledProgram) -> VmResult<Value> {
        self.module_program = Some(program.program.clone());
        self.install_implicit_builtins();
        self.bind_foreign_declarations(&program.program)?;
        #[cfg(feature = "concurrency")]
        let _initializing = self.variables.initializing();
        let value = self.run_installed_execution(program)?;
        #[cfg(feature = "concurrency")]
        self.immortalize_code();
        Ok(value)
    }

    /// Executes top-level code and then the program module's validated `main`.
    ///
    /// Loaded modules use [`Self::run_module`], which intentionally does not
    /// invoke their `main` binding.
    ///
    /// # Errors
    ///
    /// Returns a Slug runtime error when top-level execution or the entrypoint
    /// call fails.
    pub fn run_program(&mut self, program: &Program) -> VmResult<Value> {
        let result = self.run_program_settled(program);
        self.after_forks(result)
    }

    fn run_program_settled(&mut self, program: &Program) -> VmResult<Value> {
        self.reset_metrics();
        let program = self.install_compat_named(program, "main")?;
        self.install_implicit_builtins();
        self.bind_foreign_declarations(&program.program)?;
        #[cfg(feature = "concurrency")]
        let initializing = self.variables.initializing();
        let top_level = self.run_installed_execution(&program)?;
        #[cfg(feature = "concurrency")]
        self.immortalize_code();
        #[cfg(feature = "concurrency")]
        drop(initializing);
        let Some(entrypoint_specification) = program.program.entrypoint() else {
            return Ok(top_level);
        };
        let identity = program
            .program
            .callable_identity(entrypoint_specification.callable_identity)
            .ok_or_else(|| {
                self.error(
                    RuntimeErrorKind::InvalidBytecode,
                    "program entrypoint references missing callable identity".into(),
                    None,
                )
            })?;
        let entrypoint = self
            .globals
            .borrow()
            .get("main")
            .ok_or_else(|| {
                self.error(
                    RuntimeErrorKind::InvalidBytecode,
                    "program entrypoint `main` does not exist".into(),
                    None,
                )
            })?
            .resolve()
            .map_err(|message| self.error(RuntimeErrorKind::Name, message, None))?;
        let entrypoint = self.entrypoint_callable(entrypoint, identity)?;
        let arguments = match entrypoint_specification.arguments {
            EntrypointArguments::None => Vec::new(),
            EntrypointArguments::List => vec![Value::list(
                self.configuration(None)?
                    .arguments()
                    .iter()
                    .map(|argument| Value::string(argument.as_str()))
                    .collect(),
            )],
            EntrypointArguments::Map => vec![self.configuration(None)?.argument_map()],
        };
        self.stack.clear();
        self.stack.push(entrypoint);
        self.stack.extend(arguments);
        let count = self.stack.len() - 1;
        self.call(&program.program, count, None)?;
        self.run_root_execution()
    }

    #[must_use]
    pub fn global(&self, name: &str) -> Option<Value> {
        self.globals.borrow().get(name).cloned()
    }

    /// Executes a zero-argument entry chunk.
    ///
    /// # Errors
    ///
    /// Returns a Slug runtime error when the entry is invalid or evaluation
    /// encounters invalid bytecode or a language-level runtime fault.
    pub fn run(&mut self, program: &Program, entry: usize) -> VmResult<Value> {
        self.reset_metrics();
        let program = self.install_compat(program, entry)?;
        let result = self.run_installed_execution(&program);
        self.after_forks(result)
    }

    /// Starts a zero-argument entry for host-driven execution. Call
    /// [`Self::poll`] or [`Self::run_until_stalled`] to drive it. Neither
    /// method waits for an operating-system event.
    ///
    /// # Errors
    ///
    /// Returns a checked error for invalid bytecode, an invalid entry, a shut
    /// down VM, or an already active host-driven execution.
    pub fn start(&mut self, program: &Program, entry: usize) -> VmResult<()> {
        self.reset_metrics();
        let program = self.install_compat(program, entry)?;
        self.start_installed_execution(&program)
    }

    /// Validates and takes ownership of bytecode for one zero-argument entry.
    ///
    /// The resulting value may be reused by any VM without cloning or
    /// revalidating the program. It retains no VM execution state.
    ///
    /// # Errors
    ///
    /// Returns a checked error when the entry is invalid or the program's
    /// private bytecode is malformed.
    pub fn install(&mut self, mut program: Program, entry: usize) -> VmResult<InstalledProgram> {
        #[cfg(feature = "metrics")]
        let verification_started = self.progress.now();
        program
            .validate(entry)
            .map_err(|message| self.error(RuntimeErrorKind::InvalidBytecode, message, None))?;
        if program.contains_non_finite_number() {
            return Err(self.error(
                RuntimeErrorKind::InvalidBytecode,
                "bytecode contains a non-finite number".into(),
                None,
            ));
        }
        #[cfg(feature = "metrics")]
        {
            let mut metrics = self.metrics.borrow_mut();
            metrics.program_validations += 1;
            metrics.verification_time += self
                .progress
                .now()
                .saturating_duration_since(verification_started);
        }
        program.share_string_constants();
        #[cfg(feature = "concurrency")]
        self.register_module_variables(&program);
        Ok(InstalledProgram {
            program: crate::sync::Code::new(program),
            entry,
        })
    }

    /// Validates and takes ownership of bytecode selected by its chunk name.
    ///
    /// # Errors
    ///
    /// Returns a checked name or bytecode error when the requested entry cannot
    /// be installed.
    pub fn install_named(&mut self, program: Program, entry: &str) -> VmResult<InstalledProgram> {
        let index = program.find_chunk(entry).ok_or_else(|| {
            self.error(
                RuntimeErrorKind::Name,
                format!("unknown entry `{entry}`"),
                None,
            )
        })?;
        self.install(program, index)
    }

    /// Executes an immutable program previously installed by a VM.
    ///
    /// # Errors
    ///
    /// Returns a Slug runtime error when the entry is invalid or evaluation
    /// encounters invalid bytecode or a language-level runtime fault.
    pub fn run_installed(&mut self, program: &InstalledProgram) -> VmResult<Value> {
        self.reset_metrics();
        let result = self.run_installed_execution(program);
        self.after_forks(result)
    }

    /// Starts an already installed entry for host-driven execution.
    ///
    /// # Errors
    ///
    /// Returns a checked error for invalid bytecode, an invalid entry, a shut
    /// down VM, or an already active host-driven execution.
    pub fn start_installed(&mut self, program: &InstalledProgram) -> VmResult<()> {
        self.reset_metrics();
        self.start_installed_execution(program)
    }

    fn run_installed_execution(&mut self, program: &InstalledProgram) -> VmResult<Value> {
        self.start_installed_execution(program)?;
        self.blocking_run_until_settled()
    }

    fn start_installed_execution(&mut self, installed: &InstalledProgram) -> VmResult<()> {
        if self.host_execution.is_some() {
            return Err(self.error(
                RuntimeErrorKind::InvalidCall,
                "VM already has a host-driven execution".into(),
                None,
            ));
        }
        if self.shutdown {
            return Err(self.error(
                RuntimeErrorKind::InvalidCall,
                "VM has shut down".into(),
                None,
            ));
        }
        let program = &installed.program;
        self.module_program = Some(program.clone());
        let chunk = program.chunk(installed.entry).ok_or_else(|| {
            self.error(
                RuntimeErrorKind::InvalidBytecode,
                format!("entry chunk {} does not exist", installed.entry),
                None,
            )
        })?;
        if chunk.arity != 0 {
            return Err(self.error(
                RuntimeErrorKind::Arity,
                format!(
                    "entry function `{}` expects {} arguments",
                    chunk.name, chunk.arity
                ),
                None,
            ));
        }
        if chunk.locals < chunk.arity {
            return Err(self.error(
                RuntimeErrorKind::InvalidBytecode,
                format!(
                    "entry function `{}` has {} local slots for {} parameters",
                    chunk.name, chunk.locals, chunk.arity
                ),
                None,
            ));
        }
        self.stack.clear();
        self.frames.clear();
        self.frames_changed();
        self.cleanup.clear();
        #[cfg(feature = "concurrency")]
        self.nursery.clear();
        self.progress.clear();
        self.module_metadata = program.declarations().to_vec();
        let (locals, reused) = self.take_frame_locals(Vec::new(), chunk.locals);
        self.record_frame_locals(locals.capacity(), 0, reused);
        #[cfg(feature = "metrics")]
        self.record_frame(chunk.locals);
        self.push_frame(Frame {
            closure: crate::sync::Code::new(Closure {
                chunk: installed.entry,
                captures: Vec::new(),
                program: program.clone(),
                globals: self.globals.clone(),
                global_slots: None,
                #[cfg(feature = "concurrency")]
                capture_sources: Vec::new(),
                #[cfg(feature = "concurrency")]
                domain: 0,
            }),
            call_span: None,
            ip: 0,
            stack_base: 0,
            locals,
            provided: self.frame_provided(Some(vec![false; chunk.arity])),
            scope_depth: 1,
            scopes: Vec::new(),
            cleanup_action: false,
            cleanup_recovers: false,
            cleanup_owner_depth: None,
        });
        let root = RootWaiter::new();
        self.current_waiter = Some(Waiter::root(root.clone()));
        self.host_execution = Some(HostExecution { root, result: None });
        Ok(())
    }

    /// Executes a zero-argument chunk selected by name.
    ///
    /// # Errors
    ///
    /// Returns a Slug runtime error when the entry is absent or evaluation
    /// encounters invalid bytecode or a language-level runtime fault.
    pub fn run_named(&mut self, program: &Program, entry: &str) -> VmResult<Value> {
        self.reset_metrics();
        let program = self.install_compat_named(program, entry)?;
        let result = self.run_installed_execution(&program);
        self.after_forks(result)
    }

    /// Starts an entry selected by name for host-driven execution.
    ///
    /// # Errors
    ///
    /// Returns a checked error when the named entry is absent or cannot be
    /// started for host-driven execution.
    pub fn start_named(&mut self, program: &Program, entry: &str) -> VmResult<()> {
        self.reset_metrics();
        let program = self.install_compat_named(program, entry)?;
        self.start_installed_execution(&program)
    }

    /// Executes an entry selected by name from an installed program.
    ///
    /// # Errors
    ///
    /// Returns a Slug runtime error when the entry is absent or evaluation
    /// encounters invalid bytecode or a language-level runtime fault.
    pub fn run_named_installed(&mut self, program: &InstalledProgram) -> VmResult<Value> {
        self.reset_metrics();
        let result = self.run_installed_execution(program);
        self.after_forks(result)
    }

    /// Gives the VM the host's monotonic clock, in microseconds, which
    /// timers (`select { after }`) read: a freestanding build has no clock
    /// of its own, and until a host sets one, time stands still. The tasks
    /// the VM starts share it.
    #[cfg(target_os = "none")]
    pub fn set_clock(&mut self, clock: fn() -> u64) {
        self.progress.set_clock(clock);
    }

    /// How long a host may wait before polling again for a timer: zero when
    /// one is due, and `None` with no timer pending, when only native input
    /// can make progress after [`Self::poll`] stalls.
    #[cfg(feature = "concurrency")]
    #[must_use]
    pub fn next_timer_in(&self) -> Option<core::time::Duration> {
        self.nursery.next_timer_in()
    }

    /// Performs one host-driven progress round. This method never waits for
    /// external input and never re-enters Slug from a producer callback.
    #[must_use]
    pub fn poll(&mut self) -> VmProgress {
        if self.shutdown {
            return VmProgress::Failed(self.error(
                RuntimeErrorKind::InvalidCall,
                "VM has shut down".into(),
                None,
            ));
        }
        let Some(mut execution) = self.host_execution.take() else {
            #[cfg(feature = "concurrency")]
            {
                return if self.nursery.make_available_progress() {
                    VmProgress::MadeProgress
                } else {
                    VmProgress::Stalled
                };
            }
            #[cfg(not(feature = "concurrency"))]
            return VmProgress::Stalled;
        };
        let mut made_progress = false;

        if execution.result.is_none() {
            if let Some(result) = execution.root.take_resume() {
                if let Some(wait_registration) = self.wait_registration.take() {
                    wait_registration.remove_for_waiter(&Waiter::root(execution.root.clone()));
                }
                self.resume = Some(result);
                made_progress = true;
            }
            match self.execute() {
                ExecutionOutcome::Settled(result) => {
                    execution.result = Some(result);
                    made_progress = true;
                }
                ExecutionOutcome::Suspended => {}
            }
        }

        #[cfg(feature = "concurrency")]
        let settled = execution
            .result
            .as_ref()
            .and_then(|result| self.settle_tasks_available(result));
        #[cfg(not(feature = "concurrency"))]
        let settled = execution.result.clone();
        if let Some(result) = settled {
            self.release_host_execution(execution, None);
            return match result {
                Ok(value) => VmProgress::Completed(value),
                Err(error) => VmProgress::Failed(error),
            };
        }

        let scheduler_progress = {
            #[cfg(feature = "concurrency")]
            {
                self.nursery.make_available_progress()
            }
            #[cfg(not(feature = "concurrency"))]
            {
                false
            }
        };
        if self.progress.make_available_progress() || scheduler_progress {
            made_progress = true;
        }
        self.host_execution = Some(execution);
        if made_progress {
            VmProgress::MadeProgress
        } else {
            VmProgress::Stalled
        }
    }

    /// Drives all immediately available VM work to a local fixed point. It
    /// does not perform an operating-system wait.
    #[must_use]
    pub fn run_until_stalled(&mut self) -> VmProgress {
        loop {
            match self.poll() {
                VmProgress::MadeProgress => {}
                result => return result,
            }
        }
    }

    /// Convenience adapter for command-line and simple embedding hosts. The
    /// core progress API remains non-blocking; this method alone waits for
    /// native wake notifications or scheduled timers.
    ///
    /// # Errors
    ///
    /// Returns the execution error, or a checked blocked-task error when no
    /// runnable work or future progress source remains.
    pub fn blocking_run(&mut self) -> VmResult<Value> {
        let result = self.blocking_run_until_settled();
        self.after_forks(result)
    }

    /// `result`, once every fork of this program has reported back:
    /// those a failure cancelled may still be stopping, and what they let go
    /// of last is destroyed on this thread. Only a whole program's run
    /// waits so; a module initializing during one must not wait for its
    /// forks, which may be waiting for it.
    #[cfg_attr(
        not(all(feature = "threads", not(target_os = "none"))),
        allow(clippy::unused_self)
    )]
    fn after_forks(&self, result: VmResult<Value>) -> VmResult<Value> {
        #[cfg(all(feature = "threads", not(target_os = "none")))]
        self.progress.group().join_islands(&self.attention);
        result
    }

    fn blocking_run_until_settled(&mut self) -> VmResult<Value> {
        loop {
            match self.run_until_stalled() {
                VmProgress::Completed(value) => return Ok(value),
                VmProgress::Failed(error) => return Err(error),
                VmProgress::MadeProgress => unreachable!("run_until_stalled exhausts progress"),
                VmProgress::Stalled
                    if {
                        #[cfg(feature = "concurrency")]
                        {
                            self.nursery.wait_for_progress()
                        }
                        #[cfg(not(feature = "concurrency"))]
                        {
                            self.progress.wait_for_progress()
                        }
                    } => {}
                VmProgress::Stalled => {
                    let result = self
                        .host_execution
                        .as_ref()
                        .and_then(|execution| execution.result.as_ref())
                        .and_then(|result| result.as_ref().err())
                        .cloned()
                        .unwrap_or_else(|| self.blocked_error());
                    if let Some(execution) = self.host_execution.take() {
                        self.release_host_execution(execution, Some(&result));
                    }
                    return Err(result);
                }
            }
        }
    }

    /// Discards the local state for one host-driven invocation. Callers retain
    /// the terminal result separately so this routine can serve successful,
    /// failed, blocked, and lifecycle-cancelled executions alike.
    fn release_host_execution(
        &mut self,
        execution: HostExecution,
        cancellation: Option<&RuntimeError>,
    ) {
        #[cfg(not(feature = "concurrency"))]
        let _ = cancellation;
        if let Some(wait_registration) = self.wait_registration.take() {
            wait_registration.remove_for_waiter(&Waiter::root(execution.root));
        }
        self.suspension = None;
        self.resume = None;
        self.current_waiter = None;
        self.stack.clear();
        self.frames.clear();
        self.frames_changed();
        self.cleanup.clear();
        self.progress.clear();
        #[cfg(feature = "concurrency")]
        if let Some(error) = cancellation {
            self.nursery.cancel_all(error);
            self.nursery.clear();
        }
    }

    #[cfg_attr(not(feature = "metrics"), allow(clippy::unused_self))]
    fn install_compat(&mut self, program: &Program, entry: usize) -> VmResult<InstalledProgram> {
        #[cfg(feature = "metrics")]
        {
            let mut metrics = self.metrics.borrow_mut();
            metrics.program_clones += 1;
            metrics.program_clone_bytes += program.layout_metrics().instruction_bytes;
        }
        self.install(program.clone(), entry)
    }

    fn install_compat_named(
        &mut self,
        program: &Program,
        entry: &str,
    ) -> VmResult<InstalledProgram> {
        #[cfg(feature = "metrics")]
        {
            let mut metrics = self.metrics.borrow_mut();
            metrics.program_clones += 1;
            metrics.program_clone_bytes += program.layout_metrics().instruction_bytes;
        }
        self.install_named(program.clone(), entry)
    }

    #[allow(clippy::too_many_lines)]
    fn execute(&mut self) -> ExecutionOutcome {
        // Reads of module bindings that no VM makes see this task's view.
        #[cfg(all(feature = "concurrency", not(target_os = "none")))]
        let _view = fork::enter_view(self.view.as_ref());
        // A yielded fork carries on where it stopped, with no value to take.
        #[cfg(all(
            feature = "concurrency",
            not(all(feature = "threads", not(target_os = "none")))
        ))]
        if matches!(self.suspension, Some(Suspension::Yield)) {
            self.suspension = None;
        }
        if let Some(result) = self.resume.take() {
            self.suspension = None;
            match result {
                Ok(value) => {
                    if let Some(slot) = self.stack.last_mut() {
                        *slot = value;
                    }
                }
                Err(error) => {
                    self.begin_error(error);
                    match self.drive_cleanup() {
                        Ok(Some(value)) => return ExecutionOutcome::Settled(Ok(value)),
                        Ok(None) => {}
                        Err(error) => return ExecutionOutcome::Settled(Err(error)),
                    }
                }
            }
        }
        loop {
            match self.execute_raw() {
                Ok(ExecutionOutcome::Settled(result)) => return ExecutionOutcome::Settled(result),
                Ok(ExecutionOutcome::Suspended) => return ExecutionOutcome::Suspended,
                Err(error) if self.frames.is_empty() => {
                    return ExecutionOutcome::Settled(Err(error));
                }
                Err(error) => {
                    self.begin_error(error);
                    match self.drive_cleanup() {
                        Ok(Some(value)) => return ExecutionOutcome::Settled(Ok(value)),
                        Ok(None) => {}
                        Err(error) => return ExecutionOutcome::Settled(Err(error)),
                    }
                }
            }
        }
    }

    fn run_root_execution(&mut self) -> VmResult<Value> {
        let root = RootWaiter::new();
        self.current_waiter = Some(Waiter::root(root.clone()));
        loop {
            match self.execute() {
                ExecutionOutcome::Settled(result) => {
                    #[cfg(feature = "concurrency")]
                    return self.settle_tasks(&result);
                    #[cfg(not(feature = "concurrency"))]
                    return result;
                }
                ExecutionOutcome::Suspended => loop {
                    if let Some(result) = root.take_resume() {
                        if let Some(wait_registration) = self.wait_registration.take() {
                            wait_registration.remove_for_waiter(&Waiter::root(root.clone()));
                        }
                        self.resume = Some(result);
                        break;
                    }
                    if !self.make_progress() {
                        if let Some(wait_registration) = self.wait_registration.take() {
                            wait_registration.remove_for_waiter(&Waiter::root(root.clone()));
                        }
                        // The root itself is waiting, at its own position.
                        let blocked = self.blocked_error();
                        #[cfg(feature = "concurrency")]
                        return self.settle_tasks(&Err(blocked));
                        #[cfg(not(feature = "concurrency"))]
                        return Err(blocked);
                    }
                },
            }
        }
    }

    fn execute_raw(&mut self) -> VmResult<ExecutionOutcome> {
        let mut program: Option<crate::sync::Code<Program>> = None;
        // Set after native code exits: the frame it left may be at its first
        // instruction, which must now be interpreted.
        #[cfg(feature = "native-hooks")]
        let mut interpret_entry = false;
        loop {
            if self.suspension.is_some() {
                return Ok(ExecutionOutcome::Suspended);
            }
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            self.check_attention()?;
            #[cfg(all(
                feature = "concurrency",
                not(all(feature = "threads", not(target_os = "none")))
            ))]
            if self.fork_turn_over() {
                self.suspension = Some(Suspension::Yield);
                return Ok(ExecutionOutcome::Suspended);
            }
            // Calls, returns, and suspension change the active frame rarely
            // relative to instructions, so the active code is looked up only
            // when `frame_epoch` says it may have changed.
            let epoch = self.frame_epoch;
            // Most calls and returns stay within one program, so keep its
            // reference rather than cloning it again.
            match (&program, self.frames.last()) {
                (Some(current), Some(frame))
                    if crate::sync::Code::ptr_eq(current, frame.program()) => {}
                _ => program = Some(self.active_program()?),
            }
            let program = program.as_ref().expect("active program was loaded");
            let chunk = self.current_chunk(program)?;
            // The instruction pointer stays in a local, so fetching the next
            // instruction does not reload it through the frame. The frame's
            // copy is kept current for calls and errors, and jumps write the
            // local instead.
            let code = chunk.code.as_slice();
            let mut ip = self.frames.last().expect("active frame was checked").ip;
            // A frame at its first instruction has just been entered: count
            // it for the native tier, and run its native code if it has
            // some. `recur` counts its own entries.
            #[cfg(feature = "native-hooks")]
            if ip == 0
                && !core::mem::take(&mut interpret_entry)
                && !core::mem::take(&mut self.native_resumed)
            {
                let index = self
                    .frames
                    .last()
                    .expect("active frame was checked")
                    .closure
                    .chunk;
                if let Some(native) = chunk.native.tick(program, index) {
                    let entry = self.enter_native(native)?;
                    chunk
                        .native
                        .record_entry(!matches!(entry, NativeEntry::Returned(_)));
                    match entry {
                        NativeEntry::Declined => {}
                        NativeEntry::Exited => {
                            // The active frame may be a new one, of another
                            // chunk: look it up again.
                            interpret_entry = true;
                            continue;
                        }
                        NativeEntry::Returned(value) => {
                            // As `Return` does.
                            if let Err(value) = self.return_without_cleanup(value)
                                && let Some(value) = self.begin_return(value)?
                            {
                                self.stack.push(value);
                                let value = self.pop_unresolved()?;
                                return Ok(ExecutionOutcome::Settled(Ok(value)));
                            }
                            continue;
                        }
                    }
                }
            }
            loop {
                let Some(instruction) = code.get(ip) else {
                    return Err(self.missing_return(&chunk.name));
                };
                ip += 1;
                self.frames.last_mut().expect("active frame was checked").ip = ip;
                #[cfg(feature = "metrics")]
                {
                    let executed = {
                        let mut metrics = self.metrics.borrow_mut();
                        metrics.instructions_executed += 1;
                        metrics.instructions_executed
                    };
                    if executed % profile::PERIOD == 0 {
                        self.sample_stack();
                    }
                }
                if let InstructionOutcome::Settled =
                    self.execute_instruction(program, chunk, instruction, &mut ip)?
                {
                    let value = self.pop_unresolved()?;
                    return Ok(ExecutionOutcome::Settled(Ok(value)));
                }
                if self.frame_epoch != epoch {
                    break;
                }
            }
        }
    }

    /// Counts a `recur`, which re-enters its chunk, for the native tier.
    /// Once the chunk has native code, the dispatch loop is sent back to its
    /// frame check, which enters it.
    #[cfg(feature = "native-hooks")]
    #[inline]
    /// Counts a `recur` for the native tier; whether its code is ready, so
    /// that the frame re-enters at its first instruction to run it.
    fn count_recur(&mut self, chunk: &crate::bytecode::CompiledChunk) -> bool {
        let Some(frame) = self.frames.last_mut() else {
            return false;
        };
        if chunk
            .native
            .tick(&frame.closure.program, frame.closure.chunk)
            .is_some()
        {
            frame.ip = 0;
            self.frames_changed();
            return true;
        }
        false
    }

    #[cold]
    #[inline(never)]
    fn missing_return(&self, name: &str) -> RuntimeError {
        self.error(
            RuntimeErrorKind::InvalidBytecode,
            format!("function `{name}` ended without Return"),
            None,
        )
    }

    /// Executes one installed instruction. Every opcode is matched here once;
    /// operations too large or rare to share the hot loop's code layout live
    /// in `#[inline(never)]` helpers, and the rarest are also `#[cold]`.
    #[allow(clippy::too_many_lines)]
    #[inline]
    fn execute_instruction(
        &mut self,
        program: &Program,
        chunk: &crate::bytecode::CompiledChunk,
        instruction: &PackedInstruction,
        ip: &mut usize,
    ) -> VmResult<InstructionOutcome> {
        let operand = instruction.a as usize;
        match instruction.opcode {
            PackedOpcode::Constant => {
                let value = match chunk.constants.get(operand) {
                    Some(crate::Constant::Value(value)) => value.clone(),
                    Some(crate::Constant::Function(function)) => {
                        Value::Closure(crate::sync::Code::new(Closure {
                            chunk: *function,
                            captures: Vec::new(),
                            program: self.active_program()?,
                            globals: self.globals.clone(),
                            global_slots: Some(self.shared_global_slots(program)),
                            #[cfg(feature = "concurrency")]
                            capture_sources: Vec::new(),
                            #[cfg(feature = "concurrency")]
                            domain: self.domain(),
                        }))
                    }
                    None => {
                        return Err(self.error_at(
                            RuntimeErrorKind::InvalidBytecode,
                            format!("constant {operand} does not exist"),
                        ));
                    }
                };
                self.stack.push(value);
            }
            PackedOpcode::Interpolate => {
                self.interpolate(program, InterpolationId::new(instruction.a))?;
            }
            PackedOpcode::Nil => self.stack.push(Value::Nil),
            PackedOpcode::True => self.stack.push(Value::Bool(true)),
            PackedOpcode::False => self.stack.push(Value::Bool(false)),
            PackedOpcode::Pop => {
                self.pop()?;
            }
            PackedOpcode::Duplicate => self.stack.push(self.peek()?.clone()),
            // A direct local is read here rather than through a `VmResult`,
            // which the push otherwise stages through memory. Captured and
            // missing locals take the helpers.
            PackedOpcode::GetLocal if instruction.b == MOVE_LOCAL => {
                let value = match self
                    .frames
                    .last_mut()
                    .and_then(|frame| frame.locals.get_mut(operand))
                {
                    Some(LocalSlot::Direct(value)) => core::mem::replace(value, Value::Nil),
                    _ => self.take_local(operand)?,
                };
                self.stack.push(value);
            }
            PackedOpcode::GetLocal => {
                let value = match self
                    .frames
                    .last()
                    .and_then(|frame| frame.locals.get(operand))
                {
                    Some(LocalSlot::Direct(value)) => value.clone(),
                    _ => self.local_value(operand)?,
                };
                self.stack.push(value);
            }
            PackedOpcode::SetLocal => {
                let value = self.pop()?;
                self.set_local(operand, value)?;
            }
            PackedOpcode::GetCapture => {
                let value = self
                    .frames
                    .last()
                    .and_then(|frame| frame.closure.captures.get(operand))
                    .map(|cell| cell.borrow().clone())
                    .ok_or_else(|| {
                        self.error_at(
                            RuntimeErrorKind::InvalidBytecode,
                            format!("capture {operand} does not exist"),
                        )
                    })?;
                self.stack.push(value);
            }
            PackedOpcode::SetCapture => {
                let value = self.pop()?;
                let capture = self
                    .frames
                    .last()
                    .and_then(|frame| frame.closure.captures.get(operand))
                    .ok_or_else(|| {
                        self.error_at(
                            RuntimeErrorKind::InvalidBytecode,
                            format!("capture {operand} does not exist"),
                        )
                    })?;
                #[cfg(feature = "concurrency")]
                if let Some(fork) = self.view.as_ref().and_then(|view| view.fork.as_ref())
                    && fork.is_frozen(capture)
                {
                    return Err(self.error_at(
                        RuntimeErrorKind::Fork,
                        format!(
                            "a fork cannot change a variable it captured from outside it: the fork{} sees a snapshot of it, so the change would never reach the code that declared it; return the value from the fork instead",
                            fork.location()
                        ),
                    ));
                }
                *capture.borrow_mut() = value;
            }
            PackedOpcode::GetGlobal => {
                let value = self.global_value(program, GlobalNameId::new(instruction.a))?;
                self.stack.push(value);
            }
            PackedOpcode::NotImplemented => {
                return Err(
                    self.error_at(RuntimeErrorKind::NotImplemented, "not implemented".into())
                );
            }
            PackedOpcode::DefineGlobal => {
                self.define_global(program, GlobalNameId::new(instruction.a))?;
            }
            PackedOpcode::CombineOverloads => self.combine_overloads()?,
            PackedOpcode::DefineMapGlobals => self.define_map_globals()?,
            PackedOpcode::RecordModuleTag => {
                self.record_module_tag(operand, instruction.b as usize, instruction.c as usize)?;
            }
            PackedOpcode::SetGlobal => {
                self.set_global(program, GlobalNameId::new(instruction.a))?;
            }
            PackedOpcode::MakeClosure => {
                self.make_closure(program, operand, CaptureListId::new(instruction.b))?;
            }
            PackedOpcode::List => {
                let values = self.pop_values(operand)?;
                #[cfg(feature = "metrics")]
                self.record_collection_construction(values.len());
                self.stack.push(Value::List(List::from_values(values)));
            }
            PackedOpcode::ListSpread => {
                let spreads = program
                    .list_spread(ListSpreadId::new(instruction.a))
                    .ok_or_else(|| {
                        self.error_at(
                            RuntimeErrorKind::InvalidBytecode,
                            "list spread metadata does not exist".into(),
                        )
                    })?;
                self.list_spread(spreads)?;
            }
            PackedOpcode::Map => self.construct_map(operand)?,
            PackedOpcode::StructSchema => {
                self.struct_schema(program, SchemaFieldsId::new(instruction.a))?;
            }
            PackedOpcode::Struct => {
                self.construct_struct(program, StructFieldsId::new(instruction.a))?;
            }
            PackedOpcode::StructCopy => {
                self.copy_struct(program, StructFieldsId::new(instruction.a))?;
            }
            PackedOpcode::UpdateGlobal
            | PackedOpcode::CopyGlobal
            | PackedOpcode::CopyGlobalUpdate
            | PackedOpcode::UpdateCapture => self.fused_update(program, instruction)?,
            PackedOpcode::GetIndexConstant => {
                self.get_index_constant(program, operand)?;
            }
            PackedOpcode::ReadIndex | PackedOpcode::ReadIndexConstant => {
                self.read_index(program, instruction)?;
            }
            PackedOpcode::GetIndex => {
                let (collection, index) = self.pop_pair()?;
                self.stack.push(
                    index_value(
                        &collection,
                        &index,
                        #[cfg(feature = "metrics")]
                        &self.metrics,
                    )
                    .map_err(|(kind, message)| self.error_at(kind, message))?,
                );
            }
            PackedOpcode::GetSlice => {
                self.get_slice(instruction.a != 0, instruction.b != 0, instruction.c != 0)?;
            }
            // Two numbers compute in place; anything else takes the owned arm below.
            PackedOpcode::Add if self.numeric_in_place(BinaryOperator::Add) => {}
            PackedOpcode::AddNum if self.numeric_in_place(BinaryOperator::AddNum) => {}
            PackedOpcode::Subtract if self.numeric_in_place(BinaryOperator::Subtract) => {}
            PackedOpcode::SubtractNum if self.numeric_in_place(BinaryOperator::SubtractNum) => {}
            PackedOpcode::Multiply if self.numeric_in_place(BinaryOperator::Multiply) => {}
            PackedOpcode::MultiplyNum if self.numeric_in_place(BinaryOperator::MultiplyNum) => {}
            PackedOpcode::Equal if self.numeric_in_place(BinaryOperator::Equal) => {}
            PackedOpcode::Greater if self.numeric_in_place(BinaryOperator::Greater) => {}
            PackedOpcode::GreaterNum if self.numeric_in_place(BinaryOperator::GreaterNum) => {}
            PackedOpcode::Less if self.numeric_in_place(BinaryOperator::Less) => {}
            PackedOpcode::LessNum if self.numeric_in_place(BinaryOperator::LessNum) => {}
            PackedOpcode::BitAnd if self.numeric_in_place(BinaryOperator::BitAnd) => {}
            PackedOpcode::BitOr if self.numeric_in_place(BinaryOperator::BitOr) => {}
            PackedOpcode::BitXor if self.numeric_in_place(BinaryOperator::BitXor) => {}
            PackedOpcode::Add => {
                let (left, right) = self.pop_pair()?;
                #[cfg(feature = "metrics")]
                self.record_add(&left, &right);
                self.stack.push(
                    add(left, right).map_err(|(kind, message)| self.error_at(kind, message))?,
                );
            }
            PackedOpcode::AddNum => {
                let (left, right) = self.pop_pair()?;
                self.stack.push(
                    add_num(left, right)
                        .map_err(|message| self.error_at(RuntimeErrorKind::Type, message))?,
                );
            }
            PackedOpcode::Subtract => {
                let (left, right) = self.pop_pair()?;
                #[cfg(feature = "metrics")]
                self.record_subtract(&left);
                self.stack.push(
                    subtract(left, right)
                        .map_err(|(kind, message)| self.error_at(kind, message))?,
                );
            }
            PackedOpcode::SubtractNum => self.binary(subtract_num)?,
            PackedOpcode::Multiply => self.binary(multiply)?,
            PackedOpcode::MultiplyNum => self.binary(multiply_num)?,
            PackedOpcode::Divide => self.binary(divide)?,
            PackedOpcode::DivideNum => self.binary(divide_num)?,
            PackedOpcode::Modulo => self.binary(modulo)?,
            PackedOpcode::ModuloNum => self.binary(modulo_num)?,
            PackedOpcode::BitAnd => {
                self.binary(|left, right| bitwise(left, right, |a, b| a & b))?;
            }
            PackedOpcode::BitOr => {
                self.binary(|left, right| bitwise(left, right, |a, b| a | b))?;
            }
            PackedOpcode::BitXor => {
                self.binary(|left, right| bitwise(left, right, |a, b| a ^ b))?;
            }
            PackedOpcode::ShiftLeft => {
                self.binary(|left, right| shift(left, right, i64::checked_shl))?;
            }
            PackedOpcode::ShiftRight => {
                self.binary(|left, right| shift(left, right, i64::checked_shr))?;
            }
            PackedOpcode::ListAppend => {
                let (list, value) = self.pop_pair()?;
                #[cfg(feature = "metrics")]
                self.record_list_append(&list);
                self.stack.push(
                    list_append(list, value)
                        .map_err(|message| self.error_at(RuntimeErrorKind::Type, message))?,
                );
            }
            PackedOpcode::ListPrepend => {
                let (value, list) = self.pop_pair()?;
                #[cfg(feature = "metrics")]
                match &list {
                    Value::List(values) => {
                        self.record_list_view_materialization(values);
                        self.record_collection_update(values.len(), values.is_uniquely_owned());
                    }
                    Value::Bytes(values) => {
                        self.record_collection_update(values.len(), Rc::strong_count(values) == 1);
                    }
                    _ => {}
                }
                self.stack.push(
                    list_prepend(value, list)
                        .map_err(|message| self.error_at(RuntimeErrorKind::Type, message))?,
                );
            }
            PackedOpcode::Negate => {
                let value = self.pop()?;
                self.stack.push(
                    negate(value)
                        .map_err(|message| self.error_at(RuntimeErrorKind::Type, message))?,
                );
            }
            PackedOpcode::Not => {
                let value = self.pop()?;
                self.stack.push(Value::Bool(!value.is_truthy()));
            }
            PackedOpcode::BitNot => {
                let value = self.pop()?;
                self.stack.push(
                    bit_not(&value)
                        .map_err(|message| self.error_at(RuntimeErrorKind::Type, message))?,
                );
            }
            PackedOpcode::Equal => {
                let (left, right) = self.pop_pair()?;
                self.stack
                    .push(Value::Bool(self.values_equal(&left, &right)));
            }
            PackedOpcode::Greater => self.compare(cmp::Ordering::Greater)?,
            PackedOpcode::GreaterNum => {
                self.numeric_compare(cmp::Ordering::Greater)?;
            }
            PackedOpcode::Less => self.compare(cmp::Ordering::Less)?,
            PackedOpcode::LessNum => self.numeric_compare(cmp::Ordering::Less)?,
            PackedOpcode::GuardGreater => self.guard_compare(cmp::Ordering::Greater)?,
            PackedOpcode::GuardLess => self.guard_compare(cmp::Ordering::Less)?,
            PackedOpcode::Jump => *ip = operand,
            PackedOpcode::JumpIfFalse => {
                if !self.peek()?.is_truthy() {
                    *ip = operand;
                }
            }
            // One arm keeps a single `binary_values` call site in this loop.
            PackedOpcode::LocalConstantBinary | PackedOpcode::ConstantBinary => {
                let Some(crate::Constant::Value(right)) =
                    chunk.constants.get(instruction.b as usize)
                else {
                    return Err(self.error_at(
                        RuntimeErrorKind::InvalidBytecode,
                        format!("operand constant {} does not exist", instruction.b),
                    ));
                };
                let operator = BinaryOperator::from_code(instruction.c & !MOVE_LOCAL_OPERAND)
                    .expect("validated binary operator");
                // Numbers compute where they are, without cloning either
                // operand or dispatching through the owned operations.
                if instruction.opcode == PackedOpcode::ConstantBinary {
                    if let Some(top) = self.stack.last_mut()
                        && let Some(value) = numeric_binary(operator, top, right)
                    {
                        *top = value;
                        return Ok(InstructionOutcome::Continue);
                    }
                } else if let Some(LocalSlot::Direct(left)) = self
                    .frames
                    .last()
                    .and_then(|frame| frame.locals.get(operand))
                    && let Some(value) = numeric_binary(operator, left, right)
                {
                    self.stack.push(value);
                    return Ok(InstructionOutcome::Continue);
                }
                let right = right.clone();
                let left = if instruction.opcode == PackedOpcode::ConstantBinary {
                    self.pop()?
                } else if instruction.c & MOVE_LOCAL_OPERAND == 0 {
                    self.local_value(operand)?
                } else {
                    self.take_local(operand)?
                };
                let value = self.binary_values(operator, left, right)?;
                self.stack.push(value);
            }
            PackedOpcode::JumpIfFalsePop => {
                if !self.pop()?.is_truthy() {
                    *ip = operand;
                }
            }
            PackedOpcode::JumpIfProvided => {
                if self
                    .frames
                    .last()
                    .is_some_and(|frame| frame.provided.is_provided(operand))
                {
                    *ip = instruction.b as usize;
                }
            }
            PackedOpcode::Call => self.call(program, operand, None)?,
            // One call site keeps `call_positional` inlined here: a second
            // caller changed this loop's code layout and slowed every call.
            PackedOpcode::CallPositional | PackedOpcode::CallGlobal => {
                // A proven call is marked in `c` for a global, `b` otherwise.
                let (count, proven) = if instruction.opcode == PackedOpcode::CallGlobal {
                    let count = instruction.b as usize;
                    let proven = instruction.c != 0;
                    if self.call_global(program, GlobalNameId::new(instruction.a), count, proven)? {
                        return Ok(InstructionOutcome::Continue);
                    }
                    (count, proven)
                } else {
                    (operand, instruction.b != 0)
                };
                self.call_positional(program, count, proven)?;
            }
            PackedOpcode::CallSpread => {
                let kinds =
                    self.pooled_call_arguments(program, CallArgumentsId::new(instruction.a))?;
                self.call_spread(program, kinds, None)?;
            }
            PackedOpcode::CallSelected => {
                self.call_selected(program, SelectedCallId::new(instruction.a), false)?;
            }
            PackedOpcode::PipelineCall => {
                let kinds =
                    self.pooled_call_arguments(program, CallArgumentsId::new(instruction.a))?;
                self.pipeline_call(program, kinds, None)?;
            }
            PackedOpcode::PipelineCallSelected => {
                self.call_selected(program, SelectedCallId::new(instruction.a), true)?;
            }
            PackedOpcode::Import => self.import(program, CallArgumentsId::new(instruction.a))?,
            PackedOpcode::Spawn => self.spawn(program)?,
            PackedOpcode::Fork => self.fork(program)?,
            PackedOpcode::Nursery => self.nursery(program, instruction.a != 0)?,
            PackedOpcode::Select => self.select(program, SelectCasesId::new(instruction.a))?,
            PackedOpcode::SelectApply => self.select_apply(program)?,
            PackedOpcode::TryMatch => self.try_match(
                program,
                MatchPatternId::new(instruction.a),
                instruction.b as usize,
                instruction.c as usize,
            )?,
            PackedOpcode::MatchCase => {
                if !self.match_case(
                    program,
                    MatchPatternId::new(instruction.a),
                    instruction.c as usize,
                )? {
                    *ip = instruction.b as usize;
                }
            }
            PackedOpcode::MatchLocals => {
                if !self.match_locals(
                    program,
                    MatchPatternId::new(instruction.a),
                    instruction.c as usize,
                )? {
                    *ip = instruction.b as usize;
                }
            }
            PackedOpcode::MatchFailure => {
                return Err(self.error_at(
                    RuntimeErrorKind::Match,
                    if instruction.a == 0 {
                        "destructuring pattern did not match".into()
                    } else {
                        "no case of this match matched the value".into()
                    },
                ));
            }
            PackedOpcode::CheckFailed => {
                let mut error = self.check_failed(chunk, instruction.a as usize);
                // A check is its match, a jump past this, and this: the part
                // that failed is found by the match's type.
                if let Some(detail) = (*ip)
                    .checked_sub(3)
                    .and_then(|at| chunk.code.get(at))
                    .filter(|matched| matched.opcode == PackedOpcode::MatchCase)
                    .and_then(|matched| program.match_pattern(MatchPatternId::new(matched.a)))
                    .and_then(|pattern| match pattern {
                        crate::MatchPattern::Constrained { constraint, .. } => {
                            self.stack.last().and_then(|value| {
                                value.resolve().ok().and_then(|value| {
                                    operations::first_mismatch(constraint, &value)
                                })
                            })
                        }
                        _ => None,
                    })
                {
                    error.message.push_str(": ");
                    error.message.push_str(&detail);
                }
                return Err(error);
            }
            PackedOpcode::CheckKinds => {
                let passes = match self.stack.last() {
                    Some(value @ Value::Binding { .. }) => value
                        .resolve()
                        .is_ok_and(|value| value.has_kind_in(instruction.a)),
                    Some(value) => value.has_kind_in(instruction.a),
                    None => false,
                };
                if !passes {
                    return Err(self.check_failed(chunk, instruction.b as usize));
                }
            }
            PackedOpcode::Throw => {
                let value = self.pop()?;
                return Err(self.thrown(value, self.owned_span(None)));
            }
            PackedOpcode::EnterScope => self.enter_scope()?,
            PackedOpcode::LeaveScope => {
                if !self.leave_scope_without_cleanup()?
                    && let Some(value) = self.leave_scope_with_cleanup()?
                {
                    self.stack.push(value);
                    return Ok(InstructionOutcome::Settled);
                }
            }
            PackedOpcode::Defer => self.defer(instruction.a)?,
            PackedOpcode::Recur => {
                let kinds =
                    self.pooled_call_arguments(program, CallArgumentsId::new(instruction.a))?;
                self.recur(program, kinds)?;
                #[cfg(feature = "native-hooks")]
                let _ = self.count_recur(chunk);
                #[cfg(all(feature = "threads", not(target_os = "none")))]
                self.check_attention()?;
                #[cfg(all(
                    feature = "concurrency",
                    not(all(feature = "threads", not(target_os = "none")))
                ))]
                self.yield_at_recur();
                *ip = 0;
            }
            PackedOpcode::RecurPositional => {
                self.recur_positional(program, operand)?;
                // Every parameter given, checked where the `recur` is: past
                // the entry checks, unless native code is ready to run.
                let target = if operand == chunk.arity {
                    chunk.recur_entry
                } else {
                    0
                };
                #[cfg(feature = "native-hooks")]
                let target = if self.count_recur(chunk) { 0 } else { target };
                #[cfg(all(feature = "threads", not(target_os = "none")))]
                self.check_attention()?;
                #[cfg(all(
                    feature = "concurrency",
                    not(all(feature = "threads", not(target_os = "none")))
                ))]
                self.yield_at_recur();
                *ip = target;
            }
            PackedOpcode::Return => {
                let value = self.pop()?;
                if let Err(value) = self.return_without_cleanup(value)
                    && let Some(value) = self.begin_return(value)?
                {
                    self.stack.push(value);
                    return Ok(InstructionOutcome::Settled);
                }
            }
        }
        Ok(InstructionOutcome::Continue)
    }

    /// Reads a global through the active closure's cached slot, resolving
    /// and caching the slot by name on its first read. With `call_global` as
    /// a second caller, `#[inline]` left it out of the dispatch loop, which
    /// slowed every `GetGlobal`.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn global_value(&self, program: &Program, id: GlobalNameId) -> VmResult<Value> {
        let slot = self
            .frames
            .last()
            .and_then(|frame| frame.closure.global_slots.as_ref())
            .and_then(|slots| slots.get(id.index()))
            .map_or(UNRESOLVED_GLOBAL, crate::sync::Hint::get);
        if slot != UNRESOLVED_GLOBAL {
            // A module's top-level names are binding cells; read through an
            // initialized one and leave an uninitialized one to report.
            // Every variable is a cell, so a plain entry is a `val`.
            match self.globals.borrow().value(slot) {
                Value::Binding { cell, name } => {
                    // A task with its own view of the variables reads a
                    // variable through it; a `val` it reads as anyone does.
                    #[cfg(feature = "concurrency")]
                    if self.view.is_some()
                        && let Some(value) = self
                            .viewed_binding(cell, name)
                            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?
                    {
                        return Ok(value);
                    }
                    #[cfg(not(feature = "concurrency"))]
                    let _ = name;
                    let value = cell.borrow();
                    if !matches!(*value, Value::Uninitialized) {
                        return Ok(value.clone());
                    }
                }
                value => return Ok(value.clone()),
            }
        }
        self.global_value_by_name(program, id)
    }

    #[cold]
    #[inline(never)]
    fn global_value_by_name(&self, program: &Program, id: GlobalNameId) -> VmResult<Value> {
        let name = program
            .global_name(id)
            .expect("validated global name metadata");
        let globals = self.globals.borrow();
        let slot = globals.slot(name).ok_or_else(|| {
            self.error_at(RuntimeErrorKind::Name, format!("unknown name `{name}`"))
        })?;
        // Written only when it changes: forks on other threads read the
        // same cache, and a write each time would bounce its line between
        // them.
        if let Some(cached) = self
            .frames
            .last()
            .and_then(|frame| frame.closure.global_slots.as_ref())
            .and_then(|slots| slots.get(id.index()))
            && cached.get() != slot
        {
            cached.set(slot);
        }
        #[cfg(feature = "concurrency")]
        if let Some(view) = &self.view
            && let Some(value) = Self::viewed_value(view, &globals, slot)
        {
            return Ok(value);
        }
        globals
            .value(slot)
            .resolve_in(self)
            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))
    }

    /// The slot cache for a closure created by the active frame, which shares
    /// that frame's program and global environment.
    fn shared_global_slots(&self, program: &Program) -> GlobalSlots {
        self.frames
            .last()
            .and_then(|frame| frame.closure.global_slots.clone())
            .unwrap_or_else(|| global_slots(program))
    }

    /// Applies a fused operator exactly as its standalone instruction would.
    #[inline]
    fn binary_values(
        &self,
        operator: BinaryOperator,
        left: Value,
        right: Value,
    ) -> VmResult<Value> {
        let fault = |(kind, message)| self.error_at(kind, message);
        let type_fault = |message| self.error_at(RuntimeErrorKind::Type, message);
        Ok(match operator {
            BinaryOperator::Add => {
                #[cfg(feature = "metrics")]
                self.record_add(&left, &right);
                add(left, right).map_err(fault)?
            }
            BinaryOperator::AddNum => add_num(left, right).map_err(type_fault)?,
            BinaryOperator::Subtract => {
                #[cfg(feature = "metrics")]
                self.record_subtract(&left);
                subtract(left, right).map_err(fault)?
            }
            BinaryOperator::SubtractNum => subtract_num(left, right).map_err(fault)?,
            BinaryOperator::Multiply => multiply(left, right).map_err(fault)?,
            BinaryOperator::MultiplyNum => multiply_num(left, right).map_err(fault)?,
            BinaryOperator::Divide => divide(left, right).map_err(fault)?,
            BinaryOperator::DivideNum => divide_num(left, right).map_err(fault)?,
            BinaryOperator::Modulo => modulo(left, right).map_err(fault)?,
            BinaryOperator::ModuloNum => modulo_num(left, right).map_err(fault)?,
            BinaryOperator::Equal => Value::Bool(self.values_equal(&left, &right)),
            BinaryOperator::Greater => {
                Value::Bool(self.compare_values(left, right, cmp::Ordering::Greater)?)
            }
            BinaryOperator::GreaterNum => {
                Value::Bool(self.numeric_compare_values(left, right, cmp::Ordering::Greater)?)
            }
            BinaryOperator::Less => {
                Value::Bool(self.compare_values(left, right, cmp::Ordering::Less)?)
            }
            BinaryOperator::LessNum => {
                Value::Bool(self.numeric_compare_values(left, right, cmp::Ordering::Less)?)
            }
            BinaryOperator::BitAnd => bitwise(left, right, |a, b| a & b).map_err(fault)?,
            BinaryOperator::BitOr => bitwise(left, right, |a, b| a | b).map_err(fault)?,
            BinaryOperator::BitXor => bitwise(left, right, |a, b| a ^ b).map_err(fault)?,
            BinaryOperator::ShiftLeft => shift(left, right, i64::checked_shl).map_err(fault)?,
            BinaryOperator::ShiftRight => shift(left, right, i64::checked_shr).map_err(fault)?,
        })
    }

    fn pooled_call_arguments<'a>(
        &self,
        program: &'a Program,
        id: CallArgumentsId,
    ) -> VmResult<&'a [CallArgumentKind]> {
        program.call_arguments(id).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call metadata does not exist".into(),
            )
        })
    }

    #[inline(never)]
    fn call_selected(
        &mut self,
        program: &Program,
        id: SelectedCallId,
        pipeline: bool,
    ) -> VmResult<()> {
        let (kinds, identity) = program.selected_call(id).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "selected call metadata does not exist".into(),
            )
        })?;
        let kinds = self.pooled_call_arguments(program, kinds)?;
        let identity = program.callable_identity(identity).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "selected callable identity does not exist".into(),
            )
        })?;
        if pipeline {
            self.pipeline_call(program, kinds, Some(identity))
        } else {
            self.call_spread(program, kinds, Some(identity))
        }
    }

    #[inline(never)]
    fn interpolate(&mut self, program: &Program, id: InterpolationId) -> VmResult<()> {
        let parts = program.interpolation(id).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "interpolation metadata does not exist".into(),
            )
        })?;
        let values = self.pop_values(parts.len().saturating_sub(1))?;
        let mut output = String::new();
        for (index, text) in parts.iter().enumerate() {
            output.push_str(text);
            if let Some(value) = values.get(index) {
                output.push_str(&value.to_string());
            }
        }
        self.stack.push(Value::string(output));
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn define_global(&mut self, program: &Program, id: GlobalNameId) -> VmResult<()> {
        let name = program
            .global_name(id)
            .expect("validated global name metadata");
        let value = self.pop_unresolved()?;
        if self.imported_globals.remove(name) {
            self.warning(format!(
                "local binding `{name}` shadows an imported binding"
            ));
        }
        if !self
            .globals
            .borrow()
            .get(name)
            .is_some_and(|binding| binding.replace_binding(value.clone()))
        {
            self.globals.borrow_mut().insert(name.into(), value);
        }
        #[cfg(feature = "concurrency")]
        self.register_defined_variable(program, name);
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn set_global(&mut self, program: &Program, id: GlobalNameId) -> VmResult<()> {
        let name = program
            .global_name(id)
            .expect("validated global name metadata");
        if !self.globals.borrow().contains_key(name) {
            return Err(self.error_at(RuntimeErrorKind::Name, format!("unknown name `{name}`")));
        }
        let value = self.pop()?;
        #[cfg(feature = "concurrency")]
        let Some(value) = self.set_viewed_global(name, value)? else {
            return Ok(());
        };
        if !self
            .globals
            .borrow()
            .get(name)
            .is_some_and(|binding| binding.replace_binding(value.clone()))
        {
            self.globals.borrow_mut().insert(name.into(), value);
        }
        Ok(())
    }

    #[cold]
    #[inline(never)]
    /// The error of a failed annotation check of the value on the stack.
    /// The message constant at `index` is the expected type, a NUL, and the
    /// place the check guards; the error reads `expected T, got U: place`.
    fn check_failed(
        &self,
        chunk: &crate::bytecode::CompiledChunk,
        index: usize,
    ) -> crate::vm::RuntimeError {
        let Some(crate::Constant::Value(Value::Str(message))) = chunk.constants.get(index) else {
            return self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "check message constant is missing".into(),
            );
        };
        let (expected, place) = message.split_once('\0').unwrap_or((message.as_ref(), ""));
        let actual = match self.stack.last().map(Value::resolve) {
            Some(Ok(Value::Enum(value))) => value.name.to_string(),
            Some(Ok(value)) => value.type_name().into(),
            _ => "nothing".into(),
        };
        let mut text = alloc::format!("expected {expected}, got {actual}");
        if !place.is_empty() {
            text.push_str(": ");
            text.push_str(place);
        }
        self.error_at(RuntimeErrorKind::AnnotationMismatch, text)
    }

    fn combine_overloads(&mut self) -> VmResult<()> {
        let existing = self.pop_unresolved()?;
        let new = self.pop_unresolved()?;
        let mut overloads = match existing {
            Value::Overloads(overloads) => overloads.as_ref().clone(),
            value if self.callable_signature(&value).is_some() => vec![value],
            _ => {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    "overload combination requires callable values".into(),
                ));
            }
        };
        match new {
            Value::Overloads(values) => overloads.extend(values.iter().cloned()),
            value if self.callable_signature(&value).is_some() => overloads.push(value),
            _ => {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    "overload combination requires callable values".into(),
                ));
            }
        }
        self.stack.push(Value::Overloads(Rc::new(overloads)));
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn define_map_globals(&mut self) -> VmResult<()> {
        let value = self.pop_unresolved()?;
        let Value::Map(entries) = value else {
            return Err(self.error_at(
                RuntimeErrorKind::Type,
                format!("{{*}} binding expects a map, got {}", value.type_name()),
            ));
        };
        for (key, value) in entries.iter() {
            let Value::Str(name) = key else {
                return Err(self.error_at(
                    RuntimeErrorKind::Type,
                    "{*} binding requires string map keys".into(),
                ));
            };
            let name = name.to_string();
            let existing = self.globals.borrow().get(&name).cloned();
            let Some(existing) = existing else {
                self.globals
                    .borrow_mut()
                    .insert(name.clone(), value.clone());
                self.imported_globals.insert(name);
                continue;
            };
            if existing.is_uninitialized_binding() {
                existing.replace_binding(value.clone());
                self.imported_globals.insert(name);
            } else {
                self.warning(format!(
                    "imported binding `{name}` is shadowed by a local binding"
                ));
            }
        }
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn record_module_tag(
        &mut self,
        declaration: usize,
        tag: usize,
        arguments: usize,
    ) -> VmResult<()> {
        let arguments = self.pop_values(arguments)?;
        if self
            .module_metadata
            .get(declaration)
            .is_none_or(|declaration| declaration.tags.get(tag).is_none())
        {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "module tag metadata does not exist".into(),
            ));
        }
        self.module_metadata[declaration].tags[tag].arguments = arguments;
        Ok(())
    }

    #[inline(never)]
    fn make_closure(
        &mut self,
        program: &Program,
        chunk: usize,
        captures: CaptureListId,
    ) -> VmResult<()> {
        program.chunk(chunk).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                format!("function chunk {chunk} does not exist"),
            )
        })?;
        let capture_sources = program
            .capture_list(captures)
            .expect("validated capture metadata");
        let captures = capture_sources
            .iter()
            .map(|capture| match capture {
                Capture::Local(slot) => self.promote_local(*slot),
                Capture::Capture(slot) => self
                    .frames
                    .last()
                    .and_then(|frame| frame.closure.captures.get(*slot))
                    .cloned()
                    .ok_or_else(|| {
                        self.error_at(
                            RuntimeErrorKind::InvalidBytecode,
                            format!("capture {slot} does not exist"),
                        )
                    }),
            })
            .collect::<VmResult<Vec<_>>>()?;
        self.stack
            .push(Value::Closure(crate::sync::Code::new(Closure {
                chunk,
                captures,
                program: self.active_program()?,
                globals: self.globals.clone(),
                global_slots: Some(self.shared_global_slots(program)),
                #[cfg(feature = "concurrency")]
                capture_sources: capture_sources.to_vec(),
                #[cfg(feature = "concurrency")]
                domain: self.domain(),
            })));
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn struct_schema(&mut self, program: &Program, id: SchemaFieldsId) -> VmResult<()> {
        let fields = program
            .schema_fields(id)
            .expect("validated schema field metadata");
        let default_count = fields.iter().filter(|field| field.has_default).count();
        let defaults = self.pop_values(default_count)?;
        let mut defaults = defaults.into_iter();
        let mut names = Vec::with_capacity(fields.len());
        let mut schema_fields = Vec::with_capacity(fields.len());
        for field in fields {
            if names.contains(&field.name) {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    format!("duplicate struct schema field '{}'", field.name),
                ));
            }
            names.push(field.name.clone());
            schema_fields.push(crate::StructField {
                check: field
                    .check
                    .as_ref()
                    .map(|(kinds, expected)| (*kinds, expected.as_str().into())),
                name: field.name.clone().into(),
                default: field.has_default.then(|| {
                    defaults
                        .next()
                        .expect("default count was derived from field metadata")
                }),
            });
        }
        self.stack
            .push(Value::StructSchema(Rc::new(crate::StructSchema {
                fields: schema_fields,
                builtin: None,
                declared_at: self.active_span().cloned(),
            })));
        Ok(())
    }

    #[inline(never)]
    fn construct_map(&mut self, count: usize) -> VmResult<()> {
        let values = self.pop_values(count.saturating_mul(2))?;
        let mut entries = Vec::with_capacity(count);
        for pair in values.chunks_exact(2) {
            if !is_map_key(&pair[0]) {
                return Err(self.error_at(RuntimeErrorKind::Type, map_key_error(&pair[0])));
            }
            entries.push((pair[0].clone(), pair[1].clone()));
        }
        #[cfg(feature = "metrics")]
        self.record_collection_construction(entries.len());
        let map = Map::from_literal(entries).map_err(|key| {
            let key = match key {
                Value::Str(name) => format!("\"{name}\""),
                key => key.to_string(),
            };
            self.error_at(
                RuntimeErrorKind::Type,
                format!("map literal repeats key {key}"),
            )
        })?;
        self.stack.push(Value::Map(map));
        Ok(())
    }

    #[inline(never)]
    fn construct_struct(&mut self, program: &Program, id: StructFieldsId) -> VmResult<()> {
        let fields = program
            .struct_fields(id)
            .expect("validated struct field metadata");
        let values = self.pop_values(fields.len())?;
        let schema = self.pop()?;
        #[cfg(feature = "metrics")]
        self.record_collection_construction(values.len());
        self.stack.push(
            construct_struct(schema, fields, &values)
                .map_err(|(kind, message)| self.error_at(kind, message))?,
        );
        Ok(())
    }

    #[inline(never)]
    fn copy_struct(&mut self, program: &Program, id: StructFieldsId) -> VmResult<()> {
        let fields = program
            .struct_fields(id)
            .expect("validated struct field metadata");
        let replacements = self.pop_values(fields.len())?;
        let value = self.pop()?;
        #[cfg(feature = "metrics")]
        self.record_copy(&value);
        self.stack.push(
            copy_value(value, fields, &replacements)
                .map_err(|(kind, message)| self.error_at(kind, message))?,
        );
        Ok(())
    }

    #[inline(never)]
    fn get_slice(&mut self, has_start: bool, has_end: bool, has_step: bool) -> VmResult<()> {
        let count = usize::from(has_start) + usize::from(has_end) + usize::from(has_step);
        let mut values = self.pop_values(count + 1)?.into_iter();
        let collection = values
            .next()
            .expect("slice operation includes a collection");
        #[cfg(feature = "metrics")]
        self.record_collection_slice();
        let start = has_start.then(|| values.next().expect("slice start is present"));
        let end = has_end.then(|| values.next().expect("slice end is present"));
        let step = has_step.then(|| values.next().expect("slice step is present"));
        self.stack.push(
            slice_value(collection, start.as_ref(), end.as_ref(), step.as_ref())
                .map_err(|message| self.error_at(RuntimeErrorKind::Type, message))?,
        );
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn spawn(&mut self, program: &Program) -> VmResult<()> {
        #[cfg(feature = "concurrency")]
        return self.start_task(program, false);
        #[cfg(not(feature = "concurrency"))]
        {
            let _ = program;
            Err(self.runtime_capability_error("spawn"))
        }
    }

    #[cold]
    #[inline(never)]
    fn fork(&mut self, program: &Program) -> VmResult<()> {
        #[cfg(feature = "concurrency")]
        return self.start_task(program, true);
        #[cfg(not(feature = "concurrency"))]
        {
            let _ = program;
            Err(self.runtime_capability_error("fork"))
        }
    }

    #[cold]
    #[inline(never)]
    fn nursery(&mut self, program: &Program, has_limit: bool) -> VmResult<()> {
        #[cfg(feature = "concurrency")]
        return self.run_nursery(program, has_limit);
        #[cfg(not(feature = "concurrency"))]
        {
            let _ = (program, has_limit);
            Err(self.runtime_capability_error("nursery"))
        }
    }

    /// Leaves a scope whose deferred actions must run before execution
    /// continues in this frame. `leave_scope_without_cleanup` has already
    /// checked the frame and scope depth.
    #[cold]
    #[inline(never)]
    fn leave_scope_with_cleanup(&mut self) -> VmResult<Option<Value>> {
        self.queue_leave_scope();
        self.drive_cleanup()
    }

    /// Queues the cleanup of the active frame's innermost scope, as
    /// [`Self::leave_scope_with_cleanup`] runs it.
    fn queue_leave_scope(&mut self) {
        let frame = self.frames.last_mut().expect("frame was checked");
        frame.scope_depth -= 1;
        let actions = frame.scopes.pop().unwrap_or_default();
        // Leaving a scope while cleanup is in progress resumes this
        // frame once the scope's own actions have run.
        if !self.cleanup.is_empty() {
            self.cleanup.push(Cleanup::Resume);
        }
        self.cleanup.push(Cleanup::Actions {
            actions,
            success: true,
            frame_depth: self.frames.len() - 1,
        });
    }

    #[inline(never)]
    fn defer(&mut self, mode: u32) -> VmResult<()> {
        let mode = match mode {
            0 => DeferMode::Always,
            1 => DeferMode::Success,
            2 => DeferMode::Error,
            _ => {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    "packed instruction references missing defer mode".into(),
                ));
            }
        };
        let action = self.pop()?;
        if !matches!(
            action,
            Value::Closure(_) | Value::Native(_) | Value::DeclaredNative { .. } | Value::Builtin(_)
        ) {
            return Err(self.error_at(
                RuntimeErrorKind::Type,
                "defer expects a callable action".into(),
            ));
        }
        let Some(frame) = self.frames.last_mut() else {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "no active call frame".into(),
            ));
        };
        if frame.scope_depth == 0 {
            return Err(self.error_at(RuntimeErrorKind::InvalidBytecode, "no active scope".into()));
        }
        let materialized_depth = frame.scopes.is_empty().then_some(frame.scope_depth);
        if let Some(depth) = materialized_depth {
            frame.scopes.resize_with(depth as usize, Vec::new);
        }
        let scope = frame.scopes.last_mut().expect("scope depth was checked");
        scope.push(Deferred { action, mode });
        if let Some(depth) = materialized_depth {
            self.record_defer_scope_stack(depth as usize);
        }
        Ok(())
    }

    fn enter_scope(&mut self) -> VmResult<()> {
        if self.frames.is_empty() {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "no active call frame".into(),
            ));
        }
        if self
            .frames
            .last()
            .is_some_and(|frame| frame.scope_depth == u32::MAX)
        {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "scope nesting is too deep".into(),
            ));
        }
        let frame = self.frames.last_mut().expect("frame was checked");
        frame.scope_depth += 1;
        if !frame.scopes.is_empty() {
            frame.scopes.push(Vec::new());
        }
        Ok(())
    }

    /// Exits a scope directly only when it has no deferred work and cannot
    /// resume a cleanup action. All other exits retain the cleanup dispatcher.
    fn leave_scope_without_cleanup(&mut self) -> VmResult<bool> {
        let Some(frame) = self.frames.last_mut() else {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "no active call frame".into(),
            ));
        };
        if frame.scope_depth <= 1 {
            return Err(self.error_at(RuntimeErrorKind::InvalidBytecode, "no active scope".into()));
        }
        if frame.cleanup_action || !frame.scopes.is_empty() {
            return Ok(false);
        }
        frame.scope_depth -= 1;
        Ok(true)
    }

    /// Matches the value under `operands` in place, leaving it on the stack.
    /// A match pushes the pattern's bindings above it; a failure pushes
    /// nothing.
    fn match_case(
        &mut self,
        program: &Program,
        pattern: MatchPatternId,
        operands: usize,
    ) -> VmResult<bool> {
        let pattern = program
            .match_pattern(pattern)
            .expect("validated match pattern metadata");
        let operands = self.pop_values(operands)?;
        let value = self.pop()?;
        let start = self.stack.len();
        let mut list_views_created = 0;
        #[cfg(feature = "concurrency")]
        let view = self.view.as_deref();
        #[cfg(not(feature = "concurrency"))]
        let view = None;
        let matched = matches_pattern(
            pattern,
            &value,
            &operands,
            &mut self.stack,
            &mut list_views_created,
            &|cell, name| read_binding(view, cell, name),
        );
        #[cfg(feature = "metrics")]
        {
            self.metrics.borrow_mut().list_views_created += list_views_created;
        }
        let matched = matched.map_err(|(kind, message)| self.error_at(kind, message))?;
        if !matched {
            self.stack.truncate(start);
        }
        // Bindings are few, so shifting them up past the value is cheap.
        self.stack.insert(start, value);
        Ok(matched)
    }

    /// Matches a list pattern's items against the active frame's first
    /// locals, as `match_case` would against a list of them, without
    /// building that list.
    fn match_locals(
        &mut self,
        program: &Program,
        pattern: MatchPatternId,
        operands: usize,
    ) -> VmResult<bool> {
        let Some(crate::MatchPattern::List { items, .. }) = program.match_pattern(pattern) else {
            unreachable!("validated local match pattern");
        };
        let operands = if operands == 0 {
            Vec::new()
        } else {
            self.pop_values(operands)?
        };
        let start = self.stack.len();
        let locals = &self.frames.last().expect("active frame was checked").locals;
        let mut list_views_created = 0;
        #[cfg(feature = "concurrency")]
        let view = self.view.as_deref();
        #[cfg(not(feature = "concurrency"))]
        let view = None;
        let mut matched = Ok(true);
        for (item, local) in items.iter().zip(locals) {
            let result = match local {
                LocalSlot::Direct(value) => matches_pattern(
                    item,
                    value,
                    &operands,
                    &mut self.stack,
                    &mut list_views_created,
                    &|cell, name| read_binding(view, cell, name),
                ),
                LocalSlot::Captured(cell) => matches_pattern(
                    item,
                    &cell.borrow(),
                    &operands,
                    &mut self.stack,
                    &mut list_views_created,
                    &|cell, name| read_binding(view, cell, name),
                ),
            };
            if !matches!(result, Ok(true)) {
                matched = result;
                break;
            }
        }
        #[cfg(feature = "metrics")]
        {
            self.metrics.borrow_mut().list_views_created += list_views_created;
        }
        let matched = matched.map_err(|(kind, message)| self.error_at(kind, message))?;
        if !matched {
            self.stack.truncate(start);
        }
        Ok(matched)
    }

    fn try_match(
        &mut self,
        program: &Program,
        pattern: MatchPatternId,
        bindings: usize,
        operands: usize,
    ) -> VmResult<()> {
        let pattern = program
            .match_pattern(pattern)
            .expect("validated match pattern metadata");
        let operands = self.pop_values(operands)?;
        let value = self.pop()?;
        // Bindings go straight onto the operand stack, where they belong.
        let start = self.stack.len();
        let mut list_views_created = 0;
        #[cfg(feature = "concurrency")]
        let view = self.view.as_deref();
        #[cfg(not(feature = "concurrency"))]
        let view = None;
        let matched = matches_pattern(
            pattern,
            &value,
            &operands,
            &mut self.stack,
            &mut list_views_created,
            &|cell, name| read_binding(view, cell, name),
        )
        .map_err(|(kind, message)| self.error_at(kind, message))?;
        #[cfg(feature = "metrics")]
        {
            self.metrics.borrow_mut().list_views_created += list_views_created;
        }
        if matched && self.stack.len() - start != bindings {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "match pattern binding count is invalid".into(),
            ));
        }
        if !matched {
            self.stack.truncate(start);
            self.stack.extend((0..bindings).map(|_| Value::Nil));
        }
        self.stack.push(Value::Bool(matched));
        Ok(())
    }

    pub(in crate::vm) fn push_frame(&mut self, frame: Frame) {
        // Calls rarely cross global environments; skip the reference-count
        // round trip when they do not.
        if !crate::sync::Code::ptr_eq(&self.globals, frame.globals()) {
            self.globals = frame.globals().clone();
        }
        self.frames.push(frame);
        self.frames_changed();
    }

    pub(in crate::vm) fn pop_frame(&mut self) -> Option<Frame> {
        let frame = self.frames.pop();
        self.frames_changed();
        if let Some(active) = self.frames.last()
            && !crate::sync::Code::ptr_eq(&self.globals, active.globals())
        {
            self.globals = active.globals().clone();
        }
        frame
    }

    /// Whether a fork's turn is over on a build that runs forks
    /// cooperatively. Code outside forks never yields: tasks there suspend
    /// only where the language says, and may rely on running uninterrupted
    /// between. A fork's writes stay its own, so stopping it anywhere is
    /// invisible but for timing.
    #[cfg(all(
        feature = "concurrency",
        not(all(feature = "threads", not(target_os = "none")))
    ))]
    #[inline]
    fn fork_turn_over(&mut self) -> bool {
        if self.domain == 0 {
            return false;
        }
        self.fork_turn -= 1;
        if self.fork_turn > 0 {
            return false;
        }
        self.fork_turn = FORK_TURN;
        true
    }

    /// At a `recur`, which loops within one frame, ends the fork's turn
    /// from the top of its function.
    #[cfg(all(
        feature = "concurrency",
        not(all(feature = "threads", not(target_os = "none")))
    ))]
    #[inline]
    fn yield_at_recur(&mut self) {
        if self.fork_turn_over() {
            if let Some(frame) = self.frames.last_mut() {
                frame.ip = 0;
            }
            self.frames_changed();
            self.suspension = Some(Suspension::Yield);
        }
    }

    /// Invalidates the dispatch loop's cached frame code.
    #[inline]
    pub(in crate::vm) fn frames_changed(&mut self) {
        self.frame_epoch = self.frame_epoch.wrapping_add(1);
    }

    fn take_frame_locals(
        &mut self,
        arguments: Vec<Value>,
        local_count: usize,
    ) -> (Vec<LocalSlot>, bool) {
        let reused = !self.local_slot_pool.is_empty();
        let mut locals = self.local_slot_pool.pop().unwrap_or_default();
        locals.clear();
        locals.extend(arguments.into_iter().map(LocalSlot::Direct));
        locals.resize_with(local_count, || LocalSlot::Direct(Value::Nil));
        (locals, reused)
    }

    /// A frame's locals for those native code left, in a vector from the
    /// pool, as an interpreted call takes one: a frame's return gives its
    /// vector back, so one native code made would grow the pool.
    #[cfg(feature = "native-hooks")]
    fn native_frame_locals(&mut self, locals: Vec<crate::tiering::NativeLocal>) -> Vec<LocalSlot> {
        let mut slots = self.local_slot_pool.pop().unwrap_or_default();
        slots.clear();
        slots.extend(locals.into_iter().map(LocalSlot::from_native));
        slots
    }

    pub(in crate::vm) fn recycle_frame_locals(&mut self, mut locals: Vec<LocalSlot>) {
        locals.clear();
        self.local_slot_pool.push(locals);
    }

    fn get_index_constant(&mut self, program: &Program, constant: usize) -> VmResult<()> {
        let collection = self.pop()?;
        let chunk = self.current_chunk(program)?;
        let Some(crate::Constant::Value(key)) = chunk.constants.get(constant) else {
            return Err(self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                format!("index constant {constant} does not exist"),
            ));
        };
        let hint = chunk.index_hints.get(constant);
        if let Value::Map(map) = &collection {
            #[cfg(feature = "metrics")]
            {
                self.metrics.borrow_mut().collection_lookups += 1;
            }
            let value = hint
                .map_or_else(|| map.get(key), |hint| map.get_hinted(key, hint))
                .map_or(Value::Nil, Value::read_out);
            self.stack.push(value);
            return Ok(());
        }
        let value = index_value(
            &collection,
            key,
            #[cfg(feature = "metrics")]
            &self.metrics,
        )
        .map_err(|(kind, message)| self.error_at(kind, message))?;
        self.stack.push(value);
        Ok(())
    }

    fn current_chunk<'a>(
        &self,
        program: &'a Program,
    ) -> VmResult<&'a crate::bytecode::CompiledChunk> {
        let chunk = self
            .frames
            .last()
            .map(|frame| frame.closure.chunk)
            .ok_or_else(|| {
                self.error(
                    RuntimeErrorKind::InvalidBytecode,
                    "no active call frame".into(),
                    None,
                )
            })?;
        program.chunk(chunk).ok_or_else(|| {
            self.error(
                RuntimeErrorKind::InvalidBytecode,
                "active chunk does not exist".into(),
                None,
            )
        })
    }

    fn active_program(&self) -> VmResult<crate::sync::Code<Program>> {
        self.frames
            .last()
            .map(|frame| frame.program().clone())
            .ok_or_else(|| {
                self.error(
                    RuntimeErrorKind::InvalidBytecode,
                    "no active call frame".into(),
                    None,
                )
            })
    }

    #[allow(clippy::too_many_lines)]
    fn call(
        &mut self,
        program: &Program,
        count: usize,
        provided: Option<Vec<bool>>,
    ) -> VmResult<()> {
        let required = count.checked_add(1).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call argument count is too large".into(),
            )
        })?;
        let base = self.stack.len().checked_sub(required).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call has too few stack values".into(),
            )
        })?;
        let callee = self.stack[base]
            .resolve_in(self)
            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
        match callee {
            Value::Closure(closure) => {
                let frame_program = &closure.program;
                let chunk = frame_program.chunk(closure.chunk).ok_or_else(|| {
                    self.error_at(
                        RuntimeErrorKind::InvalidBytecode,
                        "closure references missing chunk".into(),
                    )
                })?;
                if chunk.arity != count {
                    return Err(self.error_at(
                        RuntimeErrorKind::Arity,
                        format!(
                            "`{}` expects {} arguments, got {count}",
                            chunk.name, chunk.arity
                        ),
                    ));
                }
                if chunk.locals < chunk.arity {
                    return Err(self.error_at(
                        RuntimeErrorKind::InvalidBytecode,
                        format!(
                            "function `{}` has {} local slots for {} parameters",
                            chunk.name, chunk.locals, chunk.arity
                        ),
                    ));
                }
                self.record_closure_argument_vector();
                let locals = self.stack[base + 1..]
                    .iter()
                    .map(|value| {
                        value
                            .resolve_in(self)
                            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))
                    })
                    .collect::<VmResult<Vec<_>>>()?;
                let argument_count = locals.len();
                let (locals, reused) = self.take_frame_locals(locals, chunk.locals);
                self.record_frame_locals(locals.capacity(), argument_count, reused);
                #[cfg(feature = "metrics")]
                self.record_frame(chunk.locals);
                #[cfg(feature = "concurrency")]
                if closure.domain != self.domain && self.refuses_fork_call(&closure) {
                    return Err(self.fork_call_error(&closure));
                }
                self.push_frame(Frame {
                    closure,
                    call_span: self.frame_call_span(),
                    ip: 0,
                    stack_base: base,
                    locals,
                    provided: self.frame_provided(provided),
                    scope_depth: 1,
                    scopes: Vec::new(),
                    cleanup_action: false,
                    cleanup_recovers: false,
                    cleanup_owner_depth: None,
                });
            }
            Value::Native(function) => self.call_native_at(base, &function, None)?,
            Value::DeclaredNative {
                function,
                declaration,
                ..
            } => self.call_native_at(base, &function, Some(&declaration.resources))?,
            Value::Builtin(builtin) => {
                let arguments = self.stack[base + 1..]
                    .iter()
                    .map(|value| {
                        value
                            .resolve_in(self)
                            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))
                    })
                    .collect::<VmResult<Vec<_>>>()?;
                let result =
                    self.call_builtin(builtin, program, &arguments, self.owned_span(None))?;
                self.stack.truncate(base);
                self.stack.push(result);
            }
            Value::Overloads(overloads) => {
                let positional = self.stack[base + 1..]
                    .iter()
                    .map(|value| {
                        value
                            .resolve_in(self)
                            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))
                    })
                    .collect::<VmResult<Vec<_>>>()?;
                let (callee, arguments, provided) =
                    self.bind_overload_arguments(program, &overloads, &positional, &[])?;
                self.stack.truncate(base);
                self.stack.push(callee);
                self.stack.extend(arguments);
                let count = self.stack.len() - base - 1;
                return self.call(program, count, Some(provided));
            }
            value => {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidCall,
                    format!("cannot call {}", value.type_name()),
                ));
            }
        }
        Ok(())
    }

    /// Calls a native with the arguments above `base` on the operand stack,
    /// then replaces the callee and arguments with its result. The natives
    /// read the arguments where they lie rather than from a copy.
    fn call_native_at(
        &mut self,
        base: usize,
        function: &NativeFunction,
        resource_signature: Option<&ForeignResourceSignature>,
    ) -> VmResult<()> {
        // The arguments are consumed, so a binding can be resolved in place.
        for index in base + 1..self.stack.len() {
            if matches!(self.stack[index], Value::Binding { .. }) {
                self.stack[index] = self.stack[index]
                    .resolve_in(self)
                    .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
            }
        }
        // Invoking a native never touches the operand stack, so it is set
        // aside for the call rather than borrowed across `&mut self`.
        let stack = mem::take(&mut self.stack);
        let result = self.invoke_native(function, &stack[base + 1..], resource_signature, None);
        self.stack = stack;
        let result = result?;
        self.stack.truncate(base);
        self.stack.push(result);
        Ok(())
    }

    #[cfg(feature = "concurrency")]
    #[allow(clippy::needless_pass_by_value)]
    fn module_closure_vm(
        &self,
        program: crate::sync::Code<Program>,
        closure: crate::sync::Code<Closure>,
        arguments: Vec<Value>,
        provided: Option<Vec<bool>>,
        span: Option<SourceSpan>,
        options: ClosureCallOptions,
    ) -> VmResult<Vm> {
        let chunk = program.chunk(closure.chunk).ok_or_else(|| {
            self.error(
                RuntimeErrorKind::InvalidBytecode,
                "closure references missing chunk".into(),
                span.clone(),
            )
        })?;
        if chunk.arity != arguments.len() {
            return Err(self.error(
                RuntimeErrorKind::Arity,
                format!(
                    "`{}` expects {} arguments, got {}",
                    chunk.name,
                    chunk.arity,
                    arguments.len()
                ),
                span,
            ));
        }
        Ok(Self::closure_vm(
            self.inherited(),
            closure,
            arguments,
            provided,
            span,
            options,
        ))
    }

    /// What a task's VM takes from this one, which starts it.
    #[cfg(feature = "concurrency")]
    fn inherited(&self) -> Inherited {
        Inherited {
            host: self.host.clone(),
            progress: self.progress.clone(),
            view: self.view.clone(),
            domain: self.domain,
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            cancel: self.cancel.clone(),
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            attention: self.attention.clone(),
            variables: self.variables.clone(),
            native_resources: self.native_resources.clone(),
            #[cfg(feature = "metrics")]
            metrics: self.metrics.clone(),
            #[cfg(feature = "metrics")]
            profile: self.profile.clone(),
        }
    }

    /// A VM about to call `closure`, whose chunk exists and takes
    /// `arguments`: every field is either `inherited` or starts empty, so a
    /// new field must be one or the other, here, for tasks and islands
    /// alike.
    #[cfg(feature = "concurrency")]
    fn closure_vm(
        inherited: Inherited,
        closure: crate::sync::Code<Closure>,
        arguments: Vec<Value>,
        provided: Option<Vec<bool>>,
        span: Option<SourceSpan>,
        options: ClosureCallOptions,
    ) -> Vm {
        let Inherited {
            host,
            progress,
            view,
            domain,
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            cancel,
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            attention,
            variables,
            native_resources,
            #[cfg(feature = "metrics")]
            metrics,
            #[cfg(feature = "metrics")]
            profile,
        } = inherited;
        let program = closure.program.clone();
        let locals_count = program
            .chunk(closure.chunk)
            .expect("the closure's chunk was checked")
            .locals;
        let mut vm = Self {
            host,
            module_program: Some(program),
            globals: closure.globals.clone(),
            imported_globals: HashSet::new(),
            module_metadata: Vec::new(),
            stack: Vec::new(),
            frames: Vec::new(),
            local_slot_pool: Vec::new(),
            #[cfg(feature = "native-hooks")]
            native_arguments: Vec::new(),
            #[cfg(feature = "native-hooks")]
            native_resumed: false,
            cleanup: Vec::new(),
            progress,
            nursery: options.nursery,
            direct_task_limit: options.direct_task_limit,
            direct_task_count: options.direct_task_count,
            view,
            domain,
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            cancel,
            #[cfg(all(feature = "threads", not(target_os = "none")))]
            attention,
            #[cfg(not(all(feature = "threads", not(target_os = "none"))))]
            fork_turn: FORK_TURN,
            variables,
            native_resources,
            current_waiter: None,
            suspension: None,
            resume: None,
            wait_registration: None,
            host_execution: None,
            frame_epoch: 0,
            shutdown: false,
            #[cfg(feature = "metrics")]
            metrics,
            #[cfg(feature = "metrics")]
            profile,
        };
        let argument_count = arguments.len();
        let (locals, reused) = vm.take_frame_locals(arguments, locals_count);
        vm.record_frame_locals(locals.capacity(), argument_count, reused);
        #[cfg(feature = "metrics")]
        vm.record_frame(locals_count);
        let provided = vm.frame_provided(provided);
        vm.push_frame(Frame {
            closure,
            call_span: span.map(|span| CallSpan::Owned(Box::new(span))),
            ip: 0,
            stack_base: 0,
            locals,
            provided,
            scope_depth: 1,
            scopes: Vec::new(),
            cleanup_action: false,
            cleanup_recovers: false,
            cleanup_owner_depth: None,
        });
        vm
    }

    /// Starts a task from the closure on the stack: a spawned task shares
    /// every variable it captures, as any closure does, and a fork
    /// (`forked`) sees a snapshot of all of them, which it cannot assign.
    #[cfg(feature = "concurrency")]
    fn start_task(&mut self, _program: &Program, forked: bool) -> VmResult<()> {
        let closure = self.pop()?;
        let Value::Closure(closure) = closure else {
            return Err(self.error_at(
                RuntimeErrorKind::Type,
                if forked {
                    "fork expects a function or block".into()
                } else {
                    "spawn expects a function or block".into()
                },
            ));
        };
        let admission = if let Some(limit) = self.direct_task_limit {
            let count = self.direct_task_count.as_ref().ok_or_else(|| {
                self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    "limited nursery is missing its task counter".into(),
                )
            })?;
            Some(TaskAdmission {
                limit,
                count: count.clone(),
            })
        } else {
            None
        };
        let captures: Vec<_> = closure
            .captures
            .iter()
            .map(|cell| {
                if forked {
                    binding_cell(cell.borrow().clone())
                } else {
                    cell.clone()
                }
            })
            .collect();
        if forked && self.variables.any_initializing() {
            return Err(self.error_at(
                RuntimeErrorKind::Fork,
                "a fork cannot start while a module initializes: it could see the module's values set after it started; start it from a function, such as `main`".into(),
            ));
        }
        let view = self.task_view(forked, &captures);
        let closure = crate::sync::Code::new(Closure {
            chunk: closure.chunk,
            captures,
            program: closure.program.clone(),
            globals: closure.globals.clone(),
            global_slots: closure.global_slots.clone(),
            capture_sources: closure.capture_sources.clone(),
            domain: view
                .as_ref()
                .and_then(|view| view.fork.as_ref())
                .map_or(closure.domain, |fork| fork.domain),
        });
        let task_program = closure.program.clone();
        let mut vm = self.module_closure_vm(
            task_program.clone(),
            closure,
            Vec::new(),
            None,
            self.owned_span(None),
            ClosureCallOptions {
                direct_task_limit: None,
                direct_task_count: None,
                nursery: self.nursery.clone(),
            },
        )?;
        vm.domain = view
            .as_ref()
            .and_then(|view| view.fork.as_ref())
            .map_or(0, |fork| fork.domain);
        vm.view = view;
        let execution = TaskExecution {
            vm,
            settle_nursery: false,
            settling: None,
            interactive_imported_globals: None,
            forked,
        };
        let task = Rc::new(
            Task::pending(execution, admission, self.nursery.ready_queue())
                .in_domain(self.domain()),
        );
        self.nursery.start(task.clone());
        self.stack.push(Value::Task(task));
        Ok(())
    }

    fn make_progress(&self) -> bool {
        self.progress.make_available_progress() || {
            #[cfg(feature = "concurrency")]
            {
                self.nursery.make_progress()
            }
            #[cfg(not(feature = "concurrency"))]
            {
                self.progress.wait_for_progress()
            }
        }
    }

    #[cfg(feature = "concurrency")]
    fn settle_tasks(&self, result: &VmResult<Value>) -> VmResult<Value> {
        let cancellation = self.error(
            RuntimeErrorKind::Thrown,
            "sibling cancelled due to fail-fast".into(),
            None,
        );
        let blocked = self.blocked_error();
        self.nursery.settle(result, &cancellation, &blocked)
    }

    /// Settles the body of an explicit nursery, this VM's, without waiting:
    /// `None` while a child is pending.
    #[cfg(feature = "concurrency")]
    fn settle_body(&self, result: &VmResult<Value>) -> Option<VmResult<Value>> {
        let cancellation = self.error(
            RuntimeErrorKind::Thrown,
            "sibling cancelled due to fail-fast".into(),
            None,
        );
        self.nursery.settle_body(result, &cancellation)
    }

    #[cfg(feature = "concurrency")]
    fn settle_tasks_available(&self, result: &VmResult<Value>) -> Option<VmResult<Value>> {
        let cancellation = self.error(
            RuntimeErrorKind::Thrown,
            "sibling cancelled due to fail-fast".into(),
            None,
        );
        self.nursery.settle_available(result, &cancellation)
    }

    #[cfg(feature = "concurrency")]
    fn run_nursery(&mut self, _program: &Program, has_limit: bool) -> VmResult<()> {
        let closure = self.pop()?;
        let limit = has_limit.then(|| self.pop()).transpose()?;
        let limit = if let Some(limit) = limit {
            let Value::Int(limit) = limit else {
                return Err(self.error_at(
                    RuntimeErrorKind::Type,
                    "nursery limit expects an integer".into(),
                ));
            };
            if limit < 0 {
                return Err(self.error_at(
                    RuntimeErrorKind::Type,
                    "nursery limit must not be negative".into(),
                ));
            }
            if limit == 0 {
                return Err(self.error_at(
                    RuntimeErrorKind::Type,
                    "nursery limit must be positive".into(),
                ));
            }
            Some(usize::try_from(limit).map_err(|_| {
                self.error_at(RuntimeErrorKind::Type, "nursery limit is too large".into())
            })?)
        } else {
            None
        };
        let Value::Closure(closure) = closure else {
            return Err(self.error_at(
                RuntimeErrorKind::Type,
                "nursery expects a function or block".into(),
            ));
        };
        let nursery = Rc::new(Nursery::explicit(&self.nursery));
        let task_program = closure.program.clone();
        let vm = self.module_closure_vm(
            task_program.clone(),
            closure,
            Vec::new(),
            None,
            self.owned_span(None),
            ClosureCallOptions {
                direct_task_limit: limit,
                direct_task_count: limit.map(|_| Rc::new(Cell::new(0))),
                nursery: nursery.clone(),
            },
        )?;
        let execution = TaskExecution {
            vm,
            settle_nursery: true,
            settling: None,
            interactive_imported_globals: None,
            forked: false,
        };
        let body = Rc::new(Task::pending(execution, None, nursery.ready_queue()));
        // This task waits for the body as it would `await` it, so whoever
        // drives the scheduler, a host's `poll` among them, runs the body and
        // its children a turn at a time instead of here until they finish.
        let waiter = self.blocking_waiter()?;
        body.wait_for(waiter);
        nursery.enqueue(body.clone());
        let cancellation = self.error_at(
            RuntimeErrorKind::Thrown,
            "nursery cancelled with the task that started it".into(),
        );
        let cancel: Rc<dyn Fn()> = Rc::new({
            let body = body.clone();
            move || {
                nursery.cancel_all(&cancellation);
                body.cancel(&cancellation);
            }
        });
        self.wait_registration = Some(WaitSet::many(
            vec![WaitRegistration::Nursery { body, cancel }],
            #[cfg(feature = "metrics")]
            self.metrics.clone(),
        ));
        self.stack.push(Value::Nil);
        self.frames_changed();
        self.suspension = Some(Suspension::Select {
            span: self.owned_span(None),
        });
        Ok(())
    }

    fn warning(&self, message: String) {
        if let Some(host) = &self.host {
            host.warn(message);
        }
    }

    fn callable_signature(&self, value: &Value) -> Option<CallableRuntimeSignature> {
        match value.resolve_in(self).ok()? {
            Value::Closure(closure) => {
                let program = &closure.program;
                program
                    .chunk(closure.chunk)
                    .map(|chunk| CallableRuntimeSignature {
                        identity: chunk
                            .callable_identity
                            .and_then(|identity| program.callable_identity(identity))
                            .cloned(),
                        shape: chunk
                            .parameters
                            .iter()
                            .map(|parameter| (parameter.has_default, parameter.variadic))
                            .collect(),
                    })
            }
            Value::DeclaredNative { declaration, .. } => Some(CallableRuntimeSignature {
                identity: Some(declaration.identity.clone()),
                shape: Vec::new(),
            }),
            _ => None,
        }
    }

    /// Whether `value` is the callable `selected` names, read without
    /// building its runtime signature.
    fn has_callable_identity(&self, value: &Value, selected: &CallableIdentity) -> bool {
        match value {
            Value::Closure(closure) => {
                let program = &closure.program;
                program
                    .chunk(closure.chunk)
                    .and_then(|chunk| chunk.callable_identity)
                    .and_then(|identity| program.callable_identity(identity))
                    == Some(selected)
            }
            Value::DeclaredNative { declaration, .. } => &declaration.identity == selected,
            Value::Binding { .. } => value
                .resolve_in(self)
                .is_ok_and(|value| self.has_callable_identity(&value, selected)),
            _ => false,
        }
    }

    fn callable_signatures(&self, value: &Value) -> Option<Vec<CallableRuntimeSignature>> {
        match value {
            Value::Overloads(overloads) => overloads
                .iter()
                .map(|value| self.callable_signature(value))
                .collect(),
            value => self
                .callable_signature(value)
                .map(|signature| vec![signature]),
        }
    }

    fn entrypoint_callable(&self, value: Value, identity: &CallableIdentity) -> VmResult<Value> {
        match value {
            Value::Overloads(overloads) => overloads
                .iter()
                .find(|candidate| {
                    self.callable_signature(candidate)
                        .and_then(|signature| signature.identity)
                        .as_ref()
                        == Some(identity)
                })
                .cloned()
                .ok_or_else(|| {
                    self.error(
                        RuntimeErrorKind::InvalidBytecode,
                        "selected program entrypoint is no longer present in the live `main` binding"
                            .into(),
                        None,
                    )
                }),
            value
                if self.callable_signature(&value)
                    .and_then(|signature| signature.identity)
                    .as_ref()
                    == Some(identity) =>
            {
                Ok(value)
            }
            _ => Err(self.error(
                RuntimeErrorKind::InvalidBytecode,
                "selected program entrypoint is no longer present in the live `main` binding".into(),
                None,
            )),
        }
    }

    fn list_spread(&mut self, spreads: &[bool]) -> VmResult<()> {
        let values = self.pop_values(spreads.len())?;
        let mut result = Vec::new();
        for (value, spread) in values.into_iter().zip(spreads) {
            if *spread {
                let Value::List(values) = value else {
                    return Err(
                        self.error_at(RuntimeErrorKind::Type, "list spread expects a list".into())
                    );
                };
                result.extend(values.iter().cloned());
            } else {
                result.push(value);
            }
        }
        self.stack.push(Value::List(List::from_values(result)));
        Ok(())
    }

    fn call_spread(
        &mut self,
        program: &Program,
        kinds: &[CallArgumentKind],
        selected: Option<&CallableIdentity>,
    ) -> VmResult<()> {
        if kinds
            .iter()
            .all(|kind| matches!(kind, CallArgumentKind::Positional))
            && self.call_positional_closure(program, kinds.len(), selected, false)?
        {
            #[cfg(feature = "metrics")]
            self.record_exact_positional_closure_call();
            return Ok(());
        }
        #[cfg(feature = "metrics")]
        self.record_generic_call_argument_binding();
        let required = kinds.len().checked_add(1).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call argument count is too large".into(),
            )
        })?;
        let base = self.stack.len().checked_sub(required).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call has too few stack values".into(),
            )
        })?;
        let callee = self.stack[base]
            .resolve_in(self)
            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
        let values = self.stack.split_off(base + 1);
        self.stack.truncate(base);
        let (positional, named) = self.expand_call_arguments(values, kinds)?;
        let (callee, arguments, provided) = if let Value::Overloads(overloads) = &callee {
            if let Some(selected) = selected {
                self.bind_selected_overload_arguments(
                    program,
                    overloads,
                    selected,
                    &positional,
                    &named,
                )?
            } else {
                self.bind_overload_arguments(program, overloads, &positional, &named)?
            }
        } else {
            if let Some(selected) = selected
                && !self.has_callable_identity(&callee, selected)
            {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidCall,
                    "selected callable signature is no longer present in the live binding".into(),
                ));
            }
            let (arguments, provided) =
                self.bind_call_arguments(program, &callee, positional, named)?;
            (callee, arguments, provided)
        };
        self.stack.push(callee);
        self.stack.extend(arguments);
        let count = self.stack.len() - base - 1;
        self.call(program, count, Some(provided))
    }

    /// Handles a source call whose compiler-provided argument shape is exactly
    /// positional, retaining the generic binder only for closures that need it.
    fn call_positional(&mut self, program: &Program, count: usize, proven: bool) -> VmResult<()> {
        if self.positional_callee_is_native(count) {
            return self.call(program, count, None);
        }
        if self.call_positional_closure(program, count, None, proven)? {
            #[cfg(feature = "metrics")]
            self.record_exact_positional_closure_call();
            return Ok(());
        }
        #[cfg(feature = "metrics")]
        self.record_generic_call_argument_binding();
        let required = count.checked_add(1).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call argument count is too large".into(),
            )
        })?;
        let base = self.stack.len().checked_sub(required).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call has too few stack values".into(),
            )
        })?;
        let callee = self.stack[base]
            .resolve_in(self)
            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
        let positional = self.stack.split_off(base + 1);
        self.stack.truncate(base);
        let positional = positional
            .into_iter()
            .map(|value| {
                value
                    .into_resolved_in(self)
                    .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))
            })
            .collect::<VmResult<Vec<_>>>()?;
        let (callee, arguments, provided) = if let Value::Overloads(overloads) = &callee {
            self.bind_overload_arguments(program, overloads, &positional, &[])?
        } else {
            let (arguments, provided) =
                self.bind_call_arguments(program, &callee, positional, Vec::new())?;
            (callee, arguments, provided)
        };
        self.stack.push(callee);
        self.stack.extend(arguments);
        let count = self.stack.len() - base - 1;
        self.call(program, count, Some(provided))
    }

    /// Starts a call of a module-level name whose `count` positional
    /// arguments are on the stack, inserting the callee under them. It
    /// enters an exact closure call itself and reports whether it did;
    /// otherwise the caller finishes the call as `CallPositional`.
    #[inline(never)]
    fn call_global(
        &mut self,
        program: &Program,
        id: GlobalNameId,
        count: usize,
        proven: bool,
    ) -> VmResult<bool> {
        let callee = self.global_value(program, id)?;
        let base = self.stack.len().checked_sub(count).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call has too few stack values".into(),
            )
        })?;
        let callee = match callee {
            Value::Closure(closure) => {
                match self.enter_positional_closure(closure, base, count, proven)? {
                    None => {
                        #[cfg(feature = "metrics")]
                        self.record_exact_positional_closure_call();
                        return Ok(true);
                    }
                    Some(closure) => Value::Closure(closure),
                }
            }
            callee => callee,
        };
        // Swapping the callee down under a call's few arguments is cheaper
        // than `Vec::insert`'s `memmove`.
        self.stack.push(callee);
        for index in (base..self.stack.len() - 1).rev() {
            self.stack.swap(index, index + 1);
        }
        Ok(false)
    }

    /// Reports whether a positional call's callee is a native function, looking
    /// through a live binding without cloning it.
    ///
    /// Natives take positional arguments as-is, so such a call can skip the
    /// closure probe and generic argument binding. Anything else, including a
    /// malformed stack or an uninitialized binding, keeps the general path and
    /// its checked errors.
    fn positional_callee_is_native(&self, count: usize) -> bool {
        let Some(callee) = count
            .checked_add(1)
            .and_then(|required| self.stack.len().checked_sub(required))
            .and_then(|base| self.stack.get(base))
        else {
            return false;
        };
        let is_native =
            |value: &Value| matches!(value, Value::Native(_) | Value::DeclaredNative { .. });
        match callee {
            Value::Binding { cell, .. } => is_native(&cell.borrow()),
            value => is_native(value),
        }
    }

    /// Starts an exact positional closure call without constructing generic
    /// argument-binding intermediates or a temporary argument vector.
    ///
    /// A selected call still verifies the identity against the current live
    /// callee value before this path can run.
    fn call_positional_closure(
        &mut self,
        _program: &Program,
        count: usize,
        selected: Option<&CallableIdentity>,
        proven: bool,
    ) -> VmResult<bool> {
        let required = count.checked_add(1).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call argument count is too large".into(),
            )
        })?;
        let base = self.stack.len().checked_sub(required).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "call has too few stack values".into(),
            )
        })?;
        let callee = self.stack[base]
            .resolve_in(self)
            .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
        let callee = match callee {
            Value::Overloads(overloads) => selected.and_then(|selected| {
                overloads.iter().find_map(|candidate| {
                    let candidate = candidate.resolve_in(self).ok()?;
                    self.has_callable_identity(&candidate, selected)
                        .then_some(candidate)
                })
            }),
            candidate => match selected {
                None => Some(candidate),
                Some(selected) => self
                    .has_callable_identity(&candidate, selected)
                    .then_some(candidate),
            },
        };
        let Some(Value::Closure(closure)) = callee else {
            return Ok(false);
        };
        Ok(self
            .enter_positional_closure(closure, base, count, proven)?
            .is_none())
    }

    /// Enters `closure` with the `count` arguments at the top of the stack as
    /// its locals, discarding the stack from `stack_base` when it returns.
    /// It hands the closure back when the call needs generic argument
    /// binding instead. Both callers are out of line, so inlining it into each
    /// keeps an exact call to one function call.
    #[allow(clippy::inline_always)]
    #[inline(always)]
    fn enter_positional_closure(
        &mut self,
        closure: crate::sync::Code<Closure>,
        stack_base: usize,
        count: usize,
        proven: bool,
    ) -> VmResult<Option<crate::sync::Code<Closure>>> {
        let arguments = self.stack.len() - count;
        // Arguments move from the stack into the callee's locals. A live
        // module binding must be resolved first, which the general path does.
        if self.stack[arguments..]
            .iter()
            .any(|value| matches!(value, Value::Binding { .. }))
        {
            return Ok(Some(closure));
        }
        let frame_program = &closure.program;
        // A proven call that gives every parameter starts past the entry
        // checks, where the chunk marks they end, as a full `recur` does.
        let mut entry = 0;
        let local_count = {
            let chunk = frame_program.chunk(closure.chunk).ok_or_else(|| {
                self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    "closure references missing chunk".into(),
                )
            })?;
            // A call across fork domains to a closure with captures takes
            // the general path, which checks that none is a `var`. One
            // without captures, such as every module function a fork calls,
            // has nothing to check.
            #[cfg(feature = "concurrency")]
            let other_domain = closure.domain != self.domain && !closure.captures.is_empty();
            #[cfg(not(feature = "concurrency"))]
            let other_domain = false;
            if !(chunk.fewest_positional()..=chunk.arity).contains(&count)
                || !chunk.binds_full_positional_calls
                || other_domain
            {
                return Ok(Some(closure));
            }
            // The parameters left out have plain defaults, which the call
            // supplies itself.
            for slot in count..chunk.arity {
                self.stack.push(chunk.plain_default(slot));
            }
            if proven && count == chunk.arity {
                entry = chunk.recur_entry;
                // The interpreter counts an entry at the first instruction
                // for the native tier; one past the checks counts here, and
                // starts at the first instruction once there is native code
                // to run.
                #[cfg(feature = "native-hooks")]
                if entry != 0
                    && chunk.native.compiled().is_none()
                    && chunk.native.tick(frame_program, closure.chunk).is_some()
                {
                    entry = 0;
                }
            }
            if chunk.locals < chunk.arity {
                return Err(self.error_at(
                    RuntimeErrorKind::InvalidBytecode,
                    format!(
                        "function `{}` has {} local slots for {} parameters",
                        chunk.name, chunk.locals, chunk.arity
                    ),
                ));
            }
            chunk.locals
        };
        #[cfg(feature = "native-hooks")]
        let Some(closure) =
            self.enter_native_call(closure, stack_base, arguments, None, entry != 0)?
        else {
            return Ok(None);
        };
        let count = self.stack.len() - arguments;
        let (mut locals, reused) = self.take_frame_locals(Vec::new(), local_count);
        for (local, value) in locals.iter_mut().zip(self.stack.drain(arguments..)) {
            *local = LocalSlot::Direct(value);
        }
        self.record_frame_locals(locals.capacity(), count, reused);
        self.record_exact_positional_stack_local_initialization(count);
        #[cfg(feature = "metrics")]
        self.record_frame(local_count);
        self.push_frame(Frame {
            closure,
            call_span: self.frame_call_span(),
            ip: entry,
            stack_base,
            locals,
            provided: ProvidedArguments::All,
            scope_depth: 1,
            scopes: Vec::new(),
            cleanup_action: false,
            cleanup_recovers: false,
            cleanup_owner_depth: None,
        });
        Ok(None)
    }

    fn pipeline_call(
        &mut self,
        program: &Program,
        kinds: &[CallArgumentKind],
        selected: Option<&CallableIdentity>,
    ) -> VmResult<()> {
        let required = kinds.len().checked_add(2).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "pipeline argument count is too large".into(),
            )
        })?;
        let base = self.stack.len().checked_sub(required).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "pipeline has too few stack values".into(),
            )
        })?;
        // `value /> callee(arguments)` calls `callee(value, arguments)`: put
        // the callee first and the piped value becomes its first argument.
        self.stack.swap(base, base + 1);
        let count = kinds.len() + 1;
        if kinds
            .iter()
            .all(|kind| matches!(kind, CallArgumentKind::Positional))
        {
            // Calls `call_positional`'s parts directly: a second caller of
            // the dispatch loop's own call path changed its code layout and
            // slowed ordinary calls.
            if selected.is_none() && self.positional_callee_is_native(count) {
                return self.call(program, count, None);
            }
            if self.call_positional_closure(program, count, selected, false)? {
                return Ok(());
            }
        }
        let mut all_kinds = Vec::with_capacity(kinds.len() + 1);
        all_kinds.push(CallArgumentKind::Positional);
        all_kinds.extend_from_slice(kinds);
        self.call_spread(program, &all_kinds, selected)
    }

    fn expand_call_arguments(
        &self,
        values: Vec<Value>,
        kinds: &[CallArgumentKind],
    ) -> VmResult<ExpandedCallArguments> {
        let mut positional = Vec::new();
        let mut named = Vec::new();
        for (value, kind) in values.into_iter().zip(kinds) {
            let value = value
                .into_resolved_in(self)
                .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
            match kind {
                CallArgumentKind::Positional => positional.push(value),
                CallArgumentKind::Spread => {
                    let Value::List(values) = value else {
                        return Err(self.error_at(
                            RuntimeErrorKind::Type,
                            "call spread expects a list".into(),
                        ));
                    };
                    positional.extend(values.iter().cloned());
                }
                CallArgumentKind::Named(name) => named.push((name.clone(), value)),
            }
        }
        Ok((positional, named))
    }

    fn call_builtin(
        &mut self,
        builtin: Builtin,
        program: &Program,
        arguments: &[Value],
        span: Option<SourceSpan>,
    ) -> VmResult<Value> {
        match builtin {
            Builtin::Cfg => {
                let configuration = self.configuration(span.clone())?;
                if arguments.len() != 2 {
                    return Err(self.error(
                        RuntimeErrorKind::Arity,
                        format!("`cfg` expects 2 arguments, got {}", arguments.len()),
                        span,
                    ));
                }
                let Value::Str(key) = &arguments[0] else {
                    return Err(self.error(
                        RuntimeErrorKind::Type,
                        format!("cfg key expects str, got {}", arguments[0].type_name()),
                        span,
                    ));
                };
                let key = if key.contains('.') || program.module_name().is_empty() {
                    key.to_string()
                } else {
                    format!("{}.{}", program.module_name(), key)
                };
                // A fork asks its spawner's host, so its fallback crosses.
                #[cfg(feature = "concurrency")]
                if self.fork_context().is_some() {
                    self.check_sendable(&arguments[1], "a `cfg` fallback in a fork")?;
                }
                let value = configuration.resolve(&key, &arguments[1]);
                if value.contains_non_finite_number() {
                    return Err(self.error(
                        RuntimeErrorKind::Type,
                        "configuration produced a non-finite number".into(),
                        span,
                    ));
                }
                Ok(value)
            }
            Builtin::Int => {
                if arguments.len() != 1 {
                    return Err(self.error(
                        RuntimeErrorKind::Arity,
                        format!("`int` expects 1 argument, got {}", arguments.len()),
                        span,
                    ));
                }
                match arguments[0] {
                    Value::Int(value) => Ok(Value::Int(value)),
                    Value::Float(value) => {
                        if let Some(value) = float_to_int(value) {
                            return Ok(Value::Int(value));
                        }
                        Err(self.error(
                            RuntimeErrorKind::Type,
                            "`int` argument is outside the supported integer range".into(),
                            span,
                        ))
                    }
                    ref value => Err(self.error(
                        RuntimeErrorKind::Type,
                        format!("`int` expects num, got {}", value.type_name()),
                        span,
                    )),
                }
            }
            Builtin::Stacktrace => {
                if arguments.len() != 1 {
                    return Err(self.error(
                        RuntimeErrorKind::Arity,
                        format!("`stacktrace` expects 1 argument, got {}", arguments.len()),
                        span,
                    ));
                }
                let active = self.active_error().ok_or_else(|| {
                    self.error(
                        RuntimeErrorKind::InvalidCall,
                        "`stacktrace` is only valid while handling an active error".into(),
                        span.clone(),
                    )
                })?;
                if arguments[0] != Self::error_value(active.clone()) {
                    return Err(self.error(
                        RuntimeErrorKind::InvalidCall,
                        "`stacktrace` expects the active error".into(),
                        span,
                    ));
                }
                Ok(Value::string(render_stacktrace(&active)))
            }
            Builtin::Describe => self.describe(arguments, span),
            Builtin::As => match arguments {
                [value] => Ok(value.clone()),
                _ => Err(self.error(
                    RuntimeErrorKind::Arity,
                    format!("`as` converts one value, got {}", arguments.len()),
                    span,
                )),
            },
        }
    }

    pub(super) fn invoke_native(
        &mut self,
        function: &NativeFunction,
        arguments: &[Value],
        resource_signature: Option<&ForeignResourceSignature>,
        span: Option<&SourceSpan>,
    ) -> VmResult<Value> {
        #[cfg(feature = "concurrency")]
        if self.view.is_some() {
            self.check_fork_native(function)?;
        }
        if let Some(signature) = resource_signature {
            self.validate_foreign_resource_arguments(function, signature, arguments, span)?;
        }
        let invocation = self.start_native(function, arguments);
        self.settle_native(function, invocation, resource_signature, span)
    }

    /// Calls `function` with `arguments`, which [`Vm::settle_native`] then
    /// makes a result or an error of.
    pub(super) fn start_native(
        &mut self,
        function: &NativeFunction,
        arguments: &[Value],
    ) -> NativeInvocation {
        #[cfg(feature = "concurrency")]
        let domain = self.domain;
        #[cfg(not(feature = "concurrency"))]
        let domain = 0;
        let invocation = function.invoke(arguments, domain);
        // A producer minted from a channel argument needs progress wakeups,
        // as a native-created channel result does.
        for argument in arguments {
            if let Value::Channel(channel) = argument
                && channel.has_native_producer()
            {
                self.progress.track_native_channel(channel);
            }
        }
        invocation
    }

    /// Watches a channel a native returned that a native producer feeds,
    /// for progress wakeups.
    pub(super) fn track_native_result(&mut self, value: &Value) {
        if let Value::Channel(channel) = value
            && channel.has_native_producer()
        {
            self.progress.track_native_channel(channel);
        }
    }

    /// What a call of `function` gave: its result, or the error it reports.
    pub(super) fn settle_native(
        &mut self,
        function: &NativeFunction,
        invocation: NativeInvocation,
        resource_signature: Option<&ForeignResourceSignature>,
        span: Option<&SourceSpan>,
    ) -> VmResult<Value> {
        match invocation {
            NativeInvocation::Result(value, resources) => {
                self.native_resources.register(resources);
                if let Some(signature) = resource_signature {
                    self.validate_foreign_resource_result(function, signature, &value, span)?;
                }
                self.track_native_result(&value);
                Ok(value)
            }
            NativeInvocation::NonFinite(resources) => {
                self.native_resources.register(resources);
                Err(self.error(
                    RuntimeErrorKind::NativeContract,
                    format!(
                        "native `{}` returned a non-finite number",
                        function.qualified_name()
                    ),
                    self.owned_span(span),
                ))
            }
            NativeInvocation::Error(error, resources) => {
                self.native_resources.register(resources);
                let (code, message, data) = error.into_parts();
                let mut error = self.error(
                    RuntimeErrorKind::Native,
                    format!("native `{}`: {message}", function.qualified_name()),
                    self.owned_span(span),
                );
                error.native = Some(Box::new(NativeErrorDetails { code, data }));
                Err(error)
            }
            NativeInvocation::ContractViolation(message) => Err(self.error(
                RuntimeErrorKind::NativeContract,
                message,
                self.owned_span(span),
            )),
        }
    }

    /// Places a builtin's named arguments at their parameters' positions.
    /// Builtins take no gaps: every parameter before the last one given must
    /// be given.
    fn bind_builtin_arguments(
        &self,
        builtin: Builtin,
        positional: Vec<Value>,
        named: Vec<(String, Value)>,
    ) -> VmResult<(Vec<Value>, Vec<bool>)> {
        let parameters = builtin.parameter_names();
        let mut bound = positional.into_iter().map(Some).collect::<Vec<_>>();
        for (name, value) in named {
            let slot = parameters
                .iter()
                .position(|parameter| *parameter == name)
                .ok_or_else(|| {
                    self.error_at(
                        RuntimeErrorKind::Name,
                        format!("unknown parameter `{name}`"),
                    )
                })?;
            if bound.len() <= slot {
                bound.resize_with(slot + 1, || None);
            }
            if bound[slot].is_some() {
                return Err(self.error_at(
                    RuntimeErrorKind::Arity,
                    format!("parameter `{name}` was assigned more than once"),
                ));
            }
            bound[slot] = Some(value);
        }
        let arguments = bound
            .into_iter()
            .enumerate()
            .map(|(slot, value)| {
                value.ok_or_else(|| {
                    self.error_at(
                        RuntimeErrorKind::Arity,
                        format!("missing argument for parameter `{}`", parameters[slot]),
                    )
                })
            })
            .collect::<VmResult<Vec<_>>>()?;
        let provided = vec![true; arguments.len()];
        Ok((arguments, provided))
    }

    fn bind_call_arguments(
        &self,
        _program: &Program,
        callee: &Value,
        mut positional: Vec<Value>,
        named: Vec<(String, Value)>,
    ) -> VmResult<(Vec<Value>, Vec<bool>)> {
        if let Value::Builtin(builtin) = callee
            && !named.is_empty()
        {
            return self.bind_builtin_arguments(*builtin, positional, named);
        }
        let Value::Closure(closure) = callee else {
            if named.is_empty() {
                return Ok((positional.clone(), vec![true; positional.len()]));
            }
            return Err(self.error_at(
                RuntimeErrorKind::Arity,
                "native functions do not accept named arguments".into(),
            ));
        };
        let closure_program = &*closure.program;
        let chunk = closure_program.chunk(closure.chunk).ok_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidBytecode,
                "closure references missing chunk".into(),
            )
        })?;
        if chunk.parameters.is_empty() {
            if chunk.arity != 0 {
                return Ok((positional.clone(), vec![true; positional.len()]));
            }
            if positional.is_empty() && named.is_empty() {
                return Ok((Vec::new(), Vec::new()));
            }
            return Err(self.error_at(
                RuntimeErrorKind::Arity,
                format!("`{}` expects no arguments", chunk.name),
            ));
        }
        let variadic = chunk
            .parameters
            .last()
            .filter(|parameter| parameter.variadic);
        let fixed = chunk.parameters.len() - usize::from(variadic.is_some());
        if positional.len() > chunk.parameters.len() && variadic.is_none() {
            return Err(self.error_at(
                RuntimeErrorKind::Arity,
                format!("`{}` received too many positional arguments", chunk.name),
            ));
        }
        let rest = positional.split_off(fixed.min(positional.len()));
        let mut bound = positional.into_iter().map(Some).collect::<Vec<_>>();
        bound.resize_with(chunk.parameters.len(), || None);
        for (name, value) in named {
            let slot = chunk
                .parameters
                .iter()
                .position(|parameter| parameter.name == name)
                .ok_or_else(|| {
                    self.error_at(
                        RuntimeErrorKind::Name,
                        format!("unknown parameter `{name}`"),
                    )
                })?;
            if bound[slot].is_some() {
                return Err(self.error_at(
                    RuntimeErrorKind::Arity,
                    format!("parameter `{name}` was assigned more than once"),
                ));
            }
            if chunk.parameters[slot].variadic && !matches!(value, Value::List(_)) {
                return Err(self.error_at(
                    RuntimeErrorKind::Type,
                    format!("variadic parameter `{name}` expects a list"),
                ));
            }
            bound[slot] = Some(value);
        }
        if variadic.is_some() && bound[fixed].is_none() {
            bound[fixed] = Some(Value::List(List::from_values(rest)));
        }
        let provided = bound.iter().map(Option::is_some).collect::<Vec<_>>();
        let values = bound
            .into_iter()
            .enumerate()
            .map(|(slot, value)| {
                value
                    .or_else(|| chunk.parameters[slot].has_default.then_some(Value::Nil))
                    .ok_or_else(|| {
                        self.error_at(
                            RuntimeErrorKind::Arity,
                            format!(
                                "missing required parameter `{}`",
                                chunk.parameters[slot].name
                            ),
                        )
                    })
            })
            .collect::<VmResult<Vec<_>>>()?;
        Ok((values, provided))
    }

    fn bind_overload_arguments(
        &self,
        program: &Program,
        overloads: &[Value],
        positional: &[Value],
        named: &[NamedArgument],
    ) -> VmResult<(Value, Vec<Value>, Vec<bool>)> {
        let mut error = None;
        // The first member whose parameters accept the arguments by kind, or
        // else the first that binds them, whose entry check then fails.
        let mut first_bound = None;
        for callee in overloads {
            let callee = callee
                .resolve_in(self)
                .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
            match self.bind_call_arguments(program, &callee, positional.to_vec(), named.to_vec()) {
                Ok((arguments, provided)) => {
                    if parameters_accept(&callee, &arguments, &provided) {
                        return Ok((callee, arguments, provided));
                    }
                    first_bound.get_or_insert((callee, arguments, provided));
                }
                Err(next) => error = Some(next),
            }
        }
        if let Some(bound) = first_bound {
            return Ok(bound);
        }
        Err(error.unwrap_or_else(|| {
            self.error_at(
                RuntimeErrorKind::InvalidCall,
                "overload set is empty".into(),
            )
        }))
    }

    fn bind_selected_overload_arguments(
        &self,
        program: &Program,
        overloads: &[Value],
        selected: &CallableIdentity,
        positional: &[Value],
        named: &[NamedArgument],
    ) -> VmResult<(Value, Vec<Value>, Vec<bool>)> {
        for callee in overloads {
            let callee = callee
                .resolve_in(self)
                .map_err(|message| self.error_at(RuntimeErrorKind::Name, message))?;
            if !self.has_callable_identity(&callee, selected) {
                continue;
            }
            let (arguments, provided) =
                self.bind_call_arguments(program, &callee, positional.to_vec(), named.to_vec())?;
            return Ok((callee, arguments, provided));
        }
        Err(self.error_at(
            RuntimeErrorKind::InvalidCall,
            "selected callable signature is no longer present in the live binding".into(),
        ))
    }

    fn frame_provided(&self, provided: Option<Vec<bool>>) -> ProvidedArguments {
        let Some(provided) = provided else {
            return ProvidedArguments::All;
        };
        self.record_provided_argument_bitmap(provided.capacity());
        ProvidedArguments::Bitmap(provided)
    }

    pub(super) fn provided_bitmap(&self, provided: Vec<bool>) -> ProvidedArguments {
        self.record_provided_argument_bitmap(provided.capacity());
        ProvidedArguments::Bitmap(provided)
    }
}
