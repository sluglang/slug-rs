use super::BLOCKED_TASK_MESSAGE;
#[cfg(feature = "concurrency")]
use super::Suspension;
use super::frames::{CallSpan, Frame};
use crate::SpanId;
use alloc::borrow::ToOwned;
use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;
use core::fmt::Write as _;

use crate::{SourceDiagnostic, SourceSpan, Value};

use super::Vm;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RuntimeErrorKind {
    InvalidBytecode,
    Type,
    Name,
    Arity,
    DivideByZero,
    /// An index past either end of a list, bytes, or string.
    OutOfBounds,
    InvalidCall,
    /// An operation this build of the runtime leaves out, such as `spawn`
    /// or a timer `select` case without Slug-managed concurrency.
    CapabilityUnavailable,
    Native,
    NativeContract,
    Module,
    ModuleNotFound,
    NotImplemented,
    Match,
    Thrown,
    /// An operation the host's user has not granted, such as describing a
    /// module's unexported declarations.
    Permission,
    /// Something a `fork` cannot do: change state outside it, use or pass on
    /// an unsendable value, call a native function not declared
    /// thread-safe, or initialize a module.
    Fork,
    /// A value that reached an annotated place is not of its type.
    AnnotationMismatch,
    /// A task's nursery ended it before it finished.
    Cancelled,
}

/// A Slug-level runtime error, never a host panic.
#[derive(Clone, Debug)]
pub struct RuntimeError {
    pub kind: RuntimeErrorKind,
    pub message: String,
    pub span: Option<SourceSpan>,
    pub frames: Vec<CallFrame>,
    pub thrown: Option<Box<Value>>,
    pub native: Option<Box<NativeErrorDetails>>,
    pub cause: Option<Box<RuntimeError>>,
    /// For an error raised by an import, why the module could not be
    /// imported, when that is known.
    pub import_failure: Option<Box<ImportFailure>>,
}

/// Why an import failed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ImportFailure {
    /// The module's source does not compile.
    Compile(SourceDiagnostic),
    /// No module has the name.
    NotFound(crate::MissingModule),
    /// The module's top-level code failed while it was initialized.
    Initialization(InitializationFailure),
}

/// The runtime error that a module's top-level code raised while the module
/// was initialized, kept so an import of it can report where and why.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InitializationFailure {
    pub kind: RuntimeErrorKind,
    pub message: String,
    pub span: Option<SourceSpan>,
    /// The failing module's frames, then those of each module whose
    /// initialization imported it, innermost first.
    pub frames: Vec<CallFrame>,
}

impl InitializationFailure {
    /// The failure behind `error`, raised by a module's top-level code. When
    /// `error` is itself an import of a module that failed to initialize,
    /// it is that module's failure, with this module's frames added, so a
    /// chain of imports reports the error that began it once.
    #[must_use]
    pub fn from_runtime(error: &RuntimeError) -> Self {
        let Some(ImportFailure::Initialization(inner)) = error.import_failure.as_deref() else {
            return Self {
                kind: error.kind.clone(),
                message: error.message.clone(),
                span: error.span.clone(),
                frames: error.frames.clone(),
            };
        };
        let mut failure = inner.clone();
        // This module's innermost frame was at its `import`.
        failure.frames.extend(
            error
                .frames
                .iter()
                .enumerate()
                .map(|(index, frame)| CallFrame {
                    function: frame.function.clone(),
                    span: if index == 0 {
                        error.span.clone()
                    } else {
                        frame.span.clone()
                    },
                }),
        );
        failure
    }
}

impl RuntimeError {
    /// The source error of an imported module that failed to compile.
    #[must_use]
    pub fn compile_error(&self) -> Option<&SourceDiagnostic> {
        match self.import_failure.as_deref() {
            Some(ImportFailure::Compile(error)) => Some(error),
            _ => None,
        }
    }

    /// The runtime error of an imported module that failed while it was
    /// initialized.
    #[must_use]
    pub fn initialization_failure(&self) -> Option<&InitializationFailure> {
        match self.import_failure.as_deref() {
            Some(ImportFailure::Initialization(failure)) => Some(failure),
            _ => None,
        }
    }

