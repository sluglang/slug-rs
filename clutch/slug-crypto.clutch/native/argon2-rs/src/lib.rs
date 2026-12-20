//! Argon2id for Slug, behind a C interface.
//!
//! A hash takes tens of milliseconds and tens of megabytes, so a call is
//! queued and a pool of worker threads runs it, one for each processor. The
//! result is handed to a callback on the worker; the C shim sends it into a
//! Slug channel. Only the calling task waits, and a burst of calls holds at
//! most one hash's memory for each worker, not one for each call.

use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{Error as PhcError, PasswordHasher, PasswordVerifier};
use argon2::{Algorithm, Argon2, Params, ParamsBuilder, Version};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Condvar, Mutex, OnceLock};

/// What a job came to, as the callback reports it.
pub const STATUS_OK: i32 = 0;
/// `verify`: the password does not match.
pub const STATUS_NO_MATCH: i32 = 1;
/// `verify`: the string is not an Argon2id PHC string.
pub const STATUS_FORMAT: i32 = 2;
/// The parameters are outside the bounds below.
pub const STATUS_LIMIT: i32 = 3;
/// Memory ran out, or the job failed in a way the caller cannot fix.
pub const STATUS_INTERNAL: i32 = 4;

const MIN_MEMORY_KIB: u32 = 8;
const MAX_MEMORY_KIB: u32 = 1_048_576;
const MAX_PASSES: u32 = 100;
const MAX_LANES: u32 = 16;
const MAX_SECRET: usize = 32;
const OUTPUT_LEN: usize = 32;
const MIN_SALT: usize = 8;

/// Called on a worker thread with a status and, for a hash, its PHC string.
pub type Done = extern "C" fn(context: *mut c_void, status: i32, data: *const u8, length: usize);

enum Work {
    Hash { salt: Vec<u8>, memory: u32, passes: u32, lanes: u32 },
    Verify { encoded: String },
}

struct Job {
    password: Vec<u8>,
    secret: Vec<u8>,
    work: Work,
    done: Done,
    context: usize,
}

struct Pool {
    queue: Mutex<VecDeque<Job>>,
    ready: Condvar,
}

static POOL: OnceLock<&'static Pool> = OnceLock::new();

fn pool() -> Option<&'static Pool> {
    if let Some(pool) = POOL.get() {
        return Some(pool);
    }
    let pool: &'static Pool = Box::leak(Box::new(Pool { queue: Mutex::new(VecDeque::new()), ready: Condvar::new() }));
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 8);
    for _ in 0..workers {
        if std::thread::Builder::new().name("slug-argon2".into()).spawn(move || work(pool)).is_err() {
            return None;
        }
    }
    Some(POOL.get_or_init(|| pool))
}

fn work(pool: &'static Pool) {
    loop {
        let job = {
            let mut queue = pool.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            loop {
                if let Some(job) = queue.pop_front() {
                    break job;
                }
                queue = pool.ready.wait(queue).unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };
        run(job);
    }
}

/// Overwrites a secret's copy; `black_box` keeps the compiler from dropping it.
fn wipe(bytes: &mut [u8]) {
    bytes.fill(0);
    std::hint::black_box(bytes);
}

fn run(mut job: Job) {
    let outcome = catch_unwind(AssertUnwindSafe(|| match &job.work {
        Work::Hash { salt, memory, passes, lanes } => hash(&job.password, salt, &job.secret, *memory, *passes, *lanes),
        Work::Verify { encoded } => verify(&job.password, encoded, &job.secret),
    }));
    wipe(&mut job.password);
    wipe(&mut job.secret);
    let (status, text) = outcome.unwrap_or((STATUS_INTERNAL, String::new()));
    (job.done)(job.context as *mut c_void, status, text.as_ptr(), text.len());
}

fn engine<'a>(secret: &'a [u8], params: Params) -> Result<Argon2<'a>, i32> {
    Argon2::new_with_secret(secret, Algorithm::Argon2id, Version::V0x13, params).map_err(|_| STATUS_INTERNAL)
}

