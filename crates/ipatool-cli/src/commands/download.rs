#![allow(clippy::too_many_arguments)]

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use ipatool_core::api;
use ipatool_core::client::AppleClient;
use ipatool_core::ipa::patch;
use ipatool_core::model::storefront::country_code_from_store_front;
use ipatool_core::model::{Account, PackageFormat, Platform};

use super::{
    accept_terms_or_reauth, app_not_found_error, is_empty_song_list_error, reauth_or_fail,
    terms_opt_in_error, version_not_found_error,
};

const MAX_ATTEMPTS: u32 = 3;
const MAX_PURCHASE_ROUNDS: usize = 4;

pub async fn download(
    client: &AppleClient,
    bundle_identifier: Option<&str>,
    app_id: Option<i64>,
    version_id: Option<&str>,
    output: Option<PathBuf>,
    do_purchase: bool,
    accept_terms: bool,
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
                purchase_for_download(
                    client,
                    resolved_app_id,
                    platform,
                    &mut account,
                    accept_terms,
                )
                .await?;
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
    let partial_path = staging_path(output.as_deref(), &filename, filename_version);
    let dest = output.unwrap_or_else(|| PathBuf::from(&filename));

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

    let shared_account = std::sync::Arc::new(tokio::sync::Mutex::new(account));
    let refresh_version = version_id
        .map(str::to_string)
        .or_else(|| latest_version_id.clone());
    api::download::download_file_with_refresh(client, &item.url, &partial_path, true, || {
        let acc_slot = std::sync::Arc::clone(&shared_account);
        let ver = refresh_version.clone();
        async move {
            let acc = acc_slot.lock().await.clone();
            let refreshed = match api::download::get_download_info_for_platform(
                client,
                resolved_app_id,
                &acc,
                ver.as_deref(),
                platform,
            )
            .await
            {
                Ok(info) => info,
                Err(e) if e.is_token_expired() => {
                    let renewed = {
                        let mut guard = acc_slot.lock().await;
                        if !guard.password_token.is_empty()
                            && guard.password_token != acc.password_token
                        {
                            guard.clone()
                        } else {
                            let new_acc = reauth_or_fail(client, &guard).await.map_err(|err| {
                                let is_transient = err
                                    .downcast_ref::<ipatool_core::error::ClientError>()
                                    .is_some_and(|ce| {
                                        matches!(ce, ipatool_core::error::ClientError::Http(_))
                                    });
                                if is_transient {
                                    ipatool_core::error::ClientError::UnexpectedResponse(format!(
                                        "{err:#}"
                                    ))
                                } else {
                                    e
                                }
                            })?;
                            *guard = new_acc.clone();
                            new_acc
                        }
                    };
                    api::download::get_download_info_for_platform(
                        client,
                        resolved_app_id,
                        &renewed,
                        ver.as_deref(),
                        platform,
                    )
                    .await?
                }
                Err(e) => return Err(e),
            };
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
    let email = shared_account.lock().await.email.clone();
    patch::finalize_downloaded_package(
        &partial_path,
        &dest,
        &item,
        &email,
        platform,
        package_format,
    )
    .context("failed to finalize downloaded package")?;

    eprintln!("Saved to {}", dest.display());
    Ok(())
}

/// The `.partial` file a download to `output` (or to `filename`) is staged in. A chosen `-o`
/// path gains the version id, so resuming never splices another build into the file.
fn staging_path(output: Option<&Path>, filename: &str, version_id: &str) -> PathBuf {
    match output {
        Some(dest) => PathBuf::from(format!("{}.{version_id}.partial", dest.display())),
        None => PathBuf::from(format!("{filename}.partial")),
    }
}

async fn purchase_for_download(
    client: &AppleClient,
    app_id: i64,
    platform: Platform,
    account: &mut Account,
    accept_terms: bool,
) -> Result<()> {
    let mut terms_accepted = false;

    for attempt in 0..MAX_PURCHASE_ROUNDS {
        match api::purchase::purchase_with_platform(client, app_id, account, platform).await {
            Ok(()) => return Ok(()),
            Err(e) if e.is_license_already_exists() => return Ok(()),
            Err(e) if e.is_terms_acceptance_required() => {
                if !accept_terms {
                    return Err(terms_opt_in_error());
                }
                if terms_accepted {
                    return Err(e).context("Apple still requires accepting the App Store terms");
                }
                eprintln!("Accepting the current App Store terms...");
                let version = accept_terms_or_reauth(client, account).await?;
                eprintln!("Accepted App Store terms (version {version})");
                terms_accepted = true;
            }
            Err(e) if e.is_token_expired() && attempt + 1 < MAX_PURCHASE_ROUNDS => {
                eprintln!("Token expired during purchase, re-authenticating...");
                let renewed = reauth_or_fail(client, account).await?;
                *account = renewed;
            }
            Err(e) => return Err(e).context("purchase failed"),
        }
    }

    anyhow::bail!("purchase did not complete after {MAX_PURCHASE_ROUNDS} attempts")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staging_path_keeps_builds_of_one_output_apart() {
        assert_eq!(
            staging_path(Some(Path::new("out/app.ipa")), "unused", "123"),
            PathBuf::from("out/app.ipa.123.partial")
        );
        assert_ne!(
            staging_path(Some(Path::new("out/app.ipa")), "unused", "123"),
            staging_path(Some(Path::new("out/app.ipa")), "unused", "456")
        );
        assert_eq!(
            staging_path(None, "com.example_123_1.0.ipa", "123"),
            PathBuf::from("com.example_123_1.0.ipa.partial")
        );
    }
}
