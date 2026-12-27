use crate::state::CollisionStrategy;
use chrono::Utc;
use rand::Rng;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::process::Command;
use uuid::Uuid;

pub const KEEPALIVE_FOLDER_NAME: &str = "mega-pulse";
pub const HEARTBEAT_PREFIX: &str = ".mega-pulse-";
pub const LEGACY_HEARTBEAT_PREFIX: &str = ".mega-keepalive-";
pub const HEARTBEAT_SUFFIX: &str = ".txt";

const CMD_TIMEOUT: Duration = Duration::from_secs(60);
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshStep {
    LoggingIn,
    WaitingForMfa,
    FetchingQuota,
    PreparingFolder,
    CleaningOrphans,
    Uploading,
    Verifying,
    Deleting,
    LoggingOut,
}

impl RefreshStep {
    pub fn label(self) -> &'static str {
        match self {
            RefreshStep::LoggingIn => "Logging in via MEGAcmd…",
            RefreshStep::WaitingForMfa => "Waiting for 2FA code…",
            RefreshStep::FetchingQuota => "Checking storage quota…",
            RefreshStep::PreparingFolder => "Checking maintenance folder…",
            RefreshStep::CleaningOrphans => "Cleaning leftover heartbeats…",
            RefreshStep::Uploading => "Uploading heartbeat file…",
            RefreshStep::Verifying => "Verifying uploaded file…",
            RefreshStep::Deleting => "Permanently deleting heartbeat…",
            RefreshStep::LoggingOut => "Closing session…",
        }
    }

    pub fn progress_fraction(self) -> f32 {
        match self {
            RefreshStep::LoggingIn => 0.12,
            RefreshStep::WaitingForMfa => 0.18,
            RefreshStep::FetchingQuota => 0.28,
            RefreshStep::PreparingFolder => 0.42,
            RefreshStep::CleaningOrphans => 0.55,
            RefreshStep::Uploading => 0.70,
            RefreshStep::Verifying => 0.84,
            RefreshStep::Deleting => 0.94,
            RefreshStep::LoggingOut => 0.98,
        }
    }
}

#[derive(Debug, Error)]
pub enum RefreshError {
    #[error("MEGAcmd was not found. Install official MEGAcmd from https://mega.io/cmd and retry.")]
    MegaCmdNotFound,

    #[error("Multi-factor authentication (2FA) is required for this MEGA account.")]
    MfaRequired,

    #[error("Authentication failed. Verify your email, password, and 2FA code in Edit Account.")]
    InvalidCredentials,

    #[error("MEGA rate-limited this request. Wait a few minutes and try again.")]
    RateLimited,

    #[error("MEGA reports this account is blocked. Sign in at mega.nz to review account status.")]
    AccountBlocked,

    #[error("Account is over MEGA storage quota. Free up space on mega.nz and try again.")]
    OverQuota,

    #[error("No password found in Windows Credential Manager. Edit the account to re-save it.")]
    MissingPassword,

    #[error("{0} Update or clear the TOTP secret in Edit Account.")]
    TotpError(String),

    #[error("{0}")]
    Other(String),
}

#[derive(Debug, Clone)]
pub struct RefreshSuccess {
    pub quota_used_bytes: u64,
    pub quota_total_bytes: u64,
    pub cleaned_orphans: usize,
    pub uploaded_filename: String,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_exported: bool,
    pub size_bytes: u64,
    pub modified_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuseMountInfo {
    pub name: String,
    pub local_path: String,
    pub remote_path: String,
    pub is_enabled: bool,
    pub is_read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferExecResult {
    pub target_path: String,
    pub skipped: bool,
}

/// Checks if WinFsp is installed on Windows (required for MEGAcmd FUSE mounts).
pub fn is_winfsp_installed() -> bool {
    #[cfg(windows)]
    {
        let candidates = [
            std::env::var_os("ProgramFiles(x86)").map(|d| PathBuf::from(d).join("WinFsp")),
            std::env::var_os("ProgramFiles").map(|d| PathBuf::from(d).join("WinFsp")),
            Some(PathBuf::from(r"C:\Program Files (x86)\WinFsp")),
            Some(PathBuf::from(r"C:\Program Files\WinFsp")),
        ];
        candidates.into_iter().flatten().any(|p| p.exists())
    }
    #[cfg(not(windows))]
    {
        true
    }
}

fn is_bidi_or_control(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
        )
}

/// Removes C0/C1 control characters and Unicode bidi override/isolate characters.
pub fn strip_control_and_bidi(raw: &str) -> String {
    raw.chars().filter(|c| !is_bidi_or_control(*c)).collect()
}

/// Validates a remote path (e.g. `/` or `/Backups/2026`).
/// Rejects `.` / `..` segments, backslashes, wildcards (`*`, `?`), control/bidi chars,
/// and leading `-` option prefixes.
pub fn validate_remote_path(raw: &str) -> Result<String, RefreshError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return Ok("/".to_string());
    }
    if !trimmed.starts_with('/') {
        return Err(RefreshError::Other(
            "Remote MEGA path must start with '/'.".to_string(),
        ));
    }
    if trimmed.chars().any(is_bidi_or_control)
        || trimmed.contains('\\')
        || trimmed.contains('*')
        || trimmed.contains('?')
    {
        return Err(RefreshError::Other(
            "Remote MEGA path contains unsupported characters (\\, *, ?, or control characters)."
                .to_string(),
        ));
    }

    let mut clean_segments = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() {
            continue;
        }
        if seg == "." || seg == ".." {
            return Err(RefreshError::Other(
                "Remote MEGA path cannot contain '.' or '..' traversal segments.".to_string(),
            ));
        }
        clean_segments.push(seg);
    }

    if clean_segments.is_empty() {
        Ok("/".to_string())
    } else {
        Ok(format!("/{}", clean_segments.join("/")))
    }
}

/// Normalizes and validates an account's maintenance folder (e.g. `mega-pulse` -> `/mega-pulse`).
/// Never resolves to root `/` and rejects traversal, wildcards, backslashes, or leading `-`.
pub fn normalize_remote_folder(raw: &str) -> Result<String, RefreshError> {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() {
        return Ok(format!("/{KEEPALIVE_FOLDER_NAME}"));
    }
    if trimmed.starts_with('-') {
        return Err(RefreshError::Other(
            "Maintenance folder name cannot start with '-'.".to_string(),
        ));
    }
    let candidate = format!("/{trimmed}");
    let validated = validate_remote_path(&candidate)?;
    if validated == "/" {
        return Err(RefreshError::Other(
            "Maintenance folder cannot be root '/'.".to_string(),
        ));
    }
    Ok(validated)
}

