//! The typed native binding model for a clutch manifest's `[native]` table.
//!
//! The shim generator, the desktop loader, and static builds all read bindings
//! through this crate, so they derive the same canonical signature from one
//! parsed form. See `docs/decisions/2026-10-11-typed-native-manifest-bindings.md`.

mod build;
mod compat;
mod shim;
mod signature;

use std::{
    collections::{BTreeMap, HashSet},
    fmt,
};

pub use build::{
    build_dynamic, c_compiler, inputs, is_stale, libraries, stage, stage_if_stale, warnings,
};
pub use compat::check_foreign_declarations;
pub use shim::{
    DYNAMIC_DEFINE, PRODUCER_HEADER, PRODUCER_HEADER_NAME, SHIM_C_FLAGS, check, generate,
    table_function, uses_producers,
};
pub use signature::{Direction, NativeType, Parameter, Signature};
use signature::{ParsedSignature, ParsedType};

/// Version of the uniform shim entry and table layout.
pub const SHIM_ABI_VERSION: u32 = 1;

/// Maximum argument cells, and separately result cells, for one binding.
pub const MAX_CELLS: usize = 16;

/// Native interface profile a provider requires.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Profile {
    Core,
    Events,
}

/// One C call bound through a shim: a Slug-visible function or a resource
/// release.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Binding {
    pub module: String,
    /// Shim table name: the Slug function name, or `release:<resource>`.
    pub name: String,
    pub symbol: String,
    pub signature: Signature,
    /// The target cannot be addressed, so the shim skips its exact-type check.
    pub is_macro: bool,
    /// The clutch declares the function safe to call from any thread, so a
    /// `fork` may call it. It does not change the shim, so it is not part of
    /// the canonical signature.
    pub thread_safe: bool,
    /// The clutch declares that the function only waits, as for the next
    /// frame, so a profile counts its time as idle. It does not change the
    /// shim either.
    pub waits: bool,
}

impl Binding {
    /// The text a shim stores and the loader compares to detect a stale shim.
    #[must_use]
    pub fn canonical_signature(&self) -> String {
        let mut text = format!(
            "slug-shim/{SHIM_ABI_VERSION};{};{};{};",
            self.module, self.name, self.symbol
        );
        self.signature.write_canonical(&mut text);
        if self.is_macro {
            text.push_str(";macro");
        }
        text
    }
}

/// A handle type and the function that releases a still-open handle.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Resource {
    pub module: String,
    pub name: String,
    /// The pointee type; shims pass `c_type *`.
    pub c_type: String,
    pub release: Binding,
}

/// A library held by another clutch, pinned by its archive's hash.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinkedLibrary {
    pub url: String,
    /// The archive's SHA-256, 64 lowercase hex digits.
    pub sha256: String,
}

/// The parsed typed form of a clutch manifest's `[native]` table.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeManifest {
    pub profile: Profile,
    pub headers: Vec<String>,
    pub sources: Vec<String>,
    pub link: Vec<String>,
    /// `[native.rust]`: the directory of a Rust crate, relative to the clutch,
    /// whose static library the clutch's library links.
    pub rust: Option<String>,
    /// Platform name to extra linker arguments. An argument starting with `-`
    /// is passed as written; any other is a path relative to the clutch.
    pub link_args: BTreeMap<String, Vec<String>>,
    /// Platform name to dynamic library path, relative to the clutch: the
    /// libraries the clutch embeds.
    pub libraries: BTreeMap<String, String>,
    /// Platform name to the clutch that holds its library, for those the
    /// clutch links to.
    pub linked: BTreeMap<String, LinkedLibrary>,
    /// Function settings this Slug does not know, each with the bindings that
    /// set it: a later Slug's, or a misspelling. See [`Self::warnings`].
    pub ignored: BTreeMap<String, Vec<String>>,
    /// Ordered by module, then resource name.
    pub resources: Vec<Resource>,
    /// Ordered by module, then function name.
    pub functions: Vec<Binding>,
}

