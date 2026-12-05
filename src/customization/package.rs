//! Safe customization package export/import (.rocustom.json) and Roblox overlay ZIP export.

use super::catalog::{is_allowed_roblox_rel_path, is_valid_family_stem, lookup_slot};
use super::storage::{
    AssetStore, FontMappingConfig, FontMappingMode, ManagedAssetRecord, SavedCustomization,
    write_file_atomic_in,
};
use super::sync::discover_installed_font_families;
use super::validation::{is_reparse_or_symlink, validate_asset_bytes};
use crate::fastflags::{RobloxInstallationReport, sha256_hex};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

pub const MAX_PACKAGE_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_PACKAGE_ASSETS: usize = 16;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoCustomPackage {
    pub schema: u32,
    pub exported_at: DateTime<Utc>,
    #[serde(default)]
    pub font_mapping: FontMappingConfig,
    pub assets: Vec<RoCustomPackageAsset>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoCustomPackageAsset {
    pub slot_id: String,
    pub display_name: String,
    pub extension: String,
    pub sha256: String,
    pub data_base64: String,
}

#[derive(Clone, Debug)]
pub struct ImportedPackageDraft {
    pub slots: BTreeMap<String, ManagedAssetRecord>,
    pub font_mapping: FontMappingConfig,
    pub warnings: Vec<String>,
}

fn validate_export_destination(dest: &Path, versions_root: Option<&Path>) -> Result<(), String> {
    let raw = dest.to_string_lossy();
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err("Invalid export destination path.".into());
    }
    if is_reparse_or_symlink(dest) {
        return Err("Refusing to export to a symbolic link or reparse point.".into());
    }
    let parent = dest
        .parent()
        .ok_or_else(|| "Export destination must have a parent folder.".to_string())?;
    if !parent.is_dir() || is_reparse_or_symlink(parent) {
        return Err("Export destination folder does not exist or is unsafe.".into());
    }
    let canon_parent = parent
        .canonicalize()
        .map_err(|_| "Unable to resolve export destination folder.".to_string())?;
    if let Some(root) = versions_root
        && root.is_dir()
        && let Ok(canon_root) = root.canonicalize()
        && canon_parent.starts_with(&canon_root)
    {
        return Err(
            "Refusing to export packages directly inside the Roblox Versions directory.".into(),
        );
    }
    Ok(())
}

/// Exports the active customization configuration and verified assets to a `.rocustom.json` file.
pub fn export_rolauncher_package(
    dest: &Path,
    versions_root: Option<&Path>,
    asset_store: &AssetStore,
    saved: &SavedCustomization,
) -> Result<(), String> {
    validate_export_destination(dest, versions_root)?;
    for fam in &saved.font_mapping.selected_families {
        if !is_valid_family_stem(fam) {
            return Err(format!("Invalid font family name '{fam}' in export."));
        }
    }
    let mut assets = Vec::new();
    for (slot_id, record) in &saved.slots {
        let (bytes, canonical) = asset_store.verify_record_for_slot(slot_id, record)?;
        assets.push(RoCustomPackageAsset {
            slot_id: canonical.slot_id,
            display_name: canonical.display_name,
            extension: canonical.extension,
            sha256: canonical.sha256,
            data_base64: STANDARD.encode(&bytes),
        });
    }
    let pkg = RoCustomPackage {
        schema: 1,
        exported_at: Utc::now(),
        font_mapping: saved.font_mapping.clone(),
        assets,
    };
    let json = serde_json::to_vec_pretty(&pkg)
        .map_err(|_| "Unable to serialize customization package.".to_string())?;
    let parent = dest.parent().unwrap();
    write_file_atomic_in(parent, dest, &json)
}

