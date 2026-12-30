//! Desktop activation for typed native clutches: load the shim library,
//! and install its table through the shared adapter.
//!
//! See `docs/decisions/2026-10-11-typed-native-manifest-bindings.md`.

use std::path::Path;

use slug_native_adapter::{ExpectedBinding, Installed, abi::GetTable};
use slug_native_manifest::{Binding, NativeManifest};

use crate::dynamic_library::open_library;

/// Loads a typed clutch's library and returns its Slug-visible functions.
pub(crate) fn load(library: &Path, manifest: &NativeManifest) -> Result<Installed, String> {
    let library = open_library(library).map_err(|error| error.to_string())?;
    // SAFETY: a dynamic shim exports `slug_shim_get_table` with this type.
    let get_table: GetTable =
        unsafe { library.symbol(c"slug_shim_get_table") }.map_err(|error| error.to_string())?;
    // SAFETY: the table function takes no arguments and returns a static table.
    let table = unsafe { get_table() };
    let signatures = manifest
        .bindings()
        .map(Binding::canonical_signature)
        .collect::<Vec<_>>();
    let expected = manifest
        .bindings()
        .zip(&signatures)
        .map(|(binding, signature)| ExpectedBinding {
            module: &binding.module,
            name: &binding.name,
            signature,
        })
        .collect::<Vec<_>>();
    // SAFETY: the table belongs to a library that is never closed, and a
    // generated shim's entries follow the contract for the signatures it lists.
    let installed = unsafe { slug_native_adapter::install(table, &expected) }
        .map_err(|error| error.to_string())?;
    // A fork may call only the functions the manifest declares thread-safe.
    for binding in manifest.bindings().filter(|binding| binding.thread_safe) {
        for function in &installed.functions {
            if function.module_name() == binding.module && function.name() == binding.name {
                function
                    .declare_thread_safe()
                    .map_err(|error| error.to_string())?;
            }
        }
    }
    for binding in manifest.bindings().filter(|binding| binding.waits) {
        for function in &installed.functions {
            if function.module_name() == binding.module && function.name() == binding.name {
                function.declare_waits();
            }
        }
    }
    Ok(installed)
}
