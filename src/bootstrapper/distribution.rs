//! Official Roblox distribution channel resolution, mirror probing, and manifest/package URLs.

use super::error::{BootstrapperError, ErrorKind};
use super::manifest::{PackageEntry, parse_manifest};
use super::version::ClientVersionInfo;
use futures_util::stream::{FuturesUnordered, StreamExt};
use reqwest::Client;
use std::time::Duration;

pub const DEFAULT_CHANNEL: &str = "production";
const MAX_MANIFEST_BYTES: usize = 64 * 1024;
const MANIFEST_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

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

/// Selects the first setup mirror serving a valid manifest for this Player deployment.
pub(crate) async fn resolve_package_manifest(
    client: &Client,
    endpoints: &DistributionEndpoints,
    version_guid: &str,
    mut on_rejection: impl FnMut(&BootstrapperError),
) -> Result<(String, Vec<PackageEntry>), BootstrapperError> {
    if endpoints.mirrors.is_empty() {
        return Err(BootstrapperError::new(
            ErrorKind::Compatibility,
            "No Roblox setup CDN mirrors configured.",
        ));
    }

    let mut probes = FuturesUnordered::new();
    for (idx, mirror) in endpoints.mirrors.iter().enumerate() {
        let base = mirror.trim_end_matches('/').to_string();
        probes.push(async move {
            if idx != 0 {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            fetch_package_manifest(
                client,
                &base,
                version_guid,
                endpoints.allow_insecure_test_http,
            )
            .await
            .map(|manifest| (base, manifest))
            .map_err(|error| error.context(format!("mirror {}", idx + 1)))
        });
    }

    let mut failures = Vec::new();
    while let Some(result) = probes.next().await {
        match result {
            Ok(resolved) => return Ok(resolved),
            Err(error) => {
                on_rejection(&error);
                failures.push(error);
            }
        }
    }

    Err(manifest_failures(
        &format!("No Roblox CDN mirror served a valid Player manifest for {version_guid}"),
        &failures,
    ))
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

async fn fetch_package_manifest(
    client: &Client,
    mirror: &str,
    version_guid: &str,
    allow_test_http: bool,
) -> Result<Vec<PackageEntry>, BootstrapperError> {
    let origin = url::Url::parse(mirror)
        .ok()
        .map(|url| url.origin().ascii_serialization())
        .unwrap_or_else(|| "invalid URL".into());
    let urls =
        deployment_resource_urls(mirror, version_guid, "rbxPkgManifest.txt", allow_test_http)
            .map_err(|_| {
                BootstrapperError::new(
                    ErrorKind::Compatibility,
                    format!("{origin} has an invalid manifest endpoint"),
                )
            })?;
    let mut failures = Vec::new();
    for (url, location) in urls.iter().zip(["/channel/common", "mirror root"]) {
        match read_package_manifest(client, url, &origin).await {
            Ok(packages) => return Ok(packages),
            Err(error) => failures.push(error.context(location)),
        }
    }
    Err(manifest_failures(&format!("GET {origin}"), &failures))
}

async fn read_package_manifest(
    client: &Client,
    url: &str,
    expected_origin: &str,
) -> Result<Vec<PackageEntry>, BootstrapperError> {
    let mut response = client
        .get(url)
        .timeout(MANIFEST_REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(|error| {
            let phase = if error.is_redirect() {
                "redirect failed"
            } else if error.is_timeout() {
                "timed out waiting for manifest response (15s budget)"
            } else if error.is_connect() {
                "connect failed"
            } else {
                "request failed"
            };
            BootstrapperError::request(error).context(phase)
        })?;
    let status = response.status();
    let redirected = response.url().as_str() != url;
    if response.url().origin().ascii_serialization() != expected_origin {
        return Err(BootstrapperError::new(
            ErrorKind::Compatibility,
            "Manifest redirected outside the configured mirror origin",
        ));
    }
    if status != reqwest::StatusCode::OK {
        let error = BootstrapperError::http(status);
        return Err(if redirected {
            error.context("after redirect")
        } else {
            error
        });
    }
    let invalid = |reason: &str| {
        BootstrapperError::new(
            ErrorKind::Integrity,
            format!("HTTP {status} (redirected={redirected}): {reason}"),
        )
    };
    if response
        .content_length()
        .is_some_and(|length| length > MAX_MANIFEST_BYTES as u64)
    {
        return Err(invalid("declared manifest size exceeds 64 KiB"));
    }

    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| {
        BootstrapperError::request(error).context(format!(
            "HTTP {status} (redirected={redirected}): reading manifest after {} bytes",
            bytes.len()
        ))
    })? {
        if chunk.len() > MAX_MANIFEST_BYTES - bytes.len() {
            return Err(invalid("manifest body exceeds 64 KiB"));
        }
        bytes.extend_from_slice(&chunk);
    }
    let body = std::str::from_utf8(&bytes).map_err(|_| invalid("manifest is not UTF-8"))?;
    parse_manifest(body).map_err(|_| {
        // Parser errors can quote response text. Keep it out of install diagnostics.
        invalid(&format!(
            "invalid v0 Player manifest ({} bytes)",
            bytes.len()
        ))
    })
}

fn manifest_failures(context: &str, failures: &[BootstrapperError]) -> BootstrapperError {
    let kind = failures.iter().map(|error| error.kind).max().unwrap();
    let reasons = failures
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" | ");
    BootstrapperError::new(kind, reasons).context(context)
}
