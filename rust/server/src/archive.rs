#![forbid(unsafe_code)]

//! Pure-Rust POSIX `USTAR` tar archive encoding/decoding, `Base64` helpers, and workspace archive
//! upload/download orchestration across all sandbox backends.

use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use smortbox_agent::protocol::MAX_FILE_BYTES;

use crate::orchestrator::Orchestrator;
use crate::sandboxes::{Error, Sandboxes, invalid};

/// Maximum accepted archive payload or total extracted byte size (32 MiB).
pub const MAX_ARCHIVE_BYTES: usize = 32 * 1024 * 1024;
/// Maximum number of regular file entries allowed in an archive upload or download.
pub const MAX_ARCHIVE_FILES: usize = 1000;
/// Maximum recursive directory traversal depth when exporting a workspace archive.
pub const MAX_TRAVERSAL_DEPTH: usize = 16;
/// Default sandbox directory used when `?path=` is omitted on archive routes.
pub const DEFAULT_ARCHIVE_PATH: &str = "/workspace";

const TAR_BLOCK_SIZE: usize = 512;
const TAR_NAME_LEN: usize = 100;
const TAR_PREFIX_LEN: usize = 155;
const DEFAULT_FILE_MODE: u32 = 0o644;
const DEFAULT_DIR_MODE: u32 = 0o755;

/// Kind of entry stored in a POSIX `USTAR` archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Directory,
}

/// A decoded or encodable archive entry with a normalized relative POSIX path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEntry {
    pub path: String,
    pub kind: EntryKind,
    pub mode: u32,
    pub data: Vec<u8>,
}

impl ArchiveEntry {
    /// Creates a regular file entry with default `0o644` permissions.
    #[must_use]
    pub fn file(path: impl Into<String>, data: impl Into<Vec<u8>>) -> Self {
        Self {
            path: path.into(),
            kind: EntryKind::File,
            mode: DEFAULT_FILE_MODE,
            data: data.into(),
        }
    }

    /// Creates a directory entry with default `0o755` permissions.
    #[must_use]
    pub fn directory(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            kind: EntryKind::Directory,
            mode: DEFAULT_DIR_MODE,
            data: Vec::new(),
        }
    }
}

/// Errors produced while encoding, decoding, or validating workspace archives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveError {
    InvalidPath(String),
    InvalidTar(String),
    InvalidBase64(String),
    ChecksumMismatch { expected: u64, actual: u64 },
    UnsupportedEntry(&'static str),
    TooManyEntries,
    TooLarge(String),
    TooDeep,
}

impl fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath(msg) | Self::InvalidTar(msg) | Self::InvalidBase64(msg) => {
                f.write_str(msg)
            }
            Self::ChecksumMismatch { expected, actual } => {
                write!(
                    f,
                    "tar header checksum mismatch (expected {expected:#o}, got {actual:#o})"
                )
            }
            Self::UnsupportedEntry(msg) => f.write_str(msg),
            Self::TooManyEntries => {
                write!(f, "archive exceeds the limit of {MAX_ARCHIVE_FILES} files")
            }
            Self::TooLarge(msg) => f.write_str(msg),
            Self::TooDeep => {
                write!(
                    f,
                    "directory depth exceeds the limit of {MAX_TRAVERSAL_DEPTH}"
                )
            }
        }
    }
}

impl std::error::Error for ArchiveError {}

impl From<ArchiveError> for Error {
    fn from(error: ArchiveError) -> Self {
        let code = match &error {
            ArchiveError::InvalidPath(_) => "invalid_path",
            ArchiveError::TooLarge(_) => "archive_too_large",
            ArchiveError::TooManyEntries => "too_many_files",
            ArchiveError::TooDeep => "archive_too_deep",
            ArchiveError::InvalidTar(_)
            | ArchiveError::InvalidBase64(_)
            | ArchiveError::ChecksumMismatch { .. }
            | ArchiveError::UnsupportedEntry(_) => "invalid_archive",
        };
        invalid(code, error.to_string())
    }
}

/// JSON request payload for `POST /v1/sandboxes/{id}/archive` with `application/json`.
#[derive(Debug, Clone, Deserialize)]
pub struct ArchiveUploadJson {
    pub files: Vec<ArchiveUploadFile>,
}

/// One file inside a JSON batch upload request.
#[derive(Debug, Clone, Deserialize)]
pub struct ArchiveUploadFile {
    pub path: String,
    pub content_base64: String,
}

/// JSON response returned by `POST /v1/sandboxes/{id}/archive`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveUploadResult {
    pub path: String,
    pub files_written: usize,
    pub bytes_written: u64,
    pub paths: Vec<String>,
}

/// One file inside a JSON archive download response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveFileJson {
    pub path: String,
    pub size: u64,
    pub content_base64: String,
}

/// JSON response returned by `GET /v1/sandboxes/{id}/archive?format=json` or `Accept: application/json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveDownloadJson {
    pub path: String,
    pub files: Vec<ArchiveFileJson>,
}

