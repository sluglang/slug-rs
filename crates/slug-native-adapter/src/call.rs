//! One typed call: encode arguments into cells, call the entry, decode the
//! results, and run cleanup.

use alloc::{format, rc::Rc, string::String, vec::Vec};
use core::{cell::OnceCell, ffi::c_void};

use slug_vm::{
    NativeCall, NativeError, NativeOwnedValue, NativeResourceType, NativeStatus, NativeValueKind,
};

use crate::{
    InstallError,
    abi::{Cell, Entry, MAX_CELLS},
    raw,
    signature::CellType,
};

/// How one argument or result cell is encoded.
#[derive(Clone, Debug)]
pub(crate) enum Kind {
    Bool,
    Signed {
        min: i64,
        max: i64,
        name: &'static str,
    },
    Unsigned {
        max: u64,
        name: &'static str,
    },
    F32,
    F64,
    Str,
    Bytes,
    Cstr,
    /// Index into the module's resource slots.
    Handle(usize),
    /// A producer minted from a channel argument.
    Producer,
}

impl Kind {
    pub(crate) fn new(
        cell_type: &CellType,
        resource: impl FnOnce(&str) -> Result<usize, InstallError>,
    ) -> Result<Self, InstallError> {
        Ok(match cell_type {
            CellType::Bool => Self::Bool,
            CellType::Signed { min, max, name } => Self::Signed {
                min: *min,
                max: *max,
                name,
            },
            CellType::Unsigned { max, name } => Self::Unsigned { max: *max, name },
            CellType::F32 => Self::F32,
            CellType::F64 => Self::F64,
            CellType::Str => Self::Str,
            CellType::Bytes => Self::Bytes,
            CellType::Cstr => Self::Cstr,
            CellType::Handle(name) => Self::Handle(resource(name)?),
            CellType::Producer => Self::Producer,
        })
    }
}

pub(crate) struct RuntimeBinding {
    /// `module.function`, for diagnostics.
    pub qualified: String,
    pub entry: Entry,
    pub arguments: Vec<Kind>,
    /// The C result, if any, then each `out` value.
    pub results: Vec<Kind>,
    /// Argument index of the handle an explicit close consumes.
    pub close: Option<usize>,
    /// Results return to Slug as a list because the binding has `out` values.
    pub list: bool,
    /// A NULL `cstr` return fails with `native.type` instead of becoming nil.
    pub reject_null_text: alloc::sync::Arc<core::sync::atomic::AtomicBool>,
}

pub(crate) struct ResourceSlot {
    pub resource_type: NativeResourceType<Handle>,
    pub release: Entry,
    pub release_results: usize,
}

/// A typed module's state. Forks on other threads may call its functions,
/// so after install it is only read, through shared references, never
/// counted or changed, but for the atomic `activity` and each binding's
/// `reject_null_text`: what makes it safe to declare thread-safe.
pub(crate) struct ModuleState {
    pub bindings: Vec<Rc<RuntimeBinding>>,
    pub resources: Rc<OnceCell<Rc<[ResourceSlot]>>>,
    pub activity: crate::Activity,
}

/// A native handle owned by a Slug resource. `address` is `None` once an
/// explicit close has consumed it, so release never runs twice.
pub(crate) struct Handle {
    address: Option<usize>,
    release: Entry,
    release_results: usize,
}

impl Handle {
    /// The VM's close callback: release a still-open handle at most once.
    pub(crate) fn close(&mut self) {
        if let Some(address) = self.address.take() {
            let arguments = [Cell::pointer(address, 0)];
            let mut results = [Cell::default(); MAX_CELLS];
            // The release result and status are ignored by design.
            raw::invoke(
                self.release,
                &arguments,
                &mut results[..self.release_results],
                |_, _| (),
            );
        }
    }

    pub(crate) fn destroy(mut self) {
        self.close();
    }
}

enum Failure {
    Boundary(NativeError),
    Contract(String),
}

impl From<NativeError> for Failure {
    fn from(error: NativeError) -> Self {
        Self::Boundary(error)
    }
}

