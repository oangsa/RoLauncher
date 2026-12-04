//! Validate and normalize a deliberately small set of local Roblox FastFlag overrides.
//! No filesystem, process, account, or GPUI dependencies.
//
// Catalog: Roblox's published local FastFlag allowlist (2025-09-29).
// This is a supported subset for the editor, not a live Roblox compatibility check.

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;

pub const MAX_JSON_BYTES: usize = 32 * 1024;
pub const DEFAULT_JSON: &str = "{}";
pub const LOW_GRAPHICS_EXAMPLE: &str = r#"{
  "DFFlagTextureQualityOverrideEnabled": "True",
  "DFIntTextureQualityOverride": "1",
  "FIntDebugForceMSAASamples": "1"
}"#;

const TEXTURE_ENABLED: &str = "DFFlagTextureQualityOverrideEnabled";
const TEXTURE_LEVEL: &str = "DFIntTextureQualityOverride";
const MSAA: &str = "FIntDebugForceMSAASamples";
const RENDERERS: [&str; 3] = [
    "FFlagDebugGraphicsPreferD3D11",
    "FFlagDebugGraphicsPreferVulkan",
    "FFlagDebugGraphicsPreferOpenGL",
];

struct RawFlags(BTreeMap<String, Value>);

impl<'de> Deserialize<'de> for RawFlags {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FlagsVisitor;
        impl<'de> Visitor<'de> for FlagsVisitor {
            type Value = RawFlags;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object of FastFlag names and scalar values")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<RawFlags, A::Error> {
                let mut flags = BTreeMap::new();
                while let Some((name, value)) = map.next_entry::<String, Value>()? {
                    if flags.insert(name, value).is_some() {
                        return Err(de::Error::custom("Duplicate FastFlag name"));
                    }
                }
                Ok(RawFlags(flags))
            }
        }
        deserializer.deserialize_map(FlagsVisitor)
    }
}

fn normalize_bool(value: &Value) -> Option<String> {
    let parsed = match value {
        Value::Bool(value) => *value,
        Value::String(value) if value.eq_ignore_ascii_case("true") => true,
        Value::String(value) if value.eq_ignore_ascii_case("false") => false,
        _ => return None,
    };
    Some(if parsed { "True" } else { "False" }.into())
}

fn normalize_integer(value: &Value, allowed: &[i64]) -> Option<String> {
    let parsed = match value {
        Value::Number(value) => value.as_i64()?,
        Value::String(value) => value.parse::<i64>().ok()?,
        _ => return None,
    };
    allowed.contains(&parsed).then(|| parsed.to_string())
}

/// Validate an entire draft without changing any external state.
/// Accept JSON booleans/integers or their string forms and emit string values.
/// Reject unknown flags rather than silently dropping user input.
pub fn normalize_json(input: &str) -> Result<String, String> {
    if input.len() > MAX_JSON_BYTES {
        return Err("FastFlag JSON exceeds 32 KiB.".into());
    }
    let RawFlags(raw) = serde_json::from_str(input).map_err(|error| {
        format!("Invalid FastFlag JSON at line {}, column {}.", error.line(), error.column())
    })?;
    let mut flags = BTreeMap::new();
    for (name, value) in raw {
        let normalized = match name.as_str() {
            TEXTURE_ENABLED | "DFFlagDisableDPIScale" => normalize_bool(&value),
            TEXTURE_LEVEL => normalize_integer(&value, &[0, 1, 2, 3]),
            MSAA => normalize_integer(&value, &[1, 2, 4]),
            renderer if RENDERERS.contains(&renderer) => normalize_bool(&value),
            _ => return Err("A FastFlag name is outside RoLauncher's basic catalog.".into()),
        }
        .ok_or_else(|| format!("Invalid value for {name}."))?;
        flags.insert(name, normalized);
    }
    let texture_enabled = flags.get(TEXTURE_ENABLED).is_some_and(|v| v == "True");
    if texture_enabled != flags.contains_key(TEXTURE_LEVEL) {
        return Err("Texture quality requires both its enabled flag set to True and a level; remove both to use defaults.".into());
    }
    if RENDERERS.iter().filter(|name| flags.get(**name).is_some_and(|v| v == "True")).count() > 1 {
        return Err("Choose at most one rendering backend.".into());
    }
    serde_json::to_string_pretty(&flags).map_err(|_| "Could not encode FastFlags.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_example_are_valid() {
        assert_eq!(normalize_json(DEFAULT_JSON).unwrap(), "{}");
        assert!(normalize_json(LOW_GRAPHICS_EXAMPLE).is_ok());
    }

    #[test]
    fn normalizes_scalar_types_and_is_idempotent() {
        let normalized = normalize_json(r#"{"DFFlagDisableDPIScale":true,"FIntDebugForceMSAASamples":4}"#).unwrap();
        let flags: BTreeMap<String, String> = serde_json::from_str(&normalized).unwrap();
        assert_eq!(flags["DFFlagDisableDPIScale"], "True");
        assert_eq!(flags[MSAA], "4");
        assert_eq!(normalize_json(&normalized).unwrap(), normalized);
    }

    #[test]
    fn rejects_unknown_duplicate_and_non_scalar_values() {
        for input in [
            r#"{"unknown":true}"#,
            r#"{"DFFlagDisableDPIScale":true,"DFFlagDisableDPIScale":false}"#,
            r#"{"DFFlagDisableDPIScale":null}"#,
            r#"{"FIntDebugForceMSAASamples":3}"#,
            r#"{"FIntDebugForceMSAASamples":1.5}"#,
            r#"{"FIntDebugForceMSAASamples":[]}"#,
            "[]",
            "{} trailing",
        ] {
            assert!(normalize_json(input).is_err(), "{input}");
        }
        assert!(normalize_json(&" ".repeat(MAX_JSON_BYTES + 1)).is_err());
    }

    #[test]
    fn rejects_conflicting_renderers_and_incomplete_texture_overrides() {
        for input in [
            r#"{"FFlagDebugGraphicsPreferD3D11":true,"FFlagDebugGraphicsPreferVulkan":"True"}"#,
            r#"{"DFFlagTextureQualityOverrideEnabled":true}"#,
            r#"{"DFIntTextureQualityOverride":1}"#,
            r#"{"DFFlagTextureQualityOverrideEnabled":false,"DFIntTextureQualityOverride":1}"#,
        ] {
            assert!(normalize_json(input).is_err(), "{input}");
        }
        assert!(normalize_json(r#"{"FFlagDebugGraphicsPreferD3D11":false,"FFlagDebugGraphicsPreferVulkan":true}"#).is_ok());
    }
}
