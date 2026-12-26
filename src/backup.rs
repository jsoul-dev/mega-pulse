use crate::mega_client::normalize_remote_folder;
use crate::secrets::SecretStore;
use crate::state::{
    is_valid_email, write_bytes_atomic, AccountRecord, AppState, AutoSelectPolicy,
    CollisionStrategy, JobActionType, ScheduledJob, StateStore,
};
use crate::totp;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{anyhow, Context, Result};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use chrono::{DateTime, Utc};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

pub const ENCRYPTED_FORMAT: &str = "megapulse-vault-v1";
pub const MIN_PASSPHRASE_LEN: usize = 12;
const MAX_IMPORT_BYTES: u64 = 4 * 1024 * 1024;
const MAX_IMPORT_ACCOUNTS: usize = 500;
const MAX_IMPORT_JOBS: usize = 500;
const ARGON2_M_COST_KIB: u32 = 65_536; // 64 MiB
const ARGON2_T_COST: u32 = 3;
const ARGON2_P_COST: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportedAccount {
    pub email: String,
    #[serde(default)]
    pub label: String,
    #[serde(default = "default_true")]
    pub is_enabled: bool,
    #[serde(default = "default_warn_days")]
    pub inactivity_warning_days: u32,
    #[serde(default = "default_folder")]
    pub maintenance_folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub totp_secret: Option<String>,
}

impl Drop for ExportedAccount {
    fn drop(&mut self) {
        if let Some(ref mut pw) = self.password {
            pw.zeroize();
        }
        if let Some(ref mut totp_s) = self.totp_secret {
            totp_s.zeroize();
        }
    }
}

