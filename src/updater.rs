use crate::mega_client::sanitize_untrusted_text;
use anyhow::{anyhow, Context, Result};
use futures_util::StreamExt;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

pub const GITHUB_REPO: &str = "jsoul-dev/mega-pulse";
pub const RELEASES_LATEST_URL: &str =
    "https://api.github.com/repos/jsoul-dev/mega-pulse/releases/latest";
const METADATA_TIMEOUT: Duration = Duration::from_secs(20);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_METADATA_BYTES: usize = 2 * 1024 * 1024;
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
        let hash = parts.next()?.trim();
        let file = parts.next()?.trim().trim_start_matches('*');
        if hash.len() == 64
            && hash.chars().all(|c| c.is_ascii_hexdigit())
            && file.eq_ignore_ascii_case(target_name)
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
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

    let bytes = resp.bytes().await.context("Failed reading release metadata")?;
    if bytes.len() > MAX_METADATA_BYTES {
        return Err(anyhow!("Release metadata exceeded safety limit."));
    }
    let release: GithubRelease =
        serde_json::from_slice(&bytes).context("Could not parse GitHub Release metadata")?;
    if release.draft || release.prerelease {
        return Ok(None);
    }

    let current = env!("CARGO_PKG_VERSION");
    if !is_newer_version(current, &release.tag_name) {
        return Ok(None);
    }

    let zip_asset = release
        .assets
        .iter()
        .find(|a| {
            let lower = a.name.to_ascii_lowercase();
            lower.ends_with(".zip") && lower.contains("windows") && lower.contains("mega-pulse")
        })
        .ok_or_else(|| {
            anyhow!(
                "Release {} does not contain a Windows portable .zip asset yet.",
                release.tag_name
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
        version: release.tag_name.trim_start_matches(['v', 'V']).to_string(),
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
    let sums_text = sums_resp.text().await?;
    let expected_hash = parse_sha256sums(&sums_text, &update.zip_asset_name).ok_or_else(|| {
        anyhow!(
            "SHA256SUMS.txt does not contain an entry for {}.",
            update.zip_asset_name
        )
    })?;

    // 2. Stream ZIP into unique staging directory while hashing SHA-256.
    let staging_dir =
        std::env::temp_dir().join(format!("megapulse-update-{}", Uuid::new_v4().simple()));
    fs::create_dir_all(&staging_dir).context("Could not create update staging directory")?;
    let zip_path = staging_dir.join("update.zip");

    let stage_result: Result<PathBuf> = async {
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
                on_progress((downloaded as f64 / total as f64).clamp(0.0, 0.98) as f32);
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
        let _ = fs::remove_file(&zip_path);
        on_progress(1.0);
        Ok(extracted_exe)
    }
    .await;

    match stage_result {
        Ok(extracted_exe) => Ok(StagedUpdate {
            version: update.version.clone(),
            staging_dir,
            extracted_exe,
        }),
        Err(err) => {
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
            "Cannot write to '{}'. Reinstall MegaPulse per-user (or run the portable zip from a writable folder) to enable 1-click auto-updates.",
            sanitize_untrusted_text(&dir.display().to_string())
        )),
    }
}

/// Spawns a detached, hidden Windows swap helper (`CREATE_NO_WINDOW`) that waits for the
/// current MegaPulse PID to exit, atomically swaps `mega-pulse.exe` (with `.old` rollback
/// safety), cleans up staging, and immediately relaunches the updated binary.
#[cfg(windows)]
pub fn launch_swap_helper(staged: &StagedUpdate) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;

    let current_exe = std::env::current_exe().context("Could not determine current executable")?;
    verify_install_dir_writable(&current_exe)?;

    let pid = std::process::id();
    let script_path = staged.staging_dir.join("apply-update.ps1");

    // Escape single quotes for PowerShell literal strings (' -> '').
    let ps_lit = |p: &Path| -> String { p.to_string_lossy().replace('\'', "''") };
    let script = format!(
        "$ErrorActionPreference = 'Stop'\r\n\
         $pidToWait = {pid}\r\n\
         $target = '{target}'\r\n\
         $staged = '{staged_exe}'\r\n\
         $backup = '{backup}'\r\n\
         $stageDir = '{stage_dir}'\r\n\
         try {{ Wait-Process -Id $pidToWait -Timeout 30 -ErrorAction SilentlyContinue }} catch {{}}\r\n\
         Start-Sleep -Milliseconds 250\r\n\
         $swapped = $false\r\n\
         for ($i = 0; $i -lt 20; $i++) {{\r\n\
           try {{\r\n\
             if (Test-Path $backup) {{ Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue }}\r\n\
             Move-Item -LiteralPath $target -Destination $backup -Force\r\n\
             try {{\r\n\
               Copy-Item -LiteralPath $staged -Destination $target -Force\r\n\
               $swapped = $true\r\n\
               break\r\n\
             }} catch {{\r\n\
               if (Test-Path $backup) {{ Move-Item -LiteralPath $backup -Destination $target -Force -ErrorAction SilentlyContinue }}\r\n\
               throw\r\n\
             }}\r\n\
           }} catch {{\r\n\
             Start-Sleep -Milliseconds 300\r\n\
           }}\r\n\
         }}\r\n\
         if ($swapped) {{\r\n\
           Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue\r\n\
           Start-Process -FilePath $target\r\n\
         }}\r\n\
         Remove-Item -LiteralPath $stageDir -Recurse -Force -ErrorAction SilentlyContinue\r\n",
        target = ps_lit(&current_exe),
        staged_exe = ps_lit(&staged.extracted_exe),
        backup = ps_lit(&current_exe.with_extension("exe.old")),
        stage_dir = ps_lit(&staged.staging_dir),
    );

    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&script_path)?;
    f.write_all(script.as_bytes())?;
    f.sync_all()?;
    drop(f);

    let ps_exe = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");

    std::process::Command::new(ps_exe)
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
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
        .context("Failed to launch Windows update swap helper")?;

    Ok(())
}

#[cfg(not(windows))]
pub fn launch_swap_helper(_staged: &StagedUpdate) -> Result<()> {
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
}
