//! Untrusted asset validation, safe image/font/audio decoding, and preview metadata extraction.

use super::catalog::{SlotDefinition, SlotFormat, is_windows_reserved_name, lookup_slot};
use crate::fastflags::sha256_hex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::Path;

pub const MAX_CURSOR_DIM: u32 = 512;
const MAX_ICO_ENTRIES: usize = 64;
const MAX_RIFF_CHUNKS: usize = 256;
const MAX_SFNT_TABLES: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FontColorFormat {
    ColrV0Cpal,
    ColrV1Cpal,
    BitmapCbdt,
    AppleSbix,
    SvgInOpentype,
    Monochrome,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AssetPreviewMeta {
    Image {
        width: u32,
        height: u32,
        source_format: String,
    },
    Font {
        family_name: String,
        subfamily: String,
        format: String,
        color_table: FontColorFormat,
    },
    Audio {
        codec: String,
        sample_rate_hz: Option<u32>,
        channels: Option<u8>,
        duration_ms: Option<u64>,
        playable_in_app: bool,
    },
}

#[derive(Clone, Debug)]
pub struct ValidatedAsset {
    pub slot_id: String,
    pub display_name: String,
    pub normalized_bytes: Vec<u8>,
    pub stored_extension: String,
    pub sha256: String,
    pub preview: AssetPreviewMeta,
    pub warnings: Vec<String>,
}

/// Checks whether `path` or any component is a symlink or Windows reparse point.
pub fn is_reparse_or_symlink(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

/// Verifies a storage filename is a single safe basename with no traversal or reserved names.
pub fn is_safe_storage_basename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 96
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && !name.contains('\0')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
        && !is_windows_reserved_name(name)
}

/// Sanitizes a user-facing file display name to a short, single-line basename.
pub fn sanitize_display_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && *c != '/' && *c != '\\')
        .take(120)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "custom-asset".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Validates and reads an untrusted user-selected file for `slot_id`.
pub fn validate_asset_file(slot_id: &str, source_path: &Path) -> Result<ValidatedAsset, String> {
    let slot =
        lookup_slot(slot_id).ok_or_else(|| format!("Unknown customization slot '{slot_id}'."))?;
    let raw_str = source_path.to_string_lossy();
    if raw_str.trim().is_empty() || raw_str.contains('\0') {
        return Err("Invalid file path.".into());
    }
    if is_reparse_or_symlink(source_path) {
        return Err("Refusing to import from a symbolic link or reparse point.".into());
    }
    let meta = std::fs::symlink_metadata(source_path)
        .map_err(|_| "Selected file does not exist or cannot be accessed.".to_string())?;
    if !meta.is_file() {
        return Err("Selected path is not a regular file.".into());
    }
    let file_name = source_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "Selected filename is not valid UTF-8.".to_string())?;
    if is_windows_reserved_name(file_name) {
        return Err("Selected filename uses a reserved system name.".into());
    }
    if meta.len() == 0 {
        return Err("Selected file is empty.".into());
    }
    if meta.len() > slot.max_bytes as u64 {
        let limit_mib = (slot.max_bytes as f64) / (1024.0 * 1024.0);
        return Err(format!(
            "File exceeds the {:.1} MiB size limit for {}.",
            limit_mib, slot.label
        ));
    }
    let ext = source_path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();

    let canonical = source_path
        .canonicalize()
        .map_err(|_| "Unable to resolve selected file path.".to_string())?;
    for ancestor in canonical.ancestors() {
        if is_reparse_or_symlink(ancestor) {
            return Err("Refusing to import through a symbolic link or reparse point.".into());
        }
    }

    let bytes =
        std::fs::read(&canonical).map_err(|_| "Unable to read selected file.".to_string())?;
    if bytes.len() > slot.max_bytes {
        return Err("File exceeds maximum allowed size.".into());
    }

    validate_asset_bytes(slot_id, file_name, &ext, &bytes)
}

