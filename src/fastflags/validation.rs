//! Allowlist-aware FastFlag JSON parsing, normalization, and cross-flag validation.

use super::catalog::{
    CatalogEntry, FlagValueType, has_valid_fastflag_syntax, lookup_case_insensitive, lookup_flag,
};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::fmt;

/// Maximum accepted FastFlag JSON payload size (32 KiB).
pub const MAX_JSON_BYTES: usize = 32 * 1024;
/// Maximum number of FastFlag entries accepted in one payload.
pub const MAX_FLAGS: usize = 256;

/// Machine-readable classification for FastFlag validation issues.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValidationCode {
    OversizedInput,
    JsonSyntax,
    NotJsonObject,
    DuplicateKey,
    TooManyFlags,
    InvalidFlagSyntax,
    UnsupportedNotAllowlisted,
    CaseMismatch,
    InvalidValueType,
    OutOfRangeValue,
    MissingCompanionFlag,
    ConflictingFlags,
}

/// Structured validation error returned to callers and the UI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationIssue {
    pub code: ValidationCode,
    pub flag: Option<String>,
    pub message: String,
}

impl ValidationIssue {
    pub fn new(
        code: ValidationCode,
        flag: Option<impl Into<String>>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code,
            flag: flag.map(Into::into),
            message: message.into(),
        }
    }
}

/// Result of inspecting an imported or pasted FastFlag JSON payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportInspection {
    pub supported: BTreeMap<String, String>,
    pub unsupported: BTreeMap<String, String>,
    pub issues: Vec<ValidationIssue>,
    pub warnings: Vec<String>,
}

impl ImportInspection {
    pub fn is_strictly_valid(&self) -> bool {
        self.issues.is_empty() && self.unsupported.is_empty()
    }
}

struct RawFlagObject {
    entries: Vec<(String, Value)>,
    duplicates: Vec<String>,
}

impl<'de> Deserialize<'de> for RawFlagObject {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FlagsVisitor;
        impl<'de> Visitor<'de> for FlagsVisitor {
            type Value = RawFlagObject;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object mapping FastFlag names to scalar values")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<RawFlagObject, A::Error> {
                let mut entries = Vec::new();
                let mut seen = HashSet::new();
                let mut duplicates = Vec::new();
                while let Some((name, value)) = map.next_entry::<String, Value>()? {
                    if entries.len() >= MAX_FLAGS {
                        return Err(de::Error::custom(format!(
                            "FastFlag JSON exceeds {MAX_FLAGS} entries"
                        )));
                    }
                    if !seen.insert(name.clone()) && !duplicates.contains(&name) {
                        duplicates.push(name.clone());
                    }
                    entries.push((name, value));
                }
                Ok(RawFlagObject {
                    entries,
                    duplicates,
                })
            }
        }
        deserializer.deserialize_map(FlagsVisitor)
    }
}

/// Normalizes a boolean JSON scalar or string into `"True"` or `"False"`.
pub fn normalize_bool_value(value: &Value) -> Option<String> {
    let parsed = match value {
        Value::Bool(b) => *b,
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.eq_ignore_ascii_case("true") {
                true
            } else if trimmed.eq_ignore_ascii_case("false") {
                false
            } else {
                return None;
            }
        }
        _ => return None,
    };
    Some(if parsed { "True" } else { "False" }.to_string())
}

