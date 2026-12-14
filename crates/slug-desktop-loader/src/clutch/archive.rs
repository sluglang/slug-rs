//! Clutch archives: a clutch's files in one zip file.
//!
//! The reader checks the whole central directory when the archive opens and
//! decompresses a member only when it is read. It accepts the subset of zip
//! that [`write_archive`] produces and common tools write: stored and deflate
//! members, no encryption, no zip64, one disk, and an optional `#!` line
//! before the first member.

use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use crate::store::sha256_hex;

/// The most bytes one member may hold once decompressed: the asset limit.
pub(crate) const MAX_MEMBER_BYTES: u64 = 16 * 1024 * 1024;
/// The most members an archive may hold.
pub(crate) const MAX_MEMBERS: usize = 10_000;
/// The most bytes an archive's members may hold in all once decompressed,
/// and the largest archive file read.
pub(crate) const MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
/// The longest member name, in bytes, and the most parts it may have. The
/// index holds each directory a name implies, so these bound what one member
/// costs, and the last bounds them all together.
const MAX_NAME_BYTES: usize = 512;
const MAX_NAME_PARTS: usize = 64;
const MAX_INDEX_BYTES: usize = 16 * 1024 * 1024;

const LOCAL_HEADER: u32 = 0x0403_4b50;
const CENTRAL_HEADER: u32 = 0x0201_4b50;
const END_OF_CENTRAL_DIRECTORY: u32 = 0x0605_4b50;
const END_RECORD_LENGTH: usize = 22;
const CENTRAL_HEADER_LENGTH: usize = 46;
const LOCAL_HEADER_LENGTH: usize = 30;
const STORED: u16 = 0;
const DEFLATED: u16 = 8;
const UNIX: u8 = 3;
const FILE_TYPE_MASK: u32 = 0o170_000;
const REGULAR_FILE: u32 = 0o100_000;
const DIRECTORY: u32 = 0o040_000;

/// One file in an archive, as its central directory describes it.
#[derive(Clone, Debug)]
struct Member {
    method: u16,
    crc: u32,
    /// Where its compressed data starts in the archive's bytes.
    data: usize,
    compressed: usize,
    size: u64,
}

/// An opened, checked clutch archive.
#[derive(Debug)]
pub(crate) struct ClutchArchive {
    /// The archive file, canonical.
    path: PathBuf,
    bytes: Vec<u8>,
    /// The hash of `bytes`, computed when first asked for.
    sha256: OnceCell<String>,
    files: BTreeMap<String, Member>,
    /// Every directory a member's name implies or an entry names.
    directories: BTreeSet<String>,
}

impl ClutchArchive {
    /// Reads and checks the archive at `path`.
    ///
    /// # Errors
    ///
    /// Returns a message naming the archive when it cannot be read or breaks
    /// a rule of the clutch archive format.
    pub(crate) fn open(path: &Path) -> Result<Self, String> {
        let path = fs::canonicalize(path)
            .map_err(|error| format!("cannot access clutch archive {}: {error}", path.display()))?;
        let invalid =
            |message: String| format!("invalid clutch archive {}: {message}", path.display());
        let length = fs::metadata(&path)
            .map_err(|error| format!("cannot read clutch archive {}: {error}", path.display()))?
            .len();
        if length > MAX_TOTAL_BYTES {
            return Err(invalid(format!(
                "it is {length} bytes, more than the {MAX_TOTAL_BYTES}-byte limit"
            )));
        }
        let bytes = fs::read(&path)
            .map_err(|error| format!("cannot read clutch archive {}: {error}", path.display()))?;
        let (files, directories) = parse(&bytes).map_err(invalid)?;
        Ok(Self {
            path,
            bytes,
            sha256: OnceCell::new(),
            files,
            directories,
        })
    }

    /// The archive file, canonical.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The hash of the bytes that were read, which the store names it by.
    pub(crate) fn sha256(&self) -> &str {
        self.sha256.get_or_init(|| sha256_hex(&self.bytes))
    }