/// Validates and normalizes an absolute target base path (e.g. `"/workspace/"` -> `"/workspace"`).
///
/// # Errors
/// Fails if the path is not absolute, contains null bytes, or contains `..` traversal segments.
pub fn normalize_base_path(path: &str) -> Result<String, ArchiveError> {
    if !path.starts_with('/') {
        return Err(ArchiveError::InvalidPath("path must start with /".into()));
    }
    if path.contains('\0') {
        return Err(ArchiveError::InvalidPath(
            "path must not contain null bytes".into(),
        ));
    }
    let mut segments = Vec::new();
    for segment in path.split('/') {
        if segment == ".." {
            return Err(ArchiveError::InvalidPath(
                "path traversal ('..') is not allowed".into(),
            ));
        }
        if segment.is_empty() || segment == "." {
            continue;
        }
        segments.push(segment);
    }
    if segments.is_empty() {
        Ok("/".into())
    } else {
        Ok(format!("/{}", segments.join("/")))
    }
}

/// Validates and normalizes a relative tar entry path.
///
/// Rejects absolute paths, null bytes, and `..` traversal segments. Strips redundant `.` segments
/// and duplicate slashes. A directory entry of `"."` or `"./"` normalizes to `""`.
///
/// # Errors
/// Fails if the path is empty, absolute, contains null bytes, or contains `..`.
pub fn normalize_tar_path(raw: &str, is_dir: bool) -> Result<String, ArchiveError> {
    if raw.is_empty() {
        return Err(ArchiveError::InvalidPath(
            "archive entry path is empty".into(),
        ));
    }
    if raw.contains('\0') {
        return Err(ArchiveError::InvalidPath(
            "archive entry path must not contain null bytes".into(),
        ));
    }
    if raw.starts_with('/') {
        return Err(ArchiveError::InvalidPath(
            "absolute paths are not allowed in tar archives".into(),
        ));
    }
    let mut segments = Vec::new();
    for segment in raw.split('/') {
        if segment == ".." {
            return Err(ArchiveError::InvalidPath(
                "path traversal ('..') is not allowed".into(),
            ));
        }
        if segment.is_empty() || segment == "." {
            continue;
        }
        segments.push(segment);
    }
    if segments.is_empty() {
        if is_dir {
            return Ok(String::new());
        }
        return Err(ArchiveError::InvalidPath(
            "archive file entry must name a file".into(),
        ));
    }
    Ok(segments.join("/"))
}

/// Resolves an archive entry path against a validated absolute `base_path`.
///
/// When `allow_absolute` is `false` (strict tar mode), entry paths starting with `/` are rejected.
/// When `allow_absolute` is `true` (JSON batch mode), absolute paths are normalized and validated
/// against `..` and null bytes, and must not resolve to `"/"`.
///
/// # Errors
/// Fails if either path is invalid or attempts `..` traversal.
pub fn resolve_entry_path(
    base_path: &str,
    entry_path: &str,
    allow_absolute: bool,
) -> Result<String, ArchiveError> {
    let base = normalize_base_path(base_path)?;
    if entry_path.contains('\0') {
        return Err(ArchiveError::InvalidPath(
            "path must not contain null bytes".into(),
        ));
    }
    if entry_path.starts_with('/') {
        if !allow_absolute {
            return Err(ArchiveError::InvalidPath(
                "absolute paths are not allowed in tar archives".into(),
            ));
        }
        let abs = normalize_base_path(entry_path)?;
        if abs == "/" {
            return Err(ArchiveError::InvalidPath(
                "file path must not be the root directory".into(),
            ));
        }
        return Ok(abs);
    }
    let rel = normalize_tar_path(entry_path, false)?;
    if base == "/" {
        Ok(format!("/{rel}"))
    } else {
        Ok(format!("{base}/{rel}"))
    }
}