/// Validates a WinFsp mount name against `^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`.
pub fn validate_mount_name(raw: &str) -> Result<String, RefreshError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(RefreshError::Other(
            "Mount name must be 1 to 64 characters long.".to_string(),
        ));
    }
    let mut chars = trimmed.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphanumeric());
    let rest_ok = chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !first_ok || !rest_ok {
        return Err(RefreshError::Other(
            "Mount name must start with a letter or number and contain only letters, numbers, '.', '_', or '-'."
                .to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

/// Strictly matches only heartbeat files created by this tool (current `.mega-pulse-*.txt`
/// or legacy `.mega-keepalive-*.txt`). User files are never matched, even if placed inside `/mega-pulse`.
pub fn is_heartbeat_filename(name: &str) -> bool {
    if name.contains('/') || name.contains('\\') || name.contains('*') || name.contains('?') {
        return false;
    }
    if !name.ends_with(HEARTBEAT_SUFFIX) {
        return false;
    }
    let prefix = if name.starts_with(HEARTBEAT_PREFIX) {
        HEARTBEAT_PREFIX
    } else if name.starts_with(LEGACY_HEARTBEAT_PREFIX) {
        LEGACY_HEARTBEAT_PREFIX
    } else {
        return false;
    };
    let middle = &name[prefix.len()..name.len() - HEARTBEAT_SUFFIX.len()];
    !middle.is_empty()
        && middle
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn build_heartbeat_file() -> (String, Vec<u8>) {
    let now = Utc::now();
    let suffix: u32 = rand::rng().random_range(0..=0x00FF_FFFF);
    let filename = format!(
        "{HEARTBEAT_PREFIX}{}-{suffix:06x}{HEARTBEAT_SUFFIX}",
        now.format("%Y%m%dT%H%M%SZ")
    );
    let body = format!(
        "mega-pulse heartbeat\ntimestamp: {}\n",
        now.to_rfc3339()
    );
    (filename, body.into_bytes())
}

/// Strips URLs / query strings (such as MEGA's `?sid=...` session token) and
/// removes control & bidi characters so external tool errors never leak secrets or inject ANSI escapes.
pub fn sanitize_untrusted_text(raw: &str) -> String {
    let mut cleaned = String::with_capacity(raw.len());
    for word in raw.split_whitespace() {
        if !cleaned.is_empty() {
            cleaned.push(' ');
        }
        let lower = word.to_ascii_lowercase();
        if lower.contains("http://") || lower.contains("https://") || lower.contains("sid=") {
            cleaned.push_str("[redacted-url]");
        } else {
            for ch in word.chars() {
                if !is_bidi_or_control(ch) {
                    cleaned.push(ch);
                }
            }
        }
    }
    cleaned
}

pub fn locate_mega_client() -> Result<PathBuf, RefreshError> {
    if let Ok(explicit) = std::env::var("MEGA_CLIENT_PATH") {
        let p = PathBuf::from(explicit.trim());
        if p.is_file() {
            return Ok(p);
        }
    }

    #[cfg(windows)]
    {
        let candidates = [
            std::env::var_os("LOCALAPPDATA")
                .map(|d| PathBuf::from(d).join("MEGAcmd").join("MEGAclient.exe")),
            std::env::var_os("ProgramFiles")
                .map(|d| PathBuf::from(d).join("MEGAcmd").join("MEGAclient.exe")),
            std::env::var_os("ProgramFiles(x86)")
                .map(|d| PathBuf::from(d).join("MEGAcmd").join("MEGAclient.exe")),
        ];
        for candidate in candidates.into_iter().flatten() {
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join("MEGAclient.exe");
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
    }

    #[cfg(not(windows))]
    {
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join("mega-cmd-client");
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
    }

    Err(RefreshError::MegaCmdNotFound)
}

struct CmdOutput {
    success: bool,
    exit_code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl CmdOutput {
    fn combined(&self) -> String {
        let out = self.stdout.trim();
        let err = self.stderr.trim();
        match (out.is_empty(), err.is_empty()) {
            (true, true) => String::new(),
            (false, true) => out.to_string(),
            (true, false) => err.to_string(),
            (false, false) => format!("{out} | {err}"),
        }
    }

    fn combined_lines(&self) -> String {
        let out = self.stdout.trim();
        let err = self.stderr.trim();
        match (out.is_empty(), err.is_empty()) {
            (true, true) => String::new(),
            (false, true) => out.to_string(),
            (true, false) => err.to_string(),
            (false, false) => format!("{out}\n{err}"),
        }
    }
}

async fn run_mega_cmd_with_timeout(
    client_path: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<CmdOutput, RefreshError> {
    let mut cmd = Command::new(client_path);
    cmd.args(args)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null());

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = tokio::time::timeout(timeout, cmd.output())
        .await
        .map_err(|_| {
            RefreshError::Other(format!(
                "MEGAcmd command timed out after {}s. Check your network connection and retry.",
                timeout.as_secs()
            ))
        })?
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                RefreshError::MegaCmdNotFound
            } else {
                RefreshError::Other(format!(
                    "Failed to launch MEGAcmd: {}. Reinstall MEGAcmd if this persists.",
                    sanitize_untrusted_text(&err.to_string())
                ))
            }
        })?;

    Ok(CmdOutput {
        success: output.status.success(),
        exit_code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

async fn run_mega_cmd(client_path: &Path, args: &[&str]) -> Result<CmdOutput, RefreshError> {
    run_mega_cmd_with_timeout(client_path, args, CMD_TIMEOUT).await
}

/// Enforces HTTPS transfers in MEGAcmd (`https on`), failing closed if the command fails.
async fn enforce_https(client_path: &Path) -> Result<(), RefreshError> {
    let out = run_mega_cmd(client_path, &["https", "on"]).await?;
    if !out.success {
        return Err(classify_operation_error(
            "Could not enforce HTTPS transfers in MEGAcmd",
            &out,
        ));
    }
    Ok(())
}

/// Public wrapper to ensure HTTPS is enabled when adopting an already-active MEGAcmd session.
pub async fn ensure_https_enabled() -> Result<(), RefreshError> {
    let client_path = locate_mega_client()?;
    enforce_https(&client_path).await
}

fn classify_login_error(combined_output: &str, exit_code: Option<i32>) -> RefreshError {
    let lower = combined_output.to_ascii_lowercase();
    if lower.contains("multi-factor")
        || lower.contains("multifactor")
        || lower.contains("auth-code")
        || lower.contains("mfa")
        || lower.contains("2fa")
        || exit_code == Some(26)
    {
        return RefreshError::MfaRequired;
    }
    if lower.contains("blocked") || lower.contains("suspended") || exit_code == Some(16) {
        return RefreshError::AccountBlocked;
    }
    if lower.contains("too many")
        || lower.contains("rate limit")
        || lower.contains("temporarily")
        || exit_code == Some(4)
    {
        return RefreshError::RateLimited;
    }
    if lower.contains("invalid")
        || lower.contains("wrong")
        || lower.contains("incorrect")
        || lower.contains("access denied")
        || lower.contains("not found")
        || lower.contains("login failed")
        || exit_code == Some(9)
        || exit_code == Some(11)
    {
        return RefreshError::InvalidCredentials;
    }
    let detail = sanitize_untrusted_text(combined_output);
    if detail.is_empty() {
        RefreshError::Other(
            "MEGAcmd login failed with no output. Verify MEGAcmd is working and try again."
                .to_string(),
        )
    } else {
        RefreshError::Other(format!(
            "MEGAcmd login failed: {detail}. Check your credentials or network and try again."
        ))
    }
}

/// Removes MEGAcmd's boxed ASCII quota-warning banners (`---...---` and `| ... |`)
/// and extracts clean error lines (stripping `[timestamp cmd ERR ...]` noise) so
/// UI toasts stay concise and readable.
fn clean_megacmd_error_text(raw: &str) -> String {
    let mut kept = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Skip ASCII box borders (`--------`) and boxed banner rows (`| ... |`).
        if trimmed.chars().all(|c| c == '-' || c == '=')
            || (trimmed.starts_with('|') && trimmed.ends_with('|'))
        {
            continue;
        }
        // Strip leading `[2026-12-27_05-04-03.454702 cmd ERR ...]` wrapper if present.
        if let Some(idx) = trimmed.find("cmd ERR") {
            let after = trimmed[idx + "cmd ERR".len()..].trim();
            let msg = after.strip_suffix(']').unwrap_or(after).trim();
            if !msg.is_empty() {
                kept.push(msg.to_string());
                continue;
            }
        }
        kept.push(trimmed.to_string());
    }
    let joined = kept.join(" ");
    let safe = sanitize_untrusted_text(&joined);
    if safe.chars().count() > 220 {
        let truncated: String = safe.chars().take(219).collect();
        format!("{truncated}…")
    } else {
        safe
    }
}

fn classify_operation_error(context: &str, out: &CmdOutput) -> RefreshError {
    let combined = out.combined();
    let lower = combined.to_ascii_lowercase();
    if lower.contains("over quota")
        || lower.contains("not enough quota")
        || lower.contains("storage quota")
        || out.exit_code == Some(17)
        || out.exit_code == Some(24)
    {
        return RefreshError::OverQuota;
    }
    if lower.contains("too many") || lower.contains("rate limit") || out.exit_code == Some(4) {
        return RefreshError::RateLimited;
    }
    let safe = clean_megacmd_error_text(&out.combined_lines());
    if safe.is_empty() {
        RefreshError::Other(format!(
            "{context} (MEGAcmd exited with {:?}).",
            out.exit_code
        ))
    } else {
        RefreshError::Other(format!("{context}: {safe}"))
    }
}

/// Parses `MEGAclient.exe df` output (byte units, without `-h`):
/// `USED STORAGE:               184260                     0.00% of 21474836480`
pub fn parse_df_output(output: &str) -> Option<(u64, u64)> {
    for line in output.lines() {
        let trimmed = line.trim();
        let upper = trimmed.to_ascii_uppercase();
        if let Some(rest) = upper.strip_prefix("USED STORAGE:") {
            let tokens: Vec<&str> = rest.split_whitespace().collect();
            let used = tokens.first()?.parse::<u64>().ok()?;
            let of_idx = tokens.iter().position(|t| *t == "OF")?;
            let total = tokens.get(of_idx + 1)?.parse::<u64>().ok()?;
            return Some((used, total));
        }
    }
    None
}

/// Parses `MEGAclient.exe ls /mega-pulse` output into direct child entry names.
pub fn parse_ls_output(output: &str) -> Vec<String> {
    let mut entries = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('/') && trimmed.ends_with(':') {
            continue;
        }
        entries.push(trimmed.to_string());
    }
    entries
}

/// Advances a byte cursor past the next whitespace-delimited token and returns `(token, next_offset)`.
fn next_token_slice(s: &str, mut cursor: usize) -> Option<(&str, usize)> {
    let bytes = s.as_bytes();
    while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
        cursor += 1;
    }
    let start = cursor;
    while cursor < bytes.len() && !bytes[cursor].is_ascii_whitespace() {
        cursor += 1;
    }
    if start == cursor {
        None
    } else {
        Some((&s[start..cursor], cursor))
    }
}

/// Parses `MEGAclient.exe ls -l --time-format=ISO6081_WITH_TIME <dir>` into structured entries.
/// Safely advances past the first 4 columns by byte offset (avoiding column-collision slicing)
/// and drops any unsafe entry names (`.`, `..`, path separators, wildcards, control/bidi chars).
pub fn parse_ls_long_output(output: &str, parent_dir: &str) -> Vec<RemoteEntry> {
    let normalized_parent = match validate_remote_path(parent_dir) {
        Ok(p) if p == "/" => String::new(),
        Ok(p) => p,
        Err(_) => String::new(),
    };

    let mut entries = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.trim().is_empty()
            || trimmed.starts_with("FLAGS ")
            || (trimmed.starts_with('/') && trimmed.ends_with(':'))
        {
            continue;
        }

        let Some((flags, c1)) = next_token_slice(trimmed, 0) else {
            continue;
        };
        let Some((_vers, c2)) = next_token_slice(trimmed, c1) else {
            continue;
        };
        let Some((size_tok, c3)) = next_token_slice(trimmed, c2) else {
            continue;
        };
        let Some((date_tok, c4)) = next_token_slice(trimmed, c3) else {
            continue;
        };

        if flags.len() < 4 || !date_tok.contains('T') {
            continue;
        }

        let raw_name = trimmed[c4..].trim_start();
        if raw_name.is_empty() || raw_name.chars().any(is_bidi_or_control) {
            continue;
        }
        if raw_name == "."
            || raw_name == ".."
            || raw_name.contains('/')
            || raw_name.contains('\\')
            || raw_name.contains('*')
            || raw_name.contains('?')
        {
            continue;
        }

        let is_dir = flags.starts_with('d') || flags.starts_with('r');
        let is_exported = flags.as_bytes().get(1) == Some(&b'e');
        let size_bytes = if size_tok == "-" {
            0
        } else {
            size_tok.parse::<u64>().unwrap_or(0)
        };
        let full_path = format!("{normalized_parent}/{raw_name}");
        if validate_remote_path(&full_path).is_err() {
            continue;
        }

        entries.push(RemoteEntry {
            name: raw_name.to_string(),
            path: full_path,
            is_dir,
            is_exported,
            size_bytes,
            modified_at: strip_control_and_bidi(&date_tok.replace('T', " ")),
        });
    }

    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    entries
}

/// Parses `MEGAclient.exe fuse-show [--disable-path-collapse]` table output:
/// ```text
/// NAME LOCAL_PATH REMOTE_PATH PERSISTENT ENABLED
/// Main Z:         /           NO         YES
///
/// Local cache: 206.00 B used in total. See "mega-help --streaming".
/// Use "mega-fuse-show <NAME|LOCAL_PATH>" to get further details on a specific mount.
/// ```
/// Strictly reads rows between the `NAME LOCAL_PATH REMOTE_PATH ...` header and the
/// first blank/footer line so disclaimer, cache, and help text never appear as phantom mounts.
pub fn parse_fuse_show_output(output: &str) -> Vec<FuseMountInfo> {
    let mut mounts = Vec::new();
    let mut in_table = false;

    for line in output.lines() {
        let trimmed = line.trim();
        if !in_table {
            let upper = trimmed.to_ascii_uppercase();
            if upper.starts_with("NAME")
                && upper.contains("LOCAL_PATH")
                && upper.contains("REMOTE_PATH")
            {
                in_table = true;
            }
            continue;
        }

        // Allow an optional header divider line immediately under the column header.
        if mounts.is_empty()
            && !trimmed.is_empty()
            && trimmed.chars().all(|c| c == '-' || c == '=')
        {
            continue;
        }

        // Blank line or footer text ends the mount table.
        if trimmed.is_empty()
            || trimmed.starts_with("---")
            || trimmed.starts_with('|')
            || trimmed.starts_with("Local cache:")
            || trimmed.starts_with("Use ")
            || trimmed.eq_ignore_ascii_case("there are no mounts")
        {
            break;
        }

        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if tokens.len() < 5 {
            continue;
        }
        let Ok(name) = validate_mount_name(tokens[0]) else {
            continue;
        };

        let enabled_tok = tokens[tokens.len() - 1];
        let persistent_tok = tokens[tokens.len() - 2];
        if !(enabled_tok.eq_ignore_ascii_case("YES") || enabled_tok.eq_ignore_ascii_case("NO"))
            || !(persistent_tok.eq_ignore_ascii_case("YES")
                || persistent_tok.eq_ignore_ascii_case("NO"))
        {
            continue;
        }

        // Middle tokens hold LOCAL_PATH followed by REMOTE_PATH (which always starts with '/').
        // Finding the first token starting with '/' preserves spaces in Windows local mount paths.
        let middle = &tokens[1..tokens.len() - 2];
        let remote_idx = middle
            .iter()
            .enumerate()
            .skip(1)
            .find_map(|(i, t)| t.starts_with('/').then_some(i))
            .unwrap_or(1);

        let local_raw = strip_control_and_bidi(&middle[..remote_idx].join(" "));
        let local_path = if local_raw.is_empty() {
            "Local WinFsp drive".to_string()
        } else {
            local_raw
        };

        let remote_joined = middle[remote_idx..].join(" ");
        let remote_path = if remote_joined.is_empty() {
            "/".to_string()
        } else {
            strip_control_and_bidi(&remote_joined)
        };

        let is_enabled = enabled_tok.eq_ignore_ascii_case("YES");
        let lower = trimmed.to_ascii_lowercase();
        let is_read_only = lower.contains("read-only")
            || lower.contains("readonly")
            || tokens.iter().any(|t| t.eq_ignore_ascii_case("ro"));

        mounts.push(FuseMountInfo {
            name,
            local_path,
            remote_path,
            is_enabled,
            is_read_only,
        });
    }
    mounts
}

/// Extracts the mounted drive letter or local path from `fuse-add` output
/// (e.g. `Temporarily enabled mount "Main" on "Z:"` -> `Some("Z:")`), ignoring the
/// multi-paragraph Disclaimer banner.
fn extract_mount_drive_from_output(output: &str) -> Option<String> {
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(pos) = trimmed.rfind(" on \"") {
            let rest = &trimmed[pos + 5..];
            if let Some(end) = rest.find('"') {
                let drive = strip_control_and_bidi(&rest[..end]);
                if !drive.is_empty() {
                    return Some(drive);
                }
            }
        }
    }
    None
}

fn extract_mega_url(stdout: &str) -> Option<String> {
    for word in stdout.split_whitespace() {
        let cleaned = word.trim_matches(|c: char| c == '(' || c == ')' || c == ',' || c == ';');
        let lower = cleaned.to_ascii_lowercase();
        if (lower.starts_with("https://mega.nz/") || lower.starts_with("https://mega.io/"))
            && !lower.contains("sid=")
            && !cleaned.chars().any(|c| c.is_whitespace() || is_bidi_or_control(c))
        {
            return Some(cleaned.to_string());
        }
    }
    None
}

struct TempHeartbeatFile {
    dir: PathBuf,
    file_path: PathBuf,
}

impl TempHeartbeatFile {
    fn create(filename: &str, payload: &[u8]) -> Result<Self, RefreshError> {
        let dir = std::env::temp_dir().join(format!("mega-pulse-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).map_err(|e| {
            RefreshError::Other(format!(
                "Could not create temp directory for heartbeat upload: {}. Check disk space and retry.",
                sanitize_untrusted_text(&e.to_string())
            ))
        })?;
        let file_path = dir.join(filename);
        let write_res = (|| -> std::io::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&file_path)?;
            file.write_all(payload)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(e) = write_res {
            let _ = fs::remove_dir_all(&dir);
            return Err(RefreshError::Other(format!(
                "Could not write temp heartbeat file: {}. Check disk space and retry.",
                sanitize_untrusted_text(&e.to_string())
            )));
        }
        Ok(Self { dir, file_path })
    }
}

impl Drop for TempHeartbeatFile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct TempUploadCopy {
    dir: PathBuf,
    file_path: PathBuf,
}

impl TempUploadCopy {
    fn from_source(src: &Path, renamed_filename: &str) -> Result<Self, RefreshError> {
        let dir = std::env::temp_dir().join(format!("mega-upload-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).map_err(|e| {
            RefreshError::Other(format!(
                "Could not create temp directory for collision-renamed upload: {}",
                sanitize_untrusted_text(&e.to_string())
            ))
        })?;
        let file_path = dir.join(renamed_filename);
        if let Err(e) = fs::copy(src, &file_path) {
            let _ = fs::remove_dir_all(&dir);
            return Err(RefreshError::Other(format!(
                "Could not stage renamed upload file: {}",
                sanitize_untrusted_text(&e.to_string())
            )));
        }
        Ok(Self { dir, file_path })
    }
}

impl Drop for TempUploadCopy {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn split_stem_ext(name: &str) -> (&str, Option<&str>) {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => (stem, Some(ext)),
        _ => (name, None),
    }
}

fn next_available_name<F>(base_name: &str, mut exists: F) -> String
where
    F: FnMut(&str) -> bool,
{
    if !exists(base_name) {
        return base_name.to_string();
    }
    let (stem, ext) = split_stem_ext(base_name);
    for n in 1u32..=9999 {
        let candidate = match ext {
            Some(e) => format!("{stem} ({n}).{e}"),
            None => format!("{stem} ({n})"),
        };
        if !exists(&candidate) {
            return candidate;
        }
    }
    format!("{base_name}-{}", Uuid::new_v4().simple())
}

/// Logs into MEGAcmd as the given account (logging out any prior session and enforcing HTTPS).
pub async fn login_session(
    email: &str,
    password: &str,
    mfa_code: Option<&str>,
) -> Result<(), RefreshError> {
    let trimmed_email = email.trim();
    if trimmed_email.is_empty() || trimmed_email.starts_with('-') {
        return Err(RefreshError::InvalidCredentials);
    }
    let client_path = locate_mega_client()?;
    let _ = run_mega_cmd(&client_path, &["logout"]).await;
    enforce_https(&client_path).await?;

    let auth_flag =
        mfa_code.map(|code| zeroize::Zeroizing::new(format!("--auth-code={}", code.trim())));
    let login_out = if let Some(ref flag) = auth_flag {
        run_mega_cmd(
            &client_path,
            &["login", flag.as_str(), trimmed_email, password],
        )
        .await?
    } else {
        run_mega_cmd(&client_path, &["login", trimmed_email, password]).await?
    };

    if !login_out.success {
        return Err(classify_login_error(
            &login_out.combined(),
            login_out.exit_code,
        ));
    }
    Ok(())
}

pub async fn logout_session() -> Result<(), RefreshError> {
    let client_path = locate_mega_client()?;
    let _ = run_mega_cmd(&client_path, &["logout"]).await?;
    Ok(())
}

pub async fn current_whoami() -> Result<Option<String>, RefreshError> {
    let client_path = locate_mega_client()?;
    let out = run_mega_cmd(&client_path, &["whoami"]).await?;
    if !out.success {
        return Ok(None);
    }
    // Output: `Account e-mail: user@example.com`
    for line in out.stdout.lines() {
        if let Some((_, email)) = line.split_once(':') {
            let trimmed = email.trim();
            if !trimmed.is_empty() && trimmed.contains('@') {
                return Ok(Some(strip_control_and_bidi(trimmed)));
            }
        }
    }
    Ok(None)
}

async fn fetch_quota_with(client_path: &Path) -> Result<(u64, u64), RefreshError> {
    let df_out = run_mega_cmd(client_path, &["df"]).await?;
    if !df_out.success {
        return Err(classify_operation_error(
            "Failed to fetch storage quota",
            &df_out,
        ));
    }
    parse_df_output(&df_out.stdout).ok_or_else(|| {
        RefreshError::Other(
            "Could not parse storage quota from MEGAcmd `df` output. Update MEGAcmd and retry."
                .to_string(),
        )
    })
}

pub async fn fetch_quota_active() -> Result<(u64, u64), RefreshError> {
    let client_path = locate_mega_client()?;
    fetch_quota_with(&client_path).await
}

pub async fn list_remote_dir(remote_path: &str) -> Result<Vec<RemoteEntry>, RefreshError> {
    let client_path = locate_mega_client()?;
    let path = validate_remote_path(remote_path)?;
    let out = run_mega_cmd(
        &client_path,
        &["ls", "-l", "--time-format=ISO6081_WITH_TIME", &path],
    )
    .await?;
    if !out.success {
        return Err(classify_operation_error("Failed to list remote folder", &out));
    }
    Ok(parse_ls_long_output(&out.stdout, &path))
}

pub async fn create_remote_folder(remote_path: &str) -> Result<(), RefreshError> {
    let client_path = locate_mega_client()?;
    let path = validate_remote_path(remote_path)?;
    if path == "/" {
        return Err(RefreshError::Other("Cannot create root '/'.".to_string()));
    }
    let out = run_mega_cmd(&client_path, &["mkdir", "-p", &path]).await?;
    if !out.success {
        return Err(classify_operation_error("Failed to create folder", &out));
    }
    Ok(())
}

pub async fn rename_or_move_remote(src: &str, dst: &str) -> Result<(), RefreshError> {
    let client_path = locate_mega_client()?;
    let clean_src = validate_remote_path(src)?;
    let clean_dst = validate_remote_path(dst)?;
    if clean_src == "/" || clean_dst == "/" {
        return Err(RefreshError::Other(
            "Cannot rename or overwrite root '/'.".to_string(),
        ));
    }
    let out = run_mega_cmd(&client_path, &["mv", &clean_src, &clean_dst]).await?;
    if !out.success {
        return Err(classify_operation_error("Failed to rename or move item", &out));
    }
    Ok(())
}

pub async fn delete_remote_path(remote_path: &str, is_dir: bool) -> Result<(), RefreshError> {
    let client_path = locate_mega_client()?;
    let clean_path = validate_remote_path(remote_path)?;
    if clean_path == "/" {
        return Err(RefreshError::Other(
            "Refusing to delete Cloud Drive root '/'.".to_string(),
        ));
    }
    let out = if is_dir {
        run_mega_cmd(&client_path, &["rm", "-r", "-f", &clean_path]).await?
    } else {
        run_mega_cmd(&client_path, &["rm", "-f", &clean_path]).await?
    };
    if !out.success {
        return Err(classify_operation_error("Failed to delete item", &out));
    }
    Ok(())
}

pub async fn upload_local_file(
    local_path: &Path,
    remote_dir: &str,
    strategy: CollisionStrategy,
) -> Result<TransferExecResult, RefreshError> {
    let client_path = locate_mega_client()?;
    let clean_dir = validate_remote_path(remote_dir)?;
    enforce_https(&client_path).await?;

    let orig_name = local_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| RefreshError::Other("Local filename is not valid UTF-8.".to_string()))?;
    if orig_name.is_empty()
        || orig_name == "."
        || orig_name == ".."
        || orig_name.contains('/')
        || orig_name.contains('\\')
        || orig_name.chars().any(is_bidi_or_control)
    {
        return Err(RefreshError::Other(
            "Local filename contains unsupported characters.".to_string(),
        ));
    }

    let prefix = if clean_dir == "/" {
        String::new()
    } else {
        clean_dir.clone()
    };
    let dest_dir_slash = if clean_dir == "/" {
        "/".to_string()
    } else {
        format!("{clean_dir}/")
    };

    let existing_entries = list_remote_dir(&clean_dir).await.unwrap_or_default();
    let existing = existing_entries
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case(orig_name));

    let mut staged_copy: Option<TempUploadCopy> = None;
    let final_name = match (existing, strategy) {
        (Some(_), CollisionStrategy::Skip) => {
            return Ok(TransferExecResult {
                target_path: format!("{prefix}/{orig_name}"),
                skipped: true,
            });
        }
        (Some(entry), CollisionStrategy::Replace) => {
            if entry.is_dir {
                return Err(RefreshError::Other(format!(
                    "Cannot replace remote folder '{}' with a file.",
                    entry.name
                )));
            }
            delete_remote_path(&entry.path, false).await?;
            orig_name.to_string()
        }
        (Some(_), CollisionStrategy::Rename) => {
            let candidate = next_available_name(orig_name, |name| {
                existing_entries
                    .iter()
                    .any(|e| e.name.eq_ignore_ascii_case(name))
            });
            staged_copy = Some(TempUploadCopy::from_source(local_path, &candidate)?);
            candidate
        }
        (None, _) => orig_name.to_string(),
    };

    let upload_path = staged_copy
        .as_ref()
        .map(|s| s.file_path.as_path())
        .unwrap_or(local_path);
    let local_str = upload_path
        .to_str()
        .ok_or_else(|| RefreshError::Other("Local path is not valid UTF-8.".to_string()))?;

    let out = run_mega_cmd_with_timeout(
        &client_path,
        &["put", "-c", local_str, &dest_dir_slash],
        TRANSFER_TIMEOUT,
    )
    .await?;
    drop(staged_copy);
    if !out.success {
        return Err(classify_operation_error("Upload failed", &out));
    }
    Ok(TransferExecResult {
        target_path: format!("{prefix}/{final_name}"),
        skipped: false,
    })
}

