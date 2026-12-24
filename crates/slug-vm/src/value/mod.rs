//! The VM's values. This module holds `Value`, its kinds, closures, and
//! builtins; its children hold the runtime objects values refer to and the
//! operations over values:
//!
//! - `channel`: channels, and the waiters tasks, `select`, and the root park
//!   on them with.
//! - `task`: tasks, their admission, and nursery watches.
//! - `globals`: module globals, their table, and binding cells.
//! - `structs`: struct schemas and values, enums, and foreign declarations.
//! - `equality`: shallow and deep comparison.
//! - `format`: `Debug` and `Display`.
//! - `teardown`: dropping deep values without recursion.

use crate::sync::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::collections::{List, Map, Str};
use crate::native::{NativeFunction, NativeResource};

mod channel;
mod equality;
mod format;
mod globals;
mod structs;
mod task;
mod teardown;

pub use channel::Channel;
pub(crate) use channel::{
    ChannelReceive, ChannelSend, RootWaiter, SelectWake, WaitRegistration, WaitSet, Waiter,
    run_wakes,
};
pub(crate) use equality::BindingReader;
#[cfg(feature = "concurrency")]
pub(crate) use equality::running_reader;
#[cfg(feature = "concurrency")]
pub(crate) use globals::GlobalTable;
pub(crate) use globals::{
    BindingCell, GlobalEnvironment, GlobalSlots, UNRESOLVED_GLOBAL, binding_cell,
    global_environment, global_slots, module_binding,
};
pub use structs::{
    EnumValue, ForeignDeclaration, StructField, StructSchema, StructValue, check_kinds,
};
#[cfg(feature = "concurrency")]
pub(crate) use task::NurseryWatch;
#[cfg(feature = "concurrency")]
pub use task::Task;
#[cfg(feature = "concurrency")]
pub(crate) use task::TaskAdmission;
#[cfg(feature = "concurrency")]
pub(crate) use task::task_state_layout;
pub(crate) use teardown::drop_values;
pub use teardown::drop_with_work_list;
pub(crate) use teardown::guarded_drop;
use teardown::release_captures;

/// VM-owned builtins that require host-service context at call time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Builtin {
    Cfg,
    Int,
    Stacktrace,
    Describe,
    /// `value as Type`, the checked conversion: the value itself, which the
    /// call site checks against the type.
    As,
    /// `import<I>(names)`, an interface import, called with the exports
    /// `I` names, the interface's index among its module's, whether the
    /// checker checked the modules against it, and the module names.
    ImportInterface,
    /// `Error(msg, type, code, data, cause)`, the standard error: a map of
    /// the five keys, the last four defaulting as [`Builtin::parameter_defaults`]
    /// says.
    Error,
}

/// The global an interface import calls, [`Builtin::ImportInterface`]: a
/// name no source can write.
pub const INTERFACE_IMPORT: &str = "import<>";

