use anyhow::{Context, Result};

use ipatool_core::api;
use ipatool_core::client::AppleClient;
use ipatool_core::model::storefront::country_code_from_store_front;
use ipatool_core::model::{Account, Platform};

use super::{app_not_found_error, purchase_with_recovery};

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
    purchase_with_recovery(client, app.id, platform, &mut account, accept_terms).await?;

    eprintln!("Done");
    Ok(())
}