    /// Whether `name` is a file in the archive.
    pub(crate) fn is_file(&self, name: &str) -> bool {
        self.files.contains_key(name)
    }

    /// Whether `name` is a directory in the archive.
    pub(crate) fn is_directory(&self, name: &str) -> bool {
        self.directories.contains(name)
    }

    /// The names of the files and directories directly in `directory`, or
    /// at the root when it is empty.
    pub(crate) fn entries(&self, directory: &str) -> Vec<String> {
        let prefix = if directory.is_empty() {
            String::new()
        } else {
            format!("{directory}/")
        };
        let mut entries = self
            .files
            .keys()
            .chain(self.directories.iter())
            .filter_map(|name| name.strip_prefix(&prefix))
            .filter(|rest| !rest.is_empty() && !rest.contains('/'))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        entries.sort();
        entries.dedup();
        entries
    }

    /// The decompressed bytes of file `name`.
    ///
    /// # Errors
    ///
    /// Returns a message when `name` is not a file in the archive or its
    /// data does not match what the central directory says of it.
    pub(crate) fn read(&self, name: &str) -> Result<Vec<u8>, String> {
        let member = self
            .files
            .get(name)
            .ok_or_else(|| format!("{} has no file `{name}`", self.path.display()))?;
        let corrupt = |message: &str| {
            format!(
                "invalid clutch archive {}: `{name}` {message}",
                self.path.display()
            )
        };
        let data = &self.bytes[member.data..member.data + member.compressed];
        let size = usize::try_from(member.size).map_err(|_| corrupt("is too large"))?;
        let contents = match member.method {
            STORED => data.to_vec(),
            _ => miniz_oxide::inflate::decompress_to_vec_with_limit(data, size)
                .map_err(|_| corrupt("does not decompress to its stated size"))?,
        };
        if contents.len() != size {
            return Err(corrupt("does not decompress to its stated size"));
        }
        if crc32(&contents) != member.crc {
            return Err(corrupt("does not match its checksum"));
        }
        Ok(contents)
    }
}

type Contents = (BTreeMap<String, Member>, BTreeSet<String>);

fn parse(bytes: &[u8]) -> Result<Contents, String> {
    let end = find_end_record(bytes)?;
    let field16 = |offset| u16_at(bytes, end + offset);
    let field32 = |offset| u32_at(bytes, end + offset);
    let entries = field16(10)?;
    if field16(4)? != 0 || field16(6)? != 0 || field16(8)? != entries {
        return Err("it spans more than one disk".into());
    }
    let directory_size = field32(12)? as usize;
    let directory_offset = field32(16)? as usize;
    if entries == u16::MAX
        || directory_size == u32::MAX as usize
        || directory_offset == u32::MAX as usize
    {
        return Err("zip64 archives are not supported".into());
    }
    if usize::from(entries) > MAX_MEMBERS {
        return Err(format!(
            "it has {entries} members, more than the limit of {MAX_MEMBERS}"
        ));
    }
    // Bytes prepended to an archive written without them, as a `#!` line
    // added by `cat`, shift every offset by the same amount.
    let base = end
        .checked_sub(directory_size)
        .and_then(|start| start.checked_sub(directory_offset))
        .ok_or("its central directory lies outside the file")?;
    let directory_start = base + directory_offset;

    let mut index = Index::default();
    let mut cursor = directory_start;
    for _ in 0..entries {
        let entry = CentralEntry::read(bytes, cursor)?;
        cursor = entry.next;
        if cursor > end {
            return Err("its central directory is malformed".into());
        }
        index.add(bytes, base, directory_start, &entry)?;
    }
    if cursor != directory_start + directory_size {
        return Err("its central directory is malformed".into());
    }
    index.spans.sort_unstable();
    if index.spans.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err("two members' data overlap".into());
    }
    let first = index
        .first_local
        .unwrap_or(directory_start)
        .min(directory_start);
    check_prefix(&bytes[..first])?;
    Ok((index.files, index.directories))
}

