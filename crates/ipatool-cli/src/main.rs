mod commands;
mod output;
mod read_password;
mod tui;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, parser::ValueSource};
use tracing_subscriber::EnvFilter;

use ipatool_core::account_store::AccountStore;
use ipatool_core::client::AppleClient;
use ipatool_core::guid;
use ipatool_core::model::{Account, AccountId, AccountMetadata, Platform, ProfileAlias};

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
    #[arg(long, global = true, env = "IPATOOL_ACCOUNT", value_name = "ACCOUNT")]
    account: Option<String>,
    #[arg(long, global = true, default_value = "text")]
    format: OutputFormat,
    #[arg(long, global = true)]
    verbose: bool,
    #[arg(long, global = true)]
    non_interactive: bool,
    #[arg(long, global = true, hide = true)]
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
        /// Two-letter App Store country code (e.g. US, JP, CN); defaults to the selected/active account's storefront, or US when signed out
        #[arg(long)]
        country: Option<String>,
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
    /// Generate dynamic shell completion scripts for bash, zsh, or fish
    Completions { shell: commands::completions::Shell },
    #[command(name = "__complete-accounts", hide = true)]
    CompleteAccounts,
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
        #[arg(long)]
        alias: Option<String>,
        #[arg(long)]
        no_switch: bool,
    },
    #[command(visible_alias = "ls")]
    List,
    #[command(visible_alias = "use")]
    Switch {
        account: Option<String>,
    },
    Info {
        account: Option<String>,
    },
    Alias {
        account: String,
        alias: Option<String>,
        #[arg(long)]
        unset: bool,
    },
    #[command(visible_alias = "logout")]
    Revoke {
        account: Option<String>,
        #[arg(long)]
        all: bool,
    },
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
    let matches = Cli::command().get_matches();
    let account_from_cli = matches.value_source("account") == Some(ValueSource::CommandLine);
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());

    let filter = if cli.verbose {
        EnvFilter::new("debug,cookie_store=warn,reqwest_cookie_store=warn")
    } else {
        EnvFilter::from_default_env()
    };

    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();

    if cli
        .keychain_passphrase
        .as_deref()
        .is_some_and(|s| !s.is_empty())
    {
        tracing::warn!("--keychain-passphrase is deprecated and no longer needed; ignoring");
    }

    let env_account_override = std::env::var("IPATOOL_ACCOUNT")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let effective_global_account = cli
        .account
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let explicit_cli_account = if account_from_cli {
        effective_global_account
    } else {
        None
    };

    let Some(command) = cli.command else {
        return tui::run(effective_global_account).await;
    };

    match command {
        Commands::Completions { shell } => {
            commands::completions::print_completions(shell);
            return Ok(());
        }
        Commands::CompleteAccounts => {
            commands::completions::print_saved_account_candidates(&data_dir());
            return Ok(());
        }
        Commands::Install {
            ipa,
            host,
            port,
            once,
        } => {
            return commands::install::install(
                ipa,
                host,
                port,
                once,
                cli.non_interactive,
                cli.format,
            )
            .await;
        }
        Commands::Search {
            term,
            limit,
            platform,
            country,
        } => {
            let data_dir = data_dir();
            std::fs::create_dir_all(&data_dir).ok();
            let explicit_country = country.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let (resolved_country, current_account_id, saved_accounts) = resolve_search_context(
                &data_dir,
                explicit_country,
                effective_global_account,
                AccountStore::open_in,
            )?;
            let client = build_client(&data_dir, None)?;
            return commands::search::search(
                &client,
                &saved_accounts,
                current_account_id.as_ref(),
                &term,
                limit,
                platform,
                &resolved_country,
                explicit_country.is_some() || account_from_cli,
                cli.format,
            )
            .await;
        }
        _ => {}
    }

    let data_dir = data_dir();
    std::fs::create_dir_all(&data_dir).ok();
    let store = AccountStore::open_in(&data_dir).context("failed to open account store")?;

    match command {
        Commands::Auth { action } => match action {
            AuthAction::Login {
                email,
                password,
                auth_code,
                alias,
                no_switch,
            } => {
                let parsed_alias = alias.as_deref().map(ProfileAlias::new).transpose()?;
                if let Some(ref wanted_alias) = parsed_alias {
                    commands::auth::ensure_login_alias_available(&store, &email, wanted_alias)?;
                }
                // Isolate session cookies during login: only preload an existing cookie jar if
                // this email is already registered; otherwise start with an empty in-memory jar
                // so signing into a new account never pollutes another active account's cookies.
                let existing_cookie_path = store
                    .list()
                    .into_iter()
                    .find(|m| m.email.eq_ignore_ascii_case(email.trim()))
                    .map(|m| store.cookie_path_for(&m.id));
                let mut client = build_client(&data_dir, existing_cookie_path.as_deref())?;
                commands::auth::login(
                    &mut client,
                    &store,
                    &email,
                    password.as_deref(),
                    auth_code.as_deref(),
                    parsed_alias,
                    !no_switch,
                    cli.non_interactive,
                    cli.format,
                )
                .await?;
            }
            AuthAction::List => {
                commands::auth::list(&store, env_account_override.as_deref(), cli.format)?;
            }
            AuthAction::Switch { account } => {
                let selector = account.as_deref().or(explicit_cli_account);
                commands::auth::switch(
                    &store,
                    selector,
                    env_account_override.as_deref(),
                    cli.non_interactive,
                    cli.format,
                )?;
            }
            AuthAction::Info { account } => {
                let selector = account.as_deref().or(effective_global_account);
                commands::auth::info(&store, selector, cli.format)?;
            }
            AuthAction::Alias {
                account,
                alias,
                unset,
            } => {
                commands::auth::alias(&store, &account, alias.as_deref(), unset, cli.format)?;
            }
            AuthAction::Revoke { account, all } => {
                commands::auth::revoke(
                    &store,
                    account.as_deref(),
                    effective_global_account,
                    all,
                    cli.format,
                )?;
            }
        },
        Commands::Purchase {
            bundle_identifier,
            platform,
            accept_terms,
        } => {
            let (meta, account, cookie_path, mut client) =
                prepare_authenticated_session(&data_dir, &store, effective_global_account)?;
            client.set_account(account.clone());
            commands::purchase::purchase(
                &client,
                &store,
                &meta.id,
                &bundle_identifier,
                platform,
                &account,
                accept_terms,
                account_from_cli,
                cli.format,
            )
            .await?;
            client.save_cookies(&cookie_path).ok();
        }
        Commands::Purchases {
            limit,
            page,
            all,
            platform,
            search,
        } => {
            let (meta, account, cookie_path, mut client) =
                prepare_authenticated_session(&data_dir, &store, effective_global_account)?;
            client.set_account(account.clone());
            commands::purchases::list(
                &client,
                &store,
                &meta.id,
                platform,
                search.as_deref(),
                page.get(),
                limit.get(),
                all,
                &account,
                cli.format,
            )
            .await?;
            client.save_cookies(&cookie_path).ok();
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
            let (meta, account, cookie_path, mut client) =
                prepare_authenticated_session(&data_dir, &store, effective_global_account)?;
            client.set_account(account.clone());
            commands::download::download(
                &client,
                &store,
                &meta.id,
                bundle_identifier.as_deref(),
                app_id,
                version_id.as_deref(),
                output,
                purchase,
                accept_terms,
                platform,
                &account,
                account_from_cli,
            )
            .await?;
            client.save_cookies(&cookie_path).ok();
        }
        Commands::Version { action } => {
            let (meta, account, cookie_path, mut client) =
                prepare_authenticated_session(&data_dir, &store, effective_global_account)?;
            client.set_account(account.clone());
            match action {
                VersionAction::List {
                    app_id,
                    bundle_identifier,
                    platform,
                } => {
                    commands::version::list(
                        &client,
                        &store,
                        &meta.id,
                        app_id,
                        bundle_identifier.as_deref(),
                        platform,
                        &account,
                        account_from_cli,
                        cli.format,
                    )
                    .await?;
                }
                VersionAction::Meta {
                    app_id,
                    bundle_identifier,
                    version_id,
                    platform,
                } => {
                    commands::version::meta(
                        &client,
                        &store,
                        &meta.id,
                        app_id,
                        bundle_identifier.as_deref(),
                        &version_id,
                        platform,
                        &account,
                        account_from_cli,
                        cli.format,
                    )
                    .await?;
                }
            }
            client.save_cookies(&cookie_path).ok();
        }
        Commands::Search { .. }
        | Commands::Install { .. }
        | Commands::Completions { .. }
        | Commands::CompleteAccounts => {
            unreachable!()
        }
    }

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