pub async fn download_remote_file(
    remote_path: &str,
    local_dir: &Path,
    strategy: CollisionStrategy,
) -> Result<TransferExecResult, RefreshError> {
    let client_path = locate_mega_client()?;
    let clean_remote = validate_remote_path(remote_path)?;
    if clean_remote == "/" {
        return Err(RefreshError::Other(
            "Select a specific file or folder to download.".to_string(),
        ));
    }
    enforce_https(&client_path).await?;

    fs::create_dir_all(local_dir).map_err(|e| {
        RefreshError::Other(format!(
            "Could not create download directory: {}",
            sanitize_untrusted_text(&e.to_string())
        ))
    })?;

    let base_name = clean_remote
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("download");
    let default_target = local_dir.join(base_name);

    let dest_arg_path: PathBuf = if default_target.exists() {
        match strategy {
            CollisionStrategy::Skip => {
                return Ok(TransferExecResult {
                    target_path: default_target.to_string_lossy().into_owned(),
                    skipped: true,
                });
            }
            CollisionStrategy::Replace => {
                if default_target.is_dir() {
                    fs::remove_dir_all(&default_target)
                } else {
                    fs::remove_file(&default_target)
                }
                .map_err(|e| {
                    RefreshError::Other(format!(
                        "Could not replace existing local path: {}",
                        sanitize_untrusted_text(&e.to_string())
                    ))
                })?;
                local_dir.to_path_buf()
            }
            CollisionStrategy::Rename => {
                let candidate = next_available_name(base_name, |name| local_dir.join(name).exists());
                local_dir.join(candidate)
            }
        }
    } else {
        local_dir.to_path_buf()
    };

    let dest_str = dest_arg_path
        .to_str()
        .ok_or_else(|| RefreshError::Other("Download path is not valid UTF-8.".to_string()))?;
    let out = run_mega_cmd_with_timeout(
        &client_path,
        &["get", &clean_remote, dest_str],
        TRANSFER_TIMEOUT,
    )
    .await?;
    if !out.success {
        return Err(classify_operation_error("Download failed", &out));
    }
    let final_path = if dest_arg_path == local_dir {
        default_target
    } else {
        dest_arg_path
    };
    Ok(TransferExecResult {
        target_path: final_path.to_string_lossy().into_owned(),
        skipped: false,
    })
}

