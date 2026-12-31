# slug-crypto

SHA-256 content hashes, HMAC-SHA256 message authentication codes, Argon2id password hashing, and BIP-340 signature verification.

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

```slug ignore
val hash = import("slug.crypto.hash")

hash.hex(hash.sha256Of("abc"))   // "ba7816bf…"

val digest = hash.sha256()
hash.update(digest, firstPiece)
hash.update(digest, secondPiece)
val name = hash.hex(hash.finish(digest))
```

Text is hashed as its UTF-8 bytes. A digest names content; it is not a
password hash (use `slug.crypto.argon2`, below), and a digest is not a signature: to
authenticate data with a secret key use `slug.crypto.hmac`, never `hash(key + data)`. Comparing a secret's digest
with `==` takes time that can depend on where it differs.

Finishing twice or updating after finishing throws `hash.finished`.

## `slug.crypto.hmac`

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-crypto.clutch/modules/hmac.slug).

```text
sha256 = fn(key:bytes|str, data:bytes|str):bytes
verify = fn(key:bytes|str, data:bytes|str, tag:bytes):bool
```

HMAC-SHA256 (RFC 2104), for signing a session cookie, checking a webhook, or
issuing a token a server can verify later. The tag is 32 bytes. A key may be any
length (one over 64 bytes is hashed first, as in the RFC), and text is its UTF-8
bytes.

```slug ignore
val hmac = import("slug.crypto.hmac")

val tag = hmac.sha256(secret, cookie)
hmac.verify(secret, cookie, tag)     // true
```

- **Check a tag with `verify`, not `==`.** `verify` compares in constant time,
  where `==` stops at the first different byte, so how long it takes tells an
  attacker how much of a guessed tag was right. A tag that is not 32 bytes is
  `false`, not an error.
- **The key is the secret.** It is not checked for strength: a short or guessable
  key gives a weak tag. Draw one from `slug.random.secure`, 32 bytes or more, and
  keep it out of the source and the database.
- **It is one-shot.** The data is held in memory; to sign something too large for
  that, hash it with `slug.crypto.hash` and sign the digest.
- **A signed value's format is yours:** a prefix, an expiry and a key version go
  in the data you sign. To rotate a key, keep a key version beside the tag and
  verify with that key.

## `slug.crypto.argon2`

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-crypto.clutch/modules/argon2.slug).

```text
hash = fn(password:str|bytes, options:Options = {}):str
verify = fn(password:str|bytes, encoded:str, options:Secret = {}):bool
needsRehash = fn(encoded:str, options:Options = {}):bool

type Options = {memoryKiB: num|nil, passes: num|nil, lanes: num|nil, secret: bytes|str|nil}
type Secret = {secret: bytes|str|nil}
```

Stores a password so that a stolen database does not give the passwords away:
Argon2id (RFC 9106), which costs memory as well as time to guess. `hash`
returns the standard PHC string, which carries the salt and the parameters, so
a stored value needs no other state.

```slug ignore
val argon2 = import("slug.crypto.argon2")

val stored = argon2.hash("hunter2")    // "$argon2id$v=19$m=65536,t=3,p=1$…$…"
argon2.verify("hunter2", stored)       // true
argon2.verify("hunter3", stored)       // false

// After a successful login, move a weaker stored hash up.
if (argon2.verify(given, stored) && argon2.needsRehash(stored)) {
    save(argon2.hash(given))
}
```

- **Defaults** are 64 MiB, 3 passes and 1 lane, about 120 ms on a laptop and
  perhaps 300 ms on a small server. Memory is 8 to 1,048,576 KiB, passes 1 to
  100, lanes 1 to 16; a value outside throws `argon2.argument`.
- **The salt** is 16 bytes from `slug.random.secure`, new for each hash, so two
  hashes of one password differ.
- **A pepper** is the `secret` option, at most 32 bytes: a key kept outside the
  database, in an environment variable or a secret store, mixed into the hash
  and not stored. `hash` and `verify` must be given the same one, and a program
  that rotates it keeps a key version beside each stored value.
- **`verify`** compares in constant time. It throws `argon2.format` for text
  that is not an Argon2id PHC string, so a corrupted column is loud, and
  `argon2.limit` for one whose parameters exceed the bounds above, so a hostile
  stored value cannot ask for gigabytes.
- **Text and bytes.** A `str` is its UTF-8 bytes, without normalization; a
  program that wants Unicode normalization applies it before `hash` and
  `verify`, the same way each time. A password may hold a NUL byte.
- **It does not block the program.** The work runs on worker threads, one for
  each processor and at most eight, and only the calling task waits. Calls
  queue, so a burst of logins holds one hash's memory for each worker and not
  for each login. A call that is cancelled still finishes, and its result is
  dropped. Do not call `hash` where a task cannot wait, such as a `defer`
  during cancellation.

The cryptography of every module here is in Rust crates built into this
clutch's library: RustCrypto's `sha2`, `hmac` and `argon2`, and `secp256k1`.
`native/crypto-rs` has its own `Cargo.lock`, which the repository's `cargo deny`
check reads for advisories, so a fix is taken by updating the crate and
releasing the clutch.

## `slug.crypto.schnorr`

[Source](https://github.com/sluglang/slug-rs/blob/master/clutch/slug-crypto.clutch/modules/schnorr.slug).

```text
verify = fn(publicKey:bytes, message:bytes, signature:bytes):bool
```

Checks that a message was signed by the holder of a secp256k1 key, as
Bitcoin's Taproot and Nostr sign, without the private key. Verification
is bitcoin-core's libsecp256k1, through the `secp256k1` crate, built into this
clutch; it needs no files,
network, or other capability.

```slug ignore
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
