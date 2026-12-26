use crate::mega_client::sanitize_untrusted_text;
use anyhow::{anyhow, Context, Result};
use chrono::Local;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

pub const TASK_NAME: &str = "MegaPulse Keepalive";
pub const LEGACY_TASK_NAME: &str = "MEGA Manager Keepalive";
const SCHTASKS_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskCadence {
    #[default]
    Monthly,
    Weekly,
    Daily,
}

impl TaskCadence {
    pub fn all() -> [TaskCadence; 3] {
        [TaskCadence::Monthly, TaskCadence::Weekly, TaskCadence::Daily]
    }

    pub fn label(self) -> &'static str {
        match self {
            TaskCadence::Monthly => "Monthly · 1st at 10:00",
            TaskCadence::Weekly => "Weekly · Sun at 10:00",
            TaskCadence::Daily => "Daily · 10:00",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            TaskCadence::Monthly => "Monthly",
            TaskCadence::Weekly => "Weekly",
            TaskCadence::Daily => "Daily",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskScheduleStatus {
    pub is_installed: bool,
    /// False if the task or its trigger was manually disabled in Windows Task Scheduler (`taskschd.msc`).
    pub is_enabled: bool,
    /// True if the registered `<Command>` points to a different executable path than the running binary.
    pub exe_path_mismatch: bool,
    pub next_run: Option<String>,
    pub cadence: Option<TaskCadence>,
}

impl TaskScheduleStatus {
    /// True when the task exists, is enabled in Windows, and points to the current executable.
    pub fn is_healthy(&self) -> bool {
        self.is_installed && self.is_enabled && !self.exe_path_mismatch
    }
}

#[cfg(windows)]
fn schtasks_exe_path() -> PathBuf {
    let sys_root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    sys_root.join("System32").join("schtasks.exe")
}

#[cfg(windows)]
async fn run_schtasks(args: &[&str]) -> Result<std::process::Output> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut cmd = tokio::process::Command::new(schtasks_exe_path());
    cmd.args(args)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);