fn build_client(data_dir: &Path, cookie_path: Option<&Path>) -> Result<AppleClient> {
    let machine =
        guid::generate_machine_identity_in(data_dir).context("failed to generate GUID")?;
    AppleClient::new(machine, cookie_path, cache_dir())
        .map(|c| c.with_adi_state_dir(data_dir.join("adi")))
        .context("failed to create client")
}

fn prepare_authenticated_session(
    data_dir: &Path,
    store: &AccountStore,
    selector: Option<&str>,
) -> Result<(AccountMetadata, Account, PathBuf, AppleClient)> {
    let meta = store.resolve(selector)?;
    let account = store
        .load_account(&meta.id)
        .context("failed to load credentials")?
        .with_context(|| {
            format!(
                "credentials not found for {} ({}); run `ipatool auth login --email {}` first",
                meta.email, meta.id, meta.email
            )
        })?;
    let cookie_path = store.cookie_path_for(&meta.id);
    let client = build_client(data_dir, Some(&cookie_path))?;
    Ok((meta, account, cookie_path, client))
}

fn resolve_search_context<F>(
    data_dir: &Path,
    explicit_country: Option<&str>,
    account_selector: Option<&str>,
    open_store: F,
) -> Result<(String, Option<AccountId>, Vec<AccountMetadata>)>
where
    F: FnOnce(&Path) -> std::result::Result<AccountStore, ipatool_core::error::IpaError>,
{
    let explicit_country = explicit_country.map(str::trim).filter(|s| !s.is_empty());
    let account_selector = account_selector.map(str::trim).filter(|s| !s.is_empty());

    match (explicit_country, account_selector) {
        // Explicit `--country` without `--account` / `IPATOOL_ACCOUNT`: skip opening AccountStore.
        (Some(cc), None) => Ok((cc.to_string(), None, Vec::new())),
        (_, Some(sel)) => {
            let store = open_store(data_dir).context("failed to open account store")?;
            let meta = store.resolve(Some(sel))?;
            let cc = explicit_country
                .or_else(|| meta.country_code())
                .unwrap_or("US")
                .to_string();
            Ok((cc, Some(meta.id), store.list()))
        }
        (None, None) => match open_store(data_dir) {
            Ok(store) => {
                let cc = resolve_search_country(None, None, &store)?;
                let cur_id = store.resolve(None).ok().map(|m| m.id);
                Ok((cc, cur_id, store.list()))
            }
            Err(err) => {
                tracing::warn!(
                    "failed to open account store, defaulting search country to US: {err}"
                );
                Ok(("US".to_string(), None, Vec::new()))
            }
        },
    }
}

