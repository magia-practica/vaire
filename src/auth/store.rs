//! Secret storage in the OS keychain, service name `vaire`.

use anyhow::Result;
use keyring::Entry;

const SERVICE: &str = "vaire";

pub fn get(key: &str) -> Result<Option<String>> {
    match Entry::new(SERVICE, key)?.get_password() {
        Ok(v) => Ok(Some(v)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn set(key: &str, value: &str) -> Result<()> {
    Entry::new(SERVICE, key)?.set_password(value)?;
    Ok(())
}

/// Removes the entry. `true` when something was removed, `false` when there was nothing.
pub fn delete(key: &str) -> Result<bool> {
    match Entry::new(SERVICE, key)?.delete_credential() {
        Ok(()) => Ok(true),
        Err(keyring::Error::NoEntry) => Ok(false),
        Err(e) => Err(e.into()),
    }
}
