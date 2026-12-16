use std::collections::HashMap;

#[derive(Debug, Clone, thiserror::Error)]
pub enum StoreError {
    #[error("invalid credentials")]
    InvalidCredentials,
    #[error("password token expired")]
    PasswordTokenExpired,
    #[error("Apple store error: 2002 — {0}")]
    PasswordTokenRejected(String),
    #[error("sign-in required")]
    SignInRequired,
    #[error("Apple requires accepting the updated App Store terms")]
    TermsAcceptanceRequired,
    #[error("license not found")]
    LicenseNotFound,
    #[error("temporarily unavailable")]
    TemporarilyUnavailable,
    #[error("purchase couldn't be completed")]
    PurchaseFailed,
    #[error("license already exists")]
    LicenseAlreadyExists,
    #[error("device verification failed")]
    DeviceVerificationFailed,
    #[error("login rejected; password may be wrong or a 2FA code may be required")]
    AuthCodeRequired,
    #[error("account disabled")]
    AccountDisabled,
    #[error("rate limited (HTTP 429)")]
    RateLimited,
    #[error("{}", format_unknown_store_error(code, message))]
    Unknown { code: String, message: String },
}

fn format_unknown_store_error(code: &str, message: &str) -> String {
    match (code.is_empty(), message.is_empty()) {
        (false, false) => format!("Apple store error: {code} — {message}"),
        (false, true) => format!("Apple store error: {code}"),
        (true, false) => format!("Apple store error: {message}"),
        (true, true) => "Apple store error".to_string(),
    }
}

pub(crate) fn dialog_error_message(dict: &HashMap<String, plist::Value>) -> Option<String> {
    let dialog = dict.get("dialog")?.as_dictionary()?;
    let message = dialog
        .get("message")
        .and_then(|v| v.as_string())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            dict.get("customerMessage")
                .and_then(|v| v.as_string())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    let explanation = dialog
        .get("explanation")
        .and_then(|v| v.as_string())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match (message, explanation) {
        (Some(m), Some(e)) if m != e => Some(format!("{m}: {e}")),
        (Some(m), _) => Some(m.to_string()),
        (None, Some(e)) => Some(e.to_string()),
        (None, None) => None,
    }
}

impl StoreError {
    pub fn from_failure(failure_type: &str, customer_message: Option<&str>) -> Self {
        match failure_type {
            "-5000" => Self::InvalidCredentials,
            "2002" => Self::PasswordTokenRejected(
                customer_message
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Your password has changed.")
                    .to_string(),
            ),
            "2034" => Self::PasswordTokenExpired,
            "3038" => Self::TermsAcceptanceRequired,
            "2042" => Self::SignInRequired,
            "9610" => Self::LicenseNotFound,
            // TODO: substring matching on customerMessage is locale-dependent; find a more stable signal
            "2059" => {
                let msg = customer_message.unwrap_or("");
                if msg.contains("completed") || msg.contains("not available") {
                    Self::PurchaseFailed
                } else {
                    Self::TemporarilyUnavailable
                }
            }
            "5002" => Self::LicenseAlreadyExists,
            "1008" => Self::DeviceVerificationFailed,
            "" => {
                let msg = customer_message.unwrap_or("");
                if msg.contains("BadLogin") || msg.contains("MZFinance.BadLogin") {
                    Self::AuthCodeRequired
                } else if msg.contains("disabled") {
                    Self::AccountDisabled
                } else {
                    Self::Unknown {
                        code: String::new(),
                        message: msg.to_string(),
                    }
                }
            }
            code => Self::Unknown {
                code: code.to_string(),
                message: customer_message.unwrap_or("").to_string(),
            },
        }
    }

    pub fn is_retryable(&self) -> bool {
        matches!(self, Self::InvalidCredentials)
    }

    pub fn is_token_expired(&self) -> bool {
        matches!(
            self,
            Self::PasswordTokenExpired
                | Self::PasswordTokenRejected(_)
                | Self::SignInRequired
                | Self::DeviceVerificationFailed
        )
    }

    pub fn is_unrecoverable_auth(&self) -> bool {
        matches!(
            self,
            Self::InvalidCredentials
                | Self::AuthCodeRequired
                | Self::AccountDisabled
                | Self::TermsAcceptanceRequired
        )
    }