fn resolve_search_country(
    explicit_country: Option<&str>,
    account_selector: Option<&str>,
    store: &AccountStore,
) -> Result<String> {
    if let Some(cc) = explicit_country.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(cc.to_string());
    }
    match account_selector {
        Some(sel) => {
            let meta = store.resolve(Some(sel))?;
            Ok(meta.country_code().unwrap_or("US").to_string())
        }
        None => Ok(store
            .resolve(None)
            .ok()
            .and_then(|meta| meta.country_code().map(str::to_string))
            .unwrap_or_else(|| "US".to_string())),
    }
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
                Some(Commands::Search {
                    platform, country, ..
                }) => {
                    assert_eq!(platform, expected);
                    assert_eq!(country, None);
                }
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
    fn cli_parses_multi_account_flags_and_auth_subcommand_aliases() {
        let login = Cli::try_parse_from([
            "ipatool",
            "auth",
            "login",
            "--email",
            "a@b.com",
            "--alias",
            "us",
            "--no-switch",
        ])
        .expect("parse auth login");
        match login.command {
            Some(Commands::Auth {
                action:
                    AuthAction::Login {
                        email,
                        alias,
                        no_switch,
                        ..
                    },
            }) => {
                assert_eq!(email, "a@b.com");
                assert_eq!(alias.as_deref(), Some("us"));
                assert!(no_switch);
            }
            _ => panic!("expected Auth Login"),
        }

        let ls = Cli::try_parse_from(["ipatool", "auth", "ls"]).expect("parse auth ls");
        assert!(matches!(
            ls.command,
            Some(Commands::Auth {
                action: AuthAction::List
            })
        ));

        let use_cmd =
            Cli::try_parse_from(["ipatool", "auth", "use", "jp"]).expect("parse auth use");
        match use_cmd.command {
            Some(Commands::Auth {
                action: AuthAction::Switch { account },
            }) => assert_eq!(account.as_deref(), Some("jp")),
            _ => panic!("expected Auth Switch"),
        }

        let logout = Cli::try_parse_from(["ipatool", "auth", "logout", "--all"])
            .expect("parse auth logout --all");
        match logout.command {
            Some(Commands::Auth {
                action: AuthAction::Revoke { account, all },
            }) => {
                assert!(account.is_none());
                assert!(all);
            }
            _ => panic!("expected Auth Revoke"),
        }

        let global_acc = Cli::try_parse_from([
            "ipatool",
            "download",
            "--account",
            "jp",
            "-b",
            "com.example",
        ])
        .expect("parse global --account");
        assert_eq!(global_acc.account.as_deref(), Some("jp"));
    }

    #[test]
    fn resolve_search_country_prioritizes_explicit_then_account_then_us() {
        let dir =
            std::env::temp_dir().join(format!("ipatool-cli-search-cc-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let store =
            AccountStore::open_in_with_mode(&dir, ipatool_core::credential::StoreMode::File)
                .unwrap();

        // Signed out without `--country` -> defaults to `"US"`.
        assert_eq!(resolve_search_country(None, None, &store).unwrap(), "US");
        // Signed out with explicit `--country` -> uses explicit country.
        assert_eq!(
            resolve_search_country(Some("JP"), None, &store).unwrap(),
            "JP"
        );

        let jp_acc = Account {
            email: "jp@example.jp".into(),
            password_token: "tok".into(),
            directory_services_id: "777".into(),
            name: "JP User".into(),
            store_front: "143462-9,29".into(),
            pod: None,
            password: None,
        };
        let gb_acc = Account {
            email: "gb@example.co.uk".into(),
            password_token: "tok2".into(),
            directory_services_id: "888".into(),
            name: "GB User".into(),
            store_front: "143444-2,29".into(),
            pod: None,
            password: None,
        };
        store
            .upsert_login(&jp_acc, Some(ProfileAlias::new("jp").unwrap()), true)
            .unwrap();
        store
            .upsert_login(&gb_acc, Some(ProfileAlias::new("uk").unwrap()), false)
            .unwrap();

        // Active account is JP -> inherits `"JP"` when `--country` omitted.
        assert_eq!(resolve_search_country(None, None, &store).unwrap(), "JP");
        // `--account uk` -> inherits `"GB"` when `--country` omitted.
        assert_eq!(
            resolve_search_country(None, Some("uk"), &store).unwrap(),
            "GB"
        );
        // Explicit `--country CN` overrides `--account uk`.
        assert_eq!(
            resolve_search_country(Some("CN"), Some("uk"), &store).unwrap(),
            "CN"
        );

        // Corrupt `accounts.json`:
        // 1. Explicit `--country` without `--account` never opens `AccountStore`.
        std::fs::write(dir.join("accounts.json"), b"{corrupt").unwrap();
        let opened = std::cell::Cell::new(false);
        let (cc_explicit, cur_explicit, list_explicit) =
            resolve_search_context(&dir, Some("JP"), None, |d| {
                opened.set(true);
                AccountStore::open_in_with_mode(d, ipatool_core::credential::StoreMode::File)
            })
            .unwrap();
        assert!(
            !opened.get(),
            "explicit --country must not open AccountStore"
        );
        assert_eq!(cc_explicit, "JP");
        assert!(cur_explicit.is_none());
        assert!(list_explicit.is_empty());

        // 2. Inferred default country degrades gracefully to `"US"` + empty account list on corrupt store.
        let (cc_fallback, cur_fallback, list_fallback) =
            resolve_search_context(&dir, None, None, |d| {
                AccountStore::open_in_with_mode(d, ipatool_core::credential::StoreMode::File)
            })
            .unwrap();
        assert_eq!(cc_fallback, "US");
        assert!(cur_fallback.is_none());
        assert!(list_fallback.is_empty());

        // 3. Explicit `--account` still surfaces the store error instead of silently ignoring `--account`.
        assert!(
            resolve_search_context(&dir, None, Some("uk"), |d| {
                AccountStore::open_in_with_mode(d, ipatool_core::credential::StoreMode::File)
            })
            .is_err()
        );

        let _ = std::fs::remove_dir_all(&dir);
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
