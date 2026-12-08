//! Supplies the passphrase that encrypts `~/.ipatool/credentials.json`, the store
//! used when no native credential store is available or `file` mode is selected.

use std::sync::atomic::{AtomicBool, Ordering};

use ipatool_core::credential;
use ipatool_core::error::IpaError;

use crate::read_password;

/// Cleared once the TUI owns the terminal, where a prompt cannot be shown.
static PROMPTS_ALLOWED: AtomicBool = AtomicBool::new(true);

/// Uses `--keychain-passphrase` (or `IPATOOL_KEYCHAIN_PASSPHRASE`) when given;
/// otherwise asks on the terminal the first time the file is read or written.
pub fn install(flag: Option<String>, non_interactive: bool) {
    credential::set_passphrase_provider(move || {
        if let Some(passphrase) = &flag {
            return Ok(passphrase.clone());
        }
        if non_interactive || !PROMPTS_ALLOWED.load(Ordering::Relaxed) {
            return Err(IpaError::Credential(
                "the credentials file is encrypted; pass --keychain-passphrase or set \
                 IPATOOL_KEYCHAIN_PASSPHRASE"
                    .to_string(),
            ));
        }
        read_password::prompt_password("Passphrase for ~/.ipatool/credentials.json: ")
            .map_err(|e| IpaError::Credential(format!("failed to read passphrase: {e}")))
    });
}

pub fn disable_prompts() {
    PROMPTS_ALLOWED.store(false, Ordering::Relaxed);
}