/// Validates untrusted asset bytes against `slot_id`'s format, magic bytes, and bounds.
pub fn validate_asset_bytes(
    slot_id: &str,
    display_name: &str,
    extension_hint: &str,
    bytes: &[u8],
) -> Result<ValidatedAsset, String> {
    let slot =
        lookup_slot(slot_id).ok_or_else(|| format!("Unknown customization slot '{slot_id}'."))?;
    if bytes.is_empty() {
        return Err("Asset file is empty.".into());
    }
    if bytes.len() > slot.max_bytes {
        let limit_mib = (slot.max_bytes as f64) / (1024.0 * 1024.0);
        return Err(format!(
            "Asset exceeds the {:.1} MiB size limit for {}.",
            limit_mib, slot.label
        ));
    }

    reject_executable_or_script_magic(bytes)?;

    let ext = extension_hint.trim_start_matches('.').to_ascii_lowercase();
    if ext == "ttc" && matches!(slot.format, SlotFormat::FontTtfOtf | SlotFormat::EmojiTtf) {
        return Err(
            "TrueType font collections (.ttc) are not supported; select a single-face .ttf or .otf file."
                .into(),
        );
    }
    if !slot.accepted_extensions.contains(&ext.as_str()) {
        return Err(format!(
            "Unsupported file extension '.{ext}' for {}. Accepted: {}.",
            slot.label,
            slot.accepted_extensions
                .iter()
                .map(|e| format!(".{e}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    let safe_name = sanitize_display_name(display_name);
    match slot.format {
        SlotFormat::PngCursor => validate_cursor_bytes(slot, &safe_name, &ext, bytes),
        SlotFormat::FontTtfOtf => validate_font_bytes(slot, &safe_name, &ext, bytes, false),
        SlotFormat::EmojiTtf => validate_font_bytes(slot, &safe_name, &ext, bytes, true),
        SlotFormat::AudioOgg => validate_ogg_bytes(slot, &safe_name, bytes),
        SlotFormat::AudioMp3 => validate_mp3_bytes(slot, &safe_name, bytes),
    }
}

fn reject_executable_or_script_magic(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() >= 2 && &bytes[..2] == b"MZ" {
        return Err("Executable or DLL files cannot be imported as cosmetic assets.".into());
    }
    if bytes.len() >= 4 && &bytes[..4] == b"\x7fELF" {
        return Err("Executable ELF binaries cannot be imported as cosmetic assets.".into());
    }
    if bytes.len() >= 4
        && matches!(
            &bytes[..4],
            [0xFE, 0xED, 0xFA, 0xCE]
                | [0xFE, 0xED, 0xFA, 0xCF]
                | [0xCE, 0xFA, 0xED, 0xFE]
                | [0xCF, 0xFA, 0xED, 0xFE]
                | [0xCA, 0xFE, 0xBA, 0xBE]
        )
    {
        return Err("Executable binary files cannot be imported as cosmetic assets.".into());
    }
    if bytes.len() >= 2 && &bytes[..2] == b"#!" {
        return Err("Script files cannot be imported as cosmetic assets.".into());
    }
    if bytes.len() >= 4 && &bytes[..4] == b"PK\x03\x04" {
        return Err("ZIP archives cannot be imported into an individual asset slot.".into());
    }
    Ok(())
}

// ---- Cursor validation & PNG normalization ----

fn validate_cursor_bytes(
    slot: &SlotDefinition,
    display_name: &str,
    ext: &str,
    bytes: &[u8],
) -> Result<ValidatedAsset, String> {
    let mut warnings = Vec::new();
    let (png_bytes, width, height, source_format) = match ext {
        "png" => {
            let (w, h) = decode_and_verify_png(bytes)?;
            (bytes.to_vec(), w, h, "PNG".to_string())
        }
        "ico" | "cur" => {
            let (out, w, h) = convert_ico_or_cur_to_png(bytes)?;
            (out, w, h, ext.to_ascii_uppercase())
        }
        "ani" => {
            let frame = extract_ani_first_frame(bytes)?;
            let (out, w, h) = convert_ico_or_cur_to_png(frame)?;
            warnings.push(
                "Animated .ani cursor was converted to a static PNG from its first frame.".into(),
            );
            (out, w, h, "ANI".to_string())
        }
        _ => return Err("Unsupported cursor format.".into()),
    };

    if png_bytes.len() > slot.max_bytes {
        return Err("Normalized cursor PNG exceeds maximum size limit.".into());
    }

    let sha256 = sha256_hex(&png_bytes);
    Ok(ValidatedAsset {
        slot_id: slot.id.to_string(),
        display_name: display_name.to_string(),
        normalized_bytes: png_bytes,
        stored_extension: "png".to_string(),
        sha256,
        preview: AssetPreviewMeta::Image {
            width,
            height,
            source_format,
        },
        warnings,
    })
}

/// Decodes a PNG completely under strict memory and dimension bounds.
pub fn decode_and_verify_png(bytes: &[u8]) -> Result<(u32, u32), String> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 8 || &bytes[..8] != PNG_SIG {
        return Err("File does not have a valid PNG signature.".into());
    }
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes),
        png::Limits {
            bytes: 8 * 1024 * 1024,
        },
    );
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|_| "Corrupt or invalid PNG header.".to_string())?;
    let info = reader.info();
    let (width, height) = (info.width, info.height);
    if width == 0 || height == 0 || width > MAX_CURSOR_DIM || height > MAX_CURSOR_DIM {
        return Err(format!(
            "Cursor dimensions ({width}x{height}) must be between 1x1 and {MAX_CURSOR_DIM}x{MAX_CURSOR_DIM} pixels."
        ));
    }
    let buf_size = reader.output_buffer_size();
    if buf_size > 4 * 1024 * 1024 {
        return Err("Decoded PNG frame exceeds safety limits.".into());
    }
    let mut buf = vec![0u8; buf_size];
    reader
        .next_frame(&mut buf)
        .map_err(|_| "Corrupt or truncated PNG image data.".to_string())?;
    Ok((width, height))
}

fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|_| "Failed to encode cursor PNG header.".to_string())?;
        writer
            .write_image_data(rgba)
            .map_err(|_| "Failed to encode cursor PNG pixels.".to_string())?;
    }
    Ok(out)
}

