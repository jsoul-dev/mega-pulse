mod accounts;
mod dashboard;
mod dialogs;
mod files;
mod mount_bar;
mod ops;
mod remote_ops;
mod scheduler;
mod settings_logs;
mod sidebar;
pub mod theme;
mod transfers;

use crate::mega_client::{self, FuseMountInfo, RefreshStep, RemoteEntry};
use crate::runner::{MfaPromptFuture, RefreshCallbacks};
use crate::secrets::SecretStore;
use crate::state::{AppState, JobActionType, RunLogEntry, ScheduledJob, StateStore};
use crate::task_scheduler::{self, TaskCadence, TaskScheduleStatus};
use crate::tray::{TrayCommand, TrayController};
use crate::updater::{self, AvailableUpdate, StagedUpdate};
use chrono::Utc;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::InputState;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::theme::{Theme, ThemeMode};
use gpui_component::{Icon, IconName, Root, Sizable as _, StyledExt as _};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use theme::Palette;
use tokio::runtime::Handle as RuntimeHandle;
use tokio::sync::oneshot;
use uuid::Uuid;
use zeroize::Zeroizing;

pub const BRAND_LOGO_ASSET: &str = "brand/pulse-cloud-white.svg";
const PULSE_CLOUD_WHITE_SVG: &[u8] =
    include_bytes!("../../assets/logo/megapulse-symbol-white.svg");

struct MegaAssets;

impl AssetSource for MegaAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == BRAND_LOGO_ASSET {
            return Ok(Some(Cow::Borrowed(PULSE_CLOUD_WHITE_SVG)));
        }
        gpui_component_assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut items = gpui_component_assets::Assets.list(path)?;
        if path.is_empty() || path == "brand" {
            items.push(SharedString::from(BRAND_LOGO_ASSET));
        }
        Ok(items)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavSection {
    Dashboard,
    Accounts,
    Files,
    Transfers,
    Scheduler,
    Settings,
    Logs,
}

