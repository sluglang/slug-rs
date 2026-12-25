//! Dropping values without recursion: the work list a deep value is
//! dismantled with, and the guarded drops containers use.

use crate::sync::Rc;
use alloc::vec::Vec;
#[cfg(not(target_os = "none"))]
use core::cell::RefCell;

use super::Value;
use super::globals::BindingCell;

/// Drops `values`, which a list's or a struct's storage holds.
pub(crate) fn drop_values(values: &mut Vec<Value>) {
    guarded_drop(core::mem::take(values), |values, deferred| {
        deferred.extend(values);
    });
}

/// How many containers a drop goes inside each other before it defers what
/// it reaches.
#[cfg(not(target_os = "none"))]
pub(super) const DROP_DEPTH: u32 = 128;

#[cfg(not(target_os = "none"))]
std::thread_local! {
    /// How many container drops this thread is inside.
    static DROPPING: core::cell::Cell<u32> = const { core::cell::Cell::new(0) };
    /// What drops deeper than [`DROP_DEPTH`] left for the outermost one.
    static DEFERRED: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
}

/// Drops a container's `items`, which `spill` turns into values. A drop
/// recurses into nested containers as a vector's does, at a cost per
/// container rather than per element; past [`DROP_DEPTH`] it sets what it
/// reaches aside, and the outermost drop frees that in batches, each as
/// shallow, so a value nested deeper than the native stack can hold is
/// still dropped.
#[cfg(not(target_os = "none"))]
pub(crate) fn guarded_drop<T>(items: Vec<T>, spill: impl FnOnce(Vec<T>, &mut Vec<Value>)) {
    if items.is_empty() {
        return;
    }
    // A thread being torn down drops as a vector does.
    let Ok(depth) = DROPPING.try_with(core::cell::Cell::get) else {
        return;
    };
    if depth >= DROP_DEPTH {
        DEFERRED.with(|deferred| spill(items, &mut deferred.borrow_mut()));
        return;
    }
    DROPPING.with(|dropping| dropping.set(depth + 1));
    drop(items);
    if depth == 0 {
        loop {
            let batch = DEFERRED.with(|deferred| core::mem::take(&mut *deferred.borrow_mut()));
            if batch.is_empty() {
                break;
            }
            drop(batch);
        }
    }
    DROPPING.with(|dropping| dropping.set(depth));
}

/// [`guarded_drop`] on a freestanding build, which has no thread-locals:
/// it takes apart the nested values it alone holds with [`dismantle`].
#[cfg(target_os = "none")]
pub(crate) fn guarded_drop<T>(items: Vec<T>, spill: impl FnOnce(Vec<T>, &mut Vec<Value>)) {
    let mut values = Vec::new();
    spill(items, &mut values);
    if values.iter().any(Value::holds_values) {
        dismantle(values);
    }
}

/// Drops `pending` and everything in it that nothing else holds, taking
/// nested lists, maps, and structs apart one at a time from a stack of its
/// own, so the native stack does not grow with the value's depth.
pub(crate) fn dismantle(mut pending: Vec<Value>) {
    while let Some(value) = pending.pop() {
        match value {
            Value::List(list) => list.release_into(&mut pending),
            Value::Map(map) => map.release_into(&mut pending),
            Value::Struct(mut value) => {
                if let Some(value) = Rc::get_mut(&mut value) {
                    let fields = core::mem::replace(&mut value.fields, crate::collections::Map::from_unique(Vec::new()));
                    fields.release_into(&mut pending);
                }
            }
            Value::Closure(mut closure) => {
                if let Some(closure) = crate::sync::Code::get_mut(&mut closure) {
                    release_captures(core::mem::take(&mut closure.captures), &mut pending);
                }
            }
            _ => {}
        }
    }
}

/// Hands the values of the capture cells a closure alone holds to
/// `pending`, for [`dismantle`] or a deferred drop.
pub(super) fn release_captures(captures: Vec<BindingCell>, pending: &mut Vec<Value>) {
    for mut cell in captures {
        if let Some(cell) = crate::sync::Code::get_mut(&mut cell) {
            pending.push(core::mem::replace(&mut *cell.borrow_mut(), Value::Nil));
        }
    }
}

/// Drops `value` with the work list freestanding builds use, which hosted
/// builds otherwise do not: for tests, which cannot run on a freestanding
/// build, to exercise it on a deep value.
#[doc(hidden)]
pub fn drop_with_work_list(value: Value) {
    dismantle(alloc::vec![value]);
}
