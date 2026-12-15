use std::fmt;
use std::str::FromStr;
use std::sync::atomic::{Ordering, compiler_fence};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};

use crate::error::IpaError;
use crate::model::storefront::country_code_from_store_front;

#[derive(Clone, Serialize, Deserialize)]
pub struct Account {
    pub email: String,
    pub password_token: String,
    pub directory_services_id: String,
    pub name: String,
    pub store_front: String,
    pub pod: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Account")
            .field("email", &self.email)
            .field("password_token", &"[REDACTED]")
            .field("directory_services_id", &self.directory_services_id)
            .field("name", &self.name)
            .field("store_front", &self.store_front)
            .field("pod", &self.pod)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

impl Drop for Account {
    fn drop(&mut self) {
        zeroize_string(&mut self.password_token);
        if let Some(ref mut pw) = self.password {
            zeroize_string(pw);
        }
    }
}

fn zeroize_string(s: &mut String) {
    // SAFETY: Overwriting `0..capacity` with zero bytes and clearing the length
    // preserves UTF-8 and Vec allocation invariants while wiping heap contents.
    unsafe {
        let vec = s.as_mut_vec();
        let ptr = vec.as_mut_ptr();
        let cap = vec.capacity();
        for i in 0..cap {
            std::ptr::write_volatile(ptr.add(i), 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
    s.clear();
}

/// Validated account identifier (`[A-Za-z0-9_-]{1,64}`), safe for filesystem paths
/// and native credential store keys.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AccountId(String);

impl AccountId {
    pub fn new(raw: impl Into<String>) -> Result<Self, IpaError> {
        let s = raw.into();
        if s.is_empty() || s.len() > 64 {
            return Err(IpaError::Credential(format!(
                "invalid account id '{s}': length must be 1..=64"
            )));
        }
        if !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(IpaError::Credential(format!(
                "invalid account id '{s}': only ASCII letters, digits, '_' and '-' are allowed"
            )));
        }
        Ok(Self(s))
    }

    /// Derives the canonical [`AccountId`] from an [`Account`], preferring
    /// `directory_services_id` and falling back to a deterministic hash prefix of
    /// the lowercased email if DSID is empty in legacy records.
    pub fn from_account(account: &Account) -> Result<Self, IpaError> {
        let dsid = account.directory_services_id.trim();
        if !dsid.is_empty() {
            return Self::new(dsid);
        }
        let email = account.email.trim().to_ascii_lowercase();
        if email.is_empty() {
            return Err(IpaError::Credential(
                "cannot derive account id: both directory_services_id and email are empty".into(),
            ));
        }
        let digest = Sha256::digest(email.as_bytes());
        let mut hex = String::with_capacity(22);
        hex.push_str("email_");
        for b in &digest[..8] {
            use std::fmt::Write as _;
            let _ = write!(hex, "{b:02x}");
        }
        Self::new(hex)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for AccountId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for AccountId {
    type Err = IpaError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl Serialize for AccountId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for AccountId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}

/// Validated human-friendly profile alias:
/// - Automatically normalized to lowercase ASCII
/// - Length `1..=32`
/// - Starts with `[a-z0-9]`, followed by `[a-z0-9._-]`
/// - Must not contain `@`
/// - Must not consist solely of digits
/// - Must not be reserved words `all` or `default`
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProfileAlias(String);

impl ProfileAlias {
    pub fn new(raw: &str) -> Result<Self, IpaError> {
        let lower = raw.to_ascii_lowercase();
        if lower.is_empty() || lower.len() > 32 {
            return Err(IpaError::Credential(format!(
                "invalid alias '{raw}': length must be 1..=32 characters"
            )));
        }
        if lower.contains('@') {
            return Err(IpaError::Credential(format!(
                "invalid alias '{raw}': '@' is not allowed in aliases"
            )));
        }
        let bytes = lower.as_bytes();
        let first = bytes[0];
        if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
            return Err(IpaError::Credential(format!(
                "invalid alias '{raw}': must start with an ASCII letter or digit"
            )));
        }
        if !bytes[1..].iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        }) {
            return Err(IpaError::Credential(format!(
                "invalid alias '{raw}': only ASCII letters, digits, '.', '_', and '-' are allowed"
            )));
        }
        if bytes.iter().all(u8::is_ascii_digit) {
            return Err(IpaError::Credential(format!(
                "invalid alias '{raw}': alias cannot consist solely of digits (reserved for DSID)"
            )));
        }
        if matches!(lower.as_str(), "all" | "default") {
            return Err(IpaError::Credential(format!(
                "invalid alias '{raw}': '{lower}' is a reserved keyword"
            )));
        }
        Ok(Self(lower))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for ProfileAlias {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProfileAlias {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for ProfileAlias {
    type Err = IpaError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl Serialize for ProfileAlias {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ProfileAlias {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::new(&raw).map_err(serde::de::Error::custom)
    }
}

/// Non-sensitive account metadata persisted in `<data_dir>/accounts.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountMetadata {
    pub id: AccountId,
    #[serde(default)]
    pub alias: Option<String>,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub directory_services_id: String,
    #[serde(default)]
    pub store_front: String,
    #[serde(default)]
    pub pod: Option<String>,
    #[serde(default)]
    pub created_at_unix: i64,
    #[serde(default)]
    pub last_used_at_unix: i64,
}

impl AccountMetadata {
    pub fn country_code(&self) -> Option<&'static str> {
        country_code_from_store_front(&self.store_front)
    }

    pub fn to_summary(&self, active: bool, credential_store: impl Into<String>) -> AccountSummary {
        AccountSummary {
            id: self.id.clone(),
            alias: self.alias.clone(),
            email: self.email.clone(),
            directory_services_id: self.directory_services_id.clone(),
            name: self.name.clone(),
            store_front: self.store_front.clone(),
            country_code: self.country_code().map(str::to_string),
            pod: self.pod.clone(),
            active,
            credential_store: credential_store.into(),
        }
    }
}

/// Safe, secret-free DTO for CLI text and JSON output.
///
/// Retains `email`, `directory_services_id`, `name`, `store_front`, and `pod` field
/// names for backward compatibility with existing scripts while never exposing
/// `password` or `password_token`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSummary {
    pub id: AccountId,
    pub alias: Option<String>,
    pub email: String,
    pub directory_services_id: String,
    pub name: String,
    pub store_front: String,
    pub country_code: Option<String>,
    pub pod: Option<String>,
    pub active: bool,
    pub credential_store: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_account() -> Account {
        Account {
            email: "Alice@Example.com".to_string(),
            password_token: "super-secret-token-xyz".to_string(),
            directory_services_id: "123456789".to_string(),
            name: "Alice Smith".to_string(),
            store_front: "143441-1,29".to_string(),
            pod: Some("42".to_string()),
            password: Some("hunter2-password!".to_string()),
        }
    }

    #[test]
    fn account_debug_redacts_password_and_password_token() {
        let acc = sample_account();
        let dbg = format!("{acc:?}");
        let pretty_dbg = format!("{acc:#?}");

        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains("super-secret-token-xyz"));
        assert!(!dbg.contains("hunter2-password!"));
        assert!(!pretty_dbg.contains("super-secret-token-xyz"));
        assert!(!pretty_dbg.contains("hunter2-password!"));
        assert!(dbg.contains("Alice@Example.com"));
    }

    #[test]
    fn zeroize_string_wipes_allocated_bytes() {
        let mut secret = String::from("top-secret-password-buffer");
        let ptr = secret.as_ptr();
        let len = secret.len();
        zeroize_string(&mut secret);
        assert!(secret.is_empty());
        // The underlying allocation is still owned by `secret` (capacity preserved) and zeroed.
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        assert!(slice.iter().all(|&b| b == 0));
    }

    #[test]
    fn account_summary_json_never_contains_secrets() {
        let acc = sample_account();
        let id = AccountId::from_account(&acc).unwrap();
        let meta = AccountMetadata {
            id,
            alias: Some("us".to_string()),
            email: acc.email.clone(),
            name: acc.name.clone(),
            directory_services_id: acc.directory_services_id.clone(),
            store_front: acc.store_front.clone(),
            pod: acc.pod.clone(),
            created_at_unix: 1000,
            last_used_at_unix: 2000,
        };
        let summary = meta.to_summary(true, "native");
        let json = serde_json::to_string_pretty(&summary).unwrap();
        let val: serde_json::Value = serde_json::from_str(&json).unwrap();

        assert!(!json.contains("super-secret-token-xyz"));
        assert!(!json.contains("hunter2-password!"));
        assert!(val.get("password").is_none());
        assert!(val.get("password_token").is_none());
        assert_eq!(val["email"], "Alice@Example.com");
        assert_eq!(val["directory_services_id"], "123456789");
        assert_eq!(val["name"], "Alice Smith");
        assert_eq!(val["store_front"], "143441-1,29");
        assert_eq!(val["pod"], "42");
        assert_eq!(val["id"], "123456789");
        assert_eq!(val["alias"], "us");
        assert_eq!(val["country_code"], "US");
        assert_eq!(val["active"], true);
        assert_eq!(val["credential_store"], "native");
    }

    #[test]
    fn account_id_validates_ascii_and_blocks_path_traversal() {
        assert_eq!(AccountId::new("123456789").unwrap().as_str(), "123456789");
        assert_eq!(
            AccountId::new("email_a1b2c3d4-5").unwrap().as_str(),
            "email_a1b2c3d4-5"
        );
        assert!(AccountId::new("a".repeat(64)).is_ok());

        for bad in [
            "",
            &"a".repeat(65),
            "..",
            ".",
            "../etc/passwd",
            "foo/bar",
            r"foo\bar",
            "account:1",
            "user@example.com",
            "has space",
            "中文",
        ] {
            assert!(
                AccountId::new(bad).is_err(),
                "expected '{bad}' to be rejected"
            );
        }
    }

    #[test]
    fn account_id_from_account_prefers_dsid_and_falls_back_to_email_hash() {
        let acc = sample_account();
        assert_eq!(AccountId::from_account(&acc).unwrap().as_str(), "123456789");

        let mut legacy = sample_account();
        legacy.directory_services_id = "   ".to_string();
        let id1 = AccountId::from_account(&legacy).unwrap();
        assert!(id1.as_str().starts_with("email_"));
        assert_eq!(id1.as_str().len(), 22);

        legacy.email = "alice@example.com".to_string();
        let id2 = AccountId::from_account(&legacy).unwrap();
        assert_eq!(id1, id2, "email fallback hash must be case-insensitive");

        legacy.email = String::new();
        assert!(AccountId::from_account(&legacy).is_err());
    }

    #[test]
    fn profile_alias_normalizes_and_enforces_constraints() {
        assert_eq!(ProfileAlias::new("US").unwrap().as_str(), "us");
        assert_eq!(
            ProfileAlias::new("JP-Main_1.2").unwrap().as_str(),
            "jp-main_1.2"
        );
        assert_eq!(ProfileAlias::new("1us").unwrap().as_str(), "1us");
        assert_eq!(ProfileAlias::new("a").unwrap().as_str(), "a");
        assert!(ProfileAlias::new(&"a".repeat(32)).is_ok());

        for bad in [
            "",
            &"a".repeat(33),
            "12345",
            "0",
            "all",
            "ALL",
            "default",
            "DEFAULT",
            "user@us",
            "@us",
            "-us",
            "_us",
            ".us",
            "us/jp",
            "us jp",
            " us",
            "../x",
        ] {
            assert!(
                ProfileAlias::new(bad).is_err(),
                "expected alias '{bad}' to be rejected"
            );
        }
    }
}
