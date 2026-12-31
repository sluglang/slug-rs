//! Builds a typed clutch's dynamic library: generates its shim and compiles
//! the shim with the clutch's C sources using the platform C compiler.

use std::{
    env, fs,
    path::{Component, Path, PathBuf},
    process::Command,
    time::SystemTime,
};

use crate::{
    DYNAMIC_DEFINE, ManifestError, NativeManifest, PRODUCER_HEADER, PRODUCER_HEADER_NAME,
    SHIM_C_FLAGS, generate,
};

/// The one symbol of a dynamic clutch library that the loader looks up.
const ENTRY_SYMBOL: &str = "slug_shim_get_table";

/// The C compiler used for shims: `$CC` when set, otherwise `clang` on
/// Windows and `cc` elsewhere.
#[must_use]
pub fn c_compiler() -> String {
    env::var("CC").unwrap_or_else(|_| if cfg!(windows) { "clang" } else { "cc" }.into())
}

/// Stages the clutch directory or project at `clutch_root` for `platform`, which is the
/// host's: runs its `native/stage-prerequisites.sh`, if it has one, and builds
/// the dynamic library its manifest names. Returns the library's path.
///
/// This runs what the directory holds, so call it only on one the user named.
///
/// # Errors
///
/// Returns a checked error when the manifest cannot be read, the script fails,
/// or [`build_dynamic`] does.
pub fn stage(clutch_root: &Path, platform: &str) -> Result<PathBuf, ManifestError> {
    // Not `canonicalize`: its `\\?\` paths on Windows are not ones every tool
    // here takes.
    let root = std::path::absolute(clutch_root).map_err(|error| {
        ManifestError::new("clutch", format!("{}: {error}", clutch_root.display()))
    })?;
    let file = root.join(manifest_file(&root));
    let source = fs::read_to_string(&file).map_err(|error| {
        ManifestError::new(
            "manifest",
            format!("cannot read {}: {error}", file.display()),
        )
    })?;
    let manifest = NativeManifest::from_clutch_source(&source)?;
    // The provider prefixes the shim's symbols: `slug-io-fs` is `slug_io_fs`.
    let name = source
        .parse::<toml::Table>()
        .ok()
        .and_then(|table| Some(table.get("name")?.as_str()?.to_owned()))
        .or_else(|| Some(root.file_stem()?.to_str()?.to_owned()))
        .ok_or_else(|| ManifestError::new("manifest", "the clutch has no name"))?;
    let provider = name.replace(['.', '-'], "_");
    let script = "native/stage-prerequisites.sh";
    if root.join(script).is_file() {
        run(
            Command::new("sh")
                .arg(script)
                .arg(platform)
                .current_dir(&root),
            script,
        )?;
    }
    build_dynamic(&root, &manifest, &provider, platform)
}

/// Stages `root` as [`stage`] does, if its library for `platform` is missing or
/// older than one of its [`inputs`], calling `building` first. Returns whether
/// it did.
///
/// # Errors
///
/// Returns a checked error when `root` has no native code, or [`stage`] does.
pub fn stage_if_stale(
    root: &Path,
    platform: &str,
    building: impl FnOnce(),
) -> Result<bool, ManifestError> {
    if !is_stale(root, platform)? {
        return Ok(false);
    }
    building();
    let started = SystemTime::now();
    let built = stage(root, platform)?;
    // Dated from when the build began, so that a source changed while it ran
    // is newer than it, and built again.
    fs::File::options()
        .write(true)
        .open(&built)
        .and_then(|file| file.set_modified(started))
        .map_err(|error| {
            ManifestError::new(
                "native.libraries",
                format!("cannot date {}: {error}", built.display()),
            )
        })?;
    Ok(true)
}

/// Whether the library of `root` for `platform` is missing or older than one of
/// its [`inputs`].
///
/// # Errors
///
/// Returns a checked error when `root` has no native code.
pub fn is_stale(root: &Path, platform: &str) -> Result<bool, ManifestError> {
    let manifest = read_manifest(root)?;
    let modified = |path: &Path| fs::metadata(path).and_then(|data| data.modified()).ok();
    let built = manifest
        .libraries
        .get(platform)
        .and_then(|library| modified(&root.join(library)));
    Ok(built.is_none_or(|built| {
        inputs(root)
            .iter()
            .filter_map(|input| modified(input))
            .any(|changed| changed > built)
    }))
}