/// One central directory entry's fields.
struct CentralEntry<'a> {
    made_by: u16,
    flags: u16,
    method: u16,
    crc: u32,
    compressed: u32,
    size: u32,
    disk: u16,
    attributes: u32,
    /// Its local header's offset, before any prepended bytes.
    local: u32,
    name: &'a [u8],
    /// Where the next entry starts.
    next: usize,
}

impl<'a> CentralEntry<'a> {
    fn read(bytes: &'a [u8], start: usize) -> Result<Self, String> {
        if u32_at(bytes, start)? != CENTRAL_HEADER {
            return Err("its central directory is malformed".into());
        }
        let field16 = |offset| u16_at(bytes, start + offset);
        let field32 = |offset| u32_at(bytes, start + offset);
        let name_length = usize::from(field16(28)?);
        let variable = name_length + usize::from(field16(30)?) + usize::from(field16(32)?);
        Ok(Self {
            made_by: field16(4)?,
            flags: field16(8)?,
            method: field16(10)?,
            crc: field32(16)?,
            compressed: field32(20)?,
            size: field32(24)?,
            disk: field16(34)?,
            attributes: field32(38)?,
            local: field32(42)?,
            name: slice(bytes, start + CENTRAL_HEADER_LENGTH, name_length)?,
            next: start + CENTRAL_HEADER_LENGTH + variable,
        })
    }
}

/// What the entries read so far hold.
#[derive(Default)]
struct Index {
    files: BTreeMap<String, Member>,
    directories: BTreeSet<String>,
    /// Each member and implied directory name, by its lowercase spelling.
    folded: BTreeMap<String, String>,
    /// The bytes of the names in `folded`.
    indexed: usize,
    /// Each file's local header and data: where it starts and ends.
    spans: Vec<(usize, usize)>,
    /// The lowest local header offset of any entry, file or directory.
    first_local: Option<usize>,
    total: u64,
}

impl Index {
    /// Checks `entry` and adds it, given how far prepended bytes shift
    /// offsets (`base`) and where the central directory starts.
    fn add(
        &mut self,
        bytes: &[u8],
        base: usize,
        directory_start: usize,
        entry: &CentralEntry<'_>,
    ) -> Result<(), String> {
        let raw = std::str::from_utf8(entry.name)
            .map_err(|_| "a member name is not UTF-8".to_string())?;
        if entry.flags & 1 != 0 {
            return Err(format!("member `{raw}` is encrypted"));
        }
        if entry.disk != 0 {
            return Err("it spans more than one disk".into());
        }
        if entry.compressed == u32::MAX || entry.size == u32::MAX || entry.local == u32::MAX {
            return Err("zip64 archives are not supported".into());
        }
        let (name, is_directory) = match raw.strip_suffix('/') {
            Some(name) => (name, true),
            None => (raw, false),
        };
        check_name(name)?;
        let local = base + entry.local as usize;
        self.first_local = Some(self.first_local.map_or(local, |first| first.min(local)));
        if entry.made_by.to_be_bytes()[0] == UNIX {
            let kind = (entry.attributes >> 16) & FILE_TYPE_MASK;
            let expected = if is_directory {
                DIRECTORY
            } else {
                REGULAR_FILE
            };
            if kind != 0 && kind != expected {
                return Err(format!(
                    "member `{name}` is not a regular file or directory, such as a link"
                ));
            }
        }
        self.add_name(name, is_directory)?;
        if is_directory {
            return if entry.size == 0 {
                Ok(())
            } else {
                Err(format!("directory `{name}` holds data"))
            };
        }
        let member = self.check_file(bytes, base, directory_start, name, entry)?;
        self.files.insert(name.to_owned(), member);
        Ok(())
    }

