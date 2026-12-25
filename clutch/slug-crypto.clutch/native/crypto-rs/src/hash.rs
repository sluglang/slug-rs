//! SHA-256 and HMAC-SHA256, as `slug_crypto_hash.h` declares them, by
//! RustCrypto's `sha2` and `hmac`, which wipe their state when dropped.

use std::cell::UnsafeCell;

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};

use crate::bytes;

const OK: i32 = 0;
const FINISHED: i32 = 1;

/// A hash being fed, then the digest it came to.
pub enum Hash {
    Feeding(Sha256),
    Finished([u8; 32]),
}

/// Writes `value` to this thread's result, which the host copies at once, and
/// hands it out.
///
/// # Safety
/// `data` and `length` are valid to write.
unsafe fn reply(value: [u8; 32], data: *mut *const u8, length: *mut usize) {
    thread_local! {
        static RESULT: UnsafeCell<[u8; 32]> = const { UnsafeCell::new([0; 32]) };
    }
    RESULT.with(|result| {
        // SAFETY: only this thread reaches its result, and holds no reference
        // to it across calls.
        unsafe {
            *result.get() = value;
            *data = result.get().cast_const().cast();
            *length = 32;
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn slug_hash_sha256_new() -> *mut Hash {
    Box::into_raw(Box::new(Hash::Feeding(Sha256::new())))
}

/// # Safety
/// `hash` is from `slug_hash_sha256_new` and in no other call; `data` is valid
/// for `length`, or `length` is 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slug_hash_sha256_update(
    hash: *mut Hash,
    data: *const u8,
    length: usize,
) -> i32 {
    // SAFETY: the caller's promises above.
    let (hash, data) = unsafe { (&mut *hash, bytes(data, length)) };
    match hash {
        Hash::Feeding(state) => {
            state.update(data);
            OK
        }
        Hash::Finished(_) => FINISHED,
    }
}

/// # Safety
/// As `slug_hash_sha256_update`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slug_hash_sha256_update_text(
    hash: *mut Hash,
    text: *const u8,
    length: usize,
) -> i32 {
    // SAFETY: the same promises.
    unsafe { slug_hash_sha256_update(hash, text, length) }
}

/// # Safety
/// `hash` as for `slug_hash_sha256_update`; `digest` and `length` are valid to
/// write. The digest stays in `hash` until it is released.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slug_hash_sha256_finish(
    hash: *mut Hash,
    digest: *mut *const u8,
    length: *mut usize,
) -> i32 {
    // SAFETY: the caller's promises above.
    let hash = unsafe { &mut *hash };
    let Hash::Feeding(state) = hash else {
        return FINISHED;
    };
    let result = std::mem::take(state).finalize().into();
    *hash = Hash::Finished(result);
    if let Hash::Finished(result) = hash {
        // SAFETY: the caller's promises above.
        unsafe {
            *digest = result.as_ptr();
            *length = result.len();
        }
    }
    OK
}

/// # Safety
/// `hash` is from `slug_hash_sha256_new`, and is not used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slug_hash_sha256_release(hash: *mut Hash) {
    if !hash.is_null() {
        // SAFETY: the caller's promise above.
        drop(unsafe { Box::from_raw(hash) });
    }
}

/// # Safety
/// `data` is valid for `length`, or `length` is 0; the other two are valid to
/// write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slug_hash_sha256_of(
    data: *const u8,
    length: usize,
    digest: *mut *const u8,
    digest_length: *mut usize,
) {
    // SAFETY: the caller's promises above.
    unsafe {
        reply(
            Sha256::digest(bytes(data, length)).into(),
            digest,
            digest_length,
        );
    }
}

fn hmac(key: &[u8], data: &[u8]) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(data);
    mac
}

/// # Safety
/// `key` and `data` are each valid for their length, or it is 0; `tag` and
/// `tag_length` are valid to write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slug_hmac_sha256(
    key: *const u8,
    key_length: usize,
    data: *const u8,
    data_length: usize,
    tag: *mut *const u8,
    tag_length: *mut usize,
) {
    // SAFETY: the caller's promises above.
    unsafe {
        let mac = hmac(bytes(key, key_length), bytes(data, data_length));
        reply(mac.finalize().into_bytes().into(), tag, tag_length);
    }
}

/// Compares in constant time; a tag of any length but 32 is false.
///
/// # Safety
/// Each pointer is valid for its length, or the length is 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slug_hmac_sha256_verify(
    key: *const u8,
    key_length: usize,
    data: *const u8,
    data_length: usize,
    tag: *const u8,
    tag_length: usize,
) -> bool {
    // SAFETY: the caller's promises above.
    let (key, data, tag) = unsafe {
        (
            bytes(key, key_length),
            bytes(data, data_length),
            bytes(tag, tag_length),
        )
    };
    hmac(key, data).verify_slice(tag).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    fn finish(hash: *mut Hash) -> Option<[u8; 32]> {
        let (mut digest, mut length) = (null(), 0);
        unsafe {
            (slug_hash_sha256_finish(hash, &mut digest, &mut length) == OK)
                .then(|| bytes(digest, length).try_into().unwrap())
        }
    }

    #[test]
    fn pieces_around_a_block_hash_as_the_whole_does() {
        let data = [7u8; 200];
        for length in [0, 55, 56, 63, 64, 65, 200] {
            let hash = slug_hash_sha256_new();
            for piece in data[..length].chunks(13) {
                unsafe { slug_hash_sha256_update(hash, piece.as_ptr(), piece.len()) };
            }
            assert_eq!(finish(hash), Some(Sha256::digest(&data[..length]).into()));
            unsafe { slug_hash_sha256_release(hash) };
        }
    }

    #[test]
    fn a_finished_hash_takes_and_gives_no_more() {
        let hash = slug_hash_sha256_new();
        assert!(finish(hash).is_some());
        assert_eq!(finish(hash), None);
        assert_eq!(unsafe { slug_hash_sha256_update(hash, null(), 0) }, FINISHED);
        unsafe { slug_hash_sha256_release(hash) };
    }

    #[test]
    fn empty_input_may_be_null() {
        let (mut tag, mut length) = (null(), 0);
        unsafe {
            slug_hmac_sha256(null(), 0, null(), 0, &mut tag, &mut length);
            let expected: [u8; 32] = bytes(tag, length).try_into().unwrap();
            assert!(slug_hmac_sha256_verify(
                null(),
                0,
                null(),
                0,
                expected.as_ptr(),
                32
            ));
            assert!(!slug_hmac_sha256_verify(
                null(),
                0,
                null(),
                0,
                expected.as_ptr(),
                31
            ));
            assert!(!slug_hmac_sha256_verify(null(), 0, null(), 0, null(), 0));
            slug_hash_sha256_of(null(), 0, &mut tag, &mut length);
            assert_eq!(bytes(tag, length), Sha256::digest([]).as_slice());
        }
    }
}