fn convert_ico_or_cur_to_png(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    if bytes.len() < 6 {
        return Err("ICO/CUR file is truncated.".into());
    }
    let reserved = u16::from_le_bytes([bytes[0], bytes[1]]);
    let icon_type = u16::from_le_bytes([bytes[2], bytes[3]]);
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    if reserved != 0 || !matches!(icon_type, 1 | 2) || count == 0 || count > MAX_ICO_ENTRIES {
        return Err("Invalid ICO/CUR directory header.".into());
    }
    let dir_end = 6usize
        .checked_add(count * 16)
        .ok_or_else(|| "Invalid ICO/CUR entry count.".to_string())?;
    if dir_end > bytes.len() {
        return Err("ICO/CUR directory extends past end of file.".into());
    }

    // Prefer the largest valid entry within cursor dimension limits.
    let mut best: Option<(u32, &[u8])> = None;
    for i in 0..count {
        let base = 6 + i * 16;
        let w = if bytes[base] == 0 {
            256
        } else {
            bytes[base] as u32
        };
        let h = if bytes[base + 1] == 0 {
            256
        } else {
            bytes[base + 1] as u32
        };
        let size = u32::from_le_bytes([
            bytes[base + 8],
            bytes[base + 9],
            bytes[base + 10],
            bytes[base + 11],
        ]) as usize;
        let offset = u32::from_le_bytes([
            bytes[base + 12],
            bytes[base + 13],
            bytes[base + 14],
            bytes[base + 15],
        ]) as usize;
        if size == 0 || offset.checked_add(size).is_none_or(|end| end > bytes.len()) {
            continue;
        }
        if w > MAX_CURSOR_DIM || h > MAX_CURSOR_DIM {
            continue;
        }
        let area = w.saturating_mul(h);
        if best.is_none_or(|(best_area, _)| area > best_area) {
            best = Some((area, &bytes[offset..offset + size]));
        }
    }

    let (_, entry) =
        best.ok_or_else(|| "No valid cursor image found in ICO/CUR file.".to_string())?;
    if entry.len() >= 8 && &entry[..8] == b"\x89PNG\r\n\x1a\n" {
        let (w, h) = decode_and_verify_png(entry)?;
        return Ok((entry.to_vec(), w, h));
    }

    decode_dib_ico_entry_to_png(entry)
}