    /// Records `name` and each directory it implies, each of which must
    /// differ from every other name ignoring case.
    fn add_name(&mut self, name: &str, is_directory: bool) -> Result<(), String> {
        if name.len() > MAX_NAME_BYTES || name.split('/').count() > MAX_NAME_PARTS {
            return Err(format!(
                "a member name is over {MAX_NAME_BYTES} bytes or {MAX_NAME_PARTS} parts"
            ));
        }
        let mut implied = name
            .match_indices('/')
            .map(|(index, _)| (&name[..index], true))
            .collect::<Vec<_>>();
        implied.push((name, is_directory));
        for (path, directory) in implied {
            let key = path.to_lowercase();
            match self.folded.get(&key) {
                Some(existing)
                    if existing == path && directory && self.directories.contains(path) => {}
                Some(existing) => {
                    return Err(format!(
                        "members `{existing}` and `{path}` have the same name ignoring case, or one is both a file and a directory"
                    ));
                }
                None => {
                    self.indexed += path.len();
                    if self.indexed > MAX_INDEX_BYTES {
                        return Err(format!(
                            "its member names add up to more than {MAX_INDEX_BYTES} bytes"
                        ));
                    }
                    self.folded.insert(key, path.to_owned());
                    if directory {
                        self.directories.insert(path.to_owned());
                    }
                }
            }
        }
        Ok(())
    }

    /// Checks a file entry's method, sizes, and local header, and records
    /// where its data lies.
    fn check_file(
        &mut self,
        bytes: &[u8],
        base: usize,
        directory_start: usize,
        name: &str,
        entry: &CentralEntry<'_>,
    ) -> Result<Member, String> {
        let method = entry.method;
        if method != STORED && method != DEFLATED {
            return Err(format!(
                "member `{name}` uses compression method {method}; only stored and deflate are supported"
            ));
        }
        let size = u64::from(entry.size);
        if size > MAX_MEMBER_BYTES {
            return Err(format!(
                "member `{name}` is {size} bytes, more than the {MAX_MEMBER_BYTES}-byte limit"
            ));
        }
        self.total += size;
        if self.total > MAX_TOTAL_BYTES {
            return Err(format!(
                "its members hold more than the {MAX_TOTAL_BYTES}-byte limit in all"
            ));
        }
        if method == STORED && entry.compressed != entry.size {
            return Err(format!("stored member `{name}` has two sizes"));
        }
        let local = base + entry.local as usize;
        let local_name_length = usize::from(u16_at(bytes, local + 26)?);
        if u32_at(bytes, local)? != LOCAL_HEADER
            || u16_at(bytes, local + 8)? != method
            || slice(bytes, local + LOCAL_HEADER_LENGTH, local_name_length)? != entry.name
        {
            return Err(format!(
                "member `{name}`'s local header disagrees with the central directory"
            ));
        }
        let data = local
            + LOCAL_HEADER_LENGTH
            + local_name_length
            + usize::from(u16_at(bytes, local + 28)?);
        let compressed = entry.compressed as usize;
        if data + compressed > directory_start {
            return Err(format!(
                "member `{name}`'s data runs past the central directory"
            ));
        }
        self.spans.push((local, data + compressed));
        Ok(Member {
            method,
            crc: entry.crc,
            data,
            compressed,
            size,
        })
    }
}

/// The end-of-central-directory record: the last one, whose comment runs to
/// the end of the file.
fn find_end_record(bytes: &[u8]) -> Result<usize, String> {
    let lowest = bytes
        .len()
        .saturating_sub(END_RECORD_LENGTH + usize::from(u16::MAX));
    let highest = bytes
        .len()
        .checked_sub(END_RECORD_LENGTH)
        .ok_or("it is not a zip file")?;
    (lowest..=highest)
        .rev()
        .find(|&offset| {
            u32_at(bytes, offset).ok() == Some(END_OF_CENTRAL_DIRECTORY)
                && u16_at(bytes, offset + 20).is_ok_and(|comment| {
                    offset + END_RECORD_LENGTH + usize::from(comment) == bytes.len()
                })
        })
        .ok_or_else(|| "it is not a zip file".into())
}

/// Before the first member there may be nothing, or one `#!` line.
fn check_prefix(prefix: &[u8]) -> Result<(), String> {
    if prefix.is_empty()
        || (prefix.starts_with(b"#!")
            && prefix.ends_with(b"\n")
            && !prefix[..prefix.len() - 1].contains(&b'\n'))
    {
        Ok(())
    } else {
        Err("it has data before its first member other than one `#!` line".into())
    }
}

