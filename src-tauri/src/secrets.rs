//! OS-native secret storage for API keys and client secrets.
//!
//! Secrets are stored in the platform credential store (Windows Credential
//! Manager, macOS Keychain, Secret Service on Linux) under the service name
//! `SmartSpeaker`. This keeps credentials out of `config/settings.toml`.

use anyhow::{Context, Result};
use keyring::{Entry, Error as KeyringError};

const SERVICE: &str = "SmartSpeaker";

/// Keys used for each stored secret. Values are fixed identifiers — do not
/// rename without providing a migration path.
pub mod keys {
    pub const WEB_SEARCH_API_KEY: &str = "web_search_api_key";
    pub const CALENDAR_CLIENT_SECRET: &str = "calendar_client_secret";
    pub const RECIPE_APP_ID: &str = "recipe_app_id";
}

fn entry(key: &str) -> Result<Entry> {
    Entry::new(SERVICE, key)
        .with_context(|| format!("Failed to create keyring entry for {}", key))
}

/// Retrieve a secret. Returns `Ok(None)` if no entry exists.
pub fn get(key: &str) -> Result<Option<String>> {
    match entry(key)?.get_password() {
        Ok(v) => Ok(Some(v)),
        Err(KeyringError::NoEntry) => Ok(None),
        Err(e) => Err(e).with_context(|| format!("Failed to read secret {}", key)),
    }
}

/// Store or replace a secret. Empty strings are treated as deletion so the
/// keyring does not accumulate empty entries.
pub fn set(key: &str, value: &str) -> Result<()> {
    if value.is_empty() {
        return delete(key);
    }
    entry(key)?
        .set_password(value)
        .with_context(|| format!("Failed to write secret {}", key))
}

/// Delete a secret. Missing entries are treated as success.
pub fn delete(key: &str) -> Result<()> {
    match entry(key)?.delete_credential() {
        Ok(()) => Ok(()),
        Err(KeyringError::NoEntry) => Ok(()),
        Err(e) => Err(e).with_context(|| format!("Failed to delete secret {}", key)),
    }
}