fn within(memory: u32, passes: u32, lanes: u32) -> bool {
    (MIN_MEMORY_KIB..=MAX_MEMORY_KIB).contains(&memory)
        && (1..=MAX_PASSES).contains(&passes)
        && (1..=MAX_LANES).contains(&lanes)
        && memory >= 8 * lanes
}

fn hash(password: &[u8], salt: &[u8], secret: &[u8], memory: u32, passes: u32, lanes: u32) -> (i32, String) {
    if !within(memory, passes, lanes) || secret.len() > MAX_SECRET || salt.len() < MIN_SALT {
        return (STATUS_LIMIT, String::new());
    }
    let params = match ParamsBuilder::new().m_cost(memory).t_cost(passes).p_cost(lanes).output_len(OUTPUT_LEN).build() {
        Ok(params) => params,
        Err(_) => return (STATUS_LIMIT, String::new()),
    };
    let argon2 = match engine(secret, params) {
        Ok(argon2) => argon2,
        Err(status) => return (status, String::new()),
    };
    match argon2.hash_password_with_salt(password, salt) {
        Ok(hash) => (STATUS_OK, hash.to_string()),
        Err(PhcError::OutOfMemory) => (STATUS_INTERNAL, String::new()),
        Err(_) => (STATUS_INTERNAL, String::new()),
    }
}

fn verify(password: &[u8], encoded: &str, secret: &[u8]) -> (i32, String) {
    if secret.len() > MAX_SECRET {
        return (STATUS_LIMIT, String::new());
    }
    let parsed = match PasswordHash::new(encoded) {
        Ok(parsed) => parsed,
        Err(_) => return (STATUS_FORMAT, String::new()),
    };
    if parsed.algorithm.as_str() != "argon2id" || parsed.version != Some(0x13) {
        return (STATUS_FORMAT, String::new());
    }
    let params = match Params::try_from(&parsed) {
        Ok(params) => params,
        Err(_) => return (STATUS_FORMAT, String::new()),
    };
    if !within(params.m_cost(), params.t_cost(), params.p_cost()) {
        return (STATUS_LIMIT, String::new());
    }
    let argon2 = match engine(secret, params) {
        Ok(argon2) => argon2,
        Err(status) => return (status, String::new()),
    };
    match argon2.verify_password(password, &parsed) {
        Ok(()) => (STATUS_OK, String::new()),
        Err(PhcError::PasswordInvalid) => (STATUS_NO_MATCH, String::new()),
        Err(_) => (STATUS_INTERNAL, String::new()),
    }
}

fn submit(job: Job) -> i32 {
    let Some(pool) = pool() else { return 1 };
    pool.queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push_back(job);
    pool.ready.notify_one();
    0
}

fn copy(data: *const u8, length: usize) -> Vec<u8> {
    if length == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(data, length) }.to_vec() }
}

/// Queues a hash. Returns 0 when it is queued, and `done` will be called once,
/// on a worker, with the PHC string; 1 when it cannot be queued, and `done`
/// will not be called. The inputs are copied.
///
/// # Safety
/// Each pointer is valid for its length, or the length is 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slug_argon2_hash(
    password: *const u8, password_length: usize, salt: *const u8, salt_length: usize,
    secret: *const u8, secret_length: usize, memory_kib: u32, passes: u32, lanes: u32,
    done: Done, context: *mut c_void,
) -> i32 {
    submit(Job {
        password: copy(password, password_length),
        secret: copy(secret, secret_length),
        work: Work::Hash { salt: copy(salt, salt_length), memory: memory_kib, passes, lanes },
        done,
        context: context as usize,
    })
}

/// Queues a check of a password against a PHC string, as `slug_argon2_hash`
/// queues a hash. `done` reports `STATUS_OK` for a match.
///
/// # Safety
/// Each pointer is valid for its length, or the length is 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slug_argon2_verify(
    password: *const u8, password_length: usize, encoded: *const u8, encoded_length: usize,
    secret: *const u8, secret_length: usize, done: Done, context: *mut c_void,
) -> i32 {
    let Ok(encoded) = String::from_utf8(copy(encoded, encoded_length)) else { return submit_format(done, context) };
    submit(Job {
        password: copy(password, password_length),
        secret: copy(secret, secret_length),
        work: Work::Verify { encoded },
        done,
        context: context as usize,
    })
}