impl NavSection {
    pub fn all() -> &'static [NavSection] {
        &[
            NavSection::Dashboard,
            NavSection::Accounts,
            NavSection::Files,
            NavSection::Transfers,
            NavSection::Scheduler,
            NavSection::Settings,
            NavSection::Logs,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            NavSection::Dashboard => "Dashboard",
            NavSection::Accounts => "Accounts",
            NavSection::Files => "Files & Mount",
            NavSection::Transfers => "Transfers",
            NavSection::Scheduler => "Scheduler",
            NavSection::Settings => "Settings",
            NavSection::Logs => "Activity Logs",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            NavSection::Dashboard => IconName::LayoutDashboard,
            NavSection::Accounts => IconName::CircleUser,
            NavSection::Files => IconName::FolderOpen,
            NavSection::Transfers => IconName::ArrowUp,
            NavSection::Scheduler => IconName::Calendar,
            NavSection::Settings => IconName::Settings,
            NavSection::Logs => IconName::SquareTerminal,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LiveStep {
    pub label: String,
    pub progress: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFilter {
    All,
    Ok,
    Skipped2Fa,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Success,
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct AppToast {
    pub id: u64,
    pub kind: ToastKind,
    pub message: String,
}

#[derive(Debug, Clone)]
pub enum UpdateUiState {
    Idle,
    Checking,
    UpToDate,
    Available(AvailableUpdate),
    Downloading { version: String, progress: f32 },
    ReadyToRestart(StagedUpdate),
    Error(String),
}

pub enum UiEvent {
    StateUpdated(AppState),
    StepUpdate(Uuid, RefreshStep),
    AccountRunFinished(Uuid),
    BatchFinished {
        message: String,
        is_error: bool,
        session_cleared: bool,
    },
    RequestMfa {
        email: String,
        tx: oneshot::Sender<Option<Zeroizing<String>>>,
    },
    ActiveSessionChanged(Option<Uuid>),
    RemoteDirLoaded {
        request_seq: u64,
        account_id: Uuid,
        path: String,
        entries: Vec<RemoteEntry>,
        mounts: Vec<FuseMountInfo>,
    },
    RemoteOpError {
        request_seq: Option<u64>,
        message: String,
    },
    FuseMountsUpdated(Vec<FuseMountInfo>),
    FuseOpFinished,
    WinTaskFinished {
        seq: u64,
        status: Option<TaskScheduleStatus>,
        applied_cadence: Option<TaskCadence>,
    },
    UpdateCheckFinished {
        manual: bool,
        result: Result<Option<AvailableUpdate>, String>,
    },
    UpdateDownloadProgress {
        version: String,
        progress: f32,
    },
    UpdateStaged {
        manual: bool,
        result: Result<StagedUpdate, String>,
    },
    UpdateSwapPrepared {
        relaunch: bool,
        result: Result<(), String>,
    },
    PromptImportPassphrase {
        path: std::path::PathBuf,
        error: Option<String>,
    },
    BackupBusy(bool),
    TrayOpen,
    TrayRefreshDue,
    TrayQuit,
    ToastSuccess(String),
    ToastWarning(String),
    ToastError(String),
    DismissToast(u64),
    CopyAndToast {
        text: String,
        message: String,
    },
}

pub struct MegaManagerApp {
    pub nav: NavSection,
    pub state: AppState,
    pub state_load_error: Option<String>,
    pub store: StateStore,
    pub secrets: Arc<dyn SecretStore>,
    pub rt: RuntimeHandle,
    pub mega_op_lock: Arc<tokio::sync::Mutex<()>>,
    pub event_tx: tokio::sync::mpsc::UnboundedSender<UiEvent>,

    // Live refresh state
    pub is_busy: bool,
    pub active_steps: HashMap<Uuid, LiveStep>,

    // Active MEGAcmd session & Remote Files state
    pub active_session_account: Option<Uuid>,
    pub browser_account_id: Option<Uuid>,
    pub browser_path: String,
    pub browser_entries: Vec<RemoteEntry>,
    pub browser_loaded_for: Option<(Uuid, String)>,
    pub browser_loading: bool,
    pub file_op_busy: bool,
    pub fuse_busy: bool,
    pub browser_request_seq: u64,
    pub browser_error: Option<String>,
    pub browser_search: Entity<InputState>,
    pub fuse_mounts: Vec<FuseMountInfo>,
    pub fuse_read_only: bool,
    pub winfsp_installed: bool,

    // Logs & Undo state
    pub log_filter: LogFilter,
    pub log_search: Entity<InputState>,
    pub undo_cleared_history: Option<Vec<RunLogEntry>>,

    // Scheduler inline form state
    pub new_job_interval_hours: u32,
    pub new_job_action: JobActionType,
    pub new_job_account_id: Option<Uuid>,

    // Windows Task Scheduler 1-click toggle state
    pub win_task_status: TaskScheduleStatus,
    pub win_task_cadence: TaskCadence,
    pub win_task_busy: bool,
    pub win_task_seq: u64,

    // In-app auto-updater state
    pub update_state: UpdateUiState,
    pub update_restarting: bool,
    pub quit_requested: bool,
    pub backup_busy: bool,

    // Native Windows system tray controller (active only when close_to_tray is enabled)
    pub tray: TrayController,

    // Bottom-right toast stack
    pub toasts: Vec<AppToast>,
    pub next_toast_id: u64,
    pub toasts_hovered: bool,
    pub pending_toast_dismissals: Vec<u64>,

    // Diagnostics info
    pub megacmd_path_display: String,
}

impl MegaManagerApp {
    fn new(
        store: StateStore,
        secrets: Arc<dyn SecretStore>,
        rt: RuntimeHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (mut state, state_load_error) = match store.load() {
            Ok(s) => (s, None),
            Err(err) => (AppState::default(), Some(err.to_string())),
        };

        // Reconcile interrupted transfers and migrate legacy `mega-keepalive` default folder.
        if state_load_error.is_none()
            && (state.reconcile_interrupted_transfers() > 0
                || state.migrate_legacy_maintenance_folders() > 0)
        {
            if let Ok((fresh, ())) = store.update(|s| {
                s.reconcile_interrupted_transfers();
                s.migrate_legacy_maintenance_folders();
                Ok(())
            }) {
                state = fresh;
            }
        }

        let first_account_id = state.accounts.first().map(|a| a.id);
        let browser_search = cx.new(|cx| InputState::new(window, cx).placeholder("Filter files…"));
        let log_search = cx.new(|cx| InputState::new(window, cx).placeholder("Search logs…"));

        cx.observe(&browser_search, |_, _, cx| cx.notify()).detach();
        cx.observe(&log_search, |_, _, cx| cx.notify()).detach();

        let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel::<UiEvent>();

        // Pump async Tokio events onto the GPUI foreground window.
        cx.spawn_in(window, async move |this, cx| {
            while let Some(ev) = event_rx.recv().await {
                let updated = this.update_in(cx, |app, window, cx| {
                    app.handle_ui_event(ev, window, cx);
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();

        let mega_op_lock = Arc::new(tokio::sync::Mutex::new(()));

        // Startup probe: detect any already-logged-in MEGAcmd session, enforce HTTPS on it,
        // and populate active WinFsp mounts.
        {
            let probe_lock = Arc::clone(&mega_op_lock);
            let probe_tx = event_tx.clone();
            let probe_accounts: Vec<(Uuid, String)> = state
                .accounts
                .iter()
                .map(|a| (a.id, a.email.clone()))
                .collect();
            rt.spawn(async move {
                let _guard = probe_lock.lock().await;
                if let Ok(Some(email)) = mega_client::current_whoami().await {
                    let _ = mega_client::ensure_https_enabled().await;
                    if let Some((id, _)) = probe_accounts
                        .iter()
                        .find(|(_, e)| e.eq_ignore_ascii_case(&email))
                    {
                        let _ = probe_tx.send(UiEvent::ActiveSessionChanged(Some(*id)));
                    }
                }
                if let Ok(mounts) = mega_client::list_fuse_mounts().await {
                    if !mounts.is_empty() {
                        let _ = probe_tx.send(UiEvent::FuseMountsUpdated(mounts));
                    }
                }
            });
        }

        // Startup probe: query Windows Task Scheduler status asynchronously (seq = 1).
        {
            let task_tx = event_tx.clone();
            rt.spawn(async move {
                let status = task_scheduler::query_scheduled_task().await;
                let _ = task_tx.send(UiEvent::WinTaskFinished {
                    seq: 1,
                    status: Some(status),
                    applied_cadence: None,
                });
            });
        }

        // Clean up any leftover `%TEMP%\megapulse-update-*` staging directories from earlier sessions.
        rt.spawn_blocking(updater::cleanup_stale_staging_dirs);

        // Silent startup + periodic (6h) update checker, respecting `check_updates_automatically`
        // and paused when `state.json` failed to load (fail-closed mode).
        {
            let upd_store = store.clone();
            let upd_tx = event_tx.clone();
            let initial_enabled =
                state_load_error.is_none() && state.settings.check_updates_automatically;
            rt.spawn(async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                if initial_enabled {
                    let res = updater::check_for_updates().await.map_err(|e| e.to_string());
                    let _ = upd_tx.send(UiEvent::UpdateCheckFinished {
                        manual: false,
                        result: res,
                    });
                }
                let mut periodic = tokio::time::interval(Duration::from_secs(6 * 3600));
                periodic.tick().await;
                loop {
                    periodic.tick().await;
                    let s_clone = upd_store.clone();
                    let enabled = tokio::task::spawn_blocking(move || {
                        s_clone
                            .load()
                            .map(|st| st.settings.check_updates_automatically)
                            .unwrap_or(false)
                    })
                    .await
                    .unwrap_or(false);
                    if !enabled {
                        continue;
                    }
                    let res = updater::check_for_updates().await.map_err(|e| e.to_string());
                    let _ = upd_tx.send(UiEvent::UpdateCheckFinished {
                        manual: false,
                        result: res,
                    });
                }
            });
        }

        // Background in-app scheduler ticker (checks every 60s for due enabled jobs).
        let tick_store = store.clone();
        let tick_secrets = Arc::clone(&secrets);
        let bg_lock = Arc::clone(&mega_op_lock);
        let tick_tx = event_tx.clone();
        rt.spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(60));
            interval.tick().await;
            loop {
                interval.tick().await;
                let load_store = tick_store.clone();
                let Ok(Ok(current)) =
                    tokio::task::spawn_blocking(move || load_store.load()).await
                else {
                    continue;
                };
                let now = Utc::now();
                let due_jobs: Vec<ScheduledJob> = current
                    .jobs
                    .iter()
                    .filter(|j| j.is_enabled && j.next_run_at.is_some_and(|n| n <= now))
                    .cloned()
                    .collect();
                if due_jobs.is_empty() {
                    continue;
                }
                let _guard = bg_lock.lock().await;
                if mega_client::current_whoami()
                    .await
                    .ok()
                    .flatten()
                    .is_some()
                {
                    match mega_client::list_fuse_mounts().await {
                        Ok(mounts) => {
                            let active_mounts = mounts.iter().filter(|m| m.is_enabled).count();
                            let _ = tick_tx.send(UiEvent::FuseMountsUpdated(mounts));
                            if active_mounts > 0 {
                                let _ = tick_tx.send(UiEvent::ToastWarning(
                                    "Skipped scheduled job because a WinFsp mount is active. Unmount first or run manually."
                                        .to_string(),
                                ));
                                continue;
                            }
                        }
                        Err(_) => {
                            let _ = tick_tx.send(UiEvent::ToastWarning(
                                "Skipped scheduled job because active WinFsp mount status could not be verified."
                                    .to_string(),
                            ));
                            continue;
                        }
                    }
                }
                for job in due_jobs {
                    let Some(acc) = current.find_account(job.account_id) else {
                        continue;
                    };
                    if !acc.is_enabled {
                        continue;
                    }
                    let _ = ops::execute_scheduled_job(
                        acc,
                        &job,
                        &tick_store,
                        tick_secrets.as_ref(),
                        &tick_tx,
                        false,
                        crate::runner::SessionMode::ReuseActiveOrLogin,
                    )
                    .await;
                    let _ = tick_tx.send(UiEvent::AccountRunFinished(acc.id));
                }
            }
        });

        let megacmd_path_display = match mega_client::locate_mega_client() {
            Ok(p) => p.display().to_string(),
            Err(_) => "Not detected — install from mega.io/cmd".to_string(),
        };

        let tray_tx = event_tx.clone();
        let tray = TrayController::start(state.settings.close_to_tray, move |cmd| {
            let ev = match cmd {
                TrayCommand::Open => UiEvent::TrayOpen,
                TrayCommand::RefreshDue => UiEvent::TrayRefreshDue,
                TrayCommand::Quit => UiEvent::TrayQuit,
            };
            let _ = tray_tx.send(ev);
        });
        let tray_for_close = tray.clone();
        let app_weak_close = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            if !tray_for_close.is_force_quit() && tray_for_close.is_close_to_tray_enabled() {
                tray_for_close.hide_main_window();
                return false;
            }
            if let Some(entity) = app_weak_close.upgrade() {
                entity.update(cx, |app, cx| app.prepare_exit_or_apply_update(cx))
            } else {
                tray_for_close.prepare_quit();
                true
            }
        });

        Self {
            nav: NavSection::Dashboard,
            state,
            state_load_error,
            store,
            secrets,
            rt,
            mega_op_lock,
            event_tx,
            is_busy: false,
            active_steps: HashMap::new(),
            active_session_account: None,
            browser_account_id: first_account_id,
            browser_path: "/".to_string(),
            browser_entries: Vec::new(),
            browser_loaded_for: None,
            browser_loading: false,
            file_op_busy: false,
            fuse_busy: false,
            browser_request_seq: 0,
            browser_error: None,
            browser_search,
            fuse_mounts: Vec::new(),
            fuse_read_only: false,
            winfsp_installed: mega_client::is_winfsp_installed(),
            log_filter: LogFilter::All,
            log_search,
            undo_cleared_history: None,
            new_job_interval_hours: 720,
            new_job_action: JobActionType::TouchMaintenanceFile,
            new_job_account_id: first_account_id,
            win_task_status: TaskScheduleStatus::default(),
            win_task_cadence: TaskCadence::Monthly,
            win_task_busy: true,
            win_task_seq: 1,
            update_state: UpdateUiState::Idle,
            update_restarting: false,
            quit_requested: false,
            backup_busy: false,
            tray,
            toasts: Vec::new(),
            next_toast_id: 1,
            toasts_hovered: false,
            pending_toast_dismissals: Vec::new(),
            megacmd_path_display,
        }
    }

    /// Handles an actual app quit (window close when Close-to-Tray is off, or tray Quit).
    /// If a verified update is already staged (`ReadyToRestart`) and no refresh is running,
    /// spawns the swap helper in `no-relaunch` mode and returns `false` so GPUI waits for the
    /// pre-quit `helper-ready` handshake before exiting; returns `true` to quit immediately.
    pub fn prepare_exit_or_apply_update(&mut self, cx: &mut Context<Self>) -> bool {
        if self.tray.is_force_quit() {
            return true;
        }
        self.quit_requested = true;
        if self.update_restarting {
            return false;
        }
        if !self.is_busy {
            if let UpdateUiState::ReadyToRestart(staged) = self.update_state.clone() {
                self.update_restarting = true;
                let tx = self.event_tx.clone();
                self.rt.spawn(async move {
                    let res = tokio::task::spawn_blocking(move || {
                        updater::launch_swap_helper(&staged, false).map_err(|e| e.to_string())
                    })
                    .await
                    .unwrap_or_else(|e| Err(format!("Update helper task failed: {e}")));
                    let _ = tx.send(UiEvent::UpdateSwapPrepared {
                        relaunch: false,
                        result: res,
                    });
                });
                cx.notify();
                return false;
            }
        }
        self.tray.prepare_quit();
        true
    }

    /// Pushes a bottom-right toast notification.
    /// Errors stay visible until manually dismissed; informational/success/warning toasts
    /// auto-dismiss after 5s/7s and pause dismissal while hovered.
    pub fn push_toast(
        &mut self,
        kind: ToastKind,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        let id = self.next_toast_id;
        self.next_toast_id = self.next_toast_id.wrapping_add(1);
        self.toasts.push(AppToast {
            id,
            kind,
            message: message.into(),
        });
        if self.toasts.len() > 3 {
            let excess = self.toasts.len() - 3;
            self.toasts.drain(..excess);
        }
        let ttl = match kind {
            ToastKind::Success | ToastKind::Info => Some(Duration::from_secs(5)),
            ToastKind::Warning => Some(Duration::from_secs(7)),
            ToastKind::Error => None,
        };
        if let Some(ttl) = ttl {
            let tx = self.event_tx.clone();
            self.rt.spawn(async move {
                tokio::time::sleep(ttl).await;
                let _ = tx.send(UiEvent::DismissToast(id));
            });
        }
        cx.notify();
    }

    fn render_toast_stack(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if self.toasts.is_empty() {
            return None;
        }
        Some(
            div()
                .id("toast-stack")
                .absolute()
                .bottom(px(18.0))
                .right(px(20.0))
                .w(px(368.0))
                .max_h(px(280.0))
                .v_flex()
                .gap(px(8.0))
                .on_hover(cx.listener(|app, hovered: &bool, _, cx| {
                    app.toasts_hovered = *hovered;
                    if !*hovered && !app.pending_toast_dismissals.is_empty() {
                        let deferred = std::mem::take(&mut app.pending_toast_dismissals);
                        let tx = app.event_tx.clone();
                        app.rt.spawn(async move {
                            tokio::time::sleep(Duration::from_millis(1200)).await;
                            for id in deferred {
                                let _ = tx.send(UiEvent::DismissToast(id));
                            }
                        });
                    }
                    cx.notify();
                }))
                .children(self.toasts.iter().map(|t| {
                    let id = t.id;
                    let (border, ink, icon) = match t.kind {
                        ToastKind::Success => (
                            Palette::fresh_border(),
                            Palette::fresh_ink(),
                            IconName::CircleCheck,
                        ),
                        ToastKind::Info => {
                            (Palette::info_border(), Palette::info_ink(), IconName::Info)
                        }
                        ToastKind::Warning => (
                            Palette::due_border(),
                            Palette::due_ink(),
                            IconName::TriangleAlert,
                        ),
                        ToastKind::Error => (
                            Palette::danger_border(),
                            Palette::danger_ink(),
                            IconName::CircleX,
                        ),
                    };
                    div()
                        .occlude()
                        .w_full()
                        .px(px(12.0))
                        .py(px(10.0))
                        .rounded(px(10.0))
                        .bg(Palette::surface_elevated())
                        .border_1()
                        .border_color(border)
                        .shadow_md()
                        .h_flex()
                        .items_start()
                        .gap(px(10.0))
                        .child(
                            Icon::new(icon)
                                .size(px(15.0))
                                .mt(px(2.0))
                                .flex_shrink_0()
                                .text_color(ink),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .text_color(Palette::ink_primary())
                                .child(t.message.clone()),
                        )
                        .child(
                            Button::new(SharedString::from(format!("toast-x-{id}")))
                                .ghost()
                                .small()
                                .icon(IconName::Close)
                                .tooltip("Dismiss notification")
                                .on_click(cx.listener(move |app, _, _, cx| {
                                    app.toasts.retain(|x| x.id != id);
                                    app.pending_toast_dismissals.retain(|x| *x != id);
                                    cx.notify();
                                })),
                        )
                        .with_animation(
                            ElementId::NamedInteger("toast-in".into(), id),
                            Animation::new(Duration::from_millis(200))
                                .with_easing(|t| 1.0 - (1.0 - t).powi(3)),
                            |el, delta| el.opacity(delta),
                        )
                })),
        )
    }

    fn handle_ui_event(&mut self, ev: UiEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            UiEvent::StateUpdated(fresh) => {
                self.state = fresh;
                if self.browser_account_id.is_none() {
                    self.browser_account_id = self.state.accounts.first().map(|a| a.id);
                }
                if self.new_job_account_id.is_none() {
                    self.new_job_account_id = self.state.accounts.first().map(|a| a.id);
                }
            }
            UiEvent::StepUpdate(id, step) => {
                self.active_steps.insert(
                    id,
                    LiveStep {
                        label: step.label().to_string(),
                        progress: step.progress_fraction(),
                    },
                );
            }
            UiEvent::AccountRunFinished(id) => {
                self.active_steps.remove(&id);
            }
            UiEvent::BatchFinished {
                message,
                is_error,
                session_cleared,
            } => {
                self.is_busy = false;
                self.active_steps.clear();
                if session_cleared {
                    self.active_session_account = None;
                    self.browser_loaded_for = None;
                    self.fuse_mounts.clear();
                }
                if is_error {
                    self.push_toast(ToastKind::Error, message, cx);
                } else {
                    self.push_toast(ToastKind::Success, message, cx);
                }
            }
            UiEvent::RequestMfa { email, tx } => {
                // Ensure the window is visible if a tray-triggered refresh needs interactive 2FA.
                self.tray.show_main_window();
                window.activate_window();
                self.open_mfa_dialog(email, tx, window, cx);
            }
            UiEvent::ActiveSessionChanged(id) => {
                self.active_session_account = id;
                match id {
                    Some(active_id) => {
                        if self.browser_loaded_for.is_none() {
                            self.browser_account_id = Some(active_id);
                        }
                        if self.nav == NavSection::Files {
                            self.ensure_active_session_loaded(window, cx);
                        }
                    }
                    None => {
                        self.browser_loaded_for = None;
                    }
                }
            }
            UiEvent::RemoteDirLoaded {
                request_seq,
                account_id,
                path,
                entries,
                mounts,
            } => {
                if request_seq < self.browser_request_seq {
                    return;
                }
                self.browser_loading = false;
                self.file_op_busy = false;
                self.browser_error = None;
                self.browser_account_id = Some(account_id);
                self.active_session_account = Some(account_id);
                self.browser_loaded_for = Some((account_id, path.clone()));
                self.browser_path = path;
                self.browser_entries = entries;
                self.fuse_mounts = mounts;
            }
            UiEvent::RemoteOpError {
                request_seq,
                message,
            } => {
                if let Some(seq) = request_seq {
                    if seq < self.browser_request_seq {
                        return;
                    }
                }
                self.browser_loading = false;
                self.file_op_busy = false;
                self.fuse_busy = false;
                self.browser_error = Some(message.clone());
                self.push_toast(ToastKind::Error, message, cx);
            }
            UiEvent::FuseMountsUpdated(mounts) => {
                self.fuse_mounts = mounts;
                self.fuse_busy = false;
            }
            UiEvent::FuseOpFinished => {
                self.fuse_busy = false;
            }
            UiEvent::WinTaskFinished {
                seq,
                status,
                applied_cadence,
            } => {
                if seq < self.win_task_seq {
                    return;
                }
                if let Some(st) = status {
                    if let Some(cad) = applied_cadence.or(st.cadence) {
                        self.win_task_cadence = cad;
                    }
                    self.win_task_status = st;
                } else if let Some(cad) = applied_cadence {
                    self.win_task_cadence = cad;
                }
                self.win_task_busy = false;
            }
            UiEvent::UpdateCheckFinished { manual, result } => match result {
                Ok(Some(avail)) => {
                    let already_ready = matches!(
                        &self.update_state,
                        UpdateUiState::ReadyToRestart(s) if s.version == avail.version
                    );
                    let any_downloading = matches!(
                        &self.update_state,
                        UpdateUiState::Downloading { .. }
                    );
                    if already_ready || any_downloading {
                        return;
                    }
                    let ver = avail.version.clone();
                    let should_auto_download = !manual
                        && self.state.settings.check_updates_automatically
                        && self.state.settings.auto_download_updates;
                    if should_auto_download {
                        self.start_update_download(avail, false, cx);
                    } else {
                        self.update_state = UpdateUiState::Available(avail);
                        self.push_toast(
                            ToastKind::Info,
                            format!(
                                "MEGA Pulse v{ver} is available — open Settings → Software Updates to install."
                            ),
                            cx,
                        );
                    }
                }
                Ok(None) => {
                    if !matches!(
                        self.update_state,
                        UpdateUiState::Downloading { .. } | UpdateUiState::ReadyToRestart(_)
                    ) {
                        self.update_state = UpdateUiState::UpToDate;
                    }
                    if manual {
                        self.push_toast(
                            ToastKind::Success,
                            format!("MEGA Pulse v{} is up to date.", env!("CARGO_PKG_VERSION")),
                            cx,
                        );
                    }
                }
                Err(err) => {
                    if manual {
                        self.update_state = UpdateUiState::Error(err.clone());
                        self.push_toast(ToastKind::Error, err, cx);
                    }
                }
            },
            UiEvent::UpdateDownloadProgress { version, progress } => {
                self.update_state = UpdateUiState::Downloading { version, progress };
            }
            UiEvent::UpdateStaged { manual, result } => match result {
                Ok(staged) => {
                    let ver = staged.version.clone();
                    self.update_state = UpdateUiState::ReadyToRestart(staged);
                    self.push_toast(
                        ToastKind::Success,
                        format!(
                            "MEGA Pulse v{ver} downloaded & verified — click Restart & Install now, or it will install automatically when you quit."
                        ),
                        cx,
                    );
                }
                Err(err) => {
                    if manual {
                        self.update_state = UpdateUiState::Error(err.clone());
                        self.push_toast(ToastKind::Error, err, cx);
                    } else {
                        self.update_state = UpdateUiState::Idle;
                    }
                }
            },
            UiEvent::UpdateSwapPrepared { relaunch, result } => match result {
                Ok(()) => {
                    self.tray.prepare_quit();
                    cx.quit();
                }
                Err(err) => {
                    if relaunch && !self.quit_requested {
                        self.update_restarting = false;
                        self.push_toast(ToastKind::Error, err, cx);
                    } else {
                        // Never block a user quit if the update helper fails.
                        self.tray.prepare_quit();
                        cx.quit();
                    }
                }
            },
            UiEvent::PromptImportPassphrase { path, error } => {
                self.backup_busy = false;
                self.open_import_passphrase_dialog(path, error, window, cx);
            }
            UiEvent::BackupBusy(busy) => {
                self.backup_busy = busy;
            }
            UiEvent::TrayOpen => {
                self.tray.show_main_window();
                window.activate_window();
            }
            UiEvent::TrayRefreshDue => {
                if self.state_load_error.is_some() {
                    self.tray.show_main_window();
                    window.activate_window();
                } else if !self.is_busy {
                    let now = Utc::now();
                    let due: Vec<_> = self
                        .state
                        .accounts
                        .iter()
                        .filter(|a| a.is_due(now))
                        .cloned()
                        .collect();
                    let targets = if !due.is_empty() {
                        due
                    } else {
                        self.state
                            .accounts
                            .iter()
                            .filter(|a| a.is_enabled)
                            .cloned()
                            .collect()
                    };
                    if !targets.is_empty() {
                        self.start_refresh_targets(targets, window, cx);
                    }
                }
            }
            UiEvent::TrayQuit => {
                if self.prepare_exit_or_apply_update(cx) {
                    cx.quit();
                }
            }
            UiEvent::ToastSuccess(msg) => {
                self.file_op_busy = false;
                self.push_toast(ToastKind::Success, msg, cx);
            }
            UiEvent::ToastWarning(msg) => {
                self.push_toast(ToastKind::Warning, msg, cx);
            }
            UiEvent::ToastError(msg) => {
                self.file_op_busy = false;
                self.fuse_busy = false;
                self.push_toast(ToastKind::Error, msg, cx);
            }
            UiEvent::DismissToast(id) => {
                if self.toasts_hovered {
                    if !self.pending_toast_dismissals.contains(&id) {
                        self.pending_toast_dismissals.push(id);
                    }
                } else {
                    self.toasts.retain(|t| t.id != id);
                }
            }
            UiEvent::CopyAndToast { text, message } => {
                self.file_op_busy = false;
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.push_toast(ToastKind::Success, message, cx);
            }
        }
        cx.notify();
    }
}

impl Render for MegaManagerApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dialog_layer = Root::render_dialog_layer(window, cx);
        let toast_layer = self.render_toast_stack(cx);

        div()
            .size_full()
            .h_flex()
            .bg(Palette::canvas())
            .text_color(Palette::ink_primary())
            .child(self.render_sidebar(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .relative()
                    .child(
                        div()
                            .size_full()
                            .overflow_y_scrollbar()
                            .child(
                                div()
                                    .w_full()
                                    .max_w(px(1160.0))
                                    .mx_auto()
                                    .v_flex()
                                    .gap(px(16.0))
                                    .pt(px(24.0))
                                    .pb(px(36.0))
                                    .pl(px(28.0))
                                    .pr(px(38.0))
                                    .when_some(self.state_load_error.clone(), |el, err| {
                                        el.child(
                                            theme::error_callout(format!(
                                                "State file failed to load (edits paused to protect your data): {err}"
                                            ))
                                            .p(px(12.0)),
                                        )
                                    })
                                    .child(match self.nav {
                                        NavSection::Dashboard => {
                                            self.render_dashboard(cx).into_any_element()
                                        }
                                        NavSection::Accounts => {
                                            self.render_accounts(cx).into_any_element()
                                        }
                                        NavSection::Files => {
                                            self.render_files(cx).into_any_element()
                                        }
                                        NavSection::Transfers => {
                                            self.render_transfers(cx).into_any_element()
                                        }
                                        NavSection::Scheduler => {
                                            self.render_scheduler(cx).into_any_element()
                                        }
                                        NavSection::Settings => {
                                            self.render_settings(cx).into_any_element()
                                        }
                                        NavSection::Logs => self.render_logs(cx).into_any_element(),
                                    }),
                            ),
                    ),
            )
            .children(dialog_layer)
            .children(toast_layer)
    }
}

pub struct EventCallbacks {
    pub tx: tokio::sync::mpsc::UnboundedSender<UiEvent>,
    pub interactive_mfa: bool,
}

impl RefreshCallbacks for EventCallbacks {
    fn on_step(&mut self, account_id: Uuid, step: RefreshStep) {
        let _ = self.tx.send(UiEvent::StepUpdate(account_id, step));
    }

