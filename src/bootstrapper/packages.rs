//! Hardened pure-Rust PKZIP extractor for official Roblox `.zip` packages.
//!
//! Enforces path-traversal prevention, symlink/reparse rejection, entry/byte limits,
//! zip-bomb ratio bounds, CRC-32 verification, and cooperative cancellation.

use crate::roblox_install::is_reparse_or_symlink;
use crc32fast::Hasher as Crc32Hasher;
use flate2::read::DeflateDecoder;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const MAX_ARCHIVE_ENTRIES: usize = 20_000;
pub const MAX_SINGLE_FILE_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_TOTAL_UNPACKED_BYTES: u64 = 1536 * 1024 * 1024;
const MAX_EXPANSION_RATIO: u64 = 200;
const RATIO_CHECK_MIN_UNPACKED: u64 = 16 * 1024 * 1024;

#[derive(Debug)]
struct ZipCdEntry {
    name: String,
    compression_method: u16,
    crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
    is_dir: bool,
    is_unix_symlink: bool,
}

fn read_u16_le(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn read_u64_le(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
        buf[off + 4],
        buf[off + 5],
        buf[off + 6],
        buf[off + 7],
    ])
}

fn is_windows_reserved_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment);
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Validates a ZIP entry path and converts it into safe relative path components.
pub fn validate_archive_rel_path(raw: &str) -> Result<Vec<String>, String> {
    if raw.is_empty() || raw.contains('\0') {
        return Err("Archive contains empty or NUL path.".to_string());
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(format!("Archive entry uses absolute path '{raw}'."));
    }
    if raw.as_bytes().get(1) == Some(&b':') {
        return Err(format!("Archive entry uses Windows drive prefix '{raw}'."));
    }

    let normalized = raw.replace('\\', "/");
    let mut parts = Vec::new();
    for seg in normalized.split('/') {
        if seg.is_empty() {
            continue;
        }
        if seg == "." || seg == ".." {
            return Err(format!(
                "Archive entry contains unsafe segment '{seg}' in '{raw}'."
            ));
        }
        if seg
            .bytes()
            .any(|b| b < 0x20 || matches!(b, b':' | b'*' | b'?' | b'"' | b'<' | b'>' | b'|'))
        {
            return Err(format!(
                "Archive entry contains invalid characters in '{raw}'."
            ));
        }
        if is_windows_reserved_name(seg) {
            return Err(format!("Archive entry uses reserved device name '{seg}'."));
        }
        parts.push(seg.to_string());
    }
    if parts.is_empty() {
        return Err(format!("Archive entry '{raw}' resolves to empty path."));
    }
    Ok(parts)
}

fn find_eocd(file: &mut std::fs::File, file_len: u64) -> Result<(u64, u64, u64), String> {
    let search_len = file_len.min(65536 + 22) as usize;
    if search_len < 22 {
        return Err("Archive is truncated (smaller than EOCD).".to_string());
    }
    let start = file_len - search_len as u64;
    file.seek(SeekFrom::Start(start))
        .map_err(|e| format!("Archive seek failed: {e}"))?;
    let mut tail = vec![0u8; search_len];
    file.read_exact(&mut tail)
        .map_err(|e| format!("Archive read failed: {e}"))?;

    let mut eocd_idx = None;
    for i in (0..=search_len - 22).rev() {
        if tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06] {
            let comment_len = read_u16_le(&tail, i + 20) as usize;
            if i + 22 + comment_len == search_len {
                eocd_idx = Some(i);
                break;
            }
        }
    }
    let idx = eocd_idx.ok_or_else(|| "Missing ZIP End of Central Directory.".to_string())?;
    let entries_16 = read_u16_le(&tail, idx + 10) as u64;
    let cd_size_32 = read_u32_le(&tail, idx + 12) as u64;
    let cd_offset_32 = read_u32_le(&tail, idx + 16) as u64;

    if (entries_16 == 0xFFFF || cd_size_32 == 0xFFFF_FFFF || cd_offset_32 == 0xFFFF_FFFF)
        && idx >= 20
        && tail[idx - 20..idx - 16] == [0x50, 0x4b, 0x06, 0x07]
    {
        let zip64_eocd_offset = read_u64_le(&tail, idx - 12);
        file.seek(SeekFrom::Start(zip64_eocd_offset))
            .map_err(|e| format!("ZIP64 seek failed: {e}"))?;
        let mut z64 = [0u8; 56];
        file.read_exact(&mut z64)
            .map_err(|e| format!("ZIP64 read failed: {e}"))?;
        if z64[0..4] != [0x50, 0x4b, 0x06, 0x06] {
            return Err("Invalid ZIP64 End of Central Directory.".to_string());
        }
        return Ok((
            read_u64_le(&z64, 32),
            read_u64_le(&z64, 40),
            read_u64_le(&z64, 48),
        ));
    }

    Ok((entries_16, cd_size_32, cd_offset_32))
}

