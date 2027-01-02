#ifndef SLUG_CORE_H
#define SLUG_CORE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "slug_producer.h"

/* slug_core_start_reader results. */
#define SLUG_CORE_READER_STARTED 0
#define SLUG_CORE_READER_RUNNING 1
#define SLUG_CORE_READER_FAILED 2

/* Starts the one standard-input reader thread, which sends each line as text
 * through `lines` and closes it at end of input. Takes ownership of `lines`:
 * the reader releases it when it stops, and an early return releases it
 * immediately. A second call returns SLUG_CORE_READER_RUNNING. */
int32_t slug_core_start_reader(slug_producer *lines);

/* Writes `text` to standard error, and returns 0, or 1 when it cannot. */
int32_t slug_core_write_stderr(const char *text, size_t length);

/* slug_core_notify_signals kinds, as bits, and results. */
#define SLUG_CORE_SIGNAL_INT 1
#define SLUG_CORE_SIGNAL_TERM 2
#define SLUG_CORE_SIGNALS_WATCHING 0
#define SLUG_CORE_SIGNALS_FAILED 1

/* Sends "int" through `events` for each interrupt (SIGINT, or Ctrl-C on
 * Windows) and "term" for each request to terminate (SIGTERM, or Ctrl-Break
 * on Windows), as `kinds` asks, instead of their default action. After one
 * is delivered, the next of its kind takes the default action, until a new
 * call asks for that kind again; so does one that reaches no open channel.
 * Takes ownership of `events`, which is released once its channel goes. */
int32_t slug_core_notify_signals(int64_t kinds, slug_producer *events);

/* Writes `left + right` to `sum` and returns true, or returns false when the
 * sum does not fit in an int64_t. */
bool slug_core_add(int64_t left, int64_t right, int64_t *sum);

/* Returns the square root of `value`. */
double slug_core_sqrt(double value);
double slug_core_sin(double value);
double slug_core_cos(double value);
double slug_core_tan(double value);
double slug_core_asin(double value);
double slug_core_acos(double value);
double slug_core_atan(double value);
double slug_core_sinh(double value);
double slug_core_cosh(double value);
double slug_core_tanh(double value);
double slug_core_asinh(double value);
double slug_core_acosh(double value);
double slug_core_atanh(double value);
double slug_core_atan2(double y, double x);
double slug_core_hypot(double x, double y);
/* Returns whether `base` to the power `exponent` is finite, and sets `result`
 * to it, or to 0 when it is not. */
bool slug_core_pow(double base, double exponent, double *result);
double slug_core_exp(double value);
double slug_core_log(double value);
double slug_core_log2(double value);
double slug_core_log10(double value);

/* Sets `result` to the binary64 value nearest to `text`, which is decimal
 * digits, `e`, and an exponent, and returns true; or sets it to 0 and returns
 * false when that value is not finite or `text` is longer than any the caller
 * writes. */
bool slug_core_parse_float(const char *text, size_t length, double *result);

/* Returns the Unicode scalar value of the first character of `text`, which is
 * valid UTF-8, or -1 when `length` is 0. */
int64_t slug_core_ord(const char *text, size_t length);

/* Encodes the Unicode scalar value `code` as UTF-8 into a per-thread buffer,
 * points `text` and `length` at it, and returns true. The buffer stays valid
 * until the thread's next call. Returns false, writing nothing, when `code` is
 * negative, a surrogate, or above U+10FFFF. */
bool slug_core_chr(int64_t code, const char **text, size_t *length);

/* Points `text` and `length` at `data` and returns true when `data` is valid
 * UTF-8, or returns false, writing nothing, when it is not. */
bool slug_core_from_bytes(const uint8_t *data, size_t data_length, const char **text,
                          size_t *length);

/* Points `data` and `length` at the UTF-8 bytes of `text`. */
void slug_core_to_bytes(const char *text, size_t text_length, const uint8_t **data,
                        size_t *length);

/* The offset of the first occurrence of `needle` in `data` at or after
 * offset `from`, -1 when there is none, or -2 when `from` is out of range.
 * An empty needle is found at `from`. */
int64_t slug_core_find(const uint8_t *data, size_t data_length, const uint8_t *needle,
                       size_t needle_length, int64_t from);

/* The offset of the first byte of `data` at or after offset `from` that is
 * one of the bytes of `set`, -1 when there is none, or -2 when `from` is
 * out of range. */
int64_t slug_core_find_any(const uint8_t *data, size_t data_length, const uint8_t *set,
                           size_t set_length, int64_t from);

/* slug_core_from_hex results other than an offset. */
#define SLUG_CORE_HEX_OK (-1)
#define SLUG_CORE_HEX_NO_MEMORY (-2)
#define SLUG_CORE_HEX_ODD (-3)

/* Writes `data` as lowercase hexadecimal, two digits a byte, into a
 * per-thread buffer, points `text` and `length` at it, and returns true. The
 * buffer stays valid until the thread's next hex call. Returns false,
 * writing nothing, when memory runs out. */
bool slug_core_to_hex(const uint8_t *data, size_t data_length, const char **text,
                      size_t *length);

/* Decodes `text`, pairs of hexadecimal digits in either case, into a
 * per-thread buffer as slug_core_to_hex does, points `data` and `length` at
 * it, and returns SLUG_CORE_HEX_OK. Otherwise writes nothing and returns the
 * byte offset of the first character that is not a hexadecimal digit,
 * SLUG_CORE_HEX_ODD when the digits are all valid but odd in number, or
 * SLUG_CORE_HEX_NO_MEMORY. */
int64_t slug_core_from_hex(const char *text, size_t text_length, const uint8_t **data,
                           size_t *length);

/* Milliseconds since the Unix epoch on the system's wall clock, which can
 * jump when the clock is set. */
int64_t slug_core_now_ms(void);

/* Milliseconds since an arbitrary origin on a clock that never goes back:
 * the one Rust's std::time::Instant reads, which the VM's timers use. */
int64_t slug_core_monotonic_ms(void);
/* The same clock in nanoseconds. */
int64_t slug_core_monotonic_ns(void);

#endif
