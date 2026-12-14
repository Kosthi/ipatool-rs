#![allow(clippy::too_many_arguments)]

use std::path::PathBuf;

use anyhow::{Context, Result};

use ipatool_core::api;
use ipatool_core::client::AppleClient;
use ipatool_core::ipa::patch;
use ipatool_core::model::storefront::country_code_from_store_front;
use ipatool_core::model::{Account, PackageFormat, Platform};

use super::{
    app_not_found_error, is_empty_song_list_error, reauth_or_fail, version_not_found_error,
};

const MAX_ATTEMPTS: u32 = 3;

pub async fn download(
    client: &AppleClient,
    bundle_identifier: Option<&str>,
    app_id: Option<i64>,
    version_id: Option<&str>,
    output: Option<PathBuf>,
    do_purchase: bool,
    platform: Platform,
    account: &Account,
) -> Result<()> {
    let mut account = account.clone();
    let country = country_code_from_store_front(&account.store_front).unwrap_or("US");

    let resolved_app_id = match app_id {
        Some(id) => id,
        None => {
            let bid = bundle_identifier.ok_or_else(|| {
                anyhow::anyhow!("either --bundle-identifier or --app-id is required")
            })?;
            let app = api::lookup::lookup(client, bid, country, platform)
                .await
                .with_context(|| {
                    format!(
                        "lookup failed for bundle identifier {bid} ({}) in storefront {country}",
                        platform.display_name()
                    )
                })?
                .ok_or_else(|| app_not_found_error(bid, country))?;
            eprintln!(
                "Found: {} (app id: {}, platform: {})",
                app.name,
                app.id,
                platform.display_name()
            );
            app.id
        }
    };

    eprintln!("Requesting download info ({})...", platform.display_name());
    let mut item = None;
    let mut purchase_attempted = false;
    let mut last_download_error = None;

    for attempt in 0..MAX_ATTEMPTS {
        match api::download::get_download_info_for_platform(
            client,
            resolved_app_id,
            &account,
            version_id,
            platform,
        )
        .await
        {
            Ok(i) => {
                item = Some(i);
                break;
            }
            Err(e) if e.is_license_not_found() && do_purchase && !purchase_attempted => {
                last_download_error = Some(e.to_string());
                eprintln!("License not found, purchasing...");
                purchase_for_download(client, resolved_app_id, platform, &mut account).await?;
                purchase_attempted = true;
                eprintln!("Purchase successful");
            }
            Err(e) if e.is_license_not_found() && do_purchase => {
                return Err(e).context("license not found after purchase");
            }
            Err(e) if e.is_token_expired() && attempt + 1 < MAX_ATTEMPTS => {
                last_download_error = Some(e.to_string());
                eprintln!(
                    "Token expired, re-authenticating (attempt {})...",
                    attempt + 1
                );
                account = reauth_or_fail(client, &account).await?;
            }
            Err(e) if e.is_license_not_found() => {
                return Err(e).context("license not found (use --purchase to acquire)");
            }
            Err(e) if version_id.is_some() && is_empty_song_list_error(&e) => {
                return Err(version_not_found_error(
                    version_id.unwrap(),
                    resolved_app_id,
                    bundle_identifier,
                ));
            }
            Err(e) => {
                return Err(e).context("failed to get download info");
            }
        }
    }

    let item = item.with_context(|| {
        last_download_error.map_or_else(
            || "failed to get download info after retries".to_string(),
            |e| format!("failed to get download info after retries: {e}"),
        )
    })?;

    let package_format = item
        .resolved_package_format(platform)
        .context("invalid download package format")?;

    let version = item
        .metadata
        .get("bundleShortVersionString")
        .and_then(|v| v.as_string())
        .unwrap_or("unknown");

    let latest_version_id = item.latest_external_version_id();
    let filename_version = match version_id {
        Some(id) => {
            eprintln!("Downloading version id: {id}");
            id
        }
        None => match latest_version_id.as_deref() {
            Some(id) => {
                eprintln!("Downloading latest version id: {id}");
                id
            }
            None => {
                eprintln!("Downloading latest version");
                "latest"
            }
        },
    };

    let bid = bundle_identifier
        .or_else(|| {
            item.metadata
                .get("softwareVersionBundleId")
                .and_then(|v| v.as_string())
        })
        .unwrap_or("app");
    let ext = package_format.extension();
    let filename = if platform == Platform::IPhone {
        format!("{bid}_{filename_version}_{version}.{ext}")
    } else {
        format!("{bid}_{platform}_{filename_version}_{version}.{ext}")
    };
    let dest = output.unwrap_or_else(|| PathBuf::from(&filename));
    let partial_path = PathBuf::from(format!("{}.partial", dest.display()));

    if partial_path.is_file()
        && let Ok(meta) = std::fs::metadata(&partial_path)
        && meta.len() > 0
    {
        eprintln!(
            "Resuming partial download ({} bytes) at {}",
            meta.len(),
            partial_path.display()
        );
    } else {
        eprintln!("Downloading to {}", partial_path.display());
    }

    let refresh_account = account.clone();
    let refresh_version = version_id
        .map(str::to_string)
        .or_else(|| latest_version_id.clone());
    api::download::download_file_with_refresh(client, &item.url, &partial_path, true, || {
        let acc = refresh_account.clone();
        let ver = refresh_version.clone();
        async move {
            let refreshed = api::download::get_download_info_for_platform(
                client,
                resolved_app_id,
                &acc,
                ver.as_deref(),
                platform,
            )
            .await?;
            Ok(Some(refreshed.url))
        }
    })
    .await
    .context("download failed (partial file kept on disk for automatic resume)")?;

    if package_format == PackageFormat::Ipa {
        eprintln!("Patching IPA...");
    } else {
        eprintln!("Finalizing macOS .pkg package...");
    }
    patch::finalize_downloaded_package(
        &partial_path,
        &dest,
        &item,
        &account.email,
        platform,
        package_format,
    )
    .context("failed to finalize downloaded package")?;

    eprintln!("Saved to {}", dest.display());
    Ok(())
}

async fn purchase_for_download(
    client: &AppleClient,
    app_id: i64,
    platform: Platform,
    account: &mut Account,
) -> Result<()> {
    match api::purchase::purchase_with_platform(client, app_id, account, platform).await {
        Ok(()) => Ok(()),
        Err(e) if e.is_token_expired() => {
            eprintln!("Token expired during purchase, re-authenticating...");
            *account = reauth_or_fail(client, account).await?;
            api::purchase::purchase_with_platform(client, app_id, account, platform)
                .await
                .context("purchase failed after re-auth")
        }
        Err(e) if e.is_license_already_exists() => Ok(()),
        Err(e) => Err(e).context("purchase failed"),
    }
}