fn default_true() -> bool {
    true
}
fn default_warn_days() -> u32 {
    30
}
fn default_folder() -> String {
    crate::state::DEFAULT_MAINTENANCE_FOLDER.to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportedJob {
    pub account_email: String,
    pub name: String,
    pub interval_hours: u32,
    pub action: JobActionType,
    #[serde(default = "default_true")]
    pub is_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupPayload {
    pub exported_at: DateTime<Utc>,
    #[serde(default)]
    pub accounts: Vec<ExportedAccount>,
    #[serde(default)]
    pub jobs: Vec<ExportedJob>,
    #[serde(default)]
    pub collision_strategy: CollisionStrategy,
    #[serde(default)]
    pub auto_account_policy: AutoSelectPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "format")]
pub enum BackupEnvelope {
    #[serde(rename = "megapulse-vault-v1")]
    Encrypted {
        kdf: String,
        m_cost_kib: u32,
        t_cost: u32,
        p_cost: u32,
        salt_b64: String,
        cipher: String,
        nonce_b64: String,
        ciphertext_b64: String,
    },
    #[serde(rename = "megapulse-config-v1")]
    ConfigOnly { payload: BackupPayload },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedBackupKind {
    EncryptedVault,
    ConfigOnly,
}

#[derive(Debug, Clone, Default)]
pub struct ImportSummary {
    pub imported_accounts: usize,
    pub skipped_existing: usize,
    pub imported_jobs: usize,
    pub included_secrets: bool,
}

fn derive_key(
    passphrase: &str,
    salt: &[u8],
    m_cost_kib: u32,
    t_cost: u32,
    p_cost: u32,
) -> Result<Zeroizing<[u8; 32]>> {
    // Bound KDF parameters on untrusted imports to prevent memory/CPU DoS.
    if !(8_192..=262_144).contains(&m_cost_kib)
        || !(1..=10).contains(&t_cost)
        || !(1..=8).contains(&p_cost)
    {
        return Err(anyhow!(
            "Backup file specifies unsupported Argon2id parameters."
        ));
    }
    let params = Params::new(m_cost_kib, t_cost, p_cost, Some(32))
        .map_err(|e| anyhow!("Invalid Argon2id parameters: {e}"))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = Zeroizing::new([0u8; 32]);
    argon2
        .hash_password_into(passphrase.as_bytes(), salt, key.as_mut())
        .map_err(|e| anyhow!("Key derivation failed: {e}"))?;
    Ok(key)
}

fn build_payload(
    state: &AppState,
    secrets: &dyn SecretStore,
    include_secrets: bool,
) -> Result<BackupPayload> {
    let mut accounts = Vec::with_capacity(state.accounts.len());
    for acc in &state.accounts {
        let (password, totp_secret) = if include_secrets {
            let pw = secrets.get_password(acc.id)?.map(|z| z.to_string());
            let totp = secrets.get_totp_secret(acc.id)?.map(|z| z.to_string());
            (pw, totp)
        } else {
            (None, None)
        };
        accounts.push(ExportedAccount {
            email: acc.email.clone(),
            label: acc.label.clone(),
            is_enabled: acc.is_enabled,
            inactivity_warning_days: acc.inactivity_warning_days,
            maintenance_folder: acc.effective_folder().to_string(),
            password,
            totp_secret,
        });
    }

    let mut jobs = Vec::new();
    for job in &state.jobs {
        if let Some(acc) = state.find_account(job.account_id) {
            jobs.push(ExportedJob {
                account_email: acc.email.clone(),
                name: job.name.clone(),
                interval_hours: job.interval_hours,
                action: job.action,
                is_enabled: job.is_enabled,
            });
        }
    }

    Ok(BackupPayload {
        exported_at: Utc::now(),
        accounts,
        jobs,
        collision_strategy: state.settings.collision_strategy,
        auto_account_policy: state.settings.auto_account_policy,
    })
}

/// Exports accounts, credentials (passwords + TOTP), jobs, and portable settings into a
/// passphrase-encrypted Argon2id + AES-256-GCM `.megapulse` vault file.
pub fn export_encrypted_vault(
    state: &AppState,
    secrets: &dyn SecretStore,
    passphrase: &str,
    dest: &Path,
) -> Result<usize> {
    if passphrase.chars().count() < MIN_PASSPHRASE_LEN {
        return Err(anyhow!(
            "Backup passphrase must be at least {MIN_PASSPHRASE_LEN} characters long."
        ));
    }

    let payload = build_payload(state, secrets, true)?;
    let account_count = payload.accounts.len();
    let plaintext = Zeroizing::new(serde_json::to_vec(&payload)?);

    let mut salt = [0u8; 16];
    let mut nonce_bytes = [0u8; 12];
    let mut rng = rand::rng();
    rng.fill_bytes(&mut salt);
    rng.fill_bytes(&mut nonce_bytes);

    let key = derive_key(
        passphrase,
        &salt,
        ARGON2_M_COST_KIB,
        ARGON2_T_COST,
        ARGON2_P_COST,
    )?;
    let cipher = Aes256Gcm::new_from_slice(key.as_ref())
        .map_err(|_| anyhow!("Failed to initialize AES-256-GCM cipher"))?;
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: plaintext.as_slice(),
                aad: ENCRYPTED_FORMAT.as_bytes(),
            },
        )
        .map_err(|_| anyhow!("Failed to encrypt vault backup"))?;

    let envelope = BackupEnvelope::Encrypted {
        kdf: "argon2id".to_string(),
        m_cost_kib: ARGON2_M_COST_KIB,
        t_cost: ARGON2_T_COST,
        p_cost: ARGON2_P_COST,
        salt_b64: B64.encode(salt),
        cipher: "aes-256-gcm".to_string(),
        nonce_b64: B64.encode(nonce_bytes),
        ciphertext_b64: B64.encode(ciphertext),
    };

    let json = serde_json::to_vec_pretty(&envelope)?;
    write_bytes_atomic(dest, &json).context("Could not write encrypted backup file")?;
    Ok(account_count)
}