pub async fn export_public_link(remote_path: &str) -> Result<String, RefreshError> {
    let client_path = locate_mega_client()?;
    let clean_path = validate_remote_path(remote_path)?;
    let out = run_mega_cmd(&client_path, &["export", "-a", "-f", &clean_path]).await?;
    if out.success {
        if let Some(url) = extract_mega_url(&out.stdout) {
            return Ok(url);
        }
    }
    // If already exported, query existing export link from stdout only.
    let existing = run_mega_cmd(&client_path, &["export", &clean_path]).await?;
    if existing.success {
        if let Some(url) = extract_mega_url(&existing.stdout) {
            return Ok(url);
        }
    }
    Err(classify_operation_error("Failed to create public link", &out))
}

pub async fn revoke_public_link(remote_path: &str) -> Result<(), RefreshError> {
    let client_path = locate_mega_client()?;
    let clean_path = validate_remote_path(remote_path)?;
    let out = run_mega_cmd(&client_path, &["export", "-d", &clean_path]).await?;
    if !out.success {
        return Err(classify_operation_error("Failed to revoke public link", &out));
    }
    Ok(())
}

/// Returns `true` iff MEGAcmd is currently authenticated as `email` (case-insensitive).
pub async fn is_active_session_for(email: &str) -> bool {
    current_whoami()
        .await
        .ok()
        .flatten()
        .is_some_and(|e| e.eq_ignore_ascii_case(email.trim()))
}