    /// The name of a module an import did not find, and the names it most
    /// likely meant.
    #[must_use]
    pub fn missing_module(&self) -> Option<&crate::MissingModule> {
        match self.import_failure.as_deref() {
            Some(ImportFailure::NotFound(missing)) => Some(missing),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct NativeErrorDetails {
    pub code: String,
    pub data: Option<Value>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CallFrame {
    pub function: String,
    pub span: Option<SourceSpan>,
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "runtime error: {}", self.message)?;
        if let Some(span) = &self.span {
            write!(f, " at {}:{}:{}", span.path, span.line, span.column)?;
        }
        for frame in &self.frames {
            write!(f, "\n  in {}", frame.function)?;
        }
        Ok(())
    }
}

#[cfg(not(target_os = "none"))]
impl std::error::Error for RuntimeError {}

pub(super) fn render_stacktrace(error: &RuntimeError) -> String {
    let mut rendered = String::new();
    render_stacktrace_error(&mut rendered, error, 0);
    rendered
}

fn render_stacktrace_error(rendered: &mut String, error: &RuntimeError, indent: usize) {
    let padding = " ".repeat(indent);
    let frame_padding = " ".repeat(indent + 2);
    write!(rendered, "{padding}runtime error: {}", error.message)
        .expect("writing to a string cannot fail");
    if let Some(span) = &error.span {
        write!(
            rendered,
            "\n{frame_padding}at {}:{}:{}",
            span.path, span.line, span.column
        )
        .expect("writing to a string cannot fail");
    }
    for frame in &error.frames {
        write!(rendered, "\n{frame_padding}in {}", frame.function)
            .expect("writing to a string cannot fail");
        if let Some(span) = &frame.span {
            write!(rendered, " at {}:{}:{}", span.path, span.line, span.column)
                .expect("writing to a string cannot fail");
        }
    }
    if let Some(cause) = &error.cause {
        write!(rendered, "\n\n{padding}caused by:\n").expect("writing to a string cannot fail");
        render_stacktrace_error(rendered, cause, indent + 2);
    }
}

impl Vm {
    // Errors leave the hot path; keeping their construction out of line
    // stops it from bloating the dispatch code that calls it.
    #[allow(clippy::needless_pass_by_value)]
    #[cold]
    #[inline(never)]
    pub(super) fn error(
        &self,
        kind: RuntimeErrorKind,
        message: String,
        span: Option<SourceSpan>,
    ) -> RuntimeError {
        RuntimeError {
            kind,
            message,
            span: span.clone(),
            thrown: None,
            native: None,
            frames: self
                .frames
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, frame)| frame.cleanup.is_none())
                .map(|(index, frame)| CallFrame {
                    function: frame
                        .program()
                        .chunk(frame.closure.chunk)
                        .map_or_else(|| "<invalid frame>".to_owned(), |chunk| chunk.name.clone()),
                    span: match &frame.call_span {
                        Some(super::frames::CallSpan::Instruction(span)) => self
                            .frames
                            .get(index.saturating_sub(1))
                            .and_then(|caller| caller.program().span(*span))
                            .cloned(),
                        #[cfg(feature = "concurrency")]
                        Some(super::frames::CallSpan::Owned(span)) => Some((**span).clone()),
                        None => None,
                    },
                })
                .collect(),
            cause: None,
            import_failure: None,
        }
    }

    /// A module error for a failed import, keeping the source error of a
    /// module that failed to compile or the runtime error of one that failed
    /// to initialize.
    #[cold]
    #[inline(never)]
    pub(super) fn import_error(
        &self,
        error: &crate::VmHostError,
        span: Option<SourceSpan>,
    ) -> RuntimeError {
        let (kind, failure) = if error.is_not_found() {
            (
                RuntimeErrorKind::ModuleNotFound,
                error.missing_module().cloned().map(ImportFailure::NotFound),
            )
        } else {
            (
                RuntimeErrorKind::Module,
                error
                    .compile_error()
                    .cloned()
                    .map(ImportFailure::Compile)
                    .or_else(|| {
                        error
                            .initialization_failure()
                            .cloned()
                            .map(ImportFailure::Initialization)
                    }),
            )
        };
        let mut runtime_error = self.error(kind, error.to_string(), span);
        runtime_error.import_failure = failure.map(Box::new);
        runtime_error
    }

    pub(super) fn thrown(&self, value: Value, span: Option<SourceSpan>) -> RuntimeError {
        let mut error = self.error(
            RuntimeErrorKind::Thrown,
            format!("uncaught throw: {value}"),
            span,
        );
        error.thrown = Some(Box::new(value));
        error
    }

