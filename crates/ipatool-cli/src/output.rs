use ipatool_core::model::AccountSummary;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum OutputFormat {
    Text,
    Json,
}

#[derive(Debug, Serialize)]
struct AccountListPayload<'a> {
    active_account_id: Option<&'a str>,
    env_override: Option<&'a str>,
    accounts: &'a [AccountSummary],
}

pub fn print_json<T: Serialize + ?Sized>(value: &T) {
    match serde_json::to_string_pretty(value) {
        Ok(json) => println!("{json}"),
        Err(e) => eprintln!("error serializing output: {e}"),
    }
}

pub fn print_apps(apps: &[ipatool_core::model::App], format: OutputFormat) {
    match format {
        OutputFormat::Text => {
            for app in apps {
                println!(
                    "{} ({}) - {} [{}] {}",
                    app.name,
                    app.bundle_id,
                    app.version.as_deref().unwrap_or("?"),
                    app.id,
                    app.price_label()
                );
            }
        }
        OutputFormat::Json => print_json(apps),
    }
}

pub fn print_purchased_apps(apps: &[ipatool_core::api::purchases::PurchasedApp]) {
    for app in apps {
        let platforms = if app.platforms.is_empty() {
            "unspecified".to_string()
        } else {
            app.platforms
                .iter()
                .map(|p| p.display_name())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let date_suffix = app
            .purchase_date
            .as_deref()
            .map(|d| format!(" {}", d.get(..10).unwrap_or(d)))
            .unwrap_or_default();
        println!(
            "{} ({}) - {} [{}] [{}]{}",
            app.name,
            app.bundle_id,
            app.version.as_deref().unwrap_or("?"),
            app.id,
            platforms,
            date_suffix
        );
    }
}

pub fn print_account(account: &AccountSummary, format: OutputFormat) {
    match format {
        OutputFormat::Text => {
            println!("ID:       {}", account.id);
            if let Some(ref alias) = account.alias {
                println!("Alias:    {alias}");
            }
            println!("Name:     {}", account.name);
            println!("Email:    {}", account.email);
            println!("DSID:     {}", account.directory_services_id);
            match account.country_code.as_deref() {
                Some(cc) => println!("Store:    {} ({cc})", account.store_front),
                None => println!("Store:    {}", account.store_front),
            }
            if let Some(ref pod) = account.pod {
                println!("Pod:      {pod}");
            }
            println!("Active:   {}", if account.active { "yes" } else { "no" });
            println!("Storage:  {}", account.credential_store);
        }
        OutputFormat::Json => print_json(account),
    }
}

pub fn print_account_list(
    active_account_id: Option<&str>,
    env_override: Option<&str>,
    accounts: &[AccountSummary],
    format: OutputFormat,
) {
    match format {
        OutputFormat::Text => {
            if accounts.is_empty() {
                eprintln!("No accounts logged in. Run `ipatool auth login` to add an account.");
            } else {
                let rows: Vec<(&str, &str, &str, &str, &str, &str)> = accounts
                    .iter()
                    .map(|acc| {
                        let mark = if acc.active { "*" } else { " " };
                        let alias = acc.alias.as_deref().unwrap_or("-");
                        let email = acc.email.as_str();
                        let region =
                            acc.country_code
                                .as_deref()
                                .unwrap_or(if acc.store_front.is_empty() {
                                    "-"
                                } else {
                                    acc.store_front.as_str()
                                });
                        let dsid = if acc.directory_services_id.is_empty() {
                            acc.id.as_str()
                        } else {
                            acc.directory_services_id.as_str()
                        };
                        let name = acc.name.as_str();
                        (mark, alias, email, region, dsid, name)
                    })
                    .collect();

                let alias_w = rows
                    .iter()
                    .map(|r| r.1.len())
                    .max()
                    .unwrap_or(0)
                    .max("ALIAS".len());
                let email_w = rows
                    .iter()
                    .map(|r| r.2.len())
                    .max()
                    .unwrap_or(0)
                    .max("EMAIL".len());
                let region_w = rows
                    .iter()
                    .map(|r| r.3.len())
                    .max()
                    .unwrap_or(0)
                    .max("REGION".len());
                let dsid_w = rows
                    .iter()
                    .map(|r| r.4.len())
                    .max()
                    .unwrap_or(0)
                    .max("DSID".len());

                println!(
                    "  {:<alias_w$}  {:<email_w$}  {:<region_w$}  {:<dsid_w$}  NAME",
                    "ALIAS", "EMAIL", "REGION", "DSID"
                );
                for (mark, alias, email, region, dsid, name) in rows {
                    println!(
                        "{mark} {alias:<alias_w$}  {email:<email_w$}  {region:<region_w$}  {dsid:<dsid_w$}  {name}"
                    );
                }
            }
            if let Some(env_val) = env_override {
                eprintln!(
                    "Note: IPATOOL_ACCOUNT={env_val} is set in the environment and overrides the default active account."
                );
            }
        }
        OutputFormat::Json => {
            let payload = AccountListPayload {
                active_account_id,
                env_override,
                accounts,
            };
            print_json(&payload);
        }
    }
}