/// A member name is relative and `/`-separated, with no empty, `.`, or `..`
/// segment, no `\` or `:`, and no control characters.
fn check_name(name: &str) -> Result<(), String> {
    let invalid = name.is_empty()
        || name
            .chars()
            .any(|value| value == '\\' || value == ':' || value.is_control())
        || name
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..");
    if invalid {
        Err(format!(
            "member name `{name}` is not a relative `/`-separated path"
        ))
    } else {
        Ok(())
    }
}

fn slice(bytes: &[u8], offset: usize, length: usize) -> Result<&[u8], String> {
    offset
        .checked_add(length)
        .and_then(|end| bytes.get(offset..end))
        .ok_or_else(|| "it is truncated".into())
}

fn u16_at(bytes: &[u8], offset: usize) -> Result<u16, String> {
    slice(bytes, offset, 2).map(|value| u16::from_le_bytes([value[0], value[1]]))
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, String> {
    slice(bytes, offset, 4)
        .map(|value| u32::from_le_bytes([value[0], value[1], value[2], value[3]]))
}

/// The CRC-32 of `data`, as zip computes it.
fn crc32(data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0_u32; 256];
        let mut index: u32 = 0;
        while index < 256 {
            let mut value = index;
            let mut bit = 0;
            while bit < 8 {
                value = if value & 1 == 0 {
                    value >> 1
                } else {
                    (value >> 1) ^ 0xEDB8_8320
                };
                bit += 1;
            }
            table[index as usize] = value;
            index += 1;
        }
        table
    };
    !data.iter().fold(!0_u32, |crc, &byte| {
        TABLE[((crc ^ u32::from(byte)) & 0xFF) as usize] ^ (crc >> 8)
    })
}