    tokio::time::timeout(SCHTASKS_TIMEOUT, cmd.output())
        .await
        .map_err(|_| {
            anyhow!(
                "Windows Task Scheduler timed out after {}s.",
                SCHTASKS_TIMEOUT.as_secs()
            )
        })?
        .context("Failed to execute System32\\schtasks.exe")
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn xml_unescape(input: &str) -> String {
    input
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn normalize_exe_for_compare(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"');
    let path = Path::new(trimmed);
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = resolved.to_string_lossy().replace('/', "\\");
    s.strip_prefix(r"\\?\")
        .unwrap_or(&s)
        .to_ascii_lowercase()
}

/// Decodes bytes that may be UTF-8 or UTF-16LE (with or without BOM), as Windows
/// `schtasks /XML` can output either depending on console codepage and locale.
pub fn decode_schtasks_text(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let words: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        return String::from_utf16_lossy(&words);
    }
    // Heuristic for BOM-less UTF-16LE XML (`<\0?\0x\0m\0l\0`).
    if bytes.len() >= 4 && bytes[0] == b'<' && bytes[1] == 0 && bytes[3] == 0 {
        let words: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        return String::from_utf16_lossy(&words);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// Generates a Windows Task Scheduler v1.2 XML definition that handles real-world desktop & laptop edge cases:
/// - Runs on battery (`DisallowStartIfOnBatteries=false`, `StopIfGoingOnBatteries=false`)
/// - Catches up missed runs if the PC was off or asleep (`StartWhenAvailable=true`)
/// - Waits for internet connectivity (`RunOnlyIfNetworkAvailable=true`)
/// - Prevents overlapping runs (`MultipleInstancesPolicy=IgnoreNew`, `ExecutionTimeLimit=PT1H`)
/// - Runs under the current interactive user with no admin UAC (`InteractiveToken` + `LeastPrivilege`)
/// - Properly XML-escapes executable paths containing spaces, `&`, `(x86)`, etc.
pub fn build_task_xml(exe_path: &str, cadence: TaskCadence, start_boundary: &str) -> String {
    let trigger_schedule = match cadence {
        TaskCadence::Monthly => {
            r#"      <ScheduleByMonth>
        <DaysOfMonth>
          <Day>1</Day>
        </DaysOfMonth>
        <Months>
          <January /><February /><March /><April /><May /><June />
          <July /><August /><September /><October /><November /><December />
        </Months>
      </ScheduleByMonth>"#
        }
        TaskCadence::Weekly => {
            r#"      <ScheduleByWeek>
        <WeeksInterval>1</WeeksInterval>
        <DaysOfWeek>
          <Sunday />
        </DaysOfWeek>
      </ScheduleByWeek>"#
        }
        TaskCadence::Daily => {
            r#"      <ScheduleByDay>
        <DaysInterval>1</DaysInterval>
      </ScheduleByDay>"#
        }
    };

    let escaped_exe = xml_escape(exe_path);
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Automatically refreshes due MEGA.nz accounts via MEGA Pulse to prevent inactivity deletion.</Description>
  </RegistrationInfo>
  <Triggers>
    <CalendarTrigger>
      <StartBoundary>{start_boundary}</StartBoundary>
      <Enabled>true</Enabled>
{trigger_schedule}
    </CalendarTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>true</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <ExecutionTimeLimit>PT1H</ExecutionTimeLimit>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{escaped_exe}</Command>
      <Arguments>--run-all --only-due</Arguments>
    </Exec>
  </Actions>
</Task>
"#
    )
}

/// Builds a manual Command Prompt (`cmd.exe`) `schtasks` command matching the selected cadence.
pub fn build_manual_command(cadence: TaskCadence) -> String {
    let exe_str = std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(str::to_string))
        .unwrap_or_else(|| "mega-pulse.exe".to_string())
        .replace('%', "%%");
    let schedule_flags = match cadence {
        TaskCadence::Monthly => "/SC MONTHLY /D 1 /ST 10:00",
        TaskCadence::Weekly => "/SC WEEKLY /D SUN /ST 10:00",
        TaskCadence::Daily => "/SC DAILY /ST 10:00",
    };
    format!(
        "schtasks /Create /TN \"{TASK_NAME}\" {schedule_flags} /TR \"\\\"{exe_str}\\\" --run-all --only-due\" /F"
    )
}

/// Parses locale-independent W3C XML from `schtasks /Query /TN "..." /XML`.
pub fn parse_schtasks_xml_cadence(xml: &str) -> Option<TaskCadence> {
    if xml.contains("<ScheduleByMonth") {
        Some(TaskCadence::Monthly)
    } else if xml.contains("<ScheduleByWeek") {
        Some(TaskCadence::Weekly)
    } else if xml.contains("<ScheduleByDay") {
        Some(TaskCadence::Daily)
    } else {
        None
    }
}

/// Extracts `<Command>...</Command>` from Task Scheduler XML (unescaping XML entities).
pub fn parse_schtasks_xml_command(xml: &str) -> Option<String> {
    let start_tag = "<Command>";
    let end_tag = "</Command>";
    let start = xml.find(start_tag)? + start_tag.len();
    let rest = &xml[start..];
    let end = rest.find(end_tag)?;
    let cmd = xml_unescape(rest[..end].trim());
    if cmd.is_empty() {
        None
    } else {
        Some(cmd)
    }
}

/// Returns `false` if either the task itself or its trigger is disabled in Task Scheduler XML.
pub fn parse_schtasks_xml_enabled(xml: &str) -> bool {
    !xml.contains("<Enabled>false</Enabled>")
}

/// Parses positional CSV from `schtasks /Query /TN "..." /FO CSV /NH` (`"TaskName","Next Run Time","Status"`).
/// Works across all Windows UI languages because column positions are fixed.
pub fn parse_schtasks_csv_next_run(csv: &str) -> Option<String> {
    let line = csv.lines().find(|l| !l.trim().is_empty())?;
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                if in_quotes && chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = !in_quotes;
                }
            }
            ',' if !in_quotes => {
                fields.push(std::mem::take(&mut cur));
            }
            other => cur.push(other),
        }
    }
    fields.push(cur);

    let next_raw = fields.get(1)?.trim();
    let clean = sanitize_untrusted_text(next_raw);
    if clean.is_empty() || !clean.chars().any(|c| c.is_ascii_digit()) {
        None
    } else {
        Some(clean)
    }
}

