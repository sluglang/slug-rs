//! Raw deflate and CRC-32 for Slug, behind a C interface.
//!
//! A codec takes input a chunk at a time and keeps its own state, so a file
//! of any size passes through in bounded memory. Its output stays in the
//! codec until the next call or its release; the host copies it at once.

use miniz_oxide::deflate::core::{CompressorOxide, create_comp_flags_from_zip_params};
use miniz_oxide::deflate::stream::deflate;
use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};

/// The stream goes on: more output, or more input, is wanted.
pub const MORE: i64 = 0;
/// The stream ended, with no input left over.
pub const END: i64 = 1;
/// The input is not a deflate stream, or goes on after its end.
pub const CORRUPT: i64 = -1;

/// The most bytes one call writes out when inflating.
const MAX_OUTPUT: usize = 64 * 1024;

pub struct Inflater {
    state: Box<InflateState>,
    input: Vec<u8>,
    used: usize,
    output: Vec<u8>,
    ended: bool,
}

pub struct Deflater {
    state: Box<CompressorOxide>,
    output: Vec<u8>,
    ended: bool,
}

impl Inflater {
    fn new() -> Self {
        Self {
            state: InflateState::new_boxed(DataFormat::Raw),
            input: Vec::new(),
            used: 0,
            output: vec![0; MAX_OUTPUT],
            ended: false,
        }
    }

    /// Adds `data` and writes at most `max` bytes of output; its length and
    /// what became of the stream. No output and `MORE` asks for input.
    fn step(&mut self, data: &[u8], max: usize) -> (usize, i64) {
        if self.ended {
            return (0, if data.is_empty() { END } else { CORRUPT });
        }
        self.input.drain(..self.used);
        self.used = 0;
        self.input.extend_from_slice(data);
        let max = max.clamp(1, MAX_OUTPUT);
        let result = inflate(&mut self.state, &self.input, &mut self.output[..max], MZFlush::None);
        self.used = result.bytes_consumed;
        let status = match result.status {
            Ok(MZStatus::StreamEnd) => {
                self.ended = true;
                if self.used == self.input.len() { END } else { CORRUPT }
            }
            // `Buf` is no progress: there is nothing to read.
            Ok(_) | Err(MZError::Buf) => MORE,
            Err(_) => CORRUPT,
        };
        (result.bytes_written, status)
    }
}

impl Deflater {
    fn new(level: u8) -> Self {
        // Negative window bits: a raw stream, with no zlib header.
        let flags = create_comp_flags_from_zip_params(i32::from(level), -15, 0);
        let state = Box::new(CompressorOxide::new(flags));
        Self { state, output: Vec::new(), ended: false }
    }

    /// Compresses all of `data`, and with `finish` ends the stream. The
    /// output is what is ready, which may be nothing until later.
    fn step(&mut self, data: &[u8], finish: bool) -> bool {
        self.output.clear();
        if self.ended {
            return false;
        }
        let flush = if finish { MZFlush::Finish } else { MZFlush::None };
        let mut used = 0;
        let mut chunk = [0_u8; 16 * 1024];
        loop {
            let result = deflate(&mut self.state, &data[used..], &mut chunk, flush);
            used += result.bytes_consumed;
            self.output.extend_from_slice(&chunk[..result.bytes_written]);
            match result.status {
                Ok(MZStatus::StreamEnd) => {
                    self.ended = true;
                    return true;
                }
                Ok(_) => {
                    // A chunk left partly empty holds all that was ready.
                    if !finish && used == data.len() && result.bytes_written < chunk.len() {
                        return true;
                    }
                }
                Err(MZError::Buf) if !finish => return used == data.len(),
                Err(_) => return false,
            }
        }
    }
}