/// Encodes archive entries into a valid POSIX `USTAR` tar archive.
///
/// Supports paths up to 255 bytes using the `USTAR` `prefix` header field when paths exceed 100
/// bytes, regular files and directories, octal size/mode formatting, and two 512-byte zero trailer
/// blocks.
///
/// # Errors
/// Fails if an entry has an invalid or overlong path, if file limits are exceeded, or if total
/// encoded archive size exceeds [`MAX_ARCHIVE_BYTES`].
pub fn encode_tar(entries: &[ArchiveEntry]) -> Result<Vec<u8>, ArchiveError> {
    let mut file_count = 0usize;
    let mut out = Vec::new();

    for entry in entries {
        let is_dir = entry.kind == EntryKind::Directory;
        let normalized = normalize_tar_path(&entry.path, is_dir)?;
        if normalized.is_empty() {
            continue;
        }
        if is_dir {
            if !entry.data.is_empty() {
                return Err(ArchiveError::InvalidTar(
                    "directory entries must not have file data".into(),
                ));
            }
        } else {
            file_count += 1;
            if file_count > MAX_ARCHIVE_FILES {
                return Err(ArchiveError::TooManyEntries);
            }
        }

        let tar_path = if is_dir {
            format!("{normalized}/")
        } else {
            normalized
        };
        let (prefix, name) = split_ustar_path(&tar_path)?;
        let header = build_ustar_header(
            prefix,
            name,
            entry.mode,
            entry.data.len() as u64,
            entry.kind,
        )?;

        let data_padded = entry
            .data
            .len()
            .checked_next_multiple_of(TAR_BLOCK_SIZE)
            .ok_or_else(|| ArchiveError::TooLarge("archive size overflow".into()))?;
        let needed = out
            .len()
            .checked_add(TAR_BLOCK_SIZE)
            .and_then(|n| n.checked_add(data_padded))
            .and_then(|n| n.checked_add(TAR_BLOCK_SIZE * 2))
            .ok_or_else(|| ArchiveError::TooLarge("archive size overflow".into()))?;
        if needed > MAX_ARCHIVE_BYTES {
            return Err(ArchiveError::TooLarge(format!(
                "archive exceeds {MAX_ARCHIVE_BYTES} bytes"
            )));
        }

        out.extend_from_slice(&header);
        if !entry.data.is_empty() {
            out.extend_from_slice(&entry.data);
            let pad = data_padded - entry.data.len();
            if pad > 0 {
                out.resize(out.len() + pad, 0);
            }
        }
    }

    // POSIX tar ends with two 512-byte all-zero blocks.
    out.resize(out.len() + TAR_BLOCK_SIZE * 2, 0);
    Ok(out)
}

/// Decodes and strictly validates a POSIX `USTAR` tar archive.
///
/// Verifies 512-byte alignment, header checksums, octal size/mode fields, `USTAR` `prefix`
/// concatenation, regular files and directories only (rejecting symlinks, hard links, device
/// nodes, and FIFOs), path traversal guards, file count limit (`1000`), and total size limit
/// (`32 MiB`).
///
/// # Errors
/// Fails on any structural, checksum, security, or limit violation.
pub fn decode_tar(bytes: &[u8]) -> Result<Vec<ArchiveEntry>, ArchiveError> {
    if bytes.is_empty() {
        return Err(ArchiveError::InvalidTar("archive is empty".into()));
    }
    if bytes.len() > MAX_ARCHIVE_BYTES {
        return Err(ArchiveError::TooLarge(format!(
            "archive payload exceeds {MAX_ARCHIVE_BYTES} bytes"
        )));
    }
    if !bytes.len().is_multiple_of(TAR_BLOCK_SIZE) {
        return Err(ArchiveError::InvalidTar(
            "tar archive length must be a multiple of 512 bytes".into(),
        ));
    }

    let mut entries = Vec::new();
    let mut offset = 0usize;
    let mut file_count = 0usize;
    let mut total_extracted_bytes = 0usize;
    let max_total_entries = MAX_ARCHIVE_FILES * 2;

    while offset < bytes.len() {
        let header = &bytes[offset..offset + TAR_BLOCK_SIZE];
        if header.iter().all(|&b| b == 0) {
            offset += TAR_BLOCK_SIZE;
            if offset < bytes.len() {
                let next = &bytes[offset..offset + TAR_BLOCK_SIZE];
                if !next.iter().all(|&b| b == 0) {
                    return Err(ArchiveError::InvalidTar(
                        "unexpected non-zero block after tar end-of-archive marker".into(),
                    ));
                }
            }
            break;
        }

        let parsed = parse_tar_header(header)?;
        offset += TAR_BLOCK_SIZE;

        if parsed.kind == EntryKind::Directory {
            if parsed.size != 0 {
                return Err(ArchiveError::InvalidTar(
                    "directory tar entry must have size 0".into(),
                ));
            }
            if !parsed.path.is_empty() {
                if entries.len() >= max_total_entries {
                    return Err(ArchiveError::TooManyEntries);
                }
                entries.push(ArchiveEntry {
                    path: parsed.path,
                    kind: EntryKind::Directory,
                    mode: parsed.mode,
                    data: Vec::new(),
                });
            }
            continue;
        }

        file_count += 1;
        if file_count > MAX_ARCHIVE_FILES || entries.len() >= max_total_entries {
            return Err(ArchiveError::TooManyEntries);
        }
        total_extracted_bytes = total_extracted_bytes
            .checked_add(parsed.size)
            .ok_or_else(|| ArchiveError::TooLarge("archive extracted size overflow".into()))?;
        if total_extracted_bytes > MAX_ARCHIVE_BYTES {
            return Err(ArchiveError::TooLarge(format!(
                "archive extracted bytes exceed {MAX_ARCHIVE_BYTES} bytes"
            )));
        }

        let padded = parsed
            .size
            .checked_next_multiple_of(TAR_BLOCK_SIZE)
            .ok_or_else(|| ArchiveError::TooLarge("tar entry padded size overflow".into()))?;
        let end = offset
            .checked_add(padded)
            .ok_or_else(|| ArchiveError::InvalidTar("tar offset overflow".into()))?;
        if end > bytes.len() {
            return Err(ArchiveError::InvalidTar(
                "truncated tar archive: entry payload exceeds archive length".into(),
            ));
        }
        let data = bytes[offset..offset + parsed.size].to_vec();
        offset = end;

        entries.push(ArchiveEntry {
            path: parsed.path,
            kind: EntryKind::File,
            mode: parsed.mode,
            data,
        });
    }

    Ok(entries)
}