fn decode_dib_ico_entry_to_png(dib: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
    if dib.len() < 40 {
        return Err("Unsupported or truncated ICO/CUR DIB bitmap.".into());
    }
    let header_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]) as usize;
    if header_size < 40 || header_size > dib.len() {
        return Err("Invalid ICO/CUR DIB header size.".into());
    }
    let width_i32 = i32::from_le_bytes([dib[4], dib[5], dib[6], dib[7]]);
    let height_i32 = i32::from_le_bytes([dib[8], dib[9], dib[10], dib[11]]);
    let planes = u16::from_le_bytes([dib[12], dib[13]]);
    let bpp = u16::from_le_bytes([dib[14], dib[15]]);
    let compression = u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]);

    if planes != 1 || compression != 0 || width_i32 <= 0 || height_i32 <= 0 {
        return Err(
            "Unsupported ICO/CUR bitmap encoding (use PNG-compressed or 24/32-bit BI_RGB).".into(),
        );
    }
    let width = width_i32 as u32;
    // ICO/CUR BITMAPINFOHEADER stores combined XOR + AND height = 2 * image_height.
    let height = (height_i32 as u32) / 2;
    if width == 0 || height == 0 || width > MAX_CURSOR_DIM || height > MAX_CURSOR_DIM {
        return Err("ICO/CUR bitmap dimensions are out of bounds.".into());
    }
    if !matches!(bpp, 24 | 32) {
        return Err("Only 24-bit, 32-bit, or PNG-encoded ICO/CUR cursors are supported.".into());
    }

    let bytes_per_pixel = (bpp as usize) / 8;
    let xor_stride = (width as usize * bytes_per_pixel).div_ceil(4) * 4;
    let xor_len = xor_stride
        .checked_mul(height as usize)
        .ok_or_else(|| "ICO/CUR bitmap size overflow.".to_string())?;
    let xor_end = header_size
        .checked_add(xor_len)
        .ok_or_else(|| "ICO/CUR bitmap size overflow.".to_string())?;
    if xor_end > dib.len() {
        return Err("ICO/CUR pixel data is truncated.".into());
    }

    let and_stride = (width as usize).div_ceil(32) * 4;
    let and_len = and_stride * (height as usize);
    let has_and_mask = xor_end.checked_add(and_len).is_some_and(|e| e <= dib.len());

    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    for y in 0..(height as usize) {
        let src_row = header_size + (height as usize - 1 - y) * xor_stride;
        let and_row = xor_end + (height as usize - 1 - y) * and_stride;
        for x in 0..(width as usize) {
            let px = src_row + x * bytes_per_pixel;
            let b = dib[px];
            let g = dib[px + 1];
            let r = dib[px + 2];
            let mut a = if bpp == 32 { dib[px + 3] } else { 255 };
            if bpp == 24 && has_and_mask {
                let mask_byte = dib[and_row + (x / 8)];
                let bit = (mask_byte >> (7 - (x % 8))) & 1;
                if bit != 0 {
                    a = 0;
                }
            }
            let dst = (y * (width as usize) + x) * 4;
            rgba[dst] = r;
            rgba[dst + 1] = g;
            rgba[dst + 2] = b;
            rgba[dst + 3] = a;
        }
    }

    let png_bytes = encode_rgba_png(width, height, &rgba)?;
    Ok((png_bytes, width, height))
}

