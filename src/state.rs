use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Duration, Utc};
use directories::{BaseDirs, UserDirs};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

pub const APP_DIR_NAME: &str = "mega-pulse";
pub const LEGACY_APP_DIR_NAME: &str = "mega-keepalive";
pub const STATE_FILE_NAME: &str = "state.json";
pub const MAX_HISTORY_ENTRIES: usize = 200;
pub const MAX_TRANSFER_ENTRIES: usize = 100;
pub const DEFAULT_WARNING_DAYS: u32 = 30;
pub const OVERDUE_THRESHOLD_DAYS: i64 = 60;
pub const DEFAULT_MAINTENANCE_FOLDER: &str = "mega-pulse";

const LOCK_ACQUIRE_TIMEOUT: StdDuration = StdDuration::from_secs(5);
const LOCK_STALE_AGE: StdDuration = StdDuration::from_secs(30);

fn default_true() -> bool {
    true
}

fn default_warning_days() -> u32 {
    DEFAULT_WARNING_DAYS
}

fn default_maintenance_folder() -> String {
    DEFAULT_MAINTENANCE_FOLDER.to_string()
}

pub fn default_downloads_path() -> String {
    UserDirs::new()
        .and_then(|u| u.download_dir().map(|p| p.to_path_buf()))
        .unwrap_or_else(std::env::temp_dir)
        .to_string_lossy()
        .into_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FreshnessStatus {
    Fresh,
    DueSoon,
    Overdue,
}

impl FreshnessStatus {
    pub fn label(self) -> &'static str {
        match self {
            FreshnessStatus::Fresh => "Fresh",
            FreshnessStatus::DueSoon => "Due Soon",
            FreshnessStatus::Overdue => "Overdue",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AccountRecord {
    pub id: Uuid,
    pub email: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub has_totp_secret: bool,
    #[serde(default = "default_true")]
    pub is_enabled: bool,
    #[serde(default = "default_warning_days")]
    pub inactivity_warning_days: u32,
    #[serde(default = "default_maintenance_folder")]
    pub maintenance_folder: String,
    pub last_refreshed_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub quota_used_bytes: Option<u64>,
    pub quota_total_bytes: Option<u64>,
}

impl AccountRecord {
    pub fn new(email: String, label: String, has_totp_secret: bool) -> Self {
        Self {
            id: Uuid::new_v4(),
            email: email.trim().to_string(),
            label: label.trim().to_string(),
            has_totp_secret,
            is_enabled: true,
            inactivity_warning_days: DEFAULT_WARNING_DAYS,
            maintenance_folder: DEFAULT_MAINTENANCE_FOLDER.to_string(),
            last_refreshed_at: None,
            last_error: None,
            quota_used_bytes: None,
            quota_total_bytes: None,
        }
    }

    pub fn display_name(&self) -> &str {
        if self.label.trim().is_empty() {
            &self.email
        } else {
            &self.label
        }
    }

    pub fn effective_folder(&self) -> &str {
        let trimmed = self.maintenance_folder.trim().trim_matches('/');
        if trimmed.is_empty() {
            DEFAULT_MAINTENANCE_FOLDER
        } else {
            trimmed
        }
    }

    pub fn freshness(&self, now: DateTime<Utc>) -> FreshnessStatus {
        let Some(last) = self.last_refreshed_at else {
            return FreshnessStatus::Overdue;
        };
        let warn_days = i64::from(self.inactivity_warning_days.max(1));
        let overdue_days = OVERDUE_THRESHOLD_DAYS.max(warn_days + 15);
        let age = now.signed_duration_since(last);
        if age < Duration::days(warn_days) {
            FreshnessStatus::Fresh
        } else if age <= Duration::days(overdue_days) {
            FreshnessStatus::DueSoon
        } else {
            FreshnessStatus::Overdue
        }
    }

    pub fn is_due(&self, now: DateTime<Utc>) -> bool {
        self.is_enabled && !matches!(self.freshness(now), FreshnessStatus::Fresh)
    }

    pub fn free_bytes(&self) -> u64 {
        match (self.quota_used_bytes, self.quota_total_bytes) {
            (Some(used), Some(total)) => total.saturating_sub(used),
            _ => 0,
        }
    }

    pub fn quota_ratio(&self) -> f32 {
        match (self.quota_used_bytes, self.quota_total_bytes) {
            (Some(used), Some(total)) if total > 0 => {
                ((used as f64 / total as f64) as f32).clamp(0.0, 1.0)
            }
            _ => 0.0,
        }
    }

    pub fn quota_summary(&self) -> String {
        match (self.quota_used_bytes, self.quota_total_bytes) {
            (Some(used), Some(total)) if total > 0 => {
                let pct = ((used as f64 / total as f64) * 100.0).round() as u64;
                format!(
                    "{} / {} ({}%)",
                    format_bytes(used),
                    format_bytes(total),
                    pct.min(100)
                )
            }
            _ => "Quota not checked yet".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    Success,
    Failed,
    Skipped2Fa,
}

impl RunOutcome {
    pub fn label(self) -> &'static str {
        match self {
            RunOutcome::Success => "OK",
            RunOutcome::Failed => "FAIL",
            RunOutcome::Skipped2Fa => "2FA SKIP",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunLogEntry {
    pub id: Uuid,
    pub timestamp: DateTime<Utc>,
    pub account_id: Uuid,
    pub account_email: String,
    pub outcome: RunOutcome,
    pub message: String,
    pub duration_ms: u64,
}

impl RunLogEntry {
    pub fn new(
        account_id: Uuid,
        account_email: impl Into<String>,
        outcome: RunOutcome,
        message: impl Into<String>,
        duration_ms: u64,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            timestamp: Utc::now(),
            account_id,
            account_email: account_email.into(),
            outcome,
            message: message.into(),
            duration_ms,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferDirection {
    Upload,
    Download,
}

impl TransferDirection {
    pub fn label(self) -> &'static str {
        match self {
            TransferDirection::Upload => "Upload",
            TransferDirection::Download => "Download",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransferStatus {
    Running,
    Completed,
    Failed,
}

impl TransferStatus {
    pub fn label(self) -> &'static str {
        match self {
            TransferStatus::Running => "Transferring",
            TransferStatus::Completed => "Completed",
            TransferStatus::Failed => "Failed",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TransferRecord {
    pub id: Uuid,
    pub account_id: Uuid,
    pub account_email: String,
    pub direction: TransferDirection,
    pub status: TransferStatus,
    pub local_path: String,
    pub remote_path: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobActionType {
    TouchMaintenanceFile,
    RefreshQuota,
    HealthCheck,
}

impl JobActionType {
    pub fn label(self) -> &'static str {
        match self {
            JobActionType::TouchMaintenanceFile => "Keepalive Upload & Delete",
            JobActionType::RefreshQuota => "Refresh Storage Quota",
            JobActionType::HealthCheck => "Account Health Check",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScheduledJob {
    pub id: Uuid,
    pub account_id: Uuid,
    pub name: String,
    pub interval_hours: u32,
    pub action: JobActionType,
    #[serde(default = "default_true")]
    pub is_enabled: bool,
    pub last_run_at: Option<DateTime<Utc>>,
    pub next_run_at: Option<DateTime<Utc>>,
    pub last_summary: Option<String>,
}

impl ScheduledJob {
    pub fn new(account_id: Uuid, name: String, interval_hours: u32, action: JobActionType) -> Self {
        let now = Utc::now();
        let hours = interval_hours.clamp(1, 8760);
        let next = now
            .checked_add_signed(Duration::hours(i64::from(hours)))
            .unwrap_or(now);
        Self {
            id: Uuid::new_v4(),
            account_id,
            name: name.trim().to_string(),
            interval_hours: hours,
            action,
            is_enabled: true,
            last_run_at: None,
            next_run_at: Some(next),
            last_summary: None,
        }
    }

    pub fn interval_label(&self) -> String {
        match self.interval_hours {
            24 => "Every 24 hours".to_string(),
            168 => "Weekly (7 days)".to_string(),
            336 => "Every 14 days".to_string(),
            720 => "Monthly (30 days)".to_string(),
            h if h % 24 == 0 => format!("Every {} days", h / 24),
            h => format!("Every {h}h"),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum CollisionStrategy {
    #[default]
    Rename,
    Replace,
    Skip,
}

impl CollisionStrategy {
    pub fn label(self) -> &'static str {
        match self {
            CollisionStrategy::Rename => "Auto-rename",
            CollisionStrategy::Replace => "Replace existing",
            CollisionStrategy::Skip => "Skip existing",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutoSelectPolicy {
    #[default]
    MostFreeSpace,
    LeastUsedPercent,
    FirstEnabled,
}

impl AutoSelectPolicy {
    pub fn label(self) -> &'static str {
        match self {
            AutoSelectPolicy::MostFreeSpace => "Most Free Space",
            AutoSelectPolicy::LeastUsedPercent => "Lowest % Used",
            AutoSelectPolicy::FirstEnabled => "First Enabled Account",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppSettings {
    #[serde(default = "default_downloads_path")]
    pub default_download_dir: String,
    #[serde(default = "default_warning_days")]
    pub inactivity_warning_days: u32,
    #[serde(default)]
    pub collision_strategy: CollisionStrategy,
    #[serde(default)]
    pub start_with_windows: bool,
    #[serde(default)]
    pub close_to_tray: bool,
    #[serde(default = "default_true")]
    pub check_updates_automatically: bool,
    #[serde(default = "default_true")]
    pub auto_download_updates: bool,
    #[serde(default)]
    pub auto_account_policy: AutoSelectPolicy,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            default_download_dir: default_downloads_path(),
            inactivity_warning_days: DEFAULT_WARNING_DAYS,
            collision_strategy: CollisionStrategy::Rename,
            start_with_windows: false,
            close_to_tray: false,
            check_updates_automatically: true,
            auto_download_updates: true,
            auto_account_policy: AutoSelectPolicy::MostFreeSpace,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppState {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub accounts: Vec<AccountRecord>,
    #[serde(default)]
    pub history: Vec<RunLogEntry>,
    #[serde(default)]
    pub transfers: Vec<TransferRecord>,
    #[serde(default)]
    pub jobs: Vec<ScheduledJob>,
    #[serde(default)]
    pub settings: AppSettings,
}

fn default_version() -> u32 {
    1
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            version: default_version(),
            accounts: Vec::new(),
            history: Vec::new(),
            transfers: Vec::new(),
            jobs: Vec::new(),
            settings: AppSettings::default(),
        }
    }
}

impl AppState {
    pub fn validate(&self) -> Result<()> {
        let mut seen = HashSet::with_capacity(self.accounts.len());
        for acc in &self.accounts {
            if !seen.insert(acc.id) {
                return Err(anyhow!(
                    "Duplicate account ID {} found in state file",
                    acc.id
                ));
            }
        }
        Ok(())
    }

    pub fn push_history(&mut self, entry: RunLogEntry) {
        self.history.insert(0, entry);
        if self.history.len() > MAX_HISTORY_ENTRIES {
            self.history.truncate(MAX_HISTORY_ENTRIES);
        }
    }

    pub fn push_transfer(&mut self, record: TransferRecord) {
        self.transfers.insert(0, record);
        if self.transfers.len() > MAX_TRANSFER_ENTRIES {
            self.transfers.truncate(MAX_TRANSFER_ENTRIES);
        }
    }

    pub fn clear_completed_transfers(&mut self) -> usize {
        let before = self.transfers.len();
        self.transfers
            .retain(|t| !matches!(t.status, TransferStatus::Completed));
        before - self.transfers.len()
    }

    /// Marks any persisted `Running` transfers as `Failed` on startup so interrupted
    /// transfers do not remain stuck in "Transferring" forever after a crash or close.
    pub fn reconcile_interrupted_transfers(&mut self) -> usize {
        let mut fixed = 0usize;
        let now = Utc::now();
        for t in &mut self.transfers {
            if t.status == TransferStatus::Running {
                t.status = TransferStatus::Failed;
                t.completed_at = Some(now);
                t.error = Some("Interrupted when app closed".to_string());
                fixed += 1;
            }
        }
        fixed
    }

    /// Migrates accounts still using the legacy `"mega-keepalive"` default maintenance folder
    /// to `"mega-pulse"` while leaving custom user-chosen folders untouched.
    pub fn migrate_legacy_maintenance_folders(&mut self) -> usize {
        let mut count = 0;
        for acc in &mut self.accounts {
            if acc
                .maintenance_folder
                .trim()
                .trim_matches('/')
                .eq_ignore_ascii_case(LEGACY_APP_DIR_NAME)
            {
                acc.maintenance_folder = DEFAULT_MAINTENANCE_FOLDER.to_string();
                count += 1;
            }
        }
        count
    }

    pub fn find_account_mut(&mut self, id: Uuid) -> Option<&mut AccountRecord> {
        self.accounts.iter_mut().find(|a| a.id == id)
    }

    pub fn find_account(&self, id: Uuid) -> Option<&AccountRecord> {
        self.accounts.iter().find(|a| a.id == id)
    }

    pub fn remove_account(&mut self, id: Uuid) -> Option<AccountRecord> {
        let pos = self.accounts.iter().position(|a| a.id == id)?;
        self.jobs.retain(|j| j.account_id != id);
        Some(self.accounts.remove(pos))
    }

    pub fn move_account(&mut self, id: Uuid, delta: isize) -> bool {
        let Some(pos) = self.accounts.iter().position(|a| a.id == id) else {
            return false;
        };
        let target = pos as isize + delta;
        if target < 0 || target >= self.accounts.len() as isize {
            return false;
        }
        let item = self.accounts.remove(pos);
        self.accounts.insert(target as usize, item);
        true
    }

    pub fn auto_select_account(&self) -> Option<&AccountRecord> {
        let enabled: Vec<&AccountRecord> = self.accounts.iter().filter(|a| a.is_enabled).collect();
        if enabled.is_empty() {
            return None;
        }
        match self.settings.auto_account_policy {
            AutoSelectPolicy::MostFreeSpace => enabled.into_iter().max_by_key(|a| a.free_bytes()),
            AutoSelectPolicy::LeastUsedPercent => enabled.into_iter().min_by(|a, b| {
                a.quota_ratio()
                    .partial_cmp(&b.quota_ratio())
                    .unwrap_or(std::cmp::Ordering::Equal)
            }),
            AutoSelectPolicy::FirstEnabled => enabled.into_iter().next(),
        }
    }

    pub fn has_email(&self, email: &str, excluding_id: Option<Uuid>) -> bool {
        let normalized = email.trim().to_ascii_lowercase();
        self.accounts.iter().any(|a| {
            excluding_id.is_none_or(|ex| a.id != ex)
                && a.email.trim().to_ascii_lowercase() == normalized
        })
    }

    pub fn total_quota(&self) -> (u64, u64) {
        let mut used = 0u64;
        let mut total = 0u64;
        for acc in &self.accounts {
            if let (Some(u), Some(t)) = (acc.quota_used_bytes, acc.quota_total_bytes) {
                used = used.saturating_add(u);
                total = total.saturating_add(t);
            }
        }
        (used, total)
    }

    pub fn export_sanitized_logs(&self, dest: &Path) -> Result<usize> {
        let mut buf = String::new();
        buf.push_str("# MEGA Pulse — Sanitized Diagnostic Activity Log\n");
        buf.push_str(&format!("# Exported: {}\n\n", Utc::now().to_rfc3339()));
        for entry in &self.history {
            buf.push_str(&format!(
                "[{}] [{}] {} ({}ms) — {}\n",
                entry.timestamp.to_rfc3339(),
                entry.outcome.label(),
                crate::mega_client::sanitize_untrusted_text(&entry.account_email),
                entry.duration_ms,
                crate::mega_client::sanitize_untrusted_text(&entry.message),
            ));
        }
        fs::write(dest, buf)
            .with_context(|| format!("Failed to export logs to {}", dest.display()))?;
        Ok(self.history.len())
    }
}

/// Validates email format (single '@', non-empty local/domain parts, '.' in domain,
/// no leading '-' option prefix, and no whitespace or control characters).
pub fn is_valid_email(input: &str) -> bool {
    let trimmed = input.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let mut parts = trimmed.split('@');
    let (Some(local), Some(domain), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    if local.is_empty() || domain.len() < 3 {
        return false;
    }
    if domain.starts_with('.') || domain.ends_with('.') || domain.contains("..") {
        return false;
    }
    domain.contains('.')
}

struct FileLockGuard {
    path: PathBuf,
}

impl FileLockGuard {
    fn acquire(lock_path: PathBuf) -> Result<Self> {
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!("Failed to create config directory {}", parent.display())
            })?;
        }

        let deadline = Instant::now() + LOCK_ACQUIRE_TIMEOUT;
        loop {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut f) => {
                    let _ = writeln!(f, "pid={}", std::process::id());
                    return Ok(Self { path: lock_path });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    if let Ok(meta) = fs::metadata(&lock_path) {
                        if let Ok(modified) = meta.modified() {
                            if modified.elapsed().is_ok_and(|age| age > LOCK_STALE_AGE) {
                                let _ = fs::remove_file(&lock_path);
                                continue;
                            }
                        }
                    }
                    if Instant::now() >= deadline {
                        return Err(anyhow!(
                            "Timed out waiting for state lock ({}). Close other MEGA Pulse processes and retry.",
                            lock_path.display()
                        ));
                    }
                    thread::sleep(StdDuration::from_millis(40));
                }
                Err(err) => {
                    return Err(err).with_context(|| {
                        format!("Failed to acquire state lock {}", lock_path.display())
                    });
                }
            }
        }
    }
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[derive(Debug, Clone)]
pub struct StateStore {
    path: PathBuf,
}

impl StateStore {
    pub fn default_location() -> Result<Self> {
        let base_dirs = BaseDirs::new()
            .context("Could not determine OS config directory (%APPDATA%)")?;
        let new_path = base_dirs
            .config_dir()
            .join(APP_DIR_NAME)
            .join(STATE_FILE_NAME);
        let legacy_path = base_dirs
            .config_dir()
            .join(LEGACY_APP_DIR_NAME)
            .join(STATE_FILE_NAME);

        // Lossless auto-migration from legacy `%APPDATA%\mega-keepalive\state.json`.
        let _ = migrate_legacy_state_file(&legacy_path, &new_path);

        Ok(Self { path: new_path })
    }

    pub fn with_path(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn lock_path(&self) -> PathBuf {
        let file_name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(STATE_FILE_NAME);
        self.path.with_file_name(format!(".{file_name}.lock"))
    }

    pub fn load(&self) -> Result<AppState> {
        if !self.path.exists() {
            return Ok(AppState::default());
        }
        let raw = fs::read_to_string(&self.path)
            .with_context(|| format!("Failed to read state file {}", self.path.display()))?;
        let state: AppState = serde_json::from_str(&raw)
            .with_context(|| format!("Failed to parse state file {}", self.path.display()))?;
        state.validate()?;
        Ok(state)
    }

    /// Atomically reloads the latest `state.json` under an advisory file lock,
    /// applies `mutate`, persists to a unique `create_new` temp file with `sync_all`,
    /// and renames it into place.
    pub fn update<F, R>(&self, mutate: F) -> Result<(AppState, R)>
    where
        F: FnOnce(&mut AppState) -> Result<R>,
    {
        let _lock = FileLockGuard::acquire(self.lock_path())?;
        let mut state = self.load()?;
        let outcome = mutate(&mut state)?;
        state.validate()?;
        self.write_atomic(&state)?;
        Ok((state, outcome))
    }

    #[cfg(test)]
    pub fn save(&self, state: &AppState) -> Result<()> {
        let _lock = FileLockGuard::acquire(self.lock_path())?;
        state.validate()?;
        self.write_atomic(state)
    }

    fn write_atomic(&self, state: &AppState) -> Result<()> {
        let serialized =
            serde_json::to_string_pretty(state).context("Failed to serialize app state")?;
        write_bytes_atomic(&self.path, serialized.as_bytes())
    }
}

/// Canonical atomic file writer: creates parent dirs, writes to a unique `create_new` temp
/// file in the destination directory, calls `sync_all`, atomically renames into place, and
/// cleans up the temp file on any error.
pub fn write_bytes_atomic(dest: &Path, bytes: &[u8]) -> Result<()> {
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("Failed to create directory {}", parent.display()))?;

    let tmp_name = format!(
        ".write.{}.{}.tmp",
        std::process::id(),
        Uuid::new_v4().simple()
    );
    let tmp_path = parent.join(tmp_name);

    let write_result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .with_context(|| format!("Failed to create temp file {}", tmp_path.display()))?;
        file.write_all(bytes)
            .with_context(|| format!("Failed to write temp file {}", tmp_path.display()))?;
        file.sync_all()
            .with_context(|| format!("Failed to flush temp file {}", tmp_path.display()))?;
        drop(file);

        fs::rename(&tmp_path, dest).with_context(|| {
            format!(
                "Failed to replace {} with {}",
                dest.display(),
                tmp_path.display()
            )
        })?;
        Ok(())
    })();

    if write_result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_result
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub fn format_relative_age(last: Option<DateTime<Utc>>, now: DateTime<Utc>) -> String {
    let Some(last) = last else {
        return "Never refreshed".to_string();
    };
    let elapsed = now.signed_duration_since(last);
    if elapsed < Duration::minutes(1) {
        "Just now".to_string()
    } else if elapsed < Duration::hours(1) {
        format!("{}m ago", elapsed.num_minutes())
    } else if elapsed < Duration::days(1) {
        format!("{}h ago", elapsed.num_hours())
    } else {
        format!("{}d ago", elapsed.num_days())
    }
}

/// Copies legacy `mega-keepalive/state.json` to `mega-pulse/state.json` atomically
/// under the destination file lock on first launch if the new state file does not exist yet.
pub fn migrate_legacy_state_file(legacy_path: &Path, new_path: &Path) -> Result<bool> {
    if new_path.exists() || !legacy_path.is_file() {
        return Ok(false);
    }
    let lock_name = new_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(STATE_FILE_NAME);
    let _lock = FileLockGuard::acquire(new_path.with_file_name(format!(".{lock_name}.lock")))?;
    // Re-check under the lock so concurrent GUI + Task Scheduler launches never clobber updates.
    if new_path.exists() || !legacy_path.is_file() {
        return Ok(false);
    }
    let raw = fs::read_to_string(legacy_path)
        .with_context(|| format!("Failed to read legacy state file {}", legacy_path.display()))?;
    // Validate JSON before migrating so corrupt legacy files aren't silently copied.
    let parsed: AppState = serde_json::from_str(&raw)
        .with_context(|| format!("Failed to parse legacy state file {}", legacy_path.display()))?;
    parsed.validate()?;

    write_bytes_atomic(new_path, raw.as_bytes())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freshness_thresholds_match_spec() {
        let now = Utc::now();
        let mut acc = AccountRecord::new("a@example.com".into(), "".into(), false);

        assert_eq!(acc.freshness(now), FreshnessStatus::Overdue);
        assert!(acc.is_due(now));

        acc.last_refreshed_at = Some(now - Duration::days(10));
        assert_eq!(acc.freshness(now), FreshnessStatus::Fresh);
        assert!(!acc.is_due(now));

        acc.last_refreshed_at = Some(now - Duration::days(30));
        assert_eq!(acc.freshness(now), FreshnessStatus::DueSoon);
        assert!(acc.is_due(now));

        acc.last_refreshed_at = Some(now - Duration::days(60));
        assert_eq!(acc.freshness(now), FreshnessStatus::DueSoon);

        acc.last_refreshed_at = Some(now - Duration::days(61));
        assert_eq!(acc.freshness(now), FreshnessStatus::Overdue);
    }

    #[test]
    fn history_is_capped_newest_first() {
        let mut state = AppState::default();
        let acc_id = Uuid::new_v4();
        for i in 0..250 {
            state.push_history(RunLogEntry::new(
                acc_id,
                "user@example.com",
                RunOutcome::Success,
                format!("Run {i}"),
                100,
            ));
        }
        assert_eq!(state.history.len(), MAX_HISTORY_ENTRIES);
        assert_eq!(state.history[0].message, "Run 249");
    }

    #[test]
    fn account_reordering_and_auto_select() {
        let mut state = AppState::default();
        let mut a1 = AccountRecord::new("a@example.com".into(), "A".into(), false);
        a1.quota_used_bytes = Some(100);
        a1.quota_total_bytes = Some(1000);
        let mut a2 = AccountRecord::new("b@example.com".into(), "B".into(), false);
        a2.quota_used_bytes = Some(200);
        a2.quota_total_bytes = Some(5000);
        let id2 = a2.id;
        state.accounts.push(a1);
        state.accounts.push(a2);

        assert_eq!(state.auto_select_account().unwrap().id, id2);
        assert!(state.move_account(id2, -1));
        assert_eq!(state.accounts[0].id, id2);
        assert!(!state.move_account(id2, -1));
        assert!(state.move_account(id2, 1));
        assert_eq!(state.accounts[1].id, id2);
    }

    #[test]
    fn state_store_round_trip_and_transactional_update() {
        let dir = std::env::temp_dir().join(format!("mega-keepalive-test-{}", Uuid::new_v4()));
        let store = StateStore::with_path(dir.join("state.json"));
        let mut state = AppState::default();
        state
            .accounts
            .push(AccountRecord::new("test@mega.nz".into(), "Archive".into(), true));
        store.save(&state).unwrap();

        let (updated, count) = store
            .update(|s| {
                s.accounts
                    .push(AccountRecord::new("second@mega.nz".into(), "".into(), false));
                Ok(s.accounts.len())
            })
            .unwrap();
        assert_eq!(count, 2);
        assert_eq!(updated.accounts.len(), 2);

        let loaded = store.load().unwrap();
        assert_eq!(loaded, updated);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn duplicate_account_ids_are_rejected_on_load() {
        let dir = std::env::temp_dir().join(format!("mega-keepalive-dup-{}", Uuid::new_v4()));
        let store = StateStore::with_path(dir.join("state.json"));
        let a1 = AccountRecord::new("a@example.com".into(), "".into(), false);
        let mut a2 = AccountRecord::new("b@example.com".into(), "".into(), false);
        a2.id = a1.id;
        let state = AppState {
            accounts: vec![a1, a2],
            ..AppState::default()
        };
        fs::create_dir_all(&dir).unwrap();
        fs::write(store.path(), serde_json::to_string(&state).unwrap()).unwrap();
        assert!(store.load().is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn email_validation_rejects_malformed_inputs() {
        assert!(is_valid_email("user@example.com"));
        assert!(is_valid_email("a.b+c@sub.mega.nz"));
        assert!(!is_valid_email(""));
        assert!(!is_valid_email("@."));
        assert!(!is_valid_email("user@domain"));
        assert!(!is_valid_email("user@.com"));
        assert!(!is_valid_email("user@domain."));
        assert!(!is_valid_email("user@a..b.com"));
        assert!(!is_valid_email("a@b@c.com"));
        assert!(!is_valid_email("user name@example.com"));
        assert!(!is_valid_email("-flag@example.com"));
    }

    #[test]
    fn reconcile_interrupted_transfers_marks_running_failed() {
        let mut state = AppState::default();
        state.push_transfer(TransferRecord {
            id: Uuid::new_v4(),
            account_id: Uuid::new_v4(),
            account_email: "u@example.com".into(),
            direction: TransferDirection::Upload,
            status: TransferStatus::Running,
            local_path: "C:\\a.txt".into(),
            remote_path: "/a.txt".into(),
            file_name: "a.txt".into(),
            size_bytes: 10,
            created_at: Utc::now(),
            completed_at: None,
            error: None,
        });
        assert_eq!(state.reconcile_interrupted_transfers(), 1);
        assert_eq!(state.transfers[0].status, TransferStatus::Failed);
        assert!(state.transfers[0].error.is_some());
    }

    #[test]
    fn migrate_legacy_state_file_copies_atomically_without_overwriting() {
        let dir = std::env::temp_dir().join(format!("megapulse-migrate-{}", Uuid::new_v4()));
        let legacy = dir.join("mega-keepalive").join("state.json");
        let target = dir.join("mega-pulse").join("state.json");
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        let mut s = AppState::default();
        s.accounts
            .push(AccountRecord::new("user@example.com".into(), "Main".into(), false));
        fs::write(&legacy, serde_json::to_string_pretty(&s).unwrap()).unwrap();

        assert!(migrate_legacy_state_file(&legacy, &target).unwrap());
        assert!(target.is_file());
        assert!(legacy.is_file()); // original preserved safely
        let loaded = StateStore::with_path(target.clone()).load().unwrap();
        assert_eq!(loaded.accounts.len(), 1);
        assert_eq!(loaded.accounts[0].email, "user@example.com");

        // Second call is a no-op once target exists
        assert!(!migrate_legacy_state_file(&legacy, &target).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_bytes_human_readable() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(20 * 1024 * 1024 * 1024), "20.00 GB");
    }
}