struct TempTaskXmlFile {
    dir: PathBuf,
    file_path: PathBuf,
}

impl TempTaskXmlFile {
    fn write_utf16le(xml: &str) -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("mega-task-xml-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).context("Could not create temp directory for task XML")?;
        let file_path = dir.join("task.xml");
        let write_res = (|| -> std::io::Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&file_path)?;
            // UTF-16LE BOM + UTF-16LE bytes (native encoding for Windows Task Scheduler XML).
            file.write_all(&[0xFF, 0xFE])?;
            for unit in xml.encode_utf16() {
                file.write_all(&unit.to_le_bytes())?;
            }
            file.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_dir_all(&dir);
            return Err(err).context("Could not write temporary task XML file");
        }
        Ok(Self { dir, file_path })
    }
}

impl Drop for TempTaskXmlFile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(windows)]
async fn query_task_by_name(task_name: &str, expected_exe: Option<&Path>) -> TaskScheduleStatus {
    let Ok(csv_out) = run_schtasks(&["/Query", "/TN", task_name, "/FO", "CSV", "/NH"]).await else {
        return TaskScheduleStatus::default();
    };
    if !csv_out.status.success() {
        return TaskScheduleStatus::default();
    }

    let csv_stdout = decode_schtasks_text(&csv_out.stdout);
    let next_run = parse_schtasks_csv_next_run(&csv_stdout);

    let (cadence, is_enabled, exe_path_mismatch) =
        match run_schtasks(&["/Query", "/TN", task_name, "/XML"]).await {
            Ok(xml_out) if xml_out.status.success() => {
                let xml = decode_schtasks_text(&xml_out.stdout);
                let cad = parse_schtasks_xml_cadence(&xml);
                let enabled = parse_schtasks_xml_enabled(&xml);
                let mismatch = match (parse_schtasks_xml_command(&xml), expected_exe) {
                    (Some(cmd), Some(cur)) => {
                        normalize_exe_for_compare(&cmd)
                            != normalize_exe_for_compare(&cur.to_string_lossy())
                    }
                    _ => false,
                };
                (cad, enabled, mismatch)
            }
            _ => (None, true, false),
        };

    TaskScheduleStatus {
        is_installed: true,
        is_enabled,
        exe_path_mismatch,
        next_run,
        cadence,
    }
}

#[cfg(windows)]
async fn create_task_by_name(task_name: &str, exe_path: &Path, cadence: TaskCadence) -> Result<()> {
    let exe_str = exe_path
        .to_str()
        .ok_or_else(|| anyhow!("Executable path is not valid UTF-8."))?;
    let start_boundary = Local::now().format("%Y-%m-%dT10:00:00").to_string();
    let xml = build_task_xml(exe_str, cadence, &start_boundary);
    let temp_xml = TempTaskXmlFile::write_utf16le(&xml)?;
    let xml_path_str = temp_xml
        .file_path
        .to_str()
        .ok_or_else(|| anyhow!("Temp XML path is not valid UTF-8."))?;

    let output = run_schtasks(&["/Create", "/TN", task_name, "/XML", xml_path_str, "/F"]).await?;
    drop(temp_xml);

    if !output.status.success() {
        let detail = sanitize_untrusted_text(&decode_schtasks_text(&output.stderr));
        let suffix = if detail.is_empty() {
            format!("exit {:?}", output.status.code())
        } else {
            detail
        };
        return Err(anyhow!(
            "Windows Task Scheduler could not create '{task_name}': {suffix}"
        ));
    }
    Ok(())
}