/// Fetches storage quota on the already-authenticated MEGAcmd session with fail-closed HTTPS.
pub async fn fetch_quota_on_active_session() -> Result<(u64, u64), RefreshError> {
    let client_path = locate_mega_client()?;
    enforce_https(&client_path).await?;
    fetch_quota_with(&client_path).await
}

pub async fn list_fuse_mounts() -> Result<Vec<FuseMountInfo>, RefreshError> {
    let client_path = locate_mega_client()?;
    let out = run_mega_cmd(&client_path, &["fuse-show", "--disable-path-collapse"]).await?;
    if out.success {
        return Ok(parse_fuse_show_output(&out.stdout));
    }
    // Older MEGAcmd builds may reject `--disable-path-collapse`; fall back once before failing closed.
    let fallback = run_mega_cmd(&client_path, &["fuse-show"]).await?;
    if fallback.success {
        return Ok(parse_fuse_show_output(&fallback.stdout));
    }
    Err(classify_operation_error(
        "Failed to query active WinFsp mounts",
        &fallback,
    ))
}

pub async fn add_fuse_mount(
    mount_name: &str,
    remote_path: &str,
    read_only: bool,
) -> Result<Option<String>, RefreshError> {
    if !is_winfsp_installed() {
        return Err(RefreshError::Other(
            "WinFsp is not installed. Re-run the MEGAcmd installer with WinFsp enabled to mount MEGA drives locally."
                .to_string(),
        ));
    }
    let clean_name = validate_mount_name(mount_name)?;
    let clean_remote = validate_remote_path(remote_path)?;
    let client_path = locate_mega_client()?;
    enforce_https(&client_path).await?;

    let name_arg = format!("--name={clean_name}");
    let out = if read_only {
        run_mega_cmd(
            &client_path,
            &["fuse-add", &name_arg, "--read-only", "--transient", &clean_remote],
        )
        .await?
    } else {
        run_mega_cmd(
            &client_path,
            &["fuse-add", &name_arg, "--transient", &clean_remote],
        )
        .await?
    };
    if !out.success {
        return Err(classify_operation_error(
            "Failed to mount MEGA drive via WinFsp",
            &out,
        ));
    }
    Ok(extract_mount_drive_from_output(&out.stdout))
}