/// The callback registered for every Slug-visible typed binding.
pub(crate) fn call_binding(call: &mut NativeCall<'_>) -> NativeStatus {
    if call
        .state::<ModuleState>()
        .is_some_and(|state| state.activity.is_inactive())
    {
        return call.raise(NativeError::new(
            "native.plugin_inactive",
            "typed native library is no longer active",
        ));
    }
    let Some((binding, resources)) = binding(call) else {
        return call.report_contract_violation("typed native binding has no adapter state");
    };
    match run(call, binding, resources) {
        Ok(value) => call.return_value(value),
        Err(Failure::Boundary(error)) => call.raise(error),
        Err(Failure::Contract(message)) => call.report_contract_violation(message),
    }
}

/// The binding and resource slots of this call, borrowed from the module
/// state rather than counted: forks on several threads call the same binding
/// at once, and the state is only read after install.
fn binding<'call>(
    call: &NativeCall<'call>,
) -> Option<(&'call RuntimeBinding, &'call [ResourceSlot])> {
    let state = call.state::<ModuleState>()?;
    let index = call.member_key()?.parse::<usize>().ok()?;
    Some((state.bindings.get(index)?, state.resources.get()?))
}

fn run(
    call: &mut NativeCall<'_>,
    binding: &RuntimeBinding,
    resources: &[ResourceSlot],
) -> Result<NativeOwnedValue, Failure> {
    // Install guarantees these; checking keeps a broken invariant from
    // panicking the host.
    if binding.arguments.len() > MAX_CELLS || binding.results.len() > MAX_CELLS {
        return Err(Failure::Contract(format!(
            "`{}` exceeds the cell limit",
            binding.qualified
        )));
    }
    let close = match explicit_close(call, binding, resources)? {
        // Explicit close is idempotent: no native call, every result nil.
        Some(None) => return Ok(nil_results(binding)),
        Some(Some(open)) => Some(open),
        None => None,
    };

    let mut arguments = [Cell::default(); MAX_CELLS];
    let mut texts = Vec::new();
    let mut producers = Vec::new();
    for (index, kind) in binding.arguments.iter().enumerate() {
        match encode(call, index, kind, resources, &mut texts, &mut producers) {
            Ok(encoded) => arguments[index] = encoded,
            Err(failure) => {
                // The call never reaches C, so no producer was handed over.
                producers.into_iter().for_each(raw::release_producer);
                return Err(failure);
            }
        }
    }
    if let Some((index, resource_type)) = close {
        // Take the handle so the VM's close callback does not release it.
        call.with_resource(index, resource_type, |handle| handle.address.take())?;
    }
    let mut results = [Cell::default(); MAX_CELLS];
    let outcome = raw::invoke(
        binding.entry,
        &arguments[..binding.arguments.len()],
        &mut results[..binding.results.len()],
        |status, cells| {
            if status != 0 {
                return Err(Failure::Contract(format!(
                    "typed native shim for `{}` failed with status {status}",
                    binding.qualified
                )));
            }
            // Decoding runs before the shim's cleanup, so text is copied first.
            collect_results(call, binding, resources, cells)
        },
    );
    drop(texts);
    if let Some((index, resource_type)) = close {
        call.close_resource(index, resource_type)?;
    }
    outcome
}

/// Decodes result cells straight into the Slug result. A single result needs
/// no collection; a list result allocates only the list itself. Every handle
/// is wrapped even after a decode failure, so dropping it releases it.
fn collect_results(
    call: &mut NativeCall<'_>,
    binding: &RuntimeBinding,
    resources: &[ResourceSlot],
    cells: &[Cell],
) -> Result<NativeOwnedValue, Failure> {
    let mut failure = None;
    if !binding.list {
        let Some((result, kind)) = cells.first().zip(binding.results.first()) else {
            return Ok(NativeOwnedValue::nil());
        };
        if binding
            .reject_null_text
            .load(core::sync::atomic::Ordering::Acquire)
            && matches!(kind, Kind::Cstr)
            && result.address() == 0
        {
            return Err(NativeError::new(
                "native.type",
                format!("`{}` returned NULL for a `str` result", binding.qualified),
            )
            .into());
        }
        let value = wrap(call, resources, decode(*result, kind), &mut failure)?;
        return failure.map_or(Ok(value), |error| Err(error.into()));
    }
    let mut values = Vec::with_capacity(cells.len());
    for (result, kind) in cells.iter().zip(&binding.results) {
        values.push(wrap(call, resources, decode(*result, kind), &mut failure)?);
    }
    failure.map_or_else(
        || Ok(NativeOwnedValue::list(values)),
        |error| Err(error.into()),
    )
}