fn extract_ani_first_frame(data: &[u8]) -> Result<&[u8], String> {
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"ACON" {
        return Err("File is not a valid RIFF ACON (.ani) cursor.".into());
    }
    let mut pos = 12usize;
    let mut chunks = 0usize;
    while pos + 8 <= data.len() && chunks < MAX_RIFF_CHUNKS {
        chunks += 1;
        let id = &data[pos..pos + 4];
        let size = u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]])
            as usize;
        let body = pos + 8;
        let Some(end) = body.checked_add(size) else {
            return Err("Corrupt RIFF chunk size in .ani file.".into());
        };
        if end > data.len() {
            return Err("Truncated RIFF chunk in .ani file.".into());
        }
        if id == b"icon" {
            return Ok(&data[body..end]);
        }
        if id == b"LIST" && size >= 4 && &data[body..body + 4] == b"fram" {
            let mut p = body + 4;
            let mut sub_chunks = 0usize;
            while p + 8 <= end && sub_chunks < MAX_RIFF_CHUNKS {
                sub_chunks += 1;
                let sub_id = &data[p..p + 4];
                let sub_size =
                    u32::from_le_bytes([data[p + 4], data[p + 5], data[p + 6], data[p + 7]])
                        as usize;
                let sub_body = p + 8;
                let Some(sub_end) = sub_body.checked_add(sub_size) else {
                    return Err("Corrupt frame chunk in .ani file.".into());
                };
                if sub_end > end {
                    return Err("Truncated frame chunk in .ani file.".into());
                }
                if sub_id == b"icon" {
                    return Ok(&data[sub_body..sub_end]);
                }
                p = sub_end + (sub_size & 1);
            }
        }
        pos = end + (size & 1);
    }
    Err("No icon frame found inside .ani cursor.".into())
}

// ---- SFNT Font & Emoji validation ----

fn validate_font_bytes(
    slot: &SlotDefinition,
    display_name: &str,
    ext: &str,
    bytes: &[u8],
    emoji_only: bool,
) -> Result<ValidatedAsset, String> {
    if bytes.len() < 12 {
        return Err("Font file is too small to be a valid SFNT font.".into());
    }
    let magic = &bytes[0..4];
    let is_ttf_magic = magic == [0x00, 0x01, 0x00, 0x00] || magic == b"true";
    let is_otf_magic = magic == b"OTTO";

    if emoji_only {
        if !is_ttf_magic {
            return Err(
                "Emoji font must be a TrueType (.ttf) SFNT font matching TwemojiMozilla.ttf."
                    .into(),
            );
        }
    } else if ext == "ttf" && !is_ttf_magic {
        return Err(
            "File extension is .ttf, but header is not a valid TrueType SFNT signature.".into(),
        );
    } else if ext == "otf" && !is_otf_magic {
        return Err(
            "File extension is .otf, but header is not a valid OpenType (OTTO) signature.".into(),
        );
    }

    let num_tables = u16::from_be_bytes([bytes[4], bytes[5]]) as usize;
    if !(5..=MAX_SFNT_TABLES).contains(&num_tables) {
        return Err("Font SFNT table directory count is invalid.".into());
    }
    let dir_end = 12usize
        .checked_add(num_tables * 16)
        .ok_or_else(|| "Font table directory overflow.".to_string())?;
    if dir_end > bytes.len() {
        return Err("Font SFNT table directory is truncated.".into());
    }

    let mut tables: BTreeMap<[u8; 4], (usize, usize)> = BTreeMap::new();
    for i in 0..num_tables {
        let rec = 12 + i * 16;
        let tag: [u8; 4] = [bytes[rec], bytes[rec + 1], bytes[rec + 2], bytes[rec + 3]];
        let offset = u32::from_be_bytes([
            bytes[rec + 8],
            bytes[rec + 9],
            bytes[rec + 10],
            bytes[rec + 11],
        ]) as usize;
        let length = u32::from_be_bytes([
            bytes[rec + 12],
            bytes[rec + 13],
            bytes[rec + 14],
            bytes[rec + 15],
        ]) as usize;
        let Some(end) = offset.checked_add(length) else {
            return Err("Corrupt font table offset.".into());
        };
        if end > bytes.len() {
            return Err("Font table extends past end of file.".into());
        }
        tables.insert(tag, (offset, length));
    }

    for required in [b"head", b"name", b"cmap", b"hhea", b"maxp"] {
        if !tables.contains_key(required) {
            let tag_str = std::str::from_utf8(required).unwrap_or("????");
            return Err(format!("Font is missing required SFNT '{tag_str}' table."));
        }
    }

    let (family_name, subfamily) = tables
        .get(b"name")
        .map(|&(off, len)| parse_sfnt_name_table(&bytes[off..off + len]))
        .unwrap_or_else(|| ("Custom Font".to_string(), "Regular".to_string()));

    let color_table = detect_font_color_format(bytes, &tables);
    let mut warnings = Vec::new();
    if emoji_only && color_table != FontColorFormat::ColrV0Cpal {
        warnings.push(
            "This emoji font does not use COLRv0/CPAL color tables. Roblox's text renderer expects COLRv0 (TwemojiMozilla.ttf format); other formats may render monochrome or fall back."
                .into(),
        );
    }

    let stored_ext = if emoji_only {
        "ttf".to_string()
    } else if is_otf_magic {
        "otf".to_string()
    } else {
        "ttf".to_string()
    };

    let sha256 = sha256_hex(bytes);
    Ok(ValidatedAsset {
        slot_id: slot.id.to_string(),
        display_name: display_name.to_string(),
        normalized_bytes: bytes.to_vec(),
        stored_extension: stored_ext.clone(),
        sha256,
        preview: AssetPreviewMeta::Font {
            family_name,
            subfamily,
            format: stored_ext.to_ascii_uppercase(),
            color_table,
        },
        warnings,
    })
}

