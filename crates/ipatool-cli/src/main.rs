mod commands;
mod output;
mod read_password;
mod tui;

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

use ipatool_core::credential;
use ipatool_core::guid;
use ipatool_core::model::Platform;

use output::OutputFormat;

#[derive(Parser)]
#[command(
    name = "ipatool",
    version,
    about = "Download Apple App Store packages (.ipa / .pkg) across iPhone, iPad, tvOS, macOS, and visionOS"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
    #[arg(long, global = true, default_value = "text")]
    format: OutputFormat,
    #[arg(long, global = true)]
    verbose: bool,
    #[arg(long, global = true)]
    non_interactive: bool,
    #[arg(long, global = true)]
    keychain_passphrase: Option<String>,
}

#[derive(Subcommand)]
enum Commands {
    Auth {
        #[command(subcommand)]
        action: AuthAction,
    },
    Search {
        term: String,
        #[arg(short, long, default_value = "5")]
        limit: u32,
        #[arg(short = 'p', long, default_value = "iphone")]
        platform: Platform,
        #[arg(long, default_value = "US")]
        country: String,
    },
    Purchase {
        #[arg(short = 'b', long)]
        bundle_identifier: String,
        #[arg(short = 'p', long, default_value = "iphone")]
        platform: Platform,
        /// Accept the current App Store terms if the account requires it
        /// (opts in to Apple's terms on your behalf)
        #[arg(long)]
        accept_terms: bool,
    },
    /// List apps owned by the authenticated Apple Account (including delisted apps)
    #[command(visible_alias = "list-purchases")]
    Purchases {
        /// Maximum number of apps per page
        #[arg(
            short = 'l',
            long,
            alias = "max-results",
            default_value_t = std::num::NonZeroUsize::new(ipatool_core::api::purchases::DEFAULT_PURCHASES_LIMIT).unwrap()
        )]
        limit: std::num::NonZeroUsize,
        /// Page number (1-based)
        #[arg(long, default_value_t = std::num::NonZeroUsize::MIN)]
        page: std::num::NonZeroUsize,
        /// Return all matching purchased apps without pagination
        #[arg(long, conflicts_with_all = ["limit", "page"])]
        all: bool,
        /// Filter by platform: iphone, ipad, macos, or visionos
        #[arg(short = 'p', long)]
        platform: Option<Platform>,
        /// Filter by app name, bundle identifier, or numeric App ID
        #[arg(short = 's', long)]
        search: Option<String>,
    },
    Download {
        #[arg(short = 'b', long)]
        bundle_identifier: Option<String>,
        #[arg(short = 'i', long)]
        app_id: Option<i64>,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[arg(long)]
        purchase: bool,
        /// Accept the current App Store terms if the account requires it
        /// (opts in to Apple's terms on your behalf)
        #[arg(long, requires = "purchase")]
        accept_terms: bool,
        #[arg(short = 'p', long, default_value = "iphone")]
        platform: Platform,
    },
    Version {
        #[command(subcommand)]
        action: VersionAction,
    },
    /// Wirelessly install a local IPA onto an iPhone/iPad over LAN via QR code (itms-services://)
    Install {
        /// Path to the local .ipa file
        ipa: PathBuf,
        /// Override LAN IP address or hostname advertised in the QR code and TLS certificate
        #[arg(long)]
        host: Option<String>,
        /// TCP port to listen on (defaults to 8443, falling back to an available OS port)
        #[arg(short, long)]
        port: Option<u16>,
        /// Exit automatically after the first completed IPA transfer
        #[arg(long)]
        once: bool,
    },
}

#[derive(Subcommand)]
enum AuthAction {
    Login {
        #[arg(long)]
        email: String,
        #[arg(long)]
        password: Option<String>,
        #[arg(long)]
        auth_code: Option<String>,
    },
    Info,
    Revoke,
}