    fn request_mfa_code(&mut self, _account_id: Uuid, email: &str) -> MfaPromptFuture {
        if !self.interactive_mfa {
            return Box::pin(async { None });
        }
        let (tx, rx) = oneshot::channel();
        let _ = self.tx.send(UiEvent::RequestMfa {
            email: email.to_string(),
            tx,
        });
        Box::pin(async move { rx.await.ok().flatten() })
    }
}

pub fn run_gui(
    store: StateStore,
    secrets: Arc<dyn SecretStore>,
    rt: RuntimeHandle,
) -> anyhow::Result<()> {
    let open_err: Arc<std::sync::Mutex<Option<anyhow::Error>>> = Arc::new(std::sync::Mutex::new(None));
    let open_err_cb = Arc::clone(&open_err);

    let app = Application::new().with_assets(MegaAssets);
    app.run(move |cx| {
        gpui_component::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        theme::apply_app_theme(cx);

        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let window_opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1160.0), px(760.0)),
                cx,
            ))),
            window_min_size: Some(size(px(860.0), px(580.0))),
            titlebar: Some(TitlebarOptions {
                title: Some(crate::single_instance::WINDOW_TITLE.into()),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            ..Default::default()
        };

        let store = store.clone();
        let secrets = Arc::clone(&secrets);
        let rt = rt.clone();

        if let Err(err) = cx.open_window(window_opts, move |window, cx| {
            let view = cx.new(|cx| MegaManagerApp::new(store, secrets, rt, window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        }) {
            if let Ok(mut slot) = open_err_cb.lock() {
                *slot = Some(err);
            }
            cx.quit();
        }
    });

    if let Ok(mut slot) = open_err.lock() {
        if let Some(err) = slot.take() {
            return Err(err);
        }
    }
    Ok(())
}
