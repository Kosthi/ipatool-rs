pub mod cookie_jar;
pub mod plist_xml;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use reqwest_cookie_store::CookieStoreMutex;

use crate::error::ClientError;
use crate::guid::MachineIdentity;
use crate::model::Account;

/// The bag routes sign-in by User-Agent. Since 2026-11 Apple's edge drops most
/// requests to the `MZFinance` action that older Configurator builds are sent
/// to, while this one is pointed at `auth.itunes.apple.com/auth/v1/native`.
const USER_AGENT: &str =
    "Configurator/2.21 (Macintosh; OS X 27.0.1; 26A434) AppleWebKit/0625.2.5.11.6";

/// Auth endpoints 302-redirect POSTs to account-specific pod hosts
/// (e.g. p14-buy.itunes.apple.com); auto-following would turn the POST into a
/// bodyless GET, so those redirects must surface to api::auth::login, which
/// re-sends the full request. Matched by path so it covers the bare host and
/// pod hosts alike, with or without a trailing slash.
fn is_auth_endpoint(url: &reqwest::Url) -> bool {
    let path = url.path().trim_end_matches('/');
    path.ends_with("/wa/authenticate") || path.starts_with(crate::api::bag::NATIVE_AUTH_PATH)
}

pub struct AppleClient {
    http: reqwest::Client,
    cookie_store: Arc<CookieStoreMutex>,
    machine: MachineIdentity,
    /// Where the SAP/ADI runtimes keep downloaded frameworks and the emulator;
    /// they are large and pinned by digest, so they are fetched once.
    cache_dir: PathBuf,
    /// Persistent directory holding this machine's Store ADI state (`device_id`
    /// and `vfs/adi.pb`).
    adi_state_dir: PathBuf,
    amd_finish_url: tokio::sync::Mutex<Option<url::Url>>,
    amd: tokio::sync::Mutex<Option<Arc<dyn crate::adi::AmdProvider>>>,
    has_custom_amd: bool,
    account: Option<Account>,
}

impl AppleClient {
    pub fn new(
        machine: MachineIdentity,
        cookie_path: Option<&Path>,
        cache_dir: impl Into<PathBuf>,
    ) -> Result<Self, ClientError> {
        let cookie_store = cookie_jar::new_cookie_store(cookie_path)?;
        let cache_dir = cache_dir.into();
        let adi_state_dir = match cookie_path.and_then(Path::parent) {
            Some(parent) => parent.join("adi"),
            None => cache_dir.join("adi-state"),
        };

        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .connect_timeout(std::time::Duration::from_secs(20))
            .tcp_keepalive(std::time::Duration::from_secs(15))
            .cookie_provider(cookie_store.clone())
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                let from_auth = attempt.previous().last().is_some_and(is_auth_endpoint);
                if from_auth {
                    attempt.stop()
                } else {
                    attempt.follow()
                }
            }))
            .build()?;

        Ok(Self {
            http,
            cookie_store,
            machine,
            cache_dir,
            adi_state_dir,
            amd_finish_url: tokio::sync::Mutex::new(None),
            amd: tokio::sync::Mutex::new(None),
            has_custom_amd: false,
            account: None,
        })
    }

    pub fn with_adi_state_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.adi_state_dir = dir.into();
        self
    }

    pub fn with_amd_provider(mut self, provider: Arc<dyn crate::adi::AmdProvider>) -> Self {
        self.amd = tokio::sync::Mutex::new(Some(provider));
        self.has_custom_amd = true;
        self
    }

    pub fn has_custom_amd(&self) -> bool {
        self.has_custom_amd
    }

    pub async fn set_amd_finish_url(&self, url: url::Url) {
        *self.amd_finish_url.lock().await = Some(url);
    }

    pub async fn amd_finish_url(&self) -> url::Url {
        if let Some(url) = self.amd_finish_url.lock().await.clone() {
            return url;
        }
        url::Url::parse(crate::adi::DEFAULT_FINISH_PROVISIONING_URL)
            .expect("valid default AMD finish URL")
    }

    pub async fn amd_provider(&self) -> Result<Arc<dyn crate::adi::AmdProvider>, ClientError> {
        let mut slot = self.amd.lock().await;
        if let Some(existing) = slot.as_ref() {
            return Ok(Arc::clone(existing));
        }
        let provider = crate::adi::new_default_provider(self, &self.adi_state_dir).await?;
        *slot = Some(Arc::clone(&provider));
        Ok(provider)
    }

    pub fn guid(&self) -> &str {
        &self.machine.guid
    }

    /// The bytes Apple's SAP handshake binds its session key to.
    pub fn hardware_id(&self) -> &[u8] {
        &self.machine.hardware_id
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    pub fn account(&self) -> Option<&Account> {
        self.account.as_ref()
    }

    pub fn set_account(&mut self, account: Account) {
        self.account = Some(account);
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub fn save_cookies(&self, path: &Path) -> Result<(), ClientError> {
        cookie_jar::save_cookie_store(&self.cookie_store, path)
    }

    /// A client with a fixed identity and a shared scratch cache.
    ///
    /// The cache is deliberately shared between tests: the live ones download
    /// tens of megabytes, and re-fetching per test would be slow and unkind to
    /// the servers involved.
    #[cfg(test)]
    pub(crate) fn for_tests() -> Self {
        Self::new(
            crate::guid::MachineIdentity {
                guid: "AABBCCDDEEFF".into(),
                hardware_id: vec![0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF],
            },
            None,
            std::env::temp_dir().join("ipatool-rs-test-cache"),
        )
        .expect("build test client")
    }
}

#[cfg(test)]
mod tests {
    use super::is_auth_endpoint;

    fn url(s: &str) -> reqwest::Url {
        reqwest::Url::parse(s).unwrap()
    }

    #[test]
    fn auth_endpoint_matches_with_and_without_trailing_slash() {
        assert!(is_auth_endpoint(&url(
            "https://buy.itunes.apple.com/WebObjects/MZFinance.woa/wa/authenticate"
        )));
        assert!(is_auth_endpoint(&url(
            "https://buy.itunes.apple.com/WebObjects/MZFinance.woa/wa/authenticate/"
        )));
    }

    #[test]
    fn auth_endpoint_matches_pod_hosts() {
        assert!(is_auth_endpoint(&url(
            "https://p14-buy.itunes.apple.com/WebObjects/MZFinance.woa/wa/authenticate/"
        )));
    }

    #[test]
    fn auth_endpoint_matches_native_endpoint() {
        assert!(is_auth_endpoint(&url(
            "https://auth.itunes.apple.com/auth/v1/native"
        )));
        assert!(is_auth_endpoint(&url(
            "https://auth.itunes.apple.com/auth/v1/native/fast/"
        )));
    }

    #[test]
    fn non_auth_endpoints_do_not_match() {
        assert!(!is_auth_endpoint(&url(
            "https://p14-buy.itunes.apple.com/WebObjects/MZFinance.woa/wa/volumeStoreDownloadProduct?guid=X"
        )));
        assert!(!is_auth_endpoint(&url(
            "https://init.itunes.apple.com/bag.xml?ix=5"
        )));
    }
}