    pub(super) fn error_value(error: RuntimeError) -> Value {
        if let Some(value) = error.thrown {
            return *value;
        }
        let error_type = error
            .native
            .as_ref()
            .map_or_else(|| fault_type(&error.kind), |native| native.code.as_str());
        Value::map(vec![
            (Value::string("type"), Value::string(error_type)),
            (Value::string("msg"), Value::string(error.message)),
            (
                Value::string("data"),
                error
                    .native
                    .and_then(|native| native.data)
                    .unwrap_or(Value::Nil),
            ),
        ])
    }
}

fn fault_type(kind: &RuntimeErrorKind) -> &'static str {
    match kind {
        RuntimeErrorKind::InvalidBytecode => "invalid_bytecode",
        RuntimeErrorKind::Type => "type",
        RuntimeErrorKind::Name => "name",
        RuntimeErrorKind::Arity => "arity",
        RuntimeErrorKind::DivideByZero => "divide_by_zero",
        RuntimeErrorKind::OutOfBounds => "out_of_bounds",
        RuntimeErrorKind::InvalidCall => "invalid_call",
        RuntimeErrorKind::CapabilityUnavailable => "capability_unavailable",
        RuntimeErrorKind::Native => "native",
        RuntimeErrorKind::NativeContract => "native_contract",
        RuntimeErrorKind::Module => "module",
        RuntimeErrorKind::ModuleNotFound => "module_not_found",
        RuntimeErrorKind::NotImplemented => "not_implemented",
        RuntimeErrorKind::Match => "match",
        RuntimeErrorKind::Thrown => "thrown",
        RuntimeErrorKind::Permission => "permission",
        RuntimeErrorKind::Fork => "fork",
        RuntimeErrorKind::AnnotationMismatch => "annotation_mismatch",
        RuntimeErrorKind::Cancelled => "cancelled",
    }
}

impl Vm {
    #[cold]
    #[inline(never)]
    /// The error for a stalled program. When this VM has nothing of its own
    /// to wait for, the blocked work is a child task's, reported where it
    /// waits.
    pub(super) fn blocked_error(&self) -> RuntimeError {
        #[cfg(feature = "concurrency")]
        if self.suspension.is_none()
            && let Some(error) = self.nursery.first_blocked_error()
        {
            return error;
        }
        self.suspended_error()
    }

    /// The error for this VM, suspended and never to resume, located at the
    /// `select` it waits in when one is recorded.
    pub(super) fn suspended_error(&self) -> RuntimeError {
        #[cfg(feature = "concurrency")]
        let span = match &self.suspension {
            Some(Suspension::Select { span: Some(span) }) => Some(span.clone()),
            _ => self.owned_span(None),
        };
        #[cfg(not(feature = "concurrency"))]
        let span = self.owned_span(None);
        self.error(
            RuntimeErrorKind::InvalidCall,
            BLOCKED_TASK_MESSAGE.into(),
            span,
        )
    }

    pub(super) fn error_at(&self, kind: RuntimeErrorKind, message: String) -> RuntimeError {
        self.error(kind, message, self.owned_span(None))
    }

    pub(super) fn owned_span(&self, span: Option<&SourceSpan>) -> Option<SourceSpan> {
        let span = span.or_else(|| self.active_span());
        #[cfg(feature = "metrics")]
        if span.is_some() {
            let mut metrics = self.metrics.borrow_mut();
            metrics.source_span_clones += 1;
        }
        span.cloned()
    }

    /// Retains a compact caller instruction reference whenever this call is
    /// entered by the dispatch loop. The caller frame owns the corresponding
    /// program until this frame returns, so diagnostics can resolve it lazily.
    pub(super) fn frame_call_span(&self) -> Option<CallSpan> {
        let frame = self.frames.last()?;
        Self::executing_span(frame).map(CallSpan::Instruction)
    }

    /// The span of the instruction `frame` is executing. The dispatch loop
    /// stores `ip` past each instruction before running it, so the span is
    /// looked up only when a diagnostic needs it.
    pub(super) fn executing_span(frame: &Frame) -> Option<SpanId> {
        let index = frame.ip.checked_sub(1)?;
        frame
            .program()
            .chunk(frame.closure.chunk)?
            .code
            .get(index)?
            .span
    }

    pub(super) fn active_span(&self) -> Option<&SourceSpan> {
        let span = self
            .frames
            .last()
            .and_then(|frame| frame.program().span(Self::executing_span(frame)?));
        #[cfg(feature = "metrics")]
        if span.is_some() {
            self.metrics.borrow_mut().source_span_lookups += 1;
        }
        span
    }
}
