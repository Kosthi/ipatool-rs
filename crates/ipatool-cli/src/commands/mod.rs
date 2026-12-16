pub mod auth;
pub mod completions;
pub mod download;
pub mod install;
pub mod purchase;
pub mod purchases;
pub mod search;
pub mod version;

use anyhow::{Context, Result};

use ipatool_core::account_store::AccountStore;
use ipatool_core::api;
use ipatool_core::client::AppleClient;
use ipatool_core::error::{ClientError, IpaError, StoreError};
use ipatool_core::model::storefront::country_code_from_store_front;
use ipatool_core::model::{Account, AccountId, AccountMetadata, Platform};

#[derive(Debug)]
pub struct RegionOrAccountHintError(pub String);

impl std::fmt::Display for RegionOrAccountHintError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RegionOrAccountHintError {}

pub async fn reauth_or_fail(
    client: &AppleClient,
    store: &AccountStore,
    account_id: &AccountId,
    account: &Account,
) -> Result<Account> {
    let new_account = ipatool_core::api::reauth::reauthenticate(client, account)
        .await
        .context("re-authentication failed")?;
    let location = store
        .update_refreshed_account(account_id, &new_account)
        .context("failed to store refreshed credentials")?;
    eprintln!("Re-authenticated as {}", new_account.name);
    if let ipatool_core::credential::StoreLocation::File(path) = location {
        eprintln!("Refreshed credentials saved to {}", path.display());
    }
    Ok(new_account)
}

/// Maps a re-authentication [`anyhow::Error`] into a [`ClientError`] for resumable download URL
/// refresh callbacks:
/// - preserves [`StoreError`] variants (fatal auth/license errors abort immediately; transient store
///   errors remain retryable);
/// - keeps transient HTTP failures retryable (`UnexpectedResponse`);
/// - turns permanent local/credential failures (missing password, revoked account, locked keyring)
///   into fatal `ReauthFailed` errors with the underlying cause chain preserved.
pub(crate) fn map_reauth_error_for_refresh(err: anyhow::Error) -> ClientError {
    for cause in err.chain() {
        if let Some(ClientError::Store(store_err)) = cause.downcast_ref::<ClientError>() {
            return ClientError::Store(store_err.clone());
        }
        if let Some(store_err) = cause.downcast_ref::<StoreError>() {
            return ClientError::Store(store_err.clone());
        }
        if cause
            .downcast_ref::<ClientError>()
            .is_some_and(|ce| matches!(ce, ClientError::Http(_)))
        {
            return ClientError::UnexpectedResponse(format!("{err:#}"));
        }
    }
    ClientError::ReauthFailed(format!("{err:#}"))
}

/// Runs a purchase for an app, allowing at most one re-authentication and one
/// opt-in acceptance of Apple's terms across the whole flow.
#[allow(clippy::too_many_arguments)]
pub async fn purchase_with_recovery(
    client: &AppleClient,
    store: &AccountStore,
    account_id: &AccountId,
    app_id: i64,
    platform: Platform,
    account: &mut Account,
    accept_terms: bool,
) -> Result<()> {
    let mut reauthed = false;
    let mut terms_accepted = false;

    loop {
        match ipatool_core::api::purchase::purchase_with_platform(client, app_id, account, platform)
            .await
        {
            Ok(()) => return Ok(()),
            Err(e) if e.is_terms_acceptance_required() => {
                if !accept_terms {
                    return Err(terms_opt_in_error());
                }
                if terms_accepted {
                    return Err(e).context("Apple still requires accepting the App Store terms");
                }
                eprintln!("Accepting the current App Store terms...");
                match ipatool_core::api::purchase::accept_terms(client, account).await {
                    Ok(version) => {
                        eprintln!("Accepted App Store terms (version {version})");
                        terms_accepted = true;
                    }
                    Err(e) if e.is_token_expired() && !reauthed => {
                        eprintln!("Token expired, re-authenticating...");
                        let renewed = reauth_or_fail(client, store, account_id, account).await?;
                        *account = renewed;
                        reauthed = true;
                    }
                    Err(e) => return Err(e).context("failed to accept App Store terms"),
                }
            }
            Err(e) if e.is_token_expired() && !reauthed => {
                eprintln!("Token expired, re-authenticating...");
                let renewed = reauth_or_fail(client, store, account_id, account).await?;
                *account = renewed;
                reauthed = true;
            }
            Err(e) => return Err(e).context("purchase failed"),
        }
    }
}

