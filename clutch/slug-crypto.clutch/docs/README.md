# slug-crypto

SHA-256 content hashes and BIP-340 signature verification.

## `slug.crypto.hash`

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-crypto.clutch/modules/hash.slug).

```text
resource Sha256
sha256 = fn():Sha256
update = fn(hash:Sha256, data:bytes|str):nil
finish = fn(hash:Sha256):bytes
sha256Of = fn(data:bytes|str):bytes
hex = fn(data:bytes):str
```

SHA-256 digests, for naming data by what it holds: two inputs give the
same 32-byte digest only when they are the same bytes. A hash can be fed
in pieces, so a large upload is hashed as it is written, with no second
pass over it.

```slug
val hash = import("slug.crypto.hash")

hash.hex(hash.sha256Of("abc"))   // "ba7816bf…"

val digest = hash.sha256()
hash.update(digest, firstPiece)
hash.update(digest, secondPiece)
val name = hash.hex(hash.finish(digest))
```

Text is hashed as its UTF-8 bytes. A digest names content; it is not a
password hash, and comparing a secret's digest takes time that can depend
on where it differs.

Finishing twice or updating after finishing throws `hash.finished`.

## `slug.crypto.schnorr`

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-crypto.clutch/modules/schnorr.slug).

```text
verify = fn(publicKey:bytes, message:bytes, signature:bytes):bool
```

Checks that a message was signed by the holder of a secp256k1 key, as
Bitcoin's Taproot and Nostr sign, without the private key. Verification
is bitcoin-core's libsecp256k1, built into this clutch; it needs no files,
network, or other capability.

```slug
val {verify} = import("slug.crypto.schnorr")

if (verify(publicKey, message, signature)) { accept(message) }
```

A public key is the 32-byte x coordinate of the signer's point, an
x-only key; a signature is 64 bytes. A message may be any length, though
signers usually sign a 32-byte digest, such as one from
`slug.crypto.hash`. Keys and signatures written as hexadecimal, as
browsers and Nostr send them, are read with `slug.bytes`'s `fromHex`.

Wrong lengths throw `schnorr.length`; an invalid key or signature gives
`false`. The module does not sign.
