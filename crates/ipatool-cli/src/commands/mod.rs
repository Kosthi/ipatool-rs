pub mod auth;
pub mod download;
pub mod install;
pub mod purchase;
pub mod purchases;
pub mod search;
pub mod version;

use anyhow::{Context, Result};

use ipatool_core::api;
use ipatool_core::client::AppleClient;
use ipatool_core::error::ClientError;
use ipatool_core::model::storefront::country_code_from_store_front;
use ipatool_core::model::{Account, Platform};

pub async fn reauth_or_fail(client: &AppleClient, account: &Account) -> Result<Account> {
    let new_account = ipatool_core::api::reauth::reauthenticate(client, account)
        .await
        .context("re-authentication failed")?;
    let location = ipatool_core::credential::store_account(&new_account)
        .context("failed to store refreshed credentials")?;
    eprintln!("Re-authenticated as {}", new_account.name);
    if let ipatool_core::credential::StoreLocation::File(path) = location {
        eprintln!("Refreshed credentials saved to {}", path.display());
    }
    Ok(new_account)
}

/// Runs a purchase for an app, allowing at most one re-authentication and one
/// opt-in acceptance of Apple's terms across the whole flow.
pub async fn purchase_with_recovery(
    client: &AppleClient,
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
                        let renewed = reauth_or_fail(client, account).await?;
                        *account = renewed;
                        reauthed = true;
                    }
                    Err(e) => return Err(e).context("failed to accept App Store terms"),
                }
            }
            Err(e) if e.is_token_expired() && !reauthed => {
                eprintln!("Token expired, re-authenticating...");
                let renewed = reauth_or_fail(client, account).await?;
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
    anyhow::anyhow!(
        "app not found for bundle identifier {bundle_identifier} in storefront {country}; check -b/--bundle-identifier"
    )
}

/// Resolves an App ID from `--app-id` or `--bundle-identifier`, falling back to
/// the signed-in account's purchase history when a delisted app is no longer
/// returned by the public iTunes Lookup API.
pub async fn resolve_app_id_or_purchased(
    client: &AppleClient,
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
    let owned =
        match api::purchases::find_purchased_app_by_bundle_id(client, account, bid, Some(platform))
            .await
        {
            Ok(found) => found,
            Err(e) if e.is_token_expired() => {
                eprintln!("Token expired, re-authenticating...");
                *account = reauth_or_fail(client, account).await?;
                api::purchases::find_purchased_app_by_bundle_id(
                    client,
                    account,
                    bid,
                    Some(platform),
                )
                .await
                .ok()
                .flatten()
            }
            Err(e) => {
                tracing::debug!("purchase history fallback failed ({e}); returning not found");
                None
            }
        };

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

    anyhow::anyhow!(
        "version id {version_id} was not found for {target}; run `{list_hint}` to see available versions"
    )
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
}
