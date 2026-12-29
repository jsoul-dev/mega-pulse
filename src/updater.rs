use crate::mega_client::sanitize_untrusted_text;
use anyhow::{anyhow, Context, Result};
use futures_util::StreamExt;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const GITHUB_REPO: &str = "jsoul-dev/mega-pulse";
pub const RELEASES_LATEST_URL: &str =
    "https://api.github.com/repos/jsoul-dev/mega-pulse/releases/latest";
const METADATA_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_METADATA_BYTES: usize = 2 * 1024 * 1024;
const MAX_CHECKSUMS_BYTES: usize = 64 * 1024;
const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;
const MAX_UNPACKED_BYTES: u64 = 128 * 1024 * 1024;
const EXE_NAME: &str = "mega-pulse.exe";

#[derive(Debug, Clone)]
pub struct AvailableUpdate {
    pub version: String,
    pub zip_asset_name: String,
    pub zip_download_url: String,
    pub zip_size_bytes: u64,
    pub checksums_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct StagedUpdate {
    pub version: String,
    pub staging_dir: PathBuf,
    pub extracted_exe: PathBuf,
    pub extracted_sha256: String,
    /// Exclusive handle to `staging_dir\.lock` held while staged so concurrent
    /// `--state-path` instances never delete an active staging directory; released
    /// automatically by the OS when MEGA Pulse exits before the swap helper cleans up.
    _lock_file: Arc<File>,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
}

fn http_client(timeout: Duration) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .https_only(true)
        .timeout(timeout)
        .user_agent(format!("MegaPulse/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .context("Failed to initialize HTTPS update client")
}

/// Parses `v1.2.3` or `1.2.3` into `(major, minor, patch)`.
pub fn parse_semver(tag: &str) -> Option<(u64, u64, u64)> {
    let clean = tag.trim().trim_start_matches(['v', 'V']);
    let core = clean.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next()?.parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

/// Parses `SHA256SUMS.txt` (`<64-hex>  <filename>` or `<64-hex> *<filename>`) for `target_name`.
pub fn parse_sha256sums(contents: &str, target_name: &str) -> Option<String> {
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let Some(hash) = parts.next().map(str::trim) else {
            continue;
        };
        let Some(file) = parts.next().map(|f| f.trim().trim_start_matches('*')) else {
            continue;
        };
        if hash.len() == 64
            && hash.chars().all(|c| c.is_ascii_hexdigit())
            && file.eq_ignore_ascii_case(target_name)
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

async fn read_bounded_bytes(resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>> {
    if resp
        .content_length()
        .is_some_and(|len| len > max_bytes as u64)
    {
        return Err(anyhow!("Remote response exceeded safety size limit."));
    }
    let mut out = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res.context("Network error while reading response")?;
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(anyhow!("Remote response exceeded safety size limit."));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn sha256_file_hex(path: &Path) -> Result<String> {
    let mut f = File::open(path).with_context(|| format!("Failed to open {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Checks `jsoul-dev/mega-pulse` GitHub Releases for a newer stable Windows release.
pub async fn check_for_updates() -> Result<Option<AvailableUpdate>> {
    let client = http_client(METADATA_TIMEOUT)?;
    let resp = client
        .get(RELEASES_LATEST_URL)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .context("Could not reach GitHub Releases")?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(anyhow!(
            "GitHub Releases check failed (HTTP {}).",
            resp.status().as_u16()
        ));
    }

    let bytes = read_bounded_bytes(resp, MAX_METADATA_BYTES)
        .await
        .context("Failed reading release metadata")?;
    let release: GithubRelease =
        serde_json::from_slice(&bytes).context("Could not parse GitHub Release metadata")?;
    if release.draft || release.prerelease {
        return Ok(None);
    }

    let current = env!("CARGO_PKG_VERSION");
    if !is_newer_version(current, &release.tag_name) {
        return Ok(None);
    }
    let (maj, min, pat) = parse_semver(&release.tag_name)
        .ok_or_else(|| anyhow!("Release tag is not a valid semantic version."))?;
    let canonical_version = format!("{maj}.{min}.{pat}");

    let zip_asset = release
        .assets
        .iter()
        .find(|a| {
            let lower = a.name.to_ascii_lowercase();
            lower.ends_with(".zip") && lower.contains("windows") && lower.contains("mega-pulse")
        })
        .ok_or_else(|| {
            anyhow!(
                "Release v{canonical_version} does not contain a Windows portable .zip asset yet."
            )
        })?;

    if !zip_asset.browser_download_url.starts_with("https://") {
        return Err(anyhow!("Update asset URL must use HTTPS."));
    }

    let checksums_url = release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
        .map(|a| a.browser_download_url.clone())
        .filter(|u| u.starts_with("https://"));

    Ok(Some(AvailableUpdate {
        version: canonical_version,
        zip_asset_name: zip_asset.name.clone(),
        zip_download_url: zip_asset.browser_download_url.clone(),
        zip_size_bytes: zip_asset.size,
        checksums_url,
    }))
}

fn validate_zip_entry_name(name: &str) -> Result<PathBuf> {
    if name.is_empty() || name.contains('\\') || name.contains(':') {
        return Err(anyhow!("Unsafe archive entry path: {name}"));
    }
    let path = Path::new(name);
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            _ => return Err(anyhow!("Archive entry contains unsafe path traversal: {name}")),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(anyhow!("Empty archive entry path"));
    }
    Ok(clean)
}

fn verify_pe_header(path: &Path) -> Result<()> {
    let mut f = File::open(path).context("Cannot open extracted executable")?;
    let mut magic = [0u8; 2];
    f.read_exact(&mut magic)
        .context("Extracted executable is truncated")?;
    if &magic != b"MZ" {
        return Err(anyhow!(
            "Extracted update binary is not a valid Windows PE executable."
        ));
    }
    Ok(())
}

/// Extracts `mega-pulse.exe` safely from a verified portable release `.zip` archive.
pub fn extract_exe_from_zip(zip_path: &Path, dest_dir: &Path) -> Result<PathBuf> {
    let file = File::open(zip_path).context("Could not open downloaded update archive")?;
    let mut archive = zip::ZipArchive::new(file).context("Downloaded update is not a valid ZIP")?;
    let mut total_unpacked = 0u64;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let safe_rel = validate_zip_entry_name(entry.name())?;
        if entry.is_dir() {
            continue;
        }
        let is_target_exe = safe_rel
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(EXE_NAME));
        if !is_target_exe {
            continue;
        }
        if entry.size() > MAX_UNPACKED_BYTES {
            return Err(anyhow!("Update executable exceeds maximum size limit."));
        }
        let out_path = dest_dir.join(EXE_NAME);
        let mut out_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&out_path)?;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = entry.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total_unpacked = total_unpacked.saturating_add(n as u64);
            if total_unpacked > MAX_UNPACKED_BYTES {
                drop(out_file);
                let _ = fs::remove_file(&out_path);
                return Err(anyhow!("Update archive exceeded unpacked size limit."));
            }
            out_file.write_all(&buf[..n])?;
        }
        out_file.sync_all()?;
        drop(out_file);
        verify_pe_header(&out_path)?;
        return Ok(out_path);
    }

    Err(anyhow!(
        "Downloaded release archive did not contain {EXE_NAME}."
    ))
}

/// Downloads the release `.zip` with live progress, verifies its SHA-256 against `SHA256SUMS.txt`,
/// and stages the verified `mega-pulse.exe` ready for instant restart-to-update.
pub async fn download_and_stage_update<F>(
    update: &AvailableUpdate,
    mut on_progress: F,
) -> Result<StagedUpdate>
where
    F: FnMut(f32),
{
    let checksums_url = update.checksums_url.as_deref().ok_or_else(|| {
        anyhow!(
            "Release {} is missing SHA256SUMS.txt; refusing unverified automatic update.",
            update.version
        )
    })?;

    let client = http_client(DOWNLOAD_TIMEOUT)?;

    // 1. Fetch SHA256SUMS.txt first (fail closed if missing/unparseable).
    let sums_resp = client
        .get(checksums_url)
        .send()
        .await
        .context("Failed to download SHA256SUMS.txt")?;
    if !sums_resp.status().is_success() {
        return Err(anyhow!(
            "Could not download SHA256SUMS.txt (HTTP {}).",
            sums_resp.status().as_u16()
        ));
    }
    let sums_bytes = read_bounded_bytes(sums_resp, MAX_CHECKSUMS_BYTES)
        .await
        .context("Failed reading SHA256SUMS.txt")?;
    let sums_text =
        String::from_utf8(sums_bytes).context("SHA256SUMS.txt was not valid UTF-8")?;
    let expected_hash = parse_sha256sums(&sums_text, &update.zip_asset_name).ok_or_else(|| {
        anyhow!(
            "SHA256SUMS.txt does not contain an entry for {}.",
            update.zip_asset_name
        )
    })?;

    // 2. Stream ZIP into exclusive unique staging directory while hashing SHA-256.
    let staging_dir =
        std::env::temp_dir().join(format!("megapulse-update-{}", Uuid::new_v4().simple()));
    fs::create_dir(&staging_dir).context("Could not create exclusive update staging directory")?;
    let lock_file = open_staging_lock_exclusive(&staging_dir.join(".lock"))
        .context("Could not lock update staging directory")?;
    let zip_path = staging_dir.join("update.zip");

    let stage_result: Result<(PathBuf, String)> = async {
        let resp = client
            .get(&update.zip_download_url)
            .send()
            .await
            .context("Failed to download update archive")?;
        if !resp.status().is_success() {
            return Err(anyhow!(
                "Update download failed (HTTP {}).",
                resp.status().as_u16()
            ));
        }

        let total = resp.content_length().unwrap_or(update.zip_size_bytes);
        if total > MAX_DOWNLOAD_BYTES {
            return Err(anyhow!("Update archive exceeds maximum size limit."));
        }

        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&zip_path)?;
        let mut hasher = Sha256::new();
        let mut downloaded = 0u64;
        let mut last_reported_pct = -1.0_f32;
        let mut last_report_at = Instant::now();
        let mut stream = resp.bytes_stream();

        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.context("Network error during update download")?;
            downloaded = downloaded.saturating_add(chunk.len() as u64);
            if downloaded > MAX_DOWNLOAD_BYTES {
                return Err(anyhow!("Update archive exceeded maximum size limit."));
            }
            file.write_all(&chunk)?;
            hasher.update(&chunk);
            if total > 0 {
                let pct = (downloaded as f64 / total as f64).clamp(0.0, 0.98) as f32;
                if (pct - last_reported_pct) >= 0.01
                    || last_report_at.elapsed() >= Duration::from_millis(50)
                {
                    last_reported_pct = pct;
                    last_report_at = Instant::now();
                    on_progress(pct);
                }
            }
        }
        file.sync_all()?;
        drop(file);

        let actual_hash = format!("{:x}", hasher.finalize());
        if actual_hash != expected_hash {
            return Err(anyhow!(
                "SHA-256 verification failed! Expected {expected_hash}, got {actual_hash}."
            ));
        }

        let extracted_exe = extract_exe_from_zip(&zip_path, &staging_dir)?;
        let extracted_sha256 = sha256_file_hex(&extracted_exe)?;
        let _ = fs::remove_file(&zip_path);
        on_progress(1.0);
        Ok((extracted_exe, extracted_sha256))
    }
    .await;

    match stage_result {
        Ok((extracted_exe, extracted_sha256)) => Ok(StagedUpdate {
            version: update.version.clone(),
            staging_dir,
            extracted_exe,
            extracted_sha256,
            _lock_file: Arc::new(lock_file),
        }),
        Err(err) => {
            drop(lock_file);
            let _ = fs::remove_dir_all(&staging_dir);
            Err(err)
        }
    }
}

/// Checks if the current executable directory is writable so in-place zero-UAC self-swap can succeed.
fn verify_install_dir_writable(exe_path: &Path) -> Result<()> {
    let dir = exe_path
        .parent()
        .ok_or_else(|| anyhow!("Could not determine application directory."))?;
    let probe = dir.join(format!(".megapulse-write-check-{}", Uuid::new_v4().simple()));
    match OpenOptions::new().write(true).create_new(true).open(&probe) {
        Ok(f) => {
            drop(f);
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(_) => Err(anyhow!(
            "Cannot write to '{}'. Reinstall MEGA Pulse per-user (or run the portable zip from a writable folder) to enable 1-click auto-updates.",
            sanitize_untrusted_text(&dir.display().to_string())
        )),
    }
}

/// Pure-ASCII static PowerShell swap script modeled on Serein's `WINDOWS_HELPER`:
/// - Receives all paths strictly via UTF-16 `CreateProcessW` environment variables (`$env:MEGAPULSE_*`),
///   completely eliminating PowerShell 5.1 quote breakout (including Unicode smart quotes) and ANSI mojibake.
/// - Signals `MEGAPULSE_READY_FILE` immediately after starting so MEGA Pulse never quits blindly if
///   PowerShell fails to boot, and stays warm in memory for a sub-second swap once `MEGAPULSE_COMMIT_FILE` arrives.
/// - Syncs per-user NSIS `DisplayVersion` in `HKCU` Installed Apps after swapping.
#[cfg(windows)]
const STATIC_SWAP_SCRIPT: &str = r#"$ErrorActionPreference = 'Stop'
$pidToWait = [int]$env:MEGAPULSE_PID
$target = $env:MEGAPULSE_TARGET
$staged = $env:MEGAPULSE_STAGED
$backup = $env:MEGAPULSE_BACKUP
$stageDir = $env:MEGAPULSE_STAGE_DIR
$readyFile = $env:MEGAPULSE_READY_FILE
$commitFile = $env:MEGAPULSE_COMMIT_FILE
$newVer = $env:MEGAPULSE_VERSION
$relaunch = $env:MEGAPULSE_RELAUNCH
[System.IO.File]::WriteAllText($readyFile, [string]$PID)
while (-not (Test-Path -LiteralPath $commitFile)) {
  if (-not (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue)) {
    if (Test-Path -LiteralPath $commitFile) { break }
    exit 0
  }
  Start-Sleep -Milliseconds 100
}
$proc = Get-Process -Id $pidToWait -ErrorAction SilentlyContinue
if ($proc) {
  try { [void]$proc.WaitForExit(30000) } catch {}
}
Start-Sleep -Milliseconds 120
$swapped = $false
for ($i = 0; $i -lt 25; $i++) {
  try {
    if (Test-Path -LiteralPath $backup) { Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue }
    Move-Item -LiteralPath $target -Destination $backup -Force
    try {
      Copy-Item -LiteralPath $staged -Destination $target -Force
      $swapped = $true
      break
    } catch {
      if (Test-Path -LiteralPath $backup) { Move-Item -LiteralPath $backup -Destination $target -Force -ErrorAction SilentlyContinue }
      throw
    }
  } catch {
    Start-Sleep -Milliseconds 250
  }
}
if ($swapped) {
  Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue
  $uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\MEGA Pulse'
  if ($newVer -and (Test-Path -LiteralPath $uninstallKey)) {
    Set-ItemProperty -LiteralPath $uninstallKey -Name 'DisplayVersion' -Value $newVer -ErrorAction SilentlyContinue
  }
  if ($relaunch -eq '1') {
    $workDir = [System.IO.Path]::GetDirectoryName($target)
    if ([System.IO.Path]::GetExtension($target).Equals('.exe', [System.StringComparison]::OrdinalIgnoreCase)) {
      try { Start-Process -FilePath $target -WorkingDirectory $workDir } catch {}
    }
  }
}
Remove-Item -LiteralPath $stageDir -Recurse -Force -ErrorAction SilentlyContinue
"#;

#[cfg(windows)]
fn read_pipe_tail(pipe: Option<impl Read>) -> String {
    let Some(r) = pipe else {
        return String::new();
    };
    let mut buf = Vec::new();
    let _ = r.take(2048).read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    sanitize_untrusted_text(&compact)
        .chars()
        .take(300)
        .collect()
}

/// Opens `lock_path` exclusively (`share_mode(0)` on Windows) so concurrent MEGA Pulse
/// instances cannot delete an in-use update staging directory.
fn open_staging_lock_exclusive(lock_path: &Path) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(0);
    }
    opts.open(lock_path)
}