/// Turns one decoded cell into a Slug value, creating the resource for a
/// handle. A decode failure becomes `nil` and is kept as the call's failure.
fn wrap(
    call: &mut NativeCall<'_>,
    resources: &[ResourceSlot],
    decoded: Decoded,
    failure: &mut Option<NativeError>,
) -> Result<NativeOwnedValue, Failure> {
    Ok(match decoded {
        Decoded::Value(value) => value,
        Decoded::Handle(address, slot) => {
            let slot = resource_slot(resources, slot)?;
            call.resource(
                &slot.resource_type,
                Handle {
                    address: Some(address),
                    release: slot.release,
                    release_results: slot.release_results,
                },
            )?
        }
        Decoded::Error(error) => {
            failure.get_or_insert(error);
            NativeOwnedValue::nil()
        }
    })
}

/// For a binding that closes a handle, returns `Some(None)` when the handle is
/// already closed, or `Some(Some((index, type)))` when it is open.
#[allow(clippy::type_complexity)]
fn explicit_close<'r>(
    call: &NativeCall<'_>,
    binding: &RuntimeBinding,
    resources: &'r [ResourceSlot],
) -> Result<Option<Option<(usize, &'r NativeResourceType<Handle>)>>, Failure> {
    let Some(index) = binding.close else {
        return Ok(None);
    };
    let Some(Kind::Handle(slot)) = binding.arguments.get(index) else {
        return Err(Failure::Contract(format!(
            "`{}` closes a parameter that is not a handle",
            binding.qualified
        )));
    };
    let resource_type = &resource_slot(resources, *slot)?.resource_type;
    match call.with_resource(index, resource_type, |handle| handle.address) {
        Ok(Some(_)) => Ok(Some(Some((index, resource_type)))),
        Ok(None) => Ok(Some(None)),
        Err(error) if error.code() == "native.resource_closed" => Ok(Some(None)),
        Err(error) => Err(error.into()),
    }
}

fn nil_results(binding: &RuntimeBinding) -> NativeOwnedValue {
    if binding.list {
        NativeOwnedValue::list(
            binding
                .results
                .iter()
                .map(|_| NativeOwnedValue::nil())
                .collect(),
        )
    } else {
        NativeOwnedValue::nil()
    }
}

fn encode(
    call: &NativeCall<'_>,
    index: usize,
    kind: &Kind,
    resources: &[ResourceSlot],
    texts: &mut Vec<Vec<u8>>,
    producers: &mut Vec<usize>,
) -> Result<Cell, Failure> {
    let argument = call.argument(index)?;
    Ok(match kind {
        Kind::Bool => Cell::unsigned(u64::from(argument.as_bool()?)),
        Kind::Signed { min, max, name } => {
            let value = argument.as_i64()?;
            if value < *min || value > *max {
                return Err(out_of_range(index, name, value).into());
            }
            Cell::signed(value)
        }
        Kind::Unsigned { max, name } => {
            let value = argument.as_i64()?;
            match u64::try_from(value) {
                Ok(unsigned) if unsigned <= *max => Cell::unsigned(unsigned),
                _ => return Err(out_of_range(index, name, value).into()),
            }
        }
        Kind::F32 => {
            let value = number(call, index)?;
            if value.is_finite() && value.abs() > f64::from(f32::MAX) {
                return Err(out_of_range(index, "f32", value).into());
            }
            Cell::float(value)
        }
        Kind::F64 => Cell::float(number(call, index)?),
        Kind::Str => {
            let text = argument.as_str()?;
            Cell::pointer(text.as_ptr().expose_provenance(), text.len() as u64)
        }
        Kind::Bytes => {
            let bytes = argument.as_bytes()?;
            Cell::pointer(bytes.as_ptr().expose_provenance(), bytes.len() as u64)
        }
        Kind::Cstr => {
            let text = argument.as_str()?;
            if text.as_bytes().contains(&0) {
                return Err(NativeError::new(
                    "native.interior_nul",
                    format!("argument {index} contains a NUL byte"),
                )
                .into());
            }
            let mut copy = Vec::with_capacity(text.len() + 1);
            copy.extend_from_slice(text.as_bytes());
            copy.push(0);
            // The copy's heap buffer does not move when `texts` grows.
            let address = copy.as_ptr().expose_provenance();
            texts.push(copy);
            Cell::pointer(address, 0)
        }
        Kind::Producer => {
            let address = raw::mint_producer(call.producer(index)?);
            producers.push(address);
            Cell::pointer(address, 0)
        }
        Kind::Handle(slot) => {
            let address = call
                .with_resource(
                    index,
                    &resource_slot(resources, *slot)?.resource_type,
                    |handle| handle.address,
                )?
                .ok_or_else(|| {
                    NativeError::new("native.resource_closed", "native resource is closed")
                })?;
            Cell::pointer(address, 0)
        }
    })
}

