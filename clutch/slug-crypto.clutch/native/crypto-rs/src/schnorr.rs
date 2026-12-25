//! BIP-340 verification, as `slug_crypto_schnorr.h` declares it, by
//! bitcoin-core's libsecp256k1 through the `secp256k1` crate.

use secp256k1::{XOnlyPublicKey, schnorr};

use crate::bytes;

fn verify(public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
    let (Ok(public_key), Ok(signature)) = (public_key.try_into(), signature.try_into()) else {
        return false;
    };
    // An x coordinate at or above the field size, or with no point on the
    // curve, is no key.
    let Ok(public_key) = XOnlyPublicKey::from_byte_array(public_key) else {
        return false;
    };
    let signature = schnorr::Signature::from_byte_array(signature);
    schnorr::verify(&signature, message, &public_key).is_ok()
}

/// # Safety
/// Each pointer is valid for its length, or the length is 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slug_schnorr_verify(
    public_key: *const u8,
    public_key_length: usize,
    message: *const u8,
    message_length: usize,
    signature: *const u8,
    signature_length: usize,
) -> bool {
    // SAFETY: the caller's promises above.
    unsafe {
        verify(
            bytes(public_key, public_key_length),
            bytes(message, message_length),
            bytes(signature, signature_length),
        )
    }
}
