//! Multi-account metadata index (`<data_dir>/accounts.json`), crash-safe v0.4.0
//! single-account lazy migration, zero-ambiguity selector resolution, and locked
//! atomic account state transitions.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::credential::{
    ACCOUNTS_DIR_NAME, NativeStore, PlatformStore, StoreLocation, StoreMode,
    account_credentials_file, delete_account_secret_with, delete_legacy_account_with,
    load_account_secret_with, load_legacy_account_with, store_account_secret_with,
};
use crate::error::IpaError;
use crate::fs_util::{FileLockGuard, data_dir, write_private_atomic};
use crate::model::account::{Account, AccountId, AccountMetadata, AccountSummary, ProfileAlias};

pub const ACCOUNTS_FILE_NAME: &str = "accounts.json";
pub const COOKIES_FILE_NAME: &str = "cookies.json";
pub const ACCOUNTS_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AccountsIndex {
    schema_version: u32,
    #[serde(default)]
    active_account_id: Option<String>,
    #[serde(default)]
    accounts: Vec<AccountMetadata>,
}

impl Default for AccountsIndex {
    fn default() -> Self {
        Self {
            schema_version: ACCOUNTS_SCHEMA_VERSION,
            active_account_id: None,
            accounts: Vec::new(),
        }
    }
}

/// Zero-ambiguity account selector classification:
/// - Contains `@` -> case-insensitive exact email match
/// - All ASCII digits -> exact `id` / `directory_services_id` match
/// - Otherwise -> case-insensitive exact `alias` match first; if unmatched and
///   consisting of 2 ASCII letters, unique Storefront country-code match (errors
///   with candidate list when multiple accounts share that country)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountSelector {
    Email(String),
    Dsid(String),
    AliasOrCountry(String),
}

impl AccountSelector {
    pub fn parse(raw: &str) -> Result<Self, IpaError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(IpaError::Credential(
                "account selector must not be empty".into(),
            ));
        }
        if trimmed.contains('@') {
            Ok(Self::Email(trimmed.to_ascii_lowercase()))
        } else if trimmed.bytes().all(|b| b.is_ascii_digit()) {
            Ok(Self::Dsid(trimmed.to_string()))
        } else {
            Ok(Self::AliasOrCountry(trimmed.to_string()))
        }
    }
}

#[derive(Debug, Clone)]
pub struct UpsertOutcome {
    pub metadata: AccountMetadata,
    pub summary: AccountSummary,
    pub location: StoreLocation,
    pub active: bool,
}

#[derive(Debug, Clone)]
pub struct RevokeOutcome {
    pub revoked: AccountMetadata,
    pub was_active: bool,
    pub new_active: Option<AccountMetadata>,
}

/// Multi-account coordinator managing `<data_dir>/accounts.json` and per-account
/// secrets and cookie paths.
pub struct AccountStore {
    data_dir: PathBuf,
    mode: StoreMode,
    native: Arc<dyn NativeStore>,
}

impl AccountStore {
    /// Opens the account store at [`crate::fs_util::data_dir`] using [`StoreMode::from_env`].
    pub fn open() -> Result<Self, IpaError> {
        Self::open_in(&data_dir())
    }

    /// Opens the account store in `data_dir` using [`StoreMode::from_env`].
    pub fn open_in(data_dir: &Path) -> Result<Self, IpaError> {
        Self::open_in_with_mode(data_dir, StoreMode::from_env()?)
    }

    /// Opens the account store in `data_dir` with an explicit [`StoreMode`].
    pub fn open_in_with_mode(data_dir: &Path, mode: StoreMode) -> Result<Self, IpaError> {
        Self::open_with_native(data_dir, mode, Arc::new(PlatformStore))
    }

    /// Opens the account store in `data_dir`, recovering from JSON syntax/structure corruption in
    /// `accounts.json` by renaming the broken file to `accounts.json.corrupt` while still strictly
    /// rejecting newer `schema_version` files and propagating I/O errors.
    pub fn open_recovering_corrupt_in_with_mode(
        data_dir: &Path,
        mode: StoreMode,
    ) -> Result<Self, IpaError> {
        Self::open_recovering_corrupt_with_native(data_dir, mode, Arc::new(PlatformStore))
    }

