use crate::client::AppleClient;
use crate::error::ClientError;
use crate::model::Account;
use crate::sap;

pub async fn reauthenticate(
    client: &AppleClient,
    account: &Account,
) -> Result<Account, ClientError> {
    let password = account
        .password
        .as_deref()
        .ok_or_else(|| ClientError::UnexpectedResponse("no stored password for re-auth".into()))?;

    let bag = super::bag::fetch_bag(client).await?;

    let signer = sap::new_default_signer(client, &bag.sap, client.hardware_id()).await?;

    tracing::info!("re-authenticating as {}", account.email);

    let new_account = super::auth::login(
        client,
        &account.email,
        password,
        None,
        &bag.auth_endpoint,
        Some(&signer),
    )
    .await?;

    Ok(inherit_missing_account_fields(new_account, account))
}

fn inherit_missing_account_fields(mut new_account: Account, account: &Account) -> Account {
    if new_account.store_front.trim().is_empty() {
        new_account.store_front = account.store_front.clone();
    }
    if new_account.directory_services_id.trim().is_empty() {
        new_account.directory_services_id = account.directory_services_id.clone();
    }
    if new_account.name.trim().is_empty() {
        new_account.name = account.name.clone();
    }
    if new_account.pod.is_none() {
        new_account.pod = account.pod.clone();
    }
    new_account.password = account.password.clone();
    new_account
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherit_missing_account_fields_preserves_previous_values_when_reauth_omits_them() {
        let prev = Account {
            email: "alice@example.jp".into(),
            password_token: "old-token".into(),
            directory_services_id: "123456".into(),
            name: "Alice Tanaka".into(),
            store_front: "143462-9,29".into(),
            pod: Some("42".into()),
            password: Some("secret-pw".into()),
        };
        let sparse_renewed = Account {
            email: "alice@example.jp".into(),
            password_token: "fresh-token".into(),
            directory_services_id: "  ".into(),
            name: String::new(),
            store_front: String::new(),
            pod: None,
            password: None,
        };

        let merged = inherit_missing_account_fields(sparse_renewed, &prev);
        assert_eq!(merged.password_token, "fresh-token");
        assert_eq!(merged.directory_services_id, "123456");
        assert_eq!(merged.name, "Alice Tanaka");
        assert_eq!(merged.store_front, "143462-9,29");
        assert_eq!(merged.pod.as_deref(), Some("42"));
        assert_eq!(merged.password.as_deref(), Some("secret-pw"));

        // Non-empty updated values returned by Apple take precedence over previous values.
        let full_renewed = Account {
            email: "alice@example.jp".into(),
            password_token: "fresh-token-2".into(),
            directory_services_id: "123456".into(),
            name: "Alice Updated".into(),
            store_front: "143441-1,29".into(),
            pod: Some("77".into()),
            password: None,
        };
        let merged2 = inherit_missing_account_fields(full_renewed, &prev);
        assert_eq!(merged2.name, "Alice Updated");
        assert_eq!(merged2.store_front, "143441-1,29");
        assert_eq!(merged2.pod.as_deref(), Some("77"));
        assert_eq!(merged2.password.as_deref(), Some("secret-pw"));
    }
}
