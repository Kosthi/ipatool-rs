use serde::Serialize;

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum OutputFormat {
    Text,
    Json,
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

pub fn print_account(account: &ipatool_core::model::Account, format: OutputFormat) {
    match format {
        OutputFormat::Text => {
            println!("Name:     {}", account.name);
            println!("Email:    {}", account.email);
            println!("DSID:     {}", account.directory_services_id);
            println!("Store:    {}", account.store_front);
            if let Some(ref pod) = account.pod {
                println!("Pod:      {pod}");
            }
        }
        OutputFormat::Json => print_json(account),
    }
}