fn parse_central_directory(file: &mut std::fs::File) -> Result<Vec<ZipCdEntry>, String> {
    let file_len = file
        .metadata()
        .map_err(|e| format!("Archive metadata unavailable: {e}"))?
        .len();
    let (entry_count, cd_size, cd_offset) = find_eocd(file, file_len)?;
    if entry_count as usize > MAX_ARCHIVE_ENTRIES {
        return Err(format!(
            "Archive entry count ({entry_count}) exceeds limit ({MAX_ARCHIVE_ENTRIES})."
        ));
    }
    if cd_offset
        .checked_add(cd_size)
        .is_none_or(|end| end > file_len)
    {
        return Err("Archive Central Directory extends past end of file.".to_string());
    }
    if cd_size > 64 * 1024 * 1024 {
        return Err("Archive Central Directory exceeds 64 MiB limit.".to_string());
    }

    file.seek(SeekFrom::Start(cd_offset))
        .map_err(|e| format!("Failed seeking Central Directory: {e}"))?;
    let mut cd = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd)
        .map_err(|e| format!("Failed reading Central Directory: {e}"))?;

    let mut pos = 0usize;
    let mut entries = Vec::with_capacity(entry_count as usize);
    for _ in 0..entry_count {
        if pos + 46 > cd.len() || cd[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] {
            return Err("Corrupt ZIP Central Directory header.".to_string());
        }
        let version_made = read_u16_le(&cd, pos + 4);
        let compression_method = read_u16_le(&cd, pos + 10);
        let crc32 = read_u32_le(&cd, pos + 16);
        let mut compressed_size = read_u32_le(&cd, pos + 20) as u64;
        let mut uncompressed_size = read_u32_le(&cd, pos + 24) as u64;
        let name_len = read_u16_le(&cd, pos + 28) as usize;
        let extra_len = read_u16_le(&cd, pos + 30) as usize;
        let comment_len = read_u16_le(&cd, pos + 32) as usize;
        let external_attr = read_u32_le(&cd, pos + 38);
        let mut local_header_offset = read_u32_le(&cd, pos + 42) as u64;

        let name_start = pos + 46;
        let extra_start = name_start + name_len;
        let next_pos = extra_start + extra_len + comment_len;
        if next_pos > cd.len() {
            return Err("Truncated ZIP Central Directory entry.".to_string());
        }

        let name = String::from_utf8(cd[name_start..extra_start].to_vec())
            .map_err(|_| "Archive entry name is not valid UTF-8.".to_string())?;

        // Parse ZIP64 extra field (tag 0x0001) when 32-bit sentinels are used.
        let extra = &cd[extra_start..extra_start + extra_len];
        let mut epos = 0usize;
        while epos + 4 <= extra.len() {
            let tag = read_u16_le(extra, epos);
            let sz = read_u16_le(extra, epos + 2) as usize;
            let dstart = epos + 4;
            if dstart + sz > extra.len() {
                break;
            }
            if tag == 0x0001 {
                let mut fpos = dstart;
                if uncompressed_size == 0xFFFF_FFFF && fpos + 8 <= dstart + sz {
                    uncompressed_size = read_u64_le(extra, fpos);
                    fpos += 8;
                }
                if compressed_size == 0xFFFF_FFFF && fpos + 8 <= dstart + sz {
                    compressed_size = read_u64_le(extra, fpos);
                    fpos += 8;
                }
                if local_header_offset == 0xFFFF_FFFF && fpos + 8 <= dstart + sz {
                    local_header_offset = read_u64_le(extra, fpos);
                }
            }
            epos = dstart + sz;
        }

        let is_unix = (version_made >> 8) == 3 || (version_made >> 8) == 19;
        let unix_mode = (external_attr >> 16) & 0o170000;
        let is_unix_symlink = is_unix && unix_mode == 0o120000;
        let is_dir = name.ends_with('/') || name.ends_with('\\');

        entries.push(ZipCdEntry {
            name,
            compression_method,
            crc32,
            compressed_size,
            uncompressed_size,
            local_header_offset,
            is_dir,
            is_unix_symlink,
        });
        pos = next_pos;
    }

    Ok(entries)
}

