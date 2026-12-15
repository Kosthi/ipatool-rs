use anyhow::{Context, Result, bail};

use ipatool_core::account_store::AccountStore;
use ipatool_core::api;
use ipatool_core::client::AppleClient;
use ipatool_core::credential;
use ipatool_core::error::{ClientError, StoreError};
use ipatool_core::model::{AccountId, AccountMetadata, ProfileAlias};

use crate::output::{OutputFormat, print_account, print_account_list, print_json};
use crate::read_password;

#[allow(clippy::too_many_arguments)]
pub async fn login(
    client: &mut AppleClient,
    store: &AccountStore,
    email: &str,
    password: Option<&str>,
    auth_code: Option<&str>,
    alias: Option<ProfileAlias>,
    set_active: bool,
    non_interactive: bool,
    format: OutputFormat,
) -> Result<()> {
    if let Some(ref wanted_alias) = alias {
        ensure_login_alias_available(store, email, wanted_alias)?;
    }

    let password = match password {
        Some(p) => p.to_string(),
        None => {
            if non_interactive {
                bail!("password required in non-interactive mode");
            }
            read_password::prompt_password("Password: ").context("failed to read password")?
        }
    };

    let bag = api::bag::fetch_bag(client)
        .await
        .context("failed to fetch bag")?;
    client.set_amd_finish_url(bag.amd_finish_url.clone()).await;

    tracing::info!(url = %bag.auth_endpoint, "using auth endpoint");

    // Established once and reused: the handshake costs two round-trips to Apple
    // and, on a cold cache, a download of the Apple frameworks and the emulator.
    let signer = ipatool_core::sap::new_default_signer(client, &bag.sap, client.hardware_id())
        .await
        .context("failed to establish a SAP signing session")?;
    let signer = Some(&signer as &dyn ipatool_core::sap::ActionSigner);

    let mut account = match api::auth::login(
        client,
        email,
        &password,
        auth_code,
        &bag.auth_endpoint,
        signer,
    )
    .await
    {
        Ok(account) => account,
        Err(ClientError::Store(StoreError::AuthCodeRequired))
            if auth_code.is_none() && !non_interactive =>
        {
            eprintln!(
                "Apple rejected the login. If Apple is showing a two-factor code, enter it now; otherwise press Enter and check your password."
            );
            let auth_code = read_password::prompt_visible("Two-factor code (optional): ")
                .context("failed to read 2FA code")?;
            let auth_code = auth_code.trim();
            if auth_code.is_empty() {
                bail!(
                    "login rejected; check your password, or rerun with --auth-code <code> if Apple is asking for two-factor authentication"
                );
            }

            match api::auth::login(
                client,
                email,
                &password,
                Some(auth_code),
                &bag.auth_endpoint,
                signer,
            )
            .await
            {
                Ok(account) => account,
                Err(ClientError::Store(StoreError::AuthCodeRequired)) => {
                    bail!("login rejected; check your password and 2FA code")
                }
                Err(e) => return Err(e).context("login failed"),
            }
        }
        Err(ClientError::Store(StoreError::AuthCodeRequired)) if auth_code.is_none() => {
            bail!(
                "login rejected; check your password, or rerun with --auth-code <code> if Apple is asking for two-factor authentication"
            )
        }
        Err(ClientError::Store(StoreError::AuthCodeRequired)) => {
            bail!("login rejected; check your password and 2FA code")
        }
        Err(e) => return Err(e).context("login failed"),
    };

    account.password = Some(password);
    let outcome = store
        .upsert_login(&account, alias, set_active)
        .context("failed to store credentials")?;

    let target_cookie_path = store.cookie_path_for(&outcome.metadata.id);
    client.save_cookies(&target_cookie_path).ok();
    client.set_account(account);

    eprintln!("Logged in as {}", outcome.metadata.name);
    if let credential::StoreLocation::File(ref path) = outcome.location {
        eprintln!(
            "Credentials saved in plain text to {} (native credential store unavailable or disabled)",
            path.display()
        );
    }
    print_account(&outcome.summary, format);
    Ok(())
}

pub fn list(store: &AccountStore, env_override: Option<&str>, format: OutputFormat) -> Result<()> {
    let active_id = store.active_account_id();
    let summaries = store.summaries();
    print_account_list(
        active_id.as_ref().map(AccountId::as_str),
        env_override,
        &summaries,
        format,
    );
    Ok(())
}

pub fn info(store: &AccountStore, selector: Option<&str>, format: OutputFormat) -> Result<()> {
    let meta = store.resolve(selector)?;
    let summary = store.summary_for(&meta);
    print_account(&summary, format);
    Ok(())
}

pub fn switch(
    store: &AccountStore,
    selector: Option<&str>,
    env_override: Option<&str>,
    non_interactive: bool,
    format: OutputFormat,
) -> Result<()> {
    let accounts = store.list();
    if accounts.is_empty() {
        bail!("no accounts logged in; run `ipatool auth login` first");
    }

    let active_id = store.active_account_id();
    let target = match selector.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sel) => store.resolve(Some(sel))?,
        None => select_switch_target(&accounts, active_id.as_ref(), non_interactive)?,
    };

    let updated = store
        .switch_active(&target.id)
        .context("failed to switch active account")?;

    eprintln!(
        "Switched active account to {} ({})",
        updated.email,
        updated
            .alias
            .as_deref()
            .unwrap_or_else(|| updated.id.as_str())
    );
    if let Some(env_val) = env_override {
        eprintln!(
            "Warning: IPATOOL_ACCOUNT={env_val} is set in the environment and overrides the default active account."
        );
    }
    print_account(&store.summary_for(&updated), format);
    Ok(())
}

