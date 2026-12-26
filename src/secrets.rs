use anyhow::{anyhow, Context, Result};
use keyring::Entry;
use uuid::Uuid;
use zeroize::Zeroizing;

pub const KEYRING_SERVICE: &str = "mega-pulse";
pub const LEGACY_KEYRING_SERVICE: &str = "mega-keepalive";

pub trait SecretStore: Send + Sync {
    fn set_password(&self, account_id: Uuid, password: &str) -> Result<()>;
    fn get_password(&self, account_id: Uuid) -> Result<Option<Zeroizing<String>>>;
    fn delete_password(&self, account_id: Uuid) -> Result<()>;

    fn set_totp_secret(&self, account_id: Uuid, secret: &str) -> Result<()>;
    fn get_totp_secret(&self, account_id: Uuid) -> Result<Option<Zeroizing<String>>>;
    fn delete_totp_secret(&self, account_id: Uuid) -> Result<()>;

    /// Attempts to delete both password and TOTP entries without short-circuiting,
    /// returning a combined error if either fails.
    fn delete_all_for_account(&self, account_id: Uuid) -> Result<()> {
        let pw_err = self.delete_password(account_id).err();
        let totp_err = self.delete_totp_secret(account_id).err();
        match (pw_err, totp_err) {
            (None, None) => Ok(()),
            (Some(e), None) | (None, Some(e)) => Err(e),
            (Some(e1), Some(e2)) => Err(anyhow!("{e1}; {e2}")),
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct OsKeyringStore;

impl OsKeyringStore {
    fn password_key(account_id: Uuid) -> String {
        format!("account:{account_id}:password")
    }

    fn totp_key(account_id: Uuid) -> String {
        format!("account:{account_id}:totp")
    }

    fn entry_for(service: &str, key: &str) -> Result<Entry> {
        Entry::new(service, key).with_context(|| {
            format!("Failed to open Windows Credential Manager entry '{key}' ({service})")
        })
    }

    /// Reads from `mega-pulse` first; if absent, transparently falls back to legacy
    /// `mega-keepalive` and migrates the secret forward so existing accounts work seamlessly.
    fn read_entry(key: &str) -> Result<Option<Zeroizing<String>>> {
        let entry = Self::entry_for(KEYRING_SERVICE, key)?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(Zeroizing::new(secret))),
            Err(keyring::Error::NoEntry) => {
                let legacy = Self::entry_for(LEGACY_KEYRING_SERVICE, key)?;
                match legacy.get_password() {
                    Ok(secret) => {
                        let secret = Zeroizing::new(secret);
                        // Best-effort forward migration into `mega-pulse` service.
                        let _ = entry.set_password(&secret);
                        Ok(Some(secret))
                    }
                    Err(keyring::Error::NoEntry) => Ok(None),
                    Err(err) => Err(err).with_context(|| {
                        format!(
                            "Failed to read legacy credential '{key}' from Windows Credential Manager"
                        )
                    }),
                }
            }
            Err(err) => Err(err).with_context(|| {
                format!("Failed to read credential '{key}' from Windows Credential Manager")
            }),
        }
    }

    fn write_entry(key: &str, value: &str) -> Result<()> {
        let entry = Self::entry_for(KEYRING_SERVICE, key)?;
        entry.set_password(value).with_context(|| {
            format!("Failed to store credential '{key}' in Windows Credential Manager")
        })
    }

    fn remove_entry(key: &str) -> Result<()> {
        let mut first_err: Option<anyhow::Error> = None;
        for service in [KEYRING_SERVICE, LEGACY_KEYRING_SERVICE] {
            match Self::entry_for(service, key) {
                Ok(entry) => match entry.delete_credential() {
                    Ok(()) | Err(keyring::Error::NoEntry) => {}
                    Err(err) => {
                        if first_err.is_none() {
                            first_err = Some(anyhow!(err).context(format!(
                                "Failed to delete credential '{key}' ({service}) from Windows Credential Manager"
                            )));
                        }
                    }
                },
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

impl SecretStore for OsKeyringStore {
    fn set_password(&self, account_id: Uuid, password: &str) -> Result<()> {
        Self::write_entry(&Self::password_key(account_id), password)
    }

    fn get_password(&self, account_id: Uuid) -> Result<Option<Zeroizing<String>>> {
        Self::read_entry(&Self::password_key(account_id))
    }

    fn delete_password(&self, account_id: Uuid) -> Result<()> {
        Self::remove_entry(&Self::password_key(account_id))
    }

    fn set_totp_secret(&self, account_id: Uuid, secret: &str) -> Result<()> {
        Self::write_entry(&Self::totp_key(account_id), secret)
    }

    fn get_totp_secret(&self, account_id: Uuid) -> Result<Option<Zeroizing<String>>> {
        Self::read_entry(&Self::totp_key(account_id))
    }

    fn delete_totp_secret(&self, account_id: Uuid) -> Result<()> {
        Self::remove_entry(&Self::totp_key(account_id))
    }
}