/// Best-effort startup cleanup of stale `%TEMP%\megapulse-update-<32-hex>` staging directories
/// left behind by aborted or interrupted update sessions. Never follows symlinks or NTFS
/// junctions and skips directories actively locked by another running instance.
pub fn cleanup_stale_staging_dirs() {
    cleanup_stale_staging_dirs_in(&std::env::temp_dir(), Duration::from_secs(3600));
}

fn cleanup_stale_staging_dirs_in(base_dir: &Path, min_age: Duration) {
    let Ok(entries) = fs::read_dir(base_dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Some(suffix) = name_str.strip_prefix("megapulse-update-") else {
            continue;
        };
        if suffix.len() != 32 || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_dir() || meta.file_type().is_symlink() {
            continue;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
            if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                continue;
            }
        }
        if !min_age.is_zero() {
            let is_old = meta
                .modified()
                .ok()
                .and_then(|m| now.duration_since(m).ok())
                .is_some_and(|age| age >= min_age);
            if !is_old {
                continue;
            }
        }
        // Skip staging directories currently held open by a live MEGA Pulse instance.
        let lock_path = path.join(".lock");
        if lock_path.exists() {
            match open_staging_lock_exclusive(&lock_path) {
                Ok(guard) => drop(guard),
                Err(_) => continue,
            }
        }
        let _ = fs::remove_dir_all(&path);
    }
}

