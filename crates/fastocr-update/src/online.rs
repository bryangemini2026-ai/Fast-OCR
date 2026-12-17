//! Opt-in online update helpers compiled ONLY when `--features online-update` is enabled.
use crate::UpdateError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnlineUpdateRequest {
    pub manifest_url: String,
}

/// Validate an HTTPS update manifest endpoint before any network client could ever be invoked.
pub fn validate_https_url(url: &str) -> Result<OnlineUpdateRequest, UpdateError> {
    let trimmed = url.trim();
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return Err(UpdateError::InvalidOnlineUrl(url.to_owned()));
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty()
        || trimmed.chars().any(char::is_whitespace)
        || trimmed.chars().any(char::is_control)
    {
        return Err(UpdateError::InvalidOnlineUrl(url.to_owned()));
    }
    Ok(OnlineUpdateRequest {
        manifest_url: trimmed.to_owned(),
    })
}

/// Online network transfer requires explicit deployment transport integration.
pub fn check_online_update(_request: &OnlineUpdateRequest) -> Result<(), UpdateError> {
    Err(UpdateError::OnlineTransferNotConfigured)
}
