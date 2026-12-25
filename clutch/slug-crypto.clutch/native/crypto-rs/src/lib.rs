//! The Rust side of `slug-crypto`, behind a C interface: the symbols the
//! headers in `native/source` declare, and Argon2id's two, which
//! `argon2.c` calls.

mod hash;
mod password;
mod schnorr;

/// The bytes a caller passed. A length of 0 may come with a null pointer,
/// which `slice::from_raw_parts` must not be given.
///
/// # Safety
/// `data` is valid for `length` bytes, or `length` is 0, for as long as the
/// slice is used.
unsafe fn bytes<'a>(data: *const u8, length: usize) -> &'a [u8] {
    if length == 0 {
        &[]
    } else {
        // SAFETY: the caller's promise above.
        unsafe { std::slice::from_raw_parts(data, length) }
    }
}
