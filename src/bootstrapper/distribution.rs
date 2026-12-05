//! Official Roblox distribution channel resolution, mirror probing, and manifest/package URLs.

use super::error::{BootstrapperError, ErrorKind};
use super::version::ClientVersionInfo;
use reqwest::Client;
use std::time::Duration;

pub const DEFAULT_CHANNEL: &str = "production";
pub const VERSION_STUDIO_SENTINEL: &str = "version-012732894899482c";

pub const DEFAULT_CDN_MIRRORS: &[&str] = &[
    "https://setup.rbxcdn.com",
    "https://setup-ak.rbxcdn.com",
    "https://setup-aws.rbxcdn.com",
    "https://roblox-setup.cachefly.net",
    "https://s3.amazonaws.com/setup.roblox.com",
];

/// Distribution endpoints used by the bootstrapper (overridable in offline unit tests).
#[derive(Clone, Debug)]
pub struct DistributionEndpoints {
    pub primary_version_base: String,
    pub fallback_version_base: String,
    pub mirrors: Vec<String>,
    pub allow_insecure_test_http: bool,
}

impl Default for DistributionEndpoints {
    fn default() -> Self {
        Self {
            primary_version_base: "https://clientsettingscdn.roblox.com".to_string(),
            fallback_version_base: "https://clientsettings.roblox.com".to_string(),
            mirrors: DEFAULT_CDN_MIRRORS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            allow_insecure_test_http: false,
        }
    }
}

/// Normalizes and validates a Roblox distribution channel name.
pub fn normalize_channel(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case(DEFAULT_CHANNEL)
        || trimmed.eq_ignore_ascii_case("live")
    {
        return Ok(DEFAULT_CHANNEL.to_string());
    }
    if trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(format!("Invalid Roblox distribution channel '{trimmed}'."));
    }
    Ok(trimmed.to_ascii_lowercase())
}

pub fn is_default_channel(channel: &str) -> bool {
    channel.trim().is_empty()
        || channel.eq_ignore_ascii_case(DEFAULT_CHANNEL)
        || channel.eq_ignore_ascii_case("live")
}

/// Validates that a URL is HTTPS unless explicit test HTTP loopback mode is active.
pub fn validate_endpoint_url(url: &str, allow_test_http: bool) -> Result<(), String> {
    let parsed = url::Url::parse(url).map_err(|_| format!("Invalid distribution URL '{url}'."))?;
    if parsed.scheme() == "https" {
        return Ok(());
    }
    if allow_test_http
        && parsed.scheme() == "http"
        && matches!(parsed.host_str(), Some("127.0.0.1" | "localhost"))
    {
        return Ok(());
    }
    Err(format!("Refusing non-HTTPS distribution URL '{url}'."))
}

/// Queries the current official `WindowsPlayer` version metadata from Roblox endpoints.
pub async fn fetch_client_version(
    client: &Client,
    endpoints: &DistributionEndpoints,
    channel: &str,
) -> Result<ClientVersionInfo, BootstrapperError> {
    let norm = normalize_channel(channel)
        .map_err(|error| BootstrapperError::new(ErrorKind::Compatibility, error))?;
    let path = if is_default_channel(&norm) {
        "/v2/client-version/WindowsPlayer".to_string()
    } else {
        format!("/v2/client-version/WindowsPlayer/channel/{norm}")
    };

    let mut errors = Vec::new();
    for base in [
        endpoints.primary_version_base.as_str(),
        endpoints.fallback_version_base.as_str(),
    ] {
        let url = format!("{}{}", base.trim_end_matches('/'), path);
        if let Err(err) = validate_endpoint_url(&url, endpoints.allow_insecure_test_http) {
            errors.push(BootstrapperError::new(ErrorKind::Compatibility, err));
            continue;
        }
        match client
            .get(&url)
            .timeout(Duration::from_secs(12))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                match resp.json::<ClientVersionInfo>().await {
                    Ok(info) => {
                        info.validate().map_err(|error| {
                            BootstrapperError::new(ErrorKind::Compatibility, error)
                        })?;
                        return Ok(info);
                    }
                    Err(err) if err.is_decode() => errors.push(BootstrapperError::new(
                        ErrorKind::Compatibility,
                        "Invalid version metadata JSON",
                    )),
                    Err(err) => errors.push(BootstrapperError::request(err)),
                }
            }
            Ok(resp) => {
                let status = resp.status();
                errors.push(
                    if status == reqwest::StatusCode::NOT_FOUND && !is_default_channel(&norm) {
                        BootstrapperError::new(
                            ErrorKind::Compatibility,
                            format!("Roblox WindowsPlayer channel '{norm}' is unavailable."),
                        )
                    } else {
                        BootstrapperError::http(status)
                    },
                );
            }
            Err(err) => {
                errors.push(BootstrapperError::request(err));
            }
        }
    }

    Err(errors
        .into_iter()
        .max_by_key(|error| error.kind)
        .expect("both version endpoints failed")
        .context("Unable to resolve current Roblox WindowsPlayer version"))
}

