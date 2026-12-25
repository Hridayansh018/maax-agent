//! API keys in the system's credential store.

use anyhow::{Context, Result, bail};
use keyring::{Entry, Error};

const SERVICE: &str = "maax";

pub fn get(name: &str) -> Option<String> {
    let key = Entry::new(SERVICE, name).ok()?.get_password().ok()?;
    Some(key.trim().to_string()).filter(|k| !k.is_empty())
}

pub fn set(name: &str, key: &str) -> Result<()> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        bail!("a key name may only contain letters, digits and _");
    }
    let key = key.trim();
    if key.is_empty() {
        bail!("the key is empty");
    }
    Entry::new(SERVICE, name)
        .and_then(|e| e.set_password(key))
        .context("cannot save the key")
}

pub fn delete(name: &str) -> Result<()> {
    match Entry::new(SERVICE, name).and_then(|e| e.delete_credential()) {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(error) => Err(error).context("cannot delete the key"),
    }
}
