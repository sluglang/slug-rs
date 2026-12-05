use std::{fs, process::Command};

fn workspace_root() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("workspace root")
        .to_path_buf()
}

fn slug() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_slug"));
    command.env("SLUG_HOME", workspace_root());
    command
}

fn channel_source(source: &str) -> String {
    format!(
        "val {{ await, recv, send }} = import(\"slug.channel\")\n{}",
        source.replace("channel(", "chan(")
    )
}

/// Whether this run previews strict typing, `SLUG_STRICT=1`.
fn strict_preview() -> bool {
    std::env::var_os("SLUG_STRICT").is_some_and(|value| !value.is_empty() && value != "0")
}

/// Ends a test of gradual typing itself, as of an untyped parameter's
/// inferred type, when the run previews strict typing, under which it has
/// nothing to test. The switch to strict typing deletes every test that
/// uses it.
macro_rules! gradual_only {
    () => {
        if crate::strict_preview() {
            return;
        }
    };
}

fn fixture_path(kind: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("slug-cli-{kind}-{}.slug", std::process::id()))
}

// Feature-oriented CLI test modules. Keep shared process and fixture helpers
// here so each module can focus on one observable source-language boundary.
#[path = "cli/basics.rs"]
mod basics;
#[cfg(feature = "concurrency")]
#[path = "cli/concurrency.rs"]
mod concurrency;
#[path = "cli/diagnostics.rs"]
mod diagnostics;
#[path = "cli/filesystem.rs"]
mod filesystem;
#[path = "cli/language_core.rs"]
mod language_core;
#[path = "cli/modules.rs"]
mod modules;
#[cfg(feature = "native")]
#[path = "cli/native_tier.rs"]
mod native_tier;
#[path = "cli/patterns_and_cleanup.rs"]
mod patterns_and_cleanup;
#[path = "cli/report.rs"]
mod report;
#[path = "cli/stdin.rs"]
mod stdin;
#[path = "cli/types_and_metadata.rs"]
mod types_and_metadata;
#[path = "cli/types_and_values.rs"]
mod types_and_values;
