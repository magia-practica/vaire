//! The Anthropic API key, kept in the OS credential store (service `vaire`, key `anthropic`).
//! The environment variable `ANTHROPIC_API_KEY` is deliberately never read.
//! Nothing here puts the key into an error message, including keyring errors.

use super::store;
use anyhow::{anyhow, Result};

pub const KEY: &str = "anthropic";

/// The input was not shaped like an Anthropic key. The message never contains the input.
#[derive(Debug, thiserror::Error)]
pub enum KeyShapeError {
    #[error("the API key is empty")]
    Empty,
    #[error("the API key contains whitespace")]
    Whitespace,
    #[error("the API key does not start with sk-ant-")]
    Prefix,
}

/// Trims surrounding whitespace, then checks the shape of the key.
pub fn normalize_key(raw: &str) -> Result<String, KeyShapeError> {
    let key = raw.trim();
    if key.is_empty() {
        return Err(KeyShapeError::Empty);
    }
    if key.chars().any(char::is_whitespace) {
        return Err(KeyShapeError::Whitespace);
    }
    if !key.starts_with("sk-ant-") {
        return Err(KeyShapeError::Prefix);
    }
    Ok(key.to_string())
}

/// Store errors are replaced by a content-free message.
fn store_failed(action: &str, _e: &anyhow::Error) -> anyhow::Error {
    anyhow!("could not {action} the API key in the credential store")
}

pub fn store_key(raw: &str) -> Result<()> {
    let key = normalize_key(raw)?;
    store::set(KEY, &key).map_err(|e| store_failed("save", &e))
}

pub fn remove_key() -> Result<bool> {
    store::delete(KEY).map_err(|e| store_failed("remove", &e))
}

pub fn get_key() -> Result<Option<String>> {
    store::get(KEY).map_err(|e| store_failed("read", &e))
}

pub fn has_key() -> Result<bool> {
    Ok(get_key()?.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_surrounding_whitespace() {
        assert_eq!(normalize_key("  sk-ant-test-0000\n").unwrap(), "sk-ant-test-0000");
    }

    #[test]
    fn rejects_empty() {
        assert!(normalize_key("").is_err());
        assert!(normalize_key("  \n").is_err());
    }

    #[test]
    fn rejects_internal_whitespace_and_wrong_prefix_without_echoing() {
        let a = normalize_key("sk-ant-te st").unwrap_err();
        let b = normalize_key("sk-proj-abc").unwrap_err();
        assert!(!format!("{a}").contains("te st"));
        assert!(!format!("{b}").contains("sk-proj"));
        assert!(!format!("{a:?}").contains("te st"));
    }
}