/// Parses an integer JSON scalar or string without accepting floats or booleans.
pub fn parse_integer_value(value: &Value) -> Option<i64> {
    match value {
        Value::Number(num) => num.as_i64(),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn scalar_preview(value: &Value) -> Option<String> {
    match value {
        Value::Bool(b) => Some(if *b { "True" } else { "False" }.to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

fn normalize_catalog_value(entry: &CatalogEntry, value: &Value) -> Result<String, ValidationIssue> {
    match entry.value_type {
        FlagValueType::Bool => normalize_bool_value(value).ok_or_else(|| {
            ValidationIssue::new(
                ValidationCode::InvalidValueType,
                Some(entry.name),
                format!("{} must be a boolean (True or False).", entry.name),
            )
        }),
        FlagValueType::Int { min, max, allowed } => {
            let parsed = parse_integer_value(value).ok_or_else(|| {
                ValidationIssue::new(
                    ValidationCode::InvalidValueType,
                    Some(entry.name),
                    format!("{} must be an integer.", entry.name),
                )
            })?;
            if let Some(allowed_list) = allowed
                && !allowed_list.contains(&parsed)
            {
                let choices = allowed_list
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(ValidationIssue::new(
                    ValidationCode::OutOfRangeValue,
                    Some(entry.name),
                    format!("{} must be one of: {choices}.", entry.name),
                ));
            }
            if parsed < min || parsed > max {
                return Err(ValidationIssue::new(
                    ValidationCode::OutOfRangeValue,
                    Some(entry.name),
                    format!("{} must be between {min} and {max}.", entry.name),
                ));
            }
            Ok(parsed.to_string())
        }
    }
}

/// Validates cross-flag companion dependencies, mutual exclusions, and advisory warnings.
pub fn validate_cross_flag_rules(
    flags: &BTreeMap<String, String>,
) -> (Vec<ValidationIssue>, Vec<String>) {
    let mut issues = Vec::new();
    let mut warnings = Vec::new();

    let tex_enabled = flags
        .get("DFFlagTextureQualityOverrideEnabled")
        .map(String::as_str);
    let tex_level = flags.get("DFIntTextureQualityOverride");
    match (tex_enabled, tex_level) {
        (Some("True"), None) => issues.push(ValidationIssue::new(
            ValidationCode::MissingCompanionFlag,
            Some("DFIntTextureQualityOverride"),
            "Texture quality override is enabled; choose a texture quality level (0-3) or disable the override.",
        )),
        (Some("False") | None, Some(_)) => issues.push(ValidationIssue::new(
            ValidationCode::MissingCompanionFlag,
            Some("DFFlagTextureQualityOverrideEnabled"),
            "DFIntTextureQualityOverride requires DFFlagTextureQualityOverrideEnabled set to True.",
        )),
        _ => {}
    }

    let enabled_renderers: Vec<&str> = [
        "FFlagDebugGraphicsPreferD3D11",
        "FFlagDebugGraphicsPreferVulkan",
        "FFlagDebugGraphicsPreferOpenGL",
    ]
    .into_iter()
    .filter(|name| flags.get(*name).is_some_and(|v| v == "True"))
    .collect();
    if enabled_renderers.len() > 1 {
        issues.push(ValidationIssue::new(
            ValidationCode::ConflictingFlags,
            Some(enabled_renderers[0]),
            format!(
                "Choose at most one rendering backend ({}).",
                enabled_renderers.join(", ")
            ),
        ));
    }

    if let (Some(min_s), Some(max_s)) = (
        flags.get("FIntFRMMinGrassDistance"),
        flags.get("FIntFRMMaxGrassDistance"),
    ) && let (Ok(min_v), Ok(max_v)) = (min_s.parse::<i64>(), max_s.parse::<i64>())
        && min_v > max_v
    {
        issues.push(ValidationIssue::new(
            ValidationCode::ConflictingFlags,
            Some("FIntFRMMinGrassDistance"),
            "Minimum grass distance cannot exceed maximum grass distance.",
        ));
    }

    if flags
        .get("FFlagHandleAltEnterFullscreenManually")
        .is_some_and(|v| v == "False")
        && (flags
            .get("FFlagDebugGraphicsPreferVulkan")
            .is_some_and(|v| v == "True")
            || flags
                .get("FFlagDebugGraphicsPreferOpenGL")
                .is_some_and(|v| v == "True"))
    {
        warnings.push(
            "Direct3D exclusive fullscreen (Alt+Enter) only applies under Direct3D 11, not Vulkan or OpenGL."
                .to_string(),
        );
    }

    if flags.contains_key("DFFlagTextureQualityOverrideEnabled")
        || flags.contains_key("DFIntTextureQualityOverride")
    {
        warnings.push(
            "Texture quality override flags were removed from Roblox Player 0.749 and have no effect."
                .to_string(),
        );
    }
    if flags
        .get("FFlagDebugGraphicsPreferOpenGL")
        .is_some_and(|v| v == "True")
    {
        warnings.push(
            "FFlagDebugGraphicsPreferOpenGL is ignored on Windows Roblox Player 0.749 and falls back to Direct3D 11."
                .to_string(),
        );
    }

    let lod_keys = [
        "DFIntCSGLevelOfDetailSwitchingDistance",
        "DFIntCSGLevelOfDetailSwitchingDistanceL12",
        "DFIntCSGLevelOfDetailSwitchingDistanceL23",
        "DFIntCSGLevelOfDetailSwitchingDistanceL34",
    ];
    let lod_values: Vec<i64> = lod_keys
        .iter()
        .filter_map(|k| flags.get(*k).and_then(|v| v.parse::<i64>().ok()))
        .collect();
    if lod_values.windows(2).any(|w| w[0] > w[1]) {
        warnings.push(
            "CSG mesh LOD switching distances normally increase from L0 to L34 (L0 <= L12 <= L23 <= L34)."
                .to_string(),
        );
    }

    (issues, warnings)
}

/// Inspects raw JSON input, separating valid allowlisted flags from unsupported ones without discarding data.
pub fn inspect_import_json(input: &str) -> Result<ImportInspection, Vec<ValidationIssue>> {
    if input.len() > MAX_JSON_BYTES {
        return Err(vec![ValidationIssue::new(
            ValidationCode::OversizedInput,
            None::<String>,
            "FastFlag JSON exceeds 32 KiB.",
        )]);
    }
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Ok(ImportInspection {
            supported: BTreeMap::new(),
            unsupported: BTreeMap::new(),
            issues: Vec::new(),
            warnings: Vec::new(),
        });
    }
    let root_value: Value = serde_json::from_str(trimmed).map_err(|err| {
        vec![ValidationIssue::new(
            ValidationCode::JsonSyntax,
            None::<String>,
            format!(
                "Invalid JSON at line {}, column {}.",
                err.line(),
                err.column()
            ),
        )]
    })?;
    if !root_value.is_object() {
        return Err(vec![ValidationIssue::new(
            ValidationCode::NotJsonObject,
            None::<String>,
            "FastFlag JSON must be a JSON object mapping flag names to values.",
        )]);
    }
    let raw: RawFlagObject = serde_json::from_str(trimmed).map_err(|err| {
        vec![ValidationIssue::new(
            ValidationCode::TooManyFlags,
            None::<String>,
            err.to_string(),
        )]
    })?;
    if !raw.duplicates.is_empty() {
        return Err(raw
            .duplicates
            .into_iter()
            .map(|dup| {
                ValidationIssue::new(
                    ValidationCode::DuplicateKey,
                    Some(dup.clone()),
                    format!("Duplicate FastFlag key '{dup}'."),
                )
            })
            .collect());
    }

    let mut supported = BTreeMap::new();
    let mut unsupported = BTreeMap::new();
    let mut issues = Vec::new();

    for (name, value) in raw.entries {
        if let Some(entry) = lookup_flag(&name) {
            match normalize_catalog_value(entry, &value) {
                Ok(normalized) => {
                    supported.insert(entry.name.to_string(), normalized);
                }
                Err(issue) => issues.push(issue),
            }
        } else if let Some(canonical) = lookup_case_insensitive(&name) {
            if let Some(preview) = scalar_preview(&value) {
                unsupported.insert(name.clone(), preview);
            }
            issues.push(ValidationIssue::new(
                ValidationCode::CaseMismatch,
                Some(name.clone()),
                format!(
                    "'{name}' does not match exact allowlist casing; use '{}'.",
                    canonical.name
                ),
            ));
        } else {
            if let Some(preview) = scalar_preview(&value) {
                unsupported.insert(name.clone(), preview);
            }
            if !has_valid_fastflag_syntax(&name) {
                issues.push(ValidationIssue::new(
                    ValidationCode::InvalidFlagSyntax,
                    Some(name.clone()),
                    format!("'{name}' does not match FastFlag naming syntax."),
                ));
            } else {
                issues.push(ValidationIssue::new(
                    ValidationCode::UnsupportedNotAllowlisted,
                    Some(name.clone()),
                    format!(
                        "'{name}' is not on Roblox's local Player FastFlag allowlist and would be ignored."
                    ),
                ));
            }
        }
    }

    let (cross_issues, warnings) = validate_cross_flag_rules(&supported);
    issues.extend(cross_issues);

    Ok(ImportInspection {
        supported,
        unsupported,
        issues,
        warnings,
    })
}

/// Normalized flags plus non-fatal advisory warnings.
pub type ValidatedFastFlags = (BTreeMap<String, String>, Vec<String>);

/// Validates and normalizes an in-memory string map strictly against the allowlist.
pub fn validate_flags_strict(
    raw: &BTreeMap<String, String>,
) -> Result<ValidatedFastFlags, Vec<ValidationIssue>> {
    if raw.len() > MAX_FLAGS {
        return Err(vec![ValidationIssue::new(
            ValidationCode::TooManyFlags,
            None::<String>,
            format!("At most {MAX_FLAGS} FastFlags are allowed."),
        )]);
    }
    let mut normalized = BTreeMap::new();
    let mut issues = Vec::new();
    for (name, raw_val) in raw {
        if let Some(entry) = lookup_flag(name) {
            let val = Value::String(raw_val.clone());
            match normalize_catalog_value(entry, &val) {
                Ok(ok_val) => {
                    normalized.insert(entry.name.to_string(), ok_val);
                }
                Err(issue) => issues.push(issue),
            }
        } else if let Some(canonical) = lookup_case_insensitive(name) {
            issues.push(ValidationIssue::new(
                ValidationCode::CaseMismatch,
                Some(name.clone()),
                format!(
                    "'{name}' does not match exact allowlist casing; use '{}'.",
                    canonical.name
                ),
            ));
        } else {
            let code = if has_valid_fastflag_syntax(name) {
                ValidationCode::UnsupportedNotAllowlisted
            } else {
                ValidationCode::InvalidFlagSyntax
            };
            issues.push(ValidationIssue::new(
                code,
                Some(name.clone()),
                format!("'{name}' is not on Roblox's local Player FastFlag allowlist."),
            ));
        }
    }
    let (cross_issues, warnings) = validate_cross_flag_rules(&normalized);
    issues.extend(cross_issues);
    if issues.is_empty() {
        Ok((normalized, warnings))
    } else {
        Err(issues)
    }
}

/// Strictly validates a raw JSON string for active saving/synchronization.
pub fn validate_json_strict(input: &str) -> Result<ValidatedFastFlags, Vec<ValidationIssue>> {
    let inspection = inspect_import_json(input)?;
    if inspection.is_strictly_valid() {
        Ok((inspection.supported, inspection.warnings))
    } else {
        Err(inspection.issues)
    }
}

/// Formats normalized FastFlags deterministically as pretty JSON.
pub fn format_flags_json(flags: &BTreeMap<String, String>) -> String {
    if flags.is_empty() {
        "{}".to_string()
    } else {
        serde_json::to_string_pretty(flags).unwrap_or_else(|_| "{}".to_string())
    }
}