/// Validates and imports a `.rocustom.json` package into `AssetStore` without applying to disk.
pub fn import_rolauncher_package(
    source: &Path,
    asset_store: &AssetStore,
) -> Result<ImportedPackageDraft, String> {
    let raw_str = source.to_string_lossy();
    if raw_str.trim().is_empty() || raw_str.contains('\0') {
        return Err("Invalid package path.".into());
    }
    if is_reparse_or_symlink(source) {
        return Err("Refusing to import from a symbolic link or reparse point.".into());
    }
    let meta = std::fs::symlink_metadata(source)
        .map_err(|_| "Package file does not exist or cannot be accessed.".to_string())?;
    if !meta.is_file() {
        return Err("Package path is not a regular file.".into());
    }
    if meta.len() == 0 || meta.len() > MAX_PACKAGE_BYTES {
        return Err("Customization package is empty or exceeds the 64 MiB limit.".into());
    }
    let canonical_source = source
        .canonicalize()
        .map_err(|_| "Unable to resolve package file path.".to_string())?;
    for ancestor in canonical_source.ancestors() {
        if is_reparse_or_symlink(ancestor) {
            return Err("Refusing to import through a symbolic link or reparse point.".into());
        }
    }
    let bytes = std::fs::read(&canonical_source)
        .map_err(|_| "Unable to read customization package.".to_string())?;
    let pkg: RoCustomPackage = serde_json::from_slice(&bytes)
        .map_err(|_| "Invalid or malformed .rocustom.json package.".to_string())?;
    if pkg.schema != 1 {
        return Err(format!(
            "Unsupported package schema version {}.",
            pkg.schema
        ));
    }
    if pkg.assets.len() > MAX_PACKAGE_ASSETS {
        return Err("Package exceeds maximum allowed asset count.".into());
    }
    for fam in &pkg.font_mapping.selected_families {
        if !is_valid_family_stem(fam) {
            return Err(format!("Package contains invalid font family '{fam}'."));
        }
    }

    let mut slots = BTreeMap::new();
    let mut warnings = Vec::new();
    for entry in pkg.assets {
        let slot = lookup_slot(&entry.slot_id)
            .ok_or_else(|| format!("Unknown customization slot '{}' in package.", entry.slot_id))?;
        if slots.contains_key(&entry.slot_id) {
            return Err(format!("Duplicate slot '{}' in package.", entry.slot_id));
        }
        let max_b64_len = slot
            .max_bytes
            .div_ceil(3)
            .saturating_mul(4)
            .saturating_add(16);
        if entry.data_base64.len() > max_b64_len {
            return Err(format!(
                "Encoded asset for slot '{}' exceeds maximum allowed size.",
                entry.slot_id
            ));
        }
        let decoded = STANDARD
            .decode(entry.data_base64.as_bytes())
            .map_err(|_| format!("Corrupt base64 data for slot '{}'.", entry.slot_id))?;
        if sha256_hex(&decoded) != entry.sha256 {
            return Err(format!(
                "SHA-256 mismatch for slot '{}' in package.",
                entry.slot_id
            ));
        }
        let validated = validate_asset_bytes(
            &entry.slot_id,
            &entry.display_name,
            &entry.extension,
            &decoded,
        )?;
        for w in &validated.warnings {
            warnings.push(format!("{}: {w}", entry.display_name));
        }
        let record = asset_store.store_validated(&validated)?;
        slots.insert(entry.slot_id, record);
    }

    Ok(ImportedPackageDraft {
        slots,
        font_mapping: pkg.font_mapping,
        warnings,
    })
}

