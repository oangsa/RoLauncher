//! Failure categories preserved from installation through launch preparation.

use reqwest::StatusCode;
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum ErrorKind {
    // Fallbacks prefer the most specific or restrictive error if all attempts fail.
    Unavailable,
    Network,
    Timeout,
    RateLimited,
    Contention,
    #[cfg(windows)]
    ManualUpdate,
    Compatibility,
    Configuration,
    Integrity,
    Cancelled,
}

#[derive(Debug)]
pub struct BootstrapperError {
    pub(crate) kind: ErrorKind,
    message: String,
}

impl BootstrapperError {
    pub(crate) fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub(crate) fn cancelled() -> Self {
        Self::new(ErrorKind::Cancelled, "Operation cancelled.")
    }

    pub(crate) fn request(error: reqwest::Error) -> Self {
        let kind = if error.is_timeout() {
            ErrorKind::Timeout
        } else if error.is_builder() || error.is_redirect() {
            ErrorKind::Compatibility
        } else {
            ErrorKind::Network
        };
        Self::new(kind, error.without_url().to_string())
    }

    pub(crate) fn http(status: StatusCode) -> Self {
        let kind = match status {
            StatusCode::TOO_MANY_REQUESTS => ErrorKind::RateLimited,
            StatusCode::REQUEST_TIMEOUT | StatusCode::GATEWAY_TIMEOUT => ErrorKind::Timeout,
            StatusCode::NOT_FOUND => ErrorKind::Unavailable,
            status if status.is_server_error() => ErrorKind::Unavailable,
            _ => ErrorKind::Compatibility,
        };
        Self::new(kind, format!("HTTP {status}"))
    }

    pub(crate) fn context(mut self, context: impl fmt::Display) -> Self {
        self.message = format!("{context}: {}", self.message);
        self
    }
}

impl fmt::Display for BootstrapperError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BootstrapperError {}

impl From<String> for BootstrapperError {
    fn from(message: String) -> Self {
        Self::new(ErrorKind::Configuration, message)
    }
}

impl From<BootstrapperError> for String {
    fn from(error: BootstrapperError) -> Self {
        error.message
    }
}