fn detect_font_color_format(
    bytes: &[u8],
    tables: &BTreeMap<[u8; 4], (usize, usize)>,
) -> FontColorFormat {
    if let (Some(&(colr_off, colr_len)), true) = (tables.get(b"COLR"), tables.contains_key(b"CPAL"))
        && colr_len >= 2
    {
        let version = u16::from_be_bytes([bytes[colr_off], bytes[colr_off + 1]]);
        return if version >= 1 {
            FontColorFormat::ColrV1Cpal
        } else {
            FontColorFormat::ColrV0Cpal
        };
    }
    if tables.contains_key(b"CBDT") && tables.contains_key(b"CBLC") {
        return FontColorFormat::BitmapCbdt;
    }
    if tables.contains_key(b"sbix") {
        return FontColorFormat::AppleSbix;
    }
    if tables.contains_key(b"SVG ") {
        return FontColorFormat::SvgInOpentype;
    }
    FontColorFormat::Monochrome
}

fn parse_sfnt_name_table(table: &[u8]) -> (String, String) {
    if table.len() < 6 {
        return ("Custom Font".into(), "Regular".into());
    }
    let count = u16::from_be_bytes([table[2], table[3]]) as usize;
    let str_offset = u16::from_be_bytes([table[4], table[5]]) as usize;
    if str_offset > table.len() || 6 + count * 12 > table.len() {
        return ("Custom Font".into(), "Regular".into());
    }

    let mut family_16: Option<String> = None;
    let mut family_1: Option<String> = None;
    let mut subfamily_2: Option<String> = None;

    for i in 0..count.min(256) {
        let rec = 6 + i * 12;
        let platform_id = u16::from_be_bytes([table[rec], table[rec + 1]]);
        let name_id = u16::from_be_bytes([table[rec + 6], table[rec + 7]]);
        let len = u16::from_be_bytes([table[rec + 8], table[rec + 9]]) as usize;
        let off = u16::from_be_bytes([table[rec + 10], table[rec + 11]]) as usize;
        if !matches!(name_id, 1 | 2 | 16) || len == 0 || len > 512 {
            continue;
        }
        let Some(start) = str_offset.checked_add(off) else {
            continue;
        };
        let Some(end) = start.checked_add(len) else {
            continue;
        };
        if end > table.len() {
            continue;
        }
        let slice = &table[start..end];
        let decoded = match platform_id {
            3 | 0 if slice.len().is_multiple_of(2) => {
                let utf16: Vec<u16> = slice
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                String::from_utf16(&utf16).ok()
            }
            1 => Some(slice.iter().map(|&b| b as char).collect()),
            _ => None,
        };
        let Some(text) = decoded.map(|s| sanitize_display_name(&s)) else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        match name_id {
            16 if platform_id == 3 || family_16.is_none() => family_16 = Some(text),
            1 if platform_id == 3 || family_1.is_none() => family_1 = Some(text),
            2 if platform_id == 3 || subfamily_2.is_none() => subfamily_2 = Some(text),
            _ => {}
        }
    }

    (
        family_16
            .or(family_1)
            .unwrap_or_else(|| "Custom Font".to_string()),
        subfamily_2.unwrap_or_else(|| "Regular".to_string()),
    )
}