/// Races official Roblox setup CDN mirrors using the `/versionStudio` sentinel check.
pub async fn probe_best_mirror(
    client: &Client,
    endpoints: &DistributionEndpoints,
) -> Result<String, BootstrapperError> {
    if endpoints.mirrors.is_empty() {
        return Err(BootstrapperError::new(
            ErrorKind::Compatibility,
            "No Roblox setup CDN mirrors configured.",
        ));
    }

    let mut set = tokio::task::JoinSet::new();
    for (idx, mirror) in endpoints.mirrors.iter().enumerate() {
        let base = mirror.trim_end_matches('/').to_string();
        let probe_url = format!("{base}/versionStudio");
        if validate_endpoint_url(&probe_url, endpoints.allow_insecure_test_http).is_err() {
            continue;
        }
        let http = client.clone();
        let delay = if idx == 0 {
            Duration::from_millis(0)
        } else {
            Duration::from_millis(300)
        };
        set.spawn(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let resp = http
                .get(&probe_url)
                .timeout(Duration::from_secs(8))
                .send()
                .await
                .map_err(BootstrapperError::request)?;
            if !resp.status().is_success() {
                return Err(BootstrapperError::http(resp.status()));
            }
            let body = resp.text().await.map_err(BootstrapperError::request)?;
            if body.trim() != VERSION_STUDIO_SENTINEL {
                return Err(BootstrapperError::new(
                    ErrorKind::Unavailable,
                    "Unexpected versionStudio sentinel",
                ));
            }
            Ok::<String, BootstrapperError>(base)
        });
    }

    let mut errors = Vec::new();
    while let Some(res) = set.join_next().await {
        match res {
            Ok(Ok(mirror)) => {
                set.abort_all();
                return Ok(mirror);
            }
            Ok(Err(err)) => errors.push(err),
            Err(join_err) => errors.push(BootstrapperError::from(join_err.to_string())),
        }
    }

    Err(errors
        .into_iter()
        .max_by_key(|error| error.kind)
        .unwrap_or_else(|| {
            BootstrapperError::new(ErrorKind::Compatibility, "No valid CDN mirrors configured")
        })
        .context("No Roblox CDN mirrors responded"))
}

/// Builds primary and fallback HTTPS URLs for `rbxPkgManifest.txt` or a version package.
pub fn deployment_resource_urls(
    mirror: &str,
    version_guid: &str,
    suffix: &str,
    allow_test_http: bool,
) -> Result<Vec<String>, String> {
    let base = mirror.trim_end_matches('/');
    let candidates = [
        format!("{base}/channel/common/{version_guid}-{suffix}"),
        format!("{base}/{version_guid}-{suffix}"),
    ];
    for url in &candidates {
        validate_endpoint_url(url, allow_test_http)?;
    }
    Ok(candidates.into_iter().collect())
}

/// Fetches the `v0` `rbxPkgManifest.txt` for `version_guid` from the best available mirror.
pub async fn fetch_package_manifest_raw(
    client: &Client,
    mirror: &str,
    version_guid: &str,
    allow_test_http: bool,
) -> Result<String, BootstrapperError> {
    let urls =
        deployment_resource_urls(mirror, version_guid, "rbxPkgManifest.txt", allow_test_http)?;
    let mut errors = Vec::new();
    for url in urls {
        match client
            .get(&url)
            .timeout(Duration::from_secs(15))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => match resp.text().await {
                Ok(manifest) => return Ok(manifest),
                Err(error) => errors.push(BootstrapperError::request(error)),
            },
            Ok(resp) => errors.push(BootstrapperError::http(resp.status())),
            Err(err) => errors.push(BootstrapperError::request(err)),
        }
    }
    Err(errors
        .into_iter()
        .max_by_key(|error| error.kind)
        .expect("both manifest URLs failed")
        .context(format!(
            "Unable to download package manifest for {version_guid}"
        )))
}
