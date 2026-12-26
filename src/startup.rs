use anyhow::{anyhow, Context, Result};

#[cfg(windows)]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const VALUE_NAME: &str = "MegaPulse";
#[cfg(windows)]
const LEGACY_VALUE_NAME: &str = "MegaManager";

#[cfg(windows)]
fn reg_exe_path() -> std::path::PathBuf {
    let sys_root = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
    sys_root.join("System32").join("reg.exe")
}

/// Configures whether MegaPulse starts automatically with Windows (HKCU Run key).
/// Also removes any legacy `MegaManager` startup value to avoid duplicate launches.
#[cfg(windows)]
pub fn set_start_with_windows(enabled: bool) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    // Best-effort cleanup of legacy MegaManager startup key.
    let _ = std::process::Command::new(reg_exe_path())
        .creation_flags(CREATE_NO_WINDOW)
        .args(["delete", RUN_KEY, "/v", LEGACY_VALUE_NAME, "/f"])
        .output();

    let mut cmd = std::process::Command::new(reg_exe_path());
    cmd.creation_flags(CREATE_NO_WINDOW);

    if enabled {
        let exe = std::env::current_exe().context("Could not determine executable path")?;
        let exe_quoted = format!("\"{}\"", exe.display());
        let output = cmd
            .args([
                "add",
                RUN_KEY,
                "/v",
                VALUE_NAME,
                "/t",
                "REG_SZ",
                "/d",
                &exe_quoted,
                "/f",
            ])
            .output()
            .context("Failed to execute System32\\reg.exe")?;
        if !output.status.success() {
            return Err(anyhow!(
                "Windows registry update failed when enabling startup (exit {:?})",
                output.status.code()
            ));
        }
    } else {
        let output = cmd
            .args(["delete", RUN_KEY, "/v", VALUE_NAME, "/f"])
            .output()
            .context("Failed to execute System32\\reg.exe")?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
            let already_missing = stderr.contains("unable to find")
                || stderr.contains("not found")
                || stderr.contains("cannot find");
            if !already_missing {
                return Err(anyhow!(
                    "Windows registry update failed when disabling startup (exit {:?})",
                    output.status.code()
                ));
            }
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn set_start_with_windows(_enabled: bool) -> Result<()> {
    Ok(())
}