/// A malformed typed manifest. `location` names the manifest path of the
/// offending entry, such as `native.functions."slug.io.fs".readLineRaw`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ManifestError {
    pub location: String,
    pub message: String,
}

impl ManifestError {
    fn new(location: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            location: location.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for ManifestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.location, self.message)
    }
}

impl std::error::Error for ManifestError {}

type Table = toml::map::Map<String, toml::Value>;

type Libraries = (BTreeMap<String, String>, BTreeMap<String, LinkedLibrary>);

/// `[native.libraries]`: each platform's path, or `url` and `sha256`.
fn parse_libraries(native: &Table) -> Result<Libraries, ManifestError> {
    let mut libraries = BTreeMap::new();
    let mut linked = BTreeMap::new();
    for (platform, entry) in optional_table(native, "libraries", "native")?
        .into_iter()
        .flatten()
    {
        let location = format!("native.libraries.{platform}");
        match entry {
            toml::Value::String(path) => {
                libraries.insert(platform.clone(), path.clone());
            }
            toml::Value::Table(table) => {
                require_keys(table, &["url", "sha256"], &location)?;
                let url = required_string(table, "url", &location)?;
                let sha256 = required_string(table, "sha256", &location)?;
                if !is_address(url) {
                    return Err(ManifestError::new(location, "`url` must be an address"));
                }
                if sha256.len() != 64
                    || !sha256
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                {
                    return Err(ManifestError::new(
                        location,
                        "`sha256` must be 64 lowercase hexadecimal digits",
                    ));
                }
                linked.insert(
                    platform.clone(),
                    LinkedLibrary {
                        url: url.to_owned(),
                        sha256: sha256.to_owned(),
                    },
                );
            }
            _ => {
                return Err(ManifestError::new(
                    location,
                    "must be a path, or a table with `url` and `sha256`",
                ));
            }
        }
    }
    Ok((libraries, linked))
}

impl NativeManifest {
    /// Parses the `[native]` table of a `clutch.toml` source.
    ///
    /// # Errors
    ///
    /// Returns a checked error for invalid TOML, a missing or malformed
    /// `[native]` table, or any invalid typed binding.
    pub fn from_clutch_source(source: &str) -> Result<Self, ManifestError> {
        let root = source
            .parse::<Table>()
            .map_err(|error| ManifestError::new("manifest", format!("invalid TOML: {error}")))?;
        let native = root
            .get("native")
            .ok_or_else(|| ManifestError::new("manifest", "missing `native` table"))?;
        let native = native
            .as_table()
            .ok_or_else(|| ManifestError::new("native", "must be a table"))?;
        Self::parse(native)
    }

    /// Parses a typed `[native]` table.
    ///
    /// # Errors
    ///
    /// Returns a checked error naming the offending manifest path.
    pub fn parse(native: &Table) -> Result<Self, ManifestError> {
        require_keys(
            native,
            &[
                "profile",
                "headers",
                "sources",
                "link",
                "link_args",
                "rust",
                "libraries",
                "resources",
                "functions",
            ],
            "native",
        )?;
        // A table of libraries alone binds nothing: that of a library clutch.
        let libraries_only = native.keys().all(|key| key == "libraries");
        let profile = match if libraries_only {
            "core"
        } else {
            required_string(native, "profile", "native")?
        } {
            "core" => Profile::Core,
            "events" => Profile::Events,
            other => {
                return Err(ManifestError::new(
                    "native.profile",
                    format!("unknown profile `{other}`"),
                ));
            }
        };
        let headers = string_list(native, "headers", "native")?;
        if let Some(header) = headers.iter().find(|header| !is_include_path(header)) {
            return Err(ManifestError::new(
                "native.headers",
                format!("`{header}` cannot be included; use a relative path with `/` separators"),
            ));
        }
        let sources = string_list(native, "sources", "native")?;
        let link = string_list(native, "link", "native")?;
        let link_args = match optional_table(native, "link_args", "native")? {
            Some(table) => table
                .keys()
                .map(|platform| {
                    string_list(table, platform, "native.link_args")
                        .map(|args| (platform.clone(), args))
                })
                .collect::<Result<BTreeMap<_, _>, _>>()?,
            None => BTreeMap::new(),
        };
        let (libraries, linked) = parse_libraries(native)?;
        let rust = match optional_table(native, "rust", "native")? {
            Some(table) => {
                require_keys(table, &["crate"], "native.rust")?;
                let directory = required_string(table, "crate", "native.rust")?;
                build::contained(directory, "native.rust.crate")?;
                Some(directory.to_owned())
            }
            None => None,
        };

        let mut resources = Vec::new();
        for (module, entries) in modules(native, "resources")? {
            for (name, entry) in entries {
                let location = format!("native.resources.\"{module}\".{name}");
                resources.push(parse_resource(module, name, entry, &location)?);
            }
        }
        let (mut functions, ignored) = parse_functions(native, &resources)?;
        // TOML table order depends on crate features; shims must be deterministic.
        resources
            .sort_by(|left, right| (&left.module, &left.name).cmp(&(&right.module, &right.name)));
        functions
            .sort_by(|left, right| (&left.module, &left.name).cmp(&(&right.module, &right.name)));
        check_producer_profile(profile, &functions)?;
        if !functions.is_empty() && headers.is_empty() {
            return Err(ManifestError::new(
                "native.headers",
                "must name at least one header declaring the bound symbols",
            ));
        }
        Ok(Self {
            profile,
            headers,
            sources,
            link,
            rust,
            link_args,
            libraries,
            linked,
            ignored,
            resources,
            functions,
        })
    }

