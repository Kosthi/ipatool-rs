use anyhow::{Context, Result};

use ipatool_core::account_store::AccountStore;
use ipatool_core::api;
use ipatool_core::client::AppleClient;
use ipatool_core::model::{AccountId, Platform};

use super::format_cross_region_account_hint;
use crate::output::{OutputFormat, print_apps};

#[allow(clippy::too_many_arguments)]
pub async fn search(
    client: &AppleClient,
    store: &AccountStore,
    current_account_id: Option<&AccountId>,
    term: &str,
    limit: u32,
    platform: Platform,
    country: &str,
    explicit_country_or_account: bool,
    format: OutputFormat,
) -> Result<()> {
    let apps = api::search::search(client, term, country, platform, limit)
        .await
        .context("search failed")?;

    if apps.is_empty() {
        eprintln!("No results found");
        if let Some(tip) = format_cross_region_account_hint(
            &store.list(),
            current_account_id,
            explicit_country_or_account,
        ) {
            eprintln!("{tip}");
        }
    } else {
        print_apps(&apps, format);
    }

    Ok(())
}
