# Password hashing: `slug.crypto.argon2`

## Status

Proposed.

## Context

An application that keeps user passwords needs a password hash. `slug-crypto`
has SHA-256 and BIP-340 signature verification and no such hash, so
Engineering Adventure (item 21 of its feedback doc) used one shared
high-entropy key instead. `slug.crypto.hash`'s own page says a digest "is not a
password hash". A fast hash lets an attacker who has the stored values try
billions of guesses a second.

The choice of function:

- **Argon2id** won the Password Hashing Competition, is specified in RFC 9106,
  and is the first choice of OWASP's password storage guidance. It is
  memory-hard, so guessing costs memory as well as time, which limits what GPUs
  and custom hardware gain.
- It is not threatened by quantum computers in a way that calls for another
  algorithm. A quantum attacker's gain against a hash is Grover's quadratic
  speedup of guessing, which the cost parameters absorb; the post-quantum
  standards (ML-KEM, ML-DSA, SLH-DSA) are for key exchange and signatures, not
  for password storage. No post-quantum password hash exists or is needed.
- bcrypt truncates a password at 72 bytes and is not memory-hard; scrypt has
  harder parameters to choose and no standard string format; PBKDF2 is cheap
  on GPUs. None is offered.

Hashing takes tens to hundreds of milliseconds and holds tens of megabytes. Slug
runs its tasks on one thread, and a blocking call stalls every task, a server's
other requests included. Blocking host calls run on native threads and reply
through a producer channel, so only the calling task parks, as `slug.os.process`
and `slug.net.tcp` do.

## Decision

- **A module, `slug.crypto.argon2`, in `slug-crypto`.**

  ```text
  hash = fn(password:str|bytes, options:Options = {}):str
  verify = fn(password:str|bytes, encoded:str, options:Secret = {}):bool
  needsRehash = fn(encoded:str, options:Options = {}):bool

  type Secret = {secret: bytes|str|nil}
  type Options = {memoryKiB: num|nil, passes: num|nil, lanes: num|nil, secret: bytes|str|nil}
  ```

  ```slug
  val password = import("slug.crypto.argon2")

  val stored = password.hash("hunter2")   // "$argon2id$v=19$m=65536,t=3,p=1$…$…"
  password.verify("hunter2", stored)      // true
  password.needsRehash(stored)            // false until the defaults rise
  ```

- **Argon2id, version 0x13, and nothing else.** The result of `hash` is the PHC
  string, which carries the salt and the parameters, so a stored value is
  verified with no other state. The salt is 16 bytes, the hash 32, and neither is
  an option.
- **Defaults** are 64 MiB of memory (`memoryKiB: 65536`), 3 passes and 1 lane:
  RFC 9106's second recommended memory and passes, with one lane where it
  has four, since the lanes run in one thread and add time, not speed.
  Options may raise or lower each, within bounds: memory 8 to 1,048,576 KiB,
  passes 1 to 100, lanes 1 to 16. A value outside them throws
  `password.argument`.
- **A pepper is the `secret` option,** Argon2's own secret-key input (`K` in
  RFC 9106, `secret` in the reference library), up to 32 bytes. It is mixed into
  the hash and not recorded in the string, so a stolen database without the key
  cannot be attacked. `hash` and `verify` must be given the same one. It does not
  need HMAC. The key lives outside the database, in an environment variable or a
  secret store; the README says so. Rotating it is the application's: the PHC
  string does not say which key made it, so a program that rotates keeps a key
  version beside each stored value and `verify`s with that one. `needsRehash`
  neither takes nor checks the secret.
- **`verify` returns whether the password matches.** It compares the derived
  hash with the stored one in constant time. It throws `password.format` when
  `encoded` is not an Argon2id PHC string, so a corrupted column is loud, not a
  login that always fails. It refuses a string whose parameters exceed the
  bounds above with `password.limit`, so a hostile stored value cannot ask for
  gigabytes.
- **`needsRehash`** is true when the stored memory, passes or lanes is below the
  options' (or the defaults'), or the version is not 0x13. A stronger stored hash
  is not rehashed. A caller rehashes after a successful `verify`, with the
  password it has just been given.
- **A `str` is hashed as its UTF-8 bytes,** with no normalization, and a
  password may hold NUL. A caller who wants Unicode normalization (NFKC) applies
  it before both `hash` and `verify`, the same way each time.
