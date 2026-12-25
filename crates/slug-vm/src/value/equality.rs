//! Equality on values: shallow and deep comparison, bounded by a step
//! budget, and how module bindings inside values are read.

use crate::sync::Rc;

use super::Value;
use super::globals::BindingCell;
use super::structs::StructSchema;

/// How deep one comparison recurses, through containers and module
/// bindings, before it goes on with a stack of its own: a value nested
/// deeper than the native stack can hold still compares, and one that
/// reaches itself through a module variable still ends.
pub(super) const NESTING_LIMIT: u32 = 64;

/// How many steps through containers and bindings one comparison takes
/// before it goes on with pair tracking, so that values sharing their parts
/// many times over compare in time bounded by their size.
pub(super) const STEP_BUDGET: u32 = 4096;

/// How an equality reads a module binding it meets inside a value: as the
/// task comparing sees it, which in a fork is its snapshot.
pub(crate) type BindingReader<'a> =
    &'a dyn Fn(&BindingCell, &crate::variables::BindingName) -> Value;

/// The reader `==` on values uses outside a VM: the running task's view,
/// recorded per thread on hosted builds, or the binding itself.
pub(crate) fn running_reader(cell: &BindingCell, name: &crate::variables::BindingName) -> Value {
    #[cfg(feature = "concurrency")]
    return crate::vm::seen_binding(cell, name);
    #[cfg(not(feature = "concurrency"))]
    {
        let _ = name;
        cell.borrow().clone()
    }
}

/// A module binding's value for a comparison: a `val` reads the same to
/// every task; a variable is read through `read`.
pub(super) fn compared_binding(
    cell: &BindingCell,
    name: &crate::variables::BindingName,
    read: BindingReader<'_>,
) -> Value {
    if name.kind() == crate::variables::BindingKind::Val {
        cell.borrow().clone()
    } else {
        read(cell, name)
    }
}

/// What a comparison of two containers is known by, so that the deep
/// phase compares each pair once.
pub(super) type ComparedPair = (u8, (usize, u32, u32), (usize, u32, u32));

impl Value {
    /// Whether dropping this value may drop others nested in it.
    #[cfg_attr(not(target_os = "none"), allow(dead_code))]
    pub(crate) fn holds_values(&self) -> bool {
        matches!(
            self,
            Self::List(_) | Self::Map(_) | Self::Struct(_) | Self::Closure(_)
        )
    }

    /// Whether `self` equals `other`, reading each module binding inside
    /// either through `read`. The comparison first recurses, which is fast
    /// for ordinary values; one that nests deeper than [`NESTING_LIMIT`] or
    /// takes more than [`STEP_BUDGET`] steps through containers and
    /// bindings, as two values sharing their parts many times over can,
    /// starts again in the deep phase, whose work is bounded by the values'
    /// size, however their parts are shared.
    pub(crate) fn equals_with(&self, other: &Self, read: BindingReader<'_>) -> bool {
        let mut steps = 0;
        self.equals_shallow(other, read, 0, &mut steps)
            .unwrap_or_else(|| self.equals_deep(other, read))
    }

    /// The shallow phase: the answer, or `None` past either limit.
    pub(super) fn equals_shallow(
        &self,
        other: &Self,
        read: BindingReader<'_>,
        nesting: u32,
        steps: &mut u32,
    ) -> Option<bool> {
        if nesting >= NESTING_LIMIT {
            return None;
        }
        let nesting = nesting + 1;
        let mut step = || {
            *steps += 1;
            (*steps <= STEP_BUDGET).then_some(())
        };
        Some(match (self, other) {
            (Self::Binding { cell, .. }, Self::Binding { cell: other, .. })
                if crate::sync::Code::ptr_eq(cell, other) =>
            {
                true
            }
            (Self::Binding { cell, name }, value) | (value, Self::Binding { cell, name }) => {
                step()?;
                return compared_binding(cell, name, read)
                    .equals_shallow(value, read, nesting, steps);
            }
            (Self::List(a), Self::List(b)) => {
                if a.identity() == b.identity() {
                    return Some(true);
                }
                step()?;
                if a.len() != b.len() {
                    return Some(false);
                }
                for (a, b) in a.iter().zip(b.iter()) {
                    if !a.equals_shallow(b, read, nesting, steps)? {
                        return Some(false);
                    }
                }
                true
            }
            (Self::Overloads(a), Self::Overloads(b)) => {
                step()?;
                if a.len() != b.len() {
                    return Some(false);
                }
                for (a, b) in a.iter().zip(b.iter()) {
                    if !a.equals_shallow(b, read, nesting, steps)? {
                        return Some(false);
                    }
                }
                true
            }
            (Self::Map(a), Self::Map(b)) => {
                if a.identity() == b.identity() {
                    return Some(true);
                }
                step()?;
                if a.len() != b.len() {
                    return Some(false);
                }
                for (key, value) in a.iter() {
                    let Some(other) = b.get(key) else {
                        return Some(false);
                    };
                    if !value.equals_shallow(other, read, nesting, steps)? {
                        return Some(false);
                    }
                }
                true
            }
            (Self::Struct(a), Self::Struct(b)) => {
                if !StructSchema::same(&a.schema, &b.schema) || a.fields.len() != b.fields.len() {
                    return Some(false);
                }
                step()?;
                for ((_, a), (_, b)) in a.fields.iter().zip(b.fields.iter()) {
                    if !a.equals_shallow(b, read, nesting, steps)? {
                        return Some(false);
                    }
                }
                true
            }
            _ => self.equals_leaf(other),
        })
    }