/// Exports non-secret account metadata, jobs, and portable settings (zero passwords or TOTP secrets).
pub fn export_config_only(state: &AppState, secrets: &dyn SecretStore, dest: &Path) -> Result<usize> {
    let payload = build_payload(state, secrets, false)?;
    let account_count = payload.accounts.len();
    let envelope = BackupEnvelope::ConfigOnly { payload };
    let json = serde_json::to_vec_pretty(&envelope)?;
    write_bytes_atomic(dest, &json).context("Could not write config-only backup file")?;
    Ok(account_count)
}

fn read_envelope(path: &Path) -> Result<BackupEnvelope> {
    let file = File::open(path)
        .with_context(|| format!("Could not read backup file {}", path.display()))?;
    let mut raw = Vec::new();
    file.take(MAX_IMPORT_BYTES + 1)
        .read_to_end(&mut raw)
        .with_context(|| format!("Could not read backup file {}", path.display()))?;
    if raw.len() as u64 > MAX_IMPORT_BYTES {
        return Err(anyhow!(
            "Backup file exceeds maximum supported size (4 MB)."
        ));
    }
    serde_json::from_slice(&raw).context(
        "File is not a valid MEGA Pulse backup (.megapulse encrypted vault or config-only JSON).",
    )
}

/// Inspects a backup file to determine whether a passphrase is required before importing.
pub fn inspect_backup_file(path: &Path) -> Result<DetectedBackupKind> {
    match read_envelope(path)? {
        BackupEnvelope::Encrypted { .. } => Ok(DetectedBackupKind::EncryptedVault),
        BackupEnvelope::ConfigOnly { .. } => Ok(DetectedBackupKind::ConfigOnly),
    }
}