/// `length` bytes at `data`, which may be null when there are none.
///
/// # Safety
///
/// Otherwise `data` points to `length` readable bytes.
unsafe fn bytes<'a>(data: *const u8, length: usize) -> &'a [u8] {
    if length == 0 {
        &[]
    } else {
        // SAFETY: the caller's contract.
        unsafe { std::slice::from_raw_parts(data, length) }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn slug_zip_inflater_new() -> *mut Inflater {
    Box::into_raw(Box::new(Inflater::new()))
}

/// # Safety
///
/// `codec` is from `slug_zip_inflater_new` and not used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slug_zip_inflater_release(codec: *mut Inflater) {
    // SAFETY: the caller's contract.
    drop(unsafe { Box::from_raw(codec) });
}

/// # Safety
///
/// `codec` is live and used by one thread at a time, `data` holds `length`
/// bytes, and `output` and `output_length` are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slug_zip_inflate(
    codec: *mut Inflater,
    data: *const u8,
    length: usize,
    max: i64,
    output: *mut *const u8,
    output_length: *mut usize,
) -> i64 {
    // SAFETY: the caller's contract.
    unsafe {
        let codec = &mut *codec;
        let (written, status) = codec.step(bytes(data, length), usize::try_from(max).unwrap_or(1));
        *output = codec.output.as_ptr();
        *output_length = written;
        status
    }
}

/// A compressor at `level`, from 0, which stores, to 9.
#[unsafe(no_mangle)]
pub extern "C" fn slug_zip_deflater_new(level: i64) -> *mut Deflater {
    Box::into_raw(Box::new(Deflater::new(u8::try_from(level.clamp(0, 9)).unwrap_or(6))))
}

/// # Safety
///
/// `codec` is from `slug_zip_deflater_new` and not used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slug_zip_deflater_release(codec: *mut Deflater) {
    // SAFETY: the caller's contract.
    drop(unsafe { Box::from_raw(codec) });
}

/// False when the stream has already ended or cannot go on.
///
/// # Safety
///
/// As `slug_zip_inflate`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slug_zip_deflate(
    codec: *mut Deflater,
    data: *const u8,
    length: usize,
    finish: bool,
    output: *mut *const u8,
    output_length: *mut usize,
) -> bool {
    // SAFETY: the caller's contract.
    unsafe {
        let codec = &mut *codec;
        let done = codec.step(bytes(data, length), finish);
        *output = codec.output.as_ptr();
        *output_length = codec.output.len();
        done
    }
}

/// The CRC-32 of what gave `previous` (0 for nothing) followed by `data`.
///
/// # Safety
///
/// `data` holds `length` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slug_zip_crc32(previous: i64, data: *const u8, length: usize) -> i64 {
    let mut crc = crc32fast::Hasher::new_with_initial(previous as u32);
    // SAFETY: the caller's contract.
    crc.update(unsafe { bytes(data, length) });
    i64::from(crc.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(data: &[u8], level: u8) {
        let mut deflater = Deflater::new(level);
        let mut compressed = Vec::new();
        for chunk in data.chunks(1000) {
            assert!(deflater.step(chunk, false));
            compressed.extend_from_slice(&deflater.output);
        }
        assert!(deflater.step(&[], true));
        compressed.extend_from_slice(&deflater.output);

        let mut inflater = Inflater::new();
        let mut restored = Vec::new();
        let mut chunks = compressed.chunks(100);
        let mut input: &[u8] = &[];
        loop {
            let (written, status) = inflater.step(input, MAX_OUTPUT);
            restored.extend_from_slice(&inflater.output[..written]);
            assert_ne!(status, CORRUPT);
            if status == END {
                break;
            }
            input = if written == 0 { chunks.next().expect("more input") } else { &[] };
        }
        assert!(chunks.next().is_none());
        assert_eq!(restored, data);
    }

    #[test]
    fn streams_round_trip_in_pieces() {
        let text = b"slug ".repeat(100_000);
        let noise: Vec<u8> = (0..200_000_u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        for level in [0, 1, 6, 9] {
            round_trip(&[], level);
            round_trip(&text, level);
            round_trip(&noise, level);
        }
    }

    #[test]
    fn bad_and_trailing_input_is_corrupt() {
        assert_eq!(Inflater::new().step(&[7, 7, 7], 10).1, CORRUPT);
        // An empty final block, then one byte too many.
        assert_eq!(Inflater::new().step(&[3, 0, 0], 10).1, CORRUPT);
    }
}