    /// One line for each unknown function setting, however many functions
    /// set it.
    #[must_use]
    pub fn warnings(&self) -> Vec<String> {
        self.ignored
            .iter()
            .map(|(key, bindings)| {
                let first = bindings.first().map_or("native.functions", String::as_str);
                let rest = match bindings.len() {
                    0 | 1 => String::new(),
                    count => format!(" and {} more", count - 1),
                };
                format!("unknown setting `{key}` ignored, on {first}{rest}")
            })
            .collect()
    }

    /// Every binding a shim table contains: functions, then resource releases.
    pub fn bindings(&self) -> impl Iterator<Item = &Binding> {
        self.functions
            .iter()
            .chain(self.resources.iter().map(|resource| &resource.release))
    }
}

/// A `producer` argument needs the `events` profile.
fn check_producer_profile(profile: Profile, functions: &[Binding]) -> Result<(), ManifestError> {
    if profile == Profile::Events {
        return Ok(());
    }
    match functions.iter().find(|binding| {
        binding
            .signature
            .parameters
            .iter()
            .any(|parameter| parameter.native_type == NativeType::Producer)
    }) {
        Some(binding) => Err(ManifestError::new(
            format!(
                "native.functions.\"{}\".{}.signature",
                binding.module, binding.name
            ),
            "a `producer` argument needs `profile = \"events\"`",
        )),
        None => Ok(()),
    }
}

fn parse_resource(
    module: &str,
    name: &str,
    entry: &toml::Value,
    location: &str,
) -> Result<Resource, ManifestError> {
    if !is_identifier(name) {
        return Err(ManifestError::new(location, "invalid resource name"));
    }
    let entry = entry
        .as_table()
        .ok_or_else(|| ManifestError::new(location, "must be a table"))?;
    require_keys(entry, &["type", "release"], location)?;
    let c_type = required_string(entry, "type", location)?;
    if !is_identifier(c_type) {
        return Err(ManifestError::new(
            format!("{location}.type"),
            format!("`{c_type}` is not a C type name"),
        ));
    }
    let release_location = format!("{location}.release");
    let release = entry
        .get("release")
        .ok_or_else(|| ManifestError::new(location, "missing `release`"))?
        .as_table()
        .ok_or_else(|| ManifestError::new(&release_location, "must be a table"))?;
    require_keys(
        release,
        &["symbol", "signature", "macro"],
        &release_location,
    )?;
    let release = parse_binding(
        module,
        &format!("release:{name}"),
        release,
        &[(module, name, c_type)],
        &release_location,
    )?;
    let own_handle = NativeType::Handle {
        resource: name.to_owned(),
        c_type: c_type.to_owned(),
    };
    let parameters = &release.signature.parameters;
    if parameters.len() != 1
        || parameters[0].direction != Direction::In
        || parameters[0].native_type != own_handle
    {
        return Err(ManifestError::new(
            format!("{release_location}.signature"),
            format!("a release takes exactly one `handle<{name}>` argument"),
        ));
    }
    if matches!(release.signature.result, Some(NativeType::Cstr { .. })) {
        return Err(ManifestError::new(
            format!("{release_location}.signature"),
            "a release result is ignored, so it cannot be text",
        ));
    }
    Ok(Resource {
        module: module.to_owned(),
        name: name.to_owned(),
        c_type: c_type.to_owned(),
        release,
    })
}