/// The message shown when Apple blocks a purchase behind a terms update and the
/// caller did not opt in to accepting it.
pub fn terms_opt_in_error() -> anyhow::Error {
    anyhow::anyhow!(
        "Apple requires accepting the updated App Store terms before this purchase can \
         complete; re-run with --accept-terms to accept them"
    )
}

pub fn app_not_found_error(bundle_identifier: &str, country: &str) -> anyhow::Error {
    RegionOrAccountHintError(format!(
        "app not found for bundle identifier {bundle_identifier} in storefront {country}; check -b/--bundle-identifier"
    ))
    .into()
}

/// Resolves an App ID from `--app-id` or `--bundle-identifier`, falling back to
/// the signed-in account's purchase history when a delisted app is no longer
/// returned by the public iTunes Lookup API.
#[allow(clippy::too_many_arguments)]
pub async fn resolve_app_id_or_purchased(
    client: &AppleClient,
    store: &AccountStore,
    account_id: &AccountId,
    app_id: Option<i64>,
    bundle_identifier: Option<&str>,
    platform: Platform,
    account: &mut Account,
    missing_flags_msg: &'static str,
    log_found: bool,
) -> Result<i64> {
    if let Some(id) = app_id {
        return Ok(id);
    }

    let bid = bundle_identifier.ok_or_else(|| anyhow::anyhow!(missing_flags_msg))?;
    let country = country_code_from_store_front(&account.store_front).unwrap_or("US");

    if let Some(app) = api::lookup::lookup(client, bid, country, platform)
        .await
        .with_context(|| {
            format!(
                "lookup failed for bundle identifier {bid} ({}) in storefront {country}",
                platform.display_name()
            )
        })?
    {
        if log_found {
            eprintln!(
                "Found: {} (app id: {}, platform: {})",
                app.name,
                app.id,
                platform.display_name()
            );
        }
        return Ok(app.id);
    }

    eprintln!(
        "Not found in public {country} storefront; checking account purchase history for delisted app..."
    );
    let owned = match api::purchases::find_purchased_app_by_bundle_id(
        client,
        account,
        bid,
        Some(platform),
    )
    .await
    {
        Err(e) if e.is_token_expired() => {
            eprintln!("Token expired, re-authenticating...");
            *account = reauth_or_fail(client, store, account_id, account).await?;
            api::purchases::find_purchased_app_by_bundle_id(client, account, bid, Some(platform))
                .await
        }
        other => other,
    }
    .with_context(|| {
        format!(
            "{bid} was not found in the public {country} storefront, and querying account purchase history failed"
        )
    })?;

    if let Some(purchased) = owned {
        eprintln!(
            "Found in purchased library: {} (app id: {})",
            purchased.name, purchased.id
        );
        return Ok(purchased.id);
    }

    Err(app_not_found_error(bid, country))
}

pub fn is_empty_song_list_error(error: &ClientError) -> bool {
    matches!(error, ClientError::UnexpectedResponse(msg) if msg == "empty songList")
}

pub fn version_not_found_error(
    version_id: &str,
    app_id: i64,
    bundle_identifier: Option<&str>,
) -> anyhow::Error {
    let target = match bundle_identifier {
        Some(bid) => format!("{bid} (app id: {app_id})"),
        None => format!("app id {app_id}"),
    };
    let list_hint = match bundle_identifier {
        Some(bid) => format!("ipatool version list -b {bid}"),
        None => format!("ipatool version list -i {app_id}"),
    };

    RegionOrAccountHintError(format!(
        "version id {version_id} was not found for {target}; run `{list_hint}` to see available versions"
    ))
    .into()
}

pub fn is_region_or_ownership_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        if cause.downcast_ref::<RegionOrAccountHintError>().is_some() {
            return true;
        }
        if let Some(ipa_err) = cause.downcast_ref::<IpaError>() {
            return matches!(ipa_err, IpaError::AppNotFound(_))
                || matches!(ipa_err, IpaError::Client(ce) if is_client_region_or_ownership_error(ce));
        }
        if let Some(client_err) = cause.downcast_ref::<ClientError>() {
            return is_client_region_or_ownership_error(client_err);
        }
        if let Some(store_err) = cause.downcast_ref::<StoreError>() {
            return is_store_region_or_ownership_error(store_err);
        }
        false
    })
}

fn is_client_region_or_ownership_error(err: &ClientError) -> bool {
    match err {
        ClientError::Store(store_err) => is_store_region_or_ownership_error(store_err),
        other => is_empty_song_list_error(other),
    }
}