/// Decrypts (if encrypted), validates, and safely merges accounts/jobs/settings into `StateStore`
/// and `SecretStore`. Duplicate emails are skipped; keyring writes roll back on any failure.
pub fn import_backup_file(
    path: &Path,
    passphrase: Option<&str>,
    store: &StateStore,
    secrets: &dyn SecretStore,
) -> Result<(AppState, ImportSummary)> {
    let envelope = read_envelope(path)?;
    let (payload, included_secrets) = match envelope {
        BackupEnvelope::ConfigOnly { payload } => (payload, false),
        BackupEnvelope::Encrypted {
            kdf,
            m_cost_kib,
            t_cost,
            p_cost,
            salt_b64,
            cipher,
            nonce_b64,
            ciphertext_b64,
        } => {
            if kdf != "argon2id" || cipher != "aes-256-gcm" {
                return Err(anyhow!("Unsupported encryption format in backup file."));
            }
            let pass = passphrase
                .filter(|p| !p.is_empty())
                .ok_or_else(|| anyhow!("Enter the backup passphrase to decrypt this vault."))?;
            let salt = B64
                .decode(salt_b64.trim())
                .map_err(|_| anyhow!("Corrupt salt in encrypted backup."))?;
            let nonce_bytes = B64
                .decode(nonce_b64.trim())
                .map_err(|_| anyhow!("Corrupt nonce in encrypted backup."))?;
            if nonce_bytes.len() != 12 {
                return Err(anyhow!("Invalid nonce length in encrypted backup."));
            }
            let ciphertext = B64
                .decode(ciphertext_b64.trim())
                .map_err(|_| anyhow!("Corrupt ciphertext in encrypted backup."))?;

            let key = derive_key(pass, &salt, m_cost_kib, t_cost, p_cost)?;
            let aead = Aes256Gcm::new_from_slice(key.as_ref())
                .map_err(|_| anyhow!("Failed to initialize AES-256-GCM cipher"))?;
            let decrypted = Zeroizing::new(
                aead.decrypt(
                    Nonce::from_slice(&nonce_bytes),
                    Payload {
                        msg: ciphertext.as_slice(),
                        aad: ENCRYPTED_FORMAT.as_bytes(),
                    },
                )
                .map_err(|_| {
                    anyhow!("Could not decrypt backup — verify your passphrase or file integrity.")
                })?,
            );
            let parsed: BackupPayload = serde_json::from_slice(decrypted.as_slice())
                .context("Decrypted backup payload is malformed.")?;
            (parsed, true)
        }
    };

    // Validate all records upfront before mutating Credential Manager or state.json.
    if payload.accounts.len() > MAX_IMPORT_ACCOUNTS {
        return Err(anyhow!(
            "Backup exceeds maximum supported account count ({MAX_IMPORT_ACCOUNTS})."
        ));
    }
    if payload.jobs.len() > MAX_IMPORT_JOBS {
        return Err(anyhow!(
            "Backup exceeds maximum supported scheduled job count ({MAX_IMPORT_JOBS})."
        ));
    }
    for acc in &payload.accounts {
        if !is_valid_email(&acc.email) {
            return Err(anyhow!("Backup contains an invalid email address."));
        }
        if acc.label.chars().count() > 128 {
            return Err(anyhow!(
                "Backup contains an account label longer than 128 characters."
            ));
        }
        let _ = normalize_remote_folder(&acc.maintenance_folder)
            .map_err(|e| anyhow!("Backup contains an invalid maintenance folder: {e}"))?;
        if !included_secrets
            && (acc.password.as_deref().is_some_and(|p| !p.is_empty())
                || acc
                    .totp_secret
                    .as_deref()
                    .is_some_and(|t| !t.trim().is_empty()))
        {
            return Err(anyhow!(
                "Config-only backup must not contain embedded passwords or 2FA secrets."
            ));
        }
        if included_secrets {
            if let Some(ref secret) = acc.totp_secret {
                if !secret.trim().is_empty() {
                    totp::validate_totp_secret(secret)
                        .map_err(|e| anyhow!("Backup contains an invalid TOTP secret: {e}"))?;
                }
            }
        }
    }
    for job in &payload.jobs {
        if job.interval_hours == 0 || job.interval_hours > 8760 {
            return Err(anyhow!(
                "Backup contains a scheduled job with an invalid interval (must be 1–8760 hours)."
            ));
        }
        if job.name.trim().is_empty() || job.name.chars().count() > 128 {
            return Err(anyhow!(
                "Backup contains a scheduled job with an invalid name."
            ));
        }
    }

    let current = store.load()?;
    type ImportedAccountRow = (AccountRecord, Option<Zeroizing<String>>, Option<Zeroizing<String>>);
    let mut new_accounts: Vec<ImportedAccountRow> = Vec::new();
    let mut email_to_id: HashMap<String, Uuid> = current
        .accounts
        .iter()
        .map(|a| (a.email.trim().to_ascii_lowercase(), a.id))
        .collect();
    let mut skipped_existing = 0usize;

    for exp in &payload.accounts {
        let email_key = exp.email.trim().to_ascii_lowercase();
        if email_to_id.contains_key(&email_key) {
            skipped_existing += 1;
            continue;
        }
        let pw = if included_secrets {
            exp.password
                .as_ref()
                .filter(|p| !p.is_empty())
                .map(|p| Zeroizing::new(p.clone()))
        } else {
            None
        };
        let totp_s = if included_secrets {
            exp.totp_secret
                .as_ref()
                .filter(|t| !t.trim().is_empty())
                .map(|t| Zeroizing::new(t.trim().to_string()))
        } else {
            None
        };
        let folder = normalize_remote_folder(&exp.maintenance_folder)
            .map(|f| f.trim_start_matches('/').to_string())
            .unwrap_or_else(|_| crate::state::DEFAULT_MAINTENANCE_FOLDER.to_string());

        let mut rec = AccountRecord::new(exp.email.clone(), exp.label.clone(), totp_s.is_some());
        rec.is_enabled = exp.is_enabled;
        rec.inactivity_warning_days = exp.inactivity_warning_days.clamp(1, 365);
        rec.maintenance_folder = folder;
        email_to_id.insert(email_key, rec.id);
        new_accounts.push((rec, pw, totp_s));
    }

    // Write secrets to Windows Credential Manager first; track written IDs for full rollback.
    let mut written_ids = Vec::new();
    for (rec, pw, totp_s) in &new_accounts {
        let mut wrote_any = false;
        if let Some(ref p) = pw {
            if let Err(err) = secrets.set_password(rec.id, p) {
                for id in written_ids {
                    let _ = secrets.delete_all_for_account(id);
                }
                return Err(err).context("Failed to store imported password in Credential Manager");
            }
            wrote_any = true;
        }
        if let Some(ref t) = totp_s {
            if let Err(err) = secrets.set_totp_secret(rec.id, t) {
                if wrote_any {
                    let _ = secrets.delete_password(rec.id);
                }
                for id in written_ids {
                    let _ = secrets.delete_all_for_account(id);
                }
                return Err(err).context("Failed to store imported TOTP secret in Credential Manager");
            }
            wrote_any = true;
        }
        if wrote_any {
            written_ids.push(rec.id);
        }
    }

    let records_to_push: Vec<AccountRecord> =
        new_accounts.into_iter().map(|(rec, _, _)| rec).collect();
    let exported_jobs = payload.jobs;
    let collision_strategy = payload.collision_strategy;
    let auto_policy = payload.auto_account_policy;

    let update_res = store.update(|s| {
        let mut inserted_accounts = 0usize;
        let mut raced_duplicate_ids = Vec::new();
        for rec in records_to_push {
            if !s.has_email(&rec.email, None) {
                s.accounts.push(rec);
                inserted_accounts += 1;
            } else {
                raced_duplicate_ids.push(rec.id);
            }
        }
        let mut imported_jobs = 0usize;
        for ej in exported_jobs {
            let key = ej.account_email.trim().to_ascii_lowercase();
            let Some(acc) = s
                .accounts
                .iter()
                .find(|a| a.email.trim().to_ascii_lowercase() == key)
            else {
                continue;
            };
            let already_exists = s
                .jobs
                .iter()
                .any(|j| j.account_id == acc.id && j.action == ej.action && j.interval_hours == ej.interval_hours);
            if !already_exists {
                let mut job = ScheduledJob::new(acc.id, ej.name, ej.interval_hours, ej.action);
                job.is_enabled = ej.is_enabled;
                s.jobs.push(job);
                imported_jobs += 1;
            }
        }
        s.settings.collision_strategy = collision_strategy;
        s.settings.auto_account_policy = auto_policy;
        Ok((inserted_accounts, imported_jobs, raced_duplicate_ids))
    });

    match update_res {
        Ok((fresh, (inserted_accounts, imported_jobs, raced_duplicate_ids))) => {
            for dup_id in &raced_duplicate_ids {
                if written_ids.contains(dup_id) {
                    let _ = secrets.delete_all_for_account(*dup_id);
                }
            }
            Ok((
                fresh,
                ImportSummary {
                    imported_accounts: inserted_accounts,
                    skipped_existing: skipped_existing + raced_duplicate_ids.len(),
                    imported_jobs,
                    included_secrets,
                },
            ))
        }
        Err(err) => {
            for id in written_ids {
                let _ = secrets.delete_all_for_account(id);
            }
            Err(err).context("Failed to persist imported accounts to state.json")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Mutex;

    #[derive(Default)]
    struct MemSecrets {
        pw: Mutex<HashMap<Uuid, String>>,
        totp: Mutex<HashMap<Uuid, String>>,
    }

    impl SecretStore for MemSecrets {
        fn set_password(&self, id: Uuid, password: &str) -> Result<()> {
            self.pw.lock().unwrap().insert(id, password.to_string());
            Ok(())
        }
        fn get_password(&self, id: Uuid) -> Result<Option<Zeroizing<String>>> {
            Ok(self
                .pw
                .lock()
                .unwrap()
                .get(&id)
                .cloned()
                .map(Zeroizing::new))
        }
        fn delete_password(&self, id: Uuid) -> Result<()> {
            self.pw.lock().unwrap().remove(&id);
            Ok(())
        }
        fn set_totp_secret(&self, id: Uuid, secret: &str) -> Result<()> {
            self.totp.lock().unwrap().insert(id, secret.to_string());
            Ok(())
        }
        fn get_totp_secret(&self, id: Uuid) -> Result<Option<Zeroizing<String>>> {
            Ok(self
                .totp
                .lock()
                .unwrap()
                .get(&id)
                .cloned()
                .map(Zeroizing::new))
        }
        fn delete_totp_secret(&self, id: Uuid) -> Result<()> {
            self.totp.lock().unwrap().remove(&id);
            Ok(())
        }
    }

    #[test]
    fn encrypted_vault_round_trip_wrong_passphrase_and_safe_merge() {
        let dir = std::env::temp_dir().join(format!("megapulse-backup-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let src_secrets = MemSecrets::default();
        let mut state = AppState::default();
        let acc = AccountRecord::new("alice@example.com".into(), "Main".into(), true);
        let id = acc.id;
        state.accounts.push(acc);
        src_secrets.set_password(id, "SuperSecretPassword!").unwrap();
        src_secrets
            .set_totp_secret(id, "JBSWY3DPEHPK3PXP")
            .unwrap();

        let vault_path = dir.join("vault.megapulse");
        // Reject short passphrase
        assert!(export_encrypted_vault(&state, &src_secrets, "short", &vault_path).is_err());
        let count = export_encrypted_vault(
            &state,
            &src_secrets,
            "correct-horse-battery-staple",
            &vault_path,
        )
        .unwrap();
        assert_eq!(count, 1);

        // Ensure zero plaintext secrets appear on disk
        let raw = fs::read_to_string(&vault_path).unwrap();
        assert!(!raw.contains("SuperSecretPassword!"));
        assert!(!raw.contains("JBSWY3DPEHPK3PXP"));
        assert!(!raw.contains("alice@example.com"));
        assert_eq!(
            inspect_backup_file(&vault_path).unwrap(),
            DetectedBackupKind::EncryptedVault
        );

        let dst_store = StateStore::with_path(dir.join("dst-state.json"));
        let dst_secrets = MemSecrets::default();

        // Wrong passphrase fails cleanly
        assert!(import_backup_file(
            &vault_path,
            Some("wrong-passphrase-123"),
            &dst_store,
            &dst_secrets
        )
        .is_err());

        // Correct passphrase imports account + secrets
        let (fresh, summary) = import_backup_file(
            &vault_path,
            Some("correct-horse-battery-staple"),
            &dst_store,
            &dst_secrets,
        )
        .unwrap();
        assert_eq!(summary.imported_accounts, 1);
        assert!(summary.included_secrets);
        let imported_id = fresh.accounts[0].id;
        assert_eq!(
            dst_secrets.get_password(imported_id).unwrap().as_deref().map(String::as_str),
            Some("SuperSecretPassword!")
        );

        // Re-importing skips existing email cleanly
        let (_, summary2) = import_backup_file(
            &vault_path,
            Some("correct-horse-battery-staple"),
            &dst_store,
            &dst_secrets,
        )
        .unwrap();
        assert_eq!(summary2.imported_accounts, 0);
        assert_eq!(summary2.skipped_existing, 1);

        // Config-only export contains ZERO secrets
        let cfg_path = dir.join("config.json");
        export_config_only(&state, &src_secrets, &cfg_path).unwrap();
        let cfg_raw = fs::read_to_string(&cfg_path).unwrap();
        assert!(!cfg_raw.contains("SuperSecretPassword!"));
        assert!(!cfg_raw.contains("JBSWY3DPEHPK3PXP"));
        assert_eq!(
            inspect_backup_file(&cfg_path).unwrap(),
            DetectedBackupKind::ConfigOnly
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