type Functions = (Vec<Binding>, BTreeMap<String, Vec<String>>);

/// `[native.functions]`: the bindings, and the settings ignored in them.
fn parse_functions(native: &Table, resources: &[Resource]) -> Result<Functions, ManifestError> {
    let mut functions = Vec::new();
    let mut ignored = BTreeMap::<String, Vec<String>>::new();
    for (module, entries) in modules(native, "functions")? {
        for (name, entry) in entries {
            let location = format!("native.functions.\"{module}\".{name}");
            functions.push(parse_function(module, name, entry, resources, &location)?);
            for key in entry.as_table().into_iter().flat_map(Table::keys) {
                if !FUNCTION_SETTINGS.contains(&key.as_str()) {
                    ignored
                        .entry(key.clone())
                        .or_default()
                        .push(location.clone());
                }
            }
        }
    }
    for bindings in ignored.values_mut() {
        bindings.sort();
    }
    Ok((functions, ignored))
}

/// The settings of a function binding. Any other is ignored, so that a clutch
/// can use a later Slug's setting and still run on this one.
const FUNCTION_SETTINGS: [&str; 5] = ["symbol", "signature", "macro", "thread_safe", "waits"];

fn parse_function(
    module: &str,
    name: &str,
    entry: &toml::Value,
    resources: &[Resource],
    location: &str,
) -> Result<Binding, ManifestError> {
    if !is_identifier(name) {
        return Err(ManifestError::new(location, "invalid function name"));
    }
    let entry = entry
        .as_table()
        .ok_or_else(|| ManifestError::new(location, "must be a table"))?;
    let flag = |key: &str| match entry.get(key) {
        None => Ok(false),
        Some(value) => value
            .as_bool()
            .ok_or_else(|| ManifestError::new(format!("{location}.{key}"), "must be a boolean")),
    };
    let thread_safe = flag("thread_safe")?;
    let waits = flag("waits")?;
    let handles = resources
        .iter()
        .map(|resource| {
            (
                resource.module.as_str(),
                resource.name.as_str(),
                resource.c_type.as_str(),
            )
        })
        .collect::<Vec<_>>();
    Ok(Binding {
        thread_safe,
        waits,
        ..parse_binding(module, name, entry, &handles, location)?
    })
}

fn parse_binding(
    module: &str,
    name: &str,
    entry: &Table,
    handles: &[(&str, &str, &str)],
    location: &str,
) -> Result<Binding, ManifestError> {
    let symbol = required_string(entry, "symbol", location)?;
    if !is_identifier(symbol) {
        return Err(ManifestError::new(
            format!("{location}.symbol"),
            format!("`{symbol}` is not a C identifier"),
        ));
    }
    let is_macro = match entry.get("macro") {
        None => false,
        Some(value) => value
            .as_bool()
            .ok_or_else(|| ManifestError::new(format!("{location}.macro"), "must be a boolean"))?,
    };
    let signature_location = format!("{location}.signature");
    let text = required_string(entry, "signature", location)?;
    let parsed = signature::parse(text)
        .map_err(|message| ManifestError::new(&signature_location, message))?;
    let signature = resolve(parsed, module, handles)
        .map_err(|message| ManifestError::new(&signature_location, message))?;
    validate(&signature).map_err(|message| ManifestError::new(&signature_location, message))?;
    Ok(Binding {
        module: module.to_owned(),
        name: name.to_owned(),
        symbol: symbol.to_owned(),
        signature,
        is_macro,
        thread_safe: false,
        waits: false,
    })
}