    /// The deep phase of a comparison: the same rules, with a stack of its
    /// own, comparing each pair of containers once. A pair met again is
    /// taken as equal, which is what it is unless something else in the
    /// comparison differs.
    pub(super) fn equals_deep(&self, other: &Self, read: BindingReader<'_>) -> bool {
        let mut pending = alloc::vec![(self.clone(), other.clone())];
        let mut compared: crate::platform::HashSet<ComparedPair> = crate::platform::HashSet::new();
        while let Some((left, right)) = pending.pop() {
            match (&left, &right) {
                (Self::Binding { cell, .. }, Self::Binding { cell: other, .. })
                    if crate::sync::Code::ptr_eq(cell, other) => {}
                (Self::Binding { cell, name }, value) | (value, Self::Binding { cell, name }) => {
                    pending.push((compared_binding(cell, name, read), value.clone()));
                }
                (Self::List(a), Self::List(b)) => {
                    if a.identity() == b.identity()
                        || !compared.insert((0, a.identity(), b.identity()))
                    {
                        continue;
                    }
                    if a.len() != b.len() {
                        return false;
                    }
                    pending.extend(a.iter().cloned().zip(b.iter().cloned()));
                }
                (Self::Overloads(a), Self::Overloads(b)) => {
                    if a.len() != b.len() {
                        return false;
                    }
                    pending.extend(a.iter().cloned().zip(b.iter().cloned()));
                }
                (Self::Map(a), Self::Map(b)) => {
                    let pair = (1, (a.identity(), 0, 0), (b.identity(), 0, 0));
                    if a.identity() == b.identity() || !compared.insert(pair) {
                        continue;
                    }
                    if a.len() != b.len() {
                        return false;
                    }
                    for (key, value) in a.iter() {
                        let Some(other) = b.get(key) else {
                            return false;
                        };
                        pending.push((value.clone(), other.clone()));
                    }
                }
                (Self::Struct(a), Self::Struct(b)) => {
                    if !StructSchema::same(&a.schema, &b.schema) || a.fields.len() != b.fields.len()
                    {
                        return false;
                    }
                    let pair = (
                        2,
                        (Rc::as_ptr(a) as usize, 0, 0),
                        (Rc::as_ptr(b) as usize, 0, 0),
                    );
                    if Rc::ptr_eq(a, b) || !compared.insert(pair) {
                        continue;
                    }
                    pending.extend(a.fields.iter().map(|entry| entry.1.clone()).zip(b.fields.iter().map(|entry| entry.1.clone())));
                }
                _ => {
                    if !left.equals_leaf(&right) {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Equality of values that hold no others: containers and bindings are
    /// compared by the phases above, and are never equal here.
    #[allow(clippy::float_cmp, reason = "Slug's equality is exact")]
    pub(super) fn equals_leaf(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Uninitialized, Self::Uninitialized) | (Self::Nil, Self::Nil) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a == b,
            (Self::Int(a), Self::Float(b)) | (Self::Float(b), Self::Int(a)) => {
                int_equals_float(*a, *b)
            }
            (Self::Str(a), Self::Str(b)) => a == b,
            (Self::Bytes(a), Self::Bytes(b)) => a == b,
            (Self::StructSchema(a), Self::StructSchema(b)) => StructSchema::same(a, b),
            (Self::Enum(a), Self::Enum(b)) => a == b,
            (Self::Sink(a), Self::Sink(b)) | (Self::Source(a), Self::Source(b)) => Rc::ptr_eq(a, b),
            (Self::Closure(a), Self::Closure(b)) => crate::sync::Code::ptr_eq(a, b),
            #[cfg(feature = "concurrency")]
            (Self::Task(a), Self::Task(b)) => Rc::ptr_eq(a, b),
            (Self::Native(a), Self::Native(b)) => a.same_function(b),
            (
                Self::DeclaredNative { function: left, .. },
                Self::DeclaredNative {
                    function: right, ..
                },
            ) => left.same_function(right),
            (Self::NativeResource(a), Self::NativeResource(b)) => Rc::ptr_eq(a, b),
            (Self::Builtin(a), Self::Builtin(b)) => a == b,
            _ => false,
        }
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        self.equals_with(other, &running_reader)
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::float_cmp,
    reason = "the range and integral-value checks make the conversion exact"
)]
pub(super) fn int_equals_float(integer: i64, float: f64) -> bool {
    float.is_finite()
        && float >= i64::MIN as f64
        && float < -(i64::MIN as f64)
        && (float as i64) as f64 == float
        && float as i64 == integer
}
