#![allow(clippy::too_many_arguments)]

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use ipatool_core::account_store::AccountStore;
use ipatool_core::api;
use ipatool_core::client::AppleClient;
use ipatool_core::ipa::patch;
use ipatool_core::model::{Account, AccountId, PackageFormat, Platform};

use super::{
    is_empty_song_list_error, map_reauth_error_for_refresh, maybe_emit_cross_region_hint,
    purchase_with_recovery, reauth_or_fail, resolve_app_id_or_purchased, version_not_found_error,
};

const MAX_ATTEMPTS: u32 = 3;

pub async fn download(
    client: &AppleClient,
    store: &AccountStore,
    account_id: &AccountId,
    bundle_identifier: Option<&str>,
    app_id: Option<i64>,
    version_id: Option<&str>,
    output: Option<PathBuf>,
    do_purchase: bool,
    accept_terms: bool,
    platform: Platform,
    account: &Account,
    explicit_account: bool,
) -> Result<()> {
    download_inner(
        client,
        store,
        account_id,
        bundle_identifier,
        app_id,
        version_id,
        output,
        do_purchase,
        accept_terms,
        platform,
        account,
    )
    .await
    .inspect_err(|err| maybe_emit_cross_region_hint(err, store, account_id, explicit_account))
}

async fn download_inner(
    client: &AppleClient,
    store: &AccountStore,
    account_id: &AccountId,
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

    let resolved_app_id = resolve_app_id_or_purchased(
        client,
        store,
        account_id,
        app_id,
        bundle_identifier,
        platform,
        &mut account,
        "either --bundle-identifier or --app-id is required",
        true,
    )
    .await?;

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
                purchase_with_recovery(
                    client,
                    store,
                    account_id,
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
                account = reauth_or_fail(client, store, account_id, &account).await?;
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
    let filename =
        default_output_filename(bid, account_id, filename_version, version, platform, ext);
    let partial_path = staging_path(output.as_deref(), &filename, account_id, filename_version);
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
    let needs_pkg_decrypter =
        package_format == PackageFormat::Pkg && patch::mac_dp_info(&item.sinfs).is_some();
    let agent_ready = AtomicBool::new(!needs_pkg_decrypter);

    let download_fut = async {
        let res = api::download::download_file_with_refresh(
            client,
            &item.url,
            &partial_path,
            true,
            || {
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
                                    let new_acc = reauth_or_fail(client, store, account_id, &guard)
                                        .await
                                        .map_err(map_reauth_error_for_refresh)?;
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
            },
        )
        .await
        .context("download failed (partial file kept on disk for automatic resume)");

        if res.is_ok() && !agent_ready.load(Ordering::Acquire) {
            eprintln!("Initializing macOS .pkg decrypter...");
        }
        res
    };

    // Overlap StoreAgent VM boot with downloading the encrypted macOS `.pkg`.
    // Use `tokio::join!` rather than `try_join!` so a transient decrypter/asset
    // failure never aborts an in-progress multi-GB download (and vice versa).
    let pkg_agent_fut = async {
        let res = if needs_pkg_decrypter {
            patch::open_pkg_decrypter(client, &item)
                .await
                .context("failed to initialize macOS .pkg decrypter")
        } else {
            Ok(None)
        };
        agent_ready.store(true, Ordering::Release);
        res
    };

    let (download_res, pkg_agent_res) = tokio::join!(download_fut, pkg_agent_fut);
    download_res?;
    let pkg_agent = pkg_agent_res?;

    if package_format == PackageFormat::Ipa {
        eprintln!("Patching IPA...");
    } else if pkg_agent.is_some() {
        eprintln!("Decrypting macOS .pkg package...");
    } else {
        eprintln!("Validating macOS .pkg package...");
    }
    let email = shared_account.lock().await.email.clone();
    let is_tty = std::io::stderr().is_terminal();
    let partial_for_finalize = partial_path.clone();
    let dest_for_finalize = dest.clone();
    tokio::task::spawn_blocking(move || {
        let mut last_draw = Instant::now() - Duration::from_secs(1);
        let mut drew_progress = false;
        let res = patch::finalize_downloaded_package_with_progress(
            &partial_for_finalize,
            &dest_for_finalize,
            &item,
            &email,
            platform,
            package_format,
            pkg_agent,
            None,
            |done, total| {
                if !is_tty || total == 0 {
                    return;
                }
                if done == total || last_draw.elapsed() >= Duration::from_millis(120) {
                    last_draw = Instant::now();
                    drew_progress = true;
                    let pct = (done.saturating_mul(100)) / total.max(1);
                    let done_mib = done as f64 / (1024.0 * 1024.0);
                    let total_mib = total as f64 / (1024.0 * 1024.0);
                    eprint!(
                        "\rDecrypting macOS .pkg... {pct:3}% ({done_mib:.1}/{total_mib:.1} MiB)   "
                    );
                    let _ = std::io::stderr().flush();
                }
            },
        );
        if drew_progress {
            eprintln!();
        }
        res
    })
    .await
    .context("package finalizer panicked")?
    .context("failed to finalize downloaded package")?;

    eprintln!("Saved to {}", dest.display());
    Ok(())
}

pub(crate) fn default_output_filename(
    bundle_id: &str,
    account_id: &AccountId,
    version_id: &str,
    version: &str,
    platform: Platform,
    ext: &str,
) -> String {
    let acc = account_id.as_str();
    if platform == Platform::IPhone {
        format!("{bundle_id}_{acc}_{version_id}_{version}.{ext}")
    } else {
        format!("{bundle_id}_{platform}_{acc}_{version_id}_{version}.{ext}")
    }
}

/// The `.partial` file a download to `output` (or to `filename`) is staged in, isolated by
/// immutable `account_id` (and `version_id` for `-o`) so concurrent multi-account CLI downloads
/// never corrupt each other's `.partial` files.
fn staging_path(
    output: Option<&Path>,
    filename: &str,
    account_id: &AccountId,
    version_id: &str,
) -> PathBuf {
    match output {
        Some(dest) => PathBuf::from(format!(
            "{}.{}.{version_id}.partial",
            dest.display(),
            account_id.as_str()
        )),
        None => PathBuf::from(format!("{filename}.partial")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_output_filename_includes_immutable_account_id_across_platforms() {
        let acc_us = AccountId::new("1001").unwrap();
        let acc_jp = AccountId::new("2002").unwrap();

        let iphone_us = default_output_filename(
            "com.example.app",
            &acc_us,
            "865432100",
            "1.2.3",
            Platform::IPhone,
            "ipa",
        );
        let iphone_jp = default_output_filename(
            "com.example.app",
            &acc_jp,
            "865432100",
            "1.2.3",
            Platform::IPhone,
            "ipa",
        );
        assert_eq!(iphone_us, "com.example.app_1001_865432100_1.2.3.ipa");
        assert_eq!(iphone_jp, "com.example.app_2002_865432100_1.2.3.ipa");
        assert_ne!(iphone_us, iphone_jp);

        assert_eq!(
            default_output_filename(
                "com.example.app",
                &acc_us,
                "865432100",
                "1.2.3",
                Platform::IPad,
                "ipa"
            ),
            "com.example.app_ipad_1001_865432100_1.2.3.ipa"
        );
        assert_eq!(
            default_output_filename(
                "com.apple.dt.Xcode",
                &acc_us,
                "893468794",
                "16.2",
                Platform::MacOS,
                "pkg"
            ),
            "com.apple.dt.Xcode_macos_1001_893468794_16.2.pkg"
        );
    }

    #[test]
    fn staging_path_keeps_builds_and_accounts_apart() {
        let acc1 = AccountId::new("1001").unwrap();
        let acc2 = AccountId::new("2002").unwrap();

        assert_eq!(
            staging_path(Some(Path::new("out/app.ipa")), "unused", &acc1, "123"),
            PathBuf::from("out/app.ipa.1001.123.partial")
        );
        assert_ne!(
            staging_path(Some(Path::new("out/app.ipa")), "unused", &acc1, "123"),
            staging_path(Some(Path::new("out/app.ipa")), "unused", &acc1, "456")
        );
        assert_ne!(
            staging_path(Some(Path::new("out/app.ipa")), "unused", &acc1, "123"),
            staging_path(Some(Path::new("out/app.ipa")), "unused", &acc2, "123")
        );
        let f1 =
            default_output_filename("com.example", &acc1, "123", "1.0", Platform::IPhone, "ipa");
        let f2 =
            default_output_filename("com.example", &acc2, "123", "1.0", Platform::IPhone, "ipa");
        assert_eq!(
            staging_path(None, &f1, &acc1, "123"),
            PathBuf::from("com.example_1001_123_1.0.ipa.partial")
        );
        assert_ne!(
            staging_path(None, &f1, &acc1, "123"),
            staging_path(None, &f2, &acc2, "123")
        );
    }
}