// ---- Audio OGG & MP3 validation ----

fn validate_ogg_bytes(
    slot: &SlotDefinition,
    display_name: &str,
    bytes: &[u8],
) -> Result<ValidatedAsset, String> {
    if bytes.len() < 28 || &bytes[0..4] != b"OggS" || bytes[4] != 0 {
        return Err("File does not have a valid Ogg container header.".into());
    }
    let seg_count = bytes[26] as usize;
    let header_end = 27usize + seg_count;
    if header_end > bytes.len() {
        return Err("Ogg page segment table is truncated.".into());
    }
    let payload_len: usize = bytes[27..header_end].iter().map(|&b| b as usize).sum();
    let payload_end = header_end
        .checked_add(payload_len)
        .ok_or_else(|| "Ogg page length overflow.".to_string())?;
    if payload_end > bytes.len() {
        return Err("Ogg initial packet is truncated.".into());
    }

    let packet = &bytes[header_end..payload_end];
    let mut warnings = Vec::new();
    let (codec, sample_rate_hz, channels) = if packet.len() >= 16 && &packet[0..7] == b"\x01vorbis"
    {
        let ch = packet[11];
        let sr = u32::from_le_bytes([packet[12], packet[13], packet[14], packet[15]]);
        if ch == 0 || sr == 0 {
            return Err("Ogg Vorbis header reports invalid channels or sample rate.".into());
        }
        ("Ogg Vorbis".to_string(), Some(sr), Some(ch))
    } else if packet.len() >= 19 && &packet[0..8] == b"OpusHead" {
        let ch = packet[9];
        warnings.push(
            "Detected Opus inside .ogg. Roblox sound assets expect Ogg Vorbis; Opus files may not play in-game."
                .into(),
        );
        ("Ogg Opus".to_string(), Some(48_000), Some(ch.max(1)))
    } else {
        return Err("Ogg file must contain a Vorbis audio stream.".into());
    };

    let duration_ms = sample_rate_hz.and_then(|sr| {
        let scan_start = bytes.len().saturating_sub(65_536);
        let tail = &bytes[scan_start..];
        let mut last_granule: Option<u64> = None;
        for idx in 0..tail.len().saturating_sub(14) {
            if &tail[idx..idx + 4] == b"OggS" && tail[idx + 4] == 0 {
                let g = u64::from_le_bytes([
                    tail[idx + 6],
                    tail[idx + 7],
                    tail[idx + 8],
                    tail[idx + 9],
                    tail[idx + 10],
                    tail[idx + 11],
                    tail[idx + 12],
                    tail[idx + 13],
                ]);
                if g != u64::MAX && g > 0 {
                    last_granule = Some(g);
                }
            }
        }
        last_granule.map(|g| g.saturating_mul(1000) / u64::from(sr))
    });

    let sha256 = sha256_hex(bytes);
    Ok(ValidatedAsset {
        slot_id: slot.id.to_string(),
        display_name: display_name.to_string(),
        normalized_bytes: bytes.to_vec(),
        stored_extension: "ogg".to_string(),
        sha256,
        preview: AssetPreviewMeta::Audio {
            codec,
            sample_rate_hz,
            channels,
            duration_ms,
            playable_in_app: false,
        },
        warnings,
    })
}

