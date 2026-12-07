//! Versioned serialization primitives for `.cslug` VM artifacts.
//!
//! The codec stays adjacent to the VM because decoding is an executable
//! validation boundary.
//!
//! This module holds the format's header, limits, errors, and artifact
//! types; its children hold the rest:
//!
//! - `encode`: writing an artifact and each module's program.
//! - `decode`: reading and validating an artifact's envelope and programs.
//! - `reader`: the bounded, checked reader records are decoded with.
//! - `host`: running an artifact's closed graph of modules.

mod decode;
mod encode;
mod host;
mod reader;
#[cfg(test)]
mod tests;

pub use decode::{decode, validate_envelope};
pub use encode::encode;
pub use host::{ArtifactHost, StaticProvider, StaticProviderError};

use crate::Program;
use alloc::string::String;
use alloc::vec::Vec;

/// The exact byte count of a version-1 `.cslug` header.
pub const HEADER_LENGTH: usize = 12;

const MAGIC: [u8; 4] = *b"CSLG";
const FORMAT_VERSION: u16 = 2;
const VM_COMPATIBILITY_VERSION: u16 = 1;
const DEFAULT_STRING_BYTES: usize = 1024 * 1024;

/// The fixed header that identifies a version-1 `.cslug` artifact.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Header {
    format_version: u16,
    vm_compatibility_version: u16,
    flags: u32,
}

impl Header {
    /// Returns the header of the format this VM reads and writes.
    #[must_use]
    pub const fn current() -> Self {
        Self {
            format_version: FORMAT_VERSION,
            vm_compatibility_version: VM_COMPATIBILITY_VERSION,
            flags: 0,
        }
    }

    /// Returns the artifact binary-schema version.
    #[must_use]
    pub const fn format_version(self) -> u16 {
        self.format_version
    }

    /// Returns the VM/bytecode compatibility version.
    #[must_use]
    pub const fn vm_compatibility_version(self) -> u16 {
        self.vm_compatibility_version
    }

    /// Writes this header in its canonical 12-byte representation.
    #[must_use]
    pub fn encode(self) -> [u8; HEADER_LENGTH] {
        let mut bytes = [0; HEADER_LENGTH];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4..6].copy_from_slice(&self.format_version.to_le_bytes());
        bytes[6..8].copy_from_slice(&self.vm_compatibility_version.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.flags.to_le_bytes());
        bytes
    }

    /// Decodes and validates a version-1 artifact header.
    ///
    /// # Errors
    ///
    /// Returns a checked codec error for truncated input, bad magic, an
    /// unsupported version, or version-1 flags other than zero.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let header = bytes
            .get(..HEADER_LENGTH)
            .ok_or(Error::Truncated { context: "header" })?;
        if header[..4] != MAGIC {
            return Err(Error::BadHeader("expected CSLG magic".into()));
        }
        let format_version = u16::from_le_bytes([header[4], header[5]]);
        if format_version != FORMAT_VERSION {
            return Err(Error::UnsupportedFormatVersion(format_version));
        }
        let vm_compatibility_version = u16::from_le_bytes([header[6], header[7]]);
        if vm_compatibility_version != VM_COMPATIBILITY_VERSION {
            return Err(Error::UnsupportedVmCompatibility(vm_compatibility_version));
        }
        let flags = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
        if flags != 0 {
            return Err(Error::UnsupportedFlags(flags));
        }
        Ok(Self {
            format_version,
            vm_compatibility_version,
            flags,
        })
    }
}

