//! Platform dynamic libraries for native clutches: open a library and look up
//! its symbols. A library is never closed, so its code and the addresses taken
//! from it stay valid for the rest of the process.

use std::{
    error::Error,
    ffi::{CStr, c_char, c_void},
    fmt,
    path::Path,
};

#[cfg(unix)]
use std::ffi::CString;

/// A native library that cannot be loaded or lacks a symbol.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeLibraryError {
    message: String,
}

impl NativeLibraryError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for NativeLibraryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for NativeLibraryError {}

pub(crate) struct LoadedLibrary(*mut c_void);

impl LoadedLibrary {
    #[cfg(unix)]
    unsafe fn open(path: &Path) -> Result<Self, NativeLibraryError> {
        use std::os::unix::ffi::OsStrExt;

        let path = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| NativeLibraryError::new("native library path contains a NUL byte"))?;
        // SAFETY: `path` is a NUL-terminated byte string that remains live for the call.
        let handle = unsafe { dlopen(path.as_ptr(), RTLD_NOW) };
        if handle.is_null() {
            return Err(NativeLibraryError::new(format!(
                "cannot load native library: {}",
                unsafe { loader_error() }
            )));
        }
        Ok(Self(handle))
    }

    #[cfg(windows)]
    unsafe fn open(path: &Path) -> Result<Self, NativeLibraryError> {
        use std::os::windows::ffi::OsStrExt;

        let path = path
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>();
        // SAFETY: `path` is a NUL-terminated UTF-16 string that remains live for the call.
        let handle = unsafe { LoadLibraryW(path.as_ptr()) };
        if handle.is_null() {
            return Err(NativeLibraryError::new(format!(
                "cannot load native library: {}",
                unsafe { loader_error() }
            )));
        }
        Ok(Self(handle))
    }

    /// Looks up `name` as a value of type `T`.
    ///
    /// # Safety
    ///
    /// The library must export `name` with exactly the type `T`.
    pub(crate) unsafe fn symbol<T>(&self, name: &CStr) -> Result<T, NativeLibraryError>
    where
        T: Copy,
    {
        // SAFETY: `self.0` is an open library handle and `name` is NUL-terminated.
        let symbol = unsafe { lookup_symbol(self.0, name.as_ptr()) };
        if symbol.is_null() {
            return Err(NativeLibraryError::new(format!(
                "native library is missing `{}`: {}",
                name.to_string_lossy(),
                unsafe { loader_error() }
            )));
        }
        // SAFETY: the caller guarantees the symbol has type `T`.
        Ok(unsafe { std::mem::transmute_copy(&symbol) })
    }
}

/// Opens the library at `path`.
pub(crate) fn open_library(path: &Path) -> Result<LoadedLibrary, NativeLibraryError> {
    let path = std::fs::canonicalize(path).map_err(|error| {
        NativeLibraryError::new(format!("cannot resolve native library path: {error}"))
    })?;
    // SAFETY: opening a library runs its initializers; clutch libraries are
    // trusted code selected by the clutch manifest.
    unsafe { LoadedLibrary::open(&path) }
}

#[cfg(unix)]
const RTLD_NOW: i32 = 2;

#[cfg(target_os = "macos")]
#[link(name = "System")]
unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}

#[cfg(target_os = "linux")]
#[link(name = "dl")]
unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
}

#[cfg(unix)]
unsafe fn lookup_symbol(handle: *mut c_void, name: *const c_char) -> *mut c_void {
    unsafe { dlsym(handle, name) }
}

#[cfg(windows)]
unsafe fn lookup_symbol(handle: *mut c_void, name: *const c_char) -> *mut c_void {
    unsafe { GetProcAddress(handle, name.cast()) }
}

#[cfg(unix)]
unsafe fn loader_error() -> String {
    let error = unsafe { dlerror() };
    if error.is_null() {
        return "unknown dynamic loader error".into();
    }
    // SAFETY: a non-null `dlerror` result is a NUL-terminated string that
    // stays valid until the next loader call on this thread.
    unsafe { CStr::from_ptr(error) }
        .to_string_lossy()
        .into_owned()
}

#[cfg(windows)]
unsafe fn loader_error() -> String {
    let error = unsafe { GetLastError() };
    format!("Windows error {error}")
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(path: *const u16) -> *mut c_void;
    fn GetProcAddress(handle: *mut c_void, name: *const u8) -> *mut c_void;
    fn GetLastError() -> u32;
}