    pub(crate) fn open_with_native<N: NativeStore + 'static>(
        data_dir: &Path,
        mode: StoreMode,
        native: Arc<N>,
    ) -> Result<Self, IpaError> {
        let store = Self {
            data_dir: data_dir.to_path_buf(),
            mode,
            native,
        };
        store.load_or_migrate_on_open()?;
        Ok(store)
    }

    pub(crate) fn open_recovering_corrupt_with_native<N: NativeStore + 'static>(
        data_dir: &Path,
        mode: StoreMode,
        native: Arc<N>,
    ) -> Result<Self, IpaError> {
        let index_path = data_dir.join(ACCOUNTS_FILE_NAME);
        if index_path.exists()
            && let Err(IndexReadError::Corrupt(_)) = read_index_file_classified(&index_path)
        {
            let _lock = FileLockGuard::acquire_accounts_lock(data_dir).map_err(|e| {
                IpaError::Credential(format!(
                    "failed to acquire accounts lock in {}: {e}",
                    data_dir.display()
                ))
            })?;
            if index_path.exists()
                && let Err(IndexReadError::Corrupt(err)) = read_index_file_classified(&index_path)
            {
                let corrupt_path = data_dir.join(format!("{ACCOUNTS_FILE_NAME}.corrupt"));
                std::fs::rename(&index_path, &corrupt_path).map_err(|e| {
                    IpaError::Credential(format!(
                        "failed to quarantine corrupt accounts index {} to {}: {e}",
                        index_path.display(),
                        corrupt_path.display()
                    ))
                })?;
                tracing::warn!(
                    "quarantined corrupt accounts index {} to {}: {err}",
                    index_path.display(),
                    corrupt_path.display()
                );
            }
        }
        Self::open_with_native(data_dir, mode, native)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn mode(&self) -> StoreMode {
        self.mode
    }

    pub fn accounts_file(&self) -> PathBuf {
        self.data_dir.join(ACCOUNTS_FILE_NAME)
    }

    pub fn account_dir(&self, id: &AccountId) -> PathBuf {
        self.data_dir.join(ACCOUNTS_DIR_NAME).join(id.as_str())
    }

    /// Returns `<data_dir>/accounts/<id>/cookies.json`.
    pub fn cookie_path_for(&self, id: &AccountId) -> PathBuf {
        self.account_dir(id).join(COOKIES_FILE_NAME)
    }

    /// Determines `"native"` vs `"file"` for `id` without unlocking the native keyring.
    pub fn credential_store_label(&self, id: &AccountId) -> &'static str {
        if self.mode == StoreMode::File || account_credentials_file(&self.data_dir, id).exists() {
            "file"
        } else {
            "native"
        }
    }

    /// Builds a secret-free [`AccountSummary`] for `meta` without touching the native keyring.
    pub fn summary_for(&self, meta: &AccountMetadata) -> AccountSummary {
        let active = self.active_account_id().is_some_and(|act| act == meta.id);
        meta.to_summary(active, self.credential_store_label(&meta.id))
    }

    /// Returns all known account metadata entries in index order.
    pub fn list(&self) -> Vec<AccountMetadata> {
        self.latest_index_snapshot().accounts
    }

    /// Returns secret-free [`AccountSummary`] views for all known accounts.
    pub fn summaries(&self) -> Vec<AccountSummary> {
        let snap = self.latest_index_snapshot();
        snap.accounts
            .iter()
            .map(|meta| {
                let active = snap
                    .active_account_id
                    .as_deref()
                    .is_some_and(|act| act == meta.id.as_str());
                meta.to_summary(active, self.credential_store_label(&meta.id))
            })
            .collect()
    }

    /// Returns the currently active default [`AccountId`], if any.
    pub fn active_account_id(&self) -> Option<AccountId> {
        let snap = self.latest_index_snapshot();
        snap.active_account_id
            .as_deref()
            .and_then(|s| AccountId::new(s).ok())
    }

    /// Resolves an optional selector (`None` -> `active_account_id`) to [`AccountMetadata`]
    /// without touching the native keyring.
    pub fn resolve(&self, selector: Option<&str>) -> Result<AccountMetadata, IpaError> {
        let snap = self.read_disk_index_or_default()?;
        let cleaned = selector.map(str::trim).filter(|s| !s.is_empty());

        match cleaned {
            None => {
                if snap.accounts.is_empty() {
                    return Err(IpaError::Credential(
                        "not logged in; run `ipatool auth login` first".into(),
                    ));
                }
                let Some(ref active_id) = snap.active_account_id else {
                    return Err(IpaError::Credential(
                        "no active account selected; run `ipatool auth switch <account>`".into(),
                    ));
                };
                snap.accounts
                    .iter()
                    .find(|a| a.id.as_str() == active_id)
                    .cloned()
                    .ok_or_else(|| {
                        IpaError::Credential(format!(
                            "active account '{active_id}' not found; run `ipatool auth switch`"
                        ))
                    })
            }
            Some(raw) => resolve_in_slice(&snap.accounts, raw),
        }
    }

    /// Loads full credentials (including `password_token` and optional `password`) for `id`.
    pub fn load_account(&self, id: &AccountId) -> Result<Option<Account>, IpaError> {
        load_account_secret_with(self.native.as_ref(), &self.data_dir, self.mode, id)
    }

    /// Loads full credentials for the currently active default account, if one is set.
    pub fn load_active_account(&self) -> Result<Option<Account>, IpaError> {
        let Some(active_id) = self.active_account_id() else {
            return Ok(None);
        };
        self.load_account(&active_id)
    }

    /// Inserts or updates a signed-in account.
    ///
    /// - Re-logging into an existing DSID without specifying `alias` preserves its existing alias.
    /// - Validates cross-account alias uniqueness before mutating secrets.
    /// - Updates `last_used_at_unix` monotonically and optionally switches `active_account_id`.
    pub fn upsert_login(
        &self,
        account: &Account,
        alias: Option<ProfileAlias>,
        set_active: bool,
    ) -> Result<UpsertOutcome, IpaError> {
        let id = AccountId::from_account(account)?;
        let _lock = self.acquire_lock()?;
        let mut index = self.read_disk_index_or_default()?;

        if let Some(ref wanted_alias) = alias {
            ensure_alias_unique(&index.accounts, &id, wanted_alias)?;
        }

        let location = store_account_secret_with(
            self.native.as_ref(),
            &self.data_dir,
            self.mode,
            &id,
            account,
        )?;

        let now = now_unix();
        let next_used = next_monotonic_timestamp(&index.accounts, now);

        let metadata = if let Some(existing) = index.accounts.iter_mut().find(|a| a.id == id) {
            if let Some(new_alias) = alias {
                existing.alias = Some(new_alias.into_inner());
            }
            existing.email = account.email.clone();
            existing.name = account.name.clone();
            existing.directory_services_id = account.directory_services_id.clone();
            existing.store_front = account.store_front.clone();
            existing.pod = account.pod.clone();
            existing.last_used_at_unix = next_used;
            existing.clone()
        } else {
            let meta = AccountMetadata {
                id: id.clone(),
                alias: alias.map(ProfileAlias::into_inner),
                email: account.email.clone(),
                name: account.name.clone(),
                directory_services_id: account.directory_services_id.clone(),
                store_front: account.store_front.clone(),
                pod: account.pod.clone(),
                created_at_unix: now,
                last_used_at_unix: next_used,
            };
            index.accounts.push(meta.clone());
            meta
        };

        let has_valid_active = index
            .active_account_id
            .as_deref()
            .is_some_and(|act| index.accounts.iter().any(|a| a.id.as_str() == act));
        if set_active || !has_valid_active {
            index.active_account_id = Some(id.as_str().to_string());
        }

        let is_active = index.active_account_id.as_deref() == Some(id.as_str());
        self.write_index_locked(&index)?;

        let summary = metadata.to_summary(is_active, location.label());
        Ok(UpsertOutcome {
            metadata,
            summary,
            location,
            active: is_active,
        })
    }

    /// Writes back automatically refreshed credentials for `id` without altering
    /// `active_account_id` or `alias`.
    pub fn update_refreshed_account(
        &self,
        id: &AccountId,
        account: &Account,
    ) -> Result<StoreLocation, IpaError> {
        let _lock = self.acquire_lock()?;
        let mut index = self.read_disk_index_or_default()?;

        if !index.accounts.iter().any(|a| a.id == *id) {
            return Err(IpaError::Credential(format!(
                "cannot refresh account '{id}': account is no longer registered"
            )));
        }

        let location = store_account_secret_with(
            self.native.as_ref(),
            &self.data_dir,
            self.mode,
            id,
            account,
        )?;

        let next_used = next_monotonic_timestamp(&index.accounts, now_unix());
        if let Some(existing) = index.accounts.iter_mut().find(|a| a.id == *id) {
            if !account.email.trim().is_empty() {
                existing.email = account.email.clone();
            }
            if !account.name.trim().is_empty() {
                existing.name = account.name.clone();
            }
            if !account.directory_services_id.trim().is_empty() {
                existing.directory_services_id = account.directory_services_id.clone();
            }
            if !account.store_front.trim().is_empty() {
                existing.store_front = account.store_front.clone();
            }
            if account.pod.is_some() {
                existing.pod = account.pod.clone();
            }
            existing.last_used_at_unix = next_used;
        }

        self.write_index_locked(&index)?;
        Ok(location)
    }

    /// Switches `active_account_id` to `id` (pure metadata update; never touches the native keyring).
    pub fn switch_active(&self, id: &AccountId) -> Result<AccountMetadata, IpaError> {
        let _lock = self.acquire_lock()?;
        let mut index = self.read_disk_index_or_default()?;

        let next_used = next_monotonic_timestamp(&index.accounts, now_unix());
        let Some(entry) = index.accounts.iter_mut().find(|a| a.id == *id) else {
            return Err(IpaError::Credential(format!("account '{id}' not found")));
        };
        entry.last_used_at_unix = next_used;
        let updated = entry.clone();
        index.active_account_id = Some(id.as_str().to_string());

        self.write_index_locked(&index)?;
        Ok(updated)
    }

    /// Sets or clears `alias` for `id` (pure metadata update; never touches the native keyring).
    pub fn set_alias(
        &self,
        id: &AccountId,
        alias: Option<ProfileAlias>,
    ) -> Result<AccountMetadata, IpaError> {
        let _lock = self.acquire_lock()?;
        let mut index = self.read_disk_index_or_default()?;

        if !index.accounts.iter().any(|a| a.id == *id) {
            return Err(IpaError::Credential(format!("account '{id}' not found")));
        }

        if let Some(ref wanted_alias) = alias {
            ensure_alias_unique(&index.accounts, id, wanted_alias)?;
        }

        let entry = index
            .accounts
            .iter_mut()
            .find(|a| a.id == *id)
            .expect("verified account existence");
        entry.alias = alias.map(ProfileAlias::into_inner);
        let updated = entry.clone();

        self.write_index_locked(&index)?;
        Ok(updated)
    }

    /// Revokes `id`, removing its keyring secret, fallback credentials file, `cookies.json`,
    /// and empty account directory. If `id` was the active default account, automatically falls
    /// back to the remaining account with the most recent `last_used_at_unix`.
    pub fn revoke(&self, id: &AccountId) -> Result<RevokeOutcome, IpaError> {
        let _lock = self.acquire_lock()?;
        let mut index = self.read_disk_index_or_default()?;

        let Some(pos) = index.accounts.iter().position(|a| a.id == *id) else {
            return Err(IpaError::Credential(format!("account '{id}' not found")));
        };
        let revoked = index.accounts.remove(pos);
        let was_active = index.active_account_id.as_deref() == Some(id.as_str());

        let new_active = if was_active {
            let fallback = index
                .accounts
                .iter()
                .max_by_key(|a| a.last_used_at_unix)
                .cloned();
            index.active_account_id = fallback.as_ref().map(|a| a.id.as_str().to_string());
            fallback
        } else {
            None
        };

        delete_account_secret_with(self.native.as_ref(), &self.data_dir, self.mode, id)?;
        remove_file_if_exists(&self.cookie_path_for(id))?;
        self.write_index_locked(&index)?;
        let _ = std::fs::remove_dir(self.account_dir(id));

        Ok(RevokeOutcome {
            revoked,
            was_active,
            new_active,
        })
    }

    /// Revokes all accounts, cleaning all per-account secrets, cookies, and legacy v0.4.0 residue.
    ///
    /// Deletes each registered account's secret before removing it from `accounts.json`. When an
    /// account has no fallback credentials file on disk and deleting its native keyring entry
    /// fails (e.g. locked keyring), that account stays in `accounts.json` so a later `revoke_all`
    /// after unlocking can still clean it, and the error is returned.
    pub fn revoke_all(&self) -> Result<usize, IpaError> {
        let _lock = self.acquire_lock()?;
        let mut index = self.read_disk_index_or_default()?;

        let processed_ids: Vec<AccountId> = index.accounts.iter().map(|a| a.id.clone()).collect();
        let initial_count = processed_ids.len();

        let mut remaining = Vec::new();
        let mut removed = 0usize;
        let mut first_err: Option<IpaError> = None;

        for meta in index.accounts.drain(..) {
            match delete_account_secret_with(
                self.native.as_ref(),
                &self.data_dir,
                self.mode,
                &meta.id,
            ) {
                Ok(()) => {
                    let _ = remove_file_if_exists(&self.cookie_path_for(&meta.id));
                    let _ = std::fs::remove_dir(self.account_dir(&meta.id));
                    removed += 1;
                }
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                    remaining.push(meta);
                }
            }
        }

        index.accounts = remaining;
        if index.accounts.is_empty() {
            index.active_account_id = None;
        } else {
            let active_survived = index
                .active_account_id
                .as_deref()
                .is_some_and(|act| index.accounts.iter().any(|a| a.id.as_str() == act));
            if !active_survived {
                index.active_account_id = index
                    .accounts
                    .iter()
                    .max_by_key(|a| a.last_used_at_unix)
                    .map(|a| a.id.as_str().to_string());
            }
        }

        if self.accounts_file().exists() || initial_count > 0 {
            self.write_index_locked(&index)?;
        }

        // Also sweep any orphaned valid account directories under `<data_dir>/accounts/`.
        if let Ok(entries) = std::fs::read_dir(self.data_dir.join(ACCOUNTS_DIR_NAME)) {
            for entry in entries.flatten() {
                if let Some(name) = entry.file_name().to_str()
                    && let Ok(orphan_id) = AccountId::new(name)
                {
                    if processed_ids.contains(&orphan_id) {
                        continue;
                    }
                    let _ = delete_account_secret_with(
                        self.native.as_ref(),
                        &self.data_dir,
                        self.mode,
                        &orphan_id,
                    );
                    let _ = remove_file_if_exists(&self.cookie_path_for(&orphan_id));
                    let _ = std::fs::remove_dir(entry.path());
                }
            }
        }

        let _ = delete_legacy_account_with(self.native.as_ref(), &self.data_dir, self.mode);
        let _ = remove_file_if_exists(&self.data_dir.join(COOKIES_FILE_NAME));

        if let Some(err) = first_err {
            return Err(err);
        }

        Ok(removed)
    }

    fn acquire_lock(&self) -> Result<FileLockGuard, IpaError> {
        FileLockGuard::acquire_accounts_lock(&self.data_dir).map_err(|e| {
            IpaError::Credential(format!(
                "failed to acquire accounts lock in {}: {e}",
                self.data_dir.display()
            ))
        })
    }

    fn load_or_migrate_on_open(&self) -> Result<AccountsIndex, IpaError> {
        let index_path = self.accounts_file();
        if index_path.exists() {
            return read_index_file(&index_path);
        }

        // `accounts.json` is absent: acquire exclusive lock and double-check before probing legacy v0.4.0 state.
        let _lock = self.acquire_lock()?;
        if index_path.exists() {
            return read_index_file(&index_path);
        }

        match self.try_migrate_legacy_v040(&index_path) {
            Ok(index) => Ok(index),
            Err(err) => {
                // Degrade gracefully without writing an empty `accounts.json` to disk when legacy
                // v0.4.0 files or keyring entries are corrupt or unreadable.
                tracing::warn!(
                    "skipping legacy v0.4.0 credential migration in {}: {err}",
                    self.data_dir.display()
                );
                Ok(AccountsIndex::default())
            }
        }
    }

    fn try_migrate_legacy_v040(&self, index_path: &Path) -> Result<AccountsIndex, IpaError> {
        let Some(legacy_account) =
            load_legacy_account_with(self.native.as_ref(), &self.data_dir, self.mode)?
        else {
            // Do not write an empty `accounts.json` to disk when no legacy account exists.
            return Ok(AccountsIndex::default());
        };

        let id = AccountId::from_account(&legacy_account).map_err(|e| {
            IpaError::Credential(format!(
                "invalid legacy account in {}: {e}",
                self.data_dir.display()
            ))
        })?;

        // Step 1: Write secret into the new multi-account slot (`account:<id>` or `accounts/<id>/credentials.json`).
        store_account_secret_with(
            self.native.as_ref(),
            &self.data_dir,
            self.mode,
            &id,
            &legacy_account,
        )?;

        // Step 2: Best-effort migration of legacy `<data_dir>/cookies.json` to
        // `<data_dir>/accounts/<id>/cookies.json` (`0600`) after verifying valid cookie JSON.
        let legacy_cookies = self.data_dir.join(COOKIES_FILE_NAME);
        match std::fs::read(&legacy_cookies) {
            Ok(cookie_bytes) => {
                #[allow(deprecated)]
                let parsed = cookie_store::CookieStore::load_json(std::io::BufReader::new(
                    std::io::Cursor::new(&cookie_bytes),
                ));
                match parsed {
                    Ok(_) => {
                        let new_cookies = self.cookie_path_for(&id);
                        if let Err(e) = write_private_atomic(&new_cookies, &cookie_bytes) {
                            tracing::warn!(
                                "skipping legacy cookies migration to {}: {e}",
                                new_cookies.display()
                            );
                        }
                    }
                    Err(e) => {
                        tracing::warn!(
                            "skipping legacy cookies migration from {}: invalid cookie JSON ({e})",
                            legacy_cookies.display()
                        );
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                tracing::warn!(
                    "skipping legacy cookies migration from {}: {e}",
                    legacy_cookies.display()
                );
            }
        }

        // Step 3 (Commit Point): Atomically write `<data_dir>/accounts.json`.
        let now = now_unix();
        let meta = AccountMetadata {
            id: id.clone(),
            alias: None,
            email: legacy_account.email.clone(),
            name: legacy_account.name.clone(),
            directory_services_id: legacy_account.directory_services_id.clone(),
            store_front: legacy_account.store_front.clone(),
            pod: legacy_account.pod.clone(),
            created_at_unix: now,
            last_used_at_unix: now,
        };
        let migrated_index = AccountsIndex {
            schema_version: ACCOUNTS_SCHEMA_VERSION,
            active_account_id: Some(id.as_str().to_string()),
            accounts: vec![meta],
        };
        write_index_file(index_path, &migrated_index)?;

        // Step 4: Best-effort cleanup of legacy v0.4.0 single-account state.
        let _ = delete_legacy_account_with(self.native.as_ref(), &self.data_dir, self.mode);
        let _ = remove_file_if_exists(&legacy_cookies);

        Ok(migrated_index)
    }

    fn latest_index_snapshot(&self) -> AccountsIndex {
        match self.read_disk_index_or_default() {
            Ok(index) => index,
            Err(err) => {
                tracing::warn!(
                    "failed to read accounts index {}: {err}",
                    self.accounts_file().display()
                );
                AccountsIndex::default()
            }
        }
    }

    fn read_disk_index_or_default(&self) -> Result<AccountsIndex, IpaError> {
        let index_path = self.accounts_file();
        if index_path.exists() {
            read_index_file(&index_path)
        } else {
            Ok(AccountsIndex::default())
        }
    }

    fn write_index_locked(&self, index: &AccountsIndex) -> Result<(), IpaError> {
        write_index_file(&self.accounts_file(), index)
    }
}

enum IndexReadError {
    Io(IpaError),
    NewerSchema(IpaError),
    Corrupt(IpaError),
}

impl IndexReadError {
    fn into_ipa_error(self) -> IpaError {
        match self {
            Self::Io(err) | Self::NewerSchema(err) | Self::Corrupt(err) => err,
        }
    }
}

fn read_index_file(path: &Path) -> Result<AccountsIndex, IpaError> {
    read_index_file_classified(path).map_err(IndexReadError::into_ipa_error)
}

fn read_index_file_classified(path: &Path) -> Result<AccountsIndex, IndexReadError> {
    let raw = std::fs::read(path).map_err(|e| {
        IndexReadError::Io(IpaError::Credential(format!(
            "failed to read accounts index {}: {e}",
            path.display()
        )))
    })?;
    let val: serde_json::Value = serde_json::from_slice(&raw).map_err(|e| {
        IndexReadError::Corrupt(IpaError::Credential(format!(
            "failed to parse accounts index {}: {e}",
            path.display()
        )))
    })?;

    let Some(version) = val.get("schema_version").and_then(|v| v.as_u64()) else {
        return Err(IndexReadError::Corrupt(IpaError::Credential(format!(
            "invalid accounts index {}: missing numeric 'schema_version'",
            path.display()
        ))));
    };

    if version > u64::from(ACCOUNTS_SCHEMA_VERSION) {
        return Err(IndexReadError::NewerSchema(IpaError::Credential(format!(
            "accounts index {} uses schema_version {version}, which is newer than supported version {}; please upgrade ipatool",
            path.display(),
            ACCOUNTS_SCHEMA_VERSION
        ))));
    }
    if version != u64::from(ACCOUNTS_SCHEMA_VERSION) {
        return Err(IndexReadError::Corrupt(IpaError::Credential(format!(
            "unsupported schema_version {version} in {}",
            path.display()
        ))));
    }

    serde_json::from_value(val).map_err(|e| {
        IndexReadError::Corrupt(IpaError::Credential(format!(
            "invalid account metadata in {}: {e}",
            path.display()
        )))
    })
}

fn write_index_file(path: &Path, index: &AccountsIndex) -> Result<(), IpaError> {
    let mut bytes = serde_json::to_vec_pretty(index)
        .map_err(|e| IpaError::Other(format!("failed to serialize accounts index: {e}")))?;
    bytes.push(b'\n');
    write_private_atomic(path, &bytes).map_err(|e| {
        IpaError::Credential(format!(
            "failed to write accounts index {}: {e}",
            path.display()
        ))
    })
}

fn ensure_alias_unique(
    accounts: &[AccountMetadata],
    owner_id: &AccountId,
    alias: &ProfileAlias,
) -> Result<(), IpaError> {
    if let Some(conflict) = accounts.iter().find(|a| {
        a.id != *owner_id
            && a.alias
                .as_deref()
                .is_some_and(|existing| existing.eq_ignore_ascii_case(alias.as_str()))
    }) {
        return Err(IpaError::Credential(format!(
            "alias '{}' is already in use by {} (dsid: {})",
            alias.as_str(),
            conflict.email,
            conflict.id
        )));
    }
    Ok(())
}

pub fn resolve_in_slice(
    accounts: &[AccountMetadata],
    raw_selector: &str,
) -> Result<AccountMetadata, IpaError> {
    let selector = AccountSelector::parse(raw_selector)?;
    if accounts.is_empty() {
        return Err(IpaError::Credential(
            "no accounts configured; run `ipatool auth login` first".into(),
        ));
    }

    match selector {
        AccountSelector::Email(lower_email) => {
            let matches: Vec<&AccountMetadata> = accounts
                .iter()
                .filter(|a| a.email.eq_ignore_ascii_case(&lower_email))
                .collect();
            match matches.as_slice() {
                [single] => Ok((*single).clone()),
                [] => Err(IpaError::Credential(format!(
                    "no account found with email '{}'",
                    raw_selector.trim()
                ))),
                many => Err(IpaError::Credential(format!(
                    "multiple accounts match email '{}': {}; specify DSID or alias",
                    raw_selector.trim(),
                    format_candidates(many)
                ))),
            }
        }
        AccountSelector::Dsid(digits) => accounts
            .iter()
            .find(|a| a.id.as_str() == digits || a.directory_services_id == digits)
            .cloned()
            .ok_or_else(|| IpaError::Credential(format!("no account found with DSID '{digits}'"))),
        AccountSelector::AliasOrCountry(token) => {
            if let Some(by_alias) = accounts.iter().find(|a| {
                a.alias
                    .as_deref()
                    .is_some_and(|al| al.eq_ignore_ascii_case(&token))
            }) {
                return Ok(by_alias.clone());
            }

            if token.len() == 2 && token.bytes().all(|b| b.is_ascii_alphabetic()) {
                let cc = token.to_ascii_uppercase();
                let matches: Vec<&AccountMetadata> = accounts
                    .iter()
                    .filter(|a| {
                        a.country_code()
                            .is_some_and(|c| c.eq_ignore_ascii_case(&cc))
                    })
                    .collect();
                match matches.as_slice() {
                    [single] => return Ok((*single).clone()),
                    [] => {}
                    many => {
                        return Err(IpaError::Credential(format!(
                            "ambiguous country code '{cc}' matches {} accounts: {}; specify an alias, email, or DSID",
                            many.len(),
                            format_candidates(many)
                        )));
                    }
                }
            }

            Err(IpaError::Credential(format!(
                "no account matching '{token}'"
            )))
        }
    }
}

fn format_candidates(candidates: &[&AccountMetadata]) -> String {
    candidates
        .iter()
        .map(|a| match a.alias.as_deref() {
            Some(alias) => format!("{} (alias: {alias}, dsid: {})", a.email, a.id),
            None => format!("{} (dsid: {})", a.email, a.id),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn next_monotonic_timestamp(accounts: &[AccountMetadata], now: i64) -> i64 {
    match accounts.iter().map(|a| a.last_used_at_unix).max() {
        Some(max_existing) => now.max(max_existing.saturating_add(1)),
        None => now,
    }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn remove_file_if_exists(path: &Path) -> Result<(), IpaError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(IpaError::Credential(format!(
            "failed to remove {}: {e}",
            path.display()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Barrier};

    use super::*;
    use crate::credential::test_support::MockNative;
    use crate::credential::{
        LEGACY_ACCOUNT_KEY, account_credentials_file, account_keyring_key, legacy_credentials_file,
    };

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "ipatool-account-store-{tag}-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn make_account(dsid: &str, email: &str, name: &str, store_front: &str) -> Account {
        Account {
            email: email.to_string(),
            password_token: format!("tok-{dsid}"),
            directory_services_id: dsid.to_string(),
            name: name.to_string(),
            store_front: store_front.to_string(),
            pod: Some("14".to_string()),
            password: Some(format!("pw-{dsid}")),
        }
    }

    fn sample_cookie_json_bytes(name: &str, value: &str) -> Vec<u8> {
        let url = reqwest::Url::parse("https://buy.itunes.apple.com/").unwrap();
        let mut jar = cookie_store::CookieStore::default();
        jar.parse(&format!("{name}={value}; Path=/; Domain=apple.com"), &url)
            .unwrap();
        let mut buf = Vec::new();
        #[allow(deprecated)]
        jar.save_json(&mut buf).unwrap();
        buf
    }

    #[test]
    fn empty_open_does_not_create_accounts_json_on_disk() {
        let dir = TempDir::new("empty");
        let native = Arc::new(MockNative::default());
        let store = AccountStore::open_with_native(&dir.0, StoreMode::Auto, native).unwrap();

        assert!(store.list().is_empty());
        assert!(store.active_account_id().is_none());
        assert!(!store.accounts_file().exists());
        assert!(store.resolve(None).is_err());
    }

    #[test]
    fn lazy_migrates_v040_native_single_account_and_cookies() {
        let dir = TempDir::new("migrate-native");
        let legacy = make_account("111222333", "alice@example.com", "Alice", "143441-1,29");
        let native = Arc::new(MockNative::holding(LEGACY_ACCOUNT_KEY, &legacy));

        let legacy_cookies = dir.0.join("cookies.json");
        let expected_cookies = sample_cookie_json_bytes("mz_at0", "legacy");
        std::fs::write(&legacy_cookies, &expected_cookies).unwrap();

        let store =
            AccountStore::open_with_native(&dir.0, StoreMode::Auto, Arc::clone(&native)).unwrap();

        let id = AccountId::new("111222333").unwrap();
        assert_eq!(store.active_account_id(), Some(id.clone()));
        assert_eq!(store.list().len(), 1);
        assert!(store.accounts_file().exists());

        // Secret moved from `"account"` to `"account:111222333"`.
        assert!(native.get(LEGACY_ACCOUNT_KEY).is_none());
        assert!(native.get(&account_keyring_key(&id)).is_some());

        // Cookies copied to `accounts/111222333/cookies.json` with 0600 permissions, root removed.
        let migrated_cookies = store.cookie_path_for(&id);
        assert_eq!(std::fs::read(&migrated_cookies).unwrap(), expected_cookies);
        assert!(!legacy_cookies.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&migrated_cookies)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let loaded = store.load_active_account().unwrap().unwrap();
        assert_eq!(loaded.email, "alice@example.com");
        assert_eq!(loaded.password_token, "tok-111222333");
    }

    #[test]
    fn lazy_migrates_v040_file_single_account_and_cookies() {
        let dir = TempDir::new("migrate-file");
        let legacy = make_account("999888777", "bob@example.jp", "Bob", "143462-9,29");
        let legacy_cred = legacy_credentials_file(&dir.0);
        write_private_atomic(
            &legacy_cred,
            serde_json::to_string(&legacy).unwrap().as_bytes(),
        )
        .unwrap();
        let legacy_cookies = dir.0.join("cookies.json");
        let expected_cookies = sample_cookie_json_bytes("mz_at0_jp", "jp-session");
        std::fs::write(&legacy_cookies, &expected_cookies).unwrap();

        let native = Arc::new(MockNative::default());
        let store = AccountStore::open_with_native(&dir.0, StoreMode::File, native).unwrap();

        let id = AccountId::new("999888777").unwrap();
        assert_eq!(store.active_account_id(), Some(id.clone()));
        assert!(!legacy_cred.exists());
        assert!(!legacy_cookies.exists());
        assert!(account_credentials_file(&dir.0, &id).exists());
        assert_eq!(
            std::fs::read(store.cookie_path_for(&id)).unwrap(),
            expected_cookies
        );
        assert_eq!(
            store.load_account(&id).unwrap().unwrap().email,
            "bob@example.jp"
        );
    }

    #[test]
    fn multi_account_crud_alias_uniqueness_and_relogin_alias_preservation() {
        let dir = TempDir::new("crud");
        let native = Arc::new(MockNative::default());
        let store =
            AccountStore::open_with_native(&dir.0, StoreMode::Auto, Arc::clone(&native)).unwrap();

        let us_acc = make_account("1001", "Alice@Example.com", "Alice US", "143441-1,29");
        let jp_acc = make_account("2002", "Bob@Example.jp", "Bob JP", "143462-9,29");

        let out_us = store
            .upsert_login(&us_acc, Some(ProfileAlias::new("US").unwrap()), true)
            .unwrap();
        assert_eq!(out_us.metadata.alias.as_deref(), Some("us"));
        assert!(out_us.active);
        assert_eq!(out_us.summary.credential_store, "native");

        // Duplicate alias across different DSIDs must be rejected without polluting keyring.
        let dup_err = store
            .upsert_login(&jp_acc, Some(ProfileAlias::new("us").unwrap()), true)
            .unwrap_err();
        assert!(dup_err.to_string().contains("already in use"));
        assert!(
            native
                .get(&account_keyring_key(&AccountId::new("2002").unwrap()))
                .is_none()
        );

        // Add second account with `--no-switch` (`set_active = false`).
        let out_jp = store
            .upsert_login(&jp_acc, Some(ProfileAlias::new("jp").unwrap()), false)
            .unwrap();
        assert!(!out_jp.active);
        assert_eq!(
            store.active_account_id(),
            Some(AccountId::new("1001").unwrap())
        );

        // Re-login to `1001` without passing `alias` must preserve `"us"`.
        let mut us_relogin = us_acc.clone();
        us_relogin.password_token = "refreshed-login-tok".to_string();
        let relogin_out = store.upsert_login(&us_relogin, None, true).unwrap();
        assert_eq!(relogin_out.metadata.alias.as_deref(), Some("us"));
        assert_eq!(
            store
                .load_account(&AccountId::new("1001").unwrap())
                .unwrap()
                .unwrap()
                .password_token,
            "refreshed-login-tok"
        );

        // Background token refresh on `2002` must NOT alter `active_account_id` (`1001`) or `2002`'s alias (`"jp"`),
        // and must preserve existing `name` / `store_front` / `pod` when omitted.
        let mut jp_refreshed = jp_acc.clone();
        jp_refreshed.password_token = "jp-new-tok".to_string();
        jp_refreshed.name = String::new();
        jp_refreshed.store_front = String::new();
        jp_refreshed.pod = None;
        store
            .update_refreshed_account(&AccountId::new("2002").unwrap(), &jp_refreshed)
            .unwrap();
        assert_eq!(
            store.active_account_id(),
            Some(AccountId::new("1001").unwrap())
        );
        let jp_meta = store.resolve(Some("jp")).unwrap();
        assert_eq!(jp_meta.alias.as_deref(), Some("jp"));
        assert_eq!(jp_meta.name, "Bob JP");
        assert_eq!(jp_meta.store_front, "143462-9,29");
        assert_eq!(jp_meta.pod.as_deref(), Some("14"));
        assert_eq!(
            store
                .load_account(&AccountId::new("2002").unwrap())
                .unwrap()
                .unwrap()
                .password_token,
            "jp-new-tok"
        );

        // `switch_active` and `set_alias` must work even when the native keyring is locked!
        native.set_failing(true);
        store
            .switch_active(&AccountId::new("2002").unwrap())
            .unwrap();
        assert_eq!(
            store.active_account_id(),
            Some(AccountId::new("2002").unwrap())
        );

        let conflict = store
            .set_alias(
                &AccountId::new("2002").unwrap(),
                Some(ProfileAlias::new("us").unwrap()),
            )
            .unwrap_err();
        assert!(conflict.to_string().contains("already in use"));

        let renamed = store
            .set_alias(
                &AccountId::new("2002").unwrap(),
                Some(ProfileAlias::new("japan").unwrap()),
            )
            .unwrap();
        assert_eq!(renamed.alias.as_deref(), Some("japan"));

        let cleared = store
            .set_alias(&AccountId::new("2002").unwrap(), None)
            .unwrap();
        assert!(cleared.alias.is_none());
    }

    #[test]
    fn native_failure_falls_back_per_account_file_and_recovers_on_next_write() {
        let dir = TempDir::new("fallback");
        let native = Arc::new(MockNative::failing());
        let store =
            AccountStore::open_with_native(&dir.0, StoreMode::Auto, Arc::clone(&native)).unwrap();

        let acc = make_account("555", "fallback@example.com", "Fallback", "143441");
        let id = AccountId::new("555").unwrap();
        let out = store.upsert_login(&acc, None, true).unwrap();
        let cred_file = account_credentials_file(&dir.0, &id);
        assert_eq!(out.location, StoreLocation::File(cred_file.clone()));
        assert_eq!(store.credential_store_label(&id), "file");
        assert!(cred_file.exists());

        // When native recovers, re-saving migrates back to native and removes the fallback file.
        native.set_failing(false);
        let out2 = store.upsert_login(&acc, None, true).unwrap();
        assert_eq!(out2.location, StoreLocation::Native);
        assert!(!cred_file.exists());
        assert_eq!(store.credential_store_label(&id), "native");
    }

    #[test]
    fn selector_resolves_email_dsid_alias_unique_country_and_rejects_ambiguous_country() {
        let dir = TempDir::new("selector");
        let native = Arc::new(MockNative::default());
        let store = AccountStore::open_with_native(&dir.0, StoreMode::Auto, native).unwrap();

        let us1 = make_account("101", "Alice@Example.com", "Alice", "143441-1,29");
        let jp1 = make_account("202", "Bob@Example.jp", "Bob", "143462-9,29");
        let gb1 = make_account("303", "Carol@Example.co.uk", "Carol", "143444-2,29");

        store
            .upsert_login(&us1, Some(ProfileAlias::new("work").unwrap()), true)
            .unwrap();
        store.upsert_login(&jp1, None, false).unwrap();
        store
            .upsert_login(&gb1, Some(ProfileAlias::new("uk").unwrap()), false)
            .unwrap();

        // Case-insensitive email
        assert_eq!(
            store
                .resolve(Some("ALICE@example.com"))
                .unwrap()
                .id
                .as_str(),
            "101"
        );
        // Exact DSID
        assert_eq!(store.resolve(Some("202")).unwrap().id.as_str(), "202");
        // Case-insensitive alias
        assert_eq!(store.resolve(Some("WORK")).unwrap().id.as_str(), "101");
        assert_eq!(store.resolve(Some("UK")).unwrap().id.as_str(), "303");
        // Unique country code (no alias `"jp"` exists, only one JP storefront account)
        assert_eq!(store.resolve(Some("jp")).unwrap().id.as_str(), "202");
        assert_eq!(store.resolve(Some("JP")).unwrap().id.as_str(), "202");
        assert_eq!(store.resolve(Some("gb")).unwrap().id.as_str(), "303");

        // Add a second US account -> `"us"` country code becomes ambiguous!
        let us2 = make_account("102", "Dave@Example.com", "Dave", "143441-1,29");
        store.upsert_login(&us2, None, false).unwrap();

        let ambig = store.resolve(Some("US")).unwrap_err().to_string();
        assert!(ambig.contains("ambiguous country code 'US'"));
        assert!(ambig.contains("Alice@Example.com"));
        assert!(ambig.contains("Dave@Example.com"));

        // If one account explicitly takes the alias `"us"`, exact alias match wins without ambiguity!
        store
            .set_alias(
                &AccountId::new("102").unwrap(),
                Some(ProfileAlias::new("us").unwrap()),
            )
            .unwrap();
        assert_eq!(store.resolve(Some("US")).unwrap().id.as_str(), "102");
    }

    #[test]
    fn revoke_active_falls_back_to_most_recently_used_and_prevents_legacy_zombie_resurrection() {
        let dir = TempDir::new("revoke");
        let native = Arc::new(MockNative::default());
        let store =
            AccountStore::open_with_native(&dir.0, StoreMode::Auto, Arc::clone(&native)).unwrap();

        let acc1 = make_account("111", "a@example.com", "A", "143441");
        let acc2 = make_account("222", "b@example.jp", "B", "143462");
        let acc3 = make_account("333", "c@example.co.uk", "C", "143444");

        store.upsert_login(&acc1, None, true).unwrap();
        store.upsert_login(&acc2, None, true).unwrap();
        // Touch `111` so `111` has a newer `last_used_at_unix` than `222`!
        store
            .switch_active(&AccountId::new("111").unwrap())
            .unwrap();
        // Now log in `333` as active.
        store.upsert_login(&acc3, None, true).unwrap();
        assert_eq!(
            store.active_account_id(),
            Some(AccountId::new("333").unwrap())
        );

        // Seed a cookie file for `333` AND plant a stale legacy `"account"` key + `credentials.json`
        // to test anti-zombie cleanup.
        let id3 = AccountId::new("333").unwrap();
        let cookies3 = store.cookie_path_for(&id3);
        write_private_atomic(&cookies3, b"cookies-333").unwrap();
        native.insert_raw(LEGACY_ACCOUNT_KEY, &serde_json::to_string(&acc3).unwrap());
        write_private_atomic(
            &legacy_credentials_file(&dir.0),
            serde_json::to_string(&acc3).unwrap().as_bytes(),
        )
        .unwrap();

        let outcome = store.revoke(&id3).unwrap();
        assert!(outcome.was_active);
        assert_eq!(
            outcome.new_active.as_ref().map(|m| m.id.as_str()),
            Some("111"),
            "must fall back to acc1 (most recently switched to) rather than acc2"
        );
        assert_eq!(
            store.active_account_id(),
            Some(AccountId::new("111").unwrap())
        );
        assert!(!cookies3.exists());
        assert!(!store.account_dir(&id3).exists());
        assert!(native.get(&account_keyring_key(&id3)).is_none());

        // Revoke remaining accounts and verify re-opening does NOT resurrect any zombie account.
        let count = store.revoke_all().unwrap();
        assert_eq!(count, 2);
        assert!(native.get(LEGACY_ACCOUNT_KEY).is_none());
        assert!(!legacy_credentials_file(&dir.0).exists());
        assert!(store.list().is_empty());
        assert!(store.active_account_id().is_none());

        let reopened =
            AccountStore::open_with_native(&dir.0, StoreMode::Auto, Arc::clone(&native)).unwrap();
        assert!(reopened.list().is_empty());
    }

    #[test]
    fn rejects_higher_schema_version_with_upgrade_message() {
        let dir = TempDir::new("schema-v2");
        let future_json = r#"{
  "schema_version": 2,
  "active_account_id": "111",
  "accounts": []
}"#;
        std::fs::write(dir.0.join(ACCOUNTS_FILE_NAME), future_json).unwrap();

        let native = Arc::new(MockNative::default());
        let err = AccountStore::open_with_native(&dir.0, StoreMode::Auto, native)
            .err()
            .expect("schema_version 2 must fail");
        let msg = err.to_string();
        assert!(msg.contains("schema_version 2"));
        assert!(msg.contains("upgrade"));
    }

    #[test]
    fn concurrent_upserts_across_store_instances_preserve_all_accounts() {
        let dir = TempDir::new("concurrent");
        let native = Arc::new(MockNative::default());
        let workers = 8usize;
        let barrier = Arc::new(Barrier::new(workers));
        let mut handles = Vec::new();

        for i in 0..workers {
            let d = dir.0.clone();
            let n = Arc::clone(&native);
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let store = AccountStore::open_with_native(&d, StoreMode::Auto, n).unwrap();
                let dsid = format!("{}", 10000 + i);
                let email = format!("user{i}@example.com");
                let alias = ProfileAlias::new(&format!("acct{i}")).unwrap();
                let acc = make_account(&dsid, &email, &format!("User {i}"), "143441");
                b.wait();
                store.upsert_login(&acc, Some(alias), true).unwrap();
            }));
        }

        for h in handles {
            h.join().unwrap();
        }

        let verifier = AccountStore::open_with_native(&dir.0, StoreMode::Auto, native).unwrap();
        assert_eq!(verifier.list().len(), workers);
        assert!(verifier.active_account_id().is_some());
    }

    #[test]
    fn account_selector_parse_classifies_boundaries_and_rejects_legacy_empty_dsid() {
        assert_eq!(
            AccountSelector::parse("  User@Example.COM ").unwrap(),
            AccountSelector::Email("user@example.com".into())
        );
        assert_eq!(
            AccountSelector::parse("16530326235").unwrap(),
            AccountSelector::Dsid("16530326235".into())
        );
        assert_eq!(
            AccountSelector::parse("us-work").unwrap(),
            AccountSelector::AliasOrCountry("us-work".into())
        );
        assert!(AccountSelector::parse("   ").is_err());

        // Legacy account with empty DSID is rejected gracefully without writing empty `accounts.json`.
        let dir = TempDir::new("empty-dsid");
        let legacy = make_account("", "Legacy.User@Example.com", "Legacy", "143441");
        let native = Arc::new(MockNative::holding(LEGACY_ACCOUNT_KEY, &legacy));
        let store = AccountStore::open_with_native(&dir.0, StoreMode::Auto, native).unwrap();
        assert!(store.list().is_empty());
        assert!(store.active_account_id().is_none());
        assert!(!store.accounts_file().exists());

        // Revoking a non-active account keeps `active_account_id` unchanged.
        let first = make_account("1010", "first@example.com", "First", "143441");
        let second = make_account("4242", "second@example.jp", "Second", "143462");
        let out_first = store.upsert_login(&first, None, true).unwrap();
        store.upsert_login(&second, None, false).unwrap();
        let rev = store.revoke(&AccountId::new("4242").unwrap()).unwrap();
        assert!(!rev.was_active);
        assert!(rev.new_active.is_none());
        assert_eq!(store.active_account_id(), Some(out_first.metadata.id));
    }

    #[test]
    fn corrupt_or_unreadable_legacy_v040_cookies_do_not_abort_credential_migration() {
        // 1. Corrupt `cookies.json` content: credentials and `accounts.json` still migrate cleanly,
        //    and no corrupt `accounts/<id>/cookies.json` is written.
        let dir = TempDir::new("corrupt-legacy-cookies");
        let legacy = make_account("777888999", "cookietest@example.com", "Cookie", "143441");
        write_private_atomic(
            &legacy_credentials_file(&dir.0),
            serde_json::to_string(&legacy).unwrap().as_bytes(),
        )
        .unwrap();
        let legacy_cookies = dir.0.join("cookies.json");
        std::fs::write(&legacy_cookies, b"{corrupt-not-cookie-store-json").unwrap();

        let native = Arc::new(MockNative::default());
        let store = AccountStore::open_with_native(&dir.0, StoreMode::File, native).unwrap();
        let id = AccountId::new("777888999").unwrap();
        assert_eq!(store.active_account_id(), Some(id.clone()));
        assert!(store.accounts_file().is_file());
        assert!(account_credentials_file(&dir.0, &id).is_file());
        assert!(
            !store.cookie_path_for(&id).exists(),
            "corrupt legacy cookies.json must not be copied into per-account cookies.json"
        );
        assert!(!legacy_cookies.exists());

        // 2. Unreadable `cookies.json` (directory in place of file, so `std::fs::read` fails with I/O error):
        //    migration still commits credentials and `accounts.json`.
        let dir2 = TempDir::new("unreadable-legacy-cookies");
        write_private_atomic(
            &legacy_credentials_file(&dir2.0),
            serde_json::to_string(&legacy).unwrap().as_bytes(),
        )
        .unwrap();
        std::fs::create_dir_all(dir2.0.join("cookies.json")).unwrap();

        let native2 = Arc::new(MockNative::default());
        let store2 = AccountStore::open_with_native(&dir2.0, StoreMode::File, native2).unwrap();
        assert_eq!(store2.active_account_id(), Some(id.clone()));
        assert!(store2.accounts_file().is_file());
        assert!(!store2.cookie_path_for(&id).exists());
    }

    #[test]
    fn corrupt_v040_legacy_degrades_gracefully_without_creating_empty_accounts_json() {
        // 1. Malformed legacy `credentials.json` on disk.
        let dir = TempDir::new("corrupt-legacy-file");
        std::fs::write(legacy_credentials_file(&dir.0), b"{broken-legacy-json").unwrap();
        let native = Arc::new(MockNative::default());
        let store = AccountStore::open_with_native(&dir.0, StoreMode::File, native).unwrap();
        assert!(store.list().is_empty());
        assert!(store.active_account_id().is_none());
        assert!(
            !store.accounts_file().exists(),
            "must never write an empty accounts.json when legacy migration degrades"
        );

        // 2. Malformed legacy keyring entry + invalid empty-DSID/empty-email legacy record.
        let dir2 = TempDir::new("corrupt-legacy-native");
        let native2 = Arc::new(MockNative::default());
        native2.insert_raw(LEGACY_ACCOUNT_KEY, "not-json");
        let store2 =
            AccountStore::open_with_native(&dir2.0, StoreMode::Auto, Arc::clone(&native2)).unwrap();
        assert!(store2.list().is_empty());
        assert!(!store2.accounts_file().exists());

        let blank = make_account("  ", "  ", "Blank", "143441");
        native2.insert_raw(LEGACY_ACCOUNT_KEY, &serde_json::to_string(&blank).unwrap());
        let store3 = AccountStore::open_with_native(&dir2.0, StoreMode::Auto, native2).unwrap();
        assert!(store3.list().is_empty());
        assert!(!store3.accounts_file().exists());
    }

    #[test]
    fn revoke_aborts_before_updating_index_on_locked_keyring_and_revoke_all_deduplicates_orphans() {
        let dir = TempDir::new("revoke-order-and-orphans");
        let native = Arc::new(MockNative::default());
        let store =
            AccountStore::open_with_native(&dir.0, StoreMode::Auto, Arc::clone(&native)).unwrap();

        let acc1 = make_account("1001", "a@example.com", "A", "143441");
        let acc2 = make_account("2002", "b@example.jp", "B", "143462");
        store.upsert_login(&acc1, None, true).unwrap();
        store.upsert_login(&acc2, None, false).unwrap();

        let id1 = AccountId::new("1001").unwrap();
        let id2 = AccountId::new("2002").unwrap();
        // Lock the keyring (no fallback file exists for `1001` or `2002`).
        native.set_failing(true);
        let err = store
            .revoke(&id1)
            .expect_err("revoke must fail when native keyring delete fails without fallback file");
        assert!(err.to_string().contains("account:1001"));
        // `accounts.json` must remain intact because secret deletion runs BEFORE index write!
        assert_eq!(store.list().len(), 2);
        assert_eq!(store.active_account_id(), Some(id1.clone()));

        // `revoke_all` with locked keyring must also preserve failed native accounts in `accounts.json`
        // (while still cleaning any file-backed account whose secret can be removed).
        let acc3 = make_account("3003", "c@example.uk", "C", "143444");
        store.upsert_login(&acc3, None, false).unwrap(); // falls back to file while native fails
        let id3 = AccountId::new("3003").unwrap();
        assert!(store.list().len() == 3);

        let err_all = store
            .revoke_all()
            .expect_err("revoke_all must return Err when native keyring secrets cannot be deleted");
        assert!(err_all.to_string().contains("account:1001"));
        let remaining_ids: Vec<AccountId> = store.list().into_iter().map(|m| m.id).collect();
        assert_eq!(
            remaining_ids,
            vec![id1.clone(), id2],
            "failed native accounts stay indexed for retry, while file-backed 3003 was cleanly removed"
        );
        assert!(!account_credentials_file(&dir.0, &id3).exists());

        // Unlock keyring. Leave an extra file inside `accounts/1001/` so `remove_dir` in the
        // registered loop leaves `accounts/1001/` on disk, and also create a genuine orphan `accounts/9999/`.
        native.set_failing(false);
        std::fs::create_dir_all(store.account_dir(&id1)).unwrap();
        std::fs::write(store.account_dir(&id1).join("keep.tmp"), b"x").unwrap();

        let orphan_id = AccountId::new("9999").unwrap();
        std::fs::create_dir_all(store.account_dir(&orphan_id)).unwrap();
        write_private_atomic(&store.cookie_path_for(&orphan_id), b"orphan-cookies").unwrap();

        // Reset delete counters by inspecting delta around `revoke_all()`.
        let before_1001 = native.delete_count("account:1001");
        let before_2002 = native.delete_count("account:2002");
        let before_9999 = native.delete_count("account:9999");

        let removed = store.revoke_all().unwrap();
        assert_eq!(removed, 2);
        assert_eq!(
            native.delete_count("account:1001") - before_1001,
            1,
            "registered account directory left on disk must not be deleted a second time in orphan sweep"
        );
        assert_eq!(native.delete_count("account:2002") - before_2002, 1);
        assert_eq!(
            native.delete_count("account:9999") - before_9999,
            1,
            "genuine orphan directory must still be swept"
        );
        assert!(!store.account_dir(&orphan_id).exists());
    }

    #[test]
    fn first_login_with_no_switch_activates_automatically_and_resolve_propagates_corrupt_index() {
        let dir = TempDir::new("first-no-switch");
        let native = Arc::new(MockNative::default());
        let store =
            AccountStore::open_with_native(&dir.0, StoreMode::Auto, Arc::clone(&native)).unwrap();

        let acc1 = make_account("1001", "first@example.com", "First", "143441");
        let acc2 = make_account("2002", "second@example.jp", "Second", "143462");

        // First login with `set_active = false` (`--no-switch`) still becomes active!
        let out1 = store.upsert_login(&acc1, None, false).unwrap();
        assert!(out1.active);
        assert_eq!(
            store.active_account_id(),
            Some(AccountId::new("1001").unwrap())
        );

        // Second login with `set_active = false` preserves `1001` as active.
        let out2 = store.upsert_login(&acc2, None, false).unwrap();
        assert!(!out2.active);
        assert_eq!(
            store.active_account_id(),
            Some(AccountId::new("1001").unwrap())
        );

        // Corrupting `accounts.json` on disk: `list()` / `summaries()` / `active_account_id()`
        // degrade without panicking, while `resolve()` propagates `Err` (no stale RwLock cache).
        std::fs::write(store.accounts_file(), b"{corrupt").unwrap();
        assert!(store.list().is_empty());
        assert!(store.summaries().is_empty());
        assert!(store.active_account_id().is_none());
        assert!(store.resolve(None).is_err());
        assert!(store.resolve(Some("1001")).is_err());
    }
}