struct ParsedHeader {
    path: String,
    kind: EntryKind,
    mode: u32,
    size: usize,
}

fn parse_tar_header(header: &[u8]) -> Result<ParsedHeader, ArchiveError> {
    verify_checksum(header)?;
    let raw_name = read_cstr_field(&header[0..100])?;
    let magic = &header[257..263];
    let raw_prefix = if magic.starts_with(b"ustar") {
        read_cstr_field(&header[345..500])?
    } else {
        ""
    };
    let combined = if raw_prefix.is_empty() {
        raw_name.to_owned()
    } else {
        format!("{}/{raw_name}", raw_prefix.trim_end_matches('/'))
    };

    let size_u64 = parse_octal(&header[124..136], "size")?;
    let size = usize::try_from(size_u64)
        .map_err(|_| ArchiveError::TooLarge("tar entry size overflows memory".into()))?;
    let kind = parse_typeflag(header[156], &combined, size)?;
    let default_mode = if kind == EntryKind::Directory {
        DEFAULT_DIR_MODE
    } else {
        DEFAULT_FILE_MODE
    };
    let mode_u64 =
        parse_octal_optional(&header[100..108], "mode")?.unwrap_or(u64::from(default_mode));
    let mode = u32::try_from(mode_u64 & 0o7777).unwrap_or(default_mode);
    let path = normalize_tar_path(&combined, kind == EntryKind::Directory)?;
    Ok(ParsedHeader {
        path,
        kind,
        mode,
        size,
    })
}

fn split_ustar_path(path: &str) -> Result<(&str, &str), ArchiveError> {
    if path.len() <= TAR_NAME_LEN {
        return Ok(("", path));
    }
    let search_end = path.len().saturating_sub(1).min(TAR_PREFIX_LEN);
    let Some(slash) = path[..=search_end].rfind('/') else {
        return Err(ArchiveError::InvalidPath(format!(
            "tar entry path is too long for POSIX USTAR: {path}"
        )));
    };
    if slash == 0 {
        return Err(ArchiveError::InvalidPath(
            "absolute paths are not allowed in tar archives".into(),
        ));
    }
    let prefix = &path[..slash];
    let name = &path[slash + 1..];
    if prefix.len() > TAR_PREFIX_LEN || name.is_empty() || name.len() > TAR_NAME_LEN {
        return Err(ArchiveError::InvalidPath(format!(
            "tar entry path is too long for POSIX USTAR: {path}"
        )));
    }
    Ok((prefix, name))
}

