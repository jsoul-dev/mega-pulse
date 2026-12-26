use clap::Parser;
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(
    name = "mega-pulse",
    version,
    about = "MEGA Pulse — Native MEGA.nz multi-account manager, file browser, WinFsp mounter, and keepalive daemon"
)]
pub struct CliArgs {
    /// Run a headless refresh across enabled accounts without opening the desktop window.
    #[arg(long)]
    pub run_all: bool,

    /// Only refresh accounts that are due (>= warning threshold days since last refresh, or never refreshed).
    /// Requires --run-all.
    #[arg(long, requires = "run_all")]
    pub only_due: bool,

    /// Optional override path for state.json (defaults to %APPDATA%\mega-pulse\state.json).
    #[arg(long)]
    pub state_path: Option<PathBuf>,
}