fn is_store_region_or_ownership_error(err: &StoreError) -> bool {
    match err {
        StoreError::LicenseNotFound
        | StoreError::PurchaseFailed
        | StoreError::TemporarilyUnavailable => true,
        StoreError::Unknown { message, .. } => {
            let lower = message.to_ascii_lowercase();
            lower.contains("not available") || lower.contains("store")
        }
        _ => false,
    }
}

pub fn format_cross_region_account_hint(
    accounts: &[AccountMetadata],
    current_account_id: Option<&AccountId>,
    explicit_account: bool,
) -> Option<String> {
    if explicit_account {
        return None;
    }
    let others: Vec<&AccountMetadata> = accounts
        .iter()
        .filter(|a| Some(&a.id) != current_account_id)
        .collect();
    if others.is_empty() {
        return None;
    }

    let formatted: Vec<String> = others
        .iter()
        .map(|acc| {
            let cc = acc.country_code().unwrap_or("??");
            match acc.alias.as_deref() {
                Some(alias) if !alias.is_empty() => format!("{alias}: {} [{cc}]", acc.email),
                _ => format!("{} [{cc}]", acc.email),
            }
        })
        .collect();

    let placeholder = if others
        .iter()
        .any(|a| a.alias.as_deref().is_some_and(|s| !s.is_empty()))
    {
        "<alias>"
    } else {
        "<email>"
    };

    Some(format!(
        "Tip: other saved accounts are available ({}). Retry with --account {placeholder}.",
        formatted.join(", ")
    ))
}

pub fn maybe_emit_cross_region_hint(
    err: &anyhow::Error,
    store: &AccountStore,
    current_account_id: &AccountId,
    explicit_account: bool,
) {
    if is_region_or_ownership_error(err)
        && let Some(tip) = format_cross_region_account_hint(
            &store.list(),
            Some(current_account_id),
            explicit_account,
        )
    {
        eprintln!("{tip}");
    }
}

#[cfg(test)]
mod tests {
    use ipatool_core::error::ClientError;

    #[test]
    fn empty_song_list_detection_is_exact() {
        let empty = ClientError::UnexpectedResponse("empty songList".into());
        let other = ClientError::UnexpectedResponse("missing songList".into());

        assert!(super::is_empty_song_list_error(&empty));
        assert!(!super::is_empty_song_list_error(&other));
    }

    #[test]
    fn app_not_found_mentions_bundle_storefront_and_flag() {
        let err = super::app_not_found_error("com.example.missing", "US");

        assert_eq!(
            err.to_string(),
            "app not found for bundle identifier com.example.missing in storefront US; check -b/--bundle-identifier"
        );
    }

    #[test]
    fn version_not_found_uses_bundle_specific_hint() {
        let err = super::version_not_found_error("887118712", 432274380, Some("com.zhihu.ios"));

        assert_eq!(
            err.to_string(),
            "version id 887118712 was not found for com.zhihu.ios (app id: 432274380); run `ipatool version list -b com.zhihu.ios` to see available versions"
        );
    }