/// Resolves each handle against the clutch's `(module, resource, C type)`
/// triples: `handle<R>` in the binding's own module, `handle<module.R>` in any
/// module of the clutch. A same-module handle is spelled `R` canonically.
fn resolve(
    parsed: ParsedSignature,
    own_module: &str,
    handles: &[(&str, &str, &str)],
) -> Result<Signature, String> {
    let resolve_type = |parsed: ParsedType| -> Result<NativeType, String> {
        Ok(match parsed {
            ParsedType::Plain(native_type) => {
                if let NativeType::Str { owned: Some(free) }
                | NativeType::Bytes { owned: Some(free) } = &native_type
                    && !is_identifier(free)
                {
                    return Err(format!("`{free}` is not a C identifier"));
                }
                native_type
            }
            ParsedType::Cstr { owned } => {
                if let Some(free) = &owned
                    && !is_identifier(free)
                {
                    return Err(format!("`{free}` is not a C identifier"));
                }
                NativeType::Cstr { owned }
            }
            ParsedType::Handle { resource } => {
                let (module, name) = resource
                    .rsplit_once('.')
                    .unwrap_or((own_module, resource.as_str()));
                let (_, _, c_type) = handles
                    .iter()
                    .find(|(owner, candidate, _)| *owner == module && *candidate == name)
                    .ok_or_else(|| {
                        if module == own_module {
                            format!("unknown resource `{name}` in this module")
                        } else {
                            format!("unknown resource `{name}` in module `{module}`")
                        }
                    })?;
                NativeType::Handle {
                    resource: if module == own_module {
                        name.to_owned()
                    } else {
                        format!("{module}.{name}")
                    },
                    c_type: (*c_type).to_owned(),
                }
            }
        })
    };
    let parameters = parsed
        .parameters
        .into_iter()
        .map(|parameter| {
            Ok(Parameter {
                direction: parameter.direction,
                native_type: resolve_type(parameter.native_type)?,
                name: parameter.name,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let result = parsed.result.map(resolve_type).transpose()?;
    Ok(Signature { parameters, result })
}

fn validate(signature: &Signature) -> Result<(), String> {
    let mut closes = 0usize;
    for parameter in &signature.parameters {
        let native_type = &parameter.native_type;
        match parameter.direction {
            Direction::In => {
                if matches!(
                    native_type,
                    NativeType::Cstr { owned: Some(_) }
                        | NativeType::Str { owned: Some(_) }
                        | NativeType::Bytes { owned: Some(_) }
                ) {
                    return Err("only a result can be `owned`".into());
                }
            }
            Direction::Out => {
                if *native_type == NativeType::Producer {
                    return Err("a `producer` is an argument only".into());
                }
            }
            Direction::Close => {
                if !matches!(native_type, NativeType::Handle { .. }) {
                    return Err("only a `handle` parameter can be `close`".into());
                }
                closes += 1;
            }
        }
    }
    if closes > 1 {
        return Err("at most one parameter can be `close`".into());
    }
    if matches!(
        signature.result,
        Some(NativeType::Str { .. } | NativeType::Bytes { .. })
    ) {
        return Err("a `str` or `bytes` result must be an `out` parameter".into());
    }
    if signature.result == Some(NativeType::Producer) {
        return Err("a `producer` is an argument only".into());
    }
    if signature.argument_cells() > MAX_CELLS {
        return Err(format!("more than {MAX_CELLS} argument cells"));
    }
    if signature.result_cells() > MAX_CELLS {
        return Err(format!("more than {MAX_CELLS} result cells"));
    }
    Ok(())
}

/// Returns each `"module" = { name = entry }` group of a binding table, with
/// validated module names.
fn modules<'a>(native: &'a Table, key: &str) -> Result<Vec<(&'a str, &'a Table)>, ManifestError> {
    let location = format!("native.{key}");
    optional_table(native, key, "native")?
        .into_iter()
        .flatten()
        .map(|(module, entries)| {
            if !is_module_name(module) {
                return Err(ManifestError::new(
                    &location,
                    format!("invalid module name `{module}`"),
                ));
            }
            entries
                .as_table()
                .map(|entries| (module.as_str(), entries))
                .ok_or_else(|| {
                    ManifestError::new(format!("{location}.\"{module}\""), "must be a table")
                })
        })
        .collect()
}

fn require_keys(table: &Table, allowed: &[&str], location: &str) -> Result<(), ManifestError> {
    let allowed = allowed.iter().copied().collect::<HashSet<_>>();
    match table.keys().find(|key| !allowed.contains(key.as_str())) {
        Some(key) => Err(ManifestError::new(location, format!("unknown key `{key}`"))),
        None => Ok(()),
    }
}

fn required_string<'a>(
    table: &'a Table,
    key: &str,
    location: &str,
) -> Result<&'a str, ManifestError> {
    table
        .get(key)
        .ok_or_else(|| ManifestError::new(location, format!("missing `{key}`")))?
        .as_str()
        .ok_or_else(|| ManifestError::new(format!("{location}.{key}"), "must be a string"))
}

fn string_list(table: &Table, key: &str, location: &str) -> Result<Vec<String>, ManifestError> {
    let Some(value) = table.get(key) else {
        return Ok(Vec::new());
    };
    let location = format!("{location}.{key}");
    value
        .as_array()
        .ok_or_else(|| ManifestError::new(&location, "must be an array of strings"))?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| ManifestError::new(&location, "must be an array of strings"))
        })
        .collect()
}

