//! Module globals: the global table, its version, the per-program slot
//! cache, and binding cells.

use crate::sync::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::platform::NameMap;

use super::Value;

/// Shared storage for a lexical binding captured by one or more closures.
pub(crate) type BindingCell = crate::sync::Code<crate::sync::SoloCell<Value>>;

pub(crate) type GlobalEnvironment = crate::sync::Code<crate::sync::SoloCell<GlobalTable>>;

pub(crate) fn global_environment() -> GlobalEnvironment {
    crate::sync::Code::new(crate::sync::SoloCell::new(GlobalTable::default()))
}

/// Global bindings stored in definition order behind a name index.
///
/// Bindings are never removed, so a slot stays valid for the table's lifetime
/// once a name resolves to it; redefining a name replaces its value in place.
/// This lets compiled code cache a slot per global name instead of hashing
/// the name on every read.
#[derive(Clone, Debug, Default)]
pub(crate) struct GlobalTable {
    pub(super) slots: NameMap<u32>,
    pub(super) entries: Vec<(String, Value)>,
    /// Changed whenever an entry is, for native code that caches what a
    /// name resolves to.
    #[cfg(feature = "native-hooks")]
    pub(super) version: GlobalVersion,
}

/// A global table's stamp: unique across the process, so a table at a
/// freed table's address never matches what native code cached for it.
#[cfg(feature = "native-hooks")]
#[derive(Debug)]
pub(crate) struct GlobalVersion(pub(super) core::sync::atomic::AtomicU64);

#[cfg(feature = "native-hooks")]
pub(super) static NEXT_GLOBAL_VERSION: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(1);

#[cfg(feature = "native-hooks")]
impl GlobalVersion {
    pub(super) fn fresh() -> u64 {
        NEXT_GLOBAL_VERSION.fetch_add(1, core::sync::atomic::Ordering::Relaxed)
    }

    pub(super) fn change(&self) {
        self.0
            .store(Self::fresh(), core::sync::atomic::Ordering::Release);
    }

    pub(crate) fn get(&self) -> &core::sync::atomic::AtomicU64 {
        &self.0
    }
}

#[cfg(feature = "native-hooks")]
impl Default for GlobalVersion {
    fn default() -> Self {
        Self(core::sync::atomic::AtomicU64::new(Self::fresh()))
    }
}

#[cfg(feature = "native-hooks")]
impl Clone for GlobalVersion {
    /// A copied table is another table, with its own stamp.
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl GlobalTable {
    pub(crate) fn slot(&self, name: &str) -> Option<u32> {
        self.slots.get(name).copied()
    }

    /// The value in a slot that `slot` returned for this table.
    #[inline]
    pub(crate) fn value(&self, slot: u32) -> &Value {
        &self.entries[slot as usize].1
    }

    /// Moves the plain entry in `slot` into a binding cell of `kind`, so
    /// assigning the variable later changes the cell and never the table,
    /// which forks on other threads may be reading. A binding cell already
    /// there is marked as `kind` and returned.
    #[cfg(feature = "concurrency")]
    pub(crate) fn bind_variable(
        &mut self,
        slot: u32,
        kind: crate::variables::BindingKind,
    ) -> Option<BindingCell> {
        #[cfg(feature = "native-hooks")]
        self.version.change();
        let (name, value) = self.entries.get_mut(slot as usize)?;
        if let Value::Binding { name, cell } = value {
            name.set_kind(kind);
            return Some(cell.clone());
        }
        let cell = binding_cell(core::mem::replace(value, Value::Nil));
        *value = Value::Binding {
            name: crate::sync::Code::new(crate::variables::BindingName::new(name.clone(), kind)),
            cell: cell.clone(),
        };
        Some(cell)
    }

    pub(crate) fn get(&self, name: &str) -> Option<&Value> {
        self.slot(name).map(|slot| self.value(slot))
    }

    pub(crate) fn contains_key(&self, name: &str) -> bool {
        self.slots.contains_key(name)
    }

    /// Binds `name`, replacing the value of an existing binding in place.
    pub(crate) fn insert(&mut self, name: String, value: Value) {
        #[cfg(feature = "native-hooks")]
        self.version.change();
        if let Some(slot) = self.slot(&name) {
            self.entries[slot as usize].1 = value;
        } else {
            let slot = u32::try_from(self.entries.len()).expect("too many global bindings");
            self.slots.insert(name.clone(), slot);
            self.entries.push((name, value));
        }
    }

    /// Binds `name` only if it is not already bound.
    pub(crate) fn insert_if_absent(&mut self, name: String, value: impl FnOnce() -> Value) {
        if !self.contains_key(&name) {
            self.insert(name, value());
        }
    }

    /// The table's stamp, which changes with any entry.
    #[cfg(feature = "native-hooks")]
    pub(crate) fn version(&self) -> &core::sync::atomic::AtomicU64 {
        self.version.get()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&String, &Value)> {
        self.entries.iter().map(|(name, value)| (name, value))
    }
}

impl Extend<(String, Value)> for GlobalTable {
    fn extend<I: IntoIterator<Item = (String, Value)>>(&mut self, entries: I) {
        for (name, value) in entries {
            self.insert(name, value);
        }
    }
}

/// One cached `GlobalTable` slot per global name of a program, filled on the
/// first read of each name. Valid only for one program and one environment.
pub(crate) type GlobalSlots = Rc<[crate::sync::Hint]>;

/// A `GlobalSlots` entry whose name has not been resolved yet.
pub(crate) const UNRESOLVED_GLOBAL: u32 = u32::MAX;

pub(crate) fn global_slots(program: &crate::Program) -> GlobalSlots {
    (0..program.global_name_count())
        .map(|_| crate::sync::Hint::new(UNRESOLVED_GLOBAL))
        .collect()
}

pub(crate) fn binding_cell(value: Value) -> BindingCell {
    crate::sync::Code::new(crate::sync::SoloCell::new(value))
}

pub(crate) fn module_binding(name: impl Into<String>) -> Value {
    let name = crate::sync::Code::new(crate::variables::BindingName::new(
        name.into(),
        crate::variables::BindingKind::default(),
    ));
    Value::Binding {
        name,
        cell: binding_cell(Value::Uninitialized),
    }
}