/// Exports active assets as a standard Roblox `content/` overlay `.zip` (STORE method 0).
pub fn export_overlay_zip(
    dest: &Path,
    versions_root: Option<&Path>,
    install: &RobloxInstallationReport,
    asset_store: &AssetStore,
    saved: &SavedCustomization,
) -> Result<(), String> {
    validate_export_destination(dest, versions_root)?;
    for fam in &saved.font_mapping.selected_families {
        if !is_valid_family_stem(fam) {
            return Err(format!("Invalid font family name '{fam}' in export."));
        }
    }
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut manifest_items = Vec::new();

    for (slot_id, record) in &saved.slots {
        let slot_def = lookup_slot(slot_id)
            .ok_or_else(|| format!("Unknown customization slot '{slot_id}'."))?;
        let (bytes, canonical) = asset_store.verify_record_for_slot(slot_id, record)?;
        if slot_id == "font_custom" {
            let ext = if canonical.extension.eq_ignore_ascii_case("otf") {
                "otf"
            } else {
                "ttf"
            };
            let rel = format!("content/fonts/CustomFont.{ext}");
            if is_allowed_roblox_rel_path(&rel) {
                entries.push((rel.clone(), bytes));
                manifest_items.push(serde_json::json!({
                    "slot_id": slot_id,
                    "path": rel,
                    "display_name": canonical.display_name,
                }));
            }
            if let (Some(root), Some(ver_dir)) = (versions_root, &install.active_version_dir) {
                let rbx_id = format!("rbxasset://fonts/CustomFont.{ext}");
                for fam in discover_installed_font_families(root, install) {
                    if saved.font_mapping.mode == FontMappingMode::Selected
                        && !saved
                            .font_mapping
                            .selected_families
                            .contains(&fam.family_key)
                    {
                        continue;
                    }
                    let fam_rel = format!("content/fonts/families/{}.json", fam.family_key);
                    let src = ver_dir
                        .join("content")
                        .join("fonts")
                        .join("families")
                        .join(format!("{}.json", fam.family_key));
                    if !is_reparse_or_symlink(&src)
                        && let Ok(raw) = std::fs::read(&src)
                        && let Ok(mut val) = serde_json::from_slice::<serde_json::Value>(&raw)
                        && let Some(faces) = val.get_mut("faces").and_then(|v| v.as_array_mut())
                    {
                        for face in faces {
                            if let Some(obj) = face.as_object_mut() {
                                obj.insert(
                                    "assetId".to_string(),
                                    serde_json::Value::String(rbx_id.clone()),
                                );
                            }
                        }
                        if let Ok(encoded) = serde_json::to_vec_pretty(&val) {
                            entries.push((fam_rel, encoded));
                        }
                    }
                }
            }
        } else {
            let rel = slot_def.roblox_relative_path.to_string();
            entries.push((rel.clone(), bytes));
            manifest_items.push(serde_json::json!({
                "slot_id": slot_id,
                "path": rel,
                "display_name": canonical.display_name,
            }));
        }
    }

    let manifest = serde_json::to_vec_pretty(&serde_json::json!({
        "generator": "RoLauncher",
        "schema": 1,
        "exported_at": Utc::now().to_rfc3339(),
        "assets": manifest_items,
    }))
    .map_err(|_| "Unable to encode overlay manifest.".to_string())?;
    entries.push((
        "rolauncher-customization-manifest.json".to_string(),
        manifest,
    ));

    let zip_bytes = build_store_zip(&entries)?;
    let parent = dest.parent().unwrap();
    write_file_atomic_in(parent, dest, &zip_bytes)
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn build_store_zip(entries: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let mut count: u16 = 0;

    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let offset = u32::try_from(out.len()).map_err(|_| "ZIP archive exceeds 4 GiB limit.")?;
        let size = u32::try_from(data.len()).map_err(|_| "ZIP entry exceeds 4 GiB limit.")?;
        let name_len = u16::try_from(name_bytes.len()).map_err(|_| "ZIP entry path too long.")?;
        let crc = crc32_ieee(data);

        // Local file header (30 bytes + name)
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        out.extend_from_slice(&0u16.to_le_bytes()); // STORE
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header (46 bytes + name)
        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x5421u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);

        count = count
            .checked_add(1)
            .ok_or_else(|| "Too many ZIP entries.".to_string())?;
    }

    let cd_offset = u32::try_from(out.len()).map_err(|_| "ZIP archive exceeds 4 GiB limit.")?;
    let cd_size =
        u32::try_from(central.len()).map_err(|_| "ZIP central directory exceeds limit.")?;
    out.extend_from_slice(&central);

    // End of central directory (22 bytes)
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    Ok(out)
}