fn validate_mp3_bytes(
    slot: &SlotDefinition,
    display_name: &str,
    bytes: &[u8],
) -> Result<ValidatedAsset, String> {
    let mut offset = 0usize;
    if bytes.len() >= 10 && &bytes[0..3] == b"ID3" {
        let s0 = bytes[6] as usize;
        let s1 = bytes[7] as usize;
        let s2 = bytes[8] as usize;
        let s3 = bytes[9] as usize;
        if (s0 | s1 | s2 | s3) & 0x80 != 0 {
            return Err("Corrupt ID3v2 tag header in MP3 file.".into());
        }
        let tag_size = (s0 << 21) | (s1 << 14) | (s2 << 7) | s3;
        let next = 10usize
            .checked_add(tag_size)
            .ok_or_else(|| "ID3v2 tag size overflow.".to_string())?;
        if next >= bytes.len() {
            return Err("MP3 file contains only an ID3 tag with no audio frames.".into());
        }
        offset = next;
    }

    let scan_end = bytes.len().min(offset + 16_384);
    let mut found: Option<(u32, u8, u32)> = None;
    let mut i = offset;
    while i + 4 <= scan_end {
        let b0 = bytes[i];
        let b1 = bytes[i + 1];
        let b2 = bytes[i + 2];
        let b3 = bytes[i + 3];
        if b0 == 0xFF && (b1 & 0xE0) == 0xE0 {
            let version_bits = (b1 >> 3) & 0x03;
            let layer_bits = (b1 >> 1) & 0x03;
            let bitrate_idx = (b2 >> 4) & 0x0F;
            let sr_idx = (b2 >> 2) & 0x03;
            let channel_mode = (b3 >> 6) & 0x03;
            if version_bits != 0b01
                && layer_bits == 0b01
                && (1..=14).contains(&bitrate_idx)
                && sr_idx < 3
                && let Some((sr, kbps)) =
                    mp3_sample_rate_and_kbps(version_bits, sr_idx, bitrate_idx)
            {
                let channels = if channel_mode == 0b11 { 1 } else { 2 };
                found = Some((sr, channels, kbps));
                break;
            }
        }
        i += 1;
    }

    let (sample_rate_hz, channels, kbps) = found.ok_or_else(|| {
        "File does not contain a valid MPEG Layer III (MP3) audio frame.".to_string()
    })?;
    let audio_bytes = bytes.len().saturating_sub(offset) as u64;
    let duration_ms = Some(audio_bytes.saturating_mul(8) / u64::from(kbps));

    let sha256 = sha256_hex(bytes);
    Ok(ValidatedAsset {
        slot_id: slot.id.to_string(),
        display_name: display_name.to_string(),
        normalized_bytes: bytes.to_vec(),
        stored_extension: "mp3".to_string(),
        sha256,
        preview: AssetPreviewMeta::Audio {
            codec: "MP3".to_string(),
            sample_rate_hz: Some(sample_rate_hz),
            channels: Some(channels),
            duration_ms,
            playable_in_app: true,
        },
        warnings: Vec::new(),
    })
}

fn mp3_sample_rate_and_kbps(version_bits: u8, sr_idx: u8, bitrate_idx: u8) -> Option<(u32, u32)> {
    const SR_MPEG1: [u32; 3] = [44_100, 48_000, 32_000];
    const SR_MPEG2: [u32; 3] = [22_050, 24_000, 16_000];
    const SR_MPEG25: [u32; 3] = [11_025, 12_000, 8_000];
    const KBPS_V1_L3: [u32; 15] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    const KBPS_V2_L3: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

    let sr = match version_bits {
        0b11 => SR_MPEG1[sr_idx as usize],
        0b10 => SR_MPEG2[sr_idx as usize],
        0b00 => SR_MPEG25[sr_idx as usize],
        _ => return None,
    };
    let kbps = if version_bits == 0b11 {
        KBPS_V1_L3[bitrate_idx as usize]
    } else {
        KBPS_V2_L3[bitrate_idx as usize]
    };
    Some((sr, kbps))
}
