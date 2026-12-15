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

/// Shared lazy Store ADI (`AmdProvider`) and provisioning finish URL state
/// shared across multiple account-isolated [`AppleClient`] instances on the
/// same machine.
#[derive(Clone, Default)]
pub struct SharedAmdState {
    amd_finish_url: Arc<tokio::sync::Mutex<Option<url::Url>>>,
    amd: Arc<tokio::sync::Mutex<Option<Arc<dyn crate::adi::AmdProvider>>>>,
}

impl std::fmt::Debug for SharedAmdState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedAmdState").finish_non_exhaustive()
    }
}

impl SharedAmdState {
    pub fn new() -> Self {
        Self::default()
    }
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
    amd_state: SharedAmdState,
    has_custom_amd: bool,
    account: Option<Account>,
}

impl std::fmt::Debug for AppleClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppleClient")
            .field("guid", &self.machine.guid)
            .field("cache_dir", &self.cache_dir)
            .field("adi_state_dir", &self.adi_state_dir)
            .field("has_custom_amd", &self.has_custom_amd)
            .field("account", &self.account)
            .finish_non_exhaustive()
    }
}

impl AppleClient {
    pub fn new(
        machine: MachineIdentity,
        cookie_path: Option<&Path>,
        cache_dir: impl Into<PathBuf>,
    ) -> Result<Self, ClientError> {
        let cookie_store = cookie_jar::new_cookie_store(cookie_path)?;
        let cache_dir = cache_dir.into();
        let adi_state_dir = cache_dir.join("adi-state");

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
            amd_state: SharedAmdState::new(),
            has_custom_amd: false,
            account: None,
        })
    }

    pub fn with_adi_state_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.adi_state_dir = dir.into();
        self
    }

    pub fn shared_amd_state(&self) -> SharedAmdState {
        self.amd_state.clone()
    }

    /// Shares lazy Store ADI state (`AmdProvider` and `amd_finish_url`) across
    /// account-isolated client sessions on the same machine.
    ///
    /// Deliberately keeps `has_custom_amd == false` so [`crate::adi::is_store_amd_url`]
    /// continues enforcing real Apple Store HTTPS origin checks.
    pub fn with_shared_amd_state(mut self, state: SharedAmdState) -> Self {
        self.amd_state = state;
        self.has_custom_amd = false;
        self
    }

    pub fn with_amd_provider(mut self, provider: Arc<dyn crate::adi::AmdProvider>) -> Self {
        self.amd_state.amd = Arc::new(tokio::sync::Mutex::new(Some(provider)));
        self.has_custom_amd = true;
        self
    }

    pub fn has_custom_amd(&self) -> bool {
        self.has_custom_amd
    }

    pub async fn set_amd_finish_url(&self, url: url::Url) {
        *self.amd_state.amd_finish_url.lock().await = Some(url);
    }

    pub async fn amd_finish_url(&self) -> url::Url {
        if let Some(url) = self.amd_state.amd_finish_url.lock().await.clone() {
            return url;
        }
        url::Url::parse(crate::adi::DEFAULT_FINISH_PROVISIONING_URL)
            .expect("valid default AMD finish URL")
    }

    pub async fn amd_provider(&self) -> Result<Arc<dyn crate::adi::AmdProvider>, ClientError> {
        let mut slot = self.amd_state.amd.lock().await;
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

    pub fn save_cookies_to(&self, path: &Path) -> Result<(), ClientError> {
        self.save_cookies(path)
    }

    pub fn adi_state_dir(&self) -> &Path {
        &self.adi_state_dir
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

    #[test]
    fn adi_state_dir_does_not_couple_to_cookie_parent_directory() {
        use std::path::Path;

        let machine = crate::guid::MachineIdentity {
            guid: "AABBCCDDEEFF".into(),
            hardware_id: vec![0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF],
        };
        let cache_dir = std::env::temp_dir().join("ipatool-client-adi-cache-test");
        let data_dir = std::env::temp_dir().join("ipatool-client-adi-data-test");
        let per_account_cookie = data_dir
            .join("accounts")
            .join("123456789")
            .join("cookies.json");

        let default_client =
            super::AppleClient::new(machine.clone(), Some(&per_account_cookie), &cache_dir)
                .unwrap();
        assert_eq!(default_client.adi_state_dir(), cache_dir.join("adi-state"));

        let shared_client = super::AppleClient::new(machine, Some(&per_account_cookie), &cache_dir)
            .unwrap()
            .with_adi_state_dir(data_dir.join("adi"));
        assert_eq!(
            shared_client.adi_state_dir(),
            Path::new(&data_dir).join("adi")
        );
    }

    struct DummyAmdProvider;

    impl crate::adi::AmdProvider for DummyAmdProvider {
        fn headers(&self) -> Result<Option<crate::adi::AmdHeaders>, crate::error::ClientError> {
            Ok(Some(crate::adi::AmdHeaders {
                amd: "shared-otp".into(),
                amd_m: "shared-mid".into(),
            }))
        }

        fn start_provisioning(
            &self,
            _spim: &[u8],
        ) -> Result<(Vec<u8>, u32), crate::error::ClientError> {
            Ok((Vec::new(), 1))
        }

        fn end_provisioning(
            &self,
            _session: u32,
            _ptm: &[u8],
            _tk: &[u8],
        ) -> Result<(), crate::error::ClientError> {
            Ok(())
        }

        fn destroy_provisioning(&self, _session: u32) -> Result<(), crate::error::ClientError> {
            Ok(())
        }

        fn synchronize(
            &self,
            _sim: &[u8],
        ) -> Result<(Vec<u8>, Vec<u8>), crate::error::ClientError> {
            Ok((Vec::new(), Vec::new()))
        }

        fn erase_provisioning(&self) -> Result<(), crate::error::ClientError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn shared_amd_state_shares_provider_and_finish_url_while_keeping_has_custom_amd_false() {
        use std::sync::Arc;

        let machine = crate::guid::MachineIdentity {
            guid: "112233445566".into(),
            hardware_id: vec![0x11, 0x22, 0x33, 0x44, 0x55, 0x66],
        };
        let cache_dir = std::env::temp_dir().join("ipatool-shared-amd-cache-test");
        let data_dir = std::env::temp_dir().join(format!(
            "ipatool-shared-amd-data-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&data_dir);

        let shared_amd = super::SharedAmdState::new();
        let adi_dir = data_dir.join("adi");
        let cookie_a = data_dir.join("accounts").join("111").join("cookies.json");
        let cookie_b = data_dir.join("accounts").join("222").join("cookies.json");

        let client_a = super::AppleClient::new(machine.clone(), Some(&cookie_a), &cache_dir)
            .unwrap()
            .with_adi_state_dir(&adi_dir)
            .with_shared_amd_state(shared_amd.clone());
        let client_b = super::AppleClient::new(machine, None, &cache_dir)
            .unwrap()
            .with_adi_state_dir(&adi_dir)
            .with_shared_amd_state(client_a.shared_amd_state());

        // Red-line invariant: sharing AMD state MUST NOT mark `has_custom_amd` as `true`,
        // so `adi::is_store_amd_url` continues rejecting non-Apple / HTTP origins.
        assert!(!client_a.has_custom_amd());
        assert!(!client_b.has_custom_amd());
        assert!(!crate::adi::is_store_amd_url(
            &url::Url::parse("http://127.0.0.1:8080/auth/v1/native").unwrap(),
            &client_a
        ));
        assert!(!crate::adi::is_store_amd_url(
            &url::Url::parse("http://127.0.0.1:8080/auth/v1/native").unwrap(),
            &client_b
        ));

        // Underlying lazy slots are identical Arc pointers across isolated clients.
        assert!(Arc::ptr_eq(
            &client_a.shared_amd_state().amd,
            &client_b.shared_amd_state().amd
        ));
        assert!(Arc::ptr_eq(
            &client_a.shared_amd_state().amd_finish_url,
            &client_b.shared_amd_state().amd_finish_url
        ));

        // Updating `amd_finish_url` on `client_a` propagates immediately to `client_b`.
        let custom_finish =
            url::Url::parse("https://auth.itunes.apple.com/auth/v1/otp/1.5/finish?pod=42").unwrap();
        client_a.set_amd_finish_url(custom_finish.clone()).await;
        assert_eq!(client_b.amd_finish_url().await, custom_finish);

        // Simulating lazy initialization into the shared slot makes the exact same provider
        // visible to `client_b` while `has_custom_amd()` remains `false`.
        let lazy_provider: Arc<dyn crate::adi::AmdProvider> = Arc::new(DummyAmdProvider);
        *shared_amd.amd.lock().await = Some(Arc::clone(&lazy_provider));

        let from_a = client_a.amd_provider().await.unwrap();
        let from_b = client_b.amd_provider().await.unwrap();
        assert!(Arc::ptr_eq(&from_a, &from_b));
        assert!(Arc::ptr_eq(&from_a, &lazy_provider));
        assert!(!client_a.has_custom_amd());
        assert!(!client_b.has_custom_amd());

        // Cookie jars remain isolated between `client_a` and `client_b`.
        client_a.save_cookies_to(&cookie_a).unwrap();
        assert!(cookie_a.is_file());
        assert!(!cookie_b.exists());

        let _ = std::fs::remove_dir_all(&data_dir);
    }
}
