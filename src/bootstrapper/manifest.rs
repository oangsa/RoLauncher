//! Strict parser for Roblox `v0` `rbxPkgManifest.txt` package manifests and target layouts.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Maximum number of packages accepted in one `rbxPkgManifest.txt`.
pub const MAX_MANIFEST_PACKAGES: usize = 128;

/// Maximum allowed packed or unpacked single-package size (1.5 GiB).
pub const MAX_PACKAGE_BYTES: u64 = 1536 * 1024 * 1024;

/// A single package record from `rbxPkgManifest.txt`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageEntry {
    pub name: String,
    pub signature_md5: String,
    pub packed_size: u64,
    pub unpacked_size: u64,
}

impl PackageEntry {
    /// Returns `true` when this package is an optional runtime installer handled separately.
    pub fn is_webview2_installer(&self) -> bool {
        self.name
            .eq_ignore_ascii_case("WebView2RuntimeInstaller.zip")
    }
}

/// Maps an official Roblox WindowsPlayer package name to its extraction subdirectory
/// relative to the version directory. Returns `None` for unknown packages.
pub fn package_target_subdir(package_name: &str) -> Option<&'static str> {
    match package_name {
        "RobloxApp.zip" | "Libraries.zip" | "redist.zip" | "WebView2.zip" => Some(""),
        "shaders.zip" => Some("shaders"),
        "ssl.zip" => Some("ssl"),
        "WebView2RuntimeInstaller.zip" => Some("WebView2RuntimeInstaller"),
        "content-avatar.zip" => Some("content/avatar"),
        "content-configs.zip" => Some("content/configs"),
        "content-fonts.zip" => Some("content/fonts"),
        "content-sky.zip" => Some("content/sky"),
        "content-sounds.zip" => Some("content/sounds"),
        "content-textures2.zip" => Some("content/textures"),
        "content-models.zip" => Some("content/models"),
        "content-textures3.zip" => Some("PlatformContent/pc/textures"),
        "content-terrain.zip" => Some("PlatformContent/pc/terrain"),
        "content-platform-fonts.zip" => Some("PlatformContent/pc/fonts"),
        "content-platform-dictionaries.zip" => {
            Some("PlatformContent/pc/shared_compression_dictionaries")
        }
        "extracontent-luapackages.zip" => Some("ExtraContent/LuaPackages"),
        "extracontent-translations.zip" => Some("ExtraContent/translations"),
        "extracontent-models.zip" => Some("ExtraContent/models"),
        "extracontent-textures.zip" => Some("ExtraContent/textures"),
        "extracontent-places.zip" => Some("ExtraContent/places"),
        _ => None,
    }
}

fn is_safe_package_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && !name.contains('\0')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn is_valid_md5_hex(sig: &str) -> bool {
    sig.len() == 32 && sig.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Parses a Roblox `v0` `rbxPkgManifest.txt`, filtering out standalone bootstrapper binaries.
pub fn parse_manifest(raw: &str) -> Result<Vec<PackageEntry>, String> {
    let mut lines = raw.lines().map(str::trim);
    let header = lines
        .next()
        .ok_or_else(|| "Package manifest is empty.".to_string())?;
    if header != "v0" {
        return Err(format!(
            "Unsupported package manifest version '{header}' (expected 'v0')."
        ));
    }

    let mut packages = Vec::new();
    let mut seen = BTreeSet::new();

    while let Some(name) = lines.next() {
        if name.is_empty() {
            continue;
        }
        let signature = lines.next().ok_or_else(|| {
            format!("Truncated manifest record for '{name}' (missing signature).")
        })?;
        let packed_raw = lines.next().ok_or_else(|| {
            format!("Truncated manifest record for '{name}' (missing packed size).")
        })?;
        let unpacked_raw = lines.next().ok_or_else(|| {
            format!("Truncated manifest record for '{name}' (missing unpacked size).")
        })?;

        if !is_safe_package_name(name) {
            return Err(format!("Unsafe package name '{name}' in manifest."));
        }
        if !is_valid_md5_hex(signature) {
            return Err(format!(
                "Invalid MD5 signature '{signature}' for package '{name}'."
            ));
        }

        let packed_size = packed_raw
            .parse::<u64>()
            .map_err(|_| format!("Invalid packed size '{packed_raw}' for '{name}'."))?;
        let unpacked_size = unpacked_raw
            .parse::<u64>()
            .map_err(|_| format!("Invalid unpacked size '{unpacked_raw}' for '{name}'."))?;

        if packed_size == 0
            || packed_size > MAX_PACKAGE_BYTES
            || unpacked_size == 0
            || unpacked_size > MAX_PACKAGE_BYTES
        {
            return Err(format!(
                "Package '{name}' size out of safe bounds (packed={packed_size}, unpacked={unpacked_size})."
            ));
        }

        // Stock launcher/installer binaries are never extracted into the managed player folder.
        if matches!(
            name,
            "RobloxPlayerLauncher.exe" | "RobloxPlayerInstaller.exe"
        ) {
            continue;
        }

        if !name.to_ascii_lowercase().ends_with(".zip") {
            continue;
        }

        if !seen.insert(name.to_ascii_lowercase()) {
            return Err(format!("Duplicate package '{name}' in manifest."));
        }

        packages.push(PackageEntry {
            name: name.to_string(),
            signature_md5: signature.to_ascii_lowercase(),
            packed_size,
            unpacked_size,
        });

        if packages.len() > MAX_MANIFEST_PACKAGES {
            return Err("Package manifest exceeds maximum supported package count.".to_string());
        }
    }

    if !packages.iter().any(|p| p.name == "RobloxApp.zip") {
        return Err("Package manifest is missing core RobloxApp.zip.".to_string());
    }

    Ok(packages)
}
