use ipatool_core::error::{ClientError, IpaError, StoreError};

/// Mobile-friendly error surface exported across UniFFI to Swift.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum FfiError {
    /// Apple rejected the sign-in without a 2FA code (or requested 2FA verification).
    /// UI should prompt the user for their 6-digit verification code and retry `login`.
    #[error("Two-factor authentication code required")]
    AuthCodeRequired,

    #[error("Invalid Apple ID credentials: {message}")]
    InvalidCredentials { message: String },

    #[error("Not signed in to an Apple ID account")]
    NotAuthenticated,

    #[error("App license not owned yet: {message}")]
    LicenseRequired { message: String },

    #[error("Operation cancelled")]
    Cancelled,

    #[error("Network error: {message}")]
    Network { message: String },

    #[error("App Store error: {message}")]
    Store { message: String },

    #[error("File system error: {message}")]
    Io { message: String },

    #[error("{message}")]
    Internal { message: String },
}

impl From<StoreError> for FfiError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::AuthCodeRequired => Self::AuthCodeRequired,
            StoreError::InvalidCredentials => Self::InvalidCredentials {
                message: err.to_string(),
            },
            StoreError::LicenseNotFound => Self::LicenseRequired {
                message: err.to_string(),
            },
            StoreError::PasswordTokenExpired | StoreError::SignInRequired => Self::NotAuthenticated,
            other => Self::Store {
                message: other.to_string(),
            },
        }
    }
}

impl From<ClientError> for FfiError {
    fn from(err: ClientError) -> Self {
        match err {
            ClientError::Store(store_err) => Self::from(store_err),
            ClientError::Http(http_err) => Self::Network {
                message: http_err.to_string(),
            },
            other => Self::Internal {
                message: other.to_string(),
            },
        }
    }
}

impl From<IpaError> for FfiError {
    fn from(err: IpaError) -> Self {
        match err {
            IpaError::Client(c) => Self::from(c),
            IpaError::Io(io) => Self::Io {
                message: io.to_string(),
            },
            IpaError::Zip(z) => Self::Io {
                message: format!("IPA archive error: {z}"),
            },
            IpaError::Credential(msg) => Self::Internal {
                message: format!("Credential store error: {msg}"),
            },
            IpaError::AppNotFound(msg) => Self::Store {
                message: format!("App not found: {msg}"),
            },
            IpaError::NoGuid => Self::Internal {
                message: "Unable to initialize device identifier".into(),
            },
            IpaError::Other(msg) => Self::Internal { message: msg },
        }
    }
}

impl From<std::io::Error> for FfiError {
    fn from(err: std::io::Error) -> Self {
        Self::Io {
            message: err.to_string(),
        }
    }
}

impl From<reqwest::Error> for FfiError {
    fn from(err: reqwest::Error) -> Self {
        Self::Network {
            message: err.to_string(),
        }
    }
}