    pub fn from_plist_dict(dict: &HashMap<String, plist::Value>) -> Option<Self> {
        let customer_message = dict.get("customerMessage").and_then(|v| v.as_string());
        let detailed_message = dialog_error_message(dict).or_else(|| {
            customer_message
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });

        match dict.get("failureType") {
            Some(plist::Value::String(s)) => {
                Some(Self::from_failure(s, detailed_message.as_deref()))
            }
            Some(plist::Value::Integer(i)) => Some(Self::from_failure(
                &i.as_signed().map_or_else(String::new, |v| v.to_string()),
                detailed_message.as_deref(),
            )),
            _ => {
                // Apple's 2FA challenge (`MZFinance.BadLogin.Configurator_message`) and
                // disabled-account responses often omit `failureType` entirely.
                let msg = customer_message?;
                if msg.contains("BadLogin") || msg.contains("MZFinance.BadLogin") {
                    Some(Self::AuthCodeRequired)
                } else if msg.contains("disabled") {
                    Some(Self::AccountDisabled)
                } else {
                    None
                }
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error(transparent)]
    PlistDe(#[from] plist::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("missing header: {0}")]
    MissingHeader(String),
    #[error("unexpected response: {0}")]
    UnexpectedResponse(String),
    #[error("SAP: {0}")]
    Sap(String),
    #[error("ADI: {0}")]
    Adi(String),
    #[error(
        "Apple rejected the sign-in request because it carried no action signature (HTTP {status})."
    )]
    SapSignatureRequired { status: u16 },
    #[error(
        "Apple requested an unhandled or repeated Store AMD action (X-Apple-AMD-Action: {action})."
    )]
    DeviceProvisioningRequired { action: String },
    #[error("{0}")]
    ReauthFailed(String),
}

impl ClientError {
    pub fn is_token_expired(&self) -> bool {
        matches!(self, Self::Store(e) if e.is_token_expired())
    }

    pub fn is_unrecoverable_auth(&self) -> bool {
        matches!(self, Self::ReauthFailed(_))
            || matches!(self, Self::Store(e) if e.is_unrecoverable_auth())
    }

    pub fn is_license_not_found(&self) -> bool {
        matches!(self, Self::Store(StoreError::LicenseNotFound))
    }

    pub fn is_license_already_exists(&self) -> bool {
        matches!(self, Self::Store(StoreError::LicenseAlreadyExists))
    }

    pub fn is_terms_acceptance_required(&self) -> bool {
        matches!(self, Self::Store(StoreError::TermsAcceptanceRequired))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum IpaError {
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Zip(#[from] zip::result::ZipError),
    #[error("credential store error: {0}")]
    Credential(String),
    #[error("app not found: {0}")]
    AppNotFound(String),
    #[error("no MAC address available")]
    NoGuid,
    #[error("{0}")]
    Other(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_type_2002_triggers_reauth_and_preserves_message() {
        let mut dict = HashMap::new();
        dict.insert("failureType".into(), plist::Value::String("2002".into()));
        dict.insert(
            "customerMessage".into(),
            plist::Value::String("Your password has changed.".into()),
        );

        let err = StoreError::from_plist_dict(&dict).expect("2002 should parse");
        assert!(err.is_token_expired());
        assert_eq!(
            err.to_string(),
            "Apple store error: 2002 — Your password has changed."
        );
        assert!(ClientError::Store(err).is_token_expired());
    }

    #[test]
    fn empty_failure_type_includes_dialog_explanation_without_dangling_dash() {
        let mut dialog = plist::Dictionary::new();
        dialog.insert(
            "message".into(),
            plist::Value::String("App Not Available".into()),
        );
        dialog.insert(
            "explanation".into(),
            plist::Value::String(
                "This app is unavailable in the country or region you're in.".into(),
            ),
        );
        let mut dict = HashMap::new();
        dict.insert("failureType".into(), plist::Value::String(String::new()));
        dict.insert(
            "customerMessage".into(),
            plist::Value::String("App Not Available".into()),
        );
        dict.insert("dialog".into(), plist::Value::Dictionary(dialog));

        let err = StoreError::from_plist_dict(&dict).expect("empty failureType should parse");
        assert_eq!(
            err.to_string(),
            "Apple store error: App Not Available: This app is unavailable in the country or region you're in."
        );
    }
}