/// Checked failures while encoding or decoding a `.cslug` artifact.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Error {
    /// Input ended before a required field was fully available.
    Truncated { context: &'static str },
    /// The artifact's fixed header is malformed.
    BadHeader(String),
    /// The artifact schema is not supported by this VM.
    UnsupportedFormatVersion(u16),
    /// The artifact requires a different VM/bytecode representation.
    UnsupportedVmCompatibility(u16),
    /// The artifact requests unsupported format features.
    UnsupportedFlags(u32),
    /// An unsigned LEB128 integer is malformed or not shortest-form.
    NonCanonicalInteger { context: &'static str },
    /// A bounded artifact resource would exceed the caller's configured limit.
    LimitExceeded { context: &'static str },
    /// A length-delimited string contains invalid UTF-8.
    InvalidUtf8 { context: &'static str },
    /// Section ordering or framing does not match the version-1 envelope.
    InvalidStructure(String),
    /// A graph index or duplicate graph key is invalid.
    InvalidReference(String),
    /// A value is outside the source-derived version-1 subset.
    UnsupportedValue(String),
    /// Decoded bytecode violates a VM executable invariant.
    InvalidExecutable(String),
}

impl core::fmt::Display for Error {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Truncated { context } => write!(formatter, "truncated .cslug {context}"),
            Self::BadHeader(message) => write!(formatter, "invalid .cslug header: {message}"),
            Self::UnsupportedFormatVersion(version) => {
                write!(formatter, "unsupported .cslug format version {version}")
            }
            Self::UnsupportedVmCompatibility(version) => {
                write!(
                    formatter,
                    "unsupported .cslug VM compatibility version {version}"
                )
            }
            Self::UnsupportedFlags(flags) => {
                write!(formatter, "unsupported .cslug flags {flags:#x}")
            }
            Self::NonCanonicalInteger { context } => {
                write!(formatter, "invalid .cslug integer for {context}")
            }
            Self::LimitExceeded { context } => {
                write!(formatter, ".cslug limit exceeded: {context}")
            }
            Self::InvalidUtf8 { context } => write!(formatter, "invalid .cslug UTF-8 {context}"),
            Self::InvalidStructure(message) => {
                write!(formatter, "invalid .cslug structure: {message}")
            }
            Self::InvalidReference(message) => {
                write!(formatter, "invalid .cslug reference: {message}")
            }
            Self::UnsupportedValue(message) => {
                write!(formatter, "unsupported .cslug value: {message}")
            }
            Self::InvalidExecutable(message) => {
                write!(formatter, "invalid .cslug executable: {message}")
            }
        }
    }
}

#[cfg(not(target_os = "none"))]
impl std::error::Error for Error {}

/// Writes the canonical version-1 header to an artifact buffer.
pub fn encode_header(output: &mut Vec<u8>) {
    output.extend(Header::current().encode());
}

/// An owned closed module graph suitable for `.cslug` persistence.
#[derive(Clone, Debug)]
pub struct Artifact {
    /// Index of the program entry module in `modules`.
    pub root: usize,
    /// Every resolved program, identified by its logical module key.
    pub modules: Vec<Module>,
    /// The complete logical import resolver table.
    pub imports: Vec<ImportEdge>,
}

/// One module belonging to a closed `.cslug` artifact.
#[derive(Clone, Debug)]
pub struct Module {
    /// Stable logical module identity.
    pub key: String,
    /// Module-qualified name used by VM host services.
    pub name: String,
    /// Installed executable program.
    pub program: Program,
}

/// A logical import resolved within an [`Artifact`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportEdge {
    /// Index of the importing module.
    pub importer: usize,
    /// Logical name passed to `import()`.
    pub name: String,
    /// Index of the resolved module.
    pub target: usize,
}

/// Resource bounds enforced before the envelope reader allocates or recurses.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    /// Maximum complete artifact byte length.
    pub artifact_bytes: usize,
    /// Maximum one section payload byte length.
    pub section_bytes: usize,
    /// Maximum closed-graph members.
    pub modules: usize,
    /// Maximum closed-graph import edges.
    pub imports: usize,
    /// Maximum UTF-8 string byte length.
    pub string_bytes: usize,
    /// Maximum chunks in one decoded module program.
    pub chunks_per_module: usize,
    /// Maximum entries in one decoded program table or chunk pool.
    pub entries_per_table: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            artifact_bytes: 64 * 1024 * 1024,
            section_bytes: 32 * 1024 * 1024,
            modules: 4_096,
            imports: 16_384,
            string_bytes: DEFAULT_STRING_BYTES,
            chunks_per_module: 65_535,
            entries_per_table: 1_048_576,
        }
    }
}