fn ensure_safe_parent_dirs(base: &Path, parts: &[String]) -> Result<PathBuf, String> {
    if is_reparse_or_symlink(base) {
        return Err("Refusing to extract into a symbolic link or reparse point.".to_string());
    }
    let mut cur = base.to_path_buf();
    for seg in parts {
        cur.push(seg);
        if cur.exists() {
            if is_reparse_or_symlink(&cur) {
                return Err(format!(
                    "Refusing to traverse symbolic link or reparse point at '{}'.",
                    cur.display()
                ));
            }
        } else {
            std::fs::create_dir(&cur)
                .map_err(|e| format!("Unable to create directory '{}': {e}", cur.display()))?;
        }
    }
    Ok(cur)
}

/// Expected file entry inside a verified Roblox `.zip` package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZipFileExpectation {
    pub rel_path: String,
    pub uncompressed_size: u64,
    pub crc32: u32,
}

/// Computes the CRC-32 checksum of a regular file via buffered streaming reads.
pub fn crc32_file(path: &Path) -> Result<u32, String> {
    if is_reparse_or_symlink(path) || !path.is_file() {
        return Err(format!("Missing or unsafe file '{}'.", path.display()));
    }
    let mut file = std::fs::File::open(path)
        .map_err(|e| format!("Unable to open '{}' for CRC-32 check: {e}", path.display()))?;
    let mut crc = Crc32Hasher::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Failed reading '{}' for CRC-32 check: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        crc.update(&buf[..n]);
    }
    Ok(crc.finalize())
}