/// The files that staging `root` builds from: its manifest, the headers and
/// sources it lists, and what is under `native/` and its Rust crate, apart
/// from what staging writes there.
#[must_use]
pub fn inputs(root: &Path) -> Vec<PathBuf> {
    let mut files = vec![root.join(manifest_file(root))];
    let manifest = read_manifest(root).ok();
    let mut folders = vec![root.join("native")];
    if let Some(manifest) = &manifest {
        let listed = manifest.headers.iter().chain(&manifest.sources);
        files.extend(listed.map(|path| root.join(path)));
        folders.extend(manifest.rust.iter().map(|path| root.join(path)));
    }
    let outputs = manifest.map_or_else(Vec::new, |manifest| {
        manifest
            .libraries
            .values()
            .map(|path| root.join(path))
            .collect::<Vec<_>>()
    });
    // A folder under `native/` that a library is built into holds only what
    // staging writes.
    let built_into = outputs
        .iter()
        .filter_map(|library| library.parent())
        .filter(|folder| {
            folder
                .parent()
                .is_some_and(|parent| parent.ends_with("native"))
        })
        .collect::<Vec<_>>();
    while let Some(folder) = folders.pop() {
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || name == "target" {
                continue;
            }
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                if !built_into.contains(&path.as_path()) {
                    folders.push(path);
                }
            } else if !outputs.contains(&path)
                && !name.ends_with(".shim.c")
                && name != PRODUCER_HEADER_NAME
            {
                files.push(path);
            }
        }
    }
    files
}

/// The libraries `root` names, built or not.
#[must_use]
pub fn libraries(root: &Path) -> Vec<PathBuf> {
    read_manifest(root).map_or_else(
        |_| Vec::new(),
        |manifest| {
            manifest
                .libraries
                .values()
                .map(|path| root.join(path))
                .collect()
        },
    )
}

/// The file of `root` that holds its `[native]` table: a project's is its
/// `project.toml`.
fn manifest_file(root: &Path) -> &'static str {
    if !root.join("clutch.toml").is_file() && root.join("project.toml").is_file() {
        "project.toml"
    } else {
        "clutch.toml"
    }
}

fn read_manifest(root: &Path) -> Result<NativeManifest, ManifestError> {
    let file = root.join(manifest_file(root));
    let source = fs::read_to_string(&file).map_err(|error| {
        ManifestError::new(
            "manifest",
            format!("cannot read {}: {error}", file.display()),
        )
    })?;
    NativeManifest::from_clutch_source(&source)
}

/// The warnings of the manifest of the clutch or project at `root`.
///
/// # Errors
///
/// Returns a checked error when the manifest cannot be read or is invalid.
pub fn warnings(root: &Path) -> Result<Vec<String>, ManifestError> {
    Ok(read_manifest(root)?.warnings())
}

/// Runs `command`, whose output goes where this process's does.
fn run(command: &mut Command, what: &str) -> Result<(), ManifestError> {
    let status = command.status().map_err(|error| {
        ManifestError::new(
            what,
            format!(
                "cannot start {}: {error}",
                command.get_program().to_string_lossy()
            ),
        )
    })?;
    if status.success() {
        Ok(())
    } else {
        Err(ManifestError::new(what, format!("failed: {status}")))
    }
}

/// Builds the Rust crate in `directory` of the clutch and returns its static
/// library, built for the host, as its own lockfile has it.
fn build_crate(
    clutch_root: &Path,
    directory: &str,
    platform: &str,
) -> Result<PathBuf, ManifestError> {
    let at = "native.rust.crate";
    let root = clutch_root.join(contained(directory, at)?);
    let file = root.join("Cargo.toml");
    let table = fs::read_to_string(&file)
        .map_err(|error| format!("cannot read {}: {error}", file.display()))
        .and_then(|source| {
            source
                .parse::<toml::Table>()
                .map_err(|error| format!("{}: {error}", file.display()))
        })
        .map_err(|message| ManifestError::new(at, message))?;
    let named = |section: &str| table.get(section)?.get("name")?.as_str();
    let name = named("lib")
        .map(str::to_owned)
        .or_else(|| Some(named("package")?.replace('-', "_")))
        .ok_or_else(|| ManifestError::new(at, "Cargo.toml names no package"))?;
    let target = root.join("target");
    // From the crate's directory, so that its own toolchain file applies.
    run(
        Command::new("cargo")
            .args(["build", "--quiet", "--release", "--locked", "--target-dir"])
            .arg(&target)
            .current_dir(&root),
        at,
    )?;
    let built = target
        .join("release")
        .join(if platform.starts_with("windows-") {
            format!("{name}.lib")
        } else {
            format!("lib{name}.a")
        });
    if built.is_file() {
        Ok(built)
    } else {
        Err(ManifestError::new(
            at,
            format!(
                "cargo built no {}; `crate-type` must include \"staticlib\"",
                built.display()
            ),
        ))
    }
}

/// The system libraries Rust's standard library needs beside a static library.
fn rust_system_libraries(platform: &str) -> &'static [&'static str] {
    if platform.starts_with("windows-") {
        &[
            "-lws2_32",
            "-luserenv",
            "-lntdll",
            "-lbcrypt",
            "-lkernel32",
            "-ldbghelp",
        ]
    } else if platform.starts_with("linux-") {
        &["-lpthread", "-ldl"]
    } else {
        &[]
    }
}