pub async fn remove_fuse_mount(mount_name: &str) -> Result<(), RefreshError> {
    let clean_name = validate_mount_name(mount_name)?;
    let client_path = locate_mega_client()?;
    let _ = run_mega_cmd(&client_path, &["fuse-disable", &clean_name]).await;
    let out = run_mega_cmd(&client_path, &["fuse-remove", &clean_name]).await?;
    if !out.success {
        return Err(classify_operation_error("Failed to unmount MEGA drive", &out));
    }
    Ok(())
}

/// Logs in, fetches storage quota, and logs out (for Quota Refresh / Connection Test).
pub async fn run_quota_check(
    email: &str,
    password: &str,
    mfa_code: Option<&str>,
) -> Result<(u64, u64), RefreshError> {
    login_session(email, password, mfa_code).await?;
    let res = fetch_quota_active().await;
    let _ = logout_session().await;
    res
}

/// Runs the upload-verify-delete heartbeat directly on an already-authenticated MEGAcmd
/// session without logging out or disturbing active WinFsp mounts.
pub async fn run_account_heartbeat_on_active_session<F>(
    maintenance_folder: &str,
    mut on_step: F,
) -> Result<RefreshSuccess, RefreshError>
where
    F: FnMut(RefreshStep),
{
    let started = Instant::now();
    let client_path = locate_mega_client()?;
    let remote_folder = normalize_remote_folder(maintenance_folder)?;
    enforce_https(&client_path).await?;

    let (quota_used_bytes, quota_total_bytes, cleaned_orphans, uploaded_filename) =
        perform_authenticated_heartbeat(&client_path, &remote_folder, &mut on_step).await?;

    Ok(RefreshSuccess {
        quota_used_bytes,
        quota_total_bytes,
        cleaned_orphans,
        uploaded_filename,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

pub async fn run_account_heartbeat<F>(
    email: &str,
    password: &str,
    mfa_code: Option<&str>,
    maintenance_folder: &str,
    mut on_step: F,
) -> Result<RefreshSuccess, RefreshError>
where
    F: FnMut(RefreshStep),
{
    let started = Instant::now();
    let client_path = locate_mega_client()?;
    let remote_folder = normalize_remote_folder(maintenance_folder)?;

    on_step(RefreshStep::LoggingIn);
    login_session(email, password, mfa_code).await?;

    let result = perform_authenticated_heartbeat(&client_path, &remote_folder, &mut on_step).await;

    on_step(RefreshStep::LoggingOut);
    let _ = run_mega_cmd(&client_path, &["logout"]).await;

    let (quota_used_bytes, quota_total_bytes, cleaned_orphans, uploaded_filename) = result?;
    Ok(RefreshSuccess {
        quota_used_bytes,
        quota_total_bytes,
        cleaned_orphans,
        uploaded_filename,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

async fn perform_authenticated_heartbeat<F>(
    client_path: &Path,
    remote_folder: &str,
    on_step: &mut F,
) -> Result<(u64, u64, usize, String), RefreshError>
where
    F: FnMut(RefreshStep),
{
    let remote_folder_slash = format!("{remote_folder}/");

    on_step(RefreshStep::FetchingQuota);
    let (quota_used_bytes, quota_total_bytes) = fetch_quota_with(client_path).await?;

    on_step(RefreshStep::PreparingFolder);
    let ls_check = run_mega_cmd(client_path, &["ls", remote_folder]).await?;
    let initial_entries = if ls_check.success {
        parse_ls_output(&ls_check.stdout)
    } else {
        let mk_out = run_mega_cmd(client_path, &["mkdir", "-p", remote_folder]).await?;
        if !mk_out.success {
            return Err(classify_operation_error(
                &format!("Failed to create {remote_folder} folder on MEGA"),
                &mk_out,
            ));
        }
        let ls_after = run_mega_cmd(client_path, &["ls", remote_folder]).await?;
        if !ls_after.success {
            return Err(classify_operation_error(
                &format!("Created {remote_folder} folder but could not list it"),
                &ls_after,
            ));
        }
        parse_ls_output(&ls_after.stdout)
    };

    on_step(RefreshStep::CleaningOrphans);
    let mut cleaned_orphans = 0usize;
    for entry in initial_entries {
        if is_heartbeat_filename(&entry) {
            let remote_path = format!("{remote_folder}/{entry}");
            let rm_out = run_mega_cmd(client_path, &["rm", "-f", &remote_path]).await?;
            if !rm_out.success {
                return Err(classify_operation_error(
                    "Failed to delete leftover heartbeat file",
                    &rm_out,
                ));
            }
            cleaned_orphans += 1;
        }
    }

    on_step(RefreshStep::Uploading);
    let (filename, payload) = build_heartbeat_file();
    let temp_file = TempHeartbeatFile::create(&filename, &payload)?;
    let local_str = temp_file
        .file_path
        .to_str()
        .ok_or_else(|| RefreshError::Other("Temp file path is not valid UTF-8.".to_string()))?;

    let put_out = run_mega_cmd(client_path, &["put", local_str, &remote_folder_slash]).await?;
    drop(temp_file);
    if !put_out.success {
        return Err(classify_operation_error(
            "Failed to upload heartbeat file",
            &put_out,
        ));
    }

    on_step(RefreshStep::Verifying);
    let mut verified = false;
    for attempt in 0..2 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let ls_verify = run_mega_cmd(client_path, &["ls", remote_folder]).await?;
        if ls_verify.success
            && parse_ls_output(&ls_verify.stdout)
                .iter()
                .any(|entry| entry == &filename)
        {
            verified = true;
            break;
        }
    }
    if !verified {
        return Err(RefreshError::Other(format!(
            "Uploaded heartbeat '{filename}' was not visible in {remote_folder} after verification. Retry to clean up."
        )));
    }

    on_step(RefreshStep::Deleting);
    let remote_heartbeat = format!("{remote_folder}/{filename}");
    let rm_out = run_mega_cmd(client_path, &["rm", "-f", &remote_heartbeat]).await?;
    if !rm_out.success {
        return Err(classify_operation_error(
            "Failed to permanently delete heartbeat file",
            &rm_out,
        ));
    }

    Ok((
        quota_used_bytes,
        quota_total_bytes,
        cleaned_orphans,
        filename,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heartbeat_filename_matcher_is_strict() {
        let (generated, payload) = build_heartbeat_file();
        assert!(is_heartbeat_filename(&generated));
        assert!(payload.len() >= 40 && payload.len() <= 128);

        assert!(is_heartbeat_filename(
            ".mega-pulse-20261226T120000Z-a1b2c3.txt"
        ));
        // Legacy `.mega-keepalive-*.txt` orphans remain safely matched for cleanup.
        assert!(is_heartbeat_filename(
            ".mega-keepalive-20261226T120000Z-a1b2c3.txt"
        ));
        assert!(!is_heartbeat_filename(".mega-pulse-.txt"));
        assert!(!is_heartbeat_filename(".mega-keepalive-.txt"));
        assert!(!is_heartbeat_filename("important-user-file.txt"));
        assert!(!is_heartbeat_filename("mega-pulse-123.txt"));
        assert!(!is_heartbeat_filename(".mega-pulse-123.pdf"));
        assert!(!is_heartbeat_filename("../.mega-pulse-123.txt"));
        assert!(!is_heartbeat_filename(".mega-pulse-foo/bar.txt"));
        assert!(!is_heartbeat_filename(".mega-pulse-*.txt"));
    }

    #[test]
    fn remote_path_and_folder_validation_blocks_traversal_and_flags() {
        assert_eq!(validate_remote_path("/").unwrap(), "/");
        assert_eq!(validate_remote_path("/Backups/2026/").unwrap(), "/Backups/2026");
        assert!(validate_remote_path("--all").is_err());
        assert!(validate_remote_path("/Shared/..").is_err());
        assert!(validate_remote_path("/a/./b").is_err());
        assert!(validate_remote_path("/a\\b").is_err());
        assert!(validate_remote_path("/a*").is_err());

        assert_eq!(normalize_remote_folder("").unwrap(), "/mega-pulse");
        assert_eq!(normalize_remote_folder("my-keepalive").unwrap(), "/my-keepalive");
        assert!(normalize_remote_folder("..").is_err());
        assert!(normalize_remote_folder("-rf").is_err());
        assert!(normalize_remote_folder("a/../b").is_err());
    }

    #[test]
    fn mount_name_validation_blocks_flags_and_spaces() {
        assert_eq!(validate_mount_name("mega_main").unwrap(), "mega_main");
        assert_eq!(validate_mount_name("Drive-1.0").unwrap(), "Drive-1.0");
        assert!(validate_mount_name("--all").is_err());
        assert!(validate_mount_name("-h").is_err());
        assert!(validate_mount_name("bad name").is_err());
        assert!(validate_mount_name("").is_err());
    }

    #[test]
    fn parses_real_megacmd_df_output() {
        let sample = "\
Cloud drive:                184260 in       1 file(s) and       0 folder(s)
Inbox:                           0 in       0 file(s) and       0 folder(s)
Rubbish bin:                     0 in       0 file(s) and       0 folder(s)
---------------------------------------------------------------------------
USED STORAGE:               184260                     0.00% of 21474836480
---------------------------------------------------------------------------
Total size taken up by file versions:            0
";
        assert_eq!(parse_df_output(sample), Some((184_260, 21_474_836_480)));
        assert_eq!(parse_df_output("unexpected output"), None);
    }

    #[test]
    fn parses_real_megacmd_ls_long_output_and_drops_traversal_names() {
        let sample = "\
FLAGS VERS      SIZE             DATE       NAME
d---    -            - 2026-12-26T20:59:49 mega-keepalive
-e--    1       184260 2026-11-30T14:15:02 My Photo 01.jfif
d---    -            - 2026-12-26T20:59:49 ..
----    1           12 2026-12-26T20:59:49 evil/../file.txt
----    1           12 2026-12-26T20:59:49 bidi\u{202E}txt
";
        let entries = parse_ls_long_output(sample, "/");
        assert_eq!(entries.len(), 2);
        assert!(entries[0].is_dir);
        assert_eq!(entries[0].name, "mega-keepalive");
        assert_eq!(entries[0].path, "/mega-keepalive");

        assert!(!entries[1].is_dir);
        assert!(entries[1].is_exported);
        assert_eq!(entries[1].size_bytes, 184_260);
        assert_eq!(entries[1].name, "My Photo 01.jfif");
        assert_eq!(entries[1].path, "/My Photo 01.jfif");
    }

    #[test]
    fn extract_mega_url_rejects_sid_and_control_chars() {
        assert_eq!(
            extract_mega_url("Exported /a: https://mega.nz/file/abc#key123").as_deref(),
            Some("https://mega.nz/file/abc#key123")
        );
        assert!(extract_mega_url("https://mega.nz/cs?sid=SECRET123").is_none());
        assert!(extract_mega_url("https://evil.example/file/abc").is_none());
    }

    #[test]
    fn classifies_megacmd_login_errors() {
        assert!(matches!(
            classify_login_error("[API:err] Multi-factor authentication required", Some(26)),
            RefreshError::MfaRequired
        ));
        assert!(matches!(
            classify_login_error("[API:err] Login failed: Invalid email or password", Some(9)),
            RefreshError::InvalidCredentials
        ));
        assert!(matches!(
            classify_login_error("[API:err] Account blocked", Some(16)),
            RefreshError::AccountBlocked
        ));
    }

    #[test]
    fn sanitizer_redacts_urls_sids_and_control_chars() {
        let leaked = "error sending request for url (https://g.api.mega.co.nz/cs?id=1&sid=SUPERSECRET123): timeout\x1b[31m\nspoof\u{202E}";
        let sanitized = sanitize_untrusted_text(leaked);
        assert!(!sanitized.contains("SUPERSECRET123"));
        assert!(!sanitized.contains("https://"));
        assert!(!sanitized.contains('\x1b'));
        assert!(!sanitized.contains('\n'));
        assert!(!sanitized.contains('\u{202E}'));
    }

    #[test]
    fn parses_real_megacmd_fuse_show_and_ignores_footer_lines() {
        let sample = "\
 -------------------------------------------------------------------------------
|                   You are running out of available storage.                   |
 -------------------------------------------------------------------------------
NAME LOCAL_PATH REMOTE_PATH PERSISTENT ENABLED
Main Z:         /           NO         YES

Local cache: 206.00 B used in total. See \"mega-help --streaming\".
Use \"mega-fuse-show <NAME|LOCAL_PATH>\" to get further details on a specific mount.
";
        let mounts = parse_fuse_show_output(sample);
        assert_eq!(mounts.len(), 1);
        assert_eq!(mounts[0].name, "Main");
        assert_eq!(mounts[0].local_path, "Z:");
        assert_eq!(mounts[0].remote_path, "/");
        assert!(mounts[0].is_enabled);

        let add_out = "\
Added a new mount to \"/\"
---------------- Disclaimer: long warning text ----------------
Temporarily enabled mount \"Main\" on \"Z:\"
";
        assert_eq!(
            extract_mount_drive_from_output(add_out).as_deref(),
            Some("Z:")
        );

        let err_out = "\
 -------------------------------------------------------------------------------
|                   You are running out of available storage.                   |
 -------------------------------------------------------------------------------
[2026-12-27_05-04-03.454702 cmd ERR Failed to add mount from \"\" to \"/\": A mount already exists [code 1]]
";
        let cleaned = clean_megacmd_error_text(err_out);
        assert!(!cleaned.contains("running out of available storage"));
        assert!(cleaned.contains("A mount already exists [code 1]"));

        // Header divider + spaced local directory path + spaced remote path
        let spaced = "\
NAME LOCAL_PATH REMOTE_PATH PERSISTENT ENABLED
----------------------------------------------
Work C:\\My Mounts\\MEGA /Team Docs NO YES
";
        let spaced_mounts = parse_fuse_show_output(spaced);
        assert_eq!(spaced_mounts.len(), 1);
        assert_eq!(spaced_mounts[0].name, "Work");
        assert_eq!(spaced_mounts[0].local_path, r"C:\My Mounts\MEGA");
        assert_eq!(spaced_mounts[0].remote_path, "/Team Docs");
        assert!(spaced_mounts[0].is_enabled);
    }
}