fn build_ustar_header(
    prefix: &str,
    name: &str,
    mode: u32,
    size: u64,
    kind: EntryKind,
) -> Result<[u8; TAR_BLOCK_SIZE], ArchiveError> {
    if name.len() > TAR_NAME_LEN || prefix.len() > TAR_PREFIX_LEN {
        return Err(ArchiveError::InvalidPath(
            "tar entry exceeds POSIX USTAR field limits".into(),
        ));
    }
    if size > 0o777_7777_7777 {
        return Err(ArchiveError::TooLarge(
            "file exceeds POSIX USTAR octal size limit".into(),
        ));
    }
    let mut header = [0u8; TAR_BLOCK_SIZE];
    header[..name.len()].copy_from_slice(name.as_bytes());

    let mode_str = format!("{:07o}\0", mode & 0o7777);
    header[100..108].copy_from_slice(mode_str.as_bytes());
    header[108..116].copy_from_slice(b"0000000\0");
    header[116..124].copy_from_slice(b"0000000\0");

    let size_str = format!("{size:011o}\0");
    header[124..136].copy_from_slice(size_str.as_bytes());
    header[136..148].copy_from_slice(b"00000000000\0");
    // Checksum field is treated as 8 ASCII spaces when computing the checksum.
    header[148..156].copy_from_slice(b"        ");

    header[156] = match kind {
        EntryKind::File => b'0',
        EntryKind::Directory => b'5',
    };
    header[257..263].copy_from_slice(b"ustar\0");
    header[263..265].copy_from_slice(b"00");
    header[329..337].copy_from_slice(b"0000000\0");
    header[337..345].copy_from_slice(b"0000000\0");
    if !prefix.is_empty() {
        header[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
    }

    let checksum: u32 = header.iter().map(|&b| u32::from(b)).sum();
    let chksum_str = format!("{checksum:06o}\0 ");
    header[148..156].copy_from_slice(chksum_str.as_bytes());
    Ok(header)
}

fn verify_checksum(header: &[u8]) -> Result<(), ArchiveError> {
    let actual = parse_octal(&header[148..156], "checksum")?;
    let expected: u64 = header[..148]
        .iter()
        .chain(header[156..].iter())
        .map(|&b| u64::from(b))
        .sum::<u64>()
        + 8 * u64::from(b' ');
    if actual != expected {
        return Err(ArchiveError::ChecksumMismatch { expected, actual });
    }
    Ok(())
}

fn read_cstr_field(field: &[u8]) -> Result<&str, ArchiveError> {
    let end = match field.iter().position(|&b| b == 0) {
        Some(pos) => {
            if field[pos..].iter().any(|&b| b != 0) {
                return Err(ArchiveError::InvalidPath(
                    "embedded null byte in tar header path".into(),
                ));
            }
            pos
        }
        None => field.len(),
    };
    std::str::from_utf8(&field[..end])
        .map_err(|_| ArchiveError::InvalidPath("tar entry path is not valid UTF-8".into()))
}

fn parse_octal(field: &[u8], label: &str) -> Result<u64, ArchiveError> {
    parse_octal_optional(field, label)?
        .ok_or_else(|| ArchiveError::InvalidTar(format!("missing octal {label} in tar header")))
}

fn parse_octal_optional(field: &[u8], label: &str) -> Result<Option<u64>, ArchiveError> {
    let mut start = 0;
    while start < field.len() && (field[start] == b' ' || field[start] == 0) {
        start += 1;
    }
    let mut end = field.len();
    while end > start && (field[end - 1] == b' ' || field[end - 1] == 0) {
        end -= 1;
    }
    if start == end {
        return Ok(None);
    }
    let mut value = 0u64;
    for &byte in &field[start..end] {
        if !(b'0'..=b'7').contains(&byte) {
            return Err(ArchiveError::InvalidTar(format!(
                "invalid octal digit in tar header {label}"
            )));
        }
        value = value
            .checked_mul(8)
            .and_then(|v| v.checked_add(u64::from(byte - b'0')))
            .ok_or_else(|| ArchiveError::InvalidTar(format!("tar header {label} overflow")))?;
    }
    Ok(Some(value))
}

fn parse_typeflag(flag: u8, path: &str, size: usize) -> Result<EntryKind, ArchiveError> {
    match flag {
        b'0' | 0 => {
            if path.ends_with('/') && size == 0 {
                Ok(EntryKind::Directory)
            } else {
                Ok(EntryKind::File)
            }
        }
        b'5' => Ok(EntryKind::Directory),
        b'1' => Err(ArchiveError::UnsupportedEntry(
            "hard links are not allowed in archives",
        )),
        b'2' => Err(ArchiveError::UnsupportedEntry(
            "symlinks are not allowed in archives",
        )),
        b'3' | b'4' => Err(ArchiveError::UnsupportedEntry(
            "device nodes are not allowed in archives",
        )),
        b'6' => Err(ArchiveError::UnsupportedEntry(
            "FIFO entries are not allowed in archives",
        )),
        _ => Err(ArchiveError::UnsupportedEntry(
            "unsupported tar entry type; only regular files and directories are allowed",
        )),
    }
}

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encodes raw bytes into standard RFC 4648 `Base64`.
#[must_use]
pub fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let (chunks, remainder) = input.as_chunks::<3>();
    for chunk in chunks {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]);
        out.push(char::from(B64_ALPHABET[((n >> 18) & 0x3f) as usize]));
        out.push(char::from(B64_ALPHABET[((n >> 12) & 0x3f) as usize]));
        out.push(char::from(B64_ALPHABET[((n >> 6) & 0x3f) as usize]));
        out.push(char::from(B64_ALPHABET[(n & 0x3f) as usize]));
    }
    match remainder {
        [a] => {
            let n = u32::from(*a) << 16;
            out.push(char::from(B64_ALPHABET[((n >> 18) & 0x3f) as usize]));
            out.push(char::from(B64_ALPHABET[((n >> 12) & 0x3f) as usize]));
            out.push('=');
            out.push('=');
        }
        [a, b] => {
            let n = (u32::from(*a) << 16) | (u32::from(*b) << 8);
            out.push(char::from(B64_ALPHABET[((n >> 18) & 0x3f) as usize]));
            out.push(char::from(B64_ALPHABET[((n >> 12) & 0x3f) as usize]));
            out.push(char::from(B64_ALPHABET[((n >> 6) & 0x3f) as usize]));
            out.push('=');
        }
        _ => {}
    }
    out
}

