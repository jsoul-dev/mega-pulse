#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backup;
mod cli;
mod mega_client;
mod runner;
mod secrets;
mod single_instance;
mod startup;
mod state;
mod task_scheduler;
mod totp;
mod tray;
mod ui;
mod updater;

use crate::cli::CliArgs;
use crate::secrets::OsKeyringStore;
use crate::single_instance::{mutex_name_for_state_path, SingleInstanceGuard};
use crate::state::StateStore;
use clap::Parser;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

#[cfg(windows)]
fn attach_parent_console_if_cli() {
    if std::env::args_os().len() > 1 {
        const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
        #[link(name = "kernel32")]
        extern "system" {
            fn AttachConsole(dw_process_id: u32) -> i32;
        }
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn main() -> ExitCode {
    #[cfg(windows)]
    attach_parent_console_if_cli();

    let args = CliArgs::parse();

    let store = match args.state_path {
        Some(path) => StateStore::with_path(path),
        None => match StateStore::default_location() {
            Ok(s) => s,
            Err(err) => {
                eprintln!("error: {err}");
                return ExitCode::from(1);
            }
        },
    };

    // Enforce single desktop GUI instance before spinning up the Tokio runtime;
    // headless `--run-all` CLI runs bypass this so Windows Task Scheduler can run concurrently.
    let _instance_guard: Option<SingleInstanceGuard> = if !args.run_all {
        let mutex_name = mutex_name_for_state_path(store.path());
        match SingleInstanceGuard::try_acquire(&mutex_name, true) {
            Ok(Some(guard)) => Some(guard),
            Ok(None) => return ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("warning: could not initialize single-instance guard: {err}");
                None
            }
        }
    } else {
        None
    };

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("error: failed to initialize async runtime: {err}");
            return ExitCode::from(1);
        }
    };

    let secrets = Arc::new(OsKeyringStore);

    if args.run_all {
        let code = rt.block_on(runner::run_headless(
            args.only_due,
            &store,
            secrets.as_ref(),
        ));
        rt.shutdown_timeout(Duration::from_millis(400));
        return ExitCode::from(code as u8);
    }

    // Pass only a `Handle` into the GPUI app so dropping `MegaManagerApp` inside Win32
    // `WM_DESTROY` never invokes `Runtime::drop()` synchronously on the UI thread.
    let gui_result = ui::run_gui(store, secrets, rt.handle().clone());

    // Release the single-instance mutex before bounded runtime shutdown so relaunching
    // MEGA Pulse (or an auto-update swap) is never blocked by parked blocking threads.
    drop(_instance_guard);
    rt.shutdown_timeout(Duration::from_millis(400));

    if let Err(err) = gui_result {
        eprintln!("error: {err}");
        return ExitCode::from(1);
    }

    ExitCode::SUCCESS
}
