# Slug ESP32-S3 VM proof of concept

This standalone package cross-compiles
[`programs/blink.slug`](programs/blink.slug) and the selected
`slug-embedded` source contracts through a desktop build dependency into a
closed version-1 `.cslug` artifact in `OUT_DIR`. Firmware embeds, bounds-checks,
and executes that artifact through the shared `no_std + alloc` VM on an
ESP32-S3. It exposes a bounded set of safe, push-pull GPIO outputs and the
system timer as `slug.time.monotonicMs`; `slug.time.sleepMs` waits on the VM's
timers, so it parks only the calling task. It links neither the source frontend nor a desktop
loader. It is not a member of the desktop Cargo workspace.

`slug.gpio.write(pin, level)` uses physical GPIO numbers. The PinPulse
profile permits the 29 outputs in its light-walk order: GPIO 4--7, 15--18, 8,
3, 46, 9--14, 1, 2, 42, 41, 40, 39, 38, 0, 45, 48, 47, and 21. Serial GPIO 43/44, native
USB GPIO 19/20, and PSRAM GPIO 35--37 remain unavailable. Outputs are
configured only on first write. The default program initializes every selected
output low, chases one LED at a time, lights all LEDs, and clears them.

The firmware also provides the `slug.builtin` surface: implicit and explicit
`print`, `println`, `len`, `keys`, `chan`, and `close`, plus `Error`.
Diagnostic output uses the ESP serial stream. Tasks run cooperatively on one
core: `spawn`, channels, `select`, and timers (`select { after }`), which read
the ESP32-S3 system timer that `main.rs` gives the VM (`ArtifactHost::set_clock`).
While every task waits on a timer, the VM spins until the earliest is due;
forks take turns on the one core.

Any artifact-loading, provider-registration, or VM failure is reported on the
ESP serial stream and then triggers a software reset. The light-walk artifact
does not normally complete; an unexpected completion follows the same policy.

## Prerequisites

Install Espressif's Xtensa toolchain and flasher, then make them available to
the shell:

```sh
cargo install espup espflash --locked
espup install --targets esp32s3
source "$HOME/export-esp.sh"
export PATH="$HOME/.cargo/bin:$PATH"
```

`export-esp.sh` adds `xtensa-esp32s3-elf-gcc` to `PATH`. The ESP Rust toolchain
needs that linker even for `cargo check` because this package verifies the
toolchain in `build.rs`.

Confirm the tools before building:

```sh
rustup toolchain list
xtensa-esp32s3-elf-gcc --version
espflash --version
```

## Build

From this directory, build the firmware with the Espressif compiler:

```sh
cargo +esp check
cargo +esp build --release
```

The default build uses the repository-root `esp32-s3-pinpulse.toml` target
descriptor. Select another descriptor relative to the repository root without
editing firmware Rust source:

```sh
SLUG_TARGET_DESCRIPTOR=esp32-s3-hello.toml cargo +esp check
```

`esp32-s3-typed.toml` adds a typed C provider: `fixture.pulse`, from
[`typed-fixture/pulse.clutch`](typed-fixture/pulse.clutch). `build.rs`
generates its shim, cross-compiles it with `xtensa-esp32s3-elf-gcc`, archives
it, and links it; the generated registration installs it through
`slug-native-adapter` beside the Rust GPIO and delay providers. Its program,
[`programs/typed.slug`](programs/typed.slug), pulses GPIO 4 with timings from
the C provider:

```sh
SLUG_TARGET_DESCRIPTOR=esp32-s3-typed.toml cargo +esp check
```

`esp32-s3-tasks.toml` runs [`programs/tasks.slug`](programs/tasks.slug):
three tasks blink GPIO 4, 5, and 6 every 150, 400, and 1000 ms on timers,
and the main task counts their blinks from a channel, printing every tenth:

```sh
SLUG_TARGET_DESCRIPTOR=esp32-s3-tasks.toml cargo +esp check
```

A typed provider entry names its clutch instead of a board-package library:

```toml
[[providers]]
module = "fixture.pulse"
contract = "firmware/slug-esp32-s3/typed-fixture/pulse.clutch/modules/pulse.slug"
kind = "typed"
clutch = "firmware/slug-esp32-s3/typed-fixture/pulse.clutch"
```

The build fails before linking when the clutch's bindings do not exactly cover
the contract's `foreign` declarations, a declaration's types are incompatible,
the shim fails its header checks, or the provider needs a profile the target
does not offer. `[firmware] profiles` lists the offered profiles and defaults
to `["core"]`.

The release firmware is:

```text
target/xtensa-esp32s3-none-elf/release/slug-esp32-s3
```

## Install and monitor

Connect the board through its USB port, then find the serial device and verify
the chip. The verified board appears as `/dev/cu.usbmodem1101`; do not assume
that name is stable across hosts or reconnects.

```sh
ls /dev/cu.usbmodem* 2>/dev/null
espflash board-info --chip esp32s3 --port /dev/cu.usbmodem1101
```

Flash the release image:

```sh
espflash flash --chip esp32s3 --port /dev/cu.usbmodem1101 \
  target/xtensa-esp32s3-none-elf/release/slug-esp32-s3
```

Then reset and capture the UART proof. A separate non-interactive monitor is
more reliable than `flash --monitor` in non-terminal sessions:

```sh
espflash monitor --non-interactive --chip esp32s3 --port /dev/cu.usbmodem1101 \
  --elf target/xtensa-esp32s3-none-elf/release/slug-esp32-s3
```

The serial monitor prints the physical transitions, beginning with the
initialization pass:

```text
Slug GPIO 4 -> low
Slug GPIO 5 -> low
...
Slug GPIO 4 -> high
```

The chase holds each LED high for 80 ms, then shows the whole lap for 600 ms
and clears it for 300 ms before tail-recurring. See
[`docs/planning/completed/esp32-s3-static-clutch-gpio.md`](../../docs/planning/completed/esp32-s3-static-clutch-gpio.md).

## Hardware verification

The earlier two-pin proof was verified on 2026-10-09 with the Lonely Binary
ESP32-S3 N16R8 and PinPulse Shield over `/dev/cu.usbmodem1101`:

- `espflash` identified an ESP32-S3 revision 0.2 with 16 MB flash and wrote a
  374,368-byte application image (2.28% of the factory partition).
- The firmware built from the embedded closed `.cslug` artifact and UART
  repeatedly reported ordered GPIO 2 and GPIO 4 low/high transitions.
- The PinPulse Shield GPIO 2 indicator was visibly blinking at the expected
  250 ms-on / 250 ms-off cadence.
- The configured bounded heap is 73,744 bytes. The release ELF reserves
  331,720 bytes for `.stack`; peak heap use is not yet instrumented.

On 2026-10-10, the corrected 376,384-byte light-walk release image was flashed
through `/dev/cu.usbmodem101`. Its UART trace repeatedly covered the ordered
29-pin chase, the all-high lap, and the all-low lap, including GPIO 0 and GPIO
48. The `len(pins)` calls ran through the embedded builtin provider without a
runtime error.
