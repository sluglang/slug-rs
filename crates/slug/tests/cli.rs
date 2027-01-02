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

fn fixture_path(kind: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("slug-cli-{kind}-{}.slug", std::process::id()))
}

// Feature-oriented CLI test modules. Keep shared process and fixture helpers
// here so each module can focus on one observable source-language boundary.
#[cfg(feature = "concurrency")]
#[path = "cli/agent_docs.rs"]
mod agent_docs;
#[path = "cli/basics.rs"]
mod basics;
#[cfg(feature = "concurrency")]
#[path = "cli/cancellation.rs"]
mod cancellation;
#[path = "cli/catalogue.rs"]
mod catalogue;
#[path = "cli/clutch_programs.rs"]
mod clutch_programs;
#[path = "cli/collections.rs"]
mod collections;
#[path = "cli/completion.rs"]
mod completion;
#[cfg(feature = "concurrency")]
#[path = "cli/concurrency.rs"]
mod concurrency;
#[path = "cli/dependency_pins.rs"]
mod dependency_pins;
#[path = "cli/diagnostics.rs"]
mod diagnostics;
#[cfg(not(windows))]
#[path = "cli/docs.rs"]
mod docs;
#[path = "cli/enums.rs"]
mod enums;
#[path = "cli/filesystem.rs"]
mod filesystem;
#[path = "cli/init.rs"]
mod init;
#[path = "cli/language_core.rs"]
mod language_core;
#[path = "cli/literals.rs"]
mod literals;
#[path = "cli/mcp.rs"]
mod mcp;
#[path = "cli/module_types.rs"]
mod module_types;
#[path = "cli/modules.rs"]
mod modules;
#[path = "cli/narrowing.rs"]
mod narrowing;
#[cfg(feature = "native")]
#[path = "cli/native_tier.rs"]
mod native_tier;
#[path = "cli/patterns_and_cleanup.rs"]
mod patterns_and_cleanup;
#[cfg(feature = "threads")]
#[path = "cli/profile.rs"]
mod profile;
#[path = "cli/records_and_structs.rs"]
mod records_and_structs;
#[path = "cli/report.rs"]
mod report;
#[path = "cli/snippets.rs"]
mod snippets;
#[path = "cli/stage.rs"]
mod stage;
#[path = "cli/stderr.rs"]
mod stderr;
#[path = "cli/stdin.rs"]
mod stdin;
#[path = "cli/type_aliases.rs"]
mod type_aliases;
#[path = "cli/type_inference.rs"]
mod type_inference;
#[path = "cli/types_and_metadata.rs"]
mod types_and_metadata;
#[path = "cli/untrusted.rs"]
mod untrusted;
// Stops what it starts with SIGTERM.
#[cfg(unix)]
#[path = "cli/watch.rs"]
mod watch;