/// A string that is not UTF-8 is not a PHC string: queued, so that it is
/// reported the way any other malformed one is.
fn submit_format(done: Done, context: *mut c_void) -> i32 {
    submit(Job { password: Vec::new(), secret: Vec::new(), work: Work::Verify { encoded: String::new() }, done, context: context as usize })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_rfc_9106_vector() {
        let params = ParamsBuilder::new()
            .m_cost(32).t_cost(3).p_cost(4)
            .data(argon2::AssociatedData::new(&[4u8; 12]).unwrap())
            .output_len(32).build().unwrap();
        let mut out = [0u8; 32];
        engine(&[3u8; 8], params).unwrap().hash_password_into(&[1u8; 32], &[2u8; 16], &mut out).unwrap();
        let hex: String = out.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659");
    }

    #[test]
    fn hashes_then_verifies() {
        let (status, encoded) = hash(b"hunter2", &[7u8; 16], b"", 8192, 2, 1);
        assert_eq!(status, STATUS_OK);
        assert!(encoded.starts_with("$argon2id$v=19$m=8192,t=2,p=1$"), "{encoded}");
        assert_eq!(verify(b"hunter2", &encoded, b"").0, STATUS_OK);
        assert_eq!(verify(b"hunter3", &encoded, b"").0, STATUS_NO_MATCH);
    }

    #[test]
    fn a_secret_changes_the_hash() {
        let (_, plain) = hash(b"pw", &[1u8; 16], b"", 8192, 2, 1);
        let (_, peppered) = hash(b"pw", &[1u8; 16], b"pepper", 8192, 2, 1);
        assert_ne!(plain, peppered);
        assert_eq!(verify(b"pw", &peppered, b"pepper").0, STATUS_OK);
        assert_eq!(verify(b"pw", &peppered, b"").0, STATUS_NO_MATCH);
        assert_eq!(verify(b"pw", &peppered, b"other").0, STATUS_NO_MATCH);
    }

    #[test]
    fn refuses_what_is_not_argon2id_or_asks_for_too_much() {
        assert_eq!(verify(b"pw", "not a hash", b"").0, STATUS_FORMAT);
        assert_eq!(verify(b"pw", "$argon2i$v=19$m=8192,t=2,p=1$AAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", b"").0, STATUS_FORMAT);
        assert_eq!(verify(b"pw", "$argon2id$v=19$m=4194304,t=2,p=1$AAAAAAAAAAA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", b"").0, STATUS_LIMIT);
        assert_eq!(hash(b"pw", &[1u8; 16], b"", 7, 2, 1).0, STATUS_LIMIT);
        assert_eq!(hash(b"pw", &[1u8; 16], b"", 8192, 101, 1).0, STATUS_LIMIT);
        assert_eq!(hash(b"pw", &[1u8; 16], b"", 8192, 2, 17).0, STATUS_LIMIT);
        assert_eq!(hash(b"pw", &[1u8; 4], b"", 8192, 2, 1).0, STATUS_LIMIT);
    }

    extern "C" fn record(context: *mut c_void, status: i32, data: *const u8, length: usize) {
        let results = unsafe { &*(context as *const Mutex<Vec<(i32, String)>>) };
        let text = String::from_utf8(unsafe { std::slice::from_raw_parts(data, length) }.to_vec()).unwrap();
        results.lock().unwrap().push((status, text));
    }

    #[test]
    fn the_pool_answers_every_call() {
        let results: Mutex<Vec<(i32, String)>> = Mutex::new(Vec::new());
        let context = &results as *const _ as *mut c_void;
        for i in 0..16u8 {
            let password = [b'a' + i];
            let salt = [i; 16];
            assert_eq!(unsafe { slug_argon2_hash(password.as_ptr(), 1, salt.as_ptr(), 16, std::ptr::null(), 0, 8192, 2, 1, record, context) }, 0);
        }
        for _ in 0..200 {
            if results.lock().unwrap().len() == 16 { break; }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let results = results.lock().unwrap();
        assert_eq!(results.len(), 16);
        assert!(results.iter().all(|(status, text)| *status == STATUS_OK && text.starts_with("$argon2id$")));
    }
}
