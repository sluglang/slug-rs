//! Slug's reference bytecode runtime.
//!
//! `Program`, `Chunk`, and `Op` are a public but unstable in-process Rust
//! embedding and testing surface. They are a compiler-to-VM boundary, designed
//! for clarity and validation rather than persistence or cross-version use.
//! They are distinct from the portable `.cslug` whole-program artifact format
//! documented in `docs/reference/compiled-artifacts.md`.

#![cfg_attr(target_os = "none", no_std)]

#[macro_use]
extern crate alloc;

mod bytecode;
mod collections;
pub mod cslug;
mod json;
mod native;
mod platform;
mod runtime_host;
#[cfg(not(target_os = "none"))]
mod scheduler_signal;
#[cfg(target_os = "none")]
#[path = "scheduler_signal_embedded.rs"]
mod scheduler_signal;
mod source_diagnostic;
mod sync;
#[cfg(feature = "native-hooks")]
mod tiering;
#[cfg(feature = "native-hooks")]
#[doc(hidden)]
pub use bytecode::{VerifiedChunk, VerifiedInstruction};
#[cfg(feature = "native-hooks")]
#[doc(hidden)]
pub use sync::Hint;
#[doc(hidden)]
pub use sync::{Code, SoloCell};
/// The most keys a record literal's shape has.
pub const SHAPE_LIMIT: usize = collections::SHAPE_LIMIT;
#[cfg(feature = "native-hooks")]
#[doc(hidden)]
pub use tiering::{
    HotChunk, NativeCell, NativeCode, NativeDeferred, NativeFailure, NativeFrame, NativeLocal,
    NativeOutcome, NativeScopes, NativeTier, install_native_tier,
};
mod value;
mod variables;
mod vm;

#[doc(hidden)]
pub use bytecode::PackedOpcode;
/// Experimental in-process bytecode construction and inspection types.
///
/// These types are public so Rust hosts and integration tests can construct
/// programs for checked execution. Their layouts, variants, constructors, and
/// semantics may change in any pre-release version; do not serialize them or
/// treat them as a stable Rust API. `.cslug` is the future portable contract.
pub use bytecode::{
    BinaryOperator, BytecodeLayoutMetrics, CallArgumentKind, CallableIdentity, Capture,
    CaptureDetail, CaptureListId, Chunk, Constant, DeferMode, Entrypoint, EntrypointArguments,
    ForeignResourceSignature, ForeignResultCheck, GlobalNameId, GlobalUpdate, Instruction,
    MatchMapKey, MatchPattern, MatchPatternId, MatchRest, MatchType, ModuleDeclaration, ModuleTag,
    Op, ParameterSignature, Program, ProgramBuilder, ReadSource, SchemaField, SchemaFields,
    SchemaFieldsId, SelectCase, SourceId, SourceSpan, SpanId, StructFieldsId,
};
#[doc(hidden)]
pub use native::native_resource_registry;
pub use native::{
    NativeArity, NativeCall, NativeChannelProducer, NativeDescriptorError, NativeEnumCase,
    NativeError, NativeFunction, NativeModule, NativeOwnedValue, NativeProducerStatus,
    NativeResourceRegistry, NativeResourceType, NativeSendValue, NativeStatus, NativeValueKind,
    NativeValueRef,
};
/// Experimental VM-to-host callbacks. This trait is not a stable embedding API.
pub use runtime_host::{
    DESCRIBE_UNEXPORTED, EmptyVmConfiguration, MissingModule, VmConfiguration, VmHost, VmHostError,
    VmModuleDescription, VmModuleExports,
};
pub use source_diagnostic::{
    SourceDiagnostic, SourceEdit, SourceErrorKind, SourceFix, SourcePosition, SourceRange,
    apply_fix,
};
#[cfg(feature = "concurrency")]
pub use value::Task;
#[doc(hidden)]
pub use value::check_kinds;
#[doc(hidden)]
pub use value::drop_with_work_list;
pub use value::{
    Builtin, Channel, Closure, EnumValue, INTERFACE_IMPORT, StructField, StructSchema, StructValue,
    Value, ValueKind,
};
#[doc(hidden)]
pub use variables::{BindingKind, BindingName};
pub use variables::{ModuleVariables, module_variables};

/// The shared reference the values of the VM use: `Arc` in a build with
/// `threads`, `Rc` otherwise.
pub type Shared<T> = sync::Rc<T>;
#[cfg(feature = "native-hooks")]
#[doc(hidden)]
pub use bytecode::{NativeParameterItem, NativeSimpleTest};
#[cfg(not(feature = "concurrency"))]
#[doc(hidden)]
pub use vm::InteractiveExecution;
#[cfg(feature = "concurrency")]
#[doc(hidden)]
pub use vm::InteractiveTask;
#[cfg(feature = "metrics")]
pub use vm::VmMetrics;
#[cfg(all(feature = "threads", not(target_os = "none")))]
pub use vm::island::{fork_limit, set_fork_limit};
#[cfg(all(feature = "threads", not(target_os = "none")))]
pub use vm::profile::{
    ProfileClock, ProfileConfig, ProfileFrame, ProfileReport, ProfileSnapshot, ProfileStack,
    ProfileState,
};
pub use vm::{
    CallFrame, ImportFailure, InitializationFailure, InstalledProgram, InteractiveEnvironment,
    NativeErrorDetails, RuntimeError, RuntimeErrorKind, Vm, VmLayoutMetrics, VmProgress, VmResult,
};
#[cfg(feature = "native-hooks")]
#[doc(hidden)]
pub use vm::{NativeOperation, NativeReadSource};
// The value-side types a fork may share that are already thread-safe; the
// rest wait on phase 4 (see `docs/planning/fork-tasks.md`).
#[cfg(feature = "threads")]
const _: () = {
    const fn sync<T: Sync + Send>() {}
    sync::<crate::variables::BindingName>();
    sync::<crate::collections::Str>();
};