/// Decodes standard RFC 4648 `Base64` (ignoring ASCII whitespace).
///
/// # Errors
/// Fails if the input contains invalid characters, wrong length, or malformed `=` padding.
pub fn base64_decode(input: &str) -> Result<Vec<u8>, ArchiveError> {
    let cleaned: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if cleaned.is_empty() {
        return Ok(Vec::new());
    }
    if !cleaned.len().is_multiple_of(4) {
        return Err(ArchiveError::InvalidBase64("invalid base64 length".into()));
    }

    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    let total_quads = cleaned.len() / 4;
    for (idx, quad) in cleaned.as_chunks::<4>().0.iter().enumerate() {
        let is_last = idx + 1 == total_quads;
        let a = b64_val(quad[0])?;
        let b = b64_val(quad[1])?;
        match (quad[2], quad[3]) {
            (b'=', b'=') if is_last => {
                out.push((a << 2) | (b >> 4));
            }
            (c_byte, b'=') if is_last => {
                let c = b64_val(c_byte)?;
                out.push((a << 2) | (b >> 4));
                out.push((b << 4) | (c >> 2));
            }
            (c_byte, d_byte) if c_byte != b'=' && d_byte != b'=' => {
                let c = b64_val(c_byte)?;
                let d = b64_val(d_byte)?;
                out.push((a << 2) | (b >> 4));
                out.push((b << 4) | (c >> 2));
                out.push((c << 6) | d);
            }
            _ => {
                return Err(ArchiveError::InvalidBase64(
                    "misplaced base64 padding".into(),
                ));
            }
        }
    }
    Ok(out)
}

fn b64_val(byte: u8) -> Result<u8, ArchiveError> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(ArchiveError::InvalidBase64(
            "invalid character in base64 payload".into(),
        )),
    }
}

/// Decoded upload batch ready to be written into a sandbox.
pub struct UploadBatch {
    pub base_path: String,
    pub files: Vec<(String, Vec<u8>)>,
}

/// Parses and validates a raw POSIX `USTAR` tar upload against `base_path`.
///
/// # Errors
/// Fails if `base_path` or the tar payload fails validation.
pub fn prepare_tar_upload(base_path: &str, body: &[u8]) -> Result<UploadBatch, ArchiveError> {
    let base = normalize_base_path(base_path)?;
    let entries = decode_tar(body)?;
    let mut files = Vec::new();
    for entry in entries {
        if entry.kind == EntryKind::Directory {
            continue;
        }
        let target = resolve_entry_path(&base, &entry.path, false)?;
        files.push((target, entry.data));
    }
    Ok(UploadBatch {
        base_path: base,
        files,
    })
}

/// Parses and validates a JSON batch upload against `base_path`.
///
/// # Errors
/// Fails if `base_path`, any entry path, `Base64` content, or archive size/count limits fail.
pub fn prepare_json_upload(
    base_path: &str,
    payload: ArchiveUploadJson,
) -> Result<UploadBatch, ArchiveError> {
    let base = normalize_base_path(base_path)?;
    if payload.files.len() > MAX_ARCHIVE_FILES {
        return Err(ArchiveError::TooManyEntries);
    }
    let mut files = Vec::with_capacity(payload.files.len());
    let mut total_bytes = 0usize;
    for item in payload.files {
        let target = resolve_entry_path(&base, &item.path, true)?;
        let decoded = base64_decode(&item.content_base64)?;
        total_bytes = total_bytes
            .checked_add(decoded.len())
            .ok_or_else(|| ArchiveError::TooLarge("archive size overflow".into()))?;
        if total_bytes > MAX_ARCHIVE_BYTES {
            return Err(ArchiveError::TooLarge(format!(
                "archive payload exceeds {MAX_ARCHIVE_BYTES} bytes"
            )));
        }
        files.push((target, decoded));
    }
    Ok(UploadBatch {
        base_path: base,
        files,
    })
}

impl<O: Orchestrator> Sandboxes<O> {
    /// Extracts a validated [`UploadBatch`] into sandbox `id`, auto-waking when requested.
    ///
    /// # Errors
    /// Fails if the sandbox is missing, paused without auto-wake, or writing any file fails.
    pub async fn write_archive_batch(
        &self,
        id: &str,
        batch: UploadBatch,
        auto_wake: bool,
    ) -> Result<ArchiveUploadResult, Error> {
        self.ensure_awake(id, auto_wake).await?;
        let _ = self.running(id).await?;

        let mut paths = Vec::with_capacity(batch.files.len());
        let mut bytes_written = 0u64;
        for (target, data) in batch.files {
            if data.len() > MAX_FILE_BYTES {
                self.write_file_stream(id, &target, &data).await?;
            } else {
                self.write_file(id, &target, &data).await?;
            }
            bytes_written = bytes_written.saturating_add(data.len() as u64);
            paths.push(target);
        }

        Ok(ArchiveUploadResult {
            path: batch.base_path,
            files_written: paths.len(),
            bytes_written,
            paths,
        })
    }

