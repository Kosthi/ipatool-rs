#![allow(clippy::too_many_arguments)]

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use ipatool_core::api;
use ipatool_core::client::AppleClient;
use ipatool_core::ipa::patch;
use ipatool_core::model::{Account, PackageFormat, Platform};

use super::{
    is_empty_song_list_error, purchase_with_recovery, reauth_or_fail, resolve_app_id_or_purchased,
    version_not_found_error,
};

const MAX_ATTEMPTS: u32 = 3;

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

    let resolved_app_id = resolve_app_id_or_purchased(
        client,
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
                                    let new_acc = reauth_or_fail(client, &guard).await.map_err(
                                        |err| {
                                            let is_transient = err
                                                .downcast_ref::<ipatool_core::error::ClientError>()
                                                .is_some_and(|ce| {
                                                    matches!(
                                                        ce,
                                                        ipatool_core::error::ClientError::Http(_)
                                                    )
                                                });
                                            if is_transient {
                                                ipatool_core::error::ClientError::UnexpectedResponse(
                                                    format!("{err:#}"),
                                                )
                                            } else {
                                                e
                                            }
                                        },
                                    )?;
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

/// The `.partial` file a download to `output` (or to `filename`) is staged in. A chosen `-o`
/// path gains the version id, so resuming never splices another build into the file.
fn staging_path(output: Option<&Path>, filename: &str, version_id: &str) -> PathBuf {
    match output {
        Some(dest) => PathBuf::from(format!("{}.{version_id}.partial", dest.display())),
        None => PathBuf::from(format!("{filename}.partial")),
    }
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