#[cfg(windows)]
async fn delete_task_by_name(task_name: &str) -> Result<()> {
    let output = run_schtasks(&["/Delete", "/TN", task_name, "/F"]).await?;
    if !output.status.success() {
        if !query_task_by_name(task_name, None).await.is_installed {
            return Ok(());
        }
        let detail = sanitize_untrusted_text(&decode_schtasks_text(&output.stderr));
        let suffix = if detail.is_empty() {
            format!("exit {:?}", output.status.code())
        } else {
            detail
        };
        return Err(anyhow!(
            "Windows Task Scheduler could not remove '{task_name}': {suffix}"
        ));
    }
    Ok(())
}

/// Queries Windows Task Scheduler for `"MEGA Manager Keepalive"` using locale-independent CSV + XML.
#[cfg(windows)]
pub async fn query_scheduled_task() -> TaskScheduleStatus {
    let cur_exe = std::env::current_exe().ok();
    query_task_by_name(TASK_NAME, cur_exe.as_deref()).await
}

/// Creates or updates `"MegaPulse Keepalive"` via hardened XML (battery-safe, catches up missed runs,
/// waits for network, LeastPrivilege, XML-escaped executable path), cleaning up any legacy task.
#[cfg(windows)]
pub async fn enable_scheduled_task(cadence: TaskCadence) -> Result<()> {
    let exe = std::env::current_exe().context("Could not determine executable path")?;
    create_task_by_name(TASK_NAME, &exe, cadence).await?;
    let _ = delete_task_by_name(LEGACY_TASK_NAME).await;
    Ok(())
}

/// Deletes `"MegaPulse Keepalive"` (and any legacy task) from Windows Task Scheduler (locale-safe idempotent).
#[cfg(windows)]
pub async fn disable_scheduled_task() -> Result<()> {
    let _ = delete_task_by_name(LEGACY_TASK_NAME).await;
    delete_task_by_name(TASK_NAME).await
}