#[derive(Subcommand)]
enum VersionAction {
    List {
        #[arg(short = 'i', long)]
        app_id: Option<i64>,
        #[arg(short = 'b', long)]
        bundle_identifier: Option<String>,
        #[arg(short = 'p', long, default_value = "iphone")]
        platform: Platform,
    },
    Meta {
        #[arg(short = 'i', long)]
        app_id: Option<i64>,
        #[arg(short = 'b', long)]
        bundle_identifier: Option<String>,
        #[arg(long)]
        version_id: String,
        #[arg(short = 'p', long, default_value = "iphone")]
        platform: Platform,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    let filter = if cli.verbose {
        EnvFilter::new("debug,cookie_store=warn,reqwest_cookie_store=warn")
    } else {
        EnvFilter::from_default_env()
    };

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();

    let Some(command) = cli.command else {
        return tui::run().await;
    };

    if let Commands::Install {
        ipa,
        host,
        port,
        once,
    } = command
    {
        return commands::install::install(ipa, host, port, once, cli.non_interactive, cli.format)
            .await;
    }

    let machine = guid::generate_machine_identity().context("failed to generate GUID")?;

    let data_dir = data_dir();
    std::fs::create_dir_all(&data_dir).ok();
    let cookie_path = data_dir.join("cookies.json");

    let mut client =
        ipatool_core::client::AppleClient::new(machine, Some(&cookie_path), cache_dir())
            .context("failed to create client")?;

    match command {
        Commands::Auth { action } => match action {
            AuthAction::Login {
                email,
                password,
                auth_code,
            } => {
                commands::auth::login(
                    &mut client,
                    &email,
                    password.as_deref(),
                    auth_code.as_deref(),
                    cli.non_interactive,
                    cli.format,
                )
                .await?
            }
            AuthAction::Info => commands::auth::info(cli.format).await?,
            AuthAction::Revoke => commands::auth::revoke().await?,
        },
        Commands::Search {
            term,
            limit,
            platform,
            country,
        } => {
            commands::search::search(&client, &term, limit, platform, &country, cli.format).await?
        }
        Commands::Purchase {
            bundle_identifier,
            platform,
            accept_terms,
        } => {
            let account = load_account()?;
            client.set_account(account.clone());
            commands::purchase::purchase(
                &client,
                &bundle_identifier,
                platform,
                &account,
                accept_terms,
                cli.format,
            )
            .await?
        }
        Commands::Purchases {
            limit,
            page,
            all,
            platform,
            search,
        } => {
            let account = load_account()?;
            client.set_account(account.clone());
            commands::purchases::list(
                &client,
                platform,
                search.as_deref(),
                page.get(),
                limit.get(),
                all,
                &account,
                cli.format,
            )
            .await?
        }
        Commands::Download {
            bundle_identifier,
            app_id,
            version_id,
            output,
            purchase,
            accept_terms,
            platform,
        } => {
            let account = load_account()?;
            client.set_account(account.clone());
            commands::download::download(
                &client,
                bundle_identifier.as_deref(),
                app_id,
                version_id.as_deref(),
                output,
                purchase,
                accept_terms,
                platform,
                &account,
            )
            .await?
        }
        Commands::Version { action } => {
            let account = load_account()?;
            client.set_account(account.clone());
            match action {
                VersionAction::List {
                    app_id,
                    bundle_identifier,
                    platform,
                } => {
                    commands::version::list(
                        &client,
                        app_id,
                        bundle_identifier.as_deref(),
                        platform,
                        &account,
                        cli.format,
                    )
                    .await?
                }
                VersionAction::Meta {
                    app_id,
                    bundle_identifier,
                    version_id,
                    platform,
                } => {
                    commands::version::meta(
                        &client,
                        app_id,
                        bundle_identifier.as_deref(),
                        &version_id,
                        platform,
                        &account,
                        cli.format,
                    )
                    .await?
                }
            }
        }
        Commands::Install { .. } => unreachable!(),
    }

    client.save_cookies(&cookie_path).ok();

    Ok(())
}

pub(crate) fn data_dir() -> PathBuf {
    ipatool_core::fs_util::data_dir()
}

/// Where the SAP runtime keeps its downloads. Separate from the data directory
/// because it holds tens of megabytes that are reproducible from the network.
pub(crate) fn cache_dir() -> PathBuf {
    ipatool_core::fs_util::cache_dir()
}

fn load_account() -> Result<ipatool_core::model::Account> {
    credential::load_account()
        .context("failed to load credentials")?
        .context("not logged in, run `ipatool auth login` first")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_all_platforms_and_aliases_across_subcommands() {
        for (arg, expected) in [
            ("iphone", Platform::IPhone),
            ("ipad", Platform::IPad),
            ("tvos", Platform::AppleTV),
            ("appletv", Platform::AppleTV),
            ("mac", Platform::MacOS),
            ("macos", Platform::MacOS),
            ("vision", Platform::VisionOS),
            ("visionos", Platform::VisionOS),
        ] {
            let search = Cli::try_parse_from(["ipatool", "search", "Demo", "--platform", arg])
                .expect("parse search");
            match search.command {
                Some(Commands::Search { platform, .. }) => assert_eq!(platform, expected),
                _ => panic!("expected Search"),
            }

            let dl = Cli::try_parse_from(["ipatool", "download", "-b", "com.demo", "-p", arg])
                .expect("parse download");
            match dl.command {
                Some(Commands::Download { platform, .. }) => assert_eq!(platform, expected),
                _ => panic!("expected Download"),
            }

            let purchase =
                Cli::try_parse_from(["ipatool", "purchase", "-b", "com.demo", "--platform", arg])
                    .expect("parse purchase");
            match purchase.command {
                Some(Commands::Purchase { platform, .. }) => assert_eq!(platform, expected),
                _ => panic!("expected Purchase"),
            }

            let vlist = Cli::try_parse_from(["ipatool", "version", "list", "-i", "42", "-p", arg])
                .expect("parse version list");
            match vlist.command {
                Some(Commands::Version {
                    action: VersionAction::List { platform, .. },
                }) => assert_eq!(platform, expected),
                _ => panic!("expected Version List"),
            }

            let purchases = Cli::try_parse_from([
                "ipatool",
                "list-purchases",
                "--platform",
                arg,
                "--max-results",
                "20",
                "--search",
                "demo",
            ])
            .expect("parse purchases alias");
            match purchases.command {
                Some(Commands::Purchases {
                    platform,
                    limit,
                    search,
                    ..
                }) => {
                    assert_eq!(platform, Some(expected));
                    assert_eq!(limit.get(), 20);
                    assert_eq!(search.as_deref(), Some("demo"));
                }
                _ => panic!("expected Purchases"),
            }
        }
    }

    #[test]
    fn download_accept_terms_requires_purchase() {
        let err = match Cli::try_parse_from([
            "ipatool",
            "download",
            "-b",
            "com.demo",
            "--accept-terms",
        ]) {
            Ok(_) => panic!("--accept-terms without --purchase must be rejected"),
            Err(err) => err,
        };
        assert_eq!(err.kind(), clap::error::ErrorKind::MissingRequiredArgument);

        let parsed = Cli::try_parse_from([
            "ipatool",
            "download",
            "-b",
            "com.demo",
            "--purchase",
            "--accept-terms",
        ])
        .expect("parse download with both flags");
        match parsed.command {
            Some(Commands::Download {
                purchase,
                accept_terms,
                ..
            }) => {
                assert!(purchase);
                assert!(accept_terms);
            }
            _ => panic!("expected Download"),
        }
    }

    #[test]
    fn purchases_rejects_zero_pagination_and_all_conflicts() {
        assert!(Cli::try_parse_from(["ipatool", "purchases", "--all"]).is_ok());
        assert!(Cli::try_parse_from(["ipatool", "purchases", "--all", "--page", "2"]).is_err());
        assert!(Cli::try_parse_from(["ipatool", "purchases", "--all", "--limit", "10"]).is_err());
        assert!(Cli::try_parse_from(["ipatool", "purchases", "--page", "0"]).is_err());
        assert!(Cli::try_parse_from(["ipatool", "purchases", "--limit", "0"]).is_err());
    }
}