fn optional_table<'a>(
    table: &'a Table,
    key: &str,
    location: &str,
) -> Result<Option<&'a Table>, ManifestError> {
    table
        .get(key)
        .map(|value| {
            value
                .as_table()
                .ok_or_else(|| ManifestError::new(format!("{location}.{key}"), "must be a table"))
        })
        .transpose()
}

/// Whether `url` can say where to get an archive: not empty, with no control
/// characters or surrounding whitespace, and, when it has a scheme, no
/// whitespace at all. A filesystem path may hold spaces. A `file:` URL takes
/// an absolute path: `file://../x` would name a host, not a relative path.
#[must_use]
pub fn is_address(url: &str) -> bool {
    if url.contains("://") && url.chars().any(char::is_whitespace) {
        return false;
    }
    if let Some(path) = url.strip_prefix("file://")
        && !path.starts_with('/')
        && !std::path::Path::new(path).is_absolute()
    {
        return false;
    }
    !url.is_empty() && url.trim() == url && !url.chars().any(char::is_control)
}

fn is_identifier(text: &str) -> bool {
    let mut characters = text.chars();
    characters
        .next()
        .is_some_and(|first| first == '_' || first.is_ascii_alphabetic())
        && characters.all(|character| character == '_' || character.is_ascii_alphanumeric())
}

/// A path the generated shim can spell as `#include "path"`.
fn is_include_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && path
            .chars()
            .all(|character| character.is_ascii_graphic() && !matches!(character, '"' | '\\'))
}

fn is_module_name(name: &str) -> bool {
    name.split('.').all(|part| {
        !part.is_empty()
            && part
                .chars()
                .all(|character| character == '_' || character.is_ascii_alphanumeric())
    })
}

#[cfg(test)]
mod tests {
    use super::is_address;

    #[test]
    fn a_path_may_hold_spaces_and_a_url_may_not() {
        for good in [
            "/a b/c.clutch",
            r"C:\Users\A B\c.clutch",
            "https://x/c.clutch",
            "../c.clutch",
            "file:///c.clutch",
        ] {
            assert!(is_address(good), "{good}");
        }
        for bad in [
            "",
            " /c.clutch",
            "/c.clutch ",
            "a\nb",
            "https://x/a b",
            "file:///a b",
            "file://../c",
        ] {
            assert!(!is_address(bad), "{bad:?}");
        }
    }
}
