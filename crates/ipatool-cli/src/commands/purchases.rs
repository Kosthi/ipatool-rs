#![allow(clippy::too_many_arguments)]

use anyhow::{Context, Result, bail};

use ipatool_core::account_store::AccountStore;
use ipatool_core::api;
use ipatool_core::client::AppleClient;
use ipatool_core::model::{Account, AccountId, Platform};

use super::{format_cross_region_account_hint, reauth_or_fail};
use crate::output::{self, OutputFormat};

const MAX_REAUTH_RETRIES: u32 = 2;

pub async fn list(
    client: &AppleClient,
    store: &AccountStore,
    account_id: &AccountId,
    platform: Option<Platform>,
    search: Option<&str>,
    page: usize,
    limit: usize,
    all: bool,
    account: &Account,
    explicit_account: bool,
    format: OutputFormat,
) -> Result<()> {
    if platform == Some(Platform::AppleTV) {
        bail!(
            "Apple's purchase history does not tag tvOS apps separately; \
             omit --platform (or use --search) to locate the app, then download with `-i <app-id> -p tvos`"
        );
    }

    let mut account = account.clone();
    let mut reauths = 0u32;
    let all_apps = loop {
        match api::purchases::list_all_purchases(client, &account).await {
            Ok(apps) => break apps,
            Err(e) if e.is_token_expired() && reauths < MAX_REAUTH_RETRIES => {
                reauths += 1;
                eprintln!("Token expired, re-authenticating (attempt {reauths})...");
                account = reauth_or_fail(client, store, account_id, &account).await?;
            }
            Err(e) => return Err(e).context("failed to list purchased apps"),
        }
    };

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
                if let Some(tip) = format_cross_region_account_hint(
                    &store.list(),
                    Some(account_id),
                    explicit_account,
                ) {
                    eprintln!("{tip}");
                }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tvos_filter_bails_with_clear_guidance() {
        let client = AppleClient::new(
            ipatool_core::guid::MachineIdentity {
                guid: "AABBCCDDEEFF".into(),
                hardware_id: vec![0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF],
            },
            None,
            std::env::temp_dir().join("ipatool-rs-test-cache"),
        )
        .unwrap();
        let account = Account {
            email: "user@example.com".into(),
            password_token: "token".into(),
            directory_services_id: "123".into(),
            name: "Test".into(),
            store_front: "143441-1,29".into(),
            pod: None,
            password: None,
        };
        let dir = std::env::temp_dir().join("ipatool-rs-test-purchases-tvos");
        let store =
            AccountStore::open_in_with_mode(&dir, ipatool_core::credential::StoreMode::File)
                .unwrap();
        let account_id = AccountId::new("123").unwrap();
        let err = list(
            &client,
            &store,
            &account_id,
            Some(Platform::AppleTV),
            None,
            1,
            25,
            false,
            &account,
            false,
            OutputFormat::Text,
        )
        .await
        .unwrap_err();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(err.to_string().contains("does not tag tvOS"));
    }
}