/// Triggers `"MEGA Manager Keepalive"` immediately via Windows Task Scheduler (`/Run`).
#[cfg(windows)]
pub async fn run_scheduled_task_now() -> Result<()> {
    let output = run_schtasks(&["/Run", "/TN", TASK_NAME]).await?;
    if !output.status.success() {
        let detail = sanitize_untrusted_text(&decode_schtasks_text(&output.stderr));
        let suffix = if detail.is_empty() {
            format!("exit {:?}", output.status.code())
        } else {
            detail
        };
        return Err(anyhow!(
            "Windows Task Scheduler could not trigger '{TASK_NAME}': {suffix}"
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
pub async fn query_scheduled_task() -> TaskScheduleStatus {
    TaskScheduleStatus::default()
}

#[cfg(not(windows))]
pub async fn enable_scheduled_task(_cadence: TaskCadence) -> Result<()> {
    Ok(())
}

#[cfg(not(windows))]
pub async fn disable_scheduled_task() -> Result<()> {
    Ok(())
}

#[cfg(not(windows))]
pub async fn run_scheduled_task_now() -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_locale_independent_xml_cadence_command_enabled_and_csv_next_run() {
        let xml = build_task_xml(
            r"C:\Program Files (x86)\Mega & Keepalive\mega-keepalive.exe",
            TaskCadence::Monthly,
            "2026-12-27T10:00:00",
        );
        assert!(xml.contains("Mega &amp; Keepalive"));
        assert!(xml.contains("<StartWhenAvailable>true</StartWhenAvailable>"));
        assert!(xml.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
        assert!(xml.contains("<RunOnlyIfNetworkAvailable>true</RunOnlyIfNetworkAvailable>"));
        assert_eq!(parse_schtasks_xml_cadence(&xml), Some(TaskCadence::Monthly));
        assert!(parse_schtasks_xml_enabled(&xml));
        assert_eq!(
            parse_schtasks_xml_command(&xml).as_deref(),
            Some(r"C:\Program Files (x86)\Mega & Keepalive\mega-keepalive.exe")
        );

        let disabled_xml = xml.replace("<Enabled>true</Enabled>", "<Enabled>false</Enabled>");
        assert!(!parse_schtasks_xml_enabled(&disabled_xml));

        // UTF-16LE decoding with BOM
        let mut utf16 = vec![0xFFu8, 0xFEu8];
        for u in "<ScheduleByWeek />".encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(
            parse_schtasks_xml_cadence(&decode_schtasks_text(&utf16)),
            Some(TaskCadence::Weekly)
        );

        let csv = "\"\\MEGA Manager Keepalive\",\"1/1/2027 10:00:00 AM\",\"Ready\"\r\n";
        assert_eq!(
            parse_schtasks_csv_next_run(csv).as_deref(),
            Some("1/1/2027 10:00:00 AM")
        );
        let csv_na = "\"\\MEGA Manager Keepalive\",\"N/A\",\"Disabled\"\r\n";
        assert_eq!(parse_schtasks_csv_next_run(csv_na), None);
    }

    #[test]
    fn manual_command_contains_task_name_and_flags() {
        let cmd = build_manual_command(TaskCadence::Weekly);
        assert!(cmd.contains(TASK_NAME));
        assert!(cmd.contains("/SC WEEKLY /D SUN /ST 10:00"));
        assert!(cmd.contains("--run-all --only-due"));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn live_windows_task_scheduler_lifecycle_and_edge_cases() {
        let test_task = format!("MEGA Manager Test {}", Uuid::new_v4().simple());
        let cur_exe = std::env::current_exe().expect("current_exe");

        // Ensure cleanup even on assertion failure.
        struct TaskGuard(String);
        impl Drop for TaskGuard {
            fn drop(&mut self) {
                use std::os::windows::process::CommandExt;
                let _ = std::process::Command::new(schtasks_exe_path())
                    .creation_flags(0x0800_0000)
                    .args(["/Delete", "/TN", &self.0, "/F"])
                    .output();
            }
        }
        let _guard = TaskGuard(test_task.clone());

        // 1. Create Monthly task
        create_task_by_name(&test_task, &cur_exe, TaskCadence::Monthly)
            .await
            .expect("create monthly task");
        let st = query_task_by_name(&test_task, Some(&cur_exe)).await;
        assert!(st.is_installed);
        assert!(st.is_enabled);
        assert!(!st.exe_path_mismatch);
        assert_eq!(st.cadence, Some(TaskCadence::Monthly));
        assert!(st.next_run.is_some());

        // 2. Detect exe path mismatch if compared against a different path
        let moved = query_task_by_name(
            &test_task,
            Some(Path::new(r"C:\Different\Location\mega-keepalive.exe")),
        )
        .await;
        assert!(moved.exe_path_mismatch);
        assert!(!moved.is_healthy());

        // 3. Update cadence to Weekly and Daily in-place
        create_task_by_name(&test_task, &cur_exe, TaskCadence::Weekly)
            .await
            .expect("update weekly task");
        let st_w = query_task_by_name(&test_task, Some(&cur_exe)).await;
        assert_eq!(st_w.cadence, Some(TaskCadence::Weekly));

        create_task_by_name(&test_task, &cur_exe, TaskCadence::Daily)
            .await
            .expect("update daily task");
        let st_d = query_task_by_name(&test_task, Some(&cur_exe)).await;
        assert_eq!(st_d.cadence, Some(TaskCadence::Daily));

        // 4. Detect externally disabled task in Windows Task Scheduler
        let dis = run_schtasks(&["/Change", "/TN", &test_task, "/DISABLE"])
            .await
            .expect("disable task");
        assert!(dis.status.success());
        let st_dis = query_task_by_name(&test_task, Some(&cur_exe)).await;
        assert!(st_dis.is_installed);
        assert!(!st_dis.is_enabled);
        assert!(!st_dis.is_healthy());

        // 5. Re-enable via create_task_by_name repairs disabled state
        create_task_by_name(&test_task, &cur_exe, TaskCadence::Monthly)
            .await
            .expect("re-enable task");
        let st_re = query_task_by_name(&test_task, Some(&cur_exe)).await;
        assert!(st_re.is_healthy());

        // 6. Delete + idempotent second delete
        delete_task_by_name(&test_task)
            .await
            .expect("first delete");
        assert!(!query_task_by_name(&test_task, Some(&cur_exe)).await.is_installed);
        delete_task_by_name(&test_task)
            .await
            .expect("second idempotent delete");
    }
}
