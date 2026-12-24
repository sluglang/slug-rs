//! Firmware-native providers for the closed descriptor-selected artifact.
//!
//! These callbacks own the selected outputs and read the system timer for the
//! VM lifetime. A program may select only a physical GPIO listed by the board
//! profile; the provider configures it lazily on its first write.

use alloc::{
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use core::cell::RefCell;

use esp_hal::{
    gpio::{AnyPin, Level, Output, OutputConfig, Pin},
    peripherals::Peripherals,
};
use slug_vm::{
    NativeArity, NativeCall, NativeError, NativeModule, NativeOwnedValue, NativeStatus,
    NativeValueKind, NativeValueRef,
    cslug::{ArtifactHost, StaticProvider, StaticProviderError},
};

// Typed C providers selected by the target descriptor, built by `build.rs`.
include!(concat!(env!("OUT_DIR"), "/slug_typed_providers.rs"));

struct GpioState {
    available: RefCell<Vec<(u8, AnyPin<'static>)>>,
    outputs: RefCell<Vec<(u8, Output<'static>)>>,
}

/// Registers the selected GPIO and blocking-delay capabilities with `host`.
///
/// The VM retains claimed outputs as native module state until firmware
/// shutdown; allowed but unused pins remain unconfigured.
///
/// # Errors
///
/// Returns a checked error when the provider set does not exactly match the
/// firmware artifact's foreign contract.
pub fn register(
    host: &ArtifactHost,
    output_pins: Vec<(u8, AnyPin<'static>)>,
) -> Result<(), StaticProviderError> {
    let gpio = NativeModule::new(
        "slug.gpio",
        GpioState {
            available: RefCell::new(output_pins),
            outputs: RefCell::new(Vec::new()),
        },
    )
    .map_err(|error| StaticProviderError::Descriptor(error.to_string()))?;
    let time = NativeModule::new("slug.time", ())
        .map_err(|error| StaticProviderError::Descriptor(error.to_string()))?;
    let builtins = NativeModule::new("slug.builtin", ())
        .map_err(|error| StaticProviderError::Descriptor(error.to_string()))?;
    // Builtins are the artifact's implicit module, not one of its imports,
    // so they register apart from the providers the artifact declares.
    let builtin_functions = vec![
        builtins.function("print", NativeArity::Variadic { minimum: 0 }, print),
        builtins.function("println", NativeArity::Variadic { minimum: 0 }, println),
        builtins.function("len", NativeArity::Exact(1), native_len),
        builtins.function("keys", NativeArity::Exact(1), native_keys),
        builtins.function(
            "chan",
            NativeArity::Range {
                minimum: 0,
                maximum: 1,
            },
            native_channel,
        ),
        builtins.function("close", NativeArity::Exact(1), native_close),
    ]
    .into_iter()
    .collect::<Result<Vec<_>, _>>()
    .map_err(|error| StaticProviderError::Descriptor(error.to_string()))?;
    for function in builtin_functions {
        host.register_builtin(function)
            .map_err(|error| StaticProviderError::Descriptor(error.to_string()))?;
    }
    let mut functions = vec![
        gpio.function("write", NativeArity::Exact(2), gpio_write),
        time.function("monotonicMs", NativeArity::Exact(0), monotonic_ms),
    ]
    .into_iter()
    .collect::<Result<Vec<_>, _>>()
    .map_err(|error| StaticProviderError::Descriptor(error.to_string()))?;
    functions.extend(
        typed_provider_functions()
            .map_err(|error| StaticProviderError::Descriptor(error.to_string()))?,
    );
    host.install_static_providers([StaticProvider::new(functions)])
}

/// `chan(capacity = 0)`: a channel for the VM's tasks.
fn native_channel(call: &mut NativeCall<'_>) -> NativeStatus {
    let capacity = if call.argument_count() == 0 {
        0
    } else {
        match call.argument(0).and_then(NativeValueRef::as_i64) {
            Ok(value) => match usize::try_from(value) {
                Ok(value) => value,
                Err(_) => {
                    return call.raise(NativeError::new(
                        "native.type",
                        "channel capacity must not be negative or too large",
                    ));
                }
            },
            Err(error) => return call.raise(error),
        }
    };
    let channel = call.plain_channel(capacity);
    call.return_value(channel)
}

/// `close(channel)`.
fn native_close(call: &mut NativeCall<'_>) -> NativeStatus {
    if let Err(error) = call.close_channel(0) {
        return call.raise(error);
    }
    call.return_value(NativeOwnedValue::nil())
}

/// Returns each physical GPIO output this board profile permits Slug to claim.
///
/// The explicit list excludes only serial, native USB, and PSRAM pins. It
/// matches the PinPulse Shield light-walk wiring order.
#[must_use]
pub fn safe_output_pins(peripherals: Peripherals) -> Vec<(u8, AnyPin<'static>)> {
    macro_rules! collect_output_pins {
        ($(($pin:literal, $field:ident)),+ $(,)?) => {
            vec![$(($pin, peripherals.$field.degrade())),+]
        };
    }

    crate::capabilities::with_safe_output_pins!(collect_output_pins)
}

fn gpio_write(call: &mut NativeCall<'_>) -> NativeStatus {
    let pin = match call.argument(0).and_then(gpio_pin_from_value) {
        Ok(pin) => pin,
        Err(error) => return call.raise(error),
    };
    let level = match call.argument(1).and_then(NativeValueRef::as_bool) {
        Ok(level) => level,
        Err(error) => return call.raise(error),
    };
    let Some(state) = call.state::<GpioState>() else {
        return call.report_contract_violation("GPIO callback has incompatible module state");
    };
    let write_result = (|| -> Result<(), NativeError> {
        let mut outputs = state.outputs.borrow_mut();
        if let Some((_, output)) = outputs
            .iter_mut()
            .find(|(output_pin, _)| *output_pin == pin)
        {
            output.set_level(level_for(level));
            return Ok(());
        }
        let mut available = state.available.borrow_mut();
        let index = available
            .iter()
            .position(|(output_pin, _)| *output_pin == pin)
            .ok_or_else(|| {
                NativeError::new(
                    "gpio.pin",
                    format!("GPIO output pin {pin} is unavailable on this board"),
                )
            })?;
        let (_, output_pin) = available.swap_remove(index);
        drop(available);
        let mut output = Output::new(output_pin, Level::Low, OutputConfig::default());
        output.set_level(level_for(level));
        outputs.push((pin, output));
        Ok(())
    })();
    if let Err(error) = write_result {
        return call.raise(error);
    }
    esp_println::println!("Slug GPIO {pin} -> {}", if level { "high" } else { "low" });
    call.return_value(NativeOwnedValue::nil())
}

fn gpio_pin_from_value(value: NativeValueRef<'_>) -> Result<u8, NativeError> {
    match value.kind() {
        NativeValueKind::Int => u8::try_from(value.as_i64()?).map_err(|_| invalid_gpio_pin()),
        NativeValueKind::Float => {
            let value = value.as_f64()?;
            if !value.is_finite() || value < 0.0 || value > f64::from(u8::MAX) {
                return Err(invalid_gpio_pin());
            }
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let pin = value as u8;
            if f64::from(pin) != value {
                return Err(invalid_gpio_pin());
            }
            Ok(pin)
        }
        _ => Err(invalid_gpio_pin()),
    }
}

fn invalid_gpio_pin() -> NativeError {
    NativeError::new("gpio.pin", "GPIO pin must be a whole number from 0 to 255")
}

fn print(call: &mut NativeCall<'_>) -> NativeStatus {
    write_output(call, false)
}

fn println(call: &mut NativeCall<'_>) -> NativeStatus {
    write_output(call, true)
}

fn write_output(call: &mut NativeCall<'_>, newline: bool) -> NativeStatus {
    let mut output = String::new();
    for index in 0..call.argument_count() {
        if index > 0 {
            output.push(' ');
        }
        output.push_str(
            &call
                .argument(index)
                .expect("index comes from the argument count")
                .to_display_string(),
        );
    }
    if newline {
        esp_println::println!("{output}");
    } else {
        esp_println::print!("{output}");
    }
    call.return_value(NativeOwnedValue::nil())
}

fn native_len(call: &mut NativeCall<'_>) -> NativeStatus {
    let value = match call.argument(0) {
        Ok(value) => value,
        Err(error) => return call.raise(error),
    };
    let length = match value.kind() {
        NativeValueKind::String => match value.as_str() {
            Ok(value) => value.chars().count(),
            Err(error) => return call.raise(error),
        },
        NativeValueKind::Bytes => match value.as_bytes() {
            Ok(value) => value.len(),
            Err(error) => return call.raise(error),
        },
        NativeValueKind::List | NativeValueKind::Map => {
            value.len().expect("collection kind has a length")
        }
        kind => {
            return call.raise(NativeError::new(
                "native.type",
                format!("`len` expects str, bytes, list, or map, got {kind:?}"),
            ));
        }
    };
    let Ok(length) = i64::try_from(length) else {
        return call.raise(NativeError::new(
            "native.range",
            "`len` result exceeds the supported integer range",
        ));
    };
    call.return_value(NativeOwnedValue::integer(length))
}

/// `slug.time.monotonicMs()`: milliseconds on the system timer the VM's
/// timers read (`main.rs` gives it to `ArtifactHost::set_clock`).
fn monotonic_ms(call: &mut NativeCall<'_>) -> NativeStatus {
    let micros = esp_hal::time::Instant::now()
        .duration_since_epoch()
        .as_micros();
    let Ok(milliseconds) = i64::try_from(micros / 1_000) else {
        return call.raise(NativeError::new(
            "native.range",
            "the monotonic clock exceeds the supported integer range",
        ));
    };
    call.return_value(NativeOwnedValue::integer(milliseconds))
}

const fn level_for(level: bool) -> Level {
    match level {
        true => Level::High,
        false => Level::Low,
    }
}

/// The `keys` builtin: a map's keys, in its enumeration order.
fn native_keys(call: &mut NativeCall<'_>) -> NativeStatus {
    let result = (|| {
        let map = call.argument(0)?;
        if map.kind() != NativeValueKind::Map {
            return Err(NativeError::new(
                "native.type",
                format!("`keys` expects map, got {:?}", map.kind()),
            ));
        }
        let mut keys = Vec::new();
        let mut index = 0;
        while let Some((key, _)) = map.map_get(index)? {
            keys.push(key.to_owned());
            index += 1;
        }
        Ok(NativeOwnedValue::list(keys))
    })();
    match result {
        Ok(keys) => call.return_value(keys),
        Err(error) => call.raise(error),
    }
}