pub fn alias(
    store: &AccountStore,
    account_selector: &str,
    alias: Option<&str>,
    unset: bool,
    format: OutputFormat,
) -> Result<()> {
    if unset && alias.is_some() {
        bail!("cannot specify both <ALIAS> and --unset");
    }
    if !unset && alias.is_none() {
        bail!("either <ALIAS> or --unset is required");
    }

    let parsed = alias.map(ProfileAlias::new).transpose()?;
    let target = store.resolve(Some(account_selector))?;
    let updated = store
        .set_alias(&target.id, parsed)
        .context("failed to update account alias")?;

    match updated.alias.as_deref() {
        Some(al) => eprintln!("Set alias '{al}' for {} ({})", updated.email, updated.id),
        None => eprintln!("Cleared alias for {} ({})", updated.email, updated.id),
    }
    print_account(&store.summary_for(&updated), format);
    Ok(())
}

pub fn revoke(
    store: &AccountStore,
    positional_account: Option<&str>,
    effective_global_account: Option<&str>,
    all: bool,
    format: OutputFormat,
) -> Result<()> {
    if all {
        if positional_account.is_some() {
            bail!("cannot specify an account selector together with --all");
        }
        let count = store.revoke_all().context("failed to revoke accounts")?;
        eprintln!("Revoked all accounts ({count} removed)");
        if format == OutputFormat::Json {
            print_json(&serde_json::json!({
                "revoked_all": true,
                "count": count,
            }));
        }
        return Ok(());
    }

    let selector = positional_account.or(effective_global_account);
    let target = store.resolve(selector)?;
    let outcome = store
        .revoke(&target.id)
        .context("failed to delete credentials")?;

    eprintln!(
        "Credentials removed for {} ({})",
        outcome.revoked.email, outcome.revoked.id
    );
    if outcome.was_active {
        if let Some(ref next) = outcome.new_active {
            eprintln!(
                "Active account fell back to {} ({})",
                next.email,
                next.alias.as_deref().unwrap_or_else(|| next.id.as_str())
            );
        } else {
            eprintln!("No remaining active account.");
        }
    }

    if format == OutputFormat::Json {
        let active_account_id = store.active_account_id().map(AccountId::into_inner);
        print_json(&serde_json::json!({
            "revoked_id": outcome.revoked.id,
            "email": outcome.revoked.email,
            "was_active": outcome.was_active,
            "active_account_id": active_account_id,
        }));
    }
    Ok(())
}

pub(crate) fn ensure_login_alias_available(
    store: &AccountStore,
    email: &str,
    alias: &ProfileAlias,
) -> Result<()> {
    let clean_email = email.trim();
    if let Some(conflict) = store.list().into_iter().find(|m| {
        m.alias
            .as_deref()
            .is_some_and(|existing| existing.eq_ignore_ascii_case(alias.as_str()))
            && !m.email.eq_ignore_ascii_case(clean_email)
    }) {
        bail!(
            "alias '{}' is already in use by {} (dsid: {})",
            alias.as_str(),
            conflict.email,
            conflict.id
        );
    }
    Ok(())
}

fn select_switch_target(
    accounts: &[AccountMetadata],
    active_id: Option<&AccountId>,
    non_interactive: bool,
) -> Result<AccountMetadata> {
    if accounts.len() == 1 {
        return Ok(accounts[0].clone());
    }
    if accounts.len() == 2 {
        let next = match active_id {
            Some(curr) => accounts
                .iter()
                .find(|a| a.id != *curr)
                .unwrap_or(&accounts[0]),
            None => &accounts[0],
        };
        return Ok(next.clone());
    }

    let candidates = accounts
        .iter()
        .map(|a| match a.alias.as_deref() {
            Some(alias) => format!("{} (alias: {alias}, dsid: {})", a.email, a.id),
            None => format!("{} (dsid: {})", a.email, a.id),
        })
        .collect::<Vec<_>>()
        .join(", ");

    if non_interactive {
        bail!(
            "multiple accounts available ({candidates}); specify an account selector or run interactively without --non-interactive"
        );
    }

    eprintln!("Select an account to activate:");
    for (idx, acc) in accounts.iter().enumerate() {
        let mark = if active_id == Some(&acc.id) { "*" } else { " " };
        let alias_part = acc
            .alias
            .as_deref()
            .map(|a| format!("alias: {a}, "))
            .unwrap_or_default();
        let cc = acc.country_code().unwrap_or("?");
        eprintln!(
            "  [{}] {mark} {} ({alias_part}{cc}, dsid: {})",
            idx + 1,
            acc.email,
            acc.id
        );
    }
    eprint!("Enter number (1-{}): ", accounts.len());
    let _ = std::io::Write::flush(&mut std::io::stderr());

    let mut line = String::new();
    let n = std::io::stdin()
        .read_line(&mut line)
        .context("failed to read selection from stdin")?;
    if n == 0 {
        bail!("multiple accounts available ({candidates}); specify an account selector");
    }

    let choice: usize = line.trim().parse().map_err(|_| {
        anyhow::anyhow!(
            "invalid selection '{}'; expected a number between 1 and {}",
            line.trim(),
            accounts.len()
        )
    })?;
    if choice == 0 || choice > accounts.len() {
        bail!(
            "selection {choice} out of range; expected 1..={}",
            accounts.len()
        );
    }
    Ok(accounts[choice - 1].clone())
}