fn resource_slot(resources: &[ResourceSlot], slot: usize) -> Result<&ResourceSlot, Failure> {
    resources
        .get(slot)
        .ok_or_else(|| Failure::Contract(format!("resource slot {slot} is not installed")))
}

/// A Slug `num`: an integer or a float.
fn number(call: &NativeCall<'_>, index: usize) -> Result<f64, NativeError> {
    let argument = call.argument(index)?;
    match argument.kind() {
        #[allow(clippy::cast_precision_loss)] // C receives the nearest float
        NativeValueKind::Int => Ok(argument.as_i64()? as f64),
        _ => argument.as_f64(),
    }
}

fn out_of_range(index: usize, name: &str, value: impl core::fmt::Display) -> NativeError {
    NativeError::new(
        "native.range",
        format!("argument {index} value {value} does not fit `{name}`"),
    )
}

enum Decoded {
    Value(NativeOwnedValue),
    Handle(usize, usize),
    Error(NativeError),
}

fn decode(cell: Cell, kind: &Kind) -> Decoded {
    if matches!(kind, Kind::Cstr | Kind::Str | Kind::Bytes | Kind::Handle(_)) && cell.address() == 0
    {
        return Decoded::Value(NativeOwnedValue::nil());
    }
    let value = match kind {
        Kind::Bool => NativeOwnedValue::boolean(cell.word != 0),
        Kind::Signed { .. } => NativeOwnedValue::integer(cell.as_signed()),
        Kind::Unsigned { name, .. } => match i64::try_from(cell.word) {
            Ok(value) => NativeOwnedValue::integer(value),
            Err(_) => {
                return Decoded::Error(NativeError::new(
                    "native.range",
                    format!(
                        "`{name}` result {} exceeds the Slug integer range",
                        cell.word
                    ),
                ));
            }
        },
        Kind::F32 | Kind::F64 => NativeOwnedValue::float(cell.as_float()),
        Kind::Cstr | Kind::Str => match raw::copy_bytes(cell).map(String::from_utf8) {
            Some(Ok(text)) => NativeOwnedValue::string(text),
            Some(Err(_)) => {
                return Decoded::Error(NativeError::new(
                    "native.encoding",
                    "text result is not valid UTF-8",
                ));
            }
            None => {
                return Decoded::Error(NativeError::new(
                    "native.range",
                    "text result is too long for this platform",
                ));
            }
        },
        Kind::Bytes => match raw::copy_bytes(cell) {
            Some(bytes) => NativeOwnedValue::bytes(bytes),
            None => {
                return Decoded::Error(NativeError::new(
                    "native.range",
                    "bytes result is too long for this platform",
                ));
            }
        },
        Kind::Handle(slot) => return Decoded::Handle(cell.address(), *slot),
        // Rejected as a result when the signature is parsed.
        Kind::Producer => NativeOwnedValue::nil(),
    };
    Decoded::Value(value)
}

#[allow(dead_code)]
const fn assert_cell_layout() {
    assert!(core::mem::size_of::<Cell>() == 16);
    assert!(core::mem::size_of::<*const c_void>() <= 8);
}
const _: () = assert_cell_layout();