/// Writes a clutch archive holding `files`, each a member name and its
/// contents, after `prefix`, such as a `#!` line, or nothing. Members are
/// deflated, written in name order, and stamped 1980-01-01 with mode 0644,
/// so the same files always give the same bytes.
///
/// # Panics
///
/// Panics when a file or the archive exceeds the zip format's 4 GiB field
/// limits, which the clutch limits keep far below.
#[must_use]
#[doc(hidden)]
pub fn write_archive(prefix: &[u8], files: &BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    const VERSION: u16 = 20;
    const UTF8_NAMES: u16 = 1 << 11;
    const DOS_DATE_1980_01_01: u16 = (1 << 5) | 1;
    let field = |value: usize| u32::try_from(value).expect("archive fields fit in 32 bits");
    let mut out = prefix.to_vec();
    let mut directory = Vec::new();
    for (name, contents) in files {
        let compressed = miniz_oxide::deflate::compress_to_vec(contents, 9);
        let crc = crc32(contents);
        let name_length = u16::try_from(name.len()).expect("member names fit in 16 bits");
        let offset = field(out.len());
        let common = |buffer: &mut Vec<u8>| {
            buffer.extend_from_slice(&VERSION.to_le_bytes());
            buffer.extend_from_slice(&UTF8_NAMES.to_le_bytes());
            buffer.extend_from_slice(&DEFLATED.to_le_bytes());
            buffer.extend_from_slice(&0_u16.to_le_bytes());
            buffer.extend_from_slice(&DOS_DATE_1980_01_01.to_le_bytes());
            buffer.extend_from_slice(&crc.to_le_bytes());
            buffer.extend_from_slice(&field(compressed.len()).to_le_bytes());
            buffer.extend_from_slice(&field(contents.len()).to_le_bytes());
            buffer.extend_from_slice(&name_length.to_le_bytes());
            buffer.extend_from_slice(&0_u16.to_le_bytes());
        };
        out.extend_from_slice(&LOCAL_HEADER.to_le_bytes());
        common(&mut out);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&compressed);

        directory.extend_from_slice(&CENTRAL_HEADER.to_le_bytes());
        directory.extend_from_slice(&((u16::from(UNIX) << 8) | VERSION).to_le_bytes());
        common(&mut directory);
        directory.extend_from_slice(&0_u16.to_le_bytes()); // comment
        directory.extend_from_slice(&0_u16.to_le_bytes()); // disk
        directory.extend_from_slice(&0_u16.to_le_bytes()); // internal attributes
        directory.extend_from_slice(&((REGULAR_FILE | 0o644) << 16).to_le_bytes());
        directory.extend_from_slice(&offset.to_le_bytes());
        directory.extend_from_slice(name.as_bytes());
    }
    let count = u16::try_from(files.len()).expect("member count fits in 16 bits");
    let directory_offset = field(out.len());
    out.extend_from_slice(&directory);
    out.extend_from_slice(&END_OF_CENTRAL_DIRECTORY.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&field(directory.len()).to_le_bytes());
    out.extend_from_slice(&directory_offset.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use super::{
        CENTRAL_HEADER, ClutchArchive, DEFLATED, END_OF_CENTRAL_DIRECTORY, LOCAL_HEADER,
        MAX_MEMBER_BYTES, MAX_MEMBERS, STORED, crc32, write_archive,
    };

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn member_names_are_bounded() {
        let refused = |files: BTreeMap<String, Vec<u8>>| {
            open(&write_archive(b"", &files)).err().unwrap_or_default()
        };
        let one = |name: String| [(name, Vec::new())].into_iter().collect();
        let deepest = "a/".repeat(super::MAX_NAME_PARTS - 1) + "f";
        assert_eq!(refused(one(deepest.clone())), "");
        assert!(refused(one(format!("a/{deepest}"))).contains("parts"));
        assert!(refused(one("n".repeat(super::MAX_NAME_BYTES + 1))).contains("bytes"));

        // Each within the limits, with directories of its own.
        let many = (0..4_000)
            .map(|index| {
                let name = format!("{index:04}{}/", "d".repeat(20)).repeat(19) + "f";
                (name, Vec::new())
            })
            .collect();
        assert!(refused(many).contains("add up to more than"));
    }

    /// Writes `bytes` to a new file and opens it as an archive.
    fn open(bytes: &[u8]) -> Result<ClutchArchive, String> {
        let path = std::env::temp_dir().join(format!(
            "slug-archive-{}-{}.clutch",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, bytes).expect("write archive");
        let archive = ClutchArchive::open(&path);
        std::fs::remove_file(&path).expect("remove archive");
        archive
    }

    fn files(entries: &[(&str, &[u8])]) -> BTreeMap<String, Vec<u8>> {
        entries
            .iter()
            .map(|(name, contents)| ((*name).to_owned(), contents.to_vec()))
            .collect()
    }

    /// One hand-made member, for archives `write_archive` never writes.
    #[derive(Clone)]
    struct Raw {
        name: String,
        /// Its data as stored, compressed or not.
        data: Vec<u8>,
        method: u16,
        crc: u32,
        size: u32,
        flags: u16,
        /// Unix mode bits for the central directory, made by Unix.
        mode: u32,
        /// Where its central entry says its local header is, when not
        /// where it is written; such a member writes no local header.
        local: Option<u32>,
    }

    fn raw(name: &str, contents: &[u8]) -> Raw {
        Raw {
            name: name.into(),
            data: contents.to_vec(),
            method: STORED,
            crc: crc32(contents),
            size: u32::try_from(contents.len()).unwrap(),
            flags: 0,
            mode: 0o100_644,
            local: None,
        }
    }

    fn local_header(member: &Raw) -> Vec<u8> {
        let mut out = LOCAL_HEADER.to_le_bytes().to_vec();
        out.extend_from_slice(&20_u16.to_le_bytes());
        out.extend_from_slice(&member.flags.to_le_bytes());
        out.extend_from_slice(&member.method.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&member.crc.to_le_bytes());
        out.extend_from_slice(&u32::try_from(member.data.len()).unwrap().to_le_bytes());
        out.extend_from_slice(&member.size.to_le_bytes());
        out.extend_from_slice(&u16::try_from(member.name.len()).unwrap().to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(member.name.as_bytes());
        out
    }

    fn build(prefix: &[u8], members: &[Raw]) -> Vec<u8> {
        let mut out = prefix.to_vec();
        let mut directory = Vec::new();
        for member in members {
            let offset = member.local.unwrap_or_else(|| {
                let offset = u32::try_from(out.len()).unwrap();
                out.extend_from_slice(&local_header(member));
                out.extend_from_slice(&member.data);
                offset
            });
            directory.extend_from_slice(&CENTRAL_HEADER.to_le_bytes());
            directory.extend_from_slice(&0x0314_u16.to_le_bytes());
            directory.extend_from_slice(&local_header(member)[4..30]);
            directory.extend_from_slice(&[0; 6]);
            directory.extend_from_slice(&(member.mode << 16).to_le_bytes());
            directory.extend_from_slice(&offset.to_le_bytes());
            directory.extend_from_slice(member.name.as_bytes());
        }
        let count = u16::try_from(members.len()).unwrap();
        let start = u32::try_from(out.len()).unwrap();
        out.extend_from_slice(&directory);
        out.extend_from_slice(&END_OF_CENTRAL_DIRECTORY.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&u32::try_from(directory.len()).unwrap().to_le_bytes());
        out.extend_from_slice(&start.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out
    }

    fn rejected(bytes: &[u8], expected: &str) {
        let error = open(bytes).expect_err(expected);
        assert!(error.contains(expected), "expected `{expected}`: {error}");
    }

    #[test]
    fn written_archives_read_back_and_are_deterministic() {
        let contents = files(&[
            ("clutch.toml", b"[modules]\n"),
            ("modules/a.slug", b"val a = 1\n"),
            ("assets/images/dot.png", &[0x89, 0x50, 0, 0xff]),
            ("empty.txt", b""),
        ]);
        let bytes = write_archive(b"", &contents);
        assert_eq!(bytes, write_archive(b"", &contents));
        let archive = open(&bytes).expect("open written archive");
        for (name, expected) in &contents {
            assert_eq!(&archive.read(name).expect("read member"), expected);
        }
        assert!(archive.is_file("modules/a.slug"));
        assert!(archive.is_directory("assets/images"));
        assert!(!archive.is_file("assets"));
        assert_eq!(
            archive.entries(""),
            ["assets", "clutch.toml", "empty.txt", "modules"]
        );
        assert_eq!(archive.entries("assets"), ["images"]);
        assert!(archive.read("missing").is_err());

        // A `#!` line, written in or prepended afterwards.
        let shebang = b"#!/usr/bin/env slug\n";
        let archive = open(&write_archive(shebang, &contents)).expect("open with `#!` line");
        assert_eq!(archive.read("modules/a.slug").unwrap(), b"val a = 1\n");
        let mut prepended = shebang.to_vec();
        prepended.extend_from_slice(&bytes);
        let archive = open(&prepended).expect("open with prepended `#!` line");
        assert_eq!(archive.read("modules/a.slug").unwrap(), b"val a = 1\n");
    }

    #[test]
    fn archives_need_a_zip_shape_with_nothing_but_one_line_before_it() {
        rejected(b"", "it is not a zip file");
        rejected(b"plain text, not a zip file at all", "it is not a zip file");
        let bytes = write_archive(b"#!one\n#!two\n", &files(&[("a", b"x")]));
        rejected(&bytes, "other than one `#!` line");
        let bytes = write_archive(b"junk", &files(&[("a", b"x")]));
        rejected(&bytes, "other than one `#!` line");
        let mut truncated = write_archive(b"", &files(&[("a", b"x")]));
        truncated.drain(..10);
        assert!(open(&truncated).is_err());
    }

    #[test]
    fn member_names_must_be_plain_relative_paths() {
        for name in [
            "../x", "/x", "a/../b", "a//b", "./a", "a\\b", "C:x", "a/\u{0}b", "",
        ] {
            rejected(
                &build(b"", &[raw(name, b"x")]),
                "is not a relative `/`-separated path",
            );
        }
    }

    #[test]
    fn member_names_must_differ_ignoring_case() {
        for (first, second) in [
            ("a.slug", "a.slug"),
            ("A.slug", "a.slug"),
            ("a", "a/b"),
            ("Modules/a", "modules/b"),
        ] {
            rejected(
                &build(b"", &[raw(first, b"x"), raw(second, b"y")]),
                "have the same name ignoring case",
            );
        }
        // An explicit directory entry beside the files it holds is fine.
        let mut directory = raw("modules/", b"");
        directory.mode = 0o040_755;
        let archive = open(&build(b"", &[directory, raw("modules/a", b"x")])).expect("open");
        assert!(archive.is_directory("modules"));
    }

    #[test]
    fn members_must_be_plain_unencrypted_files() {
        let mut link = raw("link", b"target");
        link.mode = 0o120_777;
        rejected(&build(b"", &[link]), "is not a regular file or directory");
        let mut encrypted = raw("secret", b"x");
        encrypted.flags = 1;
        rejected(&build(b"", &[encrypted]), "is encrypted");
        let mut bzip = raw("a", b"x");
        bzip.method = 12;
        rejected(&build(b"", &[bzip]), "uses compression method 12");
        let mut directory = raw("dir/", b"x");
        directory.mode = 0o040_755;
        rejected(&build(b"", &[directory]), "holds data");
    }

    #[test]
    fn member_sizes_are_limited_and_checked_when_read() {
        let mut large = raw("large", b"x");
        large.method = DEFLATED;
        large.data = miniz_oxide::deflate::compress_to_vec(b"x", 9);
        large.size = u32::try_from(MAX_MEMBER_BYTES).unwrap() + 1;
        rejected(
            &build(b"", &[large.clone()]),
            "more than the 16777216-byte limit",
        );

        // Seventeen members at the member limit pass the total limit.
        large.size = u32::try_from(MAX_MEMBER_BYTES).unwrap();
        let members = (0..17)
            .map(|index| Raw {
                name: format!("m{index}"),
                ..large.clone()
            })
            .collect::<Vec<_>>();
        rejected(&build(b"", &members), "limit in all");

        let many = (0..=MAX_MEMBERS)
            .map(|index| raw(&format!("m{index}"), b""))
            .collect::<Vec<_>>();
        rejected(&build(b"", &many), "more than the limit of 10000");

        // A deflated member that holds more, or less, than it says.
        let contents = vec![b'a'; 4096];
        for stated in [100, 5000] {
            let mut lying = raw("lying", &contents);
            lying.method = DEFLATED;
            lying.data = miniz_oxide::deflate::compress_to_vec(&contents, 9);
            lying.size = stated;
            let archive = open(&build(b"", &[lying])).expect("sizes are checked when read");
            let error = archive.read("lying").expect_err("stated size is wrong");
            assert!(
                error.contains("does not decompress to its stated size"),
                "{error}"
            );
        }

        let mut corrupt = raw("corrupt", b"hello");
        corrupt.crc ^= 1;
        let archive = open(&build(b"", &[corrupt])).expect("checksums are checked when read");
        let error = archive.read("corrupt").expect_err("checksum is wrong");
        assert!(error.contains("does not match its checksum"), "{error}");

        let mut two_sizes = raw("stored", b"hello");
        two_sizes.size = 4;
        rejected(&build(b"", &[two_sizes]), "has two sizes");
    }

    #[test]
    fn members_must_not_share_data() {
        // `inner`'s local header and data sit inside `outer`'s data.
        let inner = raw("inner", b"hi");
        let mut hidden = local_header(&inner);
        hidden.extend_from_slice(b"hi");
        let outer = raw("outer", &hidden);
        let data_offset = u32::try_from(30 + "outer".len()).unwrap();
        let pointing = Raw {
            local: Some(data_offset),
            ..inner
        };
        rejected(&build(b"", &[outer, pointing]), "two members' data overlap");
    }

    #[test]
    fn local_headers_must_agree_with_the_central_directory() {
        let first = raw("first", b"x");
        let pointing = Raw {
            local: Some(0),
            ..raw("second", b"x")
        };
        rejected(
            &build(b"", &[first, pointing]),
            "local header disagrees with the central directory",
        );
    }
}