/// Spawns a detached, hidden Windows swap helper (`CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`),
/// waits for its `helper-ready` handshake (keeping MEGA Pulse open with diagnostics if PowerShell
/// fails to start), then writes the unique `commit-<nonce>` marker so the warm helper swaps
/// `mega-pulse.exe` as soon as MEGA Pulse exits.
///
/// When `relaunch` is `true`, the updated executable is started automatically after swapping.
/// When `relaunch` is `false` (silent install-on-exit), the executable is swapped in place
/// without reopening so the next user launch runs the new version.
///
/// IMPORTANT: Never combine `CREATE_NO_WINDOW` (`0x0800_0000`) with `DETACHED_PROCESS`
/// (`0x0000_0008`) — they are mutually exclusive in Win32 `CreateProcessW` and cause
/// `powershell.exe` to exit silently with code 0 without executing the script.
#[cfg(windows)]
pub fn launch_swap_helper(staged: &StagedUpdate, relaunch: bool) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let helper_ready_timeout = if relaunch {
        Duration::from_secs(15)
    } else {
        Duration::from_secs(6)
    };

    let current_exe = std::env::current_exe().context("Could not determine current executable")?;
    verify_install_dir_writable(&current_exe)?;

    // Re-verify staged binary SHA-256 right before swapping to close %TEMP% TOCTOU window.
    let actual_exe_hash = sha256_file_hex(&staged.extracted_exe)
        .context("Staged update executable is missing or unreadable")?;
    if actual_exe_hash != staged.extracted_sha256 {
        return Err(anyhow!(
            "Staged update binary failed integrity re-check; aborting update."
        ));
    }

    let pid = std::process::id();
    let nonce = Uuid::new_v4().simple().to_string();
    let script_path = staged.staging_dir.join(format!("apply-update-{nonce}.ps1"));
    let ready_path = staged.staging_dir.join(format!("helper-ready-{nonce}"));
    let commit_path = staged.staging_dir.join(format!("commit-{nonce}"));

    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&script_path)?;
    f.write_all(STATIC_SWAP_SCRIPT.as_bytes())?;
    f.sync_all()?;
    drop(f);

    let ps_exe = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");

    let backup_path = current_exe.with_extension("exe.old");
    let mut child = match std::process::Command::new(ps_exe)
        .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
        .current_dir(std::env::temp_dir())
        .env("MEGAPULSE_PID", pid.to_string())
        .env("MEGAPULSE_TARGET", &current_exe)
        .env("MEGAPULSE_STAGED", &staged.extracted_exe)
        .env("MEGAPULSE_BACKUP", &backup_path)
        .env("MEGAPULSE_STAGE_DIR", &staged.staging_dir)
        .env("MEGAPULSE_READY_FILE", &ready_path)
        .env("MEGAPULSE_COMMIT_FILE", &commit_path)
        .env("MEGAPULSE_VERSION", &staged.version)
        .env("MEGAPULSE_RELAUNCH", if relaunch { "1" } else { "0" })
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(err) => {
            let _ = fs::remove_file(&script_path);
            return Err(err).context("Failed to launch Windows update swap helper");
        }
    };

    // Serein-style pre-quit handshake: wait until the helper confirms it is alive & waiting.
    let deadline = Instant::now() + helper_ready_timeout;
    loop {
        if ready_path.is_file() {
            fs::write(&commit_path, b"commit")
                .context("Could not signal update helper to commit")?;
            return Ok(());
        }
        if let Ok(Some(status)) = child.try_wait() {
            let tail = read_pipe_tail(child.stderr.take());
            let code = status
                .code()
                .map(|c| format!(" (exit code {c})"))
                .unwrap_or_default();
            let detail = if tail.is_empty() {
                String::new()
            } else {
                format!(" Output: {tail}")
            };
            return Err(anyhow!(
                "Update helper exited before it was ready{code}. MEGA Pulse will remain open.{detail}"
            ));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let tail = read_pipe_tail(child.stderr.take());
            let detail = if tail.is_empty() {
                String::new()
            } else {
                format!(" Output: {tail}")
            };
            return Err(anyhow!(
                "Update helper did not become ready within {}s. MEGA Pulse will remain open.{detail}",
                helper_ready_timeout.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(not(windows))]
pub fn launch_swap_helper(_staged: &StagedUpdate, _relaunch: bool) -> Result<()> {
    Err(anyhow!("In-app self-update is currently supported on Windows only."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;

    #[test]
    fn semver_comparison_and_sha256sums_parser_work() {
        assert!(is_newer_version("1.0.0", "v1.0.1"));
        assert!(is_newer_version("1.2.0", "1.10.0"));
        assert!(!is_newer_version("1.0.0", "v1.0.0"));
        assert!(!is_newer_version("1.2.0", "v1.1.9"));

        let sums = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  mega-pulse-v1.1.0-windows-x64-portable.zip\n";
        assert_eq!(
            parse_sha256sums(sums, "mega-pulse-v1.1.0-windows-x64-portable.zip").as_deref(),
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        );
        assert!(parse_sha256sums(sums, "other.zip").is_none());
    }

    #[test]
    fn zip_extraction_rejects_traversal_and_verifies_pe_header() {
        assert!(validate_zip_entry_name("../evil.exe").is_err());
        assert!(validate_zip_entry_name("C:/evil.exe").is_err());
        assert!(validate_zip_entry_name("a\\b.exe").is_err());
        assert!(validate_zip_entry_name("mega-pulse/mega-pulse.exe").is_ok());

        let dir = std::env::temp_dir().join(format!("megapulse-zip-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("ok.zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut w = zip::ZipWriter::new(f);
            w.start_file("mega-pulse.exe", SimpleFileOptions::default())
                .unwrap();
            w.write_all(b"MZ\x90\x00fake-pe").unwrap();
            w.finish().unwrap();
        }
        let extracted = extract_exe_from_zip(&zip_path, &dir).unwrap();
        assert!(extracted.is_file());

        // Non-PE payload must fail verification
        let bad_zip = dir.join("bad.zip");
        let bad_dir = dir.join("bad_out");
        fs::create_dir_all(&bad_dir).unwrap();
        {
            let f = File::create(&bad_zip).unwrap();
            let mut w = zip::ZipWriter::new(f);
            w.start_file("mega-pulse.exe", SimpleFileOptions::default())
                .unwrap();
            w.write_all(b"NOT_A_PE_BINARY").unwrap();
            w.finish().unwrap();
        }
        assert!(extract_exe_from_zip(&bad_zip, &bad_dir).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn static_swap_script_executes_hidden_and_replaces_target() {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

        let root = std::env::temp_dir().join(format!("megapulse-swap-test-{}", Uuid::new_v4()));
        let stage_dir = root.join("stage");
        fs::create_dir_all(&stage_dir).unwrap();

        let target = root.join("target.exe");
        let staged = stage_dir.join("target.exe");
        let backup = root.join("target.exe.old");
        let ready_file = stage_dir.join("helper-ready");
        let commit_file = stage_dir.join("commit");
        let script_path = stage_dir.join("apply-update-test.ps1");

        fs::write(&target, b"OLD_BINARY_PAYLOAD").unwrap();
        fs::write(&staged, b"NEW_BINARY_PAYLOAD").unwrap();
        fs::write(&script_path, STATIC_SWAP_SCRIPT).unwrap();

        let ps_exe = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");

        // Use MEGAPULSE_RELAUNCH=0 with a .exe target to verify silent install-on-exit swaps
        // the binary without attempting to execute the fake payload.
        let mut child = std::process::Command::new(ps_exe)
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
            .current_dir(std::env::temp_dir())
            .env("MEGAPULSE_PID", "99999999")
            .env("MEGAPULSE_TARGET", &target)
            .env("MEGAPULSE_STAGED", &staged)
            .env("MEGAPULSE_BACKUP", &backup)
            .env("MEGAPULSE_STAGE_DIR", &stage_dir)
            .env("MEGAPULSE_READY_FILE", &ready_file)
            .env("MEGAPULSE_COMMIT_FILE", &commit_file)
            .env("MEGAPULSE_VERSION", "")
            .env("MEGAPULSE_RELAUNCH", "0")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(&script_path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn powershell swap helper");

        // Pre-write commit immediately after ready appears (or before if PID already exited).
        fs::write(&commit_file, b"commit").unwrap();
        let status = child.wait().expect("wait swap helper");

        assert!(status.success(), "swap script failed: {status}");
        assert_eq!(fs::read(&target).unwrap(), b"NEW_BINARY_PAYLOAD");
        assert!(!backup.exists(), "backup .old file should be removed");
        assert!(!stage_dir.exists(), "staging dir should be cleaned up");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cleanup_stale_staging_dirs_only_removes_matching_hex_dirs() {
        let root = std::env::temp_dir().join(format!("megapulse-cleanup-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();

        let stale = root.join(format!("megapulse-update-{}", Uuid::new_v4().simple()));
        let active_locked = root.join(format!("megapulse-update-{}", Uuid::new_v4().simple()));
        let wrong_len = root.join("megapulse-update-short");
        let unrelated = root.join("other-folder");
        fs::create_dir_all(&stale).unwrap();
        fs::create_dir_all(&active_locked).unwrap();
        fs::create_dir_all(&wrong_len).unwrap();
        fs::create_dir_all(&unrelated).unwrap();

        let held_lock = open_staging_lock_exclusive(&active_locked.join(".lock")).unwrap();
        cleanup_stale_staging_dirs_in(&root, Duration::ZERO);

        assert!(!stale.exists(), "unlocked stale staging dir should be removed");
        assert!(
            active_locked.exists(),
            "staging dir locked by another instance must not be removed"
        );
        assert!(wrong_len.exists(), "non-32-hex dir must not be touched");
        assert!(unrelated.exists(), "unrelated dir must not be touched");

        drop(held_lock);
        cleanup_stale_staging_dirs_in(&root, Duration::ZERO);
        assert!(
            !active_locked.exists(),
            "previously locked dir should be removed once lock is released"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