/// Inspects a verified Roblox `.zip` package Central Directory and returns expected relative file paths,
/// sizes, and CRC-32 checksums under `subdir`.
pub fn inspect_zip_package_entries(
    zip_path: &Path,
    subdir: &str,
) -> Result<Vec<ZipFileExpectation>, String> {
    if is_reparse_or_symlink(zip_path) || !zip_path.is_file() {
        return Err("Package archive is missing or unsafe.".to_string());
    }
    let mut file = std::fs::File::open(zip_path)
        .map_err(|e| format!("Unable to open package archive: {e}"))?;
    let entries = parse_central_directory(&mut file)?;
    let mut total_unpacked: u64 = 0;
    let mut out = Vec::new();
    let subdir_norm = subdir.trim_matches(['/', '\\']);

    for entry in entries {
        if entry.is_unix_symlink {
            return Err(format!(
                "Archive entry '{}' is a symbolic link, which is not permitted.",
                entry.name
            ));
        }
        if entry.is_dir && (entry.name == "/" || entry.name == "\\") {
            continue;
        }
        let rel_name = if entry.name.starts_with('\\') && !entry.name.starts_with("\\\\") {
            &entry.name[1..]
        } else {
            entry.name.as_str()
        };
        let parts = validate_archive_rel_path(rel_name)?;
        if entry.is_dir {
            continue;
        }
        if entry.uncompressed_size > MAX_SINGLE_FILE_BYTES {
            return Err(format!(
                "Archive entry '{}' exceeds 512 MiB per-file limit.",
                entry.name
            ));
        }
        total_unpacked = total_unpacked
            .checked_add(entry.uncompressed_size)
            .ok_or_else(|| "Total unpacked archive size overflow.".to_string())?;
        if total_unpacked > MAX_TOTAL_UNPACKED_BYTES {
            return Err("Archive total unpacked size exceeds 1.5 GiB limit.".to_string());
        }
        let inner = parts.join("/");
        let rel_path = if subdir_norm.is_empty() {
            inner
        } else {
            format!("{subdir_norm}/{inner}")
        };
        out.push(ZipFileExpectation {
            rel_path,
            uncompressed_size: entry.uncompressed_size,
            crc32: entry.crc32,
        });
    }
    Ok(out)
}

