//! Executable-host composition for Slug.
//!
//! CLI parsing, environment and configuration policy, entry lookup, builtin
//! registration, and VM/frontend assembly belong here.

pub mod commands;
pub mod completion;
mod configuration;
mod conformance;
pub mod deps;
pub mod diagnostic;
pub mod docs;
mod documentation;
mod fixture;
mod host;
pub mod init;
#[cfg(feature = "threads")]
pub mod profile;
mod report;
mod server;
pub mod snippets;
pub mod testing;

pub use configuration::{Configuration, ConfigurationValue};
pub use conformance::FixtureRunner;
pub use fixture::{FixtureMetadata, FixtureMetadataError, FixtureOutcome};
pub use host::{
    DesktopLoader, PROJECT_MARKER, ProgramLayout, build_archive_host_vm, build_clutch_host_vm,
    build_default_host_vm, default_library_root, slug_home,
};
pub use report::capability_report_json;
pub use server::run_server;

/// Versioned interactive-session protocol and server support.
pub mod interactive;