- **The salt comes from `slug.random.secure`,** drawn in Slug, so the C code has
  no random source of its own. `slug-crypto` gains a dependency on
  `slug-random-secure`. The salt is passed to the native function, which makes the
  RFC 9106 test vectors checkable.
- **The work runs on a worker thread, and replies through a producer,** as
  `slug.os.process` does, so only the calling task parks. This needs
  `profile = "events"`, where `slug-crypto` is `core`: no firmware build uses
  `slug-crypto`, and producers are unavailable on embedded targets.
- **Concurrency is bounded.** Each call holds its memory, so a pool of worker
  threads, one for each processor (at least one), serves a queue: a server taking
  many logins at once does not hold `memory × logins`. A call waits its turn
  without holding memory.
- **A cancelled call finishes and is discarded.** Argon2 cannot be interrupted
  part way; the worker completes the call, drops the result, and frees its
  memory.
- **The Argon2 reference implementation is vendored,** from
  `P-H-C/phc-winner-argon2` (CC0 and Apache 2.0), as libsecp256k1 is: its
  portable `ref.c`, `core.c`, `argon2.c`, `encoding.c` and BLAKE2b, built as one
  translation unit with `ARGON2_NO_THREADS`, unchanged and with a `VENDOR.md`. The
  PHC encoding and the constant-time verify are its own. It is chosen over a Rust
  crate because it is the competition's reference, widely reviewed and packaged,
  and a Rust clutch needs a build path no clutch has.
- **Vendored code is watched, not remembered.** Each `VENDOR.md` gives its
  upstream, tag and commit in a form a script reads. A scheduled CI job compares
  each pin with the upstream's newest release and its newest commit on the
  default branch, and with GitHub's security advisories for that repository, and
  opens an issue naming the difference. It covers libsecp256k1 as well, and later
  raylib and miniaudio, which `deny.toml` says nothing watches. An issue is a
  prompt, not an update: a person reads the change and updates the copy. A new
  vendored library is added to the job when it is vendored.
- **The native functions** are two: `hashRaw(password, salt, memory, passes,
  lanes, reply)` and `verifyRaw(password, encoded, reply)`. Each replies a list
  into the sink: a status first, then the encoded string or the match.

## Consequences

- `slug-crypto` gains a module, a vendored library, a dependency on
  `slug-random-secure`, and the `events` profile. The publish script lists
  `slug-random-secure` before it, the five platform libraries are rebuilt, and the
  archive grows by the library's size, tens of kilobytes.
- A server must not call `hash` in a place that cannot park, such as a `defer`
  during cancellation. The README says so.
- `hash` and `verify` cost what their parameters say; `verify` of a hostile
  string is bounded by `password.limit`. The README gives measured times for the
  defaults on a laptop and a small server, so a deployment can choose.
- A standalone key derivation function is not provided. HMAC is a separate
  module, in its own record.
- `slug.crypto.hash`'s page points here where it says a digest is not a password
  hash.

## Measured cost

OpenSSL 4.0.3's Argon2id on an 8-core Mac, each time with about 25 ms of
process start in it: 19 MiB and 2 passes, 42 ms; 64 MiB and 3 passes (the
default), 116 ms; 128 MiB, 215 ms; 256 MiB, 419 ms; 1 GiB, 1.7 s. Four lanes
took the same time as one. Eight at once took 225 ms and 32 at once 789 ms, about
40 hashes a second, so 32 unbounded logins at the default would hold 2 GiB
where a pool of 8 holds 512 MiB. A small server is likely 2 to 3 times slower.
The defaults stay.

## Migration

None. A program that kept a shared key can hash each password on its next login.

## Not decided

- **The bounds,** and whether the defaults should move to OWASP's lighter 19 MiB
  and 2 passes; they are set from the RFC, to be checked against the measured
  cost on a small server before release.
- **The upstream's pace.** The reference repository tags releases rarely, so the
  job watches its commits and advisories too. Whether that is enough to catch a
  fix is judged after the first months of issues.
- **Post-quantum primitives** (ML-KEM, ML-DSA, SLH-DSA) are not part of this
  record. Nothing needs them yet; they get their own record when a program does.
- **A pool, or a thread for each call,** is the simpler of the two; the pool is
  chosen here for its bound on memory, and the spike may show a queue is not
  worth its code.
- **Cancellation,** if a program hashes in a task it often cancels, a
  chunked implementation could stop sooner. Not built.
