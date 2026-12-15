use anyhow::{Context, Result};

use ipatool_core::api;
use ipatool_core::client::AppleClient;
use ipatool_core::model::storefront::country_code_from_store_front;
use ipatool_core::model::{Account, Platform};

use super::{accept_terms_or_reauth, app_not_found_error, terms_opt_in_error};

const MAX_PURCHASE_ROUNDS: usize = 4;

pub async fn purchase(
    client: &AppleClient,
    bundle_identifier: &str,
    platform: Platform,
    account: &Account,
    accept_terms: bool,
    _format: crate::output::OutputFormat,
) -> Result<()> {
    let country = country_code_from_store_front(&account.store_front).unwrap_or("US");

    let app = api::lookup::lookup(client, bundle_identifier, country, platform)
        .await
        .with_context(|| {
            format!(
                "lookup failed for bundle identifier {bundle_identifier} ({}) in storefront {country}",
                platform.display_name()
            )
        })?
        .ok_or_else(|| app_not_found_error(bundle_identifier, country))?;

    eprintln!(
        "Purchasing {} (app id: {}, platform: {})",
        app.name,
        app.id,
        platform.display_name()
    );

    let mut account = account.clone();
    let mut terms_accepted = false;

    for attempt in 0..MAX_PURCHASE_ROUNDS {
        match api::purchase::purchase_with_platform(client, app.id, &account, platform).await {
            Ok(()) => {
                eprintln!("Done");
                return Ok(());
            }
            Err(e) if e.is_terms_acceptance_required() => {
                if !accept_terms {
                    return Err(terms_opt_in_error());
                }
                if terms_accepted {
                    return Err(e).context("Apple still requires accepting the App Store terms");
                }
                eprintln!("Accepting the current App Store terms...");
                let version = accept_terms_or_reauth(client, &mut account).await?;
                eprintln!("Accepted App Store terms (version {version})");
                terms_accepted = true;
            }
            Err(e) if e.is_token_expired() && attempt + 1 < MAX_PURCHASE_ROUNDS => {
                eprintln!("Token expired, re-authenticating...");
                account = super::reauth_or_fail(client, &account).await?;
            }
            Err(e) => return Err(e).context("purchase failed"),
        }
    }

    anyhow::bail!("purchase did not complete after {MAX_PURCHASE_ROUNDS} attempts")
}
