#![allow(clippy::too_many_arguments)]

use anyhow::{Context, Result, bail};

use ipatool_core::api;
use ipatool_core::api::purchases::MAX_PURCHASES_LIMIT;
use ipatool_core::client::AppleClient;
use ipatool_core::model::{Account, Platform};

use super::reauth_or_fail;
use crate::output::{self, OutputFormat};

const MAX_PURCHASES_ATTEMPTS: u32 = 3;

pub async fn list(
    client: &AppleClient,
    platform: Option<Platform>,
    search: Option<&str>,
    page: usize,
    limit: usize,
    all: bool,
    account: &Account,
    format: OutputFormat,
) -> Result<()> {
    if page == 0 {
        bail!("--page must be greater than 0");
    }
    if !all {
        if limit == 0 {
            bail!("--limit must be greater than 0");
        }
        if limit > MAX_PURCHASES_LIMIT {
            bail!("--limit must not exceed {MAX_PURCHASES_LIMIT} (or pass --all)");
        }
    }

    let mut account = account.clone();
    let mut all_apps = None;
    let mut last_error = None;

    for attempt in 0..MAX_PURCHASES_ATTEMPTS {
        match api::purchases::list_all_purchases(client, &account).await {
            Ok(apps) => {
                all_apps = Some(apps);
                break;
            }
            Err(e) if e.is_token_expired() && attempt + 1 < MAX_PURCHASES_ATTEMPTS => {
                last_error = Some(e.to_string());
                eprintln!(
                    "Token expired, re-authenticating (attempt {})...",
                    attempt + 1
                );
                account = reauth_or_fail(client, &account).await?;
            }
            Err(e) => return Err(e).context("failed to list purchased apps"),
        }
    }

    let all_apps = all_apps.with_context(|| {
        last_error.map_or_else(
            || "failed to list purchased apps after retries".to_string(),
            |e| format!("failed to list purchased apps after retries: {e}"),
        )
    })?;

    let effective_limit = if all { None } else { Some(limit) };
    let result = api::purchases::filter_and_paginate_purchases(
        &all_apps,
        platform,
        search,
        page,
        effective_limit,
    );

    match format {
        OutputFormat::Text => {
            if result.apps.is_empty() {
                eprintln!("No purchased apps found");
            } else {
                eprintln!(
                    "Purchased apps (showing {} of {}, page {}):",
                    result.count, result.total_count, result.page
                );
                output::print_purchased_apps(&result.apps);
            }
        }
        OutputFormat::Json => output::print_json(&result),
    }

    Ok(())
}