    #[test]
    fn cross_region_hint_formatting_and_trigger_conditions() {
        use ipatool_core::error::{IpaError, StoreError};
        use ipatool_core::model::{AccountId, AccountMetadata};

        let us_id = AccountId::new("1001").unwrap();
        let jp_id = AccountId::new("2002").unwrap();
        let hk_id = AccountId::new("3003").unwrap();

        let us_meta = AccountMetadata {
            id: us_id.clone(),
            alias: Some("us".into()),
            email: "alice@example.com".into(),
            name: "Alice".into(),
            directory_services_id: "1001".into(),
            store_front: "143441-1,29".into(),
            pod: None,
            created_at_unix: 1,
            last_used_at_unix: 10,
        };
        let jp_meta = AccountMetadata {
            id: jp_id,
            alias: Some("jp".into()),
            email: "bob@example.jp".into(),
            name: "Bob".into(),
            directory_services_id: "2002".into(),
            store_front: "143462-9,29".into(),
            pod: None,
            created_at_unix: 2,
            last_used_at_unix: 20,
        };
        let hk_meta = AccountMetadata {
            id: hk_id,
            alias: None,
            email: "carol@example.hk".into(),
            name: "Carol".into(),
            directory_services_id: "3003".into(),
            store_front: "143463-2,29".into(),
            pod: None,
            created_at_unix: 3,
            last_used_at_unix: 30,
        };

        // 1. Single account -> no hint.
        assert_eq!(
            super::format_cross_region_account_hint(
                std::slice::from_ref(&us_meta),
                Some(&us_id),
                false
            ),
            None
        );

        // 2. Explicit `--account` passed -> suppressed.
        let two = vec![us_meta.clone(), jp_meta.clone()];
        assert_eq!(
            super::format_cross_region_account_hint(&two, Some(&us_id), true),
            None
        );

        // 3. Multiple accounts with alias -> exact tip format.
        assert_eq!(
            super::format_cross_region_account_hint(&two, Some(&us_id), false).as_deref(),
            Some(
                "Tip: other saved accounts are available (jp: bob@example.jp [JP]). Retry with --account <alias>."
            )
        );

        // 4. Multiple accounts where remaining account has no alias -> suggests `<email>`.
        let us_and_hk = vec![us_meta.clone(), hk_meta.clone()];
        assert_eq!(
            super::format_cross_region_account_hint(&us_and_hk, Some(&us_id), false).as_deref(),
            Some(
                "Tip: other saved accounts are available (carol@example.hk [HK]). Retry with --account <email>."
            )
        );

        // 5. Multiple other accounts (with and without alias).
        let all_three = vec![us_meta, jp_meta, hk_meta];
        assert_eq!(
            super::format_cross_region_account_hint(&all_three, Some(&us_id), false).as_deref(),
            Some(
                "Tip: other saved accounts are available (jp: bob@example.jp [JP], carol@example.hk [HK]). Retry with --account <alias>."
            )
        );

        // 6. Error classification: region/ownership errors trigger; unrelated auth/IO errors do not.
        assert!(super::is_region_or_ownership_error(
            &super::app_not_found_error("jp.co.app", "US")
        ));
        assert!(super::is_region_or_ownership_error(
            &super::version_not_found_error("123", 456, None)
        ));
        assert!(super::is_region_or_ownership_error(
            &anyhow::Error::new(ClientError::Store(StoreError::LicenseNotFound))
                .context("license not found")
        ));
        assert!(super::is_region_or_ownership_error(
            &anyhow::Error::new(ClientError::Store(StoreError::PurchaseFailed))
                .context("purchase failed")
        ));
        assert!(super::is_region_or_ownership_error(&anyhow::Error::new(
            IpaError::AppNotFound("jp.co.app".into())
        )));
        assert!(super::is_region_or_ownership_error(&anyhow::Error::new(
            ClientError::UnexpectedResponse("empty songList".into())
        )));

        assert!(!super::is_region_or_ownership_error(&anyhow::Error::new(
            ClientError::Store(StoreError::InvalidCredentials)
        )));
        assert!(!super::is_region_or_ownership_error(&anyhow::anyhow!(
            "either --bundle-identifier or --app-id is required"
        )));
    }

    #[test]
    fn map_reauth_error_for_refresh_preserves_fatal_store_errors_and_real_cause_chain() {
        use ipatool_core::error::{IpaError, StoreError};

        for fatal in [
            StoreError::InvalidCredentials,
            StoreError::AuthCodeRequired,
            StoreError::AccountDisabled,
            StoreError::TermsAcceptanceRequired,
        ] {
            let expected = fatal.to_string();
            let err =
                anyhow::Error::new(ClientError::Store(fatal)).context("re-authentication failed");
            let mapped = super::map_reauth_error_for_refresh(err);
            assert!(mapped.is_unrecoverable_auth());
            assert_eq!(mapped.to_string(), expected);
        }

        // Permanent local/credential failures become fatal `ReauthFailed` with real cause preserved.
        let no_pw = anyhow::Error::new(ClientError::UnexpectedResponse(
            "no stored password for re-auth".into(),
        ))
        .context("re-authentication failed");
        let mapped_no_pw = super::map_reauth_error_for_refresh(no_pw);
        assert!(mapped_no_pw.is_unrecoverable_auth());
        assert!(
            mapped_no_pw
                .to_string()
                .contains("no stored password for re-auth"),
            "unexpected mapped error: {mapped_no_pw}"
        );

        let revoked = anyhow::Error::new(IpaError::Credential(
            "account '1001' is no longer registered".into(),
        ))
        .context("failed to store refreshed credentials");
        let mapped_revoked = super::map_reauth_error_for_refresh(revoked);
        assert!(mapped_revoked.is_unrecoverable_auth());
        assert!(mapped_revoked.to_string().contains("no longer registered"));

        // Transient store errors stay retryable.
        for transient in [StoreError::TemporarilyUnavailable, StoreError::RateLimited] {
            let err = anyhow::Error::new(ClientError::Store(transient))
                .context("re-authentication failed");
            let mapped = super::map_reauth_error_for_refresh(err);
            assert!(!mapped.is_unrecoverable_auth());
            assert!(!mapped.is_token_expired());
        }
    }
}