    /// Recursively collects regular files under `base_path` from sandbox `id` with depth, count,
    /// total byte, and directory-loop guards.
    ///
    /// # Errors
    /// Fails if `base_path` is invalid, the sandbox is missing/not running, or limits are exceeded.
    pub async fn collect_archive(
        &self,
        id: &str,
        base_path: &str,
        auto_wake: bool,
    ) -> Result<(String, Vec<ArchiveEntry>), Error> {
        let base = normalize_base_path(base_path)?;
        let _ = self.get(id).await?;
        self.ensure_awake(id, auto_wake).await?;
        let _ = self.running(id).await?;

        let mut stack: Vec<(String, String, usize)> = vec![(base.clone(), String::new(), 0)];
        let mut visited_dirs: HashSet<String> = HashSet::new();
        visited_dirs.insert(base.clone());

        let mut collected: Vec<ArchiveEntry> = Vec::new();
        let mut total_bytes = 0usize;

        while let Some((dir_path, rel_prefix, depth)) = stack.pop() {
            let mut entries = self.list_files(id, &dir_path).await?;
            entries.sort_by(|a, b| a.name.cmp(&b.name));

            let mut subdirs = Vec::new();
            for entry in entries {
                if entry.name.is_empty()
                    || entry.name == "."
                    || entry.name == ".."
                    || entry.name.contains('/')
                    || entry.name.contains('\0')
                {
                    continue;
                }
                let child_rel = if rel_prefix.is_empty() {
                    entry.name.clone()
                } else {
                    format!("{rel_prefix}/{}", entry.name)
                };
                let child_full = if dir_path == "/" {
                    format!("/{}", entry.name)
                } else {
                    format!("{dir_path}/{}", entry.name)
                };

                if entry.is_dir {
                    if depth >= MAX_TRAVERSAL_DEPTH {
                        return Err(ArchiveError::TooDeep.into());
                    }
                    if visited_dirs.insert(child_full.clone()) {
                        subdirs.push((child_full, child_rel, depth + 1));
                    }
                    continue;
                }

                if collected.len() >= MAX_ARCHIVE_FILES {
                    return Err(ArchiveError::TooManyEntries.into());
                }
                if entry.bytes > MAX_ARCHIVE_BYTES as u64 {
                    return Err(ArchiveError::TooLarge(format!(
                        "archive exceeds {MAX_ARCHIVE_BYTES} bytes"
                    ))
                    .into());
                }

                let data = if entry.bytes > MAX_FILE_BYTES as u64 {
                    self.read_file_stream(id, &child_full).await?
                } else {
                    self.read_file(id, &child_full).await?
                };
                total_bytes = total_bytes.checked_add(data.len()).ok_or_else(|| {
                    Error::from(ArchiveError::TooLarge("archive size overflow".into()))
                })?;
                if total_bytes > MAX_ARCHIVE_BYTES {
                    return Err(ArchiveError::TooLarge(format!(
                        "archive exceeds {MAX_ARCHIVE_BYTES} bytes"
                    ))
                    .into());
                }
                collected.push(ArchiveEntry::file(child_rel, data));
            }

            // Push subdirectories in reverse order so DFS visits them alphabetically.
            for subdir in subdirs.into_iter().rev() {
                stack.push(subdir);
            }
        }

        collected.sort_by(|a, b| a.path.cmp(&b.path));
        Ok((base, collected))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn raw_header_with_typeflag(path: &str, typeflag: u8, size: u64) -> Vec<u8> {
        let mut header = [0u8; TAR_BLOCK_SIZE];
        header[..path.len()].copy_from_slice(path.as_bytes());
        header[100..108].copy_from_slice(b"0000644\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        header[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        header[148..156].copy_from_slice(b"        ");
        header[156] = typeflag;
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());

        let mut tar = Vec::with_capacity(TAR_BLOCK_SIZE * 3);
        tar.extend_from_slice(&header);
        tar.resize(tar.len() + TAR_BLOCK_SIZE * 2, 0);
        tar
    }

    #[test]
    fn ustar_roundtrip_nested_long_paths_and_binary_payloads() {
        let binary: Vec<u8> = (0u8..=255).cycle().take(1500).collect();
        let long_path = "deeply/nested/workspace/directory/structure/that/cleanly/exceeds/one/hundred/bytes/using/posix/ustar/prefix/module/artifact.bin";
        assert!(long_path.len() > TAR_NAME_LEN);
        let exact_100 = format!("{}/file.txt", "a".repeat(91));
        assert_eq!(exact_100.len(), TAR_NAME_LEN);

        let entries = vec![
            ArchiveEntry::directory("src"),
            ArchiveEntry::file("README.md", b"# Smortbox\n".to_vec()),
            ArchiveEntry {
                path: "src/main.rs".into(),
                kind: EntryKind::File,
                mode: 0o755,
                data: b"fn main() {}\n".to_vec(),
            },
            ArchiveEntry::file("empty.txt", Vec::new()),
            ArchiveEntry::file(long_path, binary.clone()),
            ArchiveEntry::file(exact_100.clone(), b"100-byte-path".to_vec()),
        ];

        let encoded = encode_tar(&entries).unwrap();
        assert!(encoded.len().is_multiple_of(TAR_BLOCK_SIZE));

        let decoded = decode_tar(&encoded).unwrap();
        assert_eq!(decoded.len(), entries.len());
        assert_eq!(decoded[0].kind, EntryKind::Directory);
        assert_eq!(decoded[0].path, "src");
        assert_eq!(decoded[1].path, "README.md");
        assert_eq!(decoded[1].data, b"# Smortbox\n");
        assert_eq!(decoded[2].mode, 0o755);
        assert_eq!(decoded[3].data, b"");
        assert_eq!(decoded[4].path, long_path);
        assert_eq!(decoded[4].data, binary);
        assert_eq!(decoded[5].path, exact_100);
        assert_eq!(decoded[5].data, b"100-byte-path");
    }

    #[test]
    fn rejects_path_traversal_absolute_and_null_bytes() {
        for bad_path in [
            "../etc/passwd",
            "src/../../etc/passwd",
            "/etc/passwd",
            "foo/../bar",
        ] {
            let tar = raw_header_with_typeflag(bad_path, b'0', 0);
            let err = decode_tar(&tar).unwrap_err();
            assert!(
                matches!(err, ArchiveError::InvalidPath(_)),
                "expected InvalidPath for {bad_path}, got {err:?}"
            );
        }

        // Embedded null byte smuggling inside header name field
        let mut tar = raw_header_with_typeflag("safe.txt", b'0', 0);
        tar[10] = b'x';
        let sum: u32 = tar[..148]
            .iter()
            .chain(tar[156..512].iter())
            .map(|&b| u32::from(b))
            .sum::<u32>()
            + 8 * u32::from(b' ');
        tar[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        assert!(matches!(
            decode_tar(&tar).unwrap_err(),
            ArchiveError::InvalidPath(_)
        ));
    }

    #[test]
    fn rejects_symlinks_hardlinks_devices_and_bad_checksums() {
        for (flag, expected_word) in [
            (b'1', "hard"),
            (b'2', "symlink"),
            (b'3', "device"),
            (b'4', "device"),
            (b'6', "FIFO"),
            (b'x', "unsupported"),
        ] {
            let tar = raw_header_with_typeflag("evil", flag, 0);
            let err = decode_tar(&tar).unwrap_err();
            assert!(
                matches!(err, ArchiveError::UnsupportedEntry(_)),
                "flag {} should fail, got {err:?}",
                char::from(flag)
            );
            assert!(err.to_string().contains(expected_word));
        }

        // Corrupt a single byte in a valid tar header to trigger checksum failure
        let mut valid = encode_tar(&[ArchiveEntry::file("ok.txt", b"hi".to_vec())]).unwrap();
        valid[0] ^= 0x01;
        assert!(matches!(
            decode_tar(&valid).unwrap_err(),
            ArchiveError::ChecksumMismatch { .. }
        ));

        // Non-512-byte multiple rejected
        assert!(matches!(
            decode_tar(&valid[..513]).unwrap_err(),
            ArchiveError::InvalidTar(_)
        ));
    }

    #[test]
    fn enforces_max_entries_guard() {
        let too_many: Vec<ArchiveEntry> = (0..=MAX_ARCHIVE_FILES)
            .map(|i| ArchiveEntry::file(format!("f{i}.txt"), Vec::new()))
            .collect();
        assert_eq!(
            encode_tar(&too_many).unwrap_err(),
            ArchiveError::TooManyEntries
        );

        // Build a raw tar with 1001 file headers directly to test decode_tar's guard too.
        let mut raw = Vec::with_capacity((MAX_ARCHIVE_FILES + 3) * TAR_BLOCK_SIZE);
        for i in 0..=MAX_ARCHIVE_FILES {
            let name = format!("f{i}.txt");
            let hdr = build_ustar_header("", &name, DEFAULT_FILE_MODE, 0, EntryKind::File).unwrap();
            raw.extend_from_slice(&hdr);
        }
        raw.resize(raw.len() + TAR_BLOCK_SIZE * 2, 0);
        assert_eq!(decode_tar(&raw).unwrap_err(), ArchiveError::TooManyEntries);
    }

    #[test]
    fn base64_and_path_resolution_helpers_work() {
        for sample in [
            b"".as_slice(),
            b"f",
            b"fo",
            b"foo",
            b"foob",
            b"fooba",
            b"foobar",
            &[0, 1, 2, 253, 254, 255],
        ] {
            let enc = base64_encode(sample);
            let dec = base64_decode(&enc).unwrap();
            assert_eq!(dec, sample);
        }
        assert!(base64_decode("abc").is_err());
        assert!(base64_decode("a=b=").is_err());
        assert!(base64_decode("@@@@").is_err());

        assert_eq!(normalize_base_path("/workspace/").unwrap(), "/workspace");
        assert_eq!(normalize_base_path("/").unwrap(), "/");
        assert!(normalize_base_path("relative").is_err());
        assert!(normalize_base_path("/workspace/../etc").is_err());

        assert_eq!(
            resolve_entry_path("/workspace", "./src/main.rs", false).unwrap(),
            "/workspace/src/main.rs"
        );
        assert!(resolve_entry_path("/workspace", "/etc/passwd", false).is_err());
        assert_eq!(
            resolve_entry_path("/workspace", "/tmp/out.txt", true).unwrap(),
            "/tmp/out.txt"
        );
        assert!(resolve_entry_path("/workspace", "/tmp/../etc/passwd", true).is_err());
    }
}
