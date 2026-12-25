/* Raw deflate and CRC-32 for slug.archive.zip, implemented by the static
 * library in native/codec-rs. */
#ifndef SLUG_ZIP_H
#define SLUG_ZIP_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

/* A codec's state and its output, which stays until its next call or its
 * release; the host copies it at once. */
typedef struct slug_zip_inflater slug_zip_inflater;
typedef struct slug_zip_deflater slug_zip_deflater;

/* slug_zip_inflate's results. */
#define SLUG_ZIP_MORE 0
#define SLUG_ZIP_END 1
#define SLUG_ZIP_CORRUPT (-1)

slug_zip_inflater *slug_zip_inflater_new(void);
void slug_zip_inflater_release(slug_zip_inflater *codec);

/* Adds `length` bytes of input and writes at most `max`, up to 64 KiB, of
 * output. SLUG_ZIP_MORE with no output asks for more input. */
int64_t slug_zip_inflate(slug_zip_inflater *codec, const uint8_t *data, size_t length,
                         int64_t max, const uint8_t **output, size_t *output_length);

/* `level` is from 0, which stores, to 9. */
slug_zip_deflater *slug_zip_deflater_new(int64_t level);
void slug_zip_deflater_release(slug_zip_deflater *codec);

/* Compresses all the input, and with `finish` ends the stream. False when it
 * had already ended. */
bool slug_zip_deflate(slug_zip_deflater *codec, const uint8_t *data, size_t length, bool finish,
                      const uint8_t **output, size_t *output_length);

/* The CRC-32 of what gave `previous` (0 for nothing) followed by `data`. */
int64_t slug_zip_crc32(int64_t previous, const uint8_t *data, size_t length);

#endif