/// Generates the shim for `manifest` and compiles it, with the manifest's
/// sources and link libraries, into the dynamic library the manifest names
/// for `platform`. On Linux it also links libm, so that every platform offers
/// the C math functions. The generated shim is written beside the library with the
/// extension `shim.c`, with the producer header next to it on the include
/// path. Returns the library path.
///
/// # Errors
///
/// Returns a checked error when the platform has no library, a path escapes
/// `clutch_root`, a file cannot be written, or the compiler fails; a
/// compiler failure includes its diagnostics.
pub fn build_dynamic(
    clutch_root: &Path,
    manifest: &NativeManifest,
    provider: &str,
    platform: &str,
) -> Result<PathBuf, ManifestError> {
    let library = manifest.libraries.get(platform).ok_or_else(|| {
        ManifestError::new(
            "native.libraries",
            format!("no library for platform `{platform}`"),
        )
    })?;
    let output = clutch_root.join(contained(library, "native.libraries")?);
    let shim = output.with_extension("shim.c");
    let directory = output.parent().unwrap_or(clutch_root);
    fs::create_dir_all(directory).map_err(|error| {
        ManifestError::new(
            "native.libraries",
            format!("cannot create {}: {error}", directory.display()),
        )
    })?;
    fs::write(&shim, generate(manifest, provider)?).map_err(|error| {
        ManifestError::new("shim", format!("cannot write {}: {error}", shim.display()))
    })?;
    // The clutch's sources include the producer header from beside the shim.
    let header = directory.join(PRODUCER_HEADER_NAME);
    fs::write(&header, PRODUCER_HEADER).map_err(|error| {
        ManifestError::new(
            "shim",
            format!("cannot write {}: {error}", header.display()),
        )
    })?;

    let mut command = Command::new(c_compiler());
    command
        .args(SHIM_C_FLAGS)
        // Without it the compiler optimises nothing.
        .arg("-O2")
        .arg(format!("-D{DYNAMIC_DEFINE}"))
        .arg("-I")
        .arg(clutch_root)
        .arg("-I")
        .arg(directory);
    command.args(link_flags(platform));
    for source in &manifest.sources {
        command.arg(clutch_root.join(contained(source, "native.sources")?));
    }
    command.arg(&shim).arg("-o").arg(&output);
    for library in &manifest.link {
        command.arg(format!("-l{library}"));
    }
    if let Some(directory) = &manifest.rust {
        command.arg(build_crate(clutch_root, directory, platform)?);
    }
    for argument in manifest.link_args.get(platform).into_iter().flatten() {
        if argument.starts_with('-') {
            command.arg(argument);
        } else {
            command.arg(clutch_root.join(contained(argument, "native.link_args")?));
        }
    }
    if manifest.rust.is_some() {
        command.args(rust_system_libraries(platform));
    }
    // The C math functions are part of the C library everywhere except Linux,
    // where they live in a separate libm.
    if platform.starts_with("linux-") {
        command.arg("-lm");
    }
    let result = command.output().map_err(|error| {
        ManifestError::new("shim", format!("cannot start the C compiler: {error}"))
    })?;
    if !result.status.success() {
        return Err(ManifestError::new(
            "shim",
            format!(
                "C compiler failed for {}:\n{}",
                shim.display(),
                String::from_utf8_lossy(&result.stderr)
            ),
        ));
    }
    Ok(output)
}

/// The flags that make a dynamic library and keep it small: what nothing
/// reaches is dropped, as are local symbol names, and only what the loader
/// looks up, [`ENTRY_SYMBOL`], need stay exported, so that a static library a
/// clutch links, such as a Rust one with its standard library, costs only
/// what is used of it. A Windows DLL exports only what is marked for it, and
/// its linker drops the rest by default.
fn link_flags(platform: &str) -> Vec<String> {
    let flags: &[&str] = if platform.starts_with("macos-") {
        &["-dynamiclib", "-Wl,-dead_strip", "-Wl,-x", "-Wl,-S"]
    } else if platform.starts_with("windows-") {
        &["-shared"]
    } else {
        &[
            "-shared",
            "-fPIC",
            "-ffunction-sections",
            "-fdata-sections",
            "-Wl,--gc-sections",
            "-Wl,--exclude-libs,ALL",
            "-Wl,-s",
        ]
    };
    let mut flags: Vec<String> = flags.iter().map(ToString::to_string).collect();
    if platform.starts_with("macos-") {
        flags.push(format!("-Wl,-exported_symbol,_{ENTRY_SYMBOL}"));
    }
    flags
}

pub(crate) fn contained<'a>(path: &'a str, location: &str) -> Result<&'a Path, ManifestError> {
    let relative = Path::new(path);
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_) | Component::CurDir))
    {
        return Err(ManifestError::new(
            location,
            format!("`{path}` must be a relative path inside the clutch"),
        ));
    }
    Ok(relative)
}
