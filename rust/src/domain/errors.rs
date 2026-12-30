//! The errors a user can see. Messages never contain private addresses.

use std::fmt;

/// Why an operation stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    InvalidLink,
    NotFound,
    VerificationRequired,
    AccessRequired,
    DrmProtected,
    FormatUnavailable,
    Network,
    Storage,
    Cancelled,
    Engine,
    SiteBlocked,
    ProtectionUnavailable,
}

impl ErrorCode {
    /// Short heading shown above the explanation.
    pub fn title(self) -> &'static str {
        match self {
            Self::InvalidLink => "Invalid link",
            Self::NotFound => "Video not found",
            Self::VerificationRequired => "Source verification required",
            Self::AccessRequired => "Access required",
            Self::DrmProtected => "Protected video",
            Self::FormatUnavailable => "Quality unavailable",
            Self::Network => "Connection failed",
            Self::Storage => "Could not save file",
            Self::SiteBlocked => "Known malicious site blocked",
            Self::ProtectionUnavailable => "Site protection unavailable",
            Self::Engine | Self::Cancelled => "Download failed",
        }
    }
}

/// An error with a message that is safe to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppError {
    pub code: ErrorCode,
    pub message: String,
}

pub type Result<T> = std::result::Result<T, AppError>;

impl AppError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    pub fn cancelled() -> Self {
        Self::new(ErrorCode::Cancelled, "The download was cancelled.")
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for AppError {}