/// Safely extracts a verified Roblox `.zip` package into `dest_dir`.
pub fn extract_zip_package(
    zip_path: &Path,
    dest_dir: &Path,
    cancel: &AtomicBool,
) -> Result<u64, String> {
    if is_reparse_or_symlink(zip_path) || !zip_path.is_file() {
        return Err("Package archive is missing or unsafe.".to_string());
    }
    if is_reparse_or_symlink(dest_dir) {
        return Err("Destination folder is a symbolic link or reparse point.".to_string());
    }
    std::fs::create_dir_all(dest_dir)
        .map_err(|e| format!("Unable to create extraction directory: {e}"))?;

    let mut file = std::fs::File::open(zip_path)
        .map_err(|e| format!("Unable to open package archive: {e}"))?;
    let entries = parse_central_directory(&mut file)?;

    let mut total_unpacked: u64 = 0;

    for entry in entries {
        if cancel.load(Ordering::Acquire) {
            return Err("Operation cancelled.".to_string());
        }
        if entry.is_unix_symlink {
            return Err(format!(
                "Archive entry '{}' is a symbolic link, which is not permitted.",
                entry.name
            ));
        }
        if entry.is_dir && (entry.name == "/" || entry.name == "\\") {
            continue;
        }
        // Official Roblox Windows packages prefix relative entries with a single '\'.
        let rel_name = if entry.name.starts_with('\\') && !entry.name.starts_with("\\\\") {
            &entry.name[1..]
        } else {
            entry.name.as_str()
        };

        let parts = validate_archive_rel_path(rel_name)?;
        if entry.is_dir {
            ensure_safe_parent_dirs(dest_dir, &parts)?;
            continue;
        }

        if entry.uncompressed_size > MAX_SINGLE_FILE_BYTES {
            return Err(format!(
                "Archive entry '{}' exceeds 512 MiB per-file limit.",
                entry.name
            ));
        }
        if entry.uncompressed_size >= RATIO_CHECK_MIN_UNPACKED
            && entry.compressed_size > 0
            && (entry.uncompressed_size / entry.compressed_size) > MAX_EXPANSION_RATIO
        {
            return Err(format!(
                "Archive entry '{}' exceeds safe compression ratio.",
                entry.name
            ));
        }
        total_unpacked = total_unpacked
            .checked_add(entry.uncompressed_size)
            .ok_or_else(|| "Total unpacked archive size overflow.".to_string())?;
        if total_unpacked > MAX_TOTAL_UNPACKED_BYTES {
            return Err("Archive total unpacked size exceeds 1.5 GiB limit.".to_string());
        }

        let parent_dir = ensure_safe_parent_dirs(dest_dir, &parts[..parts.len() - 1])?;
        let target_path = parent_dir.join(&parts[parts.len() - 1]);
        if target_path.exists() {
            if is_reparse_or_symlink(&target_path) {
                return Err(format!(
                    "Refusing to overwrite symbolic link '{}'.",
                    target_path.display()
                ));
            }
            if let Ok(meta) = std::fs::metadata(&target_path) {
                let mut perms = meta.permissions();
                if perms.readonly() {
                    #[allow(clippy::permissions_set_readonly_false)]
                    perms.set_readonly(false);
                    let _ = std::fs::set_permissions(&target_path, perms);
                }
            }
        }

        file.seek(SeekFrom::Start(entry.local_header_offset))
            .map_err(|e| format!("Archive local header seek failed: {e}"))?;
        let mut lfh = [0u8; 30];
        file.read_exact(&mut lfh)
            .map_err(|e| format!("Archive local header read failed: {e}"))?;
        if lfh[0..4] != [0x50, 0x4b, 0x03, 0x04] {
            return Err(format!("Corrupt local file header for '{}'.", entry.name));
        }
        let lfh_name_len = read_u16_le(&lfh, 26) as u64;
        let lfh_extra_len = read_u16_le(&lfh, 28) as u64;
        file.seek(SeekFrom::Current((lfh_name_len + lfh_extra_len) as i64))
            .map_err(|e| format!("Failed skipping local header metadata: {e}"))?;

        let compressed_reader = (&mut file).take(entry.compressed_size);
        let mut decoder: Box<dyn Read> = match entry.compression_method {
            0 => Box::new(compressed_reader),
            8 => Box::new(DeflateDecoder::new(compressed_reader)),
            other => {
                return Err(format!(
                    "Unsupported ZIP compression method {other} for '{}'.",
                    entry.name
                ));
            }
        };

        let mut out = std::fs::File::create(&target_path).map_err(|e| {
            format!(
                "Unable to create extracted file '{}': {e}",
                target_path.display()
            )
        })?;
        let mut crc = Crc32Hasher::new();
        let mut written: u64 = 0;
        let mut buf = [0u8; 64 * 1024];

        loop {
            if cancel.load(Ordering::Acquire) {
                drop(out);
                let _ = std::fs::remove_file(&target_path);
                return Err("Operation cancelled.".to_string());
            }
            let n = decoder
                .read(&mut buf)
                .map_err(|e| format!("Decompression failed for '{}': {e}", entry.name))?;
            if n == 0 {
                break;
            }
            written = written
                .checked_add(n as u64)
                .ok_or_else(|| "Decompressed byte count overflow.".to_string())?;
            if written > entry.uncompressed_size || written > MAX_SINGLE_FILE_BYTES {
                drop(out);
                let _ = std::fs::remove_file(&target_path);
                return Err(format!(
                    "Decompressed stream exceeded declared size for '{}'.",
                    entry.name
                ));
            }
            out.write_all(&buf[..n])
                .map_err(|e| format!("Write failed for '{}': {e}", target_path.display()))?;
            crc.update(&buf[..n]);
        }

        out.flush()
            .map_err(|e| format!("Flush failed for '{}': {e}", target_path.display()))?;
        if written != entry.uncompressed_size {
            let _ = std::fs::remove_file(&target_path);
            return Err(format!(
                "Truncated archive entry '{}' (expected {} bytes, got {written}).",
                entry.name, entry.uncompressed_size
            ));
        }
        let actual_crc = crc.finalize();
        if actual_crc != entry.crc32 {
            let _ = std::fs::remove_file(&target_path);
            return Err(format!(
                "CRC-32 mismatch for '{}' (expected {:08x}, got {actual_crc:08x}).",
                entry.name, entry.crc32
            ));
        }
    }

    Ok(total_unpacked)
}