impl Builtin {
    /// The builtin a source program calls by `name`, in a module where
    /// nothing else binds it. `as` and an interface import are not here:
    /// only the compiler writes calls of them.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "cfg" => Some(Self::Cfg),
            "int" => Some(Self::Int),
            "stacktrace" => Some(Self::Stacktrace),
            "describe" => Some(Self::Describe),
            "Error" => Some(Self::Error),
            _ => None,
        }
    }

    /// The names a call may give the builtin's parameters, in order.
    #[must_use]
    pub const fn parameter_names(self) -> &'static [&'static str] {
        match self {
            Self::Cfg => &["key", "default"],
            Self::Int | Self::As => &["value"],
            Self::Stacktrace => &["error"],
            Self::Describe => &["module", "unexported"],
            Self::ImportInterface => &["exports", "interface", "checked"],
            Self::Error => &["msg", "type", "code", "data", "cause"],
        }
    }

    /// How many of the builtin's leading parameters a call must give; the
    /// rest take [`Builtin::default_argument`].
    #[must_use]
    pub const fn required_parameters(self) -> usize {
        match self {
            Self::Error => 1,
            other => other.parameter_names().len(),
        }
    }

    /// The value a call that leaves out the parameter at `index` gives it.
    #[must_use]
    pub fn default_argument(self, index: usize) -> Option<Value> {
        match (self, index) {
            (Self::Error, 1) => Some(Value::string("Error")),
            (Self::Error, 2..=4) => Some(Value::Nil),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Closure {
    pub(crate) chunk: usize,
    pub(crate) captures: Vec<BindingCell>,
    /// The program the closure's chunk belongs to, and the global table its
    /// names resolve in. A call's frame reads both from here, so entering a
    /// function counts neither: forks on other threads share them.
    pub(crate) program: crate::sync::Code<crate::Program>,
    pub(crate) globals: GlobalEnvironment,
    /// Slots in `globals` already resolved for `program`'s global names,
    /// shared by closures created with the same program and environment.
    pub(crate) global_slots: Option<GlobalSlots>,
    #[cfg(feature = "concurrency")]
    pub(crate) capture_sources: Vec<crate::Capture>,
    /// The fork domain of the task that made the closure, or zero.
    #[cfg(feature = "concurrency")]
    pub(crate) domain: u32,
}

impl Drop for Closure {
    /// As a list's storage does: a chain of closures capturing values that
    /// hold closures drops without the native stack growing with it.
    fn drop(&mut self) {
        guarded_drop(core::mem::take(&mut self.captures), release_captures);
    }
}

/// The dynamic values used by the initial Slug VM core.
///
/// Collections are reference-counted so closures and later concurrency support
/// can share them without requiring a copying garbage collector.
///
/// On 64-bit targets the tag fills a word. Every payload then starts at the
/// next word, so a value copies as three words instead of a tag byte, seven
/// payload bytes that only `Bool` and `Builtin` use, and two words. The
/// payloads are word-aligned there anyway, so the size stays 24 bytes; on
/// 32-bit targets a word tag would grow the value, so it keeps the default.
#[derive(Clone)]
#[cfg_attr(target_pointer_width = "64", repr(u64))]
pub enum Value {
    /// Internal marker for a predeclared module binding that has not run yet.
    Uninitialized,
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Str),
    Bytes(Rc<Vec<u8>>),
    List(List),
    Map(Map),
    StructSchema(Rc<StructSchema>),
    Struct(Rc<StructValue>),
    Enum(Rc<EnumValue>),
    /// The end of a channel values are sent into.
    Sink(Rc<Channel>),
    /// The end of a channel values are received from.
    Source(Rc<Channel>),
    Closure(crate::sync::Code<Closure>),
    #[cfg(feature = "concurrency")]
    Task(Rc<Task>),
    Native(NativeFunction),
    /// A host callable paired with the source declaration's private identity.
    DeclaredNative {
        function: NativeFunction,
        declaration: crate::sync::Code<ForeignDeclaration>,
    },
    NativeResource(Rc<NativeResource>),
    Builtin(Builtin),
    /// Private callable group assembled by a multi-module import.
    Overloads(Rc<Vec<Value>>),
    /// A live module binding exposed through an import map.
    Binding {
        /// The binding's name and kind, shared by every module that imports
        /// it.
        name: crate::sync::Code<crate::variables::BindingName>,
        cell: BindingCell,
    },
}

/// Runtime-neutral value categories for source semantic conversion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[doc(hidden)]
pub enum ValueKind {
    Nil,
    Bool,
    Num,
    Str,
    Bytes,
    List,
    Map,
    StructSchema,
    Struct,
    Enum,
    Sink,
    Source,
    Function,
    #[allow(dead_code)]
    Task,
    Unknown,
}

impl Value {
    /// Reports whether this value recursively contains a non-finite float.
    ///
    /// Private bytecode and native callbacks can construct `Value` directly,
    /// so execution boundaries use this to preserve Slug's finite-number rule.
    ///
    /// Containers are walked with a stack of their own, so a value nested
    /// deeper than the native stack can hold is still checked.
    pub(crate) fn contains_non_finite_number(&self) -> bool {
        match self {
            Self::Float(value) => !value.is_finite(),
            Self::List(_) | Self::Map(_) | Self::Struct(_) => {
                let mut pending = vec![self];
                while let Some(value) = pending.pop() {
                    match value {
                        Self::Float(value) if !value.is_finite() => return true,
                        Self::List(values) => pending.extend(values.iter()),
                        Self::Map(entries) => {
                            for (key, value) in entries.iter() {
                                pending.push(key);
                                pending.push(value);
                            }
                        }
                        Self::Struct(value) => pending.extend(value.values.iter()),
                        _ => {}
                    }
                }
                false
            }
            _ => false,
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn kind(&self) -> ValueKind {
        match self {
            Self::Nil => ValueKind::Nil,
            Self::Bool(_) => ValueKind::Bool,
            Self::Int(_) | Self::Float(_) => ValueKind::Num,
            Self::Str(_) => ValueKind::Str,
            Self::Bytes(_) => ValueKind::Bytes,
            Self::List(_) => ValueKind::List,
            Self::Map(_) => ValueKind::Map,
            Self::StructSchema(_) => ValueKind::StructSchema,
            Self::Struct(_) => ValueKind::Struct,
            Self::Enum(_) => ValueKind::Enum,
            Self::Sink(_) => ValueKind::Sink,
            Self::Source(_) => ValueKind::Source,
            Self::Closure(_)
            | Self::Native(_)
            | Self::DeclaredNative { .. }
            | Self::Builtin(_)
            | Self::Overloads(_) => ValueKind::Function,
            #[cfg(feature = "concurrency")]
            Self::Task(_) => ValueKind::Task,
            Self::NativeResource(_) | Self::Uninitialized | Self::Binding { .. } => {
                ValueKind::Unknown
            }
        }
    }
    /// A map that keeps its entries as a shaped map does, for native code to
    /// find that layout in memory by: see `Map::native_probe`.
    #[cfg(feature = "native-hooks")]
    #[doc(hidden)]
    #[must_use]
    pub fn native_shaped_probe() -> Self {
        Self::Map(crate::collections::Map::native_probe())
    }

    #[must_use]
    pub fn string(value: impl Into<Str>) -> Self {
        Self::Str(value.into())
    }

    /// Creates an immutable list value from its logical elements.
    #[must_use]
    pub fn list(values: Vec<Value>) -> Self {
        Self::List(List::from_values(values))
    }

    /// Creates an immutable map value. A repeated key keeps its last value.
    #[must_use]
    pub fn map(entries: Vec<(Value, Value)>) -> Self {
        Self::Map(Map::new(entries))
    }

    #[must_use]
    pub fn is_truthy(&self) -> bool {
        !matches!(self, Self::Nil | Self::Bool(false))
    }

    /// Whether this value is of one of the `kinds`, a set of
    /// [`check_kinds`] bits: what an annotation check of a first-order type
    /// tests. A live module binding is not resolved here; the interpreter
    /// resolves one before testing it.
    #[must_use]
    #[doc(hidden)]
    pub fn has_kind_in(&self, kinds: u32) -> bool {
        use check_kinds as k;
        let kind = match self {
            Self::Nil => k::NIL,
            Self::Bool(_) => k::BOOL,
            Self::Int(_) | Self::Float(_) => k::NUM,
            Self::Str(_) => k::STR,
            Self::Bytes(_) => k::BYTES,
            Self::List(_) => k::LIST,
            Self::Map(_) => k::MAP,
            Self::StructSchema(_) => k::SCHEMA,
            Self::Struct(_) => k::STRUCT,
            Self::Enum(_) => k::ENUM,
            Self::Sink(_) => k::SINK,
            Self::Source(_) => k::SOURCE,
            Self::Closure(_)
            | Self::Native(_)
            | Self::DeclaredNative { .. }
            | Self::Builtin(_)
            | Self::Overloads(_) => k::FUNCTION,
            #[cfg(feature = "concurrency")]
            Self::Task(_) => k::TASK,
            Self::NativeResource(_) => k::RESOURCE,
            Self::Uninitialized | Self::Binding { .. } => 0,
        };
        kinds & kind != 0
    }

    #[must_use]
    pub(crate) fn type_name(&self) -> &'static str {
        match self {
            Self::Uninitialized | Self::Binding { .. } => "binding",
            Self::Nil => "nil",
            Self::Bool(_) => "bool",
            Self::Int(_) | Self::Float(_) => "num",
            Self::Str(_) => "str",
            Self::Bytes(_) => "bytes",
            Self::List(_) => "list",
            Self::Map(_) => "map",
            Self::StructSchema(_) => "struct schema",
            Self::Struct(_) => "struct",
            Self::Enum(_) => "enum",
            Self::Sink(_) => "sink",
            Self::Source(_) => "source",
            Self::Closure(_)
            | Self::Native(_)
            | Self::DeclaredNative { .. }
            | Self::Builtin(_)
            | Self::Overloads(_) => "fn",
            #[cfg(feature = "concurrency")]
            Self::Task(_) => "task",
            Self::NativeResource(_) => "native resource",
        }
    }

    pub(crate) fn resolve(&self) -> Result<Value, String> {
        let Self::Binding { name, cell, .. } = self else {
            return Ok(self.clone());
        };
        let value = cell.borrow().clone();
        if matches!(value, Self::Uninitialized) {
            Err(format!("binding `{name}` is not initialized"))
        } else {
            Ok(value)
        }
    }

    /// A copy of this value as read out of a map. A module's export map
    /// holds its names as live bindings; an initialized `val` can never
    /// change, so it reads as its value, and the reader does not resolve
    /// it again at every use. A `var`, a task variable, and a `val` that
    /// has not run yet (an import cycle) stay bindings.
    #[inline]
    pub(crate) fn read_out(&self) -> Value {
        if let Self::Binding { name, cell } = self
            && name.kind() == crate::variables::BindingKind::Val
        {
            let value = cell.borrow();
            if !matches!(*value, Self::Uninitialized) {
                return value.clone();
            }
        }
        self.clone()
    }

    pub(crate) fn replace_binding(&self, value: Value) -> bool {
        let Self::Binding { cell, .. } = self else {
            return false;
        };
        *cell.borrow_mut() = value;
        true
    }

    pub(crate) fn is_uninitialized_binding(&self) -> bool {
        matches!(self, Self::Binding { cell, .. } if matches!(*cell.borrow(), Self::Uninitialized))
    }
}

#[cfg(test)]
mod tests {
    use super::format::FORMAT_RECURSION;
    use super::*;
    use core::fmt;

    fn binding(kind: crate::variables::BindingKind, value: Value) -> Value {
        Value::Binding {
            name: crate::sync::Code::new(crate::variables::BindingName::new("x".into(), kind)),
            cell: crate::sync::Code::new(crate::sync::SoloCell::new(value)),
        }
    }

    #[test]
    fn a_map_read_gives_an_initialized_val_as_its_value_and_keeps_other_bindings() {
        use crate::variables::BindingKind;
        assert!(matches!(
            binding(BindingKind::Val, Value::Int(3)).read_out(),
            Value::Int(3)
        ));
        for kept in [
            binding(BindingKind::Val, Value::Uninitialized),
            binding(BindingKind::Var, Value::Int(3)),
            binding(BindingKind::TaskVar, Value::Int(3)),
        ] {
            assert!(matches!(kept.read_out(), Value::Binding { .. }));
        }
    }

    #[test]
    fn debug_writes_the_same_form_past_its_recursion_depth() {
        // Lists and maps alternate, each level also holding a leaf, so both
        // the recursive and the work-list writers see every kind of part on
        // each side of `FORMAT_RECURSION`.
        let levels = FORMAT_RECURSION as usize * 3;
        let mut value = Value::Int(0);
        let mut expected = String::from("0");
        for level in 1..=levels {
            if level % 2 == 0 {
                value = Value::list(vec![Value::Int(1), value]);
                expected = format!("[1, {expected}]");
            } else {
                value = Value::map(vec![(Value::string("k"), value)]);
                expected = format!("{{\"k\": {expected}}}");
            }
        }
        assert_eq!(format!("{value:?}"), expected);
        assert_eq!(format!("{value}"), expected);
        assert_eq!(value.fmt_deep_string(), expected);
    }

    impl Value {
        /// This value written by the work-list writer alone.
        fn fmt_deep_string(&self) -> String {
            struct Deep<'a>(&'a Value);
            impl fmt::Display for Deep<'_> {
                fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    self.0.fmt_deep(f)
                }
            }
            Deep(self).to_string()
        }
    }
}
